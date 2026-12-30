use radar_core::{
    AiGenerateStatus, AuthFetchStatus, AutofillFieldOutcome, AutofillFieldResult,
    AutofillProposalPayload, AutofillStatus, BRIDGE_CLOSE_AUTH_FAILED, BRIDGE_CLOSE_DISPLACED,
    BRIDGE_PROTOCOL_VERSION, BridgeCommandKind, BridgeMessage, BridgeTarget, Platform,
};
use radar_desktop::{
    AuthFetchDispatchResult, AutofillDispatchResult, BridgeDispatchPort, BridgeDispatchResult,
    BridgeRuntimeConfig, BridgeServer, BridgeSupervisorEvent, MemoryClipboard,
    RecordingUrlLauncher, SecretStore, dispatch_bridge_with_fallback, run_bridge_supervisor,
};
use radar_storage::DesktopStore;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

async fn raw_http_request(addr: std::net::SocketAddr, req: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = stream.read(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

async fn ws_connect(addr: std::net::SocketAddr, origin: &str) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nOrigin: {origin}\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let mut resp = Vec::new();
    loop {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0, "unexpected EOF waiting for HTTP 101");
        resp.extend_from_slice(&buf[..n]);
        if resp.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    (stream, String::from_utf8_lossy(&resp).into_owned())
}

async fn ws_send_text(stream: &mut TcpStream, text: &str) {
    let bytes = text.as_bytes();
    let mask = [0x37u8, 0xFA, 0x21, 0x3D];
    let mut frame = Vec::with_capacity(14 + bytes.len());
    frame.push(0x81);
    if bytes.len() <= 125 {
        frame.push(0x80 | bytes.len() as u8);
    } else if bytes.len() <= 65_535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, b) in bytes.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    stream.write_all(&frame).await.unwrap();
}

async fn ws_read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.unwrap();
    let op = hdr[0] & 0x0F;
    let mut len = (hdr[1] & 0x7F) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await.unwrap();
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await.unwrap();
        len = u64::from_be_bytes(ext) as usize;
    }
    let mut data = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut data).await.unwrap();
    }
    (op, data)
}

async fn read_close_code(stream: &mut TcpStream) -> u16 {
    loop {
        let (op, data) = ws_read_frame(stream).await;
        if op == 0x8 && data.len() >= 2 {
            return u16::from_be_bytes([data[0], data[1]]);
        }
    }
}

