use crate::{StorageError, ensure_column, fmt_dt, open_wal_connection};
use chrono::{DateTime, Utc};
use radar_core::{
    CoverageWarning, DEFAULT_TRACKED_EVENT_RETENTION_DAYS, DetailFetchMeta, DetailFetchStatus,
    HealthStatus, JobDetailData, ListingSourceMode, Platform, PlatformHealth, ProjectStatus,
    ProjectType, RenewalPeriod, ScrapedJob, ScraperStore, ServerConfig, ServerHealthSnapshot,
    ServerJob, ServerTuning, clamp_tracked_event_retention_days, format_utc_secs,
    merge_detail_non_destructive, truncate_utc_secs, validate_tracked_event_retention_days,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Server-side SQLite (WAL mode) repository storing raw scraped jobs with monotonic `seq_id`,
/// server schedule/pause configuration, and per-platform scraper health telemetry.
#[derive(Clone)]
pub struct ServerStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
    pub(crate) path: PathBuf,
}

impl ServerStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path_buf = path.as_ref().to_path_buf();
        let conn = open_wal_connection(&path_buf)?;
        // Sweep any leftover `radar-backup-*.db.tmp` snapshots from a hard crash (#28).
        let _ = crate::data_management::sweep_stale_backup_temps(&path_buf);
        Self::init(conn, path_buf)
    }

    pub fn db_path(&self) -> &Path {
        &self.path
    }

    fn init(mut conn: Connection, path: PathBuf) -> Result<Self, StorageError> {
        migrate_server_store(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    pub fn user_version(&self) -> Result<i64, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
        Ok(version)
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |r| r.get(0))?;
        Ok(mode)
    }

    pub fn exists(&self, platform: Platform, external_id: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT 1 FROM jobs WHERE platform = ?1 AND external_id = ?2 LIMIT 1",
        )?;
        let found: Option<i64> = stmt
            .query_row(params![platform.as_str(), external_id], |r| r.get(0))
            .optional()?;
        Ok(found.is_some())
    }

    /// Inserts a job iff `(platform, external_id)` is unseen; returns the assigned `ServerJob`.
    pub fn insert_job_if_unseen(
        &self,
        job: &ScrapedJob,
    ) -> Result<Option<ServerJob>, StorageError> {
        let status = if job.description.trim().is_empty() {
            DetailFetchStatus::Failed
        } else {
            DetailFetchStatus::Ready
        };
        let meta = DetailFetchMeta {
            status,
            fetched_at: (status == DetailFetchStatus::Ready).then_some(job.scraped_at),
            last_attempt_at: None,
            error: None,
        };
        self.insert_job_if_unseen_with_detail(job, &meta)
    }

    /// Inserts a job iff `(platform, external_id)` is unseen, persisting explicit Stage 2 detail
    /// tracking metadata (#29).
    pub fn insert_job_if_unseen_with_detail(
        &self,
        job: &ScrapedJob,
        detail: &DetailFetchMeta,
    ) -> Result<Option<ServerJob>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let skills_json = serde_json::to_string(&job.skills)?;
        let posted_at = job.posted_at.map(truncate_utc_secs);
        let scraped_at = truncate_utc_secs(job.scraped_at);
        let detail_fetched_at = detail.fetched_at.map(truncate_utc_secs);
        let detail_last_attempt_at = detail.last_attempt_at.map(truncate_utc_secs);
        let changed = conn
            .prepare_cached(
                "INSERT OR IGNORE INTO jobs (
                    platform, external_id, title, description, url,
                    budget_min, budget_max, currency, budget_raw, category, skills_json,
                    offers_count, project_type, renew_every, renew_raw,
                    duration_raw, duration_days, project_status, client_metrics_json,
                    posted_at, posted_raw, scraped_at,
                    detail_status, detail_fetched_at, detail_last_attempt_at, detail_error,
                    attachments_json, last_activity_at, offers_count_is_lower_bound,
                    agreed_price, agreed_duration_days, views_count,
                    work_started_at, completed_at, category_id
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5,
                    ?6, ?7, ?8, ?9, ?10, ?11,
                    ?12, ?13, ?14, ?15,
                    ?16, ?17, ?18, ?19,
                    ?20, ?21, ?22,
                    ?23, ?24, ?25, ?26,
                    ?27, ?28, ?29,
                    ?30, ?31, ?32,
                    ?33, ?34, ?35
                 )",
            )?
            .execute(params![
                job.platform.as_str(),
                &job.external_id,
                &job.title,
                &job.description,
                &job.url,
                job.budget_min,
                job.budget_max,
                &job.currency,
                &job.budget_raw,
                &job.category,
                skills_json,
                job.offers_count.map(i64::from),
                job.project_type.map(ProjectType::as_str),
                job.renew_every.map(RenewalPeriod::as_str),
                &job.renew_raw,
                &job.duration_raw,
                job.duration_days.map(i64::from),
                job.project_status.map(ProjectStatus::as_str),
                &job.client_metrics_json,
                fmt_dt(posted_at),
                &job.posted_raw,
                format_utc_secs(scraped_at),
                detail.status.as_str(),
                fmt_dt(detail_fetched_at),
                fmt_dt(detail_last_attempt_at),
                &detail.error,
                &job.attachments_json,
                fmt_dt(job.last_activity_at.map(truncate_utc_secs)),
                job.offers_count_is_lower_bound as i64,
                job.agreed_price,
                job.agreed_duration_days.map(i64::from),
                job.views_count.map(i64::from),
                fmt_dt(job.work_started_at.map(truncate_utc_secs)),
                fmt_dt(job.completed_at.map(truncate_utc_secs)),
                job.category_id.map(i64::from),
            ])?;
        if changed == 0 {
            return Ok(None);
        }
        let seq_id = conn.last_insert_rowid();
        let mut persisted_job = job.clone();
        persisted_job.posted_at = posted_at;
        persisted_job.scraped_at = scraped_at;
        Ok(Some(ServerJob {
            seq_id,
            job: persisted_job,
            detail_status: detail.status,
            detail_fetched_at,
            detail_last_attempt_at,
            detail_error: detail.error.clone(),
        }))
    }

    /// Looks up a single stored server job by `(platform, external_id)`.
    pub fn get_job_by_composite_key(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<Option<ServerJob>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        get_server_job_conn(&conn, platform, external_id)
    }

    /// Applies non-destructive Stage 2 detail merge rules and updates `detail_*` tracking columns
    /// in a single transaction (#29). Preserves `detail_fetched_at` on failure/deferral and clears
    /// `detail_error` on `Ready`.
    pub fn update_job_detail(
        &self,
        platform: Platform,
        external_id: &str,
        incoming: Option<&JobDetailData>,
        meta: &DetailFetchMeta,
    ) -> Result<Option<ServerJob>, StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        let updated = update_job_detail_conn(&tx, platform, external_id, incoming, meta)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Returns ordered jobs with `seq_id > since_seq`, capped at `limit`.
    pub fn jobs_since(&self, since_seq: i64, limit: usize) -> Result<Vec<ServerJob>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        jobs_since_conn(&conn, since_seq, limit)
    }

    pub fn latest_seq_id(&self) -> Result<i64, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        latest_seq_id_conn(&conn)
    }

    pub fn total_jobs(&self) -> Result<u64, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        total_jobs_conn(&conn)
    }

    /// Reads config, all platform health rows, latest seq_id, and total job count under a single lock.
    pub fn health_snapshot(
        &self,
        server_time: DateTime<Utc>,
    ) -> Result<ServerHealthSnapshot, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        Ok(ServerHealthSnapshot {
            config: get_config_conn(&conn)?,
            platforms: list_platform_health_conn(&conn)?,
            latest_seq_id: latest_seq_id_conn(&conn)?,
            total_jobs: total_jobs_conn(&conn)?,
            server_time,
        })
    }

    /// Fetches `jobs_since` and `latest_seq_id` under a single mutex lock.
    pub fn jobs_page_since(
        &self,
        since_seq: i64,
        limit: usize,
    ) -> Result<(Vec<ServerJob>, i64), StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let rows = jobs_since_conn(&conn, since_seq, limit)?;
        let latest = latest_seq_id_conn(&conn)?;
        Ok((rows, latest))
    }

    pub fn get_config(&self) -> Result<ServerConfig, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        get_config_conn(&conn)
    }

    pub fn update_schedule(
        &self,
        window_start_eet: &str,
        window_end_eet: &str,
    ) -> Result<ServerConfig, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        conn.execute(
            "UPDATE server_config SET window_start_eet = ?1, window_end_eet = ?2 WHERE id = 1",
            params![window_start_eet, window_end_eet],
        )?;
        get_config_conn(&conn)
    }

    pub fn set_global_paused(&self, paused: bool) -> Result<ServerConfig, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        conn.execute(
            "UPDATE server_config SET global_paused = ?1 WHERE id = 1",
            params![paused as i64],
        )?;
        get_config_conn(&conn)
    }

    pub fn update_retention_days(&self, days: u32) -> Result<ServerConfig, StorageError> {
        let validated =
            validate_tracked_event_retention_days(days).map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("server db mutex poisoned");
        conn.execute(
            "UPDATE server_config SET tracked_event_retention_days = ?1 WHERE id = 1",
            params![i64::from(validated)],
        )?;
        get_config_conn(&conn)
    }

    /// Clamps and persists server-side operational tuning in `server_config.tuning_json` (#96).
    pub fn update_tuning(&self, tuning: &ServerTuning) -> Result<ServerConfig, StorageError> {
        let clamped = tuning.clamped();
        let json = serde_json::to_string(&clamped)?;
        let conn = self.conn.lock().expect("server db mutex poisoned");
        conn.execute(
            "UPDATE server_config SET tuning_json = ?1 WHERE id = 1",
            params![json],
        )?;
        get_config_conn(&conn)
    }

    pub fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<ServerConfig, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let mut cfg = get_config_conn(&conn)?;
        if enabled {
            if !cfg.enabled_platforms.contains(&platform) {
                cfg.enabled_platforms.push(platform);
            }
        } else {
            cfg.enabled_platforms.retain(|p| *p != platform);
        }
        let enabled_json = serde_json::to_string(&cfg.enabled_platforms)?;
        conn.execute(
            "UPDATE server_config SET enabled_platforms_json = ?1 WHERE id = 1",
            params![enabled_json],
        )?;
        Ok(cfg)
    }

    /// Persists the Stage 1 listing source mode for `platform` in `server_config.listing_sources_json` (#82).
    pub fn set_platform_listing_source(
        &self,
        platform: Platform,
        mode: ListingSourceMode,
    ) -> Result<ServerConfig, StorageError> {
        if !platform.supports_rss() && mode != ListingSourceMode::HtmlOnly {
            return Err(StorageError::Validation(format!(
                "{} does not support RSS listing discovery",
                platform.display_name()
            )));
        }
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let mut cfg = get_config_conn(&conn)?;
        cfg.set_listing_source(platform, mode);
        let json = serde_json::to_string(&cfg.listing_sources)?;
        conn.execute(
            "UPDATE server_config SET listing_sources_json = ?1 WHERE id = 1",
            params![json],
        )?;
        Ok(cfg)
    }

    pub fn get_platform_health(&self, platform: Platform) -> Result<PlatformHealth, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        get_platform_health_conn(&conn, platform)
    }

    /// Reads `ServerConfig` and one platform's `PlatformHealth` under a single mutex lock.
    pub fn poll_context(
        &self,
        platform: Platform,
    ) -> Result<(ServerConfig, PlatformHealth), StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        Ok((
            get_config_conn(&conn)?,
            get_platform_health_conn(&conn, platform)?,
        ))
    }

    pub fn save_platform_health(&self, h: &PlatformHealth) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        save_platform_health_conn(&conn, h)
    }

    /// Persists dismissal of any active coverage warning for `platform` (#27).
    pub fn acknowledge_coverage_gap(
        &self,
        platform: Platform,
    ) -> Result<PlatformHealth, StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        let mut health = get_platform_health_conn(&tx, platform)?;
        if let Some(warning) = health.coverage_warning.as_mut() {
            warning.acknowledged = true;
            save_platform_health_conn(&tx, &health)?;
        }
        tx.commit()?;
        Ok(health)
    }
}

