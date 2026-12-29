//! Release packaging helper library for Radar (#108):
//! - Deterministic `.tar.zst` update payload packing (`rune_update::tar_zst::pack_dir`)
//! - Fast parallel `rnpatch-v1` binary delta generation (`rune_update::delta::create_patch` with
//!   `fast-diff`), 75% size-ratio gating, `to_sha256` verification against signed target archives,
//!   and round-trip `apply_patch` verification across Linux, macOS, and Windows bundle layouts
//! - Deterministic seeded temporary SQLite DB creation for packaged headless smoke tests.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use chrono::Utc;
use clap::ValueEnum;
use radar_core::{
    FilterProfile, JobSource, KeywordMode, NotificationState, Platform, ProjectType,
    ProjectTypeFilter, ScrapedJob,
};
use radar_storage::{CURRENT_DESKTOP_SCHEMA_VERSION, DesktopStore};
use rune_update::delta::{DiffOptions, apply_patch, create_patch, inspect_patch_with_format};
use rune_update::model::PatchFormat;
use rune_update::packaging::manifest::sha256_reader;
use rune_update::tar_zst::{PackOptions, Policy, pack_dir, unpack_file_with};
use serde::Serialize;

/// Expected job title seeded into smoke-test databases and asserted in rendered UI trees.
pub const SMOKE_JOB_TITLE: &str = "Radar Packaged Smoke Test Listing";

/// Target archive layout family determining how delta base/target directories are extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub enum DeltaKind {
    /// Linux unpacked `.tar.zst` (`bin/radar-desktop`, `share/...`).
    LinuxUnpacked,
    /// Linux `.AppImage` single-file delta (`update.AppImage`).
    LinuxAppimage,
    /// macOS `.tar.zst` containing a single `*.app` bundle (diffs inside `Radar.app/`).
    MacosApp,
    /// Windows `.tar.zst` containing `radar-desktop.exe` (+ `Assets/...`).
    WindowsDir,
}

impl DeltaKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinuxUnpacked => "linux-unpacked",
            Self::LinuxAppimage => "linux-appimage",
            Self::MacosApp => "macos-app",
            Self::WindowsDir => "windows-dir",
        }
    }
}

/// JSON summary emitted by `pack-zst`.
#[derive(Debug, Clone, Serialize)]
pub struct PackOutput {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub dirs: usize,
    pub files: usize,
    pub symlinks: usize,
    pub uncompressed_bytes: u64,
    pub verified: bool,
}

/// JSON summary emitted by `delta`.
#[derive(Debug, Clone, Serialize)]
pub struct DeltaOutput {
    pub kind: String,
    pub format: String,
    pub kept: bool,
    pub path: Option<String>,
    pub patch_bytes: u64,
    pub target_bytes: u64,
    pub ratio: f64,
    pub from_sha256: String,
    pub to_sha256: String,
    pub patch_sha256: Option<String>,
    pub copied_files: usize,
    pub patched_files: usize,
    pub replaced_files: usize,
    pub symlinks: usize,
    pub reason: Option<String>,
}

/// JSON summary emitted by `seed-smoke-db`.
#[derive(Debug, Clone, Serialize)]
pub struct SeedSmokeDbOutput {
    pub path: String,
    pub job_title: String,
    pub schema_version: i64,
}

/// Computes `(byte_len, lowercase_hex_sha256)` for a regular file.
pub fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let mut file = File::open(path)
        .map_err(|e| format!("failed to open '{}' for sha256: {e}", path.display()))?;
    let (bytes, checksum) = sha256_reader(&mut file)
        .map_err(|e| format!("failed to hash '{}': {e}", path.display()))?;
    Ok((bytes, checksum.to_hex()))
}

/// Deterministically packs `src_dir` into a `rune-update`-compatible `.tar.zst` archive.
pub fn pack_tar_zst(
    src_dir: &Path,
    out_path: &Path,
    root_prefix: Option<&str>,
    level: i32,
    verify: bool,
) -> Result<PackOutput, String> {
    let opts = PackOptions {
        root_prefix,
        zstd_level: level,
        ..PackOptions::default()
    };
    let stats = pack_dir(src_dir, out_path, &opts).map_err(|e| {
        format!(
            "pack_dir '{}' -> '{}' failed: {e}",
            src_dir.display(),
            out_path.display()
        )
    })?;

    let (bytes, sha256) = sha256_file(out_path)?;

    if verify {
        let tmp =
            tempfile::tempdir().map_err(|e| format!("failed to create verify tempdir: {e}"))?;
        let policy = Policy {
            symlinks: true,
            portable_names: false,
            ..Policy::default()
        };
        unpack_file_with(
            out_path,
            tmp.path(),
            policy,
            rune_update::tar_zst::Hooks::default(),
        )
        .map_err(|e| {
            format!(
                "round-trip unpack verification failed for '{}': {e}",
                out_path.display()
            )
        })?;
    }

    Ok(PackOutput {
        path: out_path.to_string_lossy().into_owned(),
        bytes,
        sha256,
        dirs: stats.dirs,
        files: stats.files,
        symlinks: stats.symlinks,
        uncompressed_bytes: stats.uncompressed_bytes,
        verified: verify,
    })
}