#[tokio::test]
async fn bridge_enforces_loopback_origin_auth_pinning_displacement_rotation_and_ai_generate() {
    // Non-loopback bind must be rejected.
    assert!(
        BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
            .await
            .is_err()
    );

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store.clone(), secrets.clone()).with_timeouts(
        Duration::from_millis(250),
        Duration::from_secs(20),
        Duration::from_secs(5),
    );
    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = {
        let s = server.clone();
        tokio::spawn(async move {
            let _ = s.serve(listener, shutdown_rx).await;
        })
    };

    // 1. No unauthenticated HTTP discovery endpoint.
    let plain = raw_http_request(addr, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await;
    assert!(plain.starts_with("HTTP/1.1 404"));

    // 2. Reject web/null origins.
    for bad_origin in ["https://evil.example", "null", ""] {
        let req = format!(
            "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nOrigin: {bad_origin}\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        let resp = raw_http_request(addr, &req).await;
        assert!(
            resp.starts_with("HTTP/1.1 403"),
            "origin '{bad_origin}' should be 403, got: {resp}"
        );
    }

    // 3. First frame must be auth; wrong token closes with 4002.
    let (mut bad_ws, hdr) = ws_connect(addr, "chrome-extension://ext-a").await;
    assert!(hdr.starts_with("HTTP/1.1 101"));
    ws_send_text(
        &mut bad_ws,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token: "wrong-token".into(),
        })
        .unwrap(),
    )
    .await;
    assert_eq!(read_close_code(&mut bad_ws).await, BRIDGE_CLOSE_AUTH_FAILED);

    // 4. Auth timeout closes with 4002.
    let (mut silent_ws, _) = ws_connect(addr, "chrome-extension://ext-a").await;
    assert_eq!(
        read_close_code(&mut silent_ws).await,
        BRIDGE_CLOSE_AUTH_FAILED
    );

    // 5. Valid handshake pins exact origin and returns auth_ok.
    let (mut ws1, _) = ws_connect(addr, "chrome-extension://ext-a").await;
    ws_send_text(
        &mut ws1,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token: token.clone(),
        })
        .unwrap(),
    )
    .await;
    let (op, data) = ws_read_frame(&mut ws1).await;
    assert_eq!(op, 0x1);
    assert_eq!(
        serde_json::from_slice::<BridgeMessage>(&data).unwrap(),
        BridgeMessage::AuthOk {
            protocol_version: BRIDGE_PROTOCOL_VERSION
        }
    );
    assert_eq!(
        store
            .get_ai_settings()
            .unwrap()
            .bridge_pinned_origin
            .as_deref(),
        Some("chrome-extension://ext-a")
    );

    // 6. Different extension origin rejected while pinned.
    let (mut imposter_ws, _) = ws_connect(addr, "moz-extension://ext-other").await;
    ws_send_text(
        &mut imposter_ws,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token: token.clone(),
        })
        .unwrap(),
    )
    .await;
    assert_eq!(
        read_close_code(&mut imposter_ws).await,
        BRIDGE_CLOSE_AUTH_FAILED
    );

    // 7. Resetting paired origin lets a new connection displace ws1 with code 4001.
    server.reset_paired_origin().unwrap();
    let (mut ws2, _) = ws_connect(addr, "moz-extension://ext-new").await;
    ws_send_text(
        &mut ws2,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token: token.clone(),
        })
        .unwrap(),
    )
    .await;
    let (_, ok2) = ws_read_frame(&mut ws2).await;
    assert!(matches!(
        serde_json::from_slice::<BridgeMessage>(&ok2).unwrap(),
        BridgeMessage::AuthOk { .. }
    ));
    assert_eq!(read_close_code(&mut ws1).await, BRIDGE_CLOSE_DISPLACED);

    // 8. Round-trip ai_generate command: progress frames (injected/clicked) must NOT resolve early.
    let dispatch_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_ai_generate_async("req-42", BridgeTarget::Claude, "Hello", true, true)
                .await
        })
    };
    let (op, cmd_bytes) = ws_read_frame(&mut ws2).await;
    assert_eq!(op, 0x1);
    let cmd: BridgeMessage = serde_json::from_slice(&cmd_bytes).unwrap();
    assert!(matches!(
        cmd,
        BridgeMessage::Command {
            ref id,
            ai_generate: Some(ref payload),
            ..
        } if id == "req-42" && payload.launched_tab
    ));
    for progress in [AiGenerateStatus::Injected, AiGenerateStatus::Clicked] {
        ws_send_text(
            &mut ws2,
            &serde_json::to_string(&BridgeMessage::AiGenerateResult {
                id: "req-42".into(),
                protocol_version: BRIDGE_PROTOCOL_VERSION,
                status: progress,
                output: None,
                tab_url: Some("https://claude.ai/chat/1".into()),
                error: None,
            })
            .unwrap(),
        )
        .await;
    }
    ws_send_text(
        &mut ws2,
        &serde_json::to_string(&BridgeMessage::AiGenerateResult {
            id: "req-42".into(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            status: AiGenerateStatus::Completed,
            output: Some("Generated proposal draft".into()),
            tab_url: Some("https://claude.ai/chat/1".into()),
            error: None,
        })
        .unwrap(),
    )
    .await;
    assert_eq!(
        dispatch_task.await.unwrap(),
        BridgeDispatchResult::Completed {
            request_id: "req-42".into(),
            output: "Generated proposal draft".into(),
            tab_url: Some("https://claude.ai/chat/1".into()),
        }
    );

    // 9. Round-trip auth_fetch: disallowed URL rejected locally with forbidden_url.
    assert!(matches!(
        server
            .dispatch_auth_fetch_async("af-bad", Platform::Mostaql, "https://mostaql.com/settings")
            .await,
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::ForbiddenUrl,
            ..
        }
    ));

    // Allowlisted auth_fetch round-trips cleanly over the loopback WebSocket.
    let af_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_auth_fetch_async(
                "af-1",
                Platform::Mostaql,
                "https://mostaql.com/dashboard/bids",
            )
            .await
        })
    };
    let (op, af_cmd_bytes) = ws_read_frame(&mut ws2).await;
    assert_eq!(op, 0x1);
    let af_cmd: BridgeMessage = serde_json::from_slice(&af_cmd_bytes).unwrap();
    assert!(matches!(
        af_cmd,
        BridgeMessage::Command {
            ref id,
            command: BridgeCommandKind::AuthFetch,
            auth_fetch: Some(ref payload),
            ..
        } if id == "af-1"
            && payload.platform == Platform::Mostaql
            && payload.url == "https://mostaql.com/dashboard/bids"
            && payload.method == "GET"
    ));
    ws_send_text(
        &mut ws2,
        &serde_json::to_string(&BridgeMessage::AuthFetchResult {
            id: "af-1".into(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            status: AuthFetchStatus::Ok,
            http_status: Some(200),
            content_type: Some("text/html".into()),
            final_url: Some("https://mostaql.com/dashboard/bids".into()),
            body: Some("<html>bids</html>".into()),
            login_detected: false,
            challenge_detected: false,
            retry_after_ms: None,
            error: None,
        })
        .unwrap(),
    )
    .await;
    assert_eq!(
        af_task.await.unwrap(),
        AuthFetchDispatchResult::Response {
            request_id: "af-1".into(),
            status: AuthFetchStatus::Ok,
            http_status: Some(200),
            content_type: Some("text/html".into()),
            final_url: Some("https://mostaql.com/dashboard/bids".into()),
            body: Some("<html>bids</html>".into()),
            login_detected: false,
            challenge_detected: false,
            retry_after_ms: None,
            error: None,
        }
    );

    // 10. Round-trip autofill_proposal command with bid_usd and delivery_days.
    let auto_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_autofill_proposal_async(
                "auto-1",
                AutofillProposalPayload {
                    platform: Platform::Mostaql,
                    project_url: "https://mostaql.com/project/99".into(),
                    body: "Proposal body".into(),
                    bid_usd: Some(150.5),
                    delivery_days: Some(4),
                    force_overwrite: false,
                    submit: false,
                },
            )
            .await
        })
    };
    let (op, auto_cmd_bytes) = ws_read_frame(&mut ws2).await;
    assert_eq!(op, 0x1);
    let auto_cmd: BridgeMessage = serde_json::from_slice(&auto_cmd_bytes).unwrap();
    assert!(matches!(
        auto_cmd,
        BridgeMessage::Command {
            ref id,
            command: BridgeCommandKind::AutofillProposal,
            autofill_proposal: Some(ref payload),
            ..
        } if id == "auto-1"
            && payload.platform == Platform::Mostaql
            && payload.bid_usd == Some(150.5)
            && payload.delivery_days == Some(4)
            && !payload.force_overwrite
    ));
    ws_send_text(
        &mut ws2,
        &serde_json::to_string(&BridgeMessage::AutofillProposalResult {
            id: "auto-1".into(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            status: AutofillStatus::Partial,
            fields: vec![
                AutofillFieldResult {
                    field: "body".into(),
                    outcome: AutofillFieldOutcome::Filled,
                },
                AutofillFieldResult {
                    field: "bid_usd".into(),
                    outcome: AutofillFieldOutcome::SkippedNonEmpty,
                },
            ],
            form_limits: Some(radar_core::PrefillFormLimits {
                bid_min: Some(25.0),
                bid_max: None,
                bid_step: Some(5.0),
                days_min: Some(1),
                days_max: Some(60),
                days_step: Some(1),
                body_max_length: Some(4000),
            }),
            tab_url: Some("https://mostaql.com/project/99".into()),
            submit_block_reason: None,
            error: None,
        })
        .unwrap(),
    )
    .await;
    assert_eq!(
        auto_task.await.unwrap(),
        AutofillDispatchResult::Result {
            request_id: "auto-1".into(),
            status: AutofillStatus::Partial,
            fields: vec![
                AutofillFieldResult {
                    field: "body".into(),
                    outcome: AutofillFieldOutcome::Filled,
                },
                AutofillFieldResult {
                    field: "bid_usd".into(),
                    outcome: AutofillFieldOutcome::SkippedNonEmpty,
                },
            ],
            form_limits: Some(radar_core::PrefillFormLimits {
                bid_min: Some(25.0),
                bid_max: None,
                bid_step: Some(5.0),
                days_min: Some(1),
                days_max: Some(60),
                days_step: Some(1),
                body_max_length: Some(4000),
            }),
            tab_url: Some("https://mostaql.com/project/99".into()),
            submit_block_reason: None,
            error: None,
        }
    );
    let cached_mostaql = server
        .form_limits_cache()
        .resolve_for_platform(Platform::Mostaql);
    assert_eq!(cached_mostaql.bid_min, Some(25.0));
    assert_eq!(cached_mostaql.bid_step, Some(5.0));
    assert_eq!(cached_mostaql.days_max, Some(60));
    assert_eq!(cached_mostaql.body_max_length, Some(4000));

    // 11. Token rotation disconnects active client with 4002.
    let new_token = server.rotate_token().unwrap();
    assert_ne!(new_token, token);
    assert_eq!(read_close_code(&mut ws2).await, BRIDGE_CLOSE_AUTH_FAILED);

    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;
}