impl ScraperStore for ServerStore {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool {
        self.exists(platform, external_id).unwrap_or(false)
    }

    fn insert_job(&self, job: &ScrapedJob) -> Result<bool, String> {
        self.insert_job_if_unseen(job)
            .map(|opt| opt.is_some())
            .map_err(|e| e.to_string())
    }

    fn insert_job_with_detail(
        &self,
        job: &ScrapedJob,
        detail: &DetailFetchMeta,
    ) -> Result<bool, String> {
        self.insert_job_if_unseen_with_detail(job, detail)
            .map(|opt| opt.is_some())
            .map_err(|e| e.to_string())
    }

    fn save_health(&self, health: &PlatformHealth) -> Result<(), String> {
        self.save_platform_health(health).map_err(|e| e.to_string())
    }
}

fn latest_seq_id_conn(conn: &Connection) -> Result<i64, StorageError> {
    let mut stmt = conn.prepare_cached("SELECT COALESCE(MAX(seq_id), 0) FROM jobs")?;
    let latest: i64 = stmt.query_row([], |r| r.get(0))?;
    Ok(latest)
}

fn total_jobs_conn(conn: &Connection) -> Result<u64, StorageError> {
    let mut stmt = conn.prepare_cached("SELECT COUNT(*) FROM jobs")?;
    let count: i64 = stmt.query_row([], |r| r.get(0))?;
    Ok(count.max(0) as u64)
}

