use radar_core::{
    BrowserFallback, BrowserFallbackConfig, BrowserFallbackError, HttpRequest, HttpTransport,
    WreqTransport, wait_script_for_url,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const WINDOWS_CHROME149_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";
const MOSTAQL_WAIT: &str = r#"document.readyState === "complete" && document.querySelectorAll("tr.project-row a[href*='/project/'], div.project-row a[href*='/project/'], li.project-row a[href*='/project/']").length > 0"#;
const KHAMSAT_WAIT: &str = r#"document.readyState === "complete" && document.querySelectorAll("ol#requests li[id^='request-'], ol#topics li[id^='topic-']").length > 0"#;

struct CapturedRequest {
    headers: BTreeMap<String, String>,
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> CapturedRequest {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk).await.expect("read request bytes");
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let raw = String::from_utf8_lossy(&buf);
    let mut lines = raw.split("\r\n");
    let _request_line = lines.next().unwrap_or_default();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    CapturedRequest { headers }
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status_line: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!("HTTP/1.1 {status_line}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream
        .write_all(head.as_bytes())
        .await
        .expect("write response headers");
    stream.write_all(body).await.expect("write response body");
    let _ = stream.shutdown().await;
}

enum FakeMoliBehavior {
    Normal,
    OverlapCheck {
        busy_dir: PathBuf,
        overlap_file: PathBuf,
        sleep_ms: u64,
    },
    Hang,
}

#[cfg(unix)]
fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

#[cfg(windows)]
const FAKE_MOLI_WIN_SRC: &str = r#"
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

fn main() {
    let cfg_path = std::env::current_exe()
        .expect("current_exe")
        .with_extension("cfg");
    let cfg = fs::read_to_string(&cfg_path).expect("read fake-moli cfg");
    let mut lines = cfg.lines();
    let log_path = PathBuf::from(lines.next().expect("log_path"));
    let json_path = PathBuf::from(lines.next().expect("json_path"));
    let jar_path = PathBuf::from(lines.next().expect("jar_path"));
    let mode = lines.next().unwrap_or("normal");
    let busy_dir = lines.next().unwrap_or("").to_string();
    let overlap_file = lines.next().unwrap_or("").to_string();
    let sleep_ms: u64 = lines.next().unwrap_or("0").parse().unwrap_or(0);

    let mut log_lines: Vec<String> = Vec::new();
    let mut cookie_jar = String::new();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cookie-jar" if i + 1 < args.len() => {
                cookie_jar = args[i + 1].clone();
                i += 2;
            }
            "--wait-script" if i + 1 < args.len() => {
                log_lines.push(format!("wait={}", args[i + 1]));
                i += 2;
            }
            "--user-agent" if i + 1 < args.len() => {
                log_lines.push(format!("ua={}", args[i + 1]));
                i += 2;
            }
            "--accept-lang" if i + 1 < args.len() => {
                log_lines.push(format!("lang={}", args[i + 1]));
                i += 2;
            }
            "--timeout-ms" if i + 1 < args.len() => {
                log_lines.push(format!("timeout={}", args[i + 1]));
                i += 2;
            }
            "--dump" if i + 1 < args.len() => {
                log_lines.push(format!("dump={}", args[i + 1]));
                i += 2;
            }
            flag @ ("--disable-css" | "--disable-subframes") => {
                log_lines.push(format!("flag={flag}"));
                i += 1;
            }
            arg if arg.starts_with("http://") || arg.starts_with("https://") => {
                log_lines.push(format!("url={arg}"));
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    log_lines.push("launch".to_string());

    let mut log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .expect("open log file");
    for line in &log_lines {
        writeln!(log_file, "{line}").expect("write log line");
    }
    drop(log_file);

    match mode {
        "overlap" => {
            let busy = PathBuf::from(&busy_dir);
            if fs::create_dir(&busy).is_err() {
                let mut f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&overlap_file)
                    .expect("open overlap file");
                let _ = writeln!(f, "overlap");
            }
            std::thread::sleep(Duration::from_millis(sleep_ms));
            let _ = fs::remove_dir(&busy);
        }
        "hang" => loop {
            std::thread::sleep(Duration::from_secs(60));
        },
        _ => {}
    }

    if !cookie_jar.is_empty() && jar_path.is_file() {
        let jar_bytes = fs::read(&jar_path).expect("read jar fixture");
        fs::write(&cookie_jar, jar_bytes).expect("write cookie jar");
    }
    let json_bytes = fs::read(&json_path).expect("read json fixture");
    std::io::stdout()
        .write_all(&json_bytes)
        .expect("write stdout");
}
"#;

#[cfg(windows)]
fn compiled_fake_moli_template() -> &'static PathBuf {
    use std::sync::OnceLock;
    static TEMPLATE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &TEMPLATE
        .get_or_init(|| {
            let dir = tempdir().expect("create fake-moli build tempdir");
            let src = dir.path().join("fake_moli.rs");
            let exe = dir.path().join("fake_moli_template.exe");
            fs::write(&src, FAKE_MOLI_WIN_SRC).expect("write fake_moli.rs");
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            let status = std::process::Command::new(rustc)
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .status()
                .expect("spawn rustc for fake_moli helper");
            assert!(
                status.success(),
                "failed to compile Windows fake_moli helper"
            );
            (dir, exe)
        })
        .1
}

