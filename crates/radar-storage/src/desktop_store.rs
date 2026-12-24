use crate::{StorageError, fmt_dt, open_wal_connection, parse_dt};
use chrono::Utc;
use radar_core::{
    CompiledProfile, DesktopJob, FilterProfile, HealthStatus, JobCategory, JobSource, KeywordMode,
    LocalFallbackEntry, NotificationState, Platform, PlatformHealth, QuietHoursConfig, ScrapedJob,
    ThemeMode, evaluate_compiled_profiles,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Desktop-owned per-platform preferences, kept separate from Local IP fallback and server config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformPreference {
    pub platform: Platform,
    pub enabled: bool,
    pub alerts_muted: bool,
}

/// Persistent synchronization metadata on the desktop client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState {
    pub server_base_url: String,
    pub last_synced_seq_id: i64,
    pub alerts_paused: bool,
    pub sidebar_collapsed: bool,
    pub theme_mode: ThemeMode,
}

/// Inbox query filter used by the desktop UI and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobListFilter {
    #[default]
    Inbox,
    Unread,
    Bookmarked,
    Proposals,
    /// All non-hidden jobs (matched and unmatched).
    AllVisible,
    /// Every stored row including soft-hidden jobs (dry-run & storage checks).
    All,
}

/// Local desktop SQLite (WAL mode) repository mirroring synced/fallback jobs,
/// filter profiles, quiet hours, local fallback config, AND reserved v2 schema tables:
/// `past_proposals`, `default_templates`, `system_prompts`, `drafts`.
#[derive(Clone)]
pub struct DesktopStore {
    conn: Arc<Mutex<Connection>>,
}