pub(crate) fn get_server_tuning_conn(conn: &Connection) -> ServerTuning {
    let raw: Result<String, _> = conn.query_row(
        "SELECT tuning_json FROM server_config WHERE id = 1",
        [],
        |r| r.get(0),
    );
    raw.map(|s| ServerTuning::from_json_clamped(&s))
        .unwrap_or_default()
}

fn get_config_conn(conn: &Connection) -> Result<ServerConfig, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT window_start_eet, window_end_eet, global_paused, enabled_platforms_json,
                tracked_event_retention_days, tuning_json, listing_sources_json
         FROM server_config WHERE id = 1",
    )?;
    stmt.query_row([], |r| {
        let start: String = r.get(0)?;
        let end: String = r.get(1)?;
        let paused: i64 = r.get(2)?;
        let enabled_json: String = r.get(3)?;
        let retention_days_raw: i64 = r.get(4)?;
        let tuning_json: String = r.get(5)?;
        let listing_sources_json: String = r.get(6)?;
        let enabled_platforms: Vec<Platform> =
            serde_json::from_str(&enabled_json).unwrap_or_else(|_| Platform::ALL.to_vec());
        let tracked_event_retention_days = clamp_tracked_event_retention_days(
            u32::try_from(retention_days_raw).unwrap_or(DEFAULT_TRACKED_EVENT_RETENTION_DAYS),
        );
        let tuning = ServerTuning::from_json_clamped(&tuning_json);
        let mut listing_sources: std::collections::BTreeMap<Platform, ListingSourceMode> =
            serde_json::from_str(&listing_sources_json).unwrap_or_default();
        listing_sources.retain(|p, m| p.supports_rss() && *m != ListingSourceMode::HtmlOnly);
        Ok(ServerConfig {
            window_start_eet: start,
            window_end_eet: end,
            global_paused: paused != 0,
            enabled_platforms,
            tracked_event_retention_days,
            tuning,
            listing_sources,
        })
    })
    .map_err(StorageError::from)
}