/// Writes a cross-platform fake `moli` executable that records arguments and returns the
/// configured JSON dump.
fn fake_moli(
    dir: &Path,
    response: &serde_json::Value,
    cookie_jar: &str,
    behavior: FakeMoliBehavior,
) -> (PathBuf, PathBuf) {
    let json_path = dir.join("moli-response.json");
    let jar_fixture = dir.join("moli-jar-fixture.txt");
    let log_path = dir.join("moli-args.log");

    fs::write(
        &json_path,
        serde_json::to_string(response).expect("serialize fake moli response"),
    )
    .expect("write fake moli json");
    fs::write(&jar_fixture, cookie_jar).expect("write fake cookie jar fixture");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script_path = dir.join("fake-moli.sh");
        let extra_script = match behavior {
            FakeMoliBehavior::Normal => String::new(),
            FakeMoliBehavior::OverlapCheck {
                busy_dir,
                overlap_file,
                sleep_ms,
            } => format!(
                "if ! mkdir {} 2>/dev/null; then echo overlap >> {}; fi\nsleep {:.3}\nrmdir {} 2>/dev/null || true\n",
                shell_quote(&busy_dir),
                shell_quote(&overlap_file),
                (sleep_ms as f64) / 1000.0,
                shell_quote(&busy_dir),
            ),
            FakeMoliBehavior::Hang => "while :; do :; done\n".to_string(),
        };

        let mut script = String::new();
        script.push_str("#!/bin/sh\nset -u\n");
        script.push_str(&format!("LOG={}\n", shell_quote(&log_path)));
        script.push_str(&format!("JSON={}\n", shell_quote(&json_path)));
        script.push_str(&format!("JAR={}\n", shell_quote(&jar_fixture)));
        script.push_str("log() { printf '%s\\n' \"$1\" >> \"$LOG\"; }\n");
        script.push_str("cookie_jar=\"\"\n");
        script.push_str(
            r#"while [ "$#" -gt 0 ]; do
  case "$1" in
    --cookie-jar) cookie_jar="$2"; shift 2 ;;
    --wait-script) log "wait=$2"; shift 2 ;;
    --user-agent) log "ua=$2"; shift 2 ;;
    --accept-lang) log "lang=$2"; shift 2 ;;
    --timeout-ms) log "timeout=$2"; shift 2 ;;
    --dump) log "dump=$2"; shift 2 ;;
    --disable-css|--disable-subframes) log "flag=$1"; shift ;;
    http://*|https://*) log "url=$1"; shift ;;
    *) shift ;;
  esac
