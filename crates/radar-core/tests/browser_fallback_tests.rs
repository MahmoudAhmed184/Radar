#![cfg(unix)]

use radar_core::{
    BrowserFallback, BrowserFallbackError, HttpRequest, HttpTransport, WreqTransport,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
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

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// Writes a fake `moli` executable that records arguments and returns the configured JSON dump.
fn fake_moli(
    dir: &Path,
    response: &serde_json::Value,
    cookie_jar: &str,
    extra_script: &str,
) -> (PathBuf, PathBuf) {
    let json_path = dir.join("moli-response.json");
    let jar_fixture = dir.join("moli-jar-fixture.txt");
    let log_path = dir.join("moli-args.log");
    let script_path = dir.join("fake-moli.sh");

    fs::write(
        &json_path,
        serde_json::to_string(response).expect("serialize fake moli response"),
    )
    .expect("write fake moli json");
    fs::write(&jar_fixture, cookie_jar).expect("write fake cookie jar fixture");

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
    script.push_str(extra_script);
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
    let (script_path, log_path) =
        fake_moli(dir.path(), &response, "# Netscape HTTP Cookie File\n", "");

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
    let (script_path, log_path) = fake_moli(dir.path(), &response, cookie_jar, "");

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
    let (script_path, log_path) = fake_moli(dir.path(), &response, cookie_jar, "");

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
    let (script_path, _) = fake_moli(dir.path(), &response, "# Netscape HTTP Cookie File\n", "");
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
    let extra = format!(
        "if ! mkdir {} 2>/dev/null; then echo overlap >> {}; fi\nsleep 0.25\nrmdir {} 2>/dev/null || true\n",
        shell_quote(&busy_dir),
        shell_quote(&overlap_file),
        shell_quote(&busy_dir)
    );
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
        &extra,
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
        "while :; do :; done\n",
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
