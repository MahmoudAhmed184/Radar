use crate::desktop_store::{
    get_quiet_hours_conn, get_sync_state_conn, list_filter_profiles_conn, reevaluate_all_jobs_conn,
};
use crate::quick_apply_store::{get_quick_apply_settings_conn, set_quick_apply_settings_conn};
use crate::{DesktopStore, ServerStore, StorageError};
use chrono::{DateTime, Duration, Utc};
use radar_core::{
    AutoVacuumMode, BackupResult, CleanupPreview, CleanupResult, FilterProfile,
    MAX_SETTINGS_IMPORT_BYTES, Platform, PlatformPreferenceExport, QuickApplyPricingConfig,
    SETTINGS_EXPORT_SCHEMA_VERSION, SettingsExport, SettingsImportMode, SettingsImportPreview,
    SettingsImportResult, format_utc_secs, truncate_utc_secs, validate_hhmm_pair,
};
use rusqlite::{Connection, params};
use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use std::process::Command;

/// Filename prefix for temporary server backup snapshots created inside the DB data directory.
pub const BACKUP_TEMP_PREFIX: &str = "radar-backup-";
/// Filename suffix for temporary server backup snapshots created inside the DB data directory.
pub const BACKUP_TEMP_SUFFIX: &str = ".db.tmp";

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
    Ok(())
}

fn compute_import_preview(
    export: &SettingsExport,
    existing_profiles: &[FilterProfile],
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

    SettingsImportPreview {
        schema_version: export.schema_version,
        exported_at: export.exported_at,
        incoming_profile_count: export.filter_profiles.len(),
        merge_replaced_count,
        merge_added_count,
        replace_added_count: export.filter_profiles.len(),
        replace_removed_count,
    }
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

/// Resets `proposal_sync_state` on import so stale sync cursors cannot break `#13` syncing
/// (ADR 0001 Post-`v0.4.0` update for `#28`).
fn reset_proposal_sync_state_conn(conn: &Connection) -> Result<(), StorageError> {
    for platform in Platform::ALL {
        conn.execute(
            "INSERT INTO proposal_sync_state (
                platform, auth_status, last_attempted_at, last_synced_at, last_error,
                available_bids, active_projects_count, quota_fetched_at, quota_warning
             ) VALUES (?1, 'not_connected', NULL, NULL, NULL, NULL, NULL, NULL, NULL)
             ON CONFLICT(platform) DO UPDATE SET
                auth_status = 'not_connected',
                last_attempted_at = NULL,
                last_synced_at = NULL,
                last_error = NULL,
                available_bids = NULL,
                active_projects_count = NULL,
                quota_fetched_at = NULL,
                quota_warning = NULL",
            params![platform.as_str()],
        )?;
    }
    Ok(())
}