done
log "launch"
"#,
        );
        script.push_str(&extra_script);
        script.push_str(
            "if [ -n \"$cookie_jar\" ] && [ -f \"$JAR\" ]; then cat \"$JAR\" > \"$cookie_jar\"; fi\n",
        );
        script.push_str("cat \"$JSON\"\n");

        fs::write(&script_path, script).expect("write fake moli script");
        let mut permissions = fs::metadata(&script_path)
            .expect("stat fake moli")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script_path, permissions).expect("chmod fake moli");
        (script_path, log_path)
    }

    #[cfg(windows)]
    {
        let exe_path = dir.join("fake-moli.exe");
        let cfg_path = dir.join("fake-moli.cfg");
        fs::copy(compiled_fake_moli_template(), &exe_path).expect("copy fake-moli.exe");
        let (mode, busy_dir, overlap_file, sleep_ms) = match behavior {
            FakeMoliBehavior::Normal => ("normal", String::new(), String::new(), 0),
            FakeMoliBehavior::OverlapCheck {
                busy_dir,
                overlap_file,
                sleep_ms,
            } => (
                "overlap",
                busy_dir.to_string_lossy().into_owned(),
                overlap_file.to_string_lossy().into_owned(),
                sleep_ms,
            ),
            FakeMoliBehavior::Hang => ("hang", String::new(), String::new(), 0),
        };
        let cfg = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            log_path.display(),
            json_path.display(),
            jar_fixture.display(),
            mode,
            busy_dir,
            overlap_file,
            sleep_ms
        );
        fs::write(&cfg_path, cfg).expect("write fake-moli.cfg");
        (exe_path, log_path)
    }
}

fn read_log(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[tokio::test]
async fn moli_fetch_uses_matching_headers_flags_and_marketplace_wait_scripts() {
    let dir = tempdir().unwrap();
    let response = json!({
        "final_url": "https://mostaql.com/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": "<html><body><div class=\"project-row\">real job</div></body></html>"
    });
    let (script_path, log_path) = fake_moli(
        dir.path(),
        &response,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Normal,
    );

    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));

    let mostaql = fallback
        .fetch("https://mostaql.com/projects")
        .await
        .expect("mostaql fake fallback");
    assert_eq!(mostaql.response.status, 200);
    assert!(mostaql.response.body.contains("real job"));

    let khamsat = fallback
        .fetch("https://khamsat.com/requests")
        .await
        .expect("khamsat fake fallback");
    assert_eq!(khamsat.response.status, 200);

    let log = read_log(&log_path);
    assert!(
        log.lines()
            .any(|line| line == format!("wait={MOSTAQL_WAIT}")),
        "expected tested Mostaql wait script in log, got:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line == format!("wait={KHAMSAT_WAIT}")),
        "expected tested Khamsat wait script in log, got:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line == format!("ua={WINDOWS_CHROME149_UA}"))
    );
    assert!(log.lines().any(|line| line == "lang=ar,en-US,en"));
    assert!(log.lines().any(|line| line == "dump=json"));
    assert!(log.lines().any(|line| line == "flag=--disable-css"));
    assert!(log.lines().any(|line| line == "flag=--disable-subframes"));
    assert!(log.lines().any(|line| line == "timeout=5000"));
    assert!(
        log.lines()
            .any(|line| line == "url=https://mostaql.com/projects")
    );
    assert!(
        log.lines()
            .any(|line| line == "url=https://khamsat.com/requests")
    );
    assert_eq!(log.lines().filter(|line| *line == "launch").count(), 2);
}

