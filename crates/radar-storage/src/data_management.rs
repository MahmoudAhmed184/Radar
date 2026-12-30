use crate::apply_rules_store::{
    insert_apply_rule_for_import_conn, list_apply_rules_conn, update_apply_rule_for_import_conn,
};
use crate::desktop_store::{
    CURRENT_DESKTOP_SCHEMA_VERSION, get_quiet_hours_conn, get_sync_state_conn,
    list_filter_profiles_conn, reevaluate_all_jobs_conn,
};
use crate::persona_store::list_personas_conn;
use crate::prefill_store::{get_prefill_settings_conn, set_prefill_settings_conn};
use crate::proposal_store::{encode_opt_max_tokens, encode_opt_temp, get_ai_settings_conn};
use crate::scoring_store::{get_apply_policy_conn, update_score_bands_and_weights_conn};
use crate::{DesktopStore, ServerStore, StorageError, open_wal_connection};
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use radar_core::{
    AutoVacuumMode, BackupResult, BackupSnapshotInfo, BackupValidationInfo, CleanupPreview,
    CleanupResult, FilterProfile, FreelancerPersona, ListingSourceMode, MAX_SETTINGS_IMPORT_BYTES,
    PERSONA_MAX_COUNT, Platform, PlatformPreferenceExport, PrefillPricingConfig, ProxyMode,
    RestoreResult, SETTINGS_EXPORT_SCHEMA_VERSION, SettingsExport, SettingsImportMode,
    SettingsImportPreview, SettingsImportResult, clamp_moli_timeouts, format_utc_secs,
    strip_proxy_credentials, truncate_utc_secs, validate_apply_rule,
    validate_backup_retention_count, validate_cleanup_cutoff_days, validate_hhmm_pair,
    validate_notification_batch_threshold, validate_persona_export,
    validate_proposal_auto_sync_settings, validate_proxy_url,
    validate_tracked_event_retention_days, validate_ui_zoom,
};
use rusqlite::{Connection, OpenFlags, params};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Filename prefix for temporary server backup snapshots created inside the DB data directory.
pub const BACKUP_TEMP_PREFIX: &str = "radar-backup-";
/// Filename suffix for temporary server backup snapshots created inside the DB data directory.
pub const BACKUP_TEMP_SUFFIX: &str = ".db.tmp";
/// Filename prefix for scheduled automatic desktop backups (#84).
pub const AUTO_BACKUP_PREFIX: &str = "radar-desktop-auto-";
/// Filename suffix for verified automatic desktop backups (#84).
pub const AUTO_BACKUP_SUFFIX: &str = ".db";
/// Filename prefix for pre-restore safety copies created next to automatic backups (#84).
pub const PRE_RESTORE_BACKUP_PREFIX: &str = "radar-pre-restore-";
const AUTO_BACKUP_TEMP_SUFFIX: &str = ".db.tmp";
const RESTORE_STAGE_PREFIX: &str = ".radar-restore-stage-";
const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const REQUIRED_DESKTOP_TABLES: &[&str] = &[
    "jobs",
    "sync_state",
    "filter_profiles",
    "quiet_hours_config",
    "platform_preferences",
    "local_scraper_state",
    "default_templates",
    "system_prompts",
    "drafts",
];

/// Parses and validates a serialized `SettingsExport` payload before any database writes (#28).
///
/// Enforces:
/// - Maximum size of `MAX_SETTINGS_IMPORT_BYTES` (1 MiB) prior to parsing
/// - `1 <= schema_version <= SETTINGS_EXPORT_SCHEMA_VERSION`
/// - Valid Cairo time `HH:MM` pair in `quiet_hours_config`
/// - No duplicate positive `filter_profiles` IDs
pub fn parse_settings_import_json(bytes: &[u8]) -> Result<SettingsExport, StorageError> {
    if bytes.len() > MAX_SETTINGS_IMPORT_BYTES {
        return Err(StorageError::SettingsImport(format!(
            "settings file exceeds maximum allowed size of {} bytes (got {} bytes)",
            MAX_SETTINGS_IMPORT_BYTES,
            bytes.len()
        )));
    }
    let export: SettingsExport = serde_json::from_slice(bytes)
        .map_err(|e| StorageError::SettingsImport(format!("invalid settings JSON: {e}")))?;
    validate_settings_export(&export)?;
    Ok(export)
}

fn is_legacy_v1_without_personas(export: &SettingsExport) -> bool {
    export.schema_version == 1 && export.personas.is_empty() && export.default_persona_id.is_none()
}

fn validate_settings_export(export: &SettingsExport) -> Result<(), StorageError> {
    if export.schema_version == 0 || export.schema_version > SETTINGS_EXPORT_SCHEMA_VERSION {
        return Err(StorageError::SettingsImport(format!(
            "unsupported settings schema_version {} (supported: 1..={SETTINGS_EXPORT_SCHEMA_VERSION})",
            export.schema_version
        )));
    }
    validate_hhmm_pair(
        &export.quiet_hours_config.start_eet,
        &export.quiet_hours_config.end_eet,
    )
    .map_err(|e| StorageError::SettingsImport(format!("invalid quiet hours: {e}")))?;

    let mut seen_ids = HashSet::new();
    for profile in &export.filter_profiles {
        if profile.id > 0 && !seen_ids.insert(profile.id) {
            return Err(StorageError::SettingsImport(format!(
                "duplicate filter profile id {} in import file",
                profile.id
            )));
        }
    }
    if !is_legacy_v1_without_personas(export) {
        validate_persona_export(&export.personas, export.default_persona_id.as_deref())
            .map_err(StorageError::SettingsImport)?;
    }
    let validated_proxy_url = match export
        .proxy_custom_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_proxy_url(raw).map_err(StorageError::SettingsImport)?),
        None => None,
    };
    if export.proxy_mode == ProxyMode::Custom && validated_proxy_url.is_none() {
        return Err(StorageError::SettingsImport(
            "proxy_custom_url is required when proxy_mode is custom".to_string(),
        ));
    }
    if export.high_score_threshold > 100 || export.mid_score_threshold > 100 {
        return Err(StorageError::SettingsImport(
            "score band thresholds must be between 0 and 100".to_string(),
        ));
    }
    if export.mid_score_threshold > export.high_score_threshold {
        return Err(StorageError::SettingsImport(
            "mid_score_threshold cannot exceed high_score_threshold".to_string(),
        ));
    }
    if export.weight_client_trust > 100 || export.weight_fit > 100 || export.weight_budget > 100 {
        return Err(StorageError::SettingsImport(
            "score weights must be between 0 and 100".to_string(),
        ));
    }
    validate_notification_batch_threshold(export.notification_batch_threshold)
        .map_err(StorageError::SettingsImport)?;
    validate_proposal_auto_sync_settings(
        export.proposal_auto_sync_interval_mins,
        export.proposal_post_prefill_delay_secs,
    )
    .map_err(StorageError::SettingsImport)?;
    validate_ui_zoom(export.ui_zoom).map_err(StorageError::SettingsImport)?;
    validate_cleanup_cutoff_days(export.cleanup_cutoff_days)
        .map_err(StorageError::SettingsImport)?;
    validate_tracked_event_retention_days(export.tracked_event_retention_days)
        .map_err(StorageError::SettingsImport)?;
    validate_backup_retention_count(export.backup_retention_count)
        .map_err(StorageError::SettingsImport)?;
    let mut seen_rule_ids = HashSet::new();
    for rule in &export.apply_rules {
        if rule.id > 0 && !seen_rule_ids.insert(rule.id) {
            return Err(StorageError::SettingsImport(format!(
                "duplicate apply rule id {} in import file",
                rule.id
            )));
        }
        validate_apply_rule(rule).map_err(StorageError::SettingsImport)?;
    }
    Ok(())
}