fn get_platform_health_conn(
    conn: &Connection,
    platform: Platform,
) -> Result<PlatformHealth, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT platform, status, last_check_at, last_success_at, last_new_job_at,
                last_http_status, consecutive_http_failures, consecutive_zero_parses,
                backoff_until, last_etag, last_modified, last_error, total_inserted,
                coverage_warning_json, last_listing_ids_json,
                last_rss_etag, last_rss_modified, rss_fallback_active
         FROM platform_health WHERE platform = ?1",
    )?;
    let health = stmt
        .query_row(params![platform.as_str()], row_to_health)
        .optional()?;
    Ok(health.unwrap_or_else(|| PlatformHealth::new(platform)))
}

fn save_platform_health_conn(conn: &Connection, h: &PlatformHealth) -> Result<(), StorageError> {
    let coverage_warning_json = h
        .coverage_warning
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let last_listing_ids_json = if h.last_listing_ids.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&h.last_listing_ids)?)
    };
    conn.execute(
        "INSERT INTO platform_health (
            platform, status, last_check_at, last_success_at, last_new_job_at,
            last_http_status, consecutive_http_failures, consecutive_zero_parses,
            backoff_until, last_etag, last_modified, last_error, total_inserted,
            coverage_warning_json, last_listing_ids_json,
            last_rss_etag, last_rss_modified, rss_fallback_active
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(platform) DO UPDATE SET
            status = excluded.status,
            last_check_at = excluded.last_check_at,
            last_success_at = excluded.last_success_at,
            last_new_job_at = excluded.last_new_job_at,
            last_http_status = excluded.last_http_status,
            consecutive_http_failures = excluded.consecutive_http_failures,
            consecutive_zero_parses = excluded.consecutive_zero_parses,
            backoff_until = excluded.backoff_until,
            last_etag = excluded.last_etag,
            last_modified = excluded.last_modified,
            last_error = excluded.last_error,
            total_inserted = excluded.total_inserted,
            coverage_warning_json = excluded.coverage_warning_json,
            last_listing_ids_json = excluded.last_listing_ids_json,
            last_rss_etag = excluded.last_rss_etag,
            last_rss_modified = excluded.last_rss_modified,
            rss_fallback_active = excluded.rss_fallback_active",
        params![
            h.platform.as_str(),
            h.status.as_str(),
            fmt_dt(h.last_check_at),
            fmt_dt(h.last_success_at),
            fmt_dt(h.last_new_job_at),
            h.last_http_status.map(i64::from),
            i64::from(h.consecutive_http_failures),
            i64::from(h.consecutive_zero_parses),
            fmt_dt(h.backoff_until),
            h.last_etag,
            h.last_modified,
            h.last_error,
            h.total_inserted as i64,
            coverage_warning_json,
            last_listing_ids_json,
            h.last_rss_etag,
            h.last_rss_modified,
            h.rss_fallback_active as i64,
        ],
    )?;
    Ok(())
}

fn list_platform_health_conn(conn: &Connection) -> Result<Vec<PlatformHealth>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT platform, status, last_check_at, last_success_at, last_new_job_at,
                last_http_status, consecutive_http_failures, consecutive_zero_parses,
                backoff_until, last_etag, last_modified, last_error, total_inserted,
                coverage_warning_json, last_listing_ids_json,
                last_rss_etag, last_rss_modified, rss_fallback_active
         FROM platform_health",
    )?;
    let stored = stmt
        .query_map([], row_to_health)?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::with_capacity(Platform::ALL.len());
    for platform in Platform::ALL {
        if let Some(h) = stored.iter().find(|h| h.platform == platform).cloned() {
            out.push(h);
        } else {
            out.push(PlatformHealth::new(platform));
        }
    }
    Ok(out)
}