#[test]
fn fallback_rules_handle_offline_and_selector_failure_without_duplicate_tab() {
    struct FakeBridge(BridgeDispatchResult);
    impl BridgeDispatchPort for FakeBridge {
        fn is_connected(&self) -> bool {
            !matches!(self.0, BridgeDispatchResult::Offline)
        }
        fn dispatch_ai_generate(
            &self,
            _: &str,
            _: BridgeTarget,
            _: &str,
            _: bool,
        ) -> BridgeDispatchResult {
            self.0.clone()
        }
    }

    // Offline -> copy to clipboard AND open fresh chat URL.
    let cb = MemoryClipboard::new("");
    let launcher = RecordingUrlLauncher::default();
    let offline = dispatch_bridge_with_fallback(
        &FakeBridge(BridgeDispatchResult::Offline),
        &cb,
        &launcher,
        "id-1",
        BridgeTarget::Claude,
        "Prompt text",
        true,
    );
    assert!(offline.copied_to_clipboard);
    assert!(offline.opened_browser_tab);
    assert_eq!(cb.snapshot(), "Prompt text");
    assert_eq!(launcher.opened(), vec!["https://claude.ai/new"]);

    // Selector failed (extension IS connected) -> copy to clipboard WITHOUT opening a duplicate tab.
    let cb2 = MemoryClipboard::new("");
    let launcher2 = RecordingUrlLauncher::default();
    let sel_fail = dispatch_bridge_with_fallback(
        &FakeBridge(BridgeDispatchResult::SelectorFailed {
            reason: "textarea missing".into(),
            tab_url: Some("https://gemini.google.com/app".into()),
        }),
        &cb2,
        &launcher2,
        "id-2",
        BridgeTarget::Gemini,
        "Prompt text 2",
        true,
    );
    assert!(sel_fail.copied_to_clipboard);
    assert!(!sel_fail.opened_browser_tab);
    assert_eq!(cb2.snapshot(), "Prompt text 2");
    assert!(launcher2.opened().is_empty());
}