fn compute_import_preview(
    export: &SettingsExport,
    existing_profiles: &[FilterProfile],
    existing_personas: &[FreelancerPersona],
) -> SettingsImportPreview {
    let existing_ids: HashSet<i64> = existing_profiles.iter().map(|p| p.id).collect();
    let incoming_ids: HashSet<i64> = export
        .filter_profiles
        .iter()
        .filter(|p| p.id > 0)
        .map(|p| p.id)
        .collect();

    let mut merge_replaced_count = 0usize;
    let mut merge_added_count = 0usize;
    for p in &export.filter_profiles {
        if p.id > 0 && existing_ids.contains(&p.id) {
            merge_replaced_count += 1;
        } else {
            merge_added_count += 1;
        }
    }

    let replace_removed_count = existing_profiles
        .iter()
        .filter(|p| !incoming_ids.contains(&p.id))
        .count();

    let existing_persona_ids: HashSet<&str> =
        existing_personas.iter().map(|p| p.id.as_str()).collect();
    let incoming_persona_ids: HashSet<&str> = export.personas.iter().map(|p| p.id.trim()).collect();

    let mut persona_merge_replaced_count = 0usize;
    let mut persona_merge_added_count = 0usize;
    for p in &export.personas {
        if existing_persona_ids.contains(p.id.trim()) {
            persona_merge_replaced_count += 1;
        } else {
            persona_merge_added_count += 1;
        }
    }
    let persona_replace_removed_count = if is_legacy_v1_without_personas(export) {
        0
    } else {
        existing_personas
            .iter()
            .filter(|p| !incoming_persona_ids.contains(p.id.as_str()))
            .count()
    };
    let merged_persona_total = existing_personas.len() + persona_merge_added_count;

    SettingsImportPreview {
        schema_version: export.schema_version,
        exported_at: export.exported_at,
        incoming_profile_count: export.filter_profiles.len(),
        merge_replaced_count,
        merge_added_count,
        replace_added_count: export.filter_profiles.len(),
        replace_removed_count,
        incoming_persona_count: export.personas.len(),
        persona_merge_replaced_count,
        persona_merge_added_count,
        persona_replace_added_count: export.personas.len(),
        persona_replace_removed_count,
        persona_merge_exceeds_limit: merged_persona_total > PERSONA_MAX_COUNT,
    }
}

fn import_personas_conn(
    conn: &Connection,
    existing: &[FreelancerPersona],
    incoming: &[FreelancerPersona],
    default_persona_id: &str,
    mode: SettingsImportMode,
) -> Result<(), StorageError> {
    let incoming_ids: HashSet<&str> = incoming.iter().map(|p| p.id.trim()).collect();
    match mode {
        SettingsImportMode::Merge => {
            let existing_ids: HashSet<&str> = existing.iter().map(|p| p.id.as_str()).collect();
            let added_count = incoming
                .iter()
                .filter(|p| !existing_ids.contains(p.id.trim()))
                .count();
            let merged_total = existing.len() + added_count;
            if merged_total > PERSONA_MAX_COUNT {
                return Err(StorageError::SettingsImport(format!(
                    "merging personas would result in {merged_total} rows (maximum is {PERSONA_MAX_COUNT})"
                )));
            }

            // Reject case-insensitive name collisions against kept local rows.
            let mut resulting_names: HashSet<String> = existing
                .iter()
                .filter(|p| !incoming_ids.contains(p.id.as_str()))
                .map(|p| p.name.trim().to_lowercase())
                .collect();
            for p in incoming {
                let norm = p.name.trim().to_lowercase();
                if !resulting_names.insert(norm) {
                    return Err(StorageError::SettingsImport(format!(
                        "persona name '{}' conflicts with an existing local persona",
                        p.name.trim()
                    )));
                }
            }

            // Temporarily disambiguate names of matched existing rows to allow clean swaps.
            for p in incoming {
                let pid = p.id.trim();
                if existing_ids.contains(pid) {
                    conn.execute(
                        "UPDATE freelancer_personas SET name = ?1 WHERE id = ?2",
                        params![format!("__radar_merge__{pid}"), pid],
                    )?;
                }
            }

            // Preserve the local default strictly in Merge mode.
            for p in incoming {
                let pid = p.id.trim();
                let name = p.name.trim();
                let exp = p.experience.trim();
                let portfolio = p.portfolio.trim();
                let tone = p.tone.trim();
                let created = format_utc_secs(truncate_utc_secs(p.created_at));
                let updated = format_utc_secs(truncate_utc_secs(p.updated_at));
                if existing_ids.contains(pid) {
                    conn.execute(
                        "UPDATE freelancer_personas
                         SET name = ?1, experience = ?2, portfolio = ?3, tone = ?4,
                             language = ?5, updated_at = ?6
                         WHERE id = ?7",
                        params![
                            name,
                            exp,
                            portfolio,
                            tone,
                            p.language.as_str(),
                            updated,
                            pid
                        ],
                    )?;
                } else {
                    conn.execute(
                        "INSERT INTO freelancer_personas (
                            id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8)",
                        params![pid, name, exp, portfolio, tone, p.language.as_str(), created, updated],
                    )?;
                }
            }
        }
        SettingsImportMode::Replace => {
            // Delete only local personas omitted from the import so matching IDs keep their
            // `drafts.persona_id` FK intact while removed IDs trigger `ON DELETE SET NULL`.
            for p in existing {
                if !incoming_ids.contains(p.id.as_str()) {
                    conn.execute(
                        "DELETE FROM freelancer_personas WHERE id = ?1",
                        params![p.id],
                    )?;
                }
            }
            // Clear defaults and disambiguate names so swaps never trip unique indexes.
            conn.execute("UPDATE freelancer_personas SET is_default = 0", [])?;
            for p in existing {
                if incoming_ids.contains(p.id.as_str()) {
                    conn.execute(
                        "UPDATE freelancer_personas SET name = ?1 WHERE id = ?2",
                        params![format!("__radar_replace__{}", p.id), p.id],
                    )?;
                }
            }
            for p in incoming {
                let pid = p.id.trim();
                let name = p.name.trim();
                let exp = p.experience.trim();
                let portfolio = p.portfolio.trim();
                let tone = p.tone.trim();
                let is_default = i64::from(pid == default_persona_id.trim());
                let created = format_utc_secs(truncate_utc_secs(p.created_at));
                let updated = format_utc_secs(truncate_utc_secs(p.updated_at));
                conn.execute(
                    "INSERT INTO freelancer_personas (
                        id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name,
                        experience = excluded.experience,
                        portfolio = excluded.portfolio,
                        tone = excluded.tone,
                        language = excluded.language,
                        is_default = excluded.is_default,
                        updated_at = excluded.updated_at",
                    params![
                        pid,
                        name,
                        exp,
                        portfolio,
                        tone,
                        p.language.as_str(),
                        is_default,
                        created,
                        updated,
                    ],
                )?;
            }
        }
    }
    Ok(())
}

fn insert_filter_profile_conn(
    conn: &Connection,
    p: &FilterProfile,
    preserve_id: bool,
) -> Result<(), StorageError> {
    let platforms_json = serde_json::to_string(&p.platforms)?;
    let categories_json = serde_json::to_string(&p.categories)?;
    let include_json = serde_json::to_string(&p.include_keywords)?;
    let exclude_json = serde_json::to_string(&p.exclude_keywords)?;
    let tags_json = serde_json::to_string(&p.tags)?;

    if preserve_id && p.id > 0 {
        conn.execute(
            "INSERT INTO filter_profiles (
                id, name, enabled, platforms_json, categories_json, allow_missing_category,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                tags_json, min_budget, max_budget, allow_missing_budget, max_offers
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                p.id,
                p.name,
                p.enabled as i64,
                platforms_json,
                categories_json,
                p.allow_missing_category as i64,
                p.project_type_filter.as_str(),
                include_json,
                p.include_mode.as_str(),
                exclude_json,
                tags_json,
                p.min_budget,
                p.max_budget,
                p.allow_missing_budget as i64,
                p.max_offers.map(i64::from),
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO filter_profiles (
                name, enabled, platforms_json, categories_json, allow_missing_category,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                tags_json, min_budget, max_budget, allow_missing_budget, max_offers
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                p.name,
                p.enabled as i64,
                platforms_json,
                categories_json,
                p.allow_missing_category as i64,
                p.project_type_filter.as_str(),
                include_json,
                p.include_mode.as_str(),
                exclude_json,
                tags_json,
                p.min_budget,
                p.max_budget,
                p.allow_missing_budget as i64,
                p.max_offers.map(i64::from),
            ],
        )?;
    }
    Ok(())
}

fn update_filter_profile_conn(conn: &Connection, p: &FilterProfile) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE filter_profiles SET
            name = ?1, enabled = ?2, platforms_json = ?3, categories_json = ?4,
            allow_missing_category = ?5, project_type_filter = ?6,
            include_keywords_json = ?7, include_mode = ?8, exclude_keywords_json = ?9,
            tags_json = ?10, min_budget = ?11, max_budget = ?12,
            allow_missing_budget = ?13, max_offers = ?14
         WHERE id = ?15",
        params![
            p.name,
            p.enabled as i64,
            serde_json::to_string(&p.platforms)?,
            serde_json::to_string(&p.categories)?,
            p.allow_missing_category as i64,
            p.project_type_filter.as_str(),
            serde_json::to_string(&p.include_keywords)?,
            p.include_mode.as_str(),
            serde_json::to_string(&p.exclude_keywords)?,
            serde_json::to_string(&p.tags)?,
            p.min_budget,
            p.max_budget,
            p.allow_missing_budget as i64,
            p.max_offers.map(i64::from),
            p.id,
        ],
    )?;
    Ok(())
}

