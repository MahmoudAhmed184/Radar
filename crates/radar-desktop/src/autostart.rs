use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// CLI flag passed at login so Radar starts silently into the system tray without GPU init.
pub const AUTOSTART_ARG: &str = "--minimized";
/// Reverse-DNS application ID shared across autostart registrations.
pub const AUTOSTART_APP_ID: &str = "dev.radar.desktop";
/// Human-readable display name written to XDG autostart entries and Windows login registration.
pub const AUTOSTART_DISPLAY_NAME: &str = "Radar";
/// Linux systemd user service filename (installed optionally by `deploy/desktop/install.sh`).
pub const LINUX_SYSTEMD_UNIT_NAME: &str = "radar-desktop.service";

/// OS mechanism backing launch-at-login registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartBackend {
    /// Linux XDG autostart desktop entry (`$XDG_CONFIG_HOME/autostart/dev.radar.desktop.desktop`).
    LinuxXdgAutostart,
    /// Linux `systemd --user` unit (`$XDG_CONFIG_HOME/systemd/user/radar-desktop.service`).
    LinuxSystemdUser,
    /// macOS per-user LaunchAgent plist (`~/Library/LaunchAgents/dev.radar.desktop.plist`).
    MacosLaunchAgent,
    /// Windows per-user Run registry value (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
    WindowsRegistryRun,
}

impl AutostartBackend {
    pub fn display_label(self) -> &'static str {
        match self {
            AutostartBackend::LinuxXdgAutostart => "XDG autostart",
            AutostartBackend::LinuxSystemdUser => "systemd user service",
            AutostartBackend::MacosLaunchAgent => "LaunchAgent",
            AutostartBackend::WindowsRegistryRun => "Windows Startup",
        }
    }
}

/// Current launch-at-login registration state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutostartStatus {
    Enabled(AutostartBackend),
    #[default]
    Disabled,
    RequiresApproval(AutostartBackend),
}

impl AutostartStatus {
    pub fn is_enabled(self) -> bool {
        matches!(self, AutostartStatus::Enabled(_))
    }

    pub fn backend(self) -> Option<AutostartBackend> {
        match self {
            AutostartStatus::Enabled(b) | AutostartStatus::RequiresApproval(b) => Some(b),
            AutostartStatus::Disabled => None,
        }
    }
}

/// Testable port for OS-native launch-at-login (`--minimized`) helpers.
pub trait AutostartPort: Send + Sync {
    fn status(&self) -> AutostartStatus;
    fn set_enabled(&self, enabled: bool) -> Result<AutostartStatus, String>;
}

/// Deterministic in-memory launch-at-login store for headless UI and unit tests.
#[derive(Debug, Default)]
pub struct MemoryAutostart {
    enabled: AtomicBool,
}

impl MemoryAutostart {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
        }
    }

    fn default_backend() -> AutostartBackend {
        if cfg!(target_os = "macos") {
            AutostartBackend::MacosLaunchAgent
        } else if cfg!(target_os = "windows") {
            AutostartBackend::WindowsRegistryRun
        } else {
            AutostartBackend::LinuxXdgAutostart
        }
    }
}

impl AutostartPort for MemoryAutostart {
    fn status(&self) -> AutostartStatus {
        if self.enabled.load(Ordering::SeqCst) {
            AutostartStatus::Enabled(Self::default_backend())
        } else {
            AutostartStatus::Disabled
        }
    }

    fn set_enabled(&self, enabled: bool) -> Result<AutostartStatus, String> {
        self.enabled.store(enabled, Ordering::SeqCst);
        Ok(self.status())
    }
}

/// Production OS-native launch-at-login helper (`--minimized`):
/// - **Linux**: respects an installed `systemd --user` unit (`radar-desktop.service`) or writes
///   an XDG autostart desktop entry at `$XDG_CONFIG_HOME/autostart/dev.radar.desktop.desktop`.
/// - **macOS**: writes/removes `~/Library/LaunchAgents/dev.radar.desktop.plist`.
/// - **Windows**: manages `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (and checks
///   `Explorer\StartupApproved\Run`) via Rune's `login_item` bridge.
///
/// Headless runs never touch the host filesystem or registry.
#[derive(Debug, Default)]
pub struct SystemAutostart {
    headless_fallback: MemoryAutostart,
}