impl DesktopStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let conn = open_wal_connection(path.as_ref())?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, StorageError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS jobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                server_seq_id INTEGER,
                source TEXT NOT NULL,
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
                is_read INTEGER NOT NULL DEFAULT 0,
                is_bookmarked INTEGER NOT NULL DEFAULT 0,
                is_applied INTEGER NOT NULL DEFAULT 0,
                is_hidden INTEGER NOT NULL DEFAULT 0,
                is_matched INTEGER NOT NULL DEFAULT 0,
                matched_profile_ids_json TEXT NOT NULL DEFAULT '[]',
                notification_state TEXT NOT NULL DEFAULT 'not_matched',
                UNIQUE(platform, external_id)
            );
            CREATE INDEX IF NOT EXISTS idx_desktop_jobs_seq
                ON jobs(server_seq_id);

            CREATE TABLE IF NOT EXISTS sync_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                server_base_url TEXT NOT NULL DEFAULT 'http://100.64.0.1:8787',
                last_synced_seq_id INTEGER NOT NULL DEFAULT 0,
                alerts_paused INTEGER NOT NULL DEFAULT 0,
                sidebar_collapsed INTEGER NOT NULL DEFAULT 0,
                theme_mode TEXT NOT NULL DEFAULT 'auto'
            );

            CREATE TABLE IF NOT EXISTS filter_profiles (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                platforms_json TEXT NOT NULL,
                categories_json TEXT NOT NULL DEFAULT '[]',
                allow_missing_category INTEGER NOT NULL DEFAULT 0,
                include_keywords_json TEXT NOT NULL,
                include_mode TEXT NOT NULL DEFAULT 'any',
                exclude_keywords_json TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                min_budget REAL,
                max_budget REAL,
                allow_missing_budget INTEGER NOT NULL DEFAULT 1,
                max_offers INTEGER
            );

            CREATE TABLE IF NOT EXISTS quiet_hours_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                enabled INTEGER NOT NULL DEFAULT 1,
                start_eet TEXT NOT NULL DEFAULT '23:00',
                end_eet TEXT NOT NULL DEFAULT '07:00'
            );

            CREATE TABLE IF NOT EXISTS local_fallback_config (
                platform TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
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
            );

            CREATE TABLE IF NOT EXISTS platform_preferences (
                platform TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 1,
                alerts_muted INTEGER NOT NULL DEFAULT 0
            );

            -- Reserved v2 tables (created in v1 migrations; no v2 UI or Gemini calls yet)
            CREATE TABLE IF NOT EXISTS past_proposals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                platform TEXT NOT NULL,
                external_job_id TEXT,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                outcome TEXT,
                bid_amount REAL,
                currency TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS default_templates (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                category TEXT,
                body TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS system_prompts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                prompt_text TEXT NOT NULL,
                is_default INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS drafts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                job_id INTEGER REFERENCES jobs(id) ON DELETE SET NULL,
                platform TEXT NOT NULL,
                external_job_id TEXT,
                system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
                template_id INTEGER REFERENCES default_templates(id) ON DELETE SET NULL,
                draft_text TEXT NOT NULL,
                model_name TEXT,
                status TEXT NOT NULL DEFAULT 'draft',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;

        let job_cols = {
            let mut stmt = conn.prepare("PRAGMA table_info(jobs)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let has_is_read = job_cols.iter().any(|name| name == "is_read");
        let has_legacy_triage = job_cols.iter().any(|name| name == "triage_status");
        if !has_is_read {
            conn.execute_batch(
                "ALTER TABLE jobs ADD COLUMN is_read INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN is_bookmarked INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN is_applied INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN is_hidden INTEGER NOT NULL DEFAULT 0;",
            )?;
            if has_legacy_triage {
                conn.execute_batch(
                    "UPDATE jobs SET
                        is_read = CASE WHEN triage_status = 'unread' THEN 0 ELSE 1 END,
                        is_bookmarked = CASE WHEN triage_status = 'saved' THEN 1 ELSE 0 END,
                        is_applied = CASE WHEN triage_status = 'applied' THEN 1 ELSE 0 END,
                        is_hidden = CASE WHEN triage_status = 'dismissed' THEN 1 ELSE 0 END;",
                )?;
            }
        }
        // Match `list_jobs`'s `ORDER BY id DESC` so SQLite avoids a filesort on large archives.
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_desktop_jobs_flags;
             CREATE INDEX IF NOT EXISTS idx_desktop_jobs_flags_id
                ON jobs(is_hidden, is_matched, is_read, is_bookmarked, is_applied, id DESC);",
        )?;

        let sync_cols = {
            let mut stmt = conn.prepare("PRAGMA table_info(sync_state)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if !sync_cols.iter().any(|name| name == "sidebar_collapsed") {
            conn.execute(
                "ALTER TABLE sync_state ADD COLUMN sidebar_collapsed INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !sync_cols.iter().any(|name| name == "theme_mode") {
            conn.execute(
                "ALTER TABLE sync_state ADD COLUMN theme_mode TEXT NOT NULL DEFAULT 'auto'",
                [],
            )?;
        }

        let filter_cols = {
            let mut stmt = conn.prepare("PRAGMA table_info(filter_profiles)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if !filter_cols.iter().any(|name| name == "categories_json") {
            conn.execute(
                "ALTER TABLE filter_profiles ADD COLUMN categories_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        if !filter_cols
            .iter()
            .any(|name| name == "allow_missing_category")
        {
            conn.execute(
                "ALTER TABLE filter_profiles ADD COLUMN allow_missing_category INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        conn.execute(
            "INSERT OR IGNORE INTO sync_state (id, server_base_url, last_synced_seq_id, alerts_paused, sidebar_collapsed, theme_mode)
             VALUES (1, 'http://100.64.0.1:8787', 0, 0, 0, 'auto')",
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO quiet_hours_config (id, enabled, start_eet, end_eet)
             VALUES (1, 1, '23:00', '07:00')",
            [],
        )?;
        for platform in Platform::ALL {
            conn.execute(
                "INSERT OR IGNORE INTO local_fallback_config (platform, enabled, status)
                 VALUES (?1, 0, ?2)",
                params![platform.as_str(), HealthStatus::Idle.as_str()],
            )?;
            // Seed desktop-owned enabled flags strictly to 1 without reading server_config.
            conn.execute(
                "INSERT OR IGNORE INTO platform_preferences (platform, enabled, alerts_muted)
                 VALUES (?1, 1, 0)",
                params![platform.as_str()],
            )?;
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |r| r.get(0))?;
        Ok(mode)
    }

    pub fn table_names(&self) -> Result<Vec<String>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }

    pub fn has_job(&self, platform: Platform, external_id: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT 1 FROM jobs WHERE platform = ?1 AND external_id = ?2 LIMIT 1",
        )?;
        let found: Option<i64> = stmt
            .query_row(params![platform.as_str(), external_id], |r| r.get(0))
            .optional()?;
        Ok(found.is_some())
    }

    /// Inserts an unseen incoming job and advances `last_synced_seq_id` when `server_seq_id` is present.
    /// Returns `Ok(Some(DesktopJob))` if inserted, or `Ok(None)` if duplicate `(platform, external_id)`
    /// (still advancing `last_synced_seq_id` so overlap from SSE reconnect is not re-fetched).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_incoming_job(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        matched_profile_ids: &[i64],
        notification_state: NotificationState,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        if let Some(seq_id) = server_seq_id {
            tx.execute(
                "UPDATE sync_state SET last_synced_seq_id = MAX(last_synced_seq_id, ?1) WHERE id = 1",
                params![seq_id],
            )?;
        }

        let skills_json = serde_json::to_string(&job.skills)?;
        let matched_json = serde_json::to_string(matched_profile_ids)?;
        let is_matched = !matched_profile_ids.is_empty();

        let changed = tx.execute(
            "INSERT OR IGNORE INTO jobs (
                server_seq_id, source, platform, external_id, title, description, url,
                budget_min, budget_max, currency, category, skills_json,
                offers_count, posted_at, posted_raw, scraped_at,
                is_read, is_bookmarked, is_applied, is_hidden,
                is_matched, matched_profile_ids_json, notification_state
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 0, 0, 0, 0, ?17, ?18, ?19)",
            params![
                server_seq_id,
                source.as_str(),
                job.platform.as_str(),
                job.external_id,
                job.title,
                job.description,
                job.url,
                job.budget_min,
                job.budget_max,
                job.currency,
                job.category,
                skills_json,
                job.offers_count.map(i64::from),
                fmt_dt(job.posted_at),
                job.posted_raw,
                job.scraped_at.to_rfc3339(),
                is_matched as i64,
                matched_json,
                notification_state.as_str(),
            ],
        )?;

        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }

        let id = tx.last_insert_rowid();
        tx.commit()?;

        Ok(Some(DesktopJob {
            id,
            server_seq_id,
            source,
            job: job.clone(),
            is_read: false,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched,
            matched_profile_ids: matched_profile_ids.to_vec(),
            notification_state,
        }))
    }

    pub fn list_jobs(
        &self,
        filter: JobListFilter,
        platform_filter: Option<Platform>,
        limit: usize,
    ) -> Result<Vec<DesktopJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut clauses = Vec::new();
        let mut bind_params: Vec<rusqlite::types::Value> = Vec::new();

        let has_active_filters = has_active_filter_profiles_conn(&conn)?;
        match filter {
            JobListFilter::Inbox => {
                if has_active_filters {
                    clauses.push("is_hidden = 0 AND is_matched = 1".to_string());
                } else {
                    clauses.push("is_hidden = 0".to_string());
                }
            }
            JobListFilter::Unread => {
                if has_active_filters {
                    clauses.push("is_hidden = 0 AND is_matched = 1 AND is_read = 0".to_string());
                } else {
                    clauses.push("is_hidden = 0 AND is_read = 0".to_string());
                }
            }
            JobListFilter::Bookmarked => {
                clauses.push("is_hidden = 0 AND is_bookmarked = 1".to_string())
            }
            JobListFilter::Proposals => {
                clauses.push("is_hidden = 0 AND is_applied = 1".to_string())
            }
            JobListFilter::AllVisible => clauses.push("is_hidden = 0".to_string()),
            JobListFilter::All => {}
        }
        if let Some(p) = platform_filter {
            clauses.push("platform = ?".to_string());
            bind_params.push(rusqlite::types::Value::Text(p.as_str().to_string()));
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        bind_params.push(rusqlite::types::Value::Integer(limit.clamp(1, 2000) as i64));

        let sql = format!(
            "SELECT id, server_seq_id, source, platform, external_id, title, description, url,
                    budget_min, budget_max, currency, category, skills_json,
                    offers_count, posted_at, posted_raw, scraped_at,
                    is_read, is_bookmarked, is_applied, is_hidden,
                    is_matched, matched_profile_ids_json, notification_state
             FROM jobs
             {where_sql}
             ORDER BY id DESC
             LIMIT ?"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_params), row_to_desktop_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_job_by_composite_key(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT id, server_seq_id, source, platform, external_id, title, description, url,
                    budget_min, budget_max, currency, category, skills_json,
                    offers_count, posted_at, posted_raw, scraped_at,
                    is_read, is_bookmarked, is_applied, is_hidden,
                    is_matched, matched_profile_ids_json, notification_state
             FROM jobs WHERE platform = ?1 AND external_id = ?2",
            params![platform.as_str(), external_id],
            row_to_desktop_job,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn all_jobs_for_dry_run(&self) -> Result<Vec<ScrapedJob>, StorageError> {
        let jobs = self.list_jobs(JobListFilter::AllVisible, None, 2000)?;
        Ok(jobs.into_iter().map(|d| d.job).collect())
    }

    pub fn set_job_read(&self, job_id: i64, read: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_read = ?1 WHERE id = ?2",
            params![read as i64, job_id],
        )?;
        Ok(())
    }

    pub fn set_job_bookmarked(&self, job_id: i64, bookmarked: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_bookmarked = ?1 WHERE id = ?2",
            params![bookmarked as i64, job_id],
        )?;
        Ok(())
    }

    pub fn set_job_applied(&self, job_id: i64, applied: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_applied = ?1 WHERE id = ?2",
            params![applied as i64, job_id],
        )?;
        Ok(())
    }

    pub fn set_job_hidden(&self, job_id: i64, hidden: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_hidden = ?1 WHERE id = ?2",
            params![hidden as i64, job_id],
        )?;
        Ok(())
    }

    /// Updates `notification_state` for a single job row without touching `is_read`,
    /// `is_matched`, or user triage flags.
    pub fn set_notification_state(
        &self,
        job_id: i64,
        state: NotificationState,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET notification_state = ?1 WHERE id = ?2",
            params![state.as_str(), job_id],
        )?;
        Ok(())
    }

    /// Updates `notification_state` for a batch of job rows atomically without touching
    /// `is_read`, `is_matched`, or user triage flags.
    pub fn set_notification_state_batch(
        &self,
        job_ids: &[i64],
        state: NotificationState,
    ) -> Result<usize, StorageError> {
        if job_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let mut updated = 0usize;
        {
            let mut stmt = tx.prepare("UPDATE jobs SET notification_state = ?1 WHERE id = ?2")?;
            let state_str = state.as_str();
            for id in job_ids {
                updated += stmt.execute(params![state_str, id])?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Returns `true` when at least one enabled Filter Profile exists locally.
    pub fn has_active_filter_profiles(&self) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        has_active_filter_profiles_conn(&conn)
    }

    /// Re-evaluates `is_matched` and `matched_profile_ids_json` for every stored job against
    /// currently enabled Filter Profiles without mutating `notification_state` or user flags.
    pub fn reevaluate_all_jobs(&self) -> Result<usize, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let updated = reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Count of visible unread jobs using Inbox rules: matched unread jobs when at least one
    /// active Filter Profile exists, otherwise all visible unread jobs.
    /// Fetches filter profiles, sync state, and quiet hours under a single DB lock for job ingestion.
    pub fn get_ingestion_context(
        &self,
    ) -> Result<(Vec<FilterProfile>, SyncState, QuietHoursConfig), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let profiles = list_filter_profiles_conn(&conn)?;
        let sync = get_sync_state_conn(&conn)?;
        let quiet = get_quiet_hours_conn(&conn)?;
        Ok((profiles, sync, quiet))
    }

    pub fn unread_inbox_count(&self) -> Result<u32, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sql = if has_active_filter_profiles_conn(&conn)? {
            "SELECT COUNT(*) FROM jobs WHERE is_hidden = 0 AND is_matched = 1 AND is_read = 0"
        } else {
            "SELECT COUNT(*) FROM jobs WHERE is_hidden = 0 AND is_read = 0"
        };
        let mut stmt = conn.prepare_cached(sql)?;
        let count: i64 = stmt.query_row([], |r| r.get(0))?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
    }

    pub fn get_sync_state(&self) -> Result<SyncState, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_sync_state_conn(&conn)
    }

    pub fn set_theme_mode(&self, mode: ThemeMode) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET theme_mode = ?1 WHERE id = 1",
            params![mode.as_str()],
        )?;
        Ok(())
    }

    pub fn set_server_base_url(&self, url: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET server_base_url = ?1 WHERE id = 1",
            params![url.trim_end_matches('/')],
        )?;
        Ok(())
    }

    pub fn set_alerts_paused(&self, paused: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET alerts_paused = ?1 WHERE id = 1",
            params![paused as i64],
        )?;
        Ok(())
    }

    pub fn set_sidebar_collapsed(&self, collapsed: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET sidebar_collapsed = ?1 WHERE id = 1",
            params![collapsed as i64],
        )?;
        Ok(())
    }

    /// Advances `last_synced_seq_id` monotonically without inserting a job row
    /// (used when dropping incoming jobs for disabled platforms).
    pub fn advance_last_synced_seq_id(&self, seq_id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET last_synced_seq_id = MAX(last_synced_seq_id, ?1) WHERE id = 1",
            params![seq_id],
        )?;
        Ok(())
    }

    /// Lists desktop-owned preferences for all four platforms in canonical order.
    pub fn list_platform_preferences(&self) -> Result<Vec<PlatformPreference>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn
            .prepare_cached("SELECT platform, enabled, alerts_muted FROM platform_preferences")?;
        let stored = stmt
            .query_map([], |r| {
                let raw: String = r.get(0)?;
                let platform = Platform::from_str(&raw).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, err)),
                    )
                })?;
                Ok(PlatformPreference {
                    platform,
                    enabled: r.get::<_, i64>(1)? != 0,
                    alerts_muted: r.get::<_, i64>(2)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(Platform::ALL.len());
        for platform in Platform::ALL {
            if let Some(pref) = stored.iter().find(|p| p.platform == platform).copied() {
                out.push(pref);
            } else {
                out.push(PlatformPreference {
                    platform,
                    enabled: true,
                    alerts_muted: false,
                });
            }
        }
        Ok(out)
    }

    /// Returns whether `platform` is enabled on desktop (defaults to `true` if row is absent).
    pub fn is_platform_enabled(&self, platform: Platform) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt =
            conn.prepare_cached("SELECT enabled FROM platform_preferences WHERE platform = ?1")?;
        let val: Option<i64> = stmt
            .query_row(params![platform.as_str()], |r| r.get(0))
            .optional()?;
        Ok(val.is_none_or(|v| v != 0))
    }

    /// Persists the desktop-owned `enabled` flag for `platform` without modifying Local IP,
    /// `alerts_muted`, `jobs`, or `filter_profiles`.
    pub fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_preferences (platform, enabled, alerts_muted)
             VALUES (?1, ?2, 0)
             ON CONFLICT(platform) DO UPDATE SET enabled = excluded.enabled",
            params![platform.as_str(), enabled as i64],
        )?;
        Ok(())
    }

    pub fn list_filter_profiles(&self) -> Result<Vec<FilterProfile>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        list_filter_profiles_conn(&conn)
    }

    pub fn create_filter_profile(&self, p: &FilterProfile) -> Result<FilterProfile, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO filter_profiles (
                name, enabled, platforms_json, categories_json, allow_missing_category,
                include_keywords_json, include_mode, exclude_keywords_json, tags_json,
                min_budget, max_budget, allow_missing_budget, max_offers
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                p.name,
                p.enabled as i64,
                serde_json::to_string(&p.platforms)?,
                serde_json::to_string(&p.categories)?,
                p.allow_missing_category as i64,
                serde_json::to_string(&p.include_keywords)?,
                p.include_mode.as_str(),
                serde_json::to_string(&p.exclude_keywords)?,
                serde_json::to_string(&p.tags)?,
                p.min_budget,
                p.max_budget,
                p.allow_missing_budget as i64,
                p.max_offers.map(i64::from),
            ],
        )?;
        let mut saved = p.clone();
        saved.id = tx.last_insert_rowid();
        reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn update_filter_profile(&self, p: &FilterProfile) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE filter_profiles SET
                name = ?1, enabled = ?2, platforms_json = ?3, categories_json = ?4,
                allow_missing_category = ?5, include_keywords_json = ?6, include_mode = ?7,
                exclude_keywords_json = ?8, tags_json = ?9, min_budget = ?10, max_budget = ?11,
                allow_missing_budget = ?12, max_offers = ?13
             WHERE id = ?14",
            params![
                p.name,
                p.enabled as i64,
                serde_json::to_string(&p.platforms)?,
                serde_json::to_string(&p.categories)?,
                p.allow_missing_category as i64,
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
        reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_filter_profile(&self, id: i64) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM filter_profiles WHERE id = ?1", params![id])?;
        reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_quiet_hours(&self) -> Result<QuietHoursConfig, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_quiet_hours_conn(&conn)
    }

    pub fn update_quiet_hours(&self, cfg: &QuietHoursConfig) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE quiet_hours_config SET enabled = ?1, start_eet = ?2, end_eet = ?3 WHERE id = 1",
            params![cfg.enabled as i64, cfg.start_eet, cfg.end_eet],
        )?;
        Ok(())
    }

    pub fn list_local_fallback(&self) -> Result<Vec<LocalFallbackEntry>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT platform, enabled, status, last_check_at, last_success_at,
                    last_http_status, consecutive_http_failures, consecutive_zero_parses,
                    backoff_until, last_etag, last_modified, last_error, total_inserted
             FROM local_fallback_config",
        )?;
        let stored = stmt
            .query_map([], row_to_local_fallback)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(Platform::ALL.len());
        for platform in Platform::ALL {
            if let Some(entry) = stored.iter().find(|e| e.platform == platform).cloned() {
                out.push(entry);
            } else {
                out.push(LocalFallbackEntry {
                    platform,
                    enabled: false,
                    health: PlatformHealth::new(platform),
                });
            }
        }
        Ok(out)
    }

    pub fn set_local_fallback(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE local_fallback_config SET enabled = ?1 WHERE platform = ?2",
            params![enabled as i64, platform.as_str()],
        )?;
        Ok(())
    }

    pub fn save_local_fallback_health(&self, h: &PlatformHealth) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE local_fallback_config SET
                status = ?1, last_check_at = ?2, last_success_at = ?3,
                last_http_status = ?4, consecutive_http_failures = ?5,
                consecutive_zero_parses = ?6, backoff_until = ?7,
                last_etag = ?8, last_modified = ?9, last_error = ?10, total_inserted = ?11
             WHERE platform = ?12",
            params![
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
                h.platform.as_str(),
            ],
        )?;
        Ok(())
    }
}