/// Resets `proposal_sync_state` on import so stale sync cursors cannot break `#13` syncing (`#28`).
fn reset_proposal_sync_state_conn(conn: &Connection) -> Result<(), StorageError> {
    for platform in Platform::ALL {
        conn.execute(
            "INSERT INTO proposal_sync_state (
                platform, auth_status, last_attempted_at, last_synced_at, last_error,
                available_bids, active_projects_count, total_bids_count, waiting_bids_count,
                max_bids_limit, active_projects_is_manual, quota_fetched_at, quota_warning
             ) VALUES (?1, 'not_connected', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0, NULL, NULL)
             ON CONFLICT(platform) DO UPDATE SET
                auth_status = 'not_connected',
                last_attempted_at = NULL,
                last_synced_at = NULL,
                last_error = NULL,
                available_bids = NULL,
                active_projects_count = NULL,
                total_bids_count = NULL,
                waiting_bids_count = NULL,
                max_bids_limit = NULL,
                active_projects_is_manual = 0,
                quota_fetched_at = NULL,
                quota_warning = NULL",
            params![platform.as_str()],
        )?;
    }
    Ok(())
}

/// Queries available bytes on the filesystem containing `dir` using cross-platform
/// OS calls via `fs4` (`statvfs` on Unix, `GetDiskFreeSpaceExW` on Windows; zero subprocesses).
pub fn available_disk_bytes(dir: &Path) -> Result<u64, StorageError> {
    let target = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    // Verify the path exists up front: on Windows `GetVolumePathNameW` walks up missing
    // subdirectories to the volume root and succeeds even when `target` does not exist.
    std::fs::metadata(target)
        .map_err(|e| StorageError::DiskSpaceCheck(format!("{}: {e}", target.display())))?;
    fs4::available_space(target).map_err(|e| StorageError::DiskSpaceCheck(e.to_string()))
}

/// Verifies sufficient free disk space in `dest_dir` before running `VACUUM INTO` for `db_path`.
pub fn ensure_free_space_for_backup(
    db_path: &Path,
    dest_dir: &Path,
    override_required: Option<u64>,
) -> Result<u64, StorageError> {
    let required_bytes = if let Some(req) = override_required {
        req
    } else {
        let db_bytes = std::fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
        let wal_path = format!("{}-wal", db_path.display());
        let wal_bytes = std::fs::metadata(wal_path).map(|m| m.len()).unwrap_or(0);
        let base = db_bytes.saturating_add(wal_bytes);
        base.saturating_add((base / 10).max(4096))
    };
    let available_bytes = available_disk_bytes(dest_dir)?;
    if available_bytes < required_bytes {
        return Err(StorageError::InsufficientDiskSpace {
            available_bytes,
            required_bytes,
        });
    }
    Ok(available_bytes)
}

/// Removes leftover `radar-backup-*.db.tmp` snapshot files in `db_path`'s parent directory
/// (never touches `/tmp`). Returns the count of deleted files.
pub fn sweep_stale_backup_temps(db_path: &Path) -> usize {
    let parent = match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(BACKUP_TEMP_PREFIX)
            && name_str.ends_with(BACKUP_TEMP_SUFFIX)
            && entry.path().is_file()
            && std::fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

fn backup_with_lock(
    conn_mutex: &std::sync::Mutex<Connection>,
    db_path: &Path,
    dest_path: &Path,
    min_required_bytes_override: Option<u64>,
) -> Result<BackupResult, StorageError> {
    if dest_path.exists() {
        return Err(StorageError::BackupExists(dest_path.to_path_buf()));
    }
    let parent = match dest_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    // Perform filesystem & disk-space checks BEFORE locking the DB mutex.
    std::fs::create_dir_all(parent)?;
    ensure_free_space_for_backup(db_path, parent, min_required_bytes_override)?;

    let dest_str = dest_path.to_str().ok_or_else(|| {
        StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "backup destination path must be valid UTF-8",
        ))
    })?;
    {
        let conn = conn_mutex.lock().expect("db mutex poisoned");
        conn.execute("VACUUM INTO ?1", params![dest_str])?;
    }

    // Durably flush snapshot contents to disk outside the DB lock.
    // Open with write access because Windows `FlushFileBuffers` (`sync_all`) rejects read-only handles.
    let file = OpenOptions::new().read(true).write(true).open(dest_path)?;
    file.sync_all()?;
    let size_bytes = file.metadata()?.len();
    drop(file);

    Ok(BackupResult {
        path: dest_path.to_path_buf(),
        size_bytes,
    })
}

fn db_parent_dir(db_path: &Path) -> &Path {
    match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(dir) = File::open(db_parent_dir(path)) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn unique_file_path(dir: &Path, prefix: &str, stamp: &str, suffix: &str) -> PathBuf {
    let candidate = dir.join(format!("{prefix}{stamp}{suffix}"));
    if !candidate.exists() {
        return candidate;
    }
    for n in 1..10_000_u32 {
        let next = dir.join(format!("{prefix}{stamp}-{n}{suffix}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{prefix}{stamp}-overflow{suffix}"))
}

fn unique_quarantine_suffix(db_path: &Path, stamp: &str) -> String {
    let base = format!(".corrupt-{stamp}");
    let has_collision = |suf: &str| {
        ["", "-wal", "-shm"].into_iter().any(|sc| {
            std::fs::symlink_metadata(sidecar_path(&sidecar_path(db_path, sc), suf)).is_ok()
        })
    };
    if !has_collision(&base) {
        return base;
    }
    for n in 1..10_000_u32 {
        let next = format!("{base}-{n}");
        if !has_collision(&next) {
            return next;
        }
    }
    format!("{base}-overflow")
}

/// Returns the default automatic backup directory (`backups/` beside `db_path`, #84).
pub fn default_backup_dir_for_db(db_path: &Path) -> PathBuf {
    db_parent_dir(db_path).join("backups")
}

fn parse_auto_backup_sort_key(name: &str) -> Option<(DateTime<Utc>, u32)> {
    let stem = name
        .strip_prefix(AUTO_BACKUP_PREFIX)?
        .strip_suffix(AUTO_BACKUP_SUFFIX)?;
    let mut parts = stem.split('-');
    let date = parts.next()?;
    let time = parts.next()?;
    let seq = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let ts_part = format!("{date}-{time}");
    let naive = NaiveDateTime::parse_from_str(&ts_part, "%Y%m%d-%H%M%SZ").ok()?;
    Some((DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc), seq))
}

/// Lists automatic desktop backup snapshots in `backup_dir`, sorted newest first (#84).
///
/// Ignores manual backups, pre-restore safety copies, temp files, and unrelated files.
pub fn list_auto_backups(backup_dir: &Path) -> Vec<BackupSnapshotInfo> {
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return Vec::new();
    };
    let mut keyed = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(AUTO_BACKUP_PREFIX) || !name_str.ends_with(AUTO_BACKUP_SUFFIX) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let (modified_at, seq) = parse_auto_backup_sort_key(name_str).unwrap_or_else(|| {
            let mtime = meta
                .modified()
                .ok()
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(Utc::now);
            (mtime, 0)
        });
        keyed.push((
            seq,
            BackupSnapshotInfo {
                path,
                size_bytes: meta.len(),
                modified_at,
            },
        ));
    }
    keyed.sort_by(|(seq_a, a), (seq_b, b)| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| seq_b.cmp(seq_a))
            .then_with(|| b.path.file_name().cmp(&a.path.file_name()))
    });
    keyed.into_iter().map(|(_, info)| info).collect()
}