const SERVER_JOB_SELECT_COLS: &str = "seq_id, platform, external_id, title, description, url,
    budget_min, budget_max, currency, budget_raw, category, skills_json,
    offers_count, project_type, renew_every, renew_raw,
    duration_raw, duration_days, project_status, client_metrics_json,
    posted_at, posted_raw, scraped_at,
    detail_status, detail_fetched_at, detail_last_attempt_at, detail_error,
    attachments_json, last_activity_at, offers_count_is_lower_bound,
    agreed_price, agreed_duration_days, views_count,
    work_started_at, completed_at, category_id";

fn jobs_since_conn(
    conn: &Connection,
    since_seq: i64,
    limit: usize,
) -> Result<Vec<ServerJob>, StorageError> {
    let cap = limit.clamp(1, 500) as i64;
    let sql = format!(
        "SELECT {SERVER_JOB_SELECT_COLS}
         FROM jobs
         WHERE seq_id > ?1
         ORDER BY seq_id ASC
         LIMIT ?2"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    stmt.query_map(params![since_seq, cap], row_to_server_job)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(StorageError::from)
}

fn get_server_job_conn(
    conn: &Connection,
    platform: Platform,
    external_id: &str,
) -> Result<Option<ServerJob>, StorageError> {
    let sql = format!(
        "SELECT {SERVER_JOB_SELECT_COLS}
         FROM jobs
         WHERE platform = ?1 AND external_id = ?2"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    stmt.query_row(params![platform.as_str(), external_id], row_to_server_job)
        .optional()
        .map_err(StorageError::from)
}

fn row_to_server_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<ServerJob> {
    let platform_str = crate::col_str(r, 1)?;
    let platform = Platform::from_str(platform_str).unwrap_or(Platform::Mostaql);
    let skills_json = crate::col_str(r, 11)?;
    let skills: Vec<String> = serde_json::from_str(skills_json).unwrap_or_default();
    let offers: Option<i64> = r.get(12)?;
    let project_type_raw = crate::col_opt_str(r, 13)?;
    let renew_every_raw = crate::col_opt_str(r, 14)?;
    let duration_days_raw: Option<i64> = r.get(17)?;
    let project_status_raw = crate::col_opt_str(r, 18)?;
    let scraped_at = crate::col_dt(r, 22)?.unwrap_or_else(Utc::now);
    let detail_status_raw = crate::col_opt_str(r, 23)?;
    let offers_lower_bound: i64 = r.get(29)?;
    let agreed_duration_raw: Option<i64> = r.get(31)?;
    let views_count_raw: Option<i64> = r.get(32)?;
    let category_id_raw: Option<i64> = r.get(35)?;
    let description: String = r.get(4)?;
    let detail_status = detail_status_raw
        .and_then(|s| DetailFetchStatus::from_str(s).ok())
        .unwrap_or(if description.trim().is_empty() {
            DetailFetchStatus::Failed
        } else {
            DetailFetchStatus::Ready
        });

    Ok(ServerJob {
        seq_id: r.get(0)?,
        job: ScrapedJob {
            platform,
            external_id: r.get(2)?,
            title: r.get(3)?,
            description,
            url: r.get(5)?,
            budget_min: r.get(6)?,
            budget_max: r.get(7)?,
            currency: r.get(8)?,
            budget_raw: r.get(9)?,
            category: r.get(10)?,
            skills,
            offers_count: offers.and_then(|n| u32::try_from(n).ok()),
            offers_count_is_lower_bound: offers_lower_bound != 0,
            project_type: project_type_raw.and_then(|s| ProjectType::from_str(s).ok()),
            renew_every: renew_every_raw.and_then(|s| RenewalPeriod::from_str(s).ok()),
            renew_raw: r.get(15)?,
            duration_raw: r.get(16)?,
            duration_days: duration_days_raw.and_then(|n| u32::try_from(n).ok()),
            project_status: project_status_raw.and_then(|s| ProjectStatus::from_str(s).ok()),
            client_metrics_json: r.get(19)?,
            attachments_json: r.get(27)?,
            last_activity_at: crate::col_dt(r, 28)?,
            agreed_price: r.get(30)?,
            agreed_duration_days: agreed_duration_raw.and_then(|n| u32::try_from(n).ok()),
            views_count: views_count_raw.and_then(|n| u32::try_from(n).ok()),
            work_started_at: crate::col_dt(r, 33)?,
            completed_at: crate::col_dt(r, 34)?,
            category_id: category_id_raw.and_then(|n| u32::try_from(n).ok()),
            posted_at: crate::col_dt(r, 20)?,
            posted_raw: r.get(21)?,
            scraped_at,
        },
        detail_status,
        detail_fetched_at: crate::col_dt(r, 24)?,
        detail_last_attempt_at: crate::col_dt(r, 25)?,
        detail_error: r.get(26)?,
    })
}

fn row_to_health(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlatformHealth> {
    let platform_str = crate::col_str(r, 0)?;
    let status_str = crate::col_str(r, 1)?;
    let http_status: Option<i64> = r.get(5)?;
    let failures: i64 = r.get(6)?;
    let zeros: i64 = r.get(7)?;
    let inserted: i64 = r.get(12)?;
    let warning_json = crate::col_opt_str(r, 13)?;
    let listing_ids_json = crate::col_opt_str(r, 14)?;

    Ok(PlatformHealth {
        platform: Platform::from_str(platform_str).unwrap_or(Platform::Mostaql),
        status: HealthStatus::from_str(status_str).unwrap_or(HealthStatus::Idle),
        last_check_at: crate::col_dt(r, 2)?,
        last_success_at: crate::col_dt(r, 3)?,
        last_new_job_at: crate::col_dt(r, 4)?,
        last_http_status: http_status.and_then(|s| u16::try_from(s).ok()),
        consecutive_http_failures: u32::try_from(failures.max(0)).unwrap_or(0),
        consecutive_zero_parses: u32::try_from(zeros.max(0)).unwrap_or(0),
        backoff_until: crate::col_dt(r, 8)?,
        last_etag: r.get(9)?,
        last_modified: r.get(10)?,
        last_rss_etag: r.get(15)?,
        last_rss_modified: r.get(16)?,
        rss_fallback_active: r.get::<_, i64>(17)? != 0,
        last_error: r.get(11)?,
        total_inserted: inserted.max(0) as u64,
        coverage_warning: warning_json
            .and_then(|s| serde_json::from_str::<CoverageWarning>(s).ok()),
        last_listing_ids: listing_ids_json
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .unwrap_or_default(),
    })
}

/// Runs additive transactional `PRAGMA user_version` migrations for `ServerStore`,
/// matching `DesktopStore`'s migration runner pattern.
fn migrate_server_store(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 1 {
        migrate_v0_to_v1(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 2 {
        migrate_v1_to_v2(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 3 {
        migrate_v2_to_v3(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 4 {
        migrate_v3_to_v4(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 5 {
        crate::tracking_store::migrate_server_tracking_v4_to_v5(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 6 {
        migrate_v5_to_v6(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 7 {
        migrate_v6_to_v7(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 8 {
        migrate_v7_to_v8(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 9 {
        migrate_v8_to_v9(conn)?;
    }
    Ok(())
}

/// Additive transactional migration `v8 -> v9` (#82).
/// Adds per-platform listing source mode map on `server_config` and separate RSS conditional
/// headers plus fallback-active flag on `platform_health`.
fn migrate_v8_to_v9(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    ensure_column(
        &tx,
        "server_config",
        "listing_sources_json",
        "ALTER TABLE server_config ADD COLUMN listing_sources_json TEXT NOT NULL DEFAULT '{}'",
    )?;
    for (col, sql) in [
        (
            "last_rss_etag",
            "ALTER TABLE platform_health ADD COLUMN last_rss_etag TEXT",
        ),
        (
            "last_rss_modified",
            "ALTER TABLE platform_health ADD COLUMN last_rss_modified TEXT",
        ),
        (
            "rss_fallback_active",
            "ALTER TABLE platform_health ADD COLUMN rss_fallback_active INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        ensure_column(&tx, "platform_health", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 9_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v7 -> v8` (#96).
/// Adds clamped operational tuning JSON column `tuning_json` on `server_config`.
fn migrate_v7_to_v8(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    ensure_column(
        &tx,
        "server_config",
        "tuning_json",
        "ALTER TABLE server_config ADD COLUMN tuning_json TEXT NOT NULL DEFAULT '{}'",
    )?;
    tx.pragma_update(None, "user_version", 8_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v6 -> v7` (#95).
/// Adds configurable `tracked_event_retention_days` (default `90`) on `server_config`.
fn migrate_v6_to_v7(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    ensure_column(
        &tx,
        "server_config",
        "tracked_event_retention_days",
        "ALTER TABLE server_config ADD COLUMN tracked_event_retention_days INTEGER NOT NULL DEFAULT 90",
    )?;
    tx.pragma_update(None, "user_version", 7_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v5 -> v6` (#85).
/// Adds `attachments_json`, `last_activity_at`, `offers_count_is_lower_bound`, and Kafiil deal
/// metadata columns (`agreed_price`, `agreed_duration_days`, `views_count`, `work_started_at`,
/// `completed_at`, `category_id`) to `jobs`.
fn migrate_v5_to_v6(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "attachments_json",
            "ALTER TABLE jobs ADD COLUMN attachments_json TEXT",
        ),
        (
            "last_activity_at",
            "ALTER TABLE jobs ADD COLUMN last_activity_at TEXT",
        ),
        (
            "offers_count_is_lower_bound",
            "ALTER TABLE jobs ADD COLUMN offers_count_is_lower_bound INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "agreed_price",
            "ALTER TABLE jobs ADD COLUMN agreed_price REAL",
        ),
        (
            "agreed_duration_days",
            "ALTER TABLE jobs ADD COLUMN agreed_duration_days INTEGER",
        ),
        (
            "views_count",
            "ALTER TABLE jobs ADD COLUMN views_count INTEGER",
        ),
        (
            "work_started_at",
            "ALTER TABLE jobs ADD COLUMN work_started_at TEXT",
        ),
        (
            "completed_at",
            "ALTER TABLE jobs ADD COLUMN completed_at TEXT",
        ),
        (
            "category_id",
            "ALTER TABLE jobs ADD COLUMN category_id INTEGER",
        ),
    ] {
        ensure_column(&tx, "jobs", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 6_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v3 -> v4` (#27).
/// Adds `last_new_job_at`, `coverage_warning_json`, and `last_listing_ids_json` to `platform_health`.
fn migrate_v3_to_v4(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "last_new_job_at",
            "ALTER TABLE platform_health ADD COLUMN last_new_job_at TEXT",
        ),
        (
            "coverage_warning_json",
            "ALTER TABLE platform_health ADD COLUMN coverage_warning_json TEXT",
        ),
        (
            "last_listing_ids_json",
            "ALTER TABLE platform_health ADD COLUMN last_listing_ids_json TEXT",
        ),
    ] {
        ensure_column(&tx, "platform_health", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 4_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v2 -> v3` (#29).
/// Backfills existing rows with `'ready'` when `description` is non-empty, or `'failed'` when
/// empty/uncertain, keeping `detail_last_attempt_at = NULL` so manual retry is never blocked.
fn migrate_v2_to_v3(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "detail_status",
            "ALTER TABLE jobs ADD COLUMN detail_status TEXT NOT NULL DEFAULT 'ready'",
        ),
        (
            "detail_fetched_at",
            "ALTER TABLE jobs ADD COLUMN detail_fetched_at TEXT",
        ),
        (
            "detail_last_attempt_at",
            "ALTER TABLE jobs ADD COLUMN detail_last_attempt_at TEXT",
        ),
        (
            "detail_error",
            "ALTER TABLE jobs ADD COLUMN detail_error TEXT",
        ),
    ] {
        ensure_column(&tx, "jobs", col, sql)?;
    }
    tx.execute(
        "UPDATE jobs
         SET detail_status = CASE
             WHEN TRIM(COALESCE(description, '')) <> '' THEN 'ready'
             ELSE 'failed'
         END",
        [],
    )?;
    tx.pragma_update(None, "user_version", 3_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v1 -> v2` (#24, #18 Part 1).
fn migrate_v1_to_v2(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    for (col, sql) in [
        ("budget_raw", "ALTER TABLE jobs ADD COLUMN budget_raw TEXT"),
        (
            "project_type",
            "ALTER TABLE jobs ADD COLUMN project_type TEXT",
        ),
        (
            "renew_every",
            "ALTER TABLE jobs ADD COLUMN renew_every TEXT",
        ),
        ("renew_raw", "ALTER TABLE jobs ADD COLUMN renew_raw TEXT"),
        (
            "duration_raw",
            "ALTER TABLE jobs ADD COLUMN duration_raw TEXT",
        ),
        (
            "duration_days",
            "ALTER TABLE jobs ADD COLUMN duration_days INTEGER",
        ),
        (
            "project_status",
            "ALTER TABLE jobs ADD COLUMN project_status TEXT",
        ),
        (
            "client_metrics_json",
            "ALTER TABLE jobs ADD COLUMN client_metrics_json TEXT",
        ),
    ] {
        ensure_column(&tx, "jobs", col, sql)?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_server_jobs_effective_posted_platform
            ON jobs(COALESCE(posted_at, scraped_at), platform);",
    )?;
    tx.pragma_update(None, "user_version", 2_i64)?;
    tx.commit()?;
    Ok(())
}

fn migrate_v0_to_v1(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs (
            seq_id INTEGER PRIMARY KEY AUTOINCREMENT,
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            title TEXT NOT NULL,
            description TEXT NOT NULL,
            url TEXT NOT NULL,
            budget_min REAL,
            budget_max REAL,
            currency TEXT,
            category TEXT,
            skills_json TEXT NOT NULL,
            offers_count INTEGER,
            posted_at TEXT,
            posted_raw TEXT,
            scraped_at TEXT NOT NULL,
            UNIQUE(platform, external_id)
        );
        CREATE INDEX IF NOT EXISTS idx_jobs_platform_scraped
            ON jobs(platform, scraped_at DESC);

        CREATE TABLE IF NOT EXISTS server_config (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            window_start_eet TEXT NOT NULL,
            window_end_eet TEXT NOT NULL,
            global_paused INTEGER NOT NULL DEFAULT 0,
            enabled_platforms_json TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS platform_health (
            platform TEXT PRIMARY KEY,
            status TEXT NOT NULL,
            last_check_at TEXT,
            last_success_at TEXT,
            last_http_status INTEGER,
            consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
            consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
            backoff_until TEXT,
            last_etag TEXT,
            last_modified TEXT,
            last_error TEXT,
            total_inserted INTEGER NOT NULL DEFAULT 0
        );",
    )?;

    let default_cfg = ServerConfig::default();
    let enabled_json = serde_json::to_string(&default_cfg.enabled_platforms)?;
    tx.execute(
        "INSERT OR IGNORE INTO server_config
            (id, window_start_eet, window_end_eet, global_paused, enabled_platforms_json)
         VALUES (1, ?1, ?2, ?3, ?4)",
        params![
            default_cfg.window_start_eet,
            default_cfg.window_end_eet,
            default_cfg.global_paused as i64,
            enabled_json
        ],
    )?;

    for platform in Platform::ALL {
        tx.execute(
            "INSERT OR IGNORE INTO platform_health (platform, status) VALUES (?1, ?2)",
            params![platform.as_str(), HealthStatus::Idle.as_str()],
        )?;
    }

    tx.pragma_update(None, "user_version", 1_i64)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn update_job_detail_conn(
    tx: &Connection,
    platform: Platform,
    external_id: &str,
    incoming: Option<&JobDetailData>,
    meta: &DetailFetchMeta,
) -> Result<Option<ServerJob>, StorageError> {
    let Some(mut current) = get_server_job_conn(tx, platform, external_id)? else {
        return Ok(None);
    };

    if let Some(detail) = incoming {
        merge_detail_non_destructive(&mut current.job, detail.clone());
    }
    let detail_fetched_at = if meta.status == DetailFetchStatus::Ready {
        meta.fetched_at.map(truncate_utc_secs)
    } else {
        current.detail_fetched_at
    };
    let detail_last_attempt_at = meta
        .last_attempt_at
        .map(truncate_utc_secs)
        .or(current.detail_last_attempt_at);
    let detail_error = if meta.status == DetailFetchStatus::Ready {
        None
    } else {
        meta.error.clone()
    };
    let skills_json = serde_json::to_string(&current.job.skills)?;

    tx.prepare_cached(
        "UPDATE jobs SET
            description = ?1, budget_min = ?2, budget_max = ?3, currency = ?4,
            budget_raw = ?5, category = ?6, skills_json = ?7, offers_count = ?8,
            project_type = ?9, renew_every = ?10, renew_raw = ?11,
            duration_raw = ?12, duration_days = ?13, project_status = ?14,
            client_metrics_json = ?15, posted_at = ?16, posted_raw = ?17,
            detail_status = ?18, detail_fetched_at = ?19,
            detail_last_attempt_at = ?20, detail_error = ?21,
            attachments_json = ?22, last_activity_at = ?23,
            offers_count_is_lower_bound = ?24,
            agreed_price = ?25, agreed_duration_days = ?26, views_count = ?27,
            work_started_at = ?28, completed_at = ?29, category_id = ?30
         WHERE platform = ?31 AND external_id = ?32",
    )?
    .execute(params![
        current.job.description,
        current.job.budget_min,
        current.job.budget_max,
        current.job.currency,
        current.job.budget_raw,
        current.job.category,
        skills_json,
        current.job.offers_count.map(i64::from),
        current.job.project_type.map(ProjectType::as_str),
        current.job.renew_every.map(RenewalPeriod::as_str),
        current.job.renew_raw,
        current.job.duration_raw,
        current.job.duration_days.map(i64::from),
        current.job.project_status.map(ProjectStatus::as_str),
        current.job.client_metrics_json,
        fmt_dt(current.job.posted_at),
        current.job.posted_raw,
        meta.status.as_str(),
        fmt_dt(detail_fetched_at),
        fmt_dt(detail_last_attempt_at),
        detail_error,
        current.job.attachments_json,
        fmt_dt(current.job.last_activity_at.map(truncate_utc_secs)),
        current.job.offers_count_is_lower_bound as i64,
        current.job.agreed_price,
        current.job.agreed_duration_days.map(i64::from),
        current.job.views_count.map(i64::from),
        fmt_dt(current.job.work_started_at.map(truncate_utc_secs)),
        fmt_dt(current.job.completed_at.map(truncate_utc_secs)),
        current.job.category_id.map(i64::from),
        platform.as_str(),
        external_id,
    ])?;

    current.detail_status = meta.status;
    current.detail_fetched_at = detail_fetched_at;
    current.detail_last_attempt_at = detail_last_attempt_at;
    current.detail_error = detail_error;
    Ok(Some(current))
}
