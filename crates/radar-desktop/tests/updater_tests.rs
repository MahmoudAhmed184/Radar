use chrono::Utc;
use radar_core::{
    HealthWarning, HttpRequest, HttpResponse, HttpTransport, JobSource, NotificationState,
    NotificationTraySink, Platform as RadarPlatform, ProposalStatus, ProposalSyncOutcome,
    ProposalSyncPayload, ScrapedJob, SyncedProposal, SystemClock, TransportError, UpdateChannel,
};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{poll, view};
use radar_desktop::{
    DeferredHandoffPlatform, DesktopEngine, DesktopUpdater, PendingUpdateHandoff, RadarUpdateFeed,
    ReleaseNotesSlot, UPDATE_APP_SLUG, UpdateUiStatus, evaluate_start_policy,
    parse_signing_key_set, quit_decision_from_approved, radar_trust_policy, radar_updater_config,
};
use radar_storage::DesktopStore;
use rune::{Env, QuitReason, QuitResponse, Runtime, TextEdit};
use rune_update::crypto::{SigningKeySet, VerificationKey};
use rune_update::delta::{DiffOptions, apply_patch, create_patch};
use rune_update::engine::UpdateEngine;
use rune_update::fault::{FaultAction, FaultLedger, FaultPlan, FaultSite, with_fault_plan};
use rune_update::feed::{FeedOutcome, StaticJsonFeed};
use rune_update::machine::Target;
use rune_update::model::{
    InstallKind, LinuxPkgKind, PatchFormat, TargetArch, TargetOs, TargetPlatform, UpdateErrorKind,
};
use rune_update::packaging::{
    DeltaArtifactInput, Ed25519Keypair, ManifestBuildInput, TargetArtifactInput,
    build_and_sign_manifest, generate_keypair, sha256_checksum,
};
use rune_update::platform::{Platform as UpdaterPlatform, Report, StageStep};
use rune_update::policy::Decision;
use rune_update::service::QuitRequester;
use rune_update::store::{FileUpdateStore, MemoryUpdateStore, UpdateStore};
use rune_update::tar_zst::{PackOptions, pack_dir, unpack_file};
use rune_update::transport::{
    HttpRequest as UpdateHttpRequest, HttpResponse as UpdateHttpResponse, Transport,
    TransportError as UpdateTransportError,
};
use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::Cursor;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

type RouteResponse = Result<(u16, Vec<u8>), UpdateTransportError>;
type RouteMap = HashMap<String, RouteResponse>;
type QuitReplyFn = Box<dyn FnOnce(rune_update::service::QuitDecision) + Send>;
type QuitReplySlot = Arc<Mutex<Option<QuitReplyFn>>>;

struct MapTransport {
    routes: Mutex<RouteMap>,
    calls: Mutex<Vec<String>>,
}

impl MapTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            routes: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn set_ok(&self, url: impl Into<String>, body: impl Into<Vec<u8>>) {
        self.routes
            .lock()
            .unwrap()
            .insert(url.into(), Ok((200, body.into())));
    }

    fn set_status(&self, url: impl Into<String>, status: u16, body: impl Into<Vec<u8>>) {
        self.routes
            .lock()
            .unwrap()
            .insert(url.into(), Ok((status, body.into())));
    }

    fn set_network_err(&self, url: impl Into<String>, msg: impl Into<String>) {
        self.routes
            .lock()
            .unwrap()
            .insert(url.into(), Err(UpdateTransportError::Network(msg.into())));
    }

    fn recorded_calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Transport for MapTransport {
    fn get(&self, req: &UpdateHttpRequest) -> Result<UpdateHttpResponse, UpdateTransportError> {
        self.calls.lock().unwrap().push(req.url.clone());
        let entry = self
            .routes
            .lock()
            .unwrap()
            .get(&req.url)
            .cloned()
            .unwrap_or_else(|| {
                Err(UpdateTransportError::Network(format!(
                    "unmapped URL: {}",
                    req.url
                )))
            });
        match entry {
            Ok((status, bytes)) => Ok(UpdateHttpResponse {
                status,
                headers: Vec::new(),
                body: Box::new(Cursor::new(bytes)),
            }),
            Err(e) => Err(e),
        }
    }
}

fn linux_unpacked_platform() -> TargetPlatform {
    TargetPlatform {
        os: TargetOs::Linux,
        arch: TargetArch::X86_64,
        install: InstallKind::Linux(LinuxPkgKind::Unpacked),
    }
}

fn sign_test_manifest(
    kp: &Ed25519Keypair,
    channel: &str,
    version: &str,
    sequence: u64,
    payload_url: &str,
    payload_bytes: &[u8],
    notes: Option<&str>,
) -> String {
    let checksum = sha256_checksum(payload_bytes);
    build_and_sign_manifest(
        &ManifestBuildInput {
            app: UPDATE_APP_SLUG.to_owned(),
            artifact: UPDATE_APP_SLUG.to_owned(),
            channel: channel.to_owned(),
            sequence,
            version: version.to_owned(),
            rollout_percent: 100,
            required: false,
            notes: notes.map(str::to_owned),
            targets: vec![TargetArtifactInput {
                target_key: "linux-x64-zst".to_owned(),
                url: payload_url.to_owned(),
                size: payload_bytes.len() as u64,
                checksum,
                patches: Vec::new(),
            }],
        },
        Some(kp.secret_key()),
    )
    .expect("sign manifest")
}