fn get_sync_state_conn(conn: &Connection) -> Result<SyncState, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT server_base_url, last_synced_seq_id, alerts_paused, sidebar_collapsed, theme_mode FROM sync_state WHERE id = 1",
    )?;
    stmt.query_row([], |r| {
        let theme_raw: String = r.get(4)?;
        Ok(SyncState {
            server_base_url: r.get(0)?,
            last_synced_seq_id: r.get(1)?,
            alerts_paused: r.get::<_, i64>(2)? != 0,
            sidebar_collapsed: r.get::<_, i64>(3)? != 0,
            theme_mode: ThemeMode::from_str(&theme_raw).unwrap_or(ThemeMode::Auto),
        })
    })
    .map_err(StorageError::from)
}

fn get_quiet_hours_conn(conn: &Connection) -> Result<QuietHoursConfig, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT enabled, start_eet, end_eet FROM quiet_hours_config WHERE id = 1",
    )?;
    stmt.query_row([], |r| {
        Ok(QuietHoursConfig {
            enabled: r.get::<_, i64>(0)? != 0,
            start_eet: r.get(1)?,
            end_eet: r.get(2)?,
        })
    })
    .map_err(StorageError::from)
}

fn list_filter_profiles_conn(conn: &Connection) -> Result<Vec<FilterProfile>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, enabled, platforms_json, categories_json, allow_missing_category,
                include_keywords_json, include_mode, exclude_keywords_json, tags_json,
                min_budget, max_budget, allow_missing_budget, max_offers
         FROM filter_profiles ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], row_to_filter_profile)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn has_active_filter_profiles_conn(conn: &Connection) -> Result<bool, StorageError> {
    let mut stmt =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM filter_profiles WHERE enabled = 1)")?;
    let exists: i64 = stmt.query_row([], |r| r.get(0))?;
    Ok(exists != 0)
}