#[tokio::test]
async fn fallback_recovers_challenge_imports_cookies_and_next_request_uses_wreq_cookie() {
    let dir = tempdir().unwrap();
    let browser_html = "<html><body><div class=\"project-row\">browser job</div></body></html>";
    let server_html = "<html><body><div class=\"project-row\">server job</div></body></html>";
    let response = json!({
        "final_url": "http://127.0.0.1/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": browser_html
    });
    let cookie_jar = "\
# Netscape HTTP Cookie File
127.0.0.1\tFALSE\t/\tFALSE\t9999999999\tradar_fallback\tsolved
";
    let (script_path, log_path) =
        fake_moli(dir.path(), &response, cookie_jar, FakeMoliBehavior::Normal);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let observed_cookies = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let observed_srv = Arc::clone(&observed_cookies);

    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut stream).await;
            let cookie = req.headers.get("cookie").cloned();
            let solved = cookie
                .as_deref()
                .is_some_and(|value| value.contains("radar_fallback=solved"));
            observed_srv.lock().unwrap().push(cookie);

            if solved {
                write_http_response(
                    &mut stream,
                    "200 OK",
                    &[("Content-Type", "text/html; charset=utf-8")],
                    server_html.as_bytes(),
                )
                .await;
            } else {
                write_http_response(
                    &mut stream,
                    "202 Accepted",
                    &[
                        ("Content-Type", "text/html; charset=UTF-8"),
                        ("x-amzn-waf-action", "challenge"),
                        ("server", "awselb/2.0"),
                    ],
                    b"<html><body>AWS WAF challenge</body></html>",
                )
                .await;
            }
        }
    });

    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));
    let transport = WreqTransport::chrome_default()
        .unwrap()
        .with_browser_fallback(Some(fallback));

    let first = transport
        .get(HttpRequest::get(format!("http://{addr}/projects")))
        .await
        .unwrap();
    assert_eq!(first.status, 200);
    assert!(
        first.body.contains("browser job"),
        "expected fallback browser HTML, got {}",
        first.body
    );

    let second = transport
        .get(HttpRequest::get(format!("http://{addr}/projects")))
        .await
        .unwrap();
    assert_eq!(second.status, 200);
    assert!(
        second.body.contains("server job"),
        "expected Wreq request with imported cookie to bypass challenge, got {}",
        second.body
    );
    srv.await.unwrap();

    let cookies = observed_cookies.lock().unwrap();
    assert_eq!(cookies.len(), 2);
    assert!(
        cookies[1]
            .as_deref()
            .is_some_and(|value| value.contains("radar_fallback=solved")),
        "expected imported cookie on second request, observed {cookies:?}"
    );

    let log = read_log(&log_path);
    assert_eq!(
        log.lines().filter(|line| *line == "launch").count(),
        1,
        "fallback browser should launch once then reuse imported cookies:\n{log}"
    );
}

#[tokio::test]
async fn fallback_rejects_http_202_and_does_not_import_its_cookies() {
    let dir = tempdir().unwrap();
    let response = json!({
        "final_url": "http://127.0.0.1/projects",
        "status": 202,
        "headers": [
            {"name": "Content-Type", "value": "text/html; charset=UTF-8"},
            {"name": "x-amzn-waf-action", "value": "challenge"}
        ],
        "html": "<html><body>AWS WAF challenge</body></html>"
    });
    let cookie_jar = "\
# Netscape HTTP Cookie File
127.0.0.1\tFALSE\t/\tFALSE\t9999999999\tradar_fallback\tshould_not_import
";
    let (script_path, log_path) =
        fake_moli(dir.path(), &response, cookie_jar, FakeMoliBehavior::Normal);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let observed_cookies = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let observed_srv = Arc::clone(&observed_cookies);

    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut stream).await;
            observed_srv
                .lock()
                .unwrap()
                .push(req.headers.get("cookie").cloned());
            write_http_response(
                &mut stream,
                "202 Accepted",
                &[
                    ("Content-Type", "text/html; charset=UTF-8"),
                    ("x-amzn-waf-action", "challenge"),
                    ("server", "awselb/2.0"),
                ],
                b"<html><body>plain challenge</body></html>",
            )
            .await;
        }
    });

    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));
    let transport = WreqTransport::chrome_default()
        .unwrap()
        .with_browser_fallback(Some(fallback));

    for _ in 0..2 {
        let resp = transport
            .get(HttpRequest::get(format!("http://{addr}/projects")))
            .await
            .unwrap();
        assert_eq!(resp.status, 202);
        assert_eq!(resp.header("x-amzn-waf-action"), Some("challenge"));
        assert!(resp.body.contains("plain challenge"));
    }
    srv.await.unwrap();

    let cookies = observed_cookies.lock().unwrap();
    assert!(
        cookies.iter().all(Option::is_none),
        "cookies from rejected HTTP 202 fallback must not be imported, observed {cookies:?}"
    );
    let log = read_log(&log_path);
    assert_eq!(log.lines().filter(|line| *line == "launch").count(), 2);
}