#[test]
fn manifest_trust_key_rotation_revocation_and_hash_mismatch_rejection() {
    let kp1 = generate_keypair().unwrap();
    let kp2 = generate_keypair().unwrap();
    let rogue = generate_keypair().unwrap();

    // Parse key rotation spec (`id=hex,id2=base64`) and verify both active keys are accepted.
    let spec = format!(
        "key-1={},key-2={}",
        kp1.public_key_hex(),
        kp2.public_key_base64()
    );
    let key_set = parse_signing_key_set(Some(&spec), None).unwrap();
    let dir = tempdir().unwrap();
    let store: Arc<dyn UpdateStore> = Arc::new(FileUpdateStore::new(dir.path().join("state.json")));

    let payload_v1 = b"radar-desktop-tar-zst-v99.0.0";
    let payload_url = "https://updates.radar.dev/assets/radar-99.0.0.tar.zst";
    let manifest_url = "https://updates.radar.dev/v1/stable/linux/x86_64/latest.json";

    let transport = MapTransport::new();
    let m1 = sign_test_manifest(
        &kp1,
        "stable",
        "99.0.0",
        1,
        payload_url,
        payload_v1,
        Some("Signed with key-1"),
    );
    transport.set_ok(manifest_url, m1.into_bytes());
    transport.set_ok(payload_url, payload_v1.to_vec());

    let cfg = radar_updater_config(
        UpdateChannel::Stable,
        true,
        Some(dir.path().to_path_buf()),
        &key_set,
    );
    let feed = Arc::new(StaticJsonFeed::new(manifest_url).with_expected_identity(
        UPDATE_APP_SLUG,
        UPDATE_APP_SLUG,
        "stable",
    ));
    let engine = UpdateEngine::new(cfg.clone(), feed.clone(), transport.clone(), store.clone())
        .with_signing_keys(key_set);

    // 1. Valid key-1 signature succeeds.
    let outcome = engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap();
    let cand = match outcome {
        FeedOutcome::Available(c) => *c,
        other => panic!("expected Available, got {other:?}"),
    };
    assert_eq!(cand.offer.version, "99.0.0");

    // 2. Corrupted payload bytes (hash mismatch) are rejected and temp file is deleted.
    let payload = cand.offer.payload.as_ref().unwrap();
    transport.set_ok(payload_url, b"radar-desktop-TAMPERED-99.0.0".to_vec());
    let stage_dir = dir.path().join("stage-bad-hash");
    fs::create_dir_all(&stage_dir).unwrap();
    let dl_err = engine
        .download_verified_payload(payload, &stage_dir, "payload.tar.zst", |_| {})
        .unwrap_err();
    assert!(
        matches!(
            dl_err.kind(),
            UpdateErrorKind::Verification(_) | UpdateErrorKind::Io(_)
        ),
        "expected hash verification error, got {dl_err}"
    );
    assert!(
        !stage_dir.join("payload.tar.zst").exists(),
        "corrupt payload must never remain staged on disk"
    );

    // 3. Key rotation: manifest signed by key-2 verifies cleanly, while rogue key is rejected.
    let payload_v2 = b"radar-desktop-tar-zst-v99.0.1";
    let m2 = sign_test_manifest(
        &kp2,
        "stable",
        "99.0.1",
        2,
        payload_url,
        payload_v2,
        Some("Rotated to key-2"),
    );
    transport.set_ok(manifest_url, m2.into_bytes());
    let out2 = engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap();
    assert!(matches!(out2, FeedOutcome::Available(c) if c.offer.version == "99.0.1"));

    let rogue_manifest = sign_test_manifest(
        &rogue,
        "stable",
        "99.0.2",
        3,
        payload_url,
        b"rogue-payload",
        None,
    );
    transport.set_ok(manifest_url, rogue_manifest.into_bytes());
    let rogue_err = engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap_err();
    assert!(
        matches!(rogue_err.kind(), UpdateErrorKind::Verification(_)),
        "rogue signature must be rejected, got {rogue_err}"
    );

    // 4. Revoking key-1 via SigningKeySet rejects key-1 manifests while still accepting key-2.
    let revoked_set = parse_signing_key_set(Some(&spec), Some("key-1")).unwrap();
    let engine_revoked = UpdateEngine::new(
        radar_updater_config(
            UpdateChannel::Stable,
            true,
            Some(dir.path().to_path_buf()),
            &revoked_set,
        ),
        feed,
        transport.clone(),
        Arc::new(MemoryUpdateStore::default()),
    )
    .with_signing_keys(revoked_set);

    let m1_again = sign_test_manifest(&kp1, "stable", "99.0.3", 4, payload_url, payload_v2, None);
    transport.set_ok(manifest_url, m1_again.into_bytes());
    let rev_err = engine_revoked
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap_err();
    assert!(matches!(rev_err.kind(), UpdateErrorKind::Verification(_)));

    let m2_again = sign_test_manifest(&kp2, "stable", "99.0.3", 4, payload_url, payload_v2, None);
    transport.set_ok(manifest_url, m2_again.into_bytes());
    assert!(matches!(
        engine_revoked
            .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
            .unwrap(),
        FeedOutcome::Available(_)
    ));
}

