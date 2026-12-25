use crate::{StorageError, ensure_column, fmt_dt, open_wal_connection, parse_dt};
use chrono::{DateTime, Utc};
use radar_core::{
    HealthStatus, Platform, PlatformHealth, ProjectStatus, ProjectType, RenewalPeriod, ScrapedJob,
    ScraperStore, ServerConfig, ServerHealthSnapshot, ServerJob, format_utc_secs,
    truncate_utc_secs,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Server-side SQLite (WAL mode) repository storing raw scraped jobs with monotonic `seq_id`,
/// server schedule/pause configuration, and per-platform scraper health telemetry.
#[derive(Clone)]
pub struct ServerStore {
    conn: Arc<Mutex<Connection>>,
}

impl ServerStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let conn = open_wal_connection(path.as_ref())?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self, StorageError> {
        migrate_server_store(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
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
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let skills_json = serde_json::to_string(&job.skills)?;
        let mut persisted_job = job.clone();
        persisted_job.posted_at = job.posted_at.map(truncate_utc_secs);
        persisted_job.scraped_at = truncate_utc_secs(job.scraped_at);
        let changed = conn.execute(
            "INSERT OR IGNORE INTO jobs (
                platform, external_id, title, description, url,
                budget_min, budget_max, currency, budget_raw, category, skills_json,
                offers_count, project_type, renew_every, renew_raw,
                duration_raw, duration_days, project_status, client_metrics_json,
                posted_at, posted_raw, scraped_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15,
                ?16, ?17, ?18, ?19,
                ?20, ?21, ?22
             )",
            params![
                persisted_job.platform.as_str(),
                persisted_job.external_id,
                persisted_job.title,
                persisted_job.description,
                persisted_job.url,
                persisted_job.budget_min,
                persisted_job.budget_max,
                persisted_job.currency,
                persisted_job.budget_raw,
                persisted_job.category,
                skills_json,
                persisted_job.offers_count.map(i64::from),
                persisted_job.project_type.map(ProjectType::as_str),
                persisted_job.renew_every.map(RenewalPeriod::as_str),
                persisted_job.renew_raw,
                persisted_job.duration_raw,
                persisted_job.duration_days.map(i64::from),
                persisted_job.project_status.map(ProjectStatus::as_str),
                persisted_job.client_metrics_json,
                fmt_dt(persisted_job.posted_at),
                persisted_job.posted_raw,
                format_utc_secs(persisted_job.scraped_at),
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let seq_id = conn.last_insert_rowid();
        Ok(Some(ServerJob {
            seq_id,
            job: persisted_job,
        }))
    }

    /// Returns ordered jobs with `seq_id > since_seq`, capped at `limit`.
    pub fn jobs_since(&self, since_seq: i64, limit: usize) -> Result<Vec<ServerJob>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let cap = limit.clamp(1, 500) as i64;
        let mut stmt = conn.prepare_cached(
            "SELECT seq_id, platform, external_id, title, description, url,
                    budget_min, budget_max, currency, budget_raw, category, skills_json,
                    offers_count, project_type, renew_every, renew_raw,
                    duration_raw, duration_days, project_status, client_metrics_json,
                    posted_at, posted_raw, scraped_at
             FROM jobs
             WHERE seq_id > ?1
             ORDER BY seq_id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![since_seq, cap], row_to_server_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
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
        let cap = limit.clamp(1, 500) as i64;
        let mut stmt = conn.prepare_cached(
            "SELECT seq_id, platform, external_id, title, description, url,
                    budget_min, budget_max, currency, budget_raw, category, skills_json,
                    offers_count, project_type, renew_every, renew_raw,
                    duration_raw, duration_days, project_status, client_metrics_json,
                    posted_at, posted_raw, scraped_at
             FROM jobs
             WHERE seq_id > ?1
             ORDER BY seq_id ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![since_seq, cap], row_to_server_job)?
            .collect::<Result<Vec<_>, _>>()?;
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

    pub fn get_platform_health(&self, platform: Platform) -> Result<PlatformHealth, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT platform, status, last_check_at, last_success_at, last_http_status,
                    consecutive_http_failures, consecutive_zero_parses, backoff_until,
                    last_etag, last_modified, last_error, total_inserted
             FROM platform_health WHERE platform = ?1",
        )?;
        let health = stmt
            .query_row(params![platform.as_str()], row_to_health)
            .optional()?;
        Ok(health.unwrap_or_else(|| PlatformHealth::new(platform)))
    }

    pub fn list_platform_health(&self) -> Result<Vec<PlatformHealth>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        list_platform_health_conn(&conn)
    }

    pub fn save_platform_health(&self, h: &PlatformHealth) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_health (
                platform, status, last_check_at, last_success_at, last_http_status,
                consecutive_http_failures, consecutive_zero_parses, backoff_until,
                last_etag, last_modified, last_error, total_inserted
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(platform) DO UPDATE SET
                status = excluded.status,
                last_check_at = excluded.last_check_at,
                last_success_at = excluded.last_success_at,
                last_http_status = excluded.last_http_status,
                consecutive_http_failures = excluded.consecutive_http_failures,
                consecutive_zero_parses = excluded.consecutive_zero_parses,
                backoff_until = excluded.backoff_until,
                last_etag = excluded.last_etag,
                last_modified = excluded.last_modified,
                last_error = excluded.last_error,
                total_inserted = excluded.total_inserted",
            params![
                h.platform.as_str(),
                h.status.as_str(),
                fmt_dt(h.last_check_at),
                fmt_dt(h.last_success_at),
                h.last_http_status.map(i64::from),
                i64::from(h.consecutive_http_failures),
                i64::from(h.consecutive_zero_parses),
                fmt_dt(h.backoff_until),
                h.last_etag,
                h.last_modified,
                h.last_error,
                h.total_inserted as i64,
            ],
        )?;
        Ok(())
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

fn get_config_conn(conn: &Connection) -> Result<ServerConfig, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT window_start_eet, window_end_eet, global_paused, enabled_platforms_json
         FROM server_config WHERE id = 1",
    )?;
    stmt.query_row([], |r| {
        let start: String = r.get(0)?;
        let end: String = r.get(1)?;
        let paused: i64 = r.get(2)?;
        let enabled_json: String = r.get(3)?;
        let enabled_platforms: Vec<Platform> =
            serde_json::from_str(&enabled_json).unwrap_or_else(|_| Platform::ALL.to_vec());
        Ok(ServerConfig {
            window_start_eet: start,
            window_end_eet: end,
            global_paused: paused != 0,
            enabled_platforms,
        })
    })
    .map_err(StorageError::from)
}