/// Removes leftover `radar-desktop-auto-*.db.tmp` staging files in `backup_dir` (#84).
pub fn sweep_stale_auto_backup_temps(backup_dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(AUTO_BACKUP_PREFIX)
            && name_str.ends_with(AUTO_BACKUP_TEMP_SUFFIX)
            && entry.path().is_file()
            && std::fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Deletes the oldest automatic backup files beyond `retention_count` (clamped to `>= 1`, #84).
///
/// Only files matching `radar-desktop-auto-*.db` are pruned.
pub fn prune_auto_backups(backup_dir: &Path, retention_count: u32) -> Result<usize, StorageError> {
    let keep = retention_count.max(1) as usize;
    let snapshots = list_auto_backups(backup_dir);
    let mut deleted = 0usize;
    for snap in snapshots.into_iter().skip(keep) {
        std::fs::remove_file(&snap.path)?;
        deleted += 1;
    }
    Ok(deleted)
}

/// Validates a candidate desktop SQLite backup read-only before touching the active DB (#84).
///
/// Checks:
/// - File exists, is non-empty, and starts with the SQLite 3 magic header
/// - `PRAGMA user_version` is in `1..=CURRENT_DESKTOP_SCHEMA_VERSION`
/// - `PRAGMA integrity_check` returns exactly `["ok"]`
/// - Core Radar desktop tables exist
pub fn validate_desktop_backup(path: &Path) -> Result<BackupValidationInfo, StorageError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        StorageError::Validation(format!(
            "Could not read backup file '{}': {e}",
            path.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(StorageError::Validation(format!(
            "Backup path '{}' is not a regular file.",
            path.display()
        )));
    }
    let size_bytes = meta.len();
    if size_bytes < 100 {
        return Err(StorageError::Validation(
            "Selected file is too small to be a valid SQLite database.".to_string(),
        ));
    }
    let mut magic = [0_u8; 16];
    let mut f = File::open(path).map_err(|e| {
        StorageError::Validation(format!(
            "Could not open backup file '{}': {e}",
            path.display()
        ))
    })?;
    f.read_exact(&mut magic).map_err(|e| {
        StorageError::Validation(format!(
            "Could not read SQLite header from '{}': {e}",
            path.display()
        ))
    })?;
    drop(f);
    if &magic != SQLITE_HEADER_MAGIC {
        return Err(StorageError::Validation(
            "Selected file is not a valid SQLite database.".to_string(),
        ));
    }

    let conn =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| {
            StorageError::Validation(format!("Could not open SQLite backup read-only: {e}"))
        })?;
    conn.execute_batch("PRAGMA busy_timeout = 2000; PRAGMA query_only = ON;")
        .map_err(|e| {
            StorageError::Validation(format!("Backup database failed to initialize: {e}"))
        })?;

    let user_version: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .map_err(|e| {
            StorageError::Validation(format!("Failed to read backup schema version: {e}"))
        })?;
    if !(1..=CURRENT_DESKTOP_SCHEMA_VERSION).contains(&user_version) {
        return Err(StorageError::Validation(format!(
            "Unsupported backup schema version {user_version} (supported: 1..={CURRENT_DESKTOP_SCHEMA_VERSION})."
        )));
    }

    let integrity_rows: Vec<String> = {
        let mut stmt = conn
            .prepare("PRAGMA integrity_check;")
            .map_err(|e| StorageError::Validation(format!("Integrity check failed to run: {e}")))?;
        stmt.query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| StorageError::Validation(format!("Integrity check query failed: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| StorageError::Validation(format!("Integrity check failed: {e}")))?
    };
    if integrity_rows.len() != 1 || !integrity_rows[0].trim().eq_ignore_ascii_case("ok") {
        let summary = integrity_rows
            .into_iter()
            .take(3)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(StorageError::Validation(format!(
            "Backup failed SQLite integrity check: {summary}"
        )));
    }

    let tables: HashSet<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(|e| {
                StorageError::Validation(format!("Failed to inspect backup schema: {e}"))
            })?;
        stmt.query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| StorageError::Validation(format!("Failed to list backup tables: {e}")))?
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|e| StorageError::Validation(format!("Failed to read backup tables: {e}")))?
    };
    let missing: Vec<&str> = REQUIRED_DESKTOP_TABLES
        .iter()
        .copied()
        .filter(|t| !tables.contains(*t))
        .collect();
    if !missing.is_empty() {
        return Err(StorageError::Validation(format!(
            "Backup is missing required Radar tables: {}",
            missing.join(", ")
        )));
    }

    Ok(BackupValidationInfo {
        path: path.to_path_buf(),
        size_bytes,
        user_version,
        table_count: tables.len(),
    })
}

/// Returns the newest automatic backup in `backup_dir` that passes [`validate_desktop_backup`] (#84).
pub fn find_newest_verified_auto_backup(backup_dir: &Path) -> Option<BackupValidationInfo> {
    list_auto_backups(backup_dir)
        .into_iter()
        .find_map(|snap| validate_desktop_backup(&snap.path).ok())
}

/// Renames damaged `.db`, `-wal`, and `-shm` files aside with a shared timestamp suffix instead
/// of deleting them (#84). Returns the destination paths of files that were quarantined.
pub fn quarantine_database_files(
    db_path: &Path,
    now: DateTime<Utc>,
) -> Result<Vec<PathBuf>, StorageError> {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let suffix = unique_quarantine_suffix(db_path, &stamp);
    let mut moved = Vec::new();
    for sidecar in ["", "-wal", "-shm"] {
        let src = sidecar_path(db_path, sidecar);
        if std::fs::symlink_metadata(&src).is_ok() {
            let dest = sidecar_path(&src, &suffix);
            std::fs::rename(&src, &dest)?;
            moved.push(dest);
        }
    }
    if !moved.is_empty() {
        sync_parent_dir(db_path);
    }
    Ok(moved)
}

struct StageFileGuard {
    path: PathBuf,
    armed: bool,
}

impl StageFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StageFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn remove_sidecars(db_path: &Path) -> Result<(), StorageError> {
    for sidecar in ["-wal", "-shm"] {
        let p = sidecar_path(db_path, sidecar);
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(StorageError::Io(err)),
        }
    }
    Ok(())
}

fn copy_and_sync(src: &Path, dst: &Path) -> Result<u64, StorageError> {
    let bytes = std::fs::copy(src, dst)?;
    let f = OpenOptions::new().read(true).write(true).open(dst)?;
    f.sync_all()?;
    Ok(bytes)
}

fn stage_verified_backup(
    backup_path: &Path,
    target_db_path: &Path,
    now: DateTime<Utc>,
) -> Result<(BackupValidationInfo, StageFileGuard), StorageError> {
    let validation = validate_desktop_backup(backup_path)?;
    if let (Ok(src_canon), Ok(dst_canon)) = (
        std::fs::canonicalize(backup_path),
        std::fs::canonicalize(target_db_path),
    ) && src_canon == dst_canon
    {
        return Err(StorageError::Validation(
            "Cannot restore the active database file onto itself.".to_string(),
        ));
    }
    let parent = db_parent_dir(target_db_path);
    std::fs::create_dir_all(parent)?;
    // Reserve space for both the staged copy and the pre-restore safety snapshot.
    let active_bytes = std::fs::metadata(target_db_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let required = validation
        .size_bytes
        .saturating_add(active_bytes)
        .saturating_add(4096);
    let avail = available_disk_bytes(parent)?;
    if avail < required {
        return Err(StorageError::InsufficientDiskSpace {
            available_bytes: avail,
            required_bytes: required,
        });
    }
    let stamp = now.format("%Y%m%d-%H%M%SZ").to_string();
    let stage_path = unique_file_path(parent, RESTORE_STAGE_PREFIX, &stamp, ".db.tmp");
    let guard = StageFileGuard::new(stage_path.clone());
    copy_and_sync(backup_path, &stage_path)?;
    Ok((validation, guard))
}

/// Validates and atomically installs `backup_path` at `target_db_path` when no live `DesktopStore`
/// handle is open (used during startup corruption recovery, #84).
pub fn restore_backup_into_path(
    backup_path: &Path,
    target_db_path: &Path,
) -> Result<BackupValidationInfo, StorageError> {
    let (validation, mut stage) = stage_verified_backup(backup_path, target_db_path, Utc::now())?;
    remove_sidecars(target_db_path)?;
    std::fs::rename(&stage.path, target_db_path)?;
    stage.disarm();
    sync_parent_dir(target_db_path);
    Ok(validation)
}

const PROTECTED_JOB_SQL: &str = "(
    j.is_bookmarked = 1
    OR j.is_applied = 1
    OR j.notes IS NOT NULL
    OR EXISTS (
        SELECT 1 FROM tracked_jobs t
        WHERE t.platform = j.platform AND t.external_id = j.external_id AND t.is_tracked = 1
    )
    OR EXISTS (
        SELECT 1 FROM proposals p
        WHERE p.job_id = j.id
    )
    OR EXISTS (
        SELECT 1 FROM drafts d
        WHERE d.job_id = j.id AND d.status IN ('draft', 'final', 'queued')
    )
)";