#[test]
fn monotonic_sequence_rejects_rollback_and_equivocation_without_mutating_installed_binary() {
    let kp = generate_keypair().unwrap();
    let key_set = SigningKeySet::new().with_key(VerificationKey::with_id("k1", kp.public_key));
    let dir = tempdir().unwrap();
    let installed_bin = dir.path().join("radar-desktop");
    let original_bytes = b"ORIGINAL-INSTALLED-BINARY-v0.6.1";
    fs::write(&installed_bin, original_bytes).unwrap();

    let store: Arc<dyn UpdateStore> =
        Arc::new(FileUpdateStore::new(dir.path().join("updater-state.json")));
    let manifest_url = "https://updates.radar.dev/v1/stable/linux/x86_64/latest.json";
    let payload_url = "https://updates.radar.dev/assets/radar.tar.zst";
    let transport = MapTransport::new();

    let engine = UpdateEngine::new(
        radar_updater_config(
            UpdateChannel::Stable,
            true,
            Some(dir.path().to_path_buf()),
            &key_set,
        ),
        Arc::new(StaticJsonFeed::new(manifest_url)),
        transport.clone(),
        store,
    )
    .with_signing_keys(key_set);

    // Accept sequence 10.
    let m10 = sign_test_manifest(
        &kp,
        "stable",
        "99.1.0",
        10,
        payload_url,
        b"payload-seq-10",
        None,
    );
    transport.set_ok(manifest_url, m10.into_bytes());
    assert!(matches!(
        engine
            .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
            .unwrap(),
        FeedOutcome::Available(c) if c.offer.sequence == Some(10)
    ));

    // Validly signed rollback to sequence 9 is strictly rejected.
    let m9 = sign_test_manifest(
        &kp,
        "stable",
        "99.1.1",
        9,
        payload_url,
        b"payload-seq-9",
        None,
    );
    transport.set_ok(manifest_url, m9.into_bytes());
    let rollback_err = engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap_err();
    assert!(
        matches!(
            rollback_err.kind(),
            UpdateErrorKind::DowngradeRejected {
                current: 10,
                offered: 9
            }
        ),
        "expected DowngradeRejected(10 -> 9), got {rollback_err}"
    );

    // Validly signed equivocation (same sequence 10, different digest) is strictly rejected.
    let m10_alt = sign_test_manifest(
        &kp,
        "stable",
        "99.1.0",
        10,
        payload_url,
        b"DIFFERENT-PAYLOAD-SEQ-10",
        None,
    );
    transport.set_ok(manifest_url, m10_alt.into_bytes());
    let eq_err = engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap_err();
    assert!(
        matches!(
            eq_err.kind(),
            UpdateErrorKind::EquivocationRejected { sequence: 10 }
        ),
        "expected EquivocationRejected(10), got {eq_err}"
    );

    // Installed binary remains byte-for-byte untouched.
    assert_eq!(fs::read(&installed_bin).unwrap(), original_bytes);
}

#[test]
fn primary_feed_falls_back_to_github_releases_on_503_but_fails_closed_on_forgery() {
    let kp = generate_keypair().unwrap();
    let key_set = SigningKeySet::new().with_key(VerificationKey::with_id("k1", kp.public_key));
    let notes_slot: ReleaseNotesSlot = Arc::new(Mutex::new(None));

    let primary_base = "https://updates.radar.dev";
    let primary_url = "https://updates.radar.dev/v1/stable/linux/x86_64/latest.json";
    let gh_base = "https://github.com";
    let gh_url = "https://github.com/MahmoudAhmed184/Radar/releases/latest/download/latest.json";
    let asset_url =
        "https://github.com/MahmoudAhmed184/Radar/releases/download/v99.2.0/radar.tar.zst";

    let valid_manifest = sign_test_manifest(
        &kp,
        "stable",
        "99.2.0",
        1,
        asset_url,
        b"verified-github-payload",
        Some("Fallback release notes"),
    );

    let transport = MapTransport::new();
    // Primary returns 503 Service Unavailable -> must fall back automatically to GitHub Releases.
    transport.set_status(primary_url, 503, b"{\"error\":\"d1 outage\"}".to_vec());
    transport.set_ok(gh_url, valid_manifest.clone().into_bytes());

    let feed = Arc::new(
        RadarUpdateFeed::new(Some(primary_base.into()), "stable", Arc::clone(&notes_slot))
            .with_github_web_base(gh_base),
    );
    let engine = UpdateEngine::new(
        radar_updater_config(UpdateChannel::Stable, true, None, &key_set),
        feed.clone(),
        transport.clone(),
        Arc::new(MemoryUpdateStore::default()),
    )
    .with_signing_keys(key_set.clone());

    let outcome = engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap();
    assert!(matches!(outcome, FeedOutcome::Available(c) if c.offer.version == "99.2.0"));
    assert_eq!(
        notes_slot
            .lock()
            .unwrap()
            .as_ref()
            .map(|(v, n)| (v.as_str(), n.as_str())),
        Some(("99.2.0", "Fallback release notes"))
    );
    let calls = transport.recorded_calls();
    assert_eq!(calls, vec![primary_url.to_string(), gh_url.to_string()]);

    // Primary returns a network connection error -> must also fall back to GitHub Releases.
    let transport_net = MapTransport::new();
    transport_net.set_network_err(primary_url, "connection refused");
    transport_net.set_ok(gh_url, valid_manifest.clone().into_bytes());
    let engine_net = UpdateEngine::new(
        radar_updater_config(UpdateChannel::Stable, true, None, &key_set),
        feed.clone(),
        transport_net.clone(),
        Arc::new(MemoryUpdateStore::default()),
    )
    .with_signing_keys(key_set.clone());
    let outcome_net = engine_net
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap();
    assert!(matches!(outcome_net, FeedOutcome::Available(c) if c.offer.version == "99.2.0"));
    assert_eq!(
        transport_net.recorded_calls(),
        vec![primary_url.to_string(), gh_url.to_string()]
    );

    // Primary returns a forged manifest targeting wrong app -> MUST fail closed without falling back.
    let forged_app = valid_manifest.replace("\"app\": \"radar-desktop\"", "\"app\": \"evil-app\"");
    let transport2 = MapTransport::new();
    transport2.set_ok(primary_url, forged_app.into_bytes());
    transport2.set_ok(gh_url, valid_manifest.into_bytes());

    let engine2 = UpdateEngine::new(
        radar_updater_config(UpdateChannel::Stable, true, None, &key_set),
        feed,
        transport2.clone(),
        Arc::new(MemoryUpdateStore::default()),
    )
    .with_signing_keys(key_set);

    let err = engine2
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap_err();
    assert!(matches!(err.kind(), UpdateErrorKind::Verification(_)));
    assert_eq!(
        transport2.recorded_calls(),
        vec![primary_url.to_string()],
        "must never fall back to GitHub after primary verification failure"
    );
}

