#[cfg(unix)]
use radar_core::BrowserFallback;
use radar_core::{
    HttpRequest, HttpTransport, ProxyConfig, ProxyCredentials, ProxyMode, ProxyResolutionSource,
    SystemProxySnapshot, WreqTransport,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct HttpReq {
    request_line: String,
    headers: BTreeMap<String, String>,
}

async fn read_http_req(stream: &mut TcpStream) -> HttpReq {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk).await.expect("read request");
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
    let request_line = lines.next().unwrap_or_default().to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    HttpReq {
        request_line,
        headers,
    }
}

async fn write_http_resp(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(&str, &str)],
    body: &str,
) {
    let mut resp = format!("HTTP/1.1 {status}\r\n");
    for (k, v) in headers {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    stream.write_all(resp.as_bytes()).await.unwrap();
    let _ = stream.shutdown().await;
}

#[tokio::test]
async fn custom_http_proxy_forwards_external_requests_with_auth_and_bypasses_loopback() {
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let proxy_hits = Arc::new(AtomicUsize::new(0));
    let captured_auth = Arc::new(Mutex::new(None::<String>));
    let captured_line = Arc::new(Mutex::new(None::<String>));

    let proxy_hits_srv = Arc::clone(&proxy_hits);
    let captured_auth_srv = Arc::clone(&captured_auth);
    let captured_line_srv = Arc::clone(&captured_line);
    let proxy_task = tokio::spawn(async move {
        let (mut stream, _) = proxy_listener.accept().await.unwrap();
        proxy_hits_srv.fetch_add(1, Ordering::SeqCst);
        let req = read_http_req(&mut stream).await;
        *captured_line_srv.lock().unwrap() = Some(req.request_line);
        *captured_auth_srv.lock().unwrap() = req.headers.get("proxy-authorization").cloned();
        write_http_resp(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/plain")],
            "via-http-proxy",
        )
        .await;
    });

    // Direct loopback backend that must ALWAYS bypass the proxy.
    let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = local_listener.local_addr().unwrap();
    let local_task = tokio::spawn(async move {
        let (mut stream, _) = local_listener.accept().await.unwrap();
        let _req = read_http_req(&mut stream).await;
        write_http_resp(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/plain")],
            "direct-loopback",
        )
        .await;
    });

    let cfg = ProxyConfig::custom(
        format!("http://{proxy_addr}"),
        Some(ProxyCredentials::new("alice", "s3cr3t")),
    );
    let transport = WreqTransport::chrome_default_with_proxy(cfg).unwrap();

    // 1. External host routes through the custom HTTP proxy with Basic Proxy-Authorization.
    let ext_resp = transport
        .get(HttpRequest::get("http://example.test/projects"))
        .await
        .unwrap();
    assert_eq!(ext_resp.status, 200);
    assert_eq!(ext_resp.body, "via-http-proxy");
    proxy_task.await.unwrap();

    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
    assert!(
        captured_line
            .lock()
            .unwrap()
            .as_deref()
            .unwrap_or("")
            .contains("http://example.test/projects")
    );
    // base64("alice:s3cr3t") == "YWxpY2U6czNjcjN0"
    assert_eq!(
        captured_auth.lock().unwrap().as_deref(),
        Some("Basic YWxpY2U6czNjcjN0")
    );

    // 2. Loopback target bypasses the proxy completely.
    let local_resp = transport
        .get(HttpRequest::get(format!("http://{local_addr}/health")))
        .await
        .unwrap();
    assert_eq!(local_resp.status, 200);
    assert_eq!(local_resp.body, "direct-loopback");
    local_task.await.unwrap();
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn custom_socks5h_proxy_completes_rfc1929_auth_and_forwards_http() {
    let socks_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socks_addr = socks_listener.local_addr().unwrap();
    let captured_creds = Arc::new(Mutex::new(None::<(String, String)>));
    let captured_target = Arc::new(Mutex::new(None::<(String, u16)>));

    let creds_srv = Arc::clone(&captured_creds);
    let target_srv = Arc::clone(&captured_target);
    let socks_task = tokio::spawn(async move {
        let (mut stream, _) = socks_listener.accept().await.unwrap();
        // RFC 1928 greeting: VER=5, NMETHODS, METHODS...
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).await.unwrap();
        assert_eq!(head[0], 0x05);
        let mut methods = vec![0u8; head[1] as usize];
        stream.read_exact(&mut methods).await.unwrap();
        assert!(
            methods.contains(&0x02),
            "expected RFC 1929 username/password auth method (0x02), got {methods:?}"
        );
        // Select username/password auth (0x02).
        stream.write_all(&[0x05, 0x02]).await.unwrap();

        // RFC 1929 subnegotiation: VER=1, ULEN, UNAME, PLEN, PASSWD
        let mut auth_ver = [0u8; 2];
        stream.read_exact(&mut auth_ver).await.unwrap();
        assert_eq!(auth_ver[0], 0x01);
        let mut uname = vec![0u8; auth_ver[1] as usize];
        stream.read_exact(&mut uname).await.unwrap();
        let mut plen = [0u8; 1];
        stream.read_exact(&mut plen).await.unwrap();
        let mut passwd = vec![0u8; plen[0] as usize];
        stream.read_exact(&mut passwd).await.unwrap();
        *creds_srv.lock().unwrap() = Some((
            String::from_utf8(uname).unwrap(),
            String::from_utf8(passwd).unwrap(),
        ));
        // Auth succeeded.
        stream.write_all(&[0x01, 0x00]).await.unwrap();

        // CONNECT request: VER=5, CMD=1, RSV=0, ATYP=3 (domain for socks5h)
        let mut req_head = [0u8; 4];
        stream.read_exact(&mut req_head).await.unwrap();
        assert_eq!(req_head[0], 0x05);
        assert_eq!(req_head[1], 0x01);
        assert_eq!(req_head[3], 0x03, "socks5h must send ATYP=DOMAIN (0x03)");
        let mut dlen = [0u8; 1];
        stream.read_exact(&mut dlen).await.unwrap();
        let mut domain = vec![0u8; dlen[0] as usize];
        stream.read_exact(&mut domain).await.unwrap();
        let mut port_bytes = [0u8; 2];
        stream.read_exact(&mut port_bytes).await.unwrap();
        let port = u16::from_be_bytes(port_bytes);
        *target_srv.lock().unwrap() = Some((String::from_utf8(domain).unwrap(), port));

        // Reply: succeeded, bound 127.0.0.1:0
        stream
            .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
            .await
            .unwrap();

        // Serve the tunneled HTTP request directly over the established SOCKS5 tunnel.
        let req = read_http_req(&mut stream).await;
        assert!(req.request_line.starts_with("GET /socks-check HTTP/1.1"));
        write_http_resp(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/plain")],
            "via-socks5h-proxy",
        )
        .await;
    });

    let cfg = ProxyConfig::custom(
        format!("socks5h://{socks_addr}"),
        Some(ProxyCredentials::new("socks-user", "p@ss:w/rd%1")),
    );
    let transport = WreqTransport::chrome_default_with_proxy(cfg).unwrap();
    let resp = transport
        .get(HttpRequest::get("http://marketplace.test/socks-check"))
        .await
        .unwrap();
    socks_task.await.unwrap();

    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "via-socks5h-proxy");
    assert_eq!(
        captured_creds.lock().unwrap().as_ref(),
        Some(&("socks-user".to_string(), "p@ss:w/rd%1".to_string()))
    );
    assert_eq!(
        captured_target.lock().unwrap().as_ref(),
        Some(&("marketplace.test".to_string(), 80))
    );
}

