use rune::{WindowGeometry, WindowPlacement};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Default logical content size `(width, height)` used when no persisted window state exists.
pub const DEFAULT_WINDOW_SIZE: (f32, f32) = (1220.0, 760.0);

/// Minimum logical content size enforced by `AppSpec::min_size`.
pub const MIN_WINDOW_SIZE: (f32, f32) = (920.0, 580.0);

/// Debounce delay before flushing interactive window resize/move changes to disk.
pub const WINDOW_STATE_DEBOUNCE: Duration = Duration::from_millis(400);

/// Maximum time an initial restored maximized/full-screen expectation suppresses transient
/// unmaximized compositor samples on startup (e.g., Wayland compositors before first maximize
/// configure arrives).
pub const WINDOW_RESTORE_LATCH_TIMEOUT: Duration = Duration::from_secs(2);

/// Sanity upper bound for restored logical dimensions to guard against corrupt files.
const MAX_WINDOW_DIM: f32 = 16_384.0;

/// File name placed beside `desktop.db` for machine-local window geometry persistence.
pub const WINDOW_STATE_FILE_NAME: &str = "window-state.json";

/// Desktop-coordinate placement snapshot recorded via `App::on_placement` on platforms that
/// expose global window positions (X11, Windows, macOS). Omitted on Wayland.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PersistedDesktopPlacement {
    pub position: (i32, i32),
    pub content_position: (i32, i32),
    pub content_size: (u32, u32),
    pub scale: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<((i32, i32), (u32, u32))>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<((i32, i32), (u32, u32))>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_area: Option<((i32, i32), (u32, u32))>,
}

/// Machine-local main window state persisted across quit and reopen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedWindowState {
    /// Last normal (neither maximized nor full-screen) logical content width.
    pub width: f32,
    /// Last normal (neither maximized nor full-screen) logical content height.
    pub height: f32,
    /// Whether the window was maximized when last shown.
    #[serde(default)]
    pub maximized: bool,
    /// Whether the window was full screen when last shown.
    #[serde(default)]
    pub full_screen: bool,
    /// Platform global placement snapshot when available (X11, Windows, macOS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<PersistedDesktopPlacement>,
}

impl Default for PersistedWindowState {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_SIZE.0,
            height: DEFAULT_WINDOW_SIZE.1,
            maximized: false,
            full_screen: false,
            placement: None,
        }
    }
}

fn sanitize_logical_size(width: f32, height: f32) -> (f32, f32) {
    let w = if width.is_finite() && width > 0.0 {
        width.clamp(MIN_WINDOW_SIZE.0, MAX_WINDOW_DIM)
    } else {
        DEFAULT_WINDOW_SIZE.0
    };
    let h = if height.is_finite() && height > 0.0 {
        height.clamp(MIN_WINDOW_SIZE.1, MAX_WINDOW_DIM)
    } else {
        DEFAULT_WINDOW_SIZE.1
    };
    (w, h)
}

fn sanitize_scale(scale: f64) -> Option<f64> {
    (scale.is_finite() && scale > 0.0 && scale <= 16.0).then_some(scale)
}

/// Derives the `window-state.json` path sitting beside `db_path`, keeping isolated
/// `RADAR_DB_PATH` test launches completely separate from the user's real window state.
pub fn window_state_path_for_db(db_path: &Path) -> PathBuf {
    match db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(WINDOW_STATE_FILE_NAME),
        _ => PathBuf::from(WINDOW_STATE_FILE_NAME),
    }
}

impl PersistedWindowState {
    /// Returns a sanitized copy with valid bounded logical dimensions and scale.
    pub fn sanitized(&self) -> Self {
        let (width, height) = sanitize_logical_size(self.width, self.height);
        let placement = self.placement.filter(|p| {
            sanitize_scale(p.scale).is_some() && p.content_size.0 > 0 && p.content_size.1 > 0
        });
        Self {
            width,
            height,
            maximized: self.maximized,
            full_screen: self.full_screen,
            placement,
        }
    }

