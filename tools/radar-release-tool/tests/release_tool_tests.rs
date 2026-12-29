use std::fs;
use std::path::Path;

use radar_release_tool::{
    DeltaKind, DeltaRequest, SMOKE_JOB_TITLE, build_verified_delta, pack_tar_zst,
    seed_smoke_database, sha256_file,
};
use radar_storage::DesktopStore;

fn synthetic_binary(size: usize, seed: u64, mutate_offset: Option<usize>) -> Vec<u8> {
    let mut out = vec![0u8; size];
    let mut state = seed;
    for byte in &mut out {
        // Deterministic xorshift64* producing high-entropy pseudo-binary data (hard to compress
        // standalone, but diffs cleanly when only a slice changes).
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        *byte = (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
    }
    if let Some(off) = mutate_offset {
        for i in 0..2048.min(size.saturating_sub(off)) {
            out[off + i] ^= 0xA5;
        }
    }
    out
}

fn write_file(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, data).unwrap();
}

#[test]
fn pack_tar_zst_is_deterministic_and_roundtrips() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    write_file(
        &src.join("bin/radar-desktop"),
        &synthetic_binary(64 * 1024, 1, None),
    );
    write_file(
        &src.join("share/applications/dev.radar.desktop.desktop"),
        b"[Desktop Entry]\nName=Radar\n",
    );

    let out1 = tmp.path().join("a.tar.zst");
    let out2 = tmp.path().join("b.tar.zst");
    let r1 = pack_tar_zst(&src, &out1, None, 3, true).unwrap();
    let r2 = pack_tar_zst(&src, &out2, None, 3, true).unwrap();

    assert!(r1.verified);
    assert_eq!(r1.files, 2);
    assert_eq!(r1.bytes, r2.bytes);
    assert_eq!(r1.sha256, r2.sha256);
}

#[test]
fn delta_generates_and_verifies_linux_unpacked_macos_windows_and_appimage() {
    let tmp = tempfile::tempdir().unwrap();
    let old_bin = synthetic_binary(256 * 1024, 42, None);
    let new_bin = synthetic_binary(256 * 1024, 42, Some(64 * 1024));

    // 1. Linux unpacked .tar.zst
    let old_linux_dir = tmp.path().join("old-linux");
    let new_linux_dir = tmp.path().join("new-linux");
    write_file(&old_linux_dir.join("bin/radar-desktop"), &old_bin);
    write_file(
        &old_linux_dir.join("share/applications/dev.radar.desktop.desktop"),
        b"Name=Radar\n",
    );
    write_file(&new_linux_dir.join("bin/radar-desktop"), &new_bin);
    write_file(
        &new_linux_dir.join("share/applications/dev.radar.desktop.desktop"),
        b"Name=Radar\n",
    );

    let old_linux_zst = tmp.path().join("old-linux.tar.zst");
    let new_linux_zst = tmp.path().join("new-linux.tar.zst");
    let old_l = pack_tar_zst(&old_linux_dir, &old_linux_zst, None, 3, true).unwrap();
    let new_l = pack_tar_zst(&new_linux_dir, &new_linux_zst, None, 3, true).unwrap();
    let linux_patch = tmp.path().join("linux.rnpatch");
    let res = build_verified_delta(&DeltaRequest {
        kind: DeltaKind::LinuxUnpacked,
        old_path: &old_linux_zst,
        new_path: &new_linux_zst,
        out_path: &linux_patch,
        expected_to_sha256: &new_l.sha256,
        max_ratio_percent: 75,
        zstd_level: 3,
        verify_apply: true,
    })
    .unwrap();
    assert!(
        res.kept,
        "expected small binary edit delta to be kept: {res:?}"
    );
    assert_eq!(res.from_sha256, old_l.sha256);
    assert_eq!(res.to_sha256, new_l.sha256);
    assert!(
        res.ratio < 0.25,
        "expected high delta savings, got ratio {}",
        res.ratio
    );
    assert!(linux_patch.is_file());

    // 2. macOS .app inside .tar.zst
    let old_mac_dir = tmp.path().join("old-mac-app");
    let new_mac_dir = tmp.path().join("new-mac-app");
    write_file(&old_mac_dir.join("Contents/MacOS/radar-desktop"), &old_bin);
    write_file(
        &old_mac_dir.join("Contents/Info.plist"),
        b"<plist>0.6.1</plist>",
    );
    write_file(&new_mac_dir.join("Contents/MacOS/radar-desktop"), &new_bin);
    write_file(
        &new_mac_dir.join("Contents/Info.plist"),
        b"<plist>0.6.2</plist>",
    );

    let old_mac_zst = tmp.path().join("old-mac.tar.zst");
    let new_mac_zst = tmp.path().join("new-mac.tar.zst");
    pack_tar_zst(&old_mac_dir, &old_mac_zst, Some("Radar.app"), 3, true).unwrap();
    let new_m = pack_tar_zst(&new_mac_dir, &new_mac_zst, Some("Radar.app"), 3, true).unwrap();
    let mac_patch = tmp.path().join("mac.rnpatch");
    let res = build_verified_delta(&DeltaRequest {
        kind: DeltaKind::MacosApp,
        old_path: &old_mac_zst,
        new_path: &new_mac_zst,
        out_path: &mac_patch,
        expected_to_sha256: &new_m.sha256,
        max_ratio_percent: 75,
        zstd_level: 3,
        verify_apply: true,
    })
    .unwrap();
    assert!(res.kept);
    assert!(mac_patch.is_file());

    // 3. Windows dir inside .tar.zst
    let old_win_dir = tmp.path().join("old-win");
    let new_win_dir = tmp.path().join("new-win");
    write_file(&old_win_dir.join("radar-desktop.exe"), &old_bin);
    write_file(&old_win_dir.join("Assets/dev.radar.desktop.ico"), b"ICO");
    write_file(&new_win_dir.join("radar-desktop.exe"), &new_bin);
    write_file(&new_win_dir.join("Assets/dev.radar.desktop.ico"), b"ICO");

    let old_win_zst = tmp.path().join("old-win.tar.zst");
    let new_win_zst = tmp.path().join("new-win.tar.zst");
    pack_tar_zst(&old_win_dir, &old_win_zst, None, 3, true).unwrap();
    let new_w = pack_tar_zst(&new_win_dir, &new_win_zst, None, 3, true).unwrap();
    let win_patch = tmp.path().join("win.rnpatch");
    let res = build_verified_delta(&DeltaRequest {
        kind: DeltaKind::WindowsDir,
        old_path: &old_win_zst,
        new_path: &new_win_zst,
        out_path: &win_patch,
        expected_to_sha256: &new_w.sha256,
        max_ratio_percent: 75,
        zstd_level: 3,
        verify_apply: true,
    })
    .unwrap();
    assert!(res.kept);
    assert!(win_patch.is_file());

    // 4. Linux AppImage single-file delta
    let old_ai = tmp.path().join("old.AppImage");
    let new_ai = tmp.path().join("new.AppImage");
    write_file(&old_ai, &old_bin);
    write_file(&new_ai, &new_bin);
    let (_, new_ai_sha) = sha256_file(&new_ai).unwrap();
    let ai_patch = tmp.path().join("appimage.rnpatch");
    let res = build_verified_delta(&DeltaRequest {
        kind: DeltaKind::LinuxAppimage,
        old_path: &old_ai,
        new_path: &new_ai,
        out_path: &ai_patch,
        expected_to_sha256: &new_ai_sha,
        max_ratio_percent: 75,
        zstd_level: 3,
        verify_apply: true,
    })
    .unwrap();
    assert!(res.kept);
    assert!(ai_patch.is_file());
}