fn query_cleanup_preview_conn(
    conn: &Connection,
    cutoff_days: u32,
    now: DateTime<Utc>,
) -> Result<CleanupPreview, StorageError> {
    let cutoff_at = truncate_utc_secs(now - Duration::days(i64::from(cutoff_days)));
    let cutoff_str = format_utc_secs(cutoff_at);
    let auto_vacuum =
        AutoVacuumMode::from_pragma_value(
            conn.query_row("PRAGMA auto_vacuum;", [], |r| r.get::<_, i64>(0))?,
        );

    let total_jobs: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM jobs")?
        .query_row([], |r| r.get(0))?;

    // Compute all 8 old-job counts in ONE single pass over `jobs WHERE scraped_at < ?1`.
    let mut stmt = conn.prepare_cached(
        "WITH old_flags AS (
            SELECT
                j.is_bookmarked AS b,
                j.is_applied AS a,
                (j.notes IS NOT NULL) AS n,
                EXISTS (
                    SELECT 1 FROM tracked_jobs t
                    WHERE t.platform = j.platform AND t.external_id = j.external_id AND t.is_tracked = 1
                ) AS t,
                EXISTS (SELECT 1 FROM proposals p WHERE p.job_id = j.id) AS pr,
                EXISTS (
                    SELECT 1 FROM drafts d
                    WHERE d.job_id = j.id AND d.status IN ('draft', 'final', 'queued')
                ) AS dr
            FROM jobs j
            WHERE j.scraped_at < ?1
        )
        SELECT
            COALESCE(SUM(CASE WHEN NOT (b OR a OR n OR t OR pr OR dr) THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN (b OR a OR n OR t OR pr OR dr) THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN b THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN a THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN n THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN t THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN pr THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN dr THEN 1 ELSE 0 END), 0)
        FROM old_flags",
    )?;
    let (
        eligible_to_delete,
        protected_old_count,
        protected_bookmarked,
        protected_applied,
        protected_noted,
        protected_tracked,
        protected_proposal_linked,
        protected_active_draft,
    ): (i64, i64, i64, i64, i64, i64, i64, i64) = stmt.query_row(params![cutoff_str], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
        ))
    })?;

    Ok(CleanupPreview {
        cutoff_days,
        cutoff_at,
        total_jobs: total_jobs.max(0) as usize,
        eligible_to_delete: eligible_to_delete.max(0) as usize,
        protected_old_count: protected_old_count.max(0) as usize,
        protected_bookmarked: protected_bookmarked.max(0) as usize,
        protected_applied: protected_applied.max(0) as usize,
        protected_noted: protected_noted.max(0) as usize,
        protected_tracked: protected_tracked.max(0) as usize,
        protected_proposal_linked: protected_proposal_linked.max(0) as usize,
        protected_active_draft: protected_active_draft.max(0) as usize,
        auto_vacuum,
    })
}

impl DesktopStore {
    /// Exports non-secret desktop preferences and filter profiles as a versioned `SettingsExport` (#28).
    ///
    /// Strictly omits `server_base_url`, all `SecretStore` secrets,
    /// browser pairing state, and `proposal_sync_state`.
    pub fn export_settings(&self) -> Result<SettingsExport, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sync = get_sync_state_conn(&conn)?;
        let quiet_hours_config = get_quiet_hours_conn(&conn)?;
        let filter_profiles = list_filter_profiles_conn(&conn)?;
        let apply_rules = list_apply_rules_conn(&conn)?;
        let prefill_cfg = get_prefill_settings_conn(&conn)?;
        let apply_policy = get_apply_policy_conn(&conn)?;
        let ai_settings = get_ai_settings_conn(&conn)?;
        let personas = list_personas_conn(&conn)?;
        let default_persona_id = personas.iter().find(|p| p.is_default).map(|p| p.id.clone());