fn list_platform_health_conn(conn: &Connection) -> Result<Vec<PlatformHealth>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT platform, status, last_check_at, last_success_at, last_http_status,
                consecutive_http_failures, consecutive_zero_parses, backoff_until,
                last_etag, last_modified, last_error, total_inserted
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

fn row_to_server_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<ServerJob> {
    let platform_str: String = r.get(1)?;
    let platform = Platform::from_str(&platform_str).unwrap_or(Platform::Mostaql);
    let skills_json: String = r.get(11)?;
    let skills: Vec<String> = serde_json::from_str(&skills_json).unwrap_or_default();
    let offers: Option<i64> = r.get(12)?;
    let project_type_raw: Option<String> = r.get(13)?;
    let renew_every_raw: Option<String> = r.get(14)?;
    let duration_days_raw: Option<i64> = r.get(17)?;
    let project_status_raw: Option<String> = r.get(18)?;
    let scraped_raw: String = r.get(22)?;
    let scraped_at = parse_dt(Some(scraped_raw)).unwrap_or_else(Utc::now);

    Ok(ServerJob {
        seq_id: r.get(0)?,
        job: ScrapedJob {
            platform,
            external_id: r.get(2)?,
            title: r.get(3)?,
            description: r.get(4)?,
            url: r.get(5)?,
            budget_min: r.get(6)?,
            budget_max: r.get(7)?,
            currency: r.get(8)?,
            budget_raw: r.get(9)?,
            category: r.get(10)?,
            skills,
            offers_count: offers.and_then(|n| u32::try_from(n).ok()),
            project_type: project_type_raw.and_then(|s| ProjectType::from_str(&s).ok()),
            renew_every: renew_every_raw.and_then(|s| RenewalPeriod::from_str(&s).ok()),
            renew_raw: r.get(15)?,
            duration_raw: r.get(16)?,
            duration_days: duration_days_raw.and_then(|n| u32::try_from(n).ok()),
            project_status: project_status_raw.and_then(|s| ProjectStatus::from_str(&s).ok()),
            client_metrics_json: r.get(19)?,
            posted_at: parse_dt(r.get(20)?),
            posted_raw: r.get(21)?,
            scraped_at,
        },
    })
}

fn row_to_health(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlatformHealth> {
    let platform_str: String = r.get(0)?;
    let status_str: String = r.get(1)?;
    let http_status: Option<i64> = r.get(4)?;
    let failures: i64 = r.get(5)?;
    let zeros: i64 = r.get(6)?;
    let inserted: i64 = r.get(11)?;

    Ok(PlatformHealth {
        platform: Platform::from_str(&platform_str).unwrap_or(Platform::Mostaql),
        status: HealthStatus::from_str(&status_str).unwrap_or(HealthStatus::Idle),
        last_check_at: parse_dt(r.get(2)?),
        last_success_at: parse_dt(r.get(3)?),
        last_http_status: http_status.and_then(|s| u16::try_from(s).ok()),
        consecutive_http_failures: u32::try_from(failures.max(0)).unwrap_or(0),
        consecutive_zero_parses: u32::try_from(zeros.max(0)).unwrap_or(0),
        backoff_until: parse_dt(r.get(7)?),
        last_etag: r.get(8)?,
        last_modified: r.get(9)?,
        last_error: r.get(10)?,
        total_inserted: inserted.max(0) as u64,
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
    Ok(())
}

/// Additive transactional migration `v1 -> v2` (#24, #18 Part 1, ADR 0001 Shared Contract #3).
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