/// Queries available bytes on the filesystem containing `dir` using POSIX `df -PB1`
/// (zero `unsafe_code`, zero extra dependencies).
pub fn available_disk_bytes(dir: &Path) -> Result<u64, StorageError> {
    let target = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let output = Command::new("df")
        .arg("-PB1")
        .arg("--")
        .arg(target)
        .output()
        .map_err(|e| StorageError::DiskSpaceCheck(e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(StorageError::DiskSpaceCheck(stderr.trim().to_string()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let data_line = stdout
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .last()
        .ok_or_else(|| StorageError::DiskSpaceCheck("unexpected empty df output".to_string()))?;
    let avail_str = data_line.split_whitespace().nth(3).ok_or_else(|| {
        StorageError::DiskSpaceCheck("missing available column in df output".to_string())
    })?;
    avail_str.parse::<u64>().map_err(|e| {
        StorageError::DiskSpaceCheck(format!("invalid df byte count '{avail_str}': {e}"))
    })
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

pub(crate) fn backup_sqlite_to(
    conn: &Connection,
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
    std::fs::create_dir_all(parent)?;
    ensure_free_space_for_backup(db_path, parent, min_required_bytes_override)?;

    let dest_str = dest_path.to_str().ok_or_else(|| {
        StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "backup destination path must be valid UTF-8",
        ))
    })?;
    conn.execute("VACUUM INTO ?1", params![dest_str])?;

    // Durably flush snapshot contents to disk (ADR 0001 #28).
    let file = File::open(dest_path)?;
    file.sync_all()?;
    let size_bytes = file.metadata()?.len();
    drop(file);

    Ok(BackupResult {
        path: dest_path.to_path_buf(),
        size_bytes,
    })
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

    let total_jobs: i64 = conn.query_row("SELECT COUNT(*) FROM jobs", [], |r| r.get(0))?;
    let eligible_sql =
        format!("SELECT COUNT(*) FROM jobs j WHERE j.scraped_at < ?1 AND NOT {PROTECTED_JOB_SQL}");
    let eligible_to_delete: i64 =
        conn.query_row(&eligible_sql, params![cutoff_str], |r| r.get(0))?;

    let protected_sql =
        format!("SELECT COUNT(*) FROM jobs j WHERE j.scraped_at < ?1 AND {PROTECTED_JOB_SQL}");
    let protected_old_count: i64 =
        conn.query_row(&protected_sql, params![cutoff_str], |r| r.get(0))?;

    let protected_bookmarked: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs j WHERE j.scraped_at < ?1 AND j.is_bookmarked = 1",
        params![cutoff_str],
        |r| r.get(0),
    )?;
    let protected_applied: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs j WHERE j.scraped_at < ?1 AND j.is_applied = 1",
        params![cutoff_str],
        |r| r.get(0),
    )?;
    let protected_noted: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs j WHERE j.scraped_at < ?1 AND j.notes IS NOT NULL",
        params![cutoff_str],
        |r| r.get(0),
    )?;
    let protected_tracked: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs j
         WHERE j.scraped_at < ?1
           AND EXISTS (
               SELECT 1 FROM tracked_jobs t
               WHERE t.platform = j.platform AND t.external_id = j.external_id AND t.is_tracked = 1
           )",
        params![cutoff_str],
        |r| r.get(0),
    )?;
    let protected_proposal_linked: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs j
         WHERE j.scraped_at < ?1
           AND EXISTS (SELECT 1 FROM proposals p WHERE p.job_id = j.id)",
        params![cutoff_str],
        |r| r.get(0),
    )?;
    let protected_active_draft: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs j
         WHERE j.scraped_at < ?1
           AND EXISTS (
               SELECT 1 FROM drafts d
               WHERE d.job_id = j.id AND d.status IN ('draft', 'final', 'queued')
           )",
        params![cutoff_str],
        |r| r.get(0),
    )?;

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
    /// Strictly omits `server_base_url`, `signalr_server_url`, all `SecretStore` secrets,
    /// browser pairing state, `#33` standing consent, and `proposal_sync_state`.
    pub fn export_settings(&self) -> Result<SettingsExport, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sync = get_sync_state_conn(&conn)?;
        let quiet_hours_config = get_quiet_hours_conn(&conn)?;
        let filter_profiles = list_filter_profiles_conn(&conn)?;
        let quick_apply_cfg = get_quick_apply_settings_conn(&conn)?;

        let mut stmt = conn.prepare_cached(
            "SELECT platform, enabled, alerts_muted FROM platform_preferences ORDER BY platform ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let p_raw: String = r.get(0)?;
            Ok((p_raw, r.get::<_, i64>(1)? != 0, r.get::<_, i64>(2)? != 0))
        })?;
        let mut platform_preferences = Vec::new();
        for row in rows {
            let (p_raw, enabled, alerts_muted) = row?;
            if let Ok(platform) = p_raw.parse::<Platform>() {
                platform_preferences.push(PlatformPreferenceExport {
                    platform,
                    enabled,
                    alerts_muted,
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
            price_position_pct: quick_apply_cfg.price_position_pct,
            extra_days: quick_apply_cfg.extra_days,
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
        Ok(compute_import_preview(export, &existing))
    }

    /// Applies `export` in a single SQLite transaction (#28, ADR 0001):
    /// - Merge replaces matching profile IDs, inserts unmatched incoming, and keeps unmatched local.
    /// - Replace wipes `filter_profiles` and inserts incoming profiles.
    /// - Overwrites scalar preferences (`theme_mode`, `alerts_paused`, `quiet_hours_config`,
    ///   `monitoring_mode`, `platform_preferences`).
    /// - Never modifies `server_base_url`, `signalr_server_url`, or any secret/pairing state.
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
        let preview = compute_import_preview(export, &existing);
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

        // Update only included scalar preferences (never `server_base_url` / `signalr_server_url`).
        tx.execute(
            "UPDATE sync_state SET theme_mode = ?1, alerts_paused = ?2, monitoring_mode = ?3 WHERE id = 1",
            params![
                export.theme_mode.as_str(),
                export.alerts_paused as i64,
                export.monitoring_mode.as_str(),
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
            tx.execute(
                "INSERT INTO platform_preferences (platform, enabled, alerts_muted)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(platform) DO UPDATE SET enabled = ?2, alerts_muted = ?3",
                params![
                    pref.platform.as_str(),
                    pref.enabled as i64,
                    pref.alerts_muted as i64,
                ],
            )?;
        }

        // Persist Quick Apply pricing/delivery defaults clamped to 0..=100 and 0..=90 (#32).
        set_quick_apply_settings_conn(
            &tx,
            QuickApplyPricingConfig {
                price_position_pct: export.price_position_pct,
                extra_days: export.extra_days,
            },
        )?;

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
    /// after verifying free disk space, and calls `sync_all()` on the created file (#28).
    pub fn backup_to(&self, dest_path: impl AsRef<Path>) -> Result<BackupResult, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        backup_sqlite_to(&conn, &self.path, dest_path.as_ref(), None)
    }

    /// Same as [`Self::backup_to`] with an explicit required-byte floor (used by disk-space tests).
    pub fn backup_to_with_min_free_bytes(
        &self,
        dest_path: impl AsRef<Path>,
        min_required_bytes: u64,
    ) -> Result<BackupResult, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        backup_sqlite_to(
            &conn,
            &self.path,
            dest_path.as_ref(),
            Some(min_required_bytes),
        )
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
    /// after verifying free disk space, and calls `sync_all()` on the created file (#28).
    pub fn backup_to(&self, dest_path: impl AsRef<Path>) -> Result<BackupResult, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        backup_sqlite_to(&conn, &self.path, dest_path.as_ref(), None)
    }

    /// Same as [`Self::backup_to`] with an explicit required-byte floor (used by disk-space tests).
    pub fn backup_to_with_min_free_bytes(
        &self,
        dest_path: impl AsRef<Path>,
        min_required_bytes: u64,
    ) -> Result<BackupResult, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        backup_sqlite_to(
            &conn,
            &self.path,
            dest_path.as_ref(),
            Some(min_required_bytes),
        )
    }
}