fn encode_masked_ws_frame(fin: bool, opcode: u8, bytes: &[u8]) -> Vec<u8> {
    let mask = [0x37u8, 0xFA, 0x21, 0x3D];
    let mut frame = Vec::with_capacity(14 + bytes.len());
    frame.push((if fin { 0x80 } else { 0x00 }) | (opcode & 0x0F));
    if bytes.len() <= 125 {
        frame.push(0x80 | bytes.len() as u8);
    } else if bytes.len() <= 65_535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, b) in bytes.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    frame
}

async fn ws_read_until_command(stream: &mut TcpStream) -> BridgeMessage {
    loop {
        let (op, bytes) = ws_read_frame(stream).await;
        if op == 0x1
            && let Ok(msg) = serde_json::from_slice::<BridgeMessage>(&bytes)
            && matches!(msg, BridgeMessage::Command { .. })
        {
            return msg;
        }
    }
}

#[tokio::test]
async fn bridge_reassembles_fragmented_large_auth_fetch_with_interleaved_ping() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store, secrets).with_timeouts(
        Duration::from_secs(2),
        Duration::from_secs(60),
        Duration::from_secs(10),
    );

    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = tokio::spawn({
        let s = server.clone();
        async move { s.serve(listener, shutdown_rx).await }
    });

    let (mut ws, resp) =
        ws_connect(addr, "chrome-extension://abcdefghijklmnopabcdefghijklmnop").await;
    assert!(resp.starts_with("HTTP/1.1 101 "));
    ws_send_text(
        &mut ws,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token,
        })
        .unwrap(),
    )
    .await;
    let (op, ok_bytes) = ws_read_frame(&mut ws).await;
    assert_eq!(op, 0x1);
    assert!(matches!(
        serde_json::from_slice::<BridgeMessage>(&ok_bytes).unwrap(),
        BridgeMessage::AuthOk { .. }
    ));

    // Dispatch an auth_fetch whose reply is >180 KB and split across 3 RFC 6455 fragments
    // (mirroring Chromium's ~128 KB WebSocket text frame fragmentation) with an interleaved Ping.
    let large_body = format!("<html><body>{}</body></html>", "x".repeat(180_000));
    let af_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_auth_fetch_async("af-frag", Platform::Mostaql, "https://mostaql.com/")
                .await
        })
    };
    let cmd = ws_read_until_command(&mut ws).await;
    assert!(matches!(cmd, BridgeMessage::Command { ref id, .. } if id == "af-frag"));

    let full_json = serde_json::to_string(&BridgeMessage::AuthFetchResult {
        id: "af-frag".into(),
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        status: AuthFetchStatus::Ok,
        http_status: Some(200),
        content_type: Some("text/html".into()),
        final_url: Some("https://mostaql.com/".into()),
        body: Some(large_body.clone()),
        login_detected: false,
        challenge_detected: false,
        retry_after_ms: None,
        error: None,
    })
    .unwrap();
    let raw = full_json.as_bytes();
    let split1 = 65_000;
    let split2 = 130_000;

    ws.write_all(&encode_masked_ws_frame(false, 0x1, &raw[..split1]))
        .await
        .unwrap();
    ws.write_all(&encode_masked_ws_frame(true, 0x9, b"hb"))
        .await
        .unwrap();
    ws.write_all(&encode_masked_ws_frame(false, 0x0, &raw[split1..split2]))
        .await
        .unwrap();
    ws.write_all(&encode_masked_ws_frame(true, 0x0, &raw[split2..]))
        .await
        .unwrap();

    // Server must answer the interleaved Ping with Pong without corrupting the reassembly buffer.
    let (pong_op, pong_payload) = ws_read_frame(&mut ws).await;
    assert_eq!(pong_op, 0xA);
    assert_eq!(pong_payload, b"hb");

    assert_eq!(
        af_task.await.unwrap(),
        AuthFetchDispatchResult::Response {
            request_id: "af-frag".into(),
            status: AuthFetchStatus::Ok,
            http_status: Some(200),
            content_type: Some("text/html".into()),
            final_url: Some("https://mostaql.com/".into()),
            body: Some(large_body),
            login_detected: false,
            challenge_detected: false,
            retry_after_ms: None,
            error: None,
        }
    );

    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;
}