    /// Loads saved window state from `path`, falling back to defaults when missing or corrupt.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes)
            .map(|s| s.sanitized())
            .unwrap_or_else(|err| {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "ignoring corrupt persisted window state; using defaults"
                );
                Self::default()
            })
    }

    /// Atomically writes window state JSON to `path` (`write tmp -> sync_all -> rename`).
    pub fn save_atomic(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.sanitized();
        let json = serde_json::to_vec_pretty(&clean)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let tmp_name = format!(
            ".{WINDOW_STATE_FILE_NAME}.{}.{}.tmp",
            std::process::id(),
            rand::random::<u32>()
        );
        let tmp_path = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
            _ => PathBuf::from(tmp_name),
        };
        let write_res = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(&json)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    /// Converts this snapshot into a Rune [`WindowPlacement`] when desktop coordinates exist
    /// (X11, Windows, macOS). Returns `None` on Wayland-saved snapshots so the caller applies
    /// logical size + `.maximized(...)` + `.full_screen(...)` directly.
    pub fn to_rune_placement(&self) -> Option<WindowPlacement> {
        let p = self.placement?;
        let scale = sanitize_scale(p.scale)?;
        if p.content_size.0 == 0 || p.content_size.1 == 0 {
            return None;
        }
        Some(WindowPlacement {
            position: p.position,
            content_position: p.content_position,
            content_size: p.content_size,
            scale,
            maximized: self.maximized,
            minimized: false,
            full_screen: self.full_screen,
            restore: p.restore,
            display: p.display,
            work_area: p.work_area,
        })
    }

    /// Updates from a cross-platform [`WindowGeometry`] sample (works on Wayland, X11, Windows,
    /// and macOS). Returns `(changed, state_flag_flipped)`.
    ///
    /// - Ignores samples without an assigned output or with zero/invalid dimensions or scale so
    ///   pre-configure creation samples never clobber a restored maximized/full-screen state.
    /// - Preserves the last normal (floating) logical size while maximized or full screen so
    ///   unmaximizing after relaunch restores the user's normal window size.
    pub fn apply_geometry(&mut self, geometry: WindowGeometry) -> (bool, bool) {
        if !geometry.has_output || geometry.physical_size.0 == 0 || geometry.physical_size.1 == 0 {
            return (false, false);
        }
        let Some(scale) = sanitize_scale(geometry.scale_factor) else {
            return (false, false);
        };

        let mut next = self.clone();
        next.maximized = geometry.maximized;
        next.full_screen = geometry.full_screen;

        if !geometry.maximized && !geometry.full_screen {
            let logical_w = (geometry.physical_size.0 as f64 / scale).round() as f32;
            let logical_h = (geometry.physical_size.1 as f64 / scale).round() as f32;
            let (w, h) = sanitize_logical_size(logical_w, logical_h);
            next.width = w;
            next.height = h;
        }

        let state_flag_flipped =
            next.maximized != self.maximized || next.full_screen != self.full_screen;
        let changed = next != *self;
        if changed {
            *self = next;
        }
        (changed, state_flag_flipped)
    }

    /// Updates from a full [`WindowPlacement`] sample (fires on X11, Windows, and macOS).
    /// Returns `(changed, state_flag_flipped)`.
    ///
    /// Ignores minimized snapshots so reopening always restores a visible window.
    pub fn apply_placement(&mut self, placement: WindowPlacement) -> (bool, bool) {
        if placement.minimized || placement.content_size.0 == 0 || placement.content_size.1 == 0 {
            return (false, false);
        }
        let Some(scale) = sanitize_scale(placement.scale) else {
            return (false, false);
        };

        let mut next = self.clone();
        next.maximized = placement.maximized;
        next.full_screen = placement.full_screen;

        if let Some((_, (rw, rh))) = placement.restore
            && rw > 0
            && rh > 0
        {
            let logical_w = (rw as f64 / scale).round() as f32;
            let logical_h = (rh as f64 / scale).round() as f32;
            let (w, h) = sanitize_logical_size(logical_w, logical_h);
            next.width = w;
            next.height = h;
        } else if !placement.maximized && !placement.full_screen {
            let logical_w = (placement.content_size.0 as f64 / scale).round() as f32;
            let logical_h = (placement.content_size.1 as f64 / scale).round() as f32;
            let (w, h) = sanitize_logical_size(logical_w, logical_h);
            next.width = w;
            next.height = h;
        }

        next.placement = Some(PersistedDesktopPlacement {
            position: placement.position,
            content_position: placement.content_position,
            content_size: placement.content_size,
            scale,
            restore: placement.restore,
            display: placement.display,
            work_area: placement.work_area,
        });

        let state_flag_flipped =
            next.maximized != self.maximized || next.full_screen != self.full_screen;
        let changed = next != *self;
        if changed {
            *self = next;
        }
        (changed, state_flag_flipped)
    }
}

/// Stateful controller coordinating startup restore protection, debounced resize writes,
/// and immediate flushes on maximize/full-screen transitions, tray hide, and quit.
#[derive(Debug, Default)]
pub struct WindowStateController {
    path: Option<PathBuf>,
    state: PersistedWindowState,
    dirty: bool,
    last_change: Option<Instant>,
    awaiting_restore: Option<(bool, bool, Instant)>,
}