#[tokio::test]
async fn live_proxy_rebuild_preserves_shared_cookie_jar_across_clones() {
    let proxy_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_a_addr = proxy_a.local_addr().unwrap();
    let proxy_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_b_addr = proxy_b.local_addr().unwrap();
    let cookie_seen_on_b = Arc::new(Mutex::new(None::<String>));
    let cookie_seen_on_b_srv = Arc::clone(&cookie_seen_on_b);

    let task_a = tokio::spawn(async move {
        let (mut stream, _) = proxy_a.accept().await.unwrap();
        let _req = read_http_req(&mut stream).await;
        write_http_resp(
            &mut stream,
            "200 OK",
            &[
                ("Content-Type", "text/plain"),
                ("Set-Cookie", "waf_cookie=persisted42; Path=/"),
            ],
            "from-proxy-a",
        )
        .await;
    });

    let task_b = tokio::spawn(async move {
        let (mut stream, _) = proxy_b.accept().await.unwrap();
        let req = read_http_req(&mut stream).await;
        *cookie_seen_on_b_srv.lock().unwrap() = req.headers.get("cookie").cloned();
        write_http_resp(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/plain")],
            "from-proxy-b",
        )
        .await;
    });

    let transport = WreqTransport::chrome_default_with_proxy(ProxyConfig::custom(
        format!("http://{proxy_a_addr}"),
        None,
    ))
    .unwrap();
    let cloned = transport.clone();

    // First request hits proxy A and stores cookie in the shared Jar.
    let r1 = cloned
        .get(HttpRequest::get("http://reload.test/step1"))
        .await
        .unwrap();
    assert_eq!(r1.body, "from-proxy-a");
    task_a.await.unwrap();

    // Invalid update must fail without clobbering the active config.
    assert!(
        transport
            .update_proxy_config(ProxyConfig::custom("ftp://bad.test:21", None))
            .is_err()
    );
    assert_eq!(transport.proxy_config().mode, ProxyMode::Custom);

    // Live rebuild switches to proxy B; `cloned` sees the new client immediately AND keeps cookies!
    let resolved = transport
        .update_proxy_config(ProxyConfig::custom(format!("http://{proxy_b_addr}"), None))
        .unwrap();
    assert_eq!(resolved.source, ProxyResolutionSource::Custom);

    let r2 = cloned
        .get(HttpRequest::get("http://reload.test/step2"))
        .await
        .unwrap();
    assert_eq!(r2.body, "from-proxy-b");
    task_b.await.unwrap();

    let cookie_hdr = cookie_seen_on_b.lock().unwrap().clone().unwrap_or_default();
    assert!(
        cookie_hdr.contains("waf_cookie=persisted42"),
        "expected shared cookie jar preserved across live proxy rebuild, got {cookie_hdr:?}"
    );
}