#[tokio::test]
async fn bridge_keepalive_does_not_corrupt_in_flight_slow_frame() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    // Very short keepalive interval so multiple keepalives fire mid-frame.
    let server = BridgeServer::new(store, secrets).with_timeouts(
        Duration::from_secs(2),
        Duration::from_millis(20),
        Duration::from_secs(10),
    );

    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = tokio::spawn({
        let s = server.clone();
        async move { s.serve(listener, shutdown_rx).await }
    });

    let (mut ws, _) = ws_connect(addr, "chrome-extension://abcdefghijklmnopabcdefghijklmnop").await;
    ws_send_text(
        &mut ws,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token,
        })
        .unwrap(),
    )
    .await;
    let _ = ws_read_frame(&mut ws).await; // auth_ok

    let af_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_auth_fetch_async("af-slow", Platform::Mostaql, "https://mostaql.com/")
                .await
        })
    };
    let cmd = ws_read_until_command(&mut ws).await;
    assert!(matches!(cmd, BridgeMessage::Command { ref id, .. } if id == "af-slow"));

    let json = serde_json::to_string(&BridgeMessage::AuthFetchResult {
        id: "af-slow".into(),
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        status: AuthFetchStatus::Ok,
        http_status: Some(200),
        content_type: Some("text/html".into()),
        final_url: Some("https://mostaql.com/".into()),
        body: Some("<html>ok</html>".into()),
        login_detected: false,
        challenge_detected: false,
        retry_after_ms: None,
        error: None,
    })
    .unwrap();
    let frame = encode_masked_ws_frame(true, 0x1, json.as_bytes());
    let mid = frame.len() / 2;

    // Send first half of a single WebSocket frame, wait across several keepalive ticks, then send rest.
    ws.write_all(&frame[..mid]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    ws.write_all(&frame[mid..]).await.unwrap();

    assert!(matches!(
        af_task.await.unwrap(),
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::Ok,
            body: Some(ref body),
            ..
        } if body == "<html>ok</html>"
    ));

    // Verify close_launched_tab emits the expected control message on the active socket.
    assert!(server.close_launched_tab("https://mostaql.com/dashboard/bids"));
    let close_msg = loop {
        let (op, bytes) = ws_read_frame(&mut ws).await;
        if op == 0x1
            && let Ok(msg) = serde_json::from_slice::<BridgeMessage>(&bytes)
            && matches!(msg, BridgeMessage::CloseLaunchedTab { .. })
        {
            break msg;
        }
    };
    assert!(matches!(
        close_msg,
        BridgeMessage::CloseLaunchedTab { ref url, .. } if url == "https://mostaql.com/dashboard/bids"
    ));

    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;
}

async fn connect_and_auth(addr: std::net::SocketAddr, origin: &str, token: &str) -> TcpStream {
    let (mut ws, resp) = ws_connect(addr, origin).await;
    assert!(resp.starts_with("HTTP/1.1 101 "));
    ws_send_text(
        &mut ws,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token: token.to_string(),
        })
        .unwrap(),
    )
    .await;
    let (op, ok_bytes) = ws_read_frame(&mut ws).await;
    assert_eq!(op, 0x1);
    assert!(matches!(
        serde_json::from_slice::<BridgeMessage>(&ok_bytes).unwrap(),
        BridgeMessage::AuthOk { .. }
    ));
    ws
}