#[test]
fn delta_rejects_mismatched_target_sha256_and_discards_oversized_patches() {
    let tmp = tempfile::tempdir().unwrap();
    let old_ai = tmp.path().join("old.AppImage");
    let new_ai = tmp.path().join("new.AppImage");
    // Two completely unrelated high-entropy payloads -> patch will be ~100% of target size (>= 75%).
    write_file(&old_ai, &synthetic_binary(128 * 1024, 100, None));
    write_file(&new_ai, &synthetic_binary(128 * 1024, 999, None));
    let (_, new_sha) = sha256_file(&new_ai).unwrap();

    // 1. Mismatched expected target_sha256 must fail closed.
    let bad_patch = tmp.path().join("bad.rnpatch");
    let err = build_verified_delta(&DeltaRequest {
        kind: DeltaKind::LinuxAppimage,
        old_path: &old_ai,
        new_path: &new_ai,
        out_path: &bad_patch,
        expected_to_sha256: &"00".repeat(32),
        max_ratio_percent: 75,
        zstd_level: 3,
        verify_apply: true,
    })
    .unwrap_err();
    assert!(err.contains("SHA-256 mismatch"), "unexpected error: {err}");
    assert!(!bad_patch.exists());

    // 2. Patch >= 75% of target size must be discarded and deleted.
    let big_patch = tmp.path().join("big.rnpatch");
    let res = build_verified_delta(&DeltaRequest {
        kind: DeltaKind::LinuxAppimage,
        old_path: &old_ai,
        new_path: &new_ai,
        out_path: &big_patch,
        expected_to_sha256: &new_sha,
        max_ratio_percent: 75,
        zstd_level: 3,
        verify_apply: true,
    })
    .unwrap();
    assert!(!res.kept, "oversized patch must be discarded: {res:?}");
    assert!(!big_patch.exists(), "discarded patch file must be removed");
}

#[test]
fn seed_smoke_db_creates_migrated_store_with_expected_job() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("smoke.db");
    let out = seed_smoke_database(&db_path).unwrap();
    assert_eq!(out.job_title, SMOKE_JOB_TITLE);
    assert!(db_path.is_file());

    let store = DesktopStore::open(&db_path).unwrap();
    let jobs = store
        .list_jobs(radar_storage::JobListFilter::All, None, 10)
        .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].job.title, SMOKE_JOB_TITLE);
    store.checkpoint_and_close().unwrap();
}