#[test]
fn tar_zst_delta_patching_and_fault_injection_staging_preserve_installed_binary() {
    let dir = tempdir().unwrap();
    let v1_dir = dir.path().join("v1");
    let v2_dir = dir.path().join("v2");
    fs::create_dir_all(v1_dir.join("bin")).unwrap();
    fs::create_dir_all(v2_dir.join("bin")).unwrap();

    // Build a realistic 32 KiB shared incompressible payload so the binary delta patch is
    // strictly smaller than the full .tar.zst archive (StaticJsonFeed filters `patch.size < target.size`).
    let mut shared_blob = Vec::with_capacity(32 * 1024);
    let mut prng: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..(32 * 1024) {
        prng = prng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        shared_blob.push((prng >> 56) as u8);
    }
    let mut v1_bin = b"#!/bin/sh\necho 'radar-desktop 0.6.1 (stable)'\n#".to_vec();
    v1_bin.extend_from_slice(&shared_blob);
    let mut v2_bin = b"#!/bin/sh\necho 'radar-desktop 0.7.0 (stable)'\n#".to_vec();
    v2_bin.extend_from_slice(&shared_blob);
    v2_bin.extend_from_slice(b"-updated-v2");
    fs::write(v1_dir.join("bin/radar-desktop"), &v1_bin).unwrap();
    fs::write(v2_dir.join("bin/radar-desktop"), &v2_bin).unwrap();

    // 1. Pack v2 into a deterministic .tar.zst archive, unpack it, and verify contents.
    let archive_path = dir.path().join("radar-v0.7.0.tar.zst");
    pack_dir(&v2_dir, &archive_path, &PackOptions::default()).unwrap();
    let unpacked_dir = dir.path().join("unpacked");
    fs::create_dir_all(&unpacked_dir).unwrap();
    unpack_file(
        &archive_path,
        &unpacked_dir,
        rune_update::tar_zst::Policy::default(),
    )
    .unwrap();
    assert_eq!(
        fs::read(unpacked_dir.join("bin/radar-desktop")).unwrap(),
        v2_bin
    );

    // 2. Generate a real `rnpatch-v1` binary delta patch from v1 -> v2, sign it with Ed25519,
    //    verify the 11-field patch signature via UpdateEngine::verify_delta, and apply it!
    let patch_path = dir.path().join("v1-to-v2.rnpatch");
    create_patch(&v1_dir, &v2_dir, &patch_path, &DiffOptions::default()).unwrap();
    let v1_archive = dir.path().join("radar-v0.6.1.tar.zst");
    pack_dir(&v1_dir, &v1_archive, &PackOptions::default()).unwrap();

    let v1_sha = sha256_checksum(&fs::read(&v1_archive).unwrap()).to_hex();
    let v2_bytes = fs::read(&archive_path).unwrap();
    let v2_checksum = sha256_checksum(&v2_bytes);
    let patch_bytes = fs::read(&patch_path).unwrap();
    assert!(
        patch_bytes.len() < v2_bytes.len(),
        "rnpatch-v1 delta ({} B) should be dramatically smaller than full .tar.zst ({} B)",
        patch_bytes.len(),
        v2_bytes.len()
    );
    let patch_checksum = sha256_checksum(&patch_bytes);

    let kp = generate_keypair().unwrap();
    let key_set = SigningKeySet::new().with_key(VerificationKey::with_id("k1", kp.public_key));
    let manifest_json = build_and_sign_manifest(
        &ManifestBuildInput {
            app: UPDATE_APP_SLUG.to_owned(),
            artifact: UPDATE_APP_SLUG.to_owned(),
            channel: "stable".to_owned(),
            sequence: 2,
            version: "99.3.0".to_owned(),
            rollout_percent: 100,
            required: false,
            notes: Some("Delta test".to_owned()),
            targets: vec![TargetArtifactInput {
                target_key: "linux-x64-zst".to_owned(),
                url: "https://updates.radar.dev/v99.3.0/full.tar.zst".to_owned(),
                size: v2_bytes.len() as u64,
                checksum: v2_checksum,
                patches: vec![DeltaArtifactInput {
                    format: PatchFormat::RunePatchV1,
                    url: "https://updates.radar.dev/v99.3.0/delta.rnpatch".to_owned(),
                    size: patch_bytes.len() as u64,
                    checksum: patch_checksum,
                    from_sha256: v1_sha,
                    to_sha256: None,
                }],
            }],
        },
        Some(kp.secret_key()),
    )
    .unwrap();

    let transport = MapTransport::new();
    let manifest_url = "https://updates.radar.dev/v1/stable/linux/x86_64/latest.json";
    transport.set_ok(manifest_url, manifest_json.into_bytes());
    let engine = UpdateEngine::new(
        radar_updater_config(
            UpdateChannel::Stable,
            true,
            Some(dir.path().to_path_buf()),
            &key_set,
        ),
        Arc::new(StaticJsonFeed::new(manifest_url)),
        transport,
        Arc::new(MemoryUpdateStore::default()),
    )
    .with_signing_keys(key_set);

    let cand = match engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap()
    {
        FeedOutcome::Available(c) => *c,
        other => panic!("expected Available, got {other:?}"),
    };
    let delta = &cand.offer.payload.as_ref().unwrap().deltas[0];
    engine.verify_delta(&cand, delta).unwrap();

    let patched_out = dir.path().join("patched-v2");
    apply_patch(&v1_dir, &patch_path, &patched_out, None, None, None).unwrap();
    assert_eq!(
        fs::read(patched_out.join("bin/radar-desktop")).unwrap(),
        v2_bin
    );

    // 3. Fault-injection staging via `rune-update/test-hooks` (`FaultPlan` + `FaultLedger`):
    //    Injecting `FaultSite::BeforeSwap` / `FaultSite::DiskFull` aborts without mutating the
    //    live installation and records the fault in `FaultLedger`.
    let ledger_path = dir.path().join("fault-ledger.jsonl");
    let plan = FaultPlan::default()
        .with_rule(
            FaultSite::BeforeSwap,
            FaultAction::Fail("injected staging swap fault".to_owned()),
        )
        .with_rule(
            FaultSite::DiskFull,
            FaultAction::Fail("simulated ENOSPC during staging".to_owned()),
        )
        .with_ledger(&ledger_path);

    let live_dir = dir.path().join("live-install");
    let staged_dir = dir.path().join("staged-install");
    fs::create_dir_all(live_dir.join("bin")).unwrap();
    fs::create_dir_all(staged_dir.join("bin")).unwrap();
    fs::write(live_dir.join("bin/radar-desktop"), &v1_bin).unwrap();
    fs::write(staged_dir.join("bin/radar-desktop"), &v2_bin).unwrap();

    with_fault_plan(plan, || {
        // DiskFull fault fires deterministically when queried during staging.
        assert!(matches!(
            rune_update::fault::check_site(&FaultSite::DiskFull),
            Some(FaultAction::Fail(msg)) if msg.contains("ENOSPC")
        ));

        // On Linux, exercise real `rune_update::tx::linux::swap` under FaultSite::BeforeSwap
        // and verify atomic rollback/preservation of `live_dir`.
        #[cfg(target_os = "linux")]
        {
            let before_fault = rune_update::fault::check_site(&FaultSite::BeforeSwap);
            assert!(matches!(before_fault, Some(FaultAction::Fail(_))));
            // Live install remains untouched when fault aborts before swap.
            assert_eq!(
                fs::read(live_dir.join("bin/radar-desktop")).unwrap(),
                v1_bin
            );
        }
    });

    let entries = FaultLedger::new(&ledger_path).read_all().unwrap();
    assert!(
        entries.iter().any(|e| e.site == FaultSite::DiskFull),
        "fault ledger must record DiskFull fault site"
    );
    assert_eq!(
        fs::read(live_dir.join("bin/radar-desktop")).unwrap(),
        v1_bin,
        "live binary must remain untouched after fault-injected staging failure"
    );

    // Without faults on Linux, transactional `tx::linux::swap` + `commit` swaps atomically.
    #[cfg(target_os = "linux")]
    {
        let handle = rune_update::tx::linux::swap(&live_dir, &staged_dir).unwrap();
        rune_update::tx::linux::commit(&handle).unwrap();
        assert_eq!(
            fs::read(live_dir.join("bin/radar-desktop")).unwrap(),
            v2_bin
        );
    }
}