#[tokio::test]
async fn fallback_rejects_http_200_challenge_html() {
    let dir = tempdir().unwrap();
    let response = json!({
        "final_url": "https://mostaql.com/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=UTF-8"}],
        "html": "<html><head><script>window.gokuProps = {};</script></head><body></body></html>"
    });
    let (script_path, _) = fake_moli(
        dir.path(),
        &response,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Normal,
    );
    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));

    let err = fallback
        .fetch("https://mostaql.com/projects")
        .await
        .expect_err("challenge HTML must be rejected even with HTTP 200");
    assert!(
        matches!(err, BrowserFallbackError::Challenge),
        "expected Challenge error, got {err:?}"
    );
}

#[tokio::test]
async fn single_flight_lock_serializes_concurrent_browser_launches() {
    let dir = tempdir().unwrap();
    let busy_dir = dir.path().join("moli-busy");
    let overlap_file = dir.path().join("moli-overlap");
    let response = json!({
        "final_url": "https://mostaql.com/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": "<html><body><div class=\"project-row\">real job</div></body></html>"
    });
    let (script_path, log_path) = fake_moli(
        dir.path(),
        &response,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::OverlapCheck {
            busy_dir,
            overlap_file: overlap_file.clone(),
            sleep_ms: 250,
        },
    );
    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));

    let first = fallback.clone();
    let second = fallback.clone();
    let (r1, r2) = tokio::join!(
        first.fetch("https://mostaql.com/projects"),
        second.fetch("https://khamsat.com/requests")
    );
    assert!(r1.is_ok(), "first fetch failed: {r1:?}");
    assert!(r2.is_ok(), "second fetch failed: {r2:?}");
    assert!(
        !overlap_file.exists(),
        "browser launches overlapped despite single-flight lock"
    );
    let log = read_log(&log_path);
    assert_eq!(log.lines().filter(|line| *line == "launch").count(), 2);
}

#[tokio::test]
async fn process_timeout_kills_hanging_browser_process() {
    let dir = tempdir().unwrap();
    let response = json!({
        "final_url": "https://mostaql.com/projects",
        "status": 200,
        "headers": [],
        "html": "<html><body><div class=\"project-row\">real job</div></body></html>"
    });
    let (script_path, _) = fake_moli(
        dir.path(),
        &response,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Hang,
    );
    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(1), Duration::from_millis(200));

    let started = Instant::now();
    let result = fallback.fetch("https://mostaql.com/projects").await;
    let elapsed = started.elapsed();

    assert!(
        matches!(result, Err(BrowserFallbackError::Timeout(_))),
        "expected timeout error, got {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "process timeout took too long: {elapsed:?}"
    );
}