impl AutostartPort for SystemAutostart {
    fn status(&self) -> AutostartStatus {
        if rune::is_headless() {
            return self.headless_fallback.status();
        }
        platform::status()
    }

    fn set_enabled(&self, enabled: bool) -> Result<AutostartStatus, String> {
        if rune::is_headless() {
            return self.headless_fallback.set_enabled(enabled);
        }
        platform::set_enabled(enabled)
    }
}

/// Escapes a single argument for a Freedesktop Desktop Entry `Exec=` key.
pub fn escape_desktop_exec_arg(arg: &str) -> String {
    let doubled_percent = arg.replace('%', "%%");
    let needs_quote = doubled_percent.is_empty()
        || doubled_percent.chars().any(|ch| {
            matches!(
                ch,
                ' ' | '\t'
                    | '\n'
                    | '\r'
                    | '"'
                    | '\''
                    | '`'
                    | '\\'
                    | '>'
                    | '<'
                    | '~'
                    | '|'
                    | '&'
                    | ';'
                    | '$'
                    | '*'
                    | '?'
                    | '#'
                    | '('
                    | ')'
            )
        });
    if !needs_quote {
        return doubled_percent;
    }
    let mut out = String::with_capacity(doubled_percent.len() + 4);
    out.push('"');
    for ch in doubled_percent.chars() {
        match ch {
            '\\' => out.push_str(r"\\\\"),
            '"' => out.push_str(r#"\\""#),
            '`' => out.push_str(r"\\`"),
            '$' => out.push_str(r"\\$"),
            '\n' => out.push_str(r"\\n"),
            '\t' => out.push_str(r"\\t"),
            '\r' => out.push_str(r"\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Renders a Linux XDG autostart `.desktop` entry launching `exe_path` with `--minimized`.
pub fn render_linux_xdg_autostart_entry(exe_path: &Path) -> String {
    let escaped_exe = escape_desktop_exec_arg(&exe_path.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.5\n\
         Name={AUTOSTART_DISPLAY_NAME}\n\
         Comment=Freelance job monitor (starts minimized to tray)\n\
         Exec={escaped_exe} {AUTOSTART_ARG}\n\
         Icon={AUTOSTART_APP_ID}\n\
         StartupWMClass={AUTOSTART_APP_ID}\n\
         Terminal=false\n\
         Hidden=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// Escapes an executable path for a `systemd` `ExecStart=` directive.
pub fn escape_systemd_exec_arg(arg: &str) -> String {
    let escaped = arg.replace('%', "%%").replace('$', "$$");
    let needs_quote = escaped.is_empty()
        || escaped
            .chars()
            .any(|ch| matches!(ch, ' ' | '\t' | '"' | '\'' | '\\'));
    if !needs_quote {
        return escaped;
    }
    let mut out = String::with_capacity(escaped.len() + 4);
    out.push('"');
    for ch in escaped.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Renders a Linux `systemd --user` unit launching `exe_path` with `--minimized`.
pub fn render_linux_systemd_unit(exe_path: &Path) -> String {
    let escaped_exe = escape_systemd_exec_arg(&exe_path.to_string_lossy());
    format!(
        "[Unit]\n\
         Description=Radar Desktop Client (System Tray, Zero-GPU Idle)\n\
         After=graphical-session.target network-online.target\n\
         PartOf=graphical-session.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={escaped_exe} {AUTOSTART_ARG}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         Environment=RUST_LOG=radar_desktop=info,radar_core=info\n\
         \n\
         [Install]\n\
         WantedBy=graphical-session.target\n"
    )
}

/// Parses an XDG autostart `.desktop` file to determine whether autostart is active.
pub fn parse_xdg_autostart_enabled(contents: &str) -> bool {
    let mut hidden = false;
    let mut gnome_enabled = true;
    let mut has_exec = false;
    for line in contents.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            match key.trim() {
                "Hidden" => hidden = val.trim().eq_ignore_ascii_case("true"),
                "X-GNOME-Autostart-enabled" => {
                    gnome_enabled = !val.trim().eq_ignore_ascii_case("false");
                }
                "Exec" => has_exec = !val.trim().is_empty(),
                _ => {}
            }
        }
    }
    has_exec && !hidden && gnome_enabled
}

fn is_posix_absolute(path: &Path) -> bool {
    path.is_absolute() || path.to_str().is_some_and(|s| s.starts_with('/'))
}

/// Resolves the XDG config root (`$XDG_CONFIG_HOME` when absolute, else `$HOME/.config`).
pub fn linux_config_dir(xdg_config_home: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home
        && is_posix_absolute(xdg)
    {
        return Some(xdg.to_path_buf());
    }
    home.filter(|h| is_posix_absolute(h))
        .map(|h| h.join(".config"))
}

/// Resolves the Linux XDG autostart entry path (`<config>/autostart/dev.radar.desktop.desktop`).
pub fn linux_xdg_autostart_path(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    linux_config_dir(xdg_config_home, home).map(|cfg| {
        cfg.join("autostart")
            .join(format!("{AUTOSTART_APP_ID}.desktop"))
    })
}

/// Resolves the Linux systemd user unit path (`<config>/systemd/user/radar-desktop.service`).
pub fn linux_systemd_user_unit_path(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    linux_config_dir(xdg_config_home, home).map(|cfg| {
        cfg.join("systemd")
            .join("user")
            .join(LINUX_SYSTEMD_UNIT_NAME)
    })
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Resolves the macOS per-user LaunchAgent plist path (`~/Library/LaunchAgents/dev.radar.desktop.plist`).
pub fn macos_launch_agent_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{AUTOSTART_APP_ID}.plist"))
}

/// Renders a macOS `LaunchAgent` plist launching `exe_path` with `--minimized` at login.
pub fn render_macos_launch_agent_plist(exe_path: &Path) -> String {
    let escaped_exe = xml_escape(&exe_path.to_string_lossy());
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
            "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n",
            "<dict>\n",
            "    <key>Label</key>\n",
            "    <string>{app_id}</string>\n",
            "    <key>ProgramArguments</key>\n",
            "    <array>\n",
            "        <string>{exe}</string>\n",
            "        <string>{arg}</string>\n",
            "    </array>\n",
            "    <key>RunAtLoad</key>\n",
            "    <true/>\n",
            "    <key>KeepAlive</key>\n",
            "    <false/>\n",
            "    <key>ProcessType</key>\n",
            "    <string>Interactive</string>\n",
            "</dict>\n",
            "</plist>\n",
        ),
        app_id = AUTOSTART_APP_ID,
        exe = escaped_exe,
        arg = AUTOSTART_ARG,
    )
}

/// Formats a Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` command string
/// launching `exe_path` with `--minimized`.
pub fn format_windows_run_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let escaped = raw.replace('"', r#"\""#);
    format!("\"{escaped}\" {AUTOSTART_ARG}")
}

#[cfg_attr(
    not(any(test, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
fn write_file_atomically(dest: &Path, contents: &str) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("autostart path has no parent directory: {}", dest.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("autostart");
    let tmp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    fs::write(&tmp, contents.as_bytes())
        .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to install {}: {err}", dest.display()));
    }
    Ok(())
}

#[cfg_attr(
    not(any(test, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to remove {}: {err}", path.display())),
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::process::Command;

    fn preferred_exe() -> Result<PathBuf, String> {
        if let Some(appimage) = std::env::var_os("APPIMAGE")
            && !appimage.is_empty()
        {
            return Ok(PathBuf::from(appimage));
        }
        std::env::current_exe().map_err(|e| format!("failed to resolve executable path: {e}"))
    }

    fn xdg_paths() -> (Option<PathBuf>, Option<PathBuf>) {
        (
            std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        )
    }

    fn is_systemd_user_enabled(xdg: Option<&Path>, home: Option<&Path>) -> bool {
        if let Some(cfg) = linux_config_dir(xdg, home) {
            let user_dir = cfg.join("systemd").join("user");
            for target in ["graphical-session.target.wants", "default.target.wants"] {
                let link = user_dir.join(target).join(LINUX_SYSTEMD_UNIT_NAME);
                if fs::symlink_metadata(&link).is_ok() {
                    return true;
                }
            }
        }
        Command::new("systemctl")
            .args(["--user", "is-enabled", "--quiet", LINUX_SYSTEMD_UNIT_NAME])
            .status()
            .is_ok_and(|st| st.success())
    }

    pub fn status() -> AutostartStatus {
        let (xdg, home) = xdg_paths();
        if is_systemd_user_enabled(xdg.as_deref(), home.as_deref()) {
            return AutostartStatus::Enabled(AutostartBackend::LinuxSystemdUser);
        }
        if let Some(path) = linux_xdg_autostart_path(xdg.as_deref(), home.as_deref())
            && let Ok(contents) = fs::read_to_string(&path)
            && parse_xdg_autostart_enabled(&contents)
        {
            return AutostartStatus::Enabled(AutostartBackend::LinuxXdgAutostart);
        }
        AutostartStatus::Disabled
    }

    pub fn set_enabled(enabled: bool) -> Result<AutostartStatus, String> {
        let (xdg, home) = xdg_paths();
        let xdg_entry = linux_xdg_autostart_path(xdg.as_deref(), home.as_deref())
            .ok_or_else(|| "cannot resolve XDG autostart directory (HOME unset)".to_string())?;
        let systemd_unit = linux_systemd_user_unit_path(xdg.as_deref(), home.as_deref());

        if enabled {
            // If the user already installed a systemd user unit, prefer enabling it to avoid
            // spawning duplicate login instances across systemd + XDG autostart.
            if let Some(ref unit_path) = systemd_unit
                && unit_path.is_file()
                && Command::new("systemctl")
                    .args(["--user", "enable", LINUX_SYSTEMD_UNIT_NAME])
                    .status()
                    .is_ok_and(|st| st.success())
            {
                let _ = remove_file_if_exists(&xdg_entry);
                return Ok(AutostartStatus::Enabled(AutostartBackend::LinuxSystemdUser));
            }
            let exe = preferred_exe()?;
            let entry = render_linux_xdg_autostart_entry(&exe);
            write_file_atomically(&xdg_entry, &entry)?;
            Ok(AutostartStatus::Enabled(
                AutostartBackend::LinuxXdgAutostart,
            ))
        } else {
            if is_systemd_user_enabled(xdg.as_deref(), home.as_deref()) {
                let _ = Command::new("systemctl")
                    .args(["--user", "disable", LINUX_SYSTEMD_UNIT_NAME])
                    .status();
            }
            remove_file_if_exists(&xdg_entry)?;
            Ok(AutostartStatus::Disabled)
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    fn plist_path() -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "cannot resolve ~/Library/LaunchAgents (HOME unset)".to_string())?;
        Ok(macos_launch_agent_path(&home))
    }

    pub fn status() -> AutostartStatus {
        let Ok(path) = plist_path() else {
            return AutostartStatus::Disabled;
        };
        if let Ok(contents) = fs::read_to_string(&path)
            && contents.contains(AUTOSTART_APP_ID)
            && contents.contains(AUTOSTART_ARG)
        {
            AutostartStatus::Enabled(AutostartBackend::MacosLaunchAgent)
        } else {
            AutostartStatus::Disabled
        }
    }

    pub fn set_enabled(enabled: bool) -> Result<AutostartStatus, String> {
        let path = plist_path()?;
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("failed to resolve executable path: {e}"))?;
            let plist = render_macos_launch_agent_plist(&exe);
            write_file_atomically(&path, &plist)?;
            Ok(AutostartStatus::Enabled(AutostartBackend::MacosLaunchAgent))
        } else {
            remove_file_if_exists(&path)?;
            Ok(AutostartStatus::Disabled)
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use rune::login_item::{
        LoginItemOptions, LoginItemStatus, disable_with, enable_with, status_with,
    };

    fn options() -> LoginItemOptions {
        LoginItemOptions::new()
            .app_id(AUTOSTART_APP_ID)
            .display_name(AUTOSTART_DISPLAY_NAME)
            .arg(AUTOSTART_ARG)
    }

    fn map_status(st: LoginItemStatus) -> AutostartStatus {
        match st {
            LoginItemStatus::Enabled => {
                AutostartStatus::Enabled(AutostartBackend::WindowsRegistryRun)
            }
            LoginItemStatus::RequiresApproval => {
                AutostartStatus::RequiresApproval(AutostartBackend::WindowsRegistryRun)
            }
            LoginItemStatus::Disabled
            | LoginItemStatus::NotFound
            | LoginItemStatus::Unsupported => AutostartStatus::Disabled,
        }
    }

    pub fn status() -> AutostartStatus {
        map_status(status_with(&options()))
    }

    pub fn set_enabled(enabled: bool) -> Result<AutostartStatus, String> {
        let opts = options();
        let res = if enabled {
            enable_with(&opts)
        } else {
            disable_with(&opts)
        };
        res.map(map_status)
            .map_err(|e| format!("failed to update Windows startup entry: {e}"))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use super::*;

    pub fn status() -> AutostartStatus {
        AutostartStatus::Disabled
    }

    pub fn set_enabled(_enabled: bool) -> Result<AutostartStatus, String> {
        Err("launch-at-login is not supported on this platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_xdg_autostart_renders_escaped_minimized_entry_and_parses_flags() {
        let exe = Path::new("/home/user/my apps (v1)/radar-desktop");
        let rendered = render_linux_xdg_autostart_entry(exe);
        assert!(rendered.contains("Exec=\"/home/user/my apps (v1)/radar-desktop\" --minimized"));
        assert!(rendered.contains("Icon=dev.radar.desktop"));
        assert!(rendered.contains("StartupWMClass=dev.radar.desktop"));
        assert!(parse_xdg_autostart_enabled(&rendered));

        let hidden = rendered.replace("Hidden=false", "Hidden=true");
        assert!(!parse_xdg_autostart_enabled(&hidden));

        let gnome_off = rendered.replace(
            "X-GNOME-Autostart-enabled=true",
            "X-GNOME-Autostart-enabled=false",
        );
        assert!(!parse_xdg_autostart_enabled(&gnome_off));

        let unit = render_linux_systemd_unit(exe);
        assert!(unit.contains("ExecStart=\"/home/user/my apps (v1)/radar-desktop\" --minimized"));
        assert!(unit.contains("WantedBy=graphical-session.target"));
    }

    #[test]
    fn macos_launch_agent_plist_escapes_xml_and_round_trips_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let plist_path = macos_launch_agent_path(dir.path());
        let expected_suffix = Path::new("Library")
            .join("LaunchAgents")
            .join("dev.radar.desktop.plist");
        assert!(plist_path.ends_with(&expected_suffix));

        let exe = Path::new("/Applications/Radar & Tools/Radar.app/Contents/MacOS/radar-desktop");
        let plist = render_macos_launch_agent_plist(exe);
        assert!(plist.contains("<string>dev.radar.desktop</string>"));
        assert!(plist.contains("Radar &amp; Tools"));
        assert!(plist.contains("<string>--minimized</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n    <true/>"));

        write_file_atomically(&plist_path, &plist).unwrap();
        assert_eq!(fs::read_to_string(&plist_path).unwrap(), plist);
        remove_file_if_exists(&plist_path).unwrap();
        assert!(!plist_path.exists());
        // Idempotent second removal.
        remove_file_if_exists(&plist_path).unwrap();
    }

    #[test]
    fn windows_run_command_quotes_executable_with_minimized_flag() {
        let cmd =
            format_windows_run_command(Path::new(r"C:\Program Files\Radar\radar-desktop.exe"));
        assert_eq!(
            cmd,
            r#""C:\Program Files\Radar\radar-desktop.exe" --minimized"#
        );
    }

    #[test]
    fn linux_config_paths_respect_xdg_config_home_and_home_fallback() {
        let xdg = Path::new("/tmp/custom-xdg");
        let home = Path::new("/home/tester");
        assert_eq!(
            linux_xdg_autostart_path(Some(xdg), Some(home)),
            Some(xdg.join("autostart").join("dev.radar.desktop.desktop"))
        );
        assert_eq!(
            linux_systemd_user_unit_path(None, Some(home)),
            Some(
                home.join(".config")
                    .join("systemd")
                    .join("user")
                    .join("radar-desktop.service")
            )
        );
    }

    #[test]
    fn memory_autostart_toggles_deterministically() {
        let store = MemoryAutostart::default();
        assert_eq!(store.status(), AutostartStatus::Disabled);
        let enabled = store.set_enabled(true).unwrap();
        assert!(enabled.is_enabled());
        assert_eq!(store.status(), enabled);
        assert_eq!(store.set_enabled(false).unwrap(), AutostartStatus::Disabled);
    }
}