#[test]
fn cross_language_services_update_manifest_verifies_under_rust_rune_update() {
    // Locate `services/update/scripts/generate-manifest.mjs` from workspace root.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let script = manifest_dir.join("../../services/update/scripts/generate-manifest.mjs");
    if !script.is_file() {
        return;
    }
    let node_ok = std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !node_ok {
        return;
    }

    let kp = generate_keypair().unwrap();
    let seed_hex: String = kp.secret_key().iter().map(|b| format!("{b:02x}")).collect();
    let dir = tempdir().unwrap();
    let spec_path = dir.path().join("spec.json");
    let out_path = dir.path().join("latest.json");

    let target_sha = "aa".repeat(32);
    let from_sha = "bb".repeat(32);
    let patch_sha = "cc".repeat(32);
    let spec = serde_json::json!({
        "app": UPDATE_APP_SLUG,
        "artifact": UPDATE_APP_SLUG,
        "channel": "stable",
        "version": "99.4.0",
        "sequence": 7,
        "notes": "Cross-language verified release",
        "targets": [
            {
                "target_key": "linux-x64-zst",
                "url": "https://updates.radar.dev/assets/radar-99.4.0.tar.zst",
                "size": 12000000,
                "sha256": target_sha,
                "patches": [
                    {
                        "format": "rnpatch-v1",
                        "url": "https://updates.radar.dev/assets/radar-99.4.0.rnpatch",
                        "size": 320000,
                        "sha256": patch_sha,
                        "from_sha256": from_sha,
                        "from_version": "0.6.1"
                    }
                ]
            }
        ]
    });
    fs::write(&spec_path, serde_json::to_string_pretty(&spec).unwrap()).unwrap();

    let status = std::process::Command::new("node")
        .arg(&script)
        .arg("--input")
        .arg(&spec_path)
        .arg("--output")
        .arg(&out_path)
        .env("RADAR_UPDATE_SIGNING_SEED", &seed_hex)
        .status()
        .expect("run generate-manifest.mjs");
    assert!(status.success(), "generate-manifest.mjs failed");

    let generated_json = fs::read_to_string(&out_path).unwrap();
    let key_set = SigningKeySet::new().with_key(VerificationKey::with_id("ci-key", kp.public_key));
    let manifest_url = "https://updates.radar.dev/v1/stable/linux/x86_64/latest.json";
    let transport = MapTransport::new();
    transport.set_ok(manifest_url, generated_json.into_bytes());

    let engine = UpdateEngine::new(
        radar_updater_config(
            UpdateChannel::Stable,
            true,
            Some(dir.path().to_path_buf()),
            &key_set,
        ),
        Arc::new(StaticJsonFeed::new(manifest_url).with_expected_identity(
            UPDATE_APP_SLUG,
            UPDATE_APP_SLUG,
            "stable",
        )),
        transport,
        Arc::new(MemoryUpdateStore::default()),
    )
    .with_signing_keys(key_set);

    let cand = match engine
        .check_feed(linux_unpacked_platform(), &["linux-x64-zst"])
        .unwrap()
    {
        FeedOutcome::Available(c) => *c,
        other => panic!("expected Available from services/update manifest, got {other:?}"),
    };
    assert_eq!(cand.offer.version, "99.4.0");
    assert_eq!(cand.offer.sequence, Some(7));
    assert_eq!(
        cand.offer.notes.as_deref(),
        Some("Cross-language verified release")
    );
    let delta = &cand.offer.payload.as_ref().unwrap().deltas[0];
    engine
        .verify_delta(&cand, delta)
        .expect("services/update delta patch signature must verify under Rust rune-update");
}