fn reevaluate_all_jobs_conn(conn: &Connection) -> Result<usize, StorageError> {
    let compiled_profiles: Vec<CompiledProfile> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, enabled, platforms_json, categories_json, allow_missing_category,
                    include_keywords_json, include_mode, exclude_keywords_json, tags_json,
                    min_budget, max_budget, allow_missing_budget, max_offers
             FROM filter_profiles WHERE enabled = 1 ORDER BY id ASC",
        )?;
        stmt.query_map([], row_to_filter_profile)?
            .map(|res| res.map(|p| CompiledProfile::compile(&p)))
            .collect::<Result<Vec<_>, _>>()?
    };

    // Collect only changed `(id, is_matched, matched_ids)` diffs while streaming rows so
    // full historical descriptions are never held simultaneously in RAM.
    let mut pending_updates: Vec<(i64, bool, Vec<i64>)> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT id, platform, title, description, budget_min, budget_max, currency, category,
                    skills_json, offers_count, is_matched, matched_profile_ids_json
             FROM jobs",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let platform_str: String = r.get(1)?;
            let skills_json: String = r.get(8)?;
            let offers: Option<i64> = r.get(9)?;
            let was_matched = r.get::<_, i64>(10)? != 0;
            let matched_json: String = r.get(11)?;
            let prev_ids: Vec<i64> = serde_json::from_str(&matched_json).unwrap_or_default();

            let job = ScrapedJob {
                platform: Platform::from_str(&platform_str).unwrap_or(Platform::Mostaql),
                external_id: String::new(),
                title: r.get(2)?,
                description: r.get(3)?,
                url: String::new(),
                budget_min: r.get(4)?,
                budget_max: r.get(5)?,
                currency: r.get(6)?,
                category: r.get(7)?,
                skills: serde_json::from_str(&skills_json).unwrap_or_default(),
                offers_count: offers.and_then(|n| u32::try_from(n).ok()),
                posted_at: None,
                posted_raw: None,
                scraped_at: Utc::now(),
            };
            let matched_ids = evaluate_compiled_profiles(&job, &compiled_profiles);
            let is_matched = !matched_ids.is_empty();
            if is_matched != was_matched || matched_ids != prev_ids {
                pending_updates.push((id, is_matched, matched_ids));
            }
        }
    }

    if pending_updates.is_empty() {
        return Ok(0);
    }

    let mut update_stmt = conn.prepare_cached(
        "UPDATE jobs SET is_matched = ?1, matched_profile_ids_json = ?2 WHERE id = ?3",
    )?;
    for (id, is_matched, matched_ids) in &pending_updates {
        let matched_json = serde_json::to_string(matched_ids)?;
        update_stmt.execute(params![*is_matched as i64, matched_json, id])?;
    }
    Ok(pending_updates.len())
}