#[tokio::test]
async fn system_mode_resolves_static_pac_and_routes_through_extracted_proxy() {
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let proxy_task = tokio::spawn(async move {
        let (mut stream, _) = proxy_listener.accept().await.unwrap();
        let _req = read_http_req(&mut stream).await;
        write_http_resp(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/plain")],
            "via-static-pac",
        )
        .await;
    });

    let pac = format!(
        r#"function FindProxyForURL(url, host) {{
            if (isPlainHostName(host)) return "DIRECT";
            return "PROXY {proxy_addr}; DIRECT";
        }}"#
    );
    let snap = SystemProxySnapshot {
        pac_script: Some(pac),
        ..SystemProxySnapshot::default()
    };
    let transport = WreqTransport::new_with_proxy_snapshot(
        wreq_util::Profile::Chrome149,
        ProxyConfig::system(),
        &snap,
    )
    .unwrap();
    let resp = transport
        .get(HttpRequest::get("http://pac-target.test/list"))
        .await
        .unwrap();
    proxy_task.await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "via-static-pac");
}

#[cfg(unix)]
#[tokio::test]
async fn browser_fallback_direct_and_custom_modes_use_verified_env_never_argv() {
    use std::os::unix::fs::PermissionsExt;

    let temp_dir = tempfile::tempdir().unwrap();
    let script_path = temp_dir.path().join("fake-moli.sh");
    let capture_path = temp_dir.path().join("captured.txt");

    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
{{
  echo "ARGV=$*"
  echo "HTTP_PROXY=${{HTTP_PROXY:-}}"
  echo "HTTPS_PROXY=${{HTTPS_PROXY:-}}"
  echo "ALL_PROXY=${{ALL_PROXY:-}}"
  echo "NO_PROXY=${{NO_PROXY:-}}"
}} > "{}"
echo '{{"final_url":"https://mostaql.com/projects","status":200,"headers":[],"html":"<html><body>ok</body></html>"}}'
"#,
        capture_path.display()
    );
    std::fs::write(&script_path, script).unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    // 1. Direct mode strips proxy env vars and passes no proxy args.
    let fb = BrowserFallback::new(&script_path).with_proxy_config(ProxyConfig::direct());
    let page = fb.fetch("https://mostaql.com/projects").await.unwrap();
    assert_eq!(page.response.status, 200);
    let direct_capture = std::fs::read_to_string(&capture_path).unwrap();
    assert!(direct_capture.contains("HTTP_PROXY=\n"));
    assert!(direct_capture.contains("HTTPS_PROXY=\n"));
    assert!(direct_capture.contains("ALL_PROXY=\n"));
    assert!(direct_capture.contains("NO_PROXY=\n"));

    // 2. Live-update to Custom mode with credentials: passed via env, NEVER in ARGV.
    fb.update_proxy_config(ProxyConfig::custom(
        "socks5h://127.0.0.1:1080",
        Some(ProxyCredentials::new("alice", "s3cr3t%pw")),
    ));
    let page2 = fb.fetch("https://mostaql.com/projects").await.unwrap();
    assert_eq!(page2.response.status, 200);
    let custom_capture = std::fs::read_to_string(&capture_path).unwrap();
    let argv_line = custom_capture
        .lines()
        .find(|l| l.starts_with("ARGV="))
        .unwrap();
    assert!(
        !argv_line.contains("alice")
            && !argv_line.contains("s3cr3t")
            && !argv_line.contains("1080")
            && !argv_line.contains("proxy"),
        "proxy URL or credentials leaked into moli argv: {argv_line}"
    );
    assert!(
        custom_capture.contains("ALL_PROXY=socks5h://alice:s3cr3t%25pw@127.0.0.1:1080\n"),
        "expected verified ALL_PROXY env var, got:\n{custom_capture}"
    );
    assert!(
        custom_capture.contains("HTTPS_PROXY=socks5h://alice:s3cr3t%25pw@127.0.0.1:1080\n"),
        "expected verified HTTPS_PROXY env var, got:\n{custom_capture}"
    );
    assert!(
        custom_capture.contains("100.64.0.0/10")
            && custom_capture.contains("fd7a:115c:a1e0::/48")
            && custom_capture.contains("127.0.0.1")
            && custom_capture.contains("::1")
            && custom_capture.contains("localhost"),
        "expected mandatory loopback + Tailscale bypasses in NO_PROXY, got:\n{custom_capture}"
    );

    // 3. Verify stderr credential redaction when moli fails.
    let fail_script = temp_dir.path().join("fail-moli.sh");
    std::fs::write(
        &fail_script,
        "#!/usr/bin/env bash\necho 'connect error via socks5h://alice:s3cr3t%25pw@127.0.0.1:1080' >&2\nexit 1\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fail_script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fail_script, perms).unwrap();
    let fail_fb = BrowserFallback::new(&fail_script);
    let err = fail_fb
        .fetch("https://mostaql.com/projects")
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(!msg.contains("alice"), "error leaked username: {msg}");
    assert!(!msg.contains("s3cr3t"), "error leaked password: {msg}");
    assert!(msg.contains("socks5h://[REDACTED]@127.0.0.1:1080"));
}