async fn spawn_all_three_in_flight(
    server: &BridgeServer,
    ws: &mut TcpStream,
    prefix: &str,
) -> (
    tokio::task::JoinHandle<BridgeDispatchResult>,
    tokio::task::JoinHandle<AuthFetchDispatchResult>,
    tokio::task::JoinHandle<AutofillDispatchResult>,
) {
    let ai_id = format!("{prefix}-ai");
    let af_id = format!("{prefix}-af");
    let auto_id = format!("{prefix}-auto");

    let ai_task = {
        let s = server.clone();
        let id = ai_id.clone();
        tokio::spawn(async move {
            s.dispatch_ai_generate_async(&id, BridgeTarget::Claude, "Hello", true, false)
                .await
        })
    };
    let af_task = {
        let s = server.clone();
        let id = af_id.clone();
        tokio::spawn(async move {
            s.dispatch_auth_fetch_async(
                &id,
                Platform::Mostaql,
                "https://mostaql.com/dashboard/bids",
            )
            .await
        })
    };
    let auto_task = {
        let s = server.clone();
        let id = auto_id.clone();
        tokio::spawn(async move {
            s.dispatch_autofill_proposal_async(
                &id,
                AutofillProposalPayload {
                    platform: Platform::Mostaql,
                    project_url: "https://mostaql.com/project/101".into(),
                    body: "Proposal body".into(),
                    bid_usd: Some(120.0),
                    delivery_days: Some(3),
                    force_overwrite: false,
                    submit: false,
                },
            )
            .await
        })
    };

    // Wait until all 3 commands have been sent over the wire (so all 3 are registered in `pending`).
    let mut seen = std::collections::HashSet::new();
    while seen.len() < 3 {
        let cmd = ws_read_until_command(ws).await;
        if let BridgeMessage::Command { id, .. } = cmd {
            seen.insert(id);
        }
    }
    assert!(seen.contains(&ai_id));
    assert!(seen.contains(&af_id));
    assert!(seen.contains(&auto_id));

    (ai_task, af_task, auto_task)
}

#[tokio::test]
async fn bridge_fails_in_flight_requests_immediately_on_token_rotation() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store, secrets).with_timeouts(
        Duration::from_secs(2),
        Duration::from_secs(60),
        Duration::from_secs(125),
    );
    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = tokio::spawn({
        let s = server.clone();
        async move { s.serve(listener, shutdown_rx).await }
    });

    let mut ws = connect_and_auth(addr, "chrome-extension://ext-rot", &token).await;
    let (ai_task, af_task, auto_task) = spawn_all_three_in_flight(&server, &mut ws, "rot").await;

    let started = std::time::Instant::now();
    let _ = server.rotate_token().unwrap();

    let (ai_res, af_res, auto_res) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(ai_task, af_task, auto_task)
    })
    .await
    .expect("in-flight callers must fail immediately on token rotation instead of hanging");

    assert_eq!(ai_res.unwrap(), BridgeDispatchResult::Offline);
    assert_eq!(af_res.unwrap(), AuthFetchDispatchResult::Offline);
    assert_eq!(auto_res.unwrap(), AutofillDispatchResult::Offline);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "token rotation took {:?} to wake pending callers",
        started.elapsed()
    );
    assert_eq!(read_close_code(&mut ws).await, BRIDGE_CLOSE_AUTH_FAILED);

    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;
}

#[tokio::test]
async fn bridge_fails_in_flight_requests_immediately_on_displacement() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store, secrets).with_timeouts(
        Duration::from_secs(2),
        Duration::from_secs(60),
        Duration::from_secs(125),
    );
    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = tokio::spawn({
        let s = server.clone();
        async move { s.serve(listener, shutdown_rx).await }
    });

    let origin = "chrome-extension://ext-disp";
    let mut ws1 = connect_and_auth(addr, origin, &token).await;
    let (ai_task, af_task, auto_task) = spawn_all_three_in_flight(&server, &mut ws1, "disp").await;

    let started = std::time::Instant::now();
    let mut ws2 = connect_and_auth(addr, origin, &token).await;

    let (ai_res, af_res, auto_res) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(ai_task, af_task, auto_task)
    })
    .await
    .expect("in-flight callers must fail immediately on displacement instead of hanging");

    assert_eq!(ai_res.unwrap(), BridgeDispatchResult::Offline);
    assert_eq!(af_res.unwrap(), AuthFetchDispatchResult::Offline);
    assert_eq!(auto_res.unwrap(), AutofillDispatchResult::Offline);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "displacement took {:?} to wake pending callers",
        started.elapsed()
    );
    assert_eq!(read_close_code(&mut ws1).await, BRIDGE_CLOSE_DISPLACED);

    // Ensure the replacing socket remains healthy for subsequent commands.
    let af2_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_auth_fetch_async("disp-af-after", Platform::Mostaql, "https://mostaql.com/")
                .await
        })
    };
    let cmd = ws_read_until_command(&mut ws2).await;
    assert!(matches!(cmd, BridgeMessage::Command { ref id, .. } if id == "disp-af-after"));
    ws_send_text(
        &mut ws2,
        &serde_json::to_string(&BridgeMessage::AuthFetchResult {
            id: "disp-af-after".into(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            status: AuthFetchStatus::Ok,
            http_status: Some(200),
            content_type: Some("text/html".into()),
            final_url: Some("https://mostaql.com/".into()),
            body: Some("<html>fresh</html>".into()),
            login_detected: false,
            challenge_detected: false,
            retry_after_ms: None,
            error: None,
        })
        .unwrap(),
    )
    .await;
    assert!(matches!(
        af2_task.await.unwrap(),
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::Ok,
            body: Some(ref b),
            ..
        } if b == "<html>fresh</html>"
    ));

    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;
}

