use radar_core::{HttpRequest, HttpTransport, WreqTransport};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SAMPLE_HTML: &str = "<html><body><div class=\"project-row\">مرحبا Radar</div></body></html>";

const SAMPLE_GZIP: &[u8] = &[
    31, 139, 8, 0, 0, 0, 0, 0, 0, 3, 179, 201, 40, 201, 205, 177, 179, 73, 202, 79, 169, 180, 179,
    73, 201, 44, 83, 72, 206, 73, 44, 46, 182, 85, 42, 40, 202, 207, 74, 77, 46, 209, 45, 202, 47,
    87, 178, 187, 217, 122, 99, 227, 141, 181, 55, 86, 220, 88, 174, 16, 148, 152, 146, 88, 100,
    163, 159, 146, 89, 102, 103, 163, 15, 209, 165, 15, 54, 2, 0, 204, 13, 253, 156, 73, 0, 0, 0,
];

const SAMPLE_BROTLI: &[u8] = &[
    27, 72, 0, 240, 44, 14, 236, 230, 30, 15, 83, 192, 91, 31, 150, 242, 170, 90, 129, 96, 55, 217,
    41, 106, 171, 124, 145, 74, 235, 22, 30, 159, 48, 37, 103, 7, 27, 112, 224, 82, 148, 210, 224,
    58, 108, 192, 153, 38, 188, 109, 195, 72, 169, 103, 248, 50, 24, 196, 24, 218, 231, 243, 170,
    153, 120, 5,
];

struct CapturedRequest {
    path: String,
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
    let request_line = lines.next().unwrap_or_default();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_string());
        }
    }
    CapturedRequest { path, headers }
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status_line: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!("HTTP/1.1 {status_line}\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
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

#[tokio::test]
async fn chrome_default_sends_consistent_chrome149_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(None::<BTreeMap<String, String>>));
    let captured_srv = Arc::clone(&captured);

    let srv = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let req = read_http_request(&mut stream).await;
        *captured_srv.lock().unwrap() = Some(req.headers);
        write_http_response(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/html; charset=utf-8")],
            b"ok",
        )
        .await;
    });

    let transport = WreqTransport::chrome_default().unwrap();
    let resp = transport
        .get(HttpRequest::get(format!("http://{addr}/headers")))
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    srv.await.unwrap();

    let headers = captured.lock().unwrap().take().expect("captured headers");
    let ua = headers.get("user-agent").map(String::as_str).unwrap_or("");
    assert_eq!(
        ua,
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36",
        "expected Windows Chrome/149 user-agent aligned with Moli"
    );
    let sec_ch_ua = headers.get("sec-ch-ua").map(String::as_str).unwrap_or("");
    assert!(
        sec_ch_ua.contains("v=\"149\""),
        "expected v=\"149\" in sec-ch-ua, got {sec_ch_ua:?}"
    );
    assert_eq!(
        headers.get("sec-ch-ua-platform").map(String::as_str),
        Some("\"Windows\""),
        "expected Windows platform client hint aligned with Moli"
    );
    assert!(
        !headers.contains_key("priority"),
        "wreq's priority header must be removed to match Moli, got {:?}",
        headers.get("priority")
    );
    let accept = headers.get("accept").map(String::as_str).unwrap_or("");
    assert!(
        accept.contains("text/html")
            && accept.contains("image/avif")
            && accept.contains("image/webp"),
        "expected full browser Accept header, got {accept:?}"
    );
    let accept_lang = headers
        .get("accept-language")
        .map(String::as_str)
        .unwrap_or("");
    assert_eq!(accept_lang, "ar,en-US;q=0.9,en;q=0.8");
    let accept_enc = headers
        .get("accept-encoding")
        .map(String::as_str)
        .unwrap_or("");
    assert_eq!(
        accept_enc, "deflate, gzip, br",
        "expected Accept-Encoding identical to Moli's"
    );
}

#[tokio::test]
async fn automatic_gzip_and_brotli_decompression_decodes_utf8_html() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut stream).await;
            match req.path.as_str() {
                "/gzip" => {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        &[
                            ("Content-Type", "text/html; charset=utf-8"),
                            ("Content-Encoding", "gzip"),
                        ],
                        SAMPLE_GZIP,
                    )
                    .await;
                }
                "/br" => {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        &[
                            ("Content-Type", "text/html; charset=utf-8"),
                            ("Content-Encoding", "br"),
                        ],
                        SAMPLE_BROTLI,
                    )
                    .await;
                }
                other => {
                    write_http_response(&mut stream, "404 Not Found", &[], other.as_bytes()).await;
                }
            }
        }
    });

    let transport = WreqTransport::chrome_default().unwrap();
    let gz_resp = transport
        .get(HttpRequest::get(format!("http://{addr}/gzip")))
        .await
        .unwrap();
    assert_eq!(gz_resp.status, 200);
    assert_eq!(gz_resp.body, SAMPLE_HTML);

    let br_resp = transport
        .get(HttpRequest::get(format!("http://{addr}/br")))
        .await
        .unwrap();
    assert_eq!(br_resp.status, 200);
    assert_eq!(br_resp.body, SAMPLE_HTML);

    srv.await.unwrap();
}