fn row_to_desktop_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<DesktopJob> {
    let source_str: String = r.get(2)?;
    let platform_str: String = r.get(3)?;
    let skills_json: String = r.get(12)?;
    let offers: Option<i64> = r.get(13)?;
    let scraped_raw: String = r.get(16)?;
    let is_read: i64 = r.get(17)?;
    let is_bookmarked: i64 = r.get(18)?;
    let is_applied: i64 = r.get(19)?;
    let is_hidden: i64 = r.get(20)?;
    let is_matched: i64 = r.get(21)?;
    let matched_json: String = r.get(22)?;
    let notif_str: String = r.get(23)?;

    Ok(DesktopJob {
        id: r.get(0)?,
        server_seq_id: r.get(1)?,
        source: JobSource::from_str(&source_str).unwrap_or(JobSource::Server),
        job: ScrapedJob {
            platform: Platform::from_str(&platform_str).unwrap_or(Platform::Mostaql),
            external_id: r.get(4)?,
            title: r.get(5)?,
            description: r.get(6)?,
            url: r.get(7)?,
            budget_min: r.get(8)?,
            budget_max: r.get(9)?,
            currency: r.get(10)?,
            category: r.get(11)?,
            skills: serde_json::from_str(&skills_json).unwrap_or_default(),
            offers_count: offers.and_then(|n| u32::try_from(n).ok()),
            posted_at: parse_dt(r.get(14)?),
            posted_raw: r.get(15)?,
            scraped_at: parse_dt(Some(scraped_raw)).unwrap_or_else(Utc::now),
        },
        is_read: is_read != 0,
        is_bookmarked: is_bookmarked != 0,
        is_applied: is_applied != 0,
        is_hidden: is_hidden != 0,
        is_matched: is_matched != 0,
        matched_profile_ids: serde_json::from_str(&matched_json).unwrap_or_default(),
        notification_state: NotificationState::from_str(&notif_str)
            .unwrap_or(NotificationState::NotMatched),
    })
}