impl WindowStateController {
    pub fn disabled() -> Self {
        Self::default()
    }

    pub fn new(path: PathBuf, initial: PersistedWindowState) -> Self {
        let state = initial.sanitized();
        let awaiting_restore = (state.maximized || state.full_screen)
            .then(|| (state.maximized, state.full_screen, Instant::now()));
        Self {
            path: Some(path),
            state,
            dirty: false,
            last_change: None,
            awaiting_restore,
        }
    }

    pub fn current(&self) -> &PersistedWindowState {
        &self.state
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Re-arms the startup maximize/full-screen latch when reopening the window from tray.
    pub fn on_window_opened(&mut self, now: Instant) {
        if self.state.maximized || self.state.full_screen {
            self.awaiting_restore = Some((self.state.maximized, self.state.full_screen, now));
        }
    }

    fn latch_blocks_flags(&mut self, maximized: bool, full_screen: bool, now: Instant) -> bool {
        let Some((want_max, want_fs, armed_at)) = self.awaiting_restore else {
            return false;
        };
        if maximized == want_max && full_screen == want_fs {
            self.awaiting_restore = None;
            return false;
        }
        if now.duration_since(armed_at) >= WINDOW_RESTORE_LATCH_TIMEOUT {
            self.awaiting_restore = None;
            return false;
        }
        true
    }

    /// Processes a cross-platform [`WindowGeometry`] update. Flushes immediately when
    /// `maximized` or `full_screen` flips; debounces pure size changes.
    pub fn handle_geometry(&mut self, geometry: WindowGeometry, now: Instant) {
        if self.path.is_none() || !geometry.has_output {
            return;
        }
        if self.latch_blocks_flags(geometry.maximized, geometry.full_screen, now) {
            return;
        }
        let (changed, state_flipped) = self.state.apply_geometry(geometry);
        self.record_change(changed, state_flipped, now);
    }

    /// Processes a full [`WindowPlacement`] update (X11, Windows, macOS). Flushes immediately
    /// when `maximized` or `full_screen` flips; debounces move/resize changes.
    pub fn handle_placement(&mut self, placement: WindowPlacement, now: Instant) {
        if self.path.is_none() || placement.minimized {
            return;
        }
        if self.latch_blocks_flags(placement.maximized, placement.full_screen, now) {
            return;
        }
        let (changed, state_flipped) = self.state.apply_placement(placement);
        self.record_change(changed, state_flipped, now);
    }

    fn record_change(&mut self, changed: bool, state_flipped: bool, now: Instant) {
        if !changed {
            return;
        }
        self.dirty = true;
        self.last_change = Some(now);
        if state_flipped {
            self.flush_now();
        }
    }

    /// Flushes if the debounce interval has elapsed. Returns the remaining duration when a
    /// pending debounced write still needs a wake.
    pub fn flush_if_due(&mut self, now: Instant) -> Option<Duration> {
        if !self.dirty {
            return None;
        }
        let last = self.last_change?;
        let elapsed = now.duration_since(last);
        if elapsed >= WINDOW_STATE_DEBOUNCE {
            self.flush_now();
            None
        } else {
            Some(WINDOW_STATE_DEBOUNCE - elapsed)
        }
    }

    /// Immediately persists pending window state to disk (idempotent when clean).
    pub fn flush_now(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(path) = self.path.as_deref() else {
            return;
        };
        if let Err(err) = self.state.save_atomic(path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to persist window state"
            );
            return;
        }
        self.dirty = false;
        self.last_change = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn geo(w: u32, h: u32, scale: f64, has_output: bool, max: bool, fs: bool) -> WindowGeometry {
        WindowGeometry::from_parts((w, h), scale, has_output, max, fs)
    }

    #[test]
    fn wayland_geometry_preserves_normal_size_while_maximized_or_fullscreen() {
        let mut st = PersistedWindowState::default();
        assert_eq!(
            st.apply_geometry(geo(1400, 900, 1.0, false, false, false)),
            (false, false)
        );

        assert_eq!(
            st.apply_geometry(geo(1400, 900, 1.0, true, false, false)),
            (true, false)
        );
        assert_eq!(
            (st.width, st.height, st.maximized, st.full_screen),
            (1400.0, 900.0, false, false)
        );

        assert_eq!(
            st.apply_geometry(geo(2560, 1440, 1.25, true, true, false)),
            (true, true)
        );
        assert_eq!(
            (st.width, st.height, st.maximized, st.full_screen),
            (1400.0, 900.0, true, false)
        );

        assert_eq!(
            st.apply_geometry(geo(2560, 1440, 1.25, true, true, true)),
            (true, true)
        );
        assert_eq!(
            (st.width, st.height, st.maximized, st.full_screen),
            (1400.0, 900.0, true, true)
        );

        assert_eq!(
            st.apply_geometry(geo(1600, 1000, 1.25, true, false, false)),
            (true, true)
        );
        assert_eq!(
            (st.width, st.height, st.maximized, st.full_screen),
            (1280.0, 800.0, false, false)
        );
    }

    #[test]
    fn desktop_placement_records_position_uses_restore_frame_and_ignores_minimized() {
        let mut st = PersistedWindowState::default();
        let minimized = WindowPlacement {
            position: (-32000, -32000),
            content_position: (-32000, -32000),
            content_size: (100, 40),
            scale: 1.0,
            maximized: false,
            minimized: true,
            full_screen: false,
            restore: None,
            display: None,
            work_area: None,
        };
        assert_eq!(st.apply_placement(minimized), (false, false));

        let maximized = WindowPlacement {
            position: (0, 0),
            content_position: (0, 0),
            content_size: (2560, 1400),
            scale: 1.0,
            maximized: true,
            minimized: false,
            full_screen: false,
            restore: Some(((120, 80), (1500, 920))),
            display: Some(((0, 0), (2560, 1440))),
            work_area: Some(((0, 0), (2560, 1400))),
        };
        assert_eq!(st.apply_placement(maximized), (true, true));
        assert_eq!((st.width, st.height), (1500.0, 920.0));
        assert!(st.maximized);
        let wp = st.to_rune_placement().expect("expected rune placement");
        assert_eq!(wp.position, (0, 0));
        assert_eq!(wp.restore, Some(((120, 80), (1500, 920))));
        assert!(wp.maximized);
        assert!(!wp.minimized);
    }

    #[test]
    fn atomic_save_load_round_trip_and_corrupt_fallback() {
        let dir = TempDir::new().unwrap();
        let path = window_state_path_for_db(&dir.path().join("desktop.db"));
        assert_eq!(path, dir.path().join(WINDOW_STATE_FILE_NAME));

        let saved = PersistedWindowState {
            width: 1440.0,
            height: 920.0,
            maximized: true,
            full_screen: false,
            placement: None,
        };
        saved.save_atomic(&path).unwrap();
        let loaded = PersistedWindowState::load(&path);
        assert_eq!(loaded, saved);
        assert_eq!(loaded.to_rune_placement(), None);

        fs::write(&path, r#"{"width":10,"height":-5,"maximized":true}"#).unwrap();
        let clamped = PersistedWindowState::load(&path);
        assert_eq!(
            (clamped.width, clamped.height),
            (MIN_WINDOW_SIZE.0, DEFAULT_WINDOW_SIZE.1)
        );
        assert!(clamped.maximized);

        fs::write(&path, b"{not valid json").unwrap();
        assert_eq!(
            PersistedWindowState::load(&path),
            PersistedWindowState::default()
        );
    }

    #[test]
    fn controller_latch_protects_startup_maximize_and_debounces_resizes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(WINDOW_STATE_FILE_NAME);
        let initial = PersistedWindowState {
            width: 1360.0,
            height: 860.0,
            maximized: true,
            full_screen: false,
            placement: None,
        };
        let mut ctrl = WindowStateController::new(path.clone(), initial);
        let t0 = Instant::now();

        ctrl.handle_geometry(geo(1360, 860, 1.0, true, false, false), t0);
        assert!(ctrl.current().maximized);
        assert!(!path.exists());

        ctrl.handle_geometry(
            geo(1920, 1040, 1.0, true, true, false),
            t0 + Duration::from_millis(50),
        );
        assert!(ctrl.current().maximized);

        let t1 = t0 + Duration::from_millis(200);
        ctrl.handle_geometry(geo(1360, 860, 1.0, true, false, false), t1);
        assert!(!ctrl.current().maximized);
        assert!(!ctrl.is_dirty());
        assert!(!PersistedWindowState::load(&path).maximized);

        let t2 = t1 + Duration::from_millis(50);
        ctrl.handle_geometry(geo(1500, 900, 1.0, true, false, false), t2);
        assert!(ctrl.is_dirty());
        assert!(ctrl.flush_if_due(t2 + Duration::from_millis(100)).is_some());
        assert_eq!(PersistedWindowState::load(&path).width, 1360.0);

        assert!(ctrl.flush_if_due(t2 + WINDOW_STATE_DEBOUNCE).is_none());
        assert!(!ctrl.is_dirty());
        assert_eq!(PersistedWindowState::load(&path).width, 1500.0);
        assert_eq!(PersistedWindowState::load(&path).height, 900.0);
    }
}