#[tokio::test]
async fn shared_cookie_jar_persists_cookies_across_cloned_transports() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let second_cookie = Arc::new(Mutex::new(None::<String>));
    let second_cookie_srv = Arc::clone(&second_cookie);

    let srv = tokio::spawn(async move {
        let (mut s1, _) = listener.accept().await.unwrap();
        let _r1 = read_http_request(&mut s1).await;
        write_http_response(
            &mut s1,
            "200 OK",
            &[
                ("Content-Type", "text/plain"),
                ("Set-Cookie", "radar_session=abc123; Path=/"),
            ],
            b"set",
        )
        .await;

        let (mut s2, _) = listener.accept().await.unwrap();
        let r2 = read_http_request(&mut s2).await;
        *second_cookie_srv.lock().unwrap() = r2.headers.get("cookie").cloned();
        write_http_response(&mut s2, "200 OK", &[("Content-Type", "text/plain")], b"ok").await;
    });

    let transport = WreqTransport::chrome_default().unwrap();
    let r1 = transport
        .get(HttpRequest::get(format!("http://{addr}/set-cookie")))
        .await
        .unwrap();
    assert_eq!(r1.status, 200);

    let cloned = transport.clone();
    let r2 = cloned
        .get(HttpRequest::get(format!("http://{addr}/check-cookie")))
        .await
        .unwrap();
    assert_eq!(r2.status, 200);
    srv.await.unwrap();

    let cookie_header = second_cookie.lock().unwrap().take().unwrap_or_default();
    assert!(
        cookie_header.contains("radar_session=abc123"),
        "expected persisted cookie across cloned transport, got {cookie_header:?}"
    );
}

#[tokio::test]
async fn follows_http_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        let (mut s1, _) = listener.accept().await.unwrap();
        let _r1 = read_http_request(&mut s1).await;
        write_http_response(&mut s1, "302 Found", &[("Location", "/final")], b"").await;

        let (mut s2, _) = listener.accept().await.unwrap();
        let _r2 = read_http_request(&mut s2).await;
        write_http_response(
            &mut s2,
            "200 OK",
            &[("Content-Type", "text/plain")],
            b"arrived",
        )
        .await;
    });

    let transport = WreqTransport::chrome_default().unwrap();
    let resp = transport
        .get(HttpRequest::get(format!("http://{addr}/start")))
        .await
        .unwrap();
    srv.await.unwrap();

    assert_eq!(resp.status, 200);
    assert!(
        resp.url.ends_with("/final"),
        "expected final URL to end with /final, got {}",
        resp.url
    );
    assert_eq!(resp.body, "arrived");
}

#[tokio::test]
async fn plain_local_bypasses_unreachable_proxy_env_vars() {
    if std::env::var_os("RADAR_TEST_PROXY_CHILD").is_none() {
        let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);
        let proxy_url = format!("http://{dead_addr}");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("plain_local_bypasses_unreachable_proxy_env_vars")
            .arg("--nocapture")
            .env("RADAR_TEST_PROXY_CHILD", "1")
            .env("HTTP_PROXY", &proxy_url)
            .env("HTTPS_PROXY", &proxy_url)
            .env("ALL_PROXY", &proxy_url)
            .env("http_proxy", &proxy_url)
            .env("https_proxy", &proxy_url)
            .env("all_proxy", &proxy_url)
            .output()
            .expect("spawn child test process");
        assert!(
            output.status.success(),
            "child test failed: stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _req = read_http_request(&mut stream).await;
        write_http_response(
            &mut stream,
            "200 OK",
            &[("Content-Type", "text/plain")],
            b"direct-ok",
        )
        .await;
    });

    let transport = WreqTransport::plain_local().expect("plain_local transport");
    let resp = transport
        .get(HttpRequest::get(format!("http://{addr}/health")))
        .await
        .expect("request must bypass proxy");
    srv.await.unwrap();

    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "direct-ok");
}