/// Options for generating a verified `rnpatch-v1` delta patch.
#[derive(Debug, Clone)]
pub struct DeltaRequest<'a> {
    pub kind: DeltaKind,
    pub old_path: &'a Path,
    pub new_path: &'a Path,
    pub out_path: &'a Path,
    pub expected_to_sha256: &'a str,
    pub max_ratio_percent: u64,
    pub zstd_level: i32,
    pub verify_apply: bool,
}

/// Generates an `rnpatch-v1` delta patch, verifying `to_sha256` against the signed target archive,
/// discarding patches at or above `max_ratio_percent` (default 75%), and optionally round-trip
/// applying the patch to verify exact tree equality.
pub fn build_verified_delta(req: &DeltaRequest<'_>) -> Result<DeltaOutput, String> {
    if req.max_ratio_percent == 0 || req.max_ratio_percent > 100 {
        return Err(format!(
            "max_ratio_percent must be in 1..=100, got {}",
            req.max_ratio_percent
        ));
    }
    let expected_to = req.expected_to_sha256.trim().to_ascii_lowercase();
    if expected_to.len() != 64 || !expected_to.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "expected_to_sha256 must be 64 hex characters, got '{}'",
            req.expected_to_sha256
        ));
    }

    let (_, from_sha256) = sha256_file(req.old_path)?;
    let (target_bytes, actual_to_sha256) = sha256_file(req.new_path)?;

    if actual_to_sha256 != expected_to {
        return Err(format!(
            "target archive SHA-256 mismatch: expected {expected_to}, actual {actual_to_sha256} for '{}'",
            req.new_path.display()
        ));
    }
    if target_bytes == 0 {
        return Err(format!(
            "target archive '{}' is empty",
            req.new_path.display()
        ));
    }
    if from_sha256 == actual_to_sha256 {
        return Ok(DeltaOutput {
            kind: req.kind.as_str().to_owned(),
            format: PatchFormat::RunePatchV1.as_str().to_owned(),
            kept: false,
            path: None,
            patch_bytes: 0,
            target_bytes,
            ratio: 0.0,
            from_sha256,
            to_sha256: actual_to_sha256,
            patch_sha256: None,
            copied_files: 0,
            patched_files: 0,
            replaced_files: 0,
            symlinks: 0,
            reason: Some("identical_from_and_to_sha256".to_owned()),
        });
    }

    let work = tempfile::tempdir().map_err(|e| format!("failed to create delta tempdir: {e}"))?;
    let old_stage = work.path().join("old");
    let new_stage = work.path().join("new");
    fs::create_dir_all(&old_stage)
        .and_then(|_| fs::create_dir_all(&new_stage))
        .map_err(|e| format!("failed to create delta stage dirs: {e}"))?;

    let old_root = stage_delta_tree(req.kind, req.old_path, &old_stage)?;
    let new_root = stage_delta_tree(req.kind, req.new_path, &new_stage)?;

    if let Some(parent) = req.out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create output dir '{}': {e}", parent.display()))?;
    }

    let opts = DiffOptions {
        format: PatchFormat::RunePatchV1,
        zstd_level: req.zstd_level,
        from_sha256: Some(from_sha256.clone()),
        to_sha256: Some(actual_to_sha256.clone()),
        ..DiffOptions::default()
    };
    let stats = create_patch(&old_root, &new_root, req.out_path, &opts)?;
    let ratio = stats.patch_file_bytes as f64 / target_bytes as f64;

    // Discard patches at or above threshold (issue #108: >= 75% of full archive size).
    let exceeds_threshold = stats.patch_file_bytes.saturating_mul(100)
        >= target_bytes.saturating_mul(req.max_ratio_percent);
    if exceeds_threshold {
        let _ = fs::remove_file(req.out_path);
        return Ok(DeltaOutput {
            kind: req.kind.as_str().to_owned(),
            format: PatchFormat::RunePatchV1.as_str().to_owned(),
            kept: false,
            path: None,
            patch_bytes: stats.patch_file_bytes,
            target_bytes,
            ratio,
            from_sha256,
            to_sha256: actual_to_sha256,
            patch_sha256: None,
            copied_files: stats.copied_files,
            patched_files: stats.patched_files,
            replaced_files: stats.replaced_files,
            symlinks: stats.symlinks,
            reason: Some(format!(
                "patch_ratio_{:.3}_at_or_above_{}%",
                ratio, req.max_ratio_percent
            )),
        });
    }

    // Verify header wire format and digests against the signed target archive.
    let (wire_format, manifest) = inspect_patch_with_format(req.out_path)?;
    if wire_format != PatchFormat::RunePatchV1 {
        let _ = fs::remove_file(req.out_path);
        return Err(format!(
            "unexpected patch wire format: expected rnpatch-v1, got {}",
            wire_format.as_str()
        ));
    }
    if manifest.from_sha256.as_deref() != Some(from_sha256.as_str())
        || manifest.to_sha256.as_deref() != Some(actual_to_sha256.as_str())
    {
        let _ = fs::remove_file(req.out_path);
        return Err("patch header from_sha256/to_sha256 verification failed".to_owned());
    }

    if req.verify_apply {
        let verify_dir = work.path().join("verified");
        fs::create_dir_all(&verify_dir).map_err(|e| format!("failed to create verify dir: {e}"))?;
        apply_patch(
            &old_root,
            req.out_path,
            &verify_dir,
            Some(&from_sha256),
            Some(&actual_to_sha256),
            None,
        )
        .map_err(|e| {
            let _ = fs::remove_file(req.out_path);
            format!("round-trip apply_patch verification failed: {e}")
        })?;
        verify_trees_identical(&new_root, &verify_dir).map_err(|e| {
            let _ = fs::remove_file(req.out_path);
            format!("patched tree differs from target tree: {e}")
        })?;
    }

    Ok(DeltaOutput {
        kind: req.kind.as_str().to_owned(),
        format: PatchFormat::RunePatchV1.as_str().to_owned(),
        kept: true,
        path: Some(req.out_path.to_string_lossy().into_owned()),
        patch_bytes: stats.patch_file_bytes,
        target_bytes,
        ratio,
        from_sha256,
        to_sha256: actual_to_sha256,
        patch_sha256: Some(stats.patch_sha256),
        copied_files: stats.copied_files,
        patched_files: stats.patched_files,
        replaced_files: stats.replaced_files,
        symlinks: stats.symlinks,
        reason: None,
    })
}