#[cfg(unix)]
#[tokio::test]
async fn direct_and_system_modes_isolate_or_forward_parent_env_proxies() {
    use std::os::unix::fs::PermissionsExt;

    if std::env::var_os("RADAR_TEST_PROXY_ENV_CHILD").is_none() {
        let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);
        let proxy_url = format!("http://{dead_addr}");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("direct_and_system_modes_isolate_or_forward_parent_env_proxies")
            .arg("--nocapture")
            .env("RADAR_TEST_PROXY_ENV_CHILD", "1")
            .env("HTTP_PROXY", &proxy_url)
            .env("HTTPS_PROXY", &proxy_url)
            .env("ALL_PROXY", &proxy_url)
            .env("NO_PROXY", "corp.internal")
            .output()
            .expect("spawn child test process");
        assert!(
            output.status.success(),
            "child test failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    // 1. WreqTransport::chrome_default() is Direct mode and ignores dead HTTP_PROXY env vars.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _req = read_http_req(&mut stream).await;
        write_http_resp(&mut stream, "200 OK", &[], "direct-chrome-ok").await;
    });
    let transport = WreqTransport::chrome_default().unwrap();
    let resp = transport
        .get(HttpRequest::get(format!("http://{addr}/ping")))
        .await
        .unwrap();
    srv.await.unwrap();
    assert_eq!(resp.body, "direct-chrome-ok");

    // 2. BrowserFallback strips parent env proxies in Direct mode and forwards them + mandatory
    // bypasses in System mode.
    let temp_dir = tempfile::tempdir().unwrap();
    let script_path = temp_dir.path().join("env-moli.sh");
    let capture_path = temp_dir.path().join("env-capture.txt");
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
{{
  echo "HTTP_PROXY=${{HTTP_PROXY:-}}"
  echo "HTTPS_PROXY=${{HTTPS_PROXY:-}}"
  echo "ALL_PROXY=${{ALL_PROXY:-}}"
  echo "NO_PROXY=${{NO_PROXY:-}}"
}} > "{}"
echo '{{"final_url":"https://mostaql.com/projects","status":200,"headers":[],"html":"<html><body>ok</body></html>"}}'
"#,
        capture_path.display()
    );
    std::fs::write(&script_path, script).unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let fb = BrowserFallback::new(&script_path).with_proxy_config(ProxyConfig::direct());
    fb.fetch("https://mostaql.com/projects").await.unwrap();
    let direct_cap = std::fs::read_to_string(&capture_path).unwrap();
    assert!(
        direct_cap.contains("HTTP_PROXY=\n")
            && direct_cap.contains("HTTPS_PROXY=\n")
            && direct_cap.contains("ALL_PROXY=\n")
            && direct_cap.contains("NO_PROXY=\n"),
        "direct mode must strip inherited proxy env vars, got:\n{direct_cap}"
    );

    fb.update_proxy_config(ProxyConfig::system());
    fb.fetch("https://mostaql.com/projects").await.unwrap();
    let sys_cap = std::fs::read_to_string(&capture_path).unwrap();
    let expected_proxy = std::env::var("HTTPS_PROXY").unwrap();
    assert!(
        sys_cap.contains(&format!("HTTPS_PROXY={expected_proxy}\n")),
        "system mode must forward inherited HTTPS_PROXY, got:\n{sys_cap}"
    );
    assert!(
        sys_cap.contains("corp.internal")
            && sys_cap.contains("127.0.0.1")
            && sys_cap.contains("100.64.0.0/10")
            && sys_cap.contains("fd7a:115c:a1e0::/48"),
        "system mode must merge user NO_PROXY with loopback + Tailscale, got:\n{sys_cap}"
    );
}