#[tokio::test]
async fn live_reload_enables_from_disabled_startup_switches_path_and_updates_timeouts() {
    let dir = tempdir().unwrap();
    let dir_a = dir.path().join("a");
    let dir_b = dir.path().join("b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let resp_a = json!({
        "final_url": "http://127.0.0.1/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": "<html><body><div class=\"project-row\">from binary A</div></body></html>"
    });
    let resp_b = json!({
        "final_url": "http://127.0.0.1/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": "<html><body><div class=\"project-row\">from binary B</div></body></html>"
    });
    let (script_a, log_a) = fake_moli(
        &dir_a,
        &resp_a,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Normal,
    );
    let (script_b, log_b) = fake_moli(
        &dir_b,
        &resp_b,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Normal,
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut stream).await;
            write_http_response(
                &mut stream,
                "202 Accepted",
                &[
                    ("Content-Type", "text/html; charset=UTF-8"),
                    ("x-amzn-waf-action", "challenge"),
                    ("server", "awselb/2.0"),
                ],
                b"<html><body>AWS WAF challenge</body></html>",
            )
            .await;
        }
    });

    // Attach BrowserFallback while disabled at startup (no restart required).
    let fallback = BrowserFallback::disabled();
    let transport = WreqTransport::chrome_default()
        .unwrap()
        .with_browser_fallback(Some(fallback.clone()));

    let r_disabled = transport
        .get(HttpRequest::get(format!("http://{addr}/projects")))
        .await
        .unwrap();
    assert_eq!(r_disabled.status, 202);
    assert!(read_log(&log_a).is_empty());

    // Enable live with binary A and readiness timeout = 7s.
    fallback.update_config(BrowserFallbackConfig {
        enabled: true,
        moli_path: script_a,
        readiness_timeout: Duration::from_secs(7),
        process_timeout: Duration::from_secs(12),
    });
    let r_a = transport
        .get(HttpRequest::get(format!("http://{addr}/projects")))
        .await
        .unwrap();
    assert_eq!(r_a.status, 200);
    assert!(r_a.body.contains("from binary A"));
    assert!(read_log(&log_a).lines().any(|line| line == "timeout=7000"));

    // Switch live to binary B and readiness timeout = 13s.
    fallback.update_config(BrowserFallbackConfig {
        enabled: true,
        moli_path: script_b,
        readiness_timeout: Duration::from_secs(13),
        process_timeout: Duration::from_secs(19),
    });
    let r_b = transport
        .get(HttpRequest::get(format!("http://{addr}/projects")))
        .await
        .unwrap();
    assert_eq!(r_b.status, 200);
    assert!(r_b.body.contains("from binary B"));
    assert!(read_log(&log_b).lines().any(|line| line == "timeout=13000"));

    // Disable live again; transport returns original 202 without spawning binary B again.
    fallback.set_enabled(false);
    let r_disabled_again = transport
        .get(HttpRequest::get(format!("http://{addr}/projects")))
        .await
        .unwrap();
    assert_eq!(r_disabled_again.status, 202);
    assert_eq!(
        read_log(&log_b)
            .lines()
            .filter(|line| *line == "launch")
            .count(),
        1
    );
    srv.await.unwrap();
}

#[tokio::test]
async fn moli_fetch_passes_dedicated_nafezly_and_kafiil_wait_scripts() {
    let dir = tempdir().unwrap();
    let response = json!({
        "final_url": "https://nafezly.com/projects",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": "<html><body><div class=\"project-box\"><a href=\"/project/1\">ok</a></div></body></html>"
    });
    let (script_path, log_path) = fake_moli(
        dir.path(),
        &response,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Normal,
    );
    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));

    let urls = [
        "https://nafezly.com/projects",
        "https://nafezly.com/project/60751-sample",
        "https://kafiil.com/projects",
        "https://kafiil.com/project/27022-sample",
    ];
    for url in urls {
        let res = fallback.fetch(url).await.expect("fallback fetch");
        assert_eq!(res.response.status, 200);
    }

    let log = read_log(&log_path);
    for url in urls {
        let expected = format!("wait={}", wait_script_for_url(url));
        assert!(
            log.lines().any(|line| line == expected),
            "expected wait script for {url}: {expected}\nlog:\n{log}"
        );
    }
    assert_eq!(log.lines().filter(|line| *line == "launch").count(), 4);
}