        let mut stmt = conn.prepare_cached(
            "SELECT platform, enabled, alerts_muted, listing_source_mode, auto_submit_enabled, auto_apply_on_arrival_enabled FROM platform_preferences ORDER BY platform ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let p_raw: String = r.get(0)?;
            let mode_raw: String = r.get(3)?;
            Ok((
                p_raw,
                r.get::<_, i64>(1)? != 0,
                r.get::<_, i64>(2)? != 0,
                mode_raw,
                r.get::<_, i64>(4)? != 0,
                r.get::<_, i64>(5)? != 0,
            ))
        })?;
        let mut platform_preferences = Vec::new();
        for row in rows {
            let (p_raw, enabled, alerts_muted, mode_raw, auto_submit_enabled, auto_apply_enabled) =
                row?;
            if let Ok(platform) = p_raw.parse::<Platform>() {
                let listing_source_mode = mode_raw
                    .parse::<ListingSourceMode>()
                    .unwrap_or(ListingSourceMode::HtmlOnly)
                    .normalized_for(platform);
                platform_preferences.push(PlatformPreferenceExport {
                    platform,
                    enabled,
                    alerts_muted,
                    listing_source_mode,
                    auto_submit_enabled: platform.supports_auto_submit() && auto_submit_enabled,
                    auto_apply_on_arrival_enabled: platform.supports_auto_submit()
                        && auto_apply_enabled,
                });
            }
        }

        Ok(SettingsExport {
            schema_version: SETTINGS_EXPORT_SCHEMA_VERSION,
            exported_at: truncate_utc_secs(Utc::now()),
            theme_mode: sync.theme_mode,
            alerts_paused: sync.alerts_paused,
            quiet_hours_config,
            monitoring_mode: sync.monitoring_mode,
            platform_preferences,
            filter_profiles,
            price_position_pct: prefill_cfg.price_position_pct,
            extra_days: prefill_cfg.extra_days,
            personas,
            default_persona_id,
            moli_enabled: sync.moli_enabled,
            moli_readiness_timeout_secs: sync.moli_readiness_timeout_secs,
            moli_process_timeout_secs: sync.moli_process_timeout_secs,
            proxy_mode: sync.proxy_mode,
            proxy_custom_url: {
                let trimmed = sync.proxy_custom_url.trim();
                (!trimmed.is_empty()).then(|| strip_proxy_credentials(trimmed))
            },
            high_score_threshold: apply_policy.high_score_threshold,
            mid_score_threshold: apply_policy.mid_score_threshold,
            weight_client_trust: apply_policy.weight_client_trust,
            weight_fit: apply_policy.weight_fit,
            weight_budget: apply_policy.weight_budget,
            tracked_alerts_enabled: sync.tracked_alerts_enabled,
            health_warnings_enabled: sync.health_warnings_enabled,
            coverage_gap_os_alerts: sync.coverage_gap_os_alerts,
            notification_sound_enabled: sync.notification_sound_enabled,
            tray_unread_badge_enabled: sync.tray_unread_badge_enabled,
            notification_batch_threshold: sync.notification_batch_threshold,
            notification_click_action: sync.notification_click_action,
            mute_low_quality_alerts: sync.mute_low_quality_alerts,
            proposal_auto_sync_enabled: ai_settings.proposal_auto_sync_enabled,
            proposal_auto_sync_interval_mins: ai_settings.proposal_auto_sync_interval_mins,
            proposal_post_prefill_delay_secs: ai_settings.proposal_post_prefill_delay_secs,
            ui_zoom: sync.ui_zoom,
            start_minimized: sync.start_minimized,
            inbox_auto_mark_read: sync.inbox_auto_mark_read,
            inbox_show_deferred_banner: sync.inbox_show_deferred_banner,
            analytics_timezone: sync.analytics_timezone,
            analytics_time_range: sync.analytics_time_range,
            default_include_style_examples: ai_settings.default_include_style_examples,
            close_cold_launched_tab: ai_settings.close_cold_launched_tab,
            cleanup_cutoff_days: sync.cleanup_cutoff_days,
            history_auto_prune_schedule: sync.history_auto_prune_schedule,
            tracked_event_retention_days: sync.tracked_event_retention_days,
            auto_backup_enabled: sync.auto_backup_enabled,
            backup_cadence: sync.backup_cadence,
            backup_retention_count: sync.backup_retention_count,
            drafting_model_config: ai_settings.drafting,
            estimate_model_config: ai_settings.estimates,
            scoring_model_config: ai_settings.scoring,
            update_channel: sync.update_channel,
            update_auto_check: sync.update_auto_check,
            tuning: sync.tuning.clamped(),
            default_apply_action: sync.default_apply_action,
            app_apply_action: sync.app_apply_action,
            notification_apply_action: sync.notification_apply_action,
            app_apply_auto_submit: sync.app_apply_auto_submit,
            notification_apply_auto_submit: sync.notification_apply_auto_submit,
            app_apply_override_rules: sync.app_apply_override_rules,
            notification_apply_override_rules: sync.notification_apply_override_rules,
            apply_rules,
            auto_submit_mode: apply_policy.auto_submit_mode,
            auto_submit_min_score: apply_policy.auto_submit_min_score,
            auto_apply_on_arrival_enabled: apply_policy.auto_apply_on_arrival_enabled,
            auto_apply_respect_quiet_hours: apply_policy.auto_apply_respect_quiet_hours,
        })
    }

    /// Exports non-secret desktop settings as pretty-printed JSON (#28).
    pub fn export_settings_json(&self) -> Result<String, StorageError> {
        let payload = self.export_settings()?;
        Ok(serde_json::to_string_pretty(&payload)?)
    }

    /// Computes a deterministic dry-run preview for importing `export` under Merge vs Replace (#28).
    pub fn preview_settings_import(
        &self,
        export: &SettingsExport,
    ) -> Result<SettingsImportPreview, StorageError> {
        validate_settings_export(export)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let existing = list_filter_profiles_conn(&conn)?;
        let existing_personas = list_personas_conn(&conn)?;
        Ok(compute_import_preview(
            export,
            &existing,
            &existing_personas,
        ))
    }

    /// Applies `export` in a single SQLite transaction (#28):
    /// - Merge replaces matching profile IDs, inserts unmatched incoming, and keeps unmatched local.
    /// - Replace wipes `filter_profiles` and inserts incoming profiles.
    /// - Overwrites scalar preferences (`theme_mode`, `alerts_paused`, `quiet_hours_config`,
    ///   `monitoring_mode`, `platform_preferences`).
    /// - Never modifies `server_base_url` or any secret/pairing state.
    /// - Resets `proposal_sync_state` so stale sync cursors cannot break `#13` syncing.
    /// - Atomically re-evaluates `jobs.is_matched` without dispatching notifications.
    pub fn import_settings(
        &self,
        export: &SettingsExport,
        mode: SettingsImportMode,
    ) -> Result<SettingsImportResult, StorageError> {
        validate_settings_export(export)?;
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        let existing = list_filter_profiles_conn(&tx)?;
        let existing_personas = list_personas_conn(&tx)?;
        let preview = compute_import_preview(export, &existing, &existing_personas);
        let existing_ids: HashSet<i64> = existing.iter().map(|p| p.id).collect();

        match mode {
            SettingsImportMode::Merge => {
                for profile in &export.filter_profiles {
                    if profile.id > 0 && existing_ids.contains(&profile.id) {
                        update_filter_profile_conn(&tx, profile)?;
                    } else {
                        insert_filter_profile_conn(&tx, profile, profile.id > 0)?;
                    }
                }
            }
            SettingsImportMode::Replace => {
                tx.execute("DELETE FROM filter_profiles", [])?;
                for profile in &export.filter_profiles {
                    insert_filter_profile_conn(&tx, profile, profile.id > 0)?;
                }
            }
        }

        // Update only included scalar preferences (never `server_base_url`, `update_server_url`, `moli_path`, `preferred_browser`, `backup_dir`, or secrets).
        let (moli_readiness_secs, moli_process_secs) = clamp_moli_timeouts(
            export.moli_readiness_timeout_secs,
            export.moli_process_timeout_secs,
        );
        let normalized_proxy_url = export
            .proxy_custom_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(validate_proxy_url)
            .transpose()
            .map_err(StorageError::SettingsImport)?
            .unwrap_or_default();
        let clamped_tuning = export.tuning.clamped();
        let tuning_json = serde_json::to_string(&clamped_tuning)?;
        tx.execute(
            "UPDATE sync_state
             SET theme_mode = ?1,
                 alerts_paused = ?2,
                 monitoring_mode = ?3,
                 moli_enabled = ?4,
                 moli_readiness_timeout_secs = ?5,
                 moli_process_timeout_secs = ?6,
                 proxy_mode = ?7,
                 proxy_custom_url = ?8,
                 tracked_alerts_enabled = ?9,
                 health_warnings_enabled = ?10,
                 coverage_gap_os_alerts = ?11,
                 notification_sound_enabled = ?12,
                 tray_unread_badge_enabled = ?13,
                 notification_batch_threshold = ?14,
                 notification_click_action = ?15,
                 mute_low_quality_alerts = ?16,
                 ui_zoom = ?17,
                 start_minimized = ?18,
                 inbox_auto_mark_read = ?19,
                 inbox_show_deferred_banner = ?20,
                 analytics_timezone = ?21,
                 analytics_time_range = ?22,
                 cleanup_cutoff_days = ?23,
                 history_auto_prune_schedule = ?24,
                 tracked_event_retention_days = ?25,
                 auto_backup_enabled = ?26,
                 backup_cadence = ?27,
                 backup_retention_count = ?28,
                 update_channel = ?29,
                 update_auto_check = ?30,
                 tuning_json = ?31,
                 default_apply_action = ?32,
                 app_apply_action = ?33,
                 notification_apply_action = ?34,
                 app_apply_auto_submit = ?35,
                 notification_apply_auto_submit = ?36,
                 app_apply_override_rules = ?37,
                 notification_apply_override_rules = ?38
             WHERE id = 1",
            params![
                export.theme_mode.as_str(),
                export.alerts_paused as i64,
                export.monitoring_mode.as_str(),
                export.moli_enabled as i64,
                moli_readiness_secs as i64,
                moli_process_secs as i64,
                export.proxy_mode.as_str(),
                normalized_proxy_url,
                export.tracked_alerts_enabled as i64,
                export.health_warnings_enabled as i64,
                export.coverage_gap_os_alerts as i64,
                export.notification_sound_enabled as i64,
                export.tray_unread_badge_enabled as i64,
                i64::from(export.notification_batch_threshold),
                export.notification_click_action.as_str(),
                export.mute_low_quality_alerts as i64,
                f64::from(export.ui_zoom),
                export.start_minimized as i64,
                export.inbox_auto_mark_read as i64,
                export.inbox_show_deferred_banner as i64,
                export.analytics_timezone.as_str(),
                export.analytics_time_range.as_str(),
                i64::from(export.cleanup_cutoff_days),
                export.history_auto_prune_schedule.as_str(),
                i64::from(export.tracked_event_retention_days),
                export.auto_backup_enabled as i64,
                export.backup_cadence.as_str(),
                i64::from(export.backup_retention_count),
                export.update_channel.as_str(),
                export.update_auto_check as i64,
                tuning_json,
                export.default_apply_action.as_str(),
                export.app_apply_action.as_str(),
                export.notification_apply_action.as_str(),
                export.app_apply_auto_submit as i64,
                export.notification_apply_auto_submit as i64,
                export.app_apply_override_rules as i64,
                export.notification_apply_override_rules as i64,
            ],
        )?;
        let d = export.drafting_model_config.normalized();
        let (d_temp_enabled, d_temp_val) = encode_opt_temp(d.temperature);
        let (d_max_tok_enabled, d_max_tok_val) = encode_opt_max_tokens(d.max_output_tokens);
        let e = export.estimate_model_config.normalized();
        let (e_temp_enabled, e_temp_val) = encode_opt_temp(e.temperature);
        let (e_max_tok_enabled, e_max_tok_val) = encode_opt_max_tokens(e.max_output_tokens);
        let sc = export.scoring_model_config.normalized();
        let (sc_temp_enabled, sc_temp_val) = encode_opt_temp(sc.temperature);
        let (sc_max_tok_enabled, sc_max_tok_val) = encode_opt_max_tokens(sc.max_output_tokens);
        tx.execute(
            "UPDATE ai_settings
             SET proposal_auto_sync_enabled = ?1,
                 proposal_auto_sync_interval_mins = ?2,
                 proposal_post_prefill_delay_secs = ?3,
                 default_include_style_examples = ?4,
                 close_cold_launched_tab = ?5,
                 drafting_mode = ?6,
                 drafting_bridge_target = ?7,
                 drafting_gemini_model_id = ?8,
                 drafting_thinking_level = ?9,
                 drafting_temperature = ?10,
                 drafting_temperature_enabled = ?11,
                 drafting_max_output_tokens = ?12,
                 drafting_max_tokens_enabled = ?13,
                 estimate_mode = ?14,
                 estimate_bridge_target = ?15,
                 estimate_decisions_model_id = ?16,
                 estimate_gemini_model_id = ?17,
                 estimate_thinking_level = ?18,
                 estimate_temperature = ?19,
                 estimate_temperature_enabled = ?20,
                 estimate_max_output_tokens = ?21,
                 estimate_max_tokens_enabled = ?22,
                 scoring_model_enabled = ?23,
                 scoring_mode = ?24,
                 scoring_bridge_target = ?25,
                 scoring_decisions_model_id = ?26,
                 scoring_gemini_model_id = ?27,
                 scoring_thinking_level = ?28,
                 scoring_temperature = ?29,
                 scoring_temperature_enabled = ?30,
                 scoring_max_output_tokens = ?31,
                 scoring_max_tokens_enabled = ?32
             WHERE id = 1",
            params![
                export.proposal_auto_sync_enabled as i64,
                i64::from(export.proposal_auto_sync_interval_mins),
                i64::from(export.proposal_post_prefill_delay_secs),
                export.default_include_style_examples as i64,
                export.close_cold_launched_tab as i64,
                d.mode.as_str(),
                d.bridge_target.as_str(),
                d.gemini_model_id,
                d.thinking_level.as_str(),
                d_temp_val,
                d_temp_enabled,
                d_max_tok_val,
                d_max_tok_enabled,
                e.mode.as_str(),
                e.bridge_target.as_str(),
                e.decisions_model_id,
                e.gemini_model_id,
                e.thinking_level.as_str(),
                e_temp_val,
                e_temp_enabled,
                e_max_tok_val,
                e_max_tok_enabled,
                sc.enabled as i64,
                sc.mode.as_str(),
                sc.bridge_target.as_str(),
                sc.decisions_model_id,
                sc.gemini_model_id,
                sc.thinking_level.as_str(),
                sc_temp_val,
                sc_temp_enabled,
                sc_max_tok_val,
                sc_max_tok_enabled,
            ],
        )?;
        tx.execute(
            "UPDATE quiet_hours_config SET enabled = ?1, start_eet = ?2, end_eet = ?3 WHERE id = 1",
            params![
                export.quiet_hours_config.enabled as i64,
                export.quiet_hours_config.start_eet,
                export.quiet_hours_config.end_eet,
            ],
        )?;
        for pref in &export.platform_preferences {
            let listing_source_mode = pref.listing_source_mode.normalized_for(pref.platform);
            let auto_submit_enabled =
                pref.platform.supports_auto_submit() && pref.auto_submit_enabled;
            let auto_apply_enabled =
                pref.platform.supports_auto_submit() && pref.auto_apply_on_arrival_enabled;
            tx.execute(
                "INSERT INTO platform_preferences (platform, enabled, alerts_muted, listing_source_mode, auto_submit_enabled, auto_apply_on_arrival_enabled)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(platform) DO UPDATE SET
                    enabled = ?2,
                    alerts_muted = ?3,
                    listing_source_mode = ?4,
                    auto_submit_enabled = ?5,
                    auto_apply_on_arrival_enabled = ?6",
                params![
                    pref.platform.as_str(),
                    pref.enabled as i64,
                    pref.alerts_muted as i64,
                    listing_source_mode.as_str(),
                    auto_submit_enabled as i64,
                    auto_apply_enabled as i64,
                ],
            )?;
        }

        // Persist Prefill pricing/delivery defaults clamped to 0..=100 and 0..=90 (#32).
        set_prefill_settings_conn(
            &tx,
            PrefillPricingConfig {
                price_position_pct: export.price_position_pct,
                extra_days: export.extra_days,
            },
        )?;

        // Persist editable High/Mid/Low band thresholds and sub-score weights (#92).
        update_score_bands_and_weights_conn(
            &tx,
            export.high_score_threshold,
            export.mid_score_threshold,
            export.weight_client_trust,
            export.weight_fit,
            export.weight_budget,
            Utc::now(),
        )?;

        // Persist global auto-submit kill switch, optional min score (#166), and arrival auto-apply settings (#167).
        let clamped_min_score = export.auto_submit_min_score.map(|s| s.min(100));
        tx.execute(
            "UPDATE apply_policies SET
                auto_submit_mode = ?1,
                auto_submit_min_score = ?2,
                auto_apply_on_arrival_enabled = ?3,
                auto_apply_respect_quiet_hours = ?4
             WHERE id = 1",
            params![
                export.auto_submit_mode.as_str(),
                clamped_min_score.map(i64::from),
                export.auto_apply_on_arrival_enabled as i64,
                export.auto_apply_respect_quiet_hours as i64,
            ],
        )?;

        // Merge or replace freelancer personas inside the same transaction (#31).
        // Preserve existing local personas when importing legacy pre-persona v1 exports.
        if !is_legacy_v1_without_personas(export) {
            import_personas_conn(
                &tx,
                &existing_personas,
                &export.personas,
                export.default_persona_id.as_deref().unwrap_or(""),
                mode,
            )?;
        }

        // Import Apply Rules after filter_profiles and personas without ID remapping (#63):
        // missing optional FK targets are cleared back to NULL/inherit automatically.
        let existing_rule_ids: HashSet<i64> = list_apply_rules_conn(&tx)?
            .into_iter()
            .map(|r| r.id)
            .collect();
        match mode {
            SettingsImportMode::Merge => {
                for rule in &export.apply_rules {
                    if rule.id > 0 && existing_rule_ids.contains(&rule.id) {
                        update_apply_rule_for_import_conn(&tx, rule)?;
                    } else {
                        insert_apply_rule_for_import_conn(&tx, rule, rule.id > 0)?;
                    }
                }
            }
            SettingsImportMode::Replace => {
                tx.execute("DELETE FROM apply_rules", [])?;
                for rule in &export.apply_rules {
                    insert_apply_rule_for_import_conn(&tx, rule, rule.id > 0)?;
                }
            }
        }

        // Reset `proposal_sync_state` on import so stale cursors cannot break #13 syncing.
        reset_proposal_sync_state_conn(&tx)?;

        // Recompute `jobs.is_matched` / `matched_profile_ids_json` atomically without notifications.
        let reevaluated_jobs = reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;

        Ok(SettingsImportResult {
            mode,
            preview,
            reevaluated_jobs,
            proposal_sync_reset: true,
        })
    }

    /// Creates a consistent WAL-safe SQLite snapshot at `dest_path` using `VACUUM INTO`,
    /// after verifying free disk space, and calls `sync_all()` on the created file.
    pub fn backup_to(&self, dest_path: impl AsRef<Path>) -> Result<BackupResult, StorageError> {
        backup_with_lock(&self.conn, &self.path, dest_path.as_ref(), None)
    }

    /// Same as [`Self::backup_to`] with an explicit required-byte floor (used by disk-space tests).
    pub fn backup_to_with_min_free_bytes(
        &self,
        dest_path: impl AsRef<Path>,
        min_required_bytes: u64,
    ) -> Result<BackupResult, StorageError> {
        backup_with_lock(
            &self.conn,
            &self.path,
            dest_path.as_ref(),
            Some(min_required_bytes),
        )
    }

    /// Resolves the effective automatic backup directory (`backup_dir` setting or `backups/`
    /// beside `desktop.db`, #84).
    pub fn effective_backup_dir(&self) -> Result<PathBuf, StorageError> {
        let sync = self.get_sync_state()?;
        Ok(sync.effective_backup_dir(&self.path))
    }

    /// Creates a verified automatic WAL-safe snapshot via `VACUUM INTO`, records
    /// `last_auto_backup_at`, and prunes oldest automatic snapshots beyond `backup_retention_count`
    /// only after the new snapshot passes integrity and schema validation (#84).
    pub fn create_auto_backup_at(&self, now: DateTime<Utc>) -> Result<BackupResult, StorageError> {
        let sync = self.get_sync_state()?;
        let backup_dir = sync.effective_backup_dir(&self.path);
        std::fs::create_dir_all(&backup_dir)?;
        sweep_stale_auto_backup_temps(&backup_dir);

        let stamp = now.format("%Y%m%d-%H%M%SZ").to_string();
        let final_path =
            unique_file_path(&backup_dir, AUTO_BACKUP_PREFIX, &stamp, AUTO_BACKUP_SUFFIX);
        let tmp_name = final_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| format!("{n}.tmp"))
            .unwrap_or_else(|| format!("{AUTO_BACKUP_PREFIX}{stamp}{AUTO_BACKUP_TEMP_SUFFIX}"));
        let tmp_path = backup_dir.join(tmp_name);
        let mut tmp_guard = StageFileGuard::new(tmp_path.clone());

        let result = backup_with_lock(&self.conn, &self.path, &tmp_path, None)?;
        validate_desktop_backup(&tmp_path)?;

        std::fs::rename(&tmp_path, &final_path)?;
        tmp_guard.disarm();
        sync_parent_dir(&final_path);

        self.set_last_auto_backup_at(now)?;
        prune_auto_backups(&backup_dir, sync.backup_retention_count)?;

        Ok(BackupResult {
            path: final_path,
            size_bytes: result.size_bytes,
        })
    }

    /// Validates `backup_path` and hot-swaps the active database file behind `self.conn` (#84):
    /// 1. Validates magic header, schema version, `PRAGMA integrity_check`, and core tables.
    /// 2. Stages a synced copy inside the DB directory (avoiding cross-device rename failures).
    /// 3. Locks `self.conn`, checkpoints WAL best-effort, swaps in `Connection::open_in_memory()`
    ///    to release the OS file descriptor, saves a pre-restore safety copy (plus any non-empty
    ///    `-wal`/`-shm` sidecars), removes stale `-wal`/`-shm`, atomically moves the staged file
    ///    into place, re-opens via `open_wal_connection`, runs forward migrations, and restores the
    ///    live handle. Rolls back to the safety copy if re-open or migration fails.
    pub fn restore_from_backup(
        &self,
        backup_path: impl AsRef<Path>,
    ) -> Result<RestoreResult, StorageError> {
        let src = backup_path.as_ref();
        let now = Utc::now();
        let (validation, mut stage) = stage_verified_backup(src, &self.path, now)?;
        let safety_dir = default_backup_dir_for_db(&self.path);
        let stamp = now.format("%Y%m%d-%H%M%SZ").to_string();

        let mut guard = self.conn.lock().expect("desktop db mutex poisoned");

        // Flush WAL best-effort before releasing the handle so the safety copy is self-contained.
        let _ = guard.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

        // Replace live file-backed connection with in-memory DB to release OS file descriptor.
        *guard = Connection::open_in_memory()?;

        // Save pre-restore safety copy (+ non-empty sidecars if checkpoint could not drain WAL).
        let mut safety_backup_path: Option<PathBuf> = None;
        let mut saved_wal: Option<PathBuf> = None;
        let mut saved_shm: Option<PathBuf> = None;
        if self.path.exists() {
            std::fs::create_dir_all(&safety_dir)?;
            let safety = unique_file_path(
                &safety_dir,
                PRE_RESTORE_BACKUP_PREFIX,
                &stamp,
                AUTO_BACKUP_SUFFIX,
            );
            copy_and_sync(&self.path, &safety)?;
            let wal = sidecar_path(&self.path, "-wal");
            if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
                let wal_copy = sidecar_path(&safety, "-wal");
                copy_and_sync(&wal, &wal_copy)?;
                saved_wal = Some(wal_copy);
            }
            let shm = sidecar_path(&self.path, "-shm");
            if std::fs::metadata(&shm).is_ok_and(|m| m.len() > 0) {
                let shm_copy = sidecar_path(&safety, "-shm");
                copy_and_sync(&shm, &shm_copy)?;
                saved_shm = Some(shm_copy);
            }
            safety_backup_path = Some(safety);
        }

        // Clean stale sidecars before moving the verified backup into place.
        if let Err(err) = remove_sidecars(&self.path) {
            if let Ok(orig) = open_wal_connection(&self.path) {
                *guard = orig;
            }
            return Err(err);
        }

        if let Err(err) = std::fs::rename(&stage.path, &self.path) {
            // Re-open original database if atomic move failed.
            if let Ok(orig) = open_wal_connection(&self.path) {
                *guard = orig;
            }
            return Err(StorageError::Io(err));
        }
        stage.disarm();
        sync_parent_dir(&self.path);

        let reopen_res = open_wal_connection(&self.path)
            .and_then(|conn| Self::init_connection(conn, &self.path));
        match reopen_res {
            Ok(migrated_conn) => {
                *guard = migrated_conn;
                Ok(RestoreResult {
                    source_path: src.to_path_buf(),
                    safety_backup_path,
                    migrated_from_version: validation.user_version,
                    current_version: CURRENT_DESKTOP_SCHEMA_VERSION,
                })
            }
            Err(err) => {
                // Roll back to pre-restore safety copy so callers keep a usable handle.
                let _ = remove_sidecars(&self.path);
                if let Some(ref safety) = safety_backup_path {
                    let _ = copy_and_sync(safety, &self.path);
                    if let Some(ref wal_copy) = saved_wal {
                        let _ = copy_and_sync(wal_copy, &sidecar_path(&self.path, "-wal"));
                    }
                    if let Some(ref shm_copy) = saved_shm {
                        let _ = copy_and_sync(shm_copy, &sidecar_path(&self.path, "-shm"));
                    }
                    sync_parent_dir(&self.path);
                    if let Ok(orig) = open_wal_connection(&self.path) {
                        *guard = orig;
                    }
                }
                Err(err)
            }
        }
    }

    /// Reports the database's active `PRAGMA auto_vacuum` mode (#28).
    pub fn auto_vacuum_mode(&self) -> Result<AutoVacuumMode, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mode: i64 = conn.query_row("PRAGMA auto_vacuum;", [], |r| r.get(0))?;
        Ok(AutoVacuumMode::from_pragma_value(mode))
    }

    /// Computes a dry-run preview of job history cleanup at the current UTC time (#28).
    pub fn preview_history_cleanup(
        &self,
        cutoff_days: u32,
    ) -> Result<CleanupPreview, StorageError> {
        self.preview_history_cleanup_at(cutoff_days, Utc::now())
    }

    /// Computes a deterministic dry-run preview of job history cleanup at `now` (#28).
    pub fn preview_history_cleanup_at(
        &self,
        cutoff_days: u32,
        now: DateTime<Utc>,
    ) -> Result<CleanupPreview, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        query_cleanup_preview_conn(&conn, cutoff_days, now)
    }

    /// Deletes eligible jobs older than `cutoff_days` (by `scraped_at`) in a single transaction,
    /// protecting bookmarked, applied, noted, tracked, proposal-linked, and active-draft jobs
    /// (`draft`/`final`/`queued`). FTS5 stays synchronized via `jobs_fts_ad`. After commit, runs
    /// `PRAGMA optimize;` and `PRAGMA incremental_vacuum;` (never blocking full `VACUUM`).
    pub fn run_history_cleanup(&self, cutoff_days: u32) -> Result<CleanupResult, StorageError> {
        self.run_history_cleanup_at(cutoff_days, Utc::now())
    }

    /// Deterministic variant of [`Self::run_history_cleanup`] evaluated at `now` (#28).
    pub fn run_history_cleanup_at(
        &self,
        cutoff_days: u32,
        now: DateTime<Utc>,
    ) -> Result<CleanupResult, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let preview = query_cleanup_preview_conn(&tx, cutoff_days, now)?;
        let cutoff_str = format_utc_secs(preview.cutoff_at);
        let delete_sql = format!(
            "DELETE FROM jobs WHERE id IN (
                SELECT j.id FROM jobs j
                WHERE j.scraped_at < ?1 AND NOT {PROTECTED_JOB_SQL}
            )"
        );
        let deleted_count = tx.execute(&delete_sql, params![cutoff_str])?;
        tx.commit()?;

        // Safe post-commit maintenance: `incremental_vacuum` is a no-op on legacy `NONE` DBs.
        conn.execute_batch("PRAGMA optimize; PRAGMA incremental_vacuum;")?;

        Ok(CleanupResult {
            cutoff_days,
            cutoff_at: preview.cutoff_at,
            deleted_count,
            protected_count: preview.protected_old_count,
            auto_vacuum: preview.auto_vacuum,
        })
    }
}

impl ServerStore {
    /// Creates a consistent WAL-safe SQLite snapshot at `dest_path` using `VACUUM INTO`,
    /// after verifying free disk space, and calls `sync_all()` on the created file.
    pub fn backup_to(&self, dest_path: impl AsRef<Path>) -> Result<BackupResult, StorageError> {
        backup_with_lock(&self.conn, &self.path, dest_path.as_ref(), None)
    }

    /// Same as [`Self::backup_to`] with an explicit required-byte floor (used by disk-space tests).
    pub fn backup_to_with_min_free_bytes(
        &self,
        dest_path: impl AsRef<Path>,
        min_required_bytes: u64,
    ) -> Result<BackupResult, StorageError> {
        backup_with_lock(
            &self.conn,
            &self.path,
            dest_path.as_ref(),
            Some(min_required_bytes),
        )
    }
}