fn parse_categories_json(raw: &str) -> Vec<JobCategory> {
    let Ok(keys) = serde_json::from_str::<Vec<String>>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        if let Ok(cat) = JobCategory::from_str(&key)
            && !out.contains(&cat)
        {
            out.push(cat);
        }
    }
    out
}

fn row_to_filter_profile(r: &rusqlite::Row<'_>) -> rusqlite::Result<FilterProfile> {
    let platforms_json: String = r.get(3)?;
    let categories_json: String = r.get(4)?;
    let allow_missing_category: i64 = r.get(5)?;
    let include_json: String = r.get(6)?;
    let mode_str: String = r.get(7)?;
    let exclude_json: String = r.get(8)?;
    let tags_json: String = r.get(9)?;
    let max_offers: Option<i64> = r.get(13)?;

    Ok(FilterProfile {
        id: r.get(0)?,
        name: r.get(1)?,
        enabled: r.get::<_, i64>(2)? != 0,
        platforms: serde_json::from_str(&platforms_json).unwrap_or_default(),
        categories: parse_categories_json(&categories_json),
        allow_missing_category: allow_missing_category != 0,
        include_keywords: serde_json::from_str(&include_json).unwrap_or_default(),
        include_mode: KeywordMode::from_str(&mode_str).unwrap_or(KeywordMode::Any),
        exclude_keywords: serde_json::from_str(&exclude_json).unwrap_or_default(),
        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        min_budget: r.get(10)?,
        max_budget: r.get(11)?,
        allow_missing_budget: r.get::<_, i64>(12)? != 0,
        max_offers: max_offers.and_then(|n| u32::try_from(n).ok()),
    })
}