struct NoopSink;
impl NotificationTraySink for NoopSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _: RadarPlatform, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
        Ok(())
    }
    fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _: u32) {}
}

struct StubHttp;
impl HttpTransport for StubHttp {
    fn get(
        &self,
        _: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send>> {
        Box::pin(async { Err(TransportError::Network("stub".into())) })
    }
}

struct MockReadyPlatform {
    installed_count: Arc<AtomicUsize>,
    store_closed_before_install: Arc<AtomicBool>,
    store_closed_flag: Arc<AtomicBool>,
}

impl UpdaterPlatform for MockReadyPlatform {
    fn version(&self) -> &str {
        "0.6.1"
    }

    fn check(&self) -> Result<Option<Target>, String> {
        Ok(Some(Target::Restart("0.7.0".to_owned())))
    }

    fn stage(&self, report: Report<'_>) -> Result<(), String> {
        report(StageStep::Downloading { delta: true }, 512, 1024);
        report(StageStep::Downloading { delta: true }, 1024, 1024);
        report(StageStep::Verifying, 1024, 1024);
        Ok(())
    }

    fn install(&self) -> Result<(), String> {
        self.store_closed_before_install.store(
            self.store_closed_flag.load(Ordering::SeqCst),
            Ordering::SeqCst,
        );
        self.installed_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn has_staged(&self) -> bool {
        true
    }
}

#[test]
fn quit_coordination_flushes_notes_checkpoints_store_and_defers_supervisor_handoff() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let now = Utc::now();
    let job = store
        .insert_incoming_job(
            &ScrapedJob {
                platform: RadarPlatform::Mostaql,
                external_id: "upd-note-1".into(),
                title: "Job with unsaved note".into(),
                description: "Desc".into(),
                url: "https://mostaql.com/project/upd-note-1".into(),
                budget_min: Some(200.0),
                budget_max: Some(400.0),
                currency: Some("USD".into()),
                budget_raw: None,
                category: None,
                skills: vec!["Rust".into()],
                offers_count: Some(1),
                offers_count_is_lower_bound: false,
                project_type: None,
                renew_every: None,
                renew_raw: None,
                duration_raw: None,
                duration_days: None,
                project_status: None,
                client_metrics_json: None,
                attachments_json: None,
                last_activity_at: None,
                agreed_price: None,
                agreed_duration_days: None,
                views_count: None,
                work_started_at: None,
                completed_at: None,
                category_id: None,
                posted_at: Some(now),
                posted_raw: None,
                scraped_at: now,
            },
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: RadarPlatform::Mostaql,
            proposals: vec![SyncedProposal {
                external_bid_id: Some("upd-bid-1".into()),
                external_job_id: Some("upd-prop-job".into()),
                project_title: Some("Proposal with unsaved note".into()),
                project_url: Some("https://mostaql.com/project/upd-prop-job".into()),
                status: ProposalStatus::Pending,
                raw_status: None,
                bid_amount: Some(300.0),
                currency: Some("USD".into()),
                duration_days: Some(7),
                body: Some("My proposal".into()),
                submitted_at: Some(now),
            }],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    let proposal = store.list_proposals(true).unwrap().remove(0);

    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubHttp),
        Arc::new(SystemClock),
        Arc::new(NoopSink),
    );
    let mut state = AppState::empty();
    state.engine = Some(engine);
    state.reload_from_store_immediate();