fn stage_delta_tree(
    kind: DeltaKind,
    archive_path: &Path,
    stage_dir: &Path,
) -> Result<PathBuf, String> {
    match kind {
        DeltaKind::LinuxAppimage => {
            // `rune-update` Linux AppImage delta expects a single entry `update.AppImage`.
            let dst = stage_dir.join("update.AppImage");
            fs::copy(archive_path, &dst).map_err(|e| {
                format!(
                    "failed to stage AppImage '{}' -> '{}': {e}",
                    archive_path.display(),
                    dst.display()
                )
            })?;
            Ok(stage_dir.to_path_buf())
        }
        DeltaKind::LinuxUnpacked | DeltaKind::MacosApp | DeltaKind::WindowsDir => {
            let policy = Policy {
                symlinks: true,
                portable_names: false,
                ..Policy::default()
            };
            unpack_file_with(
                archive_path,
                stage_dir,
                policy,
                rune_update::tar_zst::Hooks::default(),
            )
            .map_err(|e| format!("failed to unpack '{}': {e}", archive_path.display()))?;

            match kind {
                DeltaKind::LinuxUnpacked => {
                    if !stage_dir.join("bin").join("radar-desktop").is_file() {
                        return Err(format!(
                            "unpacked Linux archive '{}' missing bin/radar-desktop",
                            archive_path.display()
                        ));
                    }
                    Ok(stage_dir.to_path_buf())
                }
                DeltaKind::MacosApp => find_single_app_bundle(stage_dir),
                DeltaKind::WindowsDir => locate_windows_root(stage_dir),
                DeltaKind::LinuxAppimage => unreachable!(),
            }
        }
    }
}

fn find_single_app_bundle(dir: &Path) -> Result<PathBuf, String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read unpacked macOS dir '{}': {e}", dir.display()))?;
    let mut apps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_dir = entry
            .file_type()
            .is_ok_and(|t| t.is_dir() && !t.is_symlink());
        if is_dir && path.extension().and_then(|e| e.to_str()) == Some("app") {
            apps.push(path);
        }
    }
    if apps.len() != 1 {
        return Err(format!(
            "expected exactly 1 .app bundle in '{}', found {}",
            dir.display(),
            apps.len()
        ));
    }
    Ok(apps.remove(0))
}