#[tokio::test]
async fn wreq_transport_skips_moli_for_verified_private_403_and_fails_safe_on_waf() {
    use radar_core::Platform;

    let nafezly_403 = include_str!("../../../fixtures/nafezly/detail_forbidden_403.html");
    let kafiil_403 = include_str!("../../../fixtures/kafiil/detail_forbidden_403.html");
    let dir = tempdir().unwrap();
    let moli_response = json!({
        "final_url": "http://127.0.0.1/project/1",
        "status": 200,
        "headers": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
        "html": "<html><body><div class=\"project-row\">moli ran</div></body></html>"
    });
    let (script_path, log_path) = fake_moli(
        dir.path(),
        &moli_response,
        "# Netscape HTTP Cookie File\n",
        FakeMoliBehavior::Normal,
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        // 1. Nafezly verified private 403 (with Platform::Nafezly) -> skip moli
        let (mut s, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        write_http_response(
            &mut s,
            "403 Forbidden",
            &[("Content-Type", "text/html; charset=UTF-8")],
            nafezly_403.as_bytes(),
        )
        .await;

        // 2. Kafiil verified private 403 (with Platform::Kafiil) -> skip moli
        let (mut s, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        write_http_response(
            &mut s,
            "403 Forbidden",
            &[("Content-Type", "text/html; charset=UTF-8")],
            kafiil_403.as_bytes(),
        )
        .await;

        // 3. Disguised WAF 403 (cf-mitigated header) -> MUST launch moli
        let (mut s, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        write_http_response(
            &mut s,
            "403 Forbidden",
            &[
                ("Content-Type", "text/html; charset=UTF-8"),
                ("cf-mitigated", "challenge"),
            ],
            nafezly_403.as_bytes(),
        )
        .await;

        // 4. Loopback 403 without platform hint -> MUST fail safe and launch moli
        let (mut s, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        write_http_response(
            &mut s,
            "403 Forbidden",
            &[("Content-Type", "text/html; charset=UTF-8")],
            nafezly_403.as_bytes(),
        )
        .await;
    });

    let fallback = BrowserFallback::new(&script_path)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(10));
    let transport = WreqTransport::chrome_default()
        .unwrap()
        .with_browser_fallback(Some(fallback));

    let r1 = transport
        .get(
            HttpRequest::get(format!("http://{addr}/project/60700"))
                .with_platform(Platform::Nafezly),
        )
        .await
        .unwrap();
    assert_eq!(r1.status, 403);
    assert!(
        read_log(&log_path).is_empty(),
        "moli must not run on verified Nafezly 403"
    );

    let r2 = transport
        .get(
            HttpRequest::get(format!("http://{addr}/project/26998"))
                .with_platform(Platform::Kafiil),
        )
        .await
        .unwrap();
    assert_eq!(r2.status, 403);
    assert!(
        read_log(&log_path).is_empty(),
        "moli must not run on verified Kafiil 403"
    );

    let r3 = transport
        .get(
            HttpRequest::get(format!("http://{addr}/project/60701"))
                .with_platform(Platform::Nafezly),
        )
        .await
        .unwrap();
    assert_eq!(r3.status, 200);
    assert!(r3.body.contains("moli ran"));

    let r4 = transport
        .get(HttpRequest::get(format!("http://{addr}/project/60702")))
        .await
        .unwrap();
    assert_eq!(r4.status, 200);
    assert!(r4.body.contains("moli ran"));

    srv.await.unwrap();
    assert_eq!(
        read_log(&log_path)
            .lines()
            .filter(|line| *line == "launch")
            .count(),
        2,
        "moli should have launched only for disguised WAF 403 and unknown-platform loopback 403"
    );
}