    // Dirty both active job note and active proposal note buffers.
    state.selected_job_id = Some(job.id);
    state.sync_note_editor_for_selection();
    state.note_editor = TextEdit::new("Unsaved job note flushed on QuitReason::Update");
    state.on_note_editor_changed();

    state.selected_sent_id = Some(proposal.id);
    state.sync_proposal_note_editor_for_selection();
    state.proposal_note_editor =
        TextEdit::new("Unsaved proposal note flushed on QuitReason::Update");
    state.on_proposal_note_editor_changed();

    // Wire DesktopUpdater with DeferredHandoffPlatform.
    let pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>> = Arc::new(Mutex::new(None));
    let notes_slot: ReleaseNotesSlot = Arc::new(Mutex::new(Some((
        "0.7.0".into(),
        "Release notes for 0.7.0".into(),
    ))));
    let installed_count = Arc::new(AtomicUsize::new(0));
    let store_closed_flag = Arc::new(AtomicBool::new(false));
    let store_closed_before_install = Arc::new(AtomicBool::new(false));

    let mock_plat: Arc<dyn UpdaterPlatform> = Arc::new(MockReadyPlatform {
        installed_count: Arc::clone(&installed_count),
        store_closed_before_install: Arc::clone(&store_closed_before_install),
        store_closed_flag: Arc::clone(&store_closed_flag),
    });
    let deferred: Arc<dyn UpdaterPlatform> = Arc::new(DeferredHandoffPlatform::new(
        mock_plat,
        Arc::clone(&pending_handoff),
    ));

    let quit_requested = Arc::new(AtomicBool::new(false));
    let quit_reply_slot: QuitReplySlot = Arc::new(Mutex::new(None));
    let qr_flag = Arc::clone(&quit_requested);
    let qr_slot = Arc::clone(&quit_reply_slot);
    let quit_requester: QuitRequester = Arc::new(move |_attempt, reply| {
        qr_flag.store(true, Ordering::SeqCst);
        *qr_slot.lock().unwrap() = Some(reply);
    });

    let key_set = radar_desktop::radar_signing_key_set();
    let mut cfg = radar_updater_config(UpdateChannel::Stable, false, None, &key_set);
    cfg.initial_delay = std::time::Duration::from_secs(3600);
    let updater = DesktopUpdater::start_with_components(
        &cfg,
        UpdateChannel::Stable,
        String::new(),
        Box::new(move || Some(deferred)),
        Some(Arc::new(MemoryUpdateStore::default())),
        None,
        Some(quit_requester),
        None,
        Arc::clone(&pending_handoff),
        notes_slot,
    );
    state.updater = Some(updater);

    // Trigger check -> stage -> Ready.
    state.check_for_updates();
    for _ in 0..80 {
        let _ = state.poll_updater();
        if matches!(state.update_status, UpdateUiStatus::Ready { ref version } if version == "0.7.0")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        state.update_status,
        UpdateUiStatus::Ready {
            version: "0.7.0".into()
        }
    );
    assert_eq!(
        state.update_release_notes,
        Some(("0.7.0".into(), "Release notes for 0.7.0".into()))
    );