fn locate_windows_root(dir: &Path) -> Result<PathBuf, String> {
    if dir.join("radar-desktop.exe").is_file() {
        return Ok(dir.to_path_buf());
    }
    let entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| {
            format!(
                "failed to read unpacked Windows dir '{}': {e}",
                dir.display()
            )
        })?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    if entries.len() == 1 && entries[0].is_dir() && entries[0].join("radar-desktop.exe").is_file() {
        return Ok(entries[0].clone());
    }
    Err(format!(
        "unpacked Windows archive '{}' missing radar-desktop.exe",
        dir.display()
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum TreeEntry {
    File(u64, String),
    Symlink(String),
}

fn collect_tree(root: &Path) -> Result<BTreeMap<String, TreeEntry>, String> {
    let mut out = BTreeMap::new();
    walk_tree(root, "", &mut out)?;
    Ok(out)
}

fn walk_tree(
    dir: &Path,
    prefix: &str,
    out: &mut BTreeMap<String, TreeEntry>,
) -> Result<(), String> {
    let mut children: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("failed to read '{}': {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("failed to enumerate '{}': {e}", dir.display()))?;
    children.sort_by_key(|e| e.file_name());

    for entry in children {
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("failed to stat '{}': {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&path)
                .map_err(|e| format!("failed to read symlink '{}': {e}", path.display()))?;
            out.insert(
                rel,
                TreeEntry::Symlink(target.to_string_lossy().into_owned()),
            );
        } else if meta.is_dir() {
            walk_tree(&path, &rel, out)?;
        } else if meta.is_file() {
            let (len, sha) = sha256_file(&path)?;
            out.insert(rel, TreeEntry::File(len, sha));
        }
    }
    Ok(())
}

fn verify_trees_identical(expected_root: &Path, actual_root: &Path) -> Result<(), String> {
    let expected = collect_tree(expected_root)?;
    let actual = collect_tree(actual_root)?;
    if expected != actual {
        let missing: Vec<_> = expected
            .keys()
            .filter(|k| !actual.contains_key(*k))
            .take(5)
            .cloned()
            .collect();
        let extra: Vec<_> = actual
            .keys()
            .filter(|k| !expected.contains_key(*k))
            .take(5)
            .cloned()
            .collect();
        let mismatched: Vec<_> = expected
            .iter()
            .filter(|(k, v)| actual.get(*k).is_some_and(|av| av != *v))
            .take(5)
            .map(|(k, _)| k.clone())
            .collect();
        return Err(format!(
            "tree mismatch (missing={missing:?}, extra={extra:?}, changed={mismatched:?})"
        ));
    }
    Ok(())
}

/// Creates a migrated, seeded temporary SQLite `DesktopStore` for packaged headless smoke tests.
pub fn seed_smoke_database(out_path: &Path) -> Result<SeedSmokeDbOutput, String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create smoke DB dir '{}': {e}", parent.display()))?;
    }
    for suffix in ["", "-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{suffix}", out_path.display()));
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }

    let store = DesktopStore::open(out_path)
        .map_err(|e| format!("failed to open smoke DB '{}': {e}", out_path.display()))?;
    let profile = store
        .create_filter_profile(&FilterProfile {
            id: 0,
            name: "Smoke Test Profile".to_owned(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            categories: Vec::new(),
            allow_missing_category: true,
            project_type_filter: ProjectTypeFilter::All,
            include_keywords: vec!["Rust".to_owned()],
            include_mode: KeywordMode::Any,
            exclude_keywords: Vec::new(),
            tags: vec!["smoke".to_owned()],
            min_budget: None,
            max_budget: None,
            allow_missing_budget: true,
            max_offers: None,
        })
        .map_err(|e| format!("failed to seed filter profile: {e}"))?;

    let now = Utc::now();
    let job = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "smoke-108".to_owned(),
        title: SMOKE_JOB_TITLE.to_owned(),
        description: "End-to-end packaged release smoke check verifying SQLite WAL migrations, FTS5, and Rune headless layout.".to_owned(),
        url: "https://mostaql.com/project/smoke-108".to_owned(),
        budget_min: Some(250.0),
        budget_max: Some(500.0),
        currency: Some("USD".to_owned()),
        budget_raw: Some("$250 - $500".to_owned()),
        category: Some("Programming & Development".to_owned()),
        skills: vec!["Rust".to_owned(), "SQLite".to_owned()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: Some(ProjectType::Fixed),
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("7 days".to_owned()),
        duration_days: Some(7),
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: Some(now),
        agreed_price: None,
        agreed_duration_days: None,
        views_count: Some(12),
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: Some(now),
        posted_raw: Some("just now".to_owned()),
        scraped_at: now,
    };

    store
        .insert_incoming_job(
            &job,
            JobSource::Local,
            None,
            &[profile.id],
            NotificationState::Dispatched,
        )
        .map_err(|e| format!("failed to insert smoke job: {e}"))?;

    store
        .checkpoint_and_close()
        .map_err(|e| format!("failed to checkpoint and close smoke DB: {e}"))?;

    Ok(SeedSmokeDbOutput {
        path: out_path.to_string_lossy().into_owned(),
        job_title: SMOKE_JOB_TITLE.to_owned(),
        schema_version: CURRENT_DESKTOP_SCHEMA_VERSION,
    })
}