#[tokio::test]
async fn bridge_fails_in_flight_requests_immediately_on_shutdown() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store, secrets).with_timeouts(
        Duration::from_secs(2),
        Duration::from_secs(60),
        Duration::from_secs(125),
    );
    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = tokio::spawn({
        let s = server.clone();
        async move { s.serve(listener, shutdown_rx).await }
    });

    let mut ws = connect_and_auth(addr, "chrome-extension://ext-shut", &token).await;
    let (ai_task, af_task, auto_task) = spawn_all_three_in_flight(&server, &mut ws, "shut").await;

    let started = std::time::Instant::now();
    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;

    let (ai_res, af_res, auto_res) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(ai_task, af_task, auto_task)
    })
    .await
    .expect("in-flight callers must fail immediately on bridge shutdown instead of hanging");

    assert_eq!(ai_res.unwrap(), BridgeDispatchResult::Offline);
    assert_eq!(af_res.unwrap(), AuthFetchDispatchResult::Offline);
    assert_eq!(auto_res.unwrap(), AutofillDispatchResult::Offline);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "shutdown took {:?} to wake pending callers",
        started.elapsed()
    );
    assert_eq!(read_close_code(&mut ws).await, 1001);
}

async fn reserve_ephemeral_port() -> u16 {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    listener.local_addr().unwrap().port()
}