fn row_to_local_fallback(r: &rusqlite::Row<'_>) -> rusqlite::Result<LocalFallbackEntry> {
    let platform_str: String = r.get(0)?;
    let enabled: i64 = r.get(1)?;
    let status_str: String = r.get(2)?;
    let http_status: Option<i64> = r.get(5)?;
    let failures: i64 = r.get(6)?;
    let zeros: i64 = r.get(7)?;
    let inserted: i64 = r.get(12)?;

    let platform = Platform::from_str(&platform_str).unwrap_or(Platform::Mostaql);
    Ok(LocalFallbackEntry {
        platform,
        enabled: enabled != 0,
        health: PlatformHealth {
            platform,
            status: HealthStatus::from_str(&status_str).unwrap_or(HealthStatus::Idle),
            last_check_at: parse_dt(r.get(3)?),
            last_success_at: parse_dt(r.get(4)?),
            last_http_status: http_status.and_then(|s| u16::try_from(s).ok()),
            consecutive_http_failures: u32::try_from(failures.max(0)).unwrap_or(0),
            consecutive_zero_parses: u32::try_from(zeros.max(0)).unwrap_or(0),
            backoff_until: parse_dt(r.get(8)?),
            last_etag: r.get(9)?,
            last_modified: r.get(10)?,
            last_error: r.get(11)?,
            total_inserted: inserted.max(0) as u64,
        },
    })
}