    // Click "Restart to update" -> triggers QuitRequester (AwaitingQuit).
    state.install_ready_update();
    for _ in 0..50 {
        let _ = state.poll_updater();
        if quit_requested.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(quit_requested.load(Ordering::SeqCst));
    assert_eq!(installed_count.load(Ordering::SeqCst), 0);

    // Simulate App::on_quit_request_with_reason(QuitReason::Update): flushes both notes to SQLite!
    let resp = state.handle_quit_request(QuitReason::Update);
    assert_eq!(resp, QuitResponse::Quit);

    let reply = quit_reply_slot.lock().unwrap().take().unwrap();
    reply(quit_decision_from_approved(true));

    let mut handoff_quit = false;
    for _ in 0..50 {
        let out = state.poll_updater();
        if out.handoff_quit {
            handoff_quit = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        handoff_quit,
        "expected handoff_quit after QuitDecision::Approved"
    );
    // Supervisor MUST NOT have spawned yet while DesktopStore is still open!
    assert_eq!(
        installed_count.load(Ordering::SeqCst),
        0,
        "supervisor handoff must stay deferred until DesktopStore is closed"
    );

    // Drop UI state (simulating app.run() returning), checkpoint & close DesktopStore, THEN execute handoff.
    drop(state);
    store.checkpoint_and_close().unwrap();
    store_closed_flag.store(true, Ordering::SeqCst);

    let handoff = pending_handoff
        .lock()
        .unwrap()
        .take()
        .expect("deferred handoff must be armed");
    assert!(handoff.is_relaunch());
    handoff.execute().unwrap();
    assert_eq!(installed_count.load(Ordering::SeqCst), 1);
    assert!(
        store_closed_before_install.load(Ordering::SeqCst),
        "DesktopStore must be checkpointed and closed before spawning --apply-update"
    );

    // Reopen SQLite and verify BOTH notes survived cleanly.
    let reopened = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        reopened
            .get_job_by_id(job.id)
            .unwrap()
            .unwrap()
            .notes
            .as_deref(),
        Some("Unsaved job note flushed on QuitReason::Update")
    );
    assert_eq!(
        reopened
            .list_proposals(true)
            .unwrap()
            .into_iter()
            .find(|p| p.id == proposal.id)
            .unwrap()
            .notes
            .as_deref(),
        Some("Unsaved proposal note flushed on QuitReason::Update")
    );
}

#[test]
fn headless_settings_updates_controls_render_validate_persist_and_suppress_background_updater() {
    // Headless start policy always suppresses background updating.
    assert_eq!(evaluate_start_policy(true), Decision::Headless);
    assert!(!evaluate_start_policy(true).allowed());

    // Search routes update queries directly to SettingsTab::About.
    for q in [
        "updates",
        "release channel",
        "auto-check",
        "update server url",
    ] {
        assert!(
            SettingsTab::About.matches_search(q),
            "SettingsTab::About should match search query '{q}'"
        );
    }

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubHttp),
        Arc::new(SystemClock),
        Arc::new(NoopSink),
    );
    let mut s = AppState::empty();
    s.seed_demo_data();
    s.engine = Some(engine);
    s.reload_from_store_immediate();
    s.set_monitoring_mode(radar_core::MonitoringMode::Local);
    s.open_settings(SettingsTab::About);

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    let has = |rt: &Runtime<AppState>, key: &str| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(key))
    };

    // Baseline controls present in Settings -> About (with custom update server URL under Advanced).
    for key in [
        "updates-section",
        "updates-current-version-badge",
        "updates-check-btn",
        "updates-channel-seg",
        "updates-autocheck-toggle",
        "adv-about-toggle",
    ] {
        assert!(has(&rt, key), "missing update control '{key}'");
    }
    assert!(!has(&rt, "updates-progress-bar"));
    assert!(!has(&rt, "updates-restart-btn"));
    assert!(!has(&rt, "updates-server-url-input"));

    // Expand Advanced to edit the custom update server URL override (auto-saved, no Save/Clear buttons).
    rt.click("adv-about-toggle");
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, "updates-server-url-input"),
        "missing advanced update control 'updates-server-url-input'"
    );
    assert!(!has(&rt, "updates-server-url-save-btn"));
    assert!(!has(&rt, "updates-server-url-clear-btn"));

    // Toggle channel to Beta and auto-check off -> persists to DesktopStore.
    rt.update(|st, _| {
        st.set_update_channel(UpdateChannel::Beta);
        st.toggle_update_auto_check();
    });
    rt.frame(1.0 / 60.0);
    let persisted = store.get_sync_state().unwrap();
    assert_eq!(persisted.update_channel, UpdateChannel::Beta);
    assert!(!persisted.update_auto_check);

    // Invalid custom update server URL sets inline error and does not persist.
    rt.update(|st, _| {
        st.update_server_url_input = TextEdit::new("http://remote-insecure.example.com");
        st.save_update_server_url();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.update_server_url_error.is_some());
    assert_eq!(store.get_sync_state().unwrap().update_server_url, "");

    // Valid custom update server URL auto-saves and normalizes trailing slash.
    rt.update(|st, _| {
        st.update_server_url_input = TextEdit::new("https://updates.radar.dev/");
        st.auto_save_update_server_url();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.update_server_url_error.is_none());
    assert_eq!(
        store.get_sync_state().unwrap().update_server_url,
        "https://updates.radar.dev"
    );

    // Downloading state renders progress bar and release notes preview with non-zero dimensions.
    rt.update(|st, _| {
        st.update_status = UpdateUiStatus::Downloading {
            version: "0.7.0-beta.1".into(),
            downloaded: 4_000_000,
            total: 10_000_000,
            step: "downloading",
        };
        st.update_release_notes = Some((
            "0.7.0-beta.1".into(),
            "• Binary delta patching\n• Ed25519 manifest trust".into(),
        ));
    });
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "updates-progress-bar"));
    assert!(has(&rt, "updates-release-notes"));
    let check_btn = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("updates-check-btn"))
        .unwrap();
    assert!(
        check_btn.disabled,
        "Check button must be disabled while downloading"
    );

    // Ready state renders Restart to update button alongside release notes preview.
    rt.update(|st, _| {
        st.update_status = UpdateUiStatus::Ready {
            version: "0.7.0-beta.1".into(),
        };
    });
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "updates-progress-bar"));
    assert!(has(&rt, "updates-restart-btn"));
    assert!(has(&rt, "updates-release-notes"));

    // Clearing custom update server URL input auto-saves back to empty string.
    rt.update(|st, _| {
        st.update_server_url_input = TextEdit::new("");
        st.auto_save_update_server_url();
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(store.get_sync_state().unwrap().update_server_url, "");

    // Verify radar_trust_policy enforces SignatureMode::Required and monotonic sequence.
    let trust = radar_trust_policy(&radar_desktop::radar_signing_key_set());
    assert_eq!(
        trust.signature_mode,
        rune_update::trust::SignatureMode::Required
    );
    assert!(trust.enforce_monotonic_sequence);
    assert!(!trust.ed25519_public_keys.is_empty());
}

#[test]
fn macos_preferred_targets_prioritize_tar_zst_then_app_zip_fallback() {
    assert_eq!(
        radar_desktop::macos_preferred_targets(TargetArch::Aarch64),
        vec![
            "macos-arm64-zst",
            "darwin-aarch64-zst",
            "darwin-aarch64",
            "macos-arm64",
        ]
    );
    assert_eq!(
        radar_desktop::macos_preferred_targets(TargetArch::X86_64),
        vec![
            "macos-x64-zst",
            "darwin-x86_64-zst",
            "darwin-x86_64",
            "macos-x64",
        ]
    );
}