#[tokio::test]
async fn bridge_supervisor_reloads_port_toggles_enabled_and_reports_bind_errors_live() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store, secrets);

    let port_a = reserve_ephemeral_port().await;
    let mut port_b = reserve_ephemeral_port().await;
    while port_b == port_a {
        port_b = reserve_ephemeral_port().await;
    }

    let (cfg_tx, cfg_rx) = watch::channel(BridgeRuntimeConfig {
        enabled: true,
        port: port_a,
    });
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();

    let sup_handle = tokio::spawn({
        let s = server.clone();
        async move {
            run_bridge_supervisor(s, cfg_rx, shutdown_rx, move |ev| {
                let _ = ev_tx.send(ev);
            })
            .await;
        }
    });

    // 1. Starts bound on port_a and accepts an authenticated WebSocket client.
    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev, BridgeSupervisorEvent::Bound { port: port_a });
    assert!(server.status().running);
    assert!(server.status().last_error.is_none());

    let addr_a = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port_a));
    let mut ws_a = connect_and_auth(addr_a, "chrome-extension://ext-live", &token).await;
    assert!(server.is_connected());

    // 2. Changing port live stops port_a (disconnecting ws_a & freeing port_a) and binds port_b.
    cfg_tx
        .send(BridgeRuntimeConfig {
            enabled: true,
            port: port_b,
        })
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev, BridgeSupervisorEvent::Bound { port: port_b });
    assert_eq!(read_close_code(&mut ws_a).await, 1001);
    assert!(
        TcpStream::connect(addr_a).await.is_err(),
        "old port_a listener must be closed after live port reload"
    );

    let addr_b = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port_b));
    let mut ws_b = connect_and_auth(addr_b, "chrome-extension://ext-live", &token).await;
    assert!(server.is_connected());

    // 3. Disabling bridge live shuts down port_b and clears running/connected state.
    cfg_tx
        .send(BridgeRuntimeConfig {
            enabled: false,
            port: port_b,
        })
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev, BridgeSupervisorEvent::Stopped);
    assert_eq!(read_close_code(&mut ws_b).await, 1001);
    assert!(!server.status().running);
    assert!(!server.status().connected);
    assert!(server.status().last_error.is_none());
    assert!(
        TcpStream::connect(addr_b).await.is_err(),
        "port_b listener must be closed while bridge is disabled"
    );

    // 4. Attempting to bind an occupied port reports BindFailed and sets status.last_error.
    let blocker = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let blocked_port = blocker.local_addr().unwrap().port();
    cfg_tx
        .send(BridgeRuntimeConfig {
            enabled: true,
            port: blocked_port,
        })
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ev {
        BridgeSupervisorEvent::BindFailed { port, error } => {
            assert_eq!(port, blocked_port);
            assert!(error.contains(&blocked_port.to_string()));
        }
        other => panic!("expected BindFailed, got {other:?}"),
    }
    assert!(!server.status().running);
    assert!(
        server
            .status()
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains(&blocked_port.to_string()))
    );

    // 5. Dropping the blocker and re-sending the same port recovers live and clears last_error.
    drop(blocker);
    cfg_tx
        .send(BridgeRuntimeConfig {
            enabled: true,
            port: blocked_port,
        })
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev, BridgeSupervisorEvent::Bound { port: blocked_port });
    assert!(server.status().running);
    assert!(server.status().last_error.is_none());

    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), sup_handle)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn bridge_rejects_v1_handshake_and_round_trips_auto_submit_outcomes() {
    use radar_core::SubmitBlockReason;

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let secrets = SecretStore::in_memory();
    let token = secrets.get_or_create_bridge_token().unwrap();
    let server = BridgeServer::new(store, secrets).with_timeouts(
        Duration::from_millis(500),
        Duration::from_secs(20),
        Duration::from_secs(5),
    );
    let listener = BridgeServer::bind_loopback(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let serve_handle = tokio::spawn({
        let s = server.clone();
        async move { s.serve(listener, shutdown_rx).await }
    });

    // 1. Stale v1 extension is rejected fail-closed at handshake.
    let (mut ws_v1, _) = ws_connect(addr, "chrome-extension://test-id").await;
    ws_send_text(
        &mut ws_v1,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: 1,
            token: token.clone(),
        })
        .unwrap(),
    )
    .await;
    assert_eq!(read_close_code(&mut ws_v1).await, BRIDGE_CLOSE_AUTH_FAILED);

    // 2. v2 handshake succeeds and forwards submit=true + Submitted / SubmitBlocked outcomes.
    let (mut ws, _) = ws_connect(addr, "chrome-extension://test-id").await;
    ws_send_text(
        &mut ws,
        &serde_json::to_string(&BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token,
        })
        .unwrap(),
    )
    .await;
    let (_, auth_ok_bytes) = ws_read_frame(&mut ws).await;
    let auth_ok: BridgeMessage = serde_json::from_slice(&auth_ok_bytes).unwrap();
    assert_eq!(
        auth_ok,
        BridgeMessage::AuthOk {
            protocol_version: BRIDGE_PROTOCOL_VERSION
        }
    );

    let submit_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_autofill_proposal_async(
                "sub-ok",
                AutofillProposalPayload {
                    platform: Platform::Mostaql,
                    project_url: "https://mostaql.com/project/1301637".into(),
                    body: "Clean proposal".into(),
                    bid_usd: Some(200.0),
                    delivery_days: Some(5),
                    force_overwrite: true,
                    submit: true,
                },
            )
            .await
        })
    };
    let (_, cmd_bytes) = ws_read_frame(&mut ws).await;
    let cmd: BridgeMessage = serde_json::from_slice(&cmd_bytes).unwrap();
    assert!(matches!(
        cmd,
        BridgeMessage::Command {
            ref id,
            command: BridgeCommandKind::AutofillProposal,
            autofill_proposal: Some(ref p),
            ..
        } if id == "sub-ok" && p.submit
    ));
    ws_send_text(
        &mut ws,
        &serde_json::to_string(&BridgeMessage::AutofillProposalResult {
            id: "sub-ok".into(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            status: AutofillStatus::Submitted,
            fields: vec![AutofillFieldResult {
                field: "body".into(),
                outcome: AutofillFieldOutcome::Filled,
            }],
            form_limits: None,
            tab_url: Some("https://mostaql.com/project/1301637".into()),
            submit_block_reason: None,
            error: None,
        })
        .unwrap(),
    )
    .await;
    assert!(matches!(
        submit_task.await.unwrap(),
        AutofillDispatchResult::Result {
            status: AutofillStatus::Submitted,
            submit_block_reason: None,
            ..
        }
    ));

    let blocked_task = {
        let s = server.clone();
        tokio::spawn(async move {
            s.dispatch_autofill_proposal_async(
                "sub-blk",
                AutofillProposalPayload {
                    platform: Platform::Mostaql,
                    project_url: "https://mostaql.com/project/1301637".into(),
                    body: "Blocked proposal".into(),
                    bid_usd: Some(200.0),
                    delivery_days: Some(5),
                    force_overwrite: true,
                    submit: true,
                },
            )
            .await
        })
    };
    let _ = ws_read_frame(&mut ws).await;
    ws_send_text(
        &mut ws,
        &serde_json::to_string(&BridgeMessage::AutofillProposalResult {
            id: "sub-blk".into(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            status: AutofillStatus::SubmitBlocked,
            fields: vec![AutofillFieldResult {
                field: "body".into(),
                outcome: AutofillFieldOutcome::Filled,
            }],
            form_limits: None,
            tab_url: Some("https://mostaql.com/project/1301637".into()),
            submit_block_reason: Some(SubmitBlockReason::CaptchaDetected),
            error: Some("CAPTCHA detected".into()),
        })
        .unwrap(),
    )
    .await;
    assert!(matches!(
        blocked_task.await.unwrap(),
        AutofillDispatchResult::Result {
            status: AutofillStatus::SubmitBlocked,
            submit_block_reason: Some(SubmitBlockReason::CaptchaDetected),
            ..
        }
    ));

    let _ = shutdown_tx.send(true);
    let _ = serve_handle.await;
}
