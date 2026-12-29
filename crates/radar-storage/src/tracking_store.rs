use crate::{DesktopStore, ServerStore, StorageError, fmt_dt, parse_dt};
use chrono::{DateTime, Utc};
use radar_core::{
    DesktopJob, DetailFetchMeta, JobDetailData, Platform, ServerJob, TrackStopReason, TrackedEvent,
    TrackedEventKind, TrackedFieldChange, TrackedJob, TrackedListResponse, TrackedSnapshot,
    TrackingState, UpsertTrackedRequest, check_track_cap_with_limits, format_utc_secs,
    initial_tracking_state, staggered_initial_poll_at_with_bounds, truncate_utc_secs,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::str::FromStr;

/// Additive transactional migration `v4 -> v5` on `ServerStore` (#18).
/// Creates `tracked_jobs`, append-only `tracked_events`, and durable `tracked_meta`.
pub(crate) fn migrate_server_tracking_v4_to_v5(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS tracked_jobs (
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            is_tracked INTEGER NOT NULL DEFAULT 1,
            tracking_state TEXT NOT NULL DEFAULT 'active',
            stop_reason TEXT,
            is_applied INTEGER NOT NULL DEFAULT 0,
            manual_retrack_on_closed INTEGER NOT NULL DEFAULT 0,
            next_poll_at TEXT,
            last_poll_at TEXT,
            last_change_at TEXT,
            last_manual_check_at TEXT,
            consecutive_not_found INTEGER NOT NULL DEFAULT 0,
            consecutive_poll_failures INTEGER NOT NULL DEFAULT 0,
            ownership_epoch INTEGER NOT NULL DEFAULT 0,
            client_updated_at TEXT NOT NULL,
            first_seen_at TEXT NOT NULL,
            latest_snapshot_json TEXT,
            PRIMARY KEY (platform, external_id)
        );
        CREATE INDEX IF NOT EXISTS idx_server_tracked_due
            ON tracked_jobs(tracking_state, next_poll_at)
            WHERE is_tracked = 1 AND tracking_state IN ('active', 'slow_poll');

        CREATE TABLE IF NOT EXISTS tracked_events (
            event_seq_id INTEGER PRIMARY KEY AUTOINCREMENT,
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            event_kind TEXT NOT NULL,
            changed_fields_json TEXT NOT NULL DEFAULT '[]',
            is_high_signal INTEGER NOT NULL DEFAULT 0,
            snapshot_json TEXT NOT NULL,
            recorded_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_server_tracked_events_job
            ON tracked_events(platform, external_id, event_seq_id DESC);
        CREATE INDEX IF NOT EXISTS idx_server_tracked_events_recorded
            ON tracked_events(recorded_at);

        CREATE TABLE IF NOT EXISTS tracked_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            pruned_through_seq INTEGER NOT NULL DEFAULT 0
        );
        INSERT OR IGNORE INTO tracked_meta (id, pruned_through_seq) VALUES (1, 0);",
    )?;
    tx.pragma_update(None, "user_version", 5_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v8 -> v9` on `DesktopStore` (#18).
/// Creates desktop `tracked_jobs` (with `sync_pending` and `has_unread_high_signal`) and
/// `tracked_events` (deduplicated by `event_seq_id` when server-originated).
pub(crate) fn migrate_desktop_tracking_v8_to_v9(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 9 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS tracked_jobs (
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            is_tracked INTEGER NOT NULL DEFAULT 1,
            tracking_state TEXT NOT NULL DEFAULT 'active',
            stop_reason TEXT,
            is_applied INTEGER NOT NULL DEFAULT 0,
            manual_retrack_on_closed INTEGER NOT NULL DEFAULT 0,
            next_poll_at TEXT,
            last_poll_at TEXT,
            last_change_at TEXT,
            last_manual_check_at TEXT,
            consecutive_not_found INTEGER NOT NULL DEFAULT 0,
            consecutive_poll_failures INTEGER NOT NULL DEFAULT 0,
            ownership_epoch INTEGER NOT NULL DEFAULT 0,
            client_updated_at TEXT NOT NULL,
            first_seen_at TEXT NOT NULL,
            latest_snapshot_json TEXT,
            sync_pending INTEGER NOT NULL DEFAULT 0,
            has_unread_high_signal INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (platform, external_id)
        );
        CREATE INDEX IF NOT EXISTS idx_desktop_tracked_due
            ON tracked_jobs(tracking_state, next_poll_at)
            WHERE is_tracked = 1 AND tracking_state IN ('active', 'slow_poll');

        CREATE TABLE IF NOT EXISTS tracked_events (
            local_id INTEGER PRIMARY KEY AUTOINCREMENT,
            event_seq_id INTEGER,
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            event_kind TEXT NOT NULL,
            changed_fields_json TEXT NOT NULL DEFAULT '[]',
            is_high_signal INTEGER NOT NULL DEFAULT 0,
            snapshot_json TEXT NOT NULL,
            recorded_at TEXT NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_desktop_tracked_events_seq
            ON tracked_events(event_seq_id) WHERE event_seq_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_desktop_tracked_events_job
            ON tracked_events(platform, external_id, local_id DESC);",
    )?;
    tx.pragma_update(None, "user_version", 9_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v23 -> v24` on `DesktopStore` (#76).
/// Adds an index on desktop `tracked_events(recorded_at)` to accelerate hourly event pruning.
pub(crate) fn migrate_desktop_tracking_v23_to_v24(
    conn: &mut Connection,
) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 24 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_desktop_tracked_events_recorded
            ON tracked_events(recorded_at);",
    )?;
    tx.pragma_update(None, "user_version", 24_i64)?;
    tx.commit()?;
    Ok(())
}

fn stagger_tracked_next_polls_conn(
    tx: &Connection,
    now: DateTime<Utc>,
    active_min_secs: u64,
    active_max_secs: u64,
) -> Result<usize, StorageError> {
    let keys: Vec<(String, String)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT platform, external_id FROM tracked_jobs
             WHERE is_tracked = 1 AND tracking_state IN ('active', 'slow_poll')
             ORDER BY platform ASC, external_id ASC",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };
    let total = keys.len();
    for (idx, (plat, ext_id)) in keys.into_iter().enumerate() {
        let next_at = staggered_initial_poll_at_with_bounds(
            now,
            idx,
            total,
            active_min_secs,
            active_max_secs,
        );
        tx.execute(
            "UPDATE tracked_jobs SET next_poll_at = ?1 WHERE platform = ?2 AND external_id = ?3",
            params![format_utc_secs(next_at), plat, ext_id],
        )?;
    }
    Ok(total)
}

fn row_to_server_tracked_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrackedJob> {
    let plat_str = crate::col_str(r, 0)?;
    let state_str = crate::col_str(r, 3)?;
    let stop_str = crate::col_opt_str(r, 4)?;
    let snap_json = crate::col_opt_str(r, 16)?;
    Ok(TrackedJob {
        platform: Platform::from_str(plat_str).unwrap_or(Platform::Mostaql),
        external_id: r.get(1)?,
        is_tracked: r.get::<_, i64>(2)? != 0,
        tracking_state: TrackingState::from_str(state_str).unwrap_or(TrackingState::Active),
        stop_reason: stop_str.and_then(|s| TrackStopReason::from_str(s).ok()),
        is_applied: r.get::<_, i64>(5)? != 0,
        manual_retrack_on_closed: r.get::<_, i64>(6)? != 0,
        next_poll_at: crate::col_dt(r, 7)?,
        last_poll_at: crate::col_dt(r, 8)?,
        last_change_at: crate::col_dt(r, 9)?,
        last_manual_check_at: crate::col_dt(r, 10)?,
        consecutive_not_found: u32::try_from(r.get::<_, i64>(11)?.max(0)).unwrap_or(0),
        consecutive_poll_failures: u32::try_from(r.get::<_, i64>(12)?.max(0)).unwrap_or(0),
        ownership_epoch: r.get(13)?,
        client_updated_at: crate::col_dt(r, 14)?.unwrap_or_else(Utc::now),
        first_seen_at: crate::col_dt(r, 15)?.unwrap_or_else(Utc::now),
        latest_snapshot: snap_json.and_then(|s| serde_json::from_str::<TrackedSnapshot>(s).ok()),
        sync_pending: false,
        has_unread_high_signal: false,
    })
}

fn row_to_desktop_tracked_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrackedJob> {
    let mut job = row_to_server_tracked_job(r)?;
    job.sync_pending = r.get::<_, i64>(17)? != 0;
    job.has_unread_high_signal = r.get::<_, i64>(18)? != 0;
    Ok(job)
}

fn row_to_tracked_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrackedEvent> {
    let seq_id: Option<i64> = r.get(0)?;
    let plat_str = crate::col_str(r, 1)?;
    let kind_str = crate::col_str(r, 3)?;
    let changes_json = crate::col_str(r, 4)?;
    let snap_json = crate::col_str(r, 6)?;
    Ok(TrackedEvent {
        event_seq_id: seq_id.unwrap_or(0),
        platform: Platform::from_str(plat_str).unwrap_or(Platform::Mostaql),
        external_id: r.get(2)?,
        event_kind: TrackedEventKind::from_str(kind_str).unwrap_or(TrackedEventKind::FieldChanged),
        changed_fields: serde_json::from_str::<Vec<TrackedFieldChange>>(changes_json)
            .unwrap_or_default(),
        is_high_signal: r.get::<_, i64>(5)? != 0,
        snapshot: serde_json::from_str::<TrackedSnapshot>(snap_json).unwrap_or_default(),
        recorded_at: crate::col_dt(r, 7)?.unwrap_or_else(Utc::now),
        job_title: None,
    })
}

fn count_active_tracked_conn(conn: &Connection) -> Result<usize, StorageError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tracked_jobs
         WHERE is_tracked = 1 AND tracking_state IN ('active', 'slow_poll')",
        [],
        |r| r.get(0),
    )?;
    Ok(count.max(0) as usize)
}

fn pruned_through_seq_conn(conn: &Connection) -> Result<i64, StorageError> {
    let val: Option<i64> = conn
        .query_row(
            "SELECT pruned_through_seq FROM tracked_meta WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(val.unwrap_or(0))
}

fn latest_and_pruned_seq_conn(conn: &Connection) -> Result<(i64, i64), StorageError> {
    let pruned = pruned_through_seq_conn(conn)?;
    let max_ev: i64 = conn
        .prepare_cached("SELECT COALESCE(MAX(event_seq_id), 0) FROM tracked_events")?
        .query_row([], |r| r.get(0))?;
    Ok((max_ev.max(pruned), pruned))
}

fn get_server_tracked_conn(
    conn: &Connection,
    platform: Platform,
    external_id: &str,
) -> Result<Option<TrackedJob>, StorageError> {
    conn.query_row(
        "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                last_change_at, last_manual_check_at, consecutive_not_found,
                consecutive_poll_failures, ownership_epoch, client_updated_at,
                first_seen_at, latest_snapshot_json
         FROM tracked_jobs
         WHERE platform = ?1 AND external_id = ?2",
        params![platform.as_str(), external_id],
        row_to_server_tracked_job,
    )
    .optional()
    .map_err(StorageError::from)
}

fn upsert_server_tracked_conn(conn: &Connection, t: &TrackedJob) -> Result<(), StorageError> {
    let snap_json = t
        .latest_snapshot
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    conn.execute(
        "INSERT INTO tracked_jobs (
            platform, external_id, is_tracked, tracking_state, stop_reason,
            is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
            last_change_at, last_manual_check_at, consecutive_not_found,
            consecutive_poll_failures, ownership_epoch, client_updated_at,
            first_seen_at, latest_snapshot_json
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9,
            ?10, ?11, ?12,
            ?13, ?14, ?15,
            ?16, ?17
         )
         ON CONFLICT(platform, external_id) DO UPDATE SET
            is_tracked = excluded.is_tracked,
            tracking_state = excluded.tracking_state,
            stop_reason = excluded.stop_reason,
            is_applied = excluded.is_applied,
            manual_retrack_on_closed = excluded.manual_retrack_on_closed,
            next_poll_at = excluded.next_poll_at,
            last_poll_at = excluded.last_poll_at,
            last_change_at = excluded.last_change_at,
            last_manual_check_at = excluded.last_manual_check_at,
            consecutive_not_found = excluded.consecutive_not_found,
            consecutive_poll_failures = excluded.consecutive_poll_failures,
            ownership_epoch = excluded.ownership_epoch,
            client_updated_at = excluded.client_updated_at,
            first_seen_at = excluded.first_seen_at,
            latest_snapshot_json = excluded.latest_snapshot_json",
        params![
            t.platform.as_str(),
            t.external_id,
            t.is_tracked as i64,
            t.tracking_state.as_str(),
            t.stop_reason.map(TrackStopReason::as_str),
            t.is_applied as i64,
            t.manual_retrack_on_closed as i64,
            fmt_dt(t.next_poll_at),
            fmt_dt(t.last_poll_at),
            fmt_dt(t.last_change_at),
            fmt_dt(t.last_manual_check_at),
            i64::from(t.consecutive_not_found),
            i64::from(t.consecutive_poll_failures),
            t.ownership_epoch,
            format_utc_secs(truncate_utc_secs(t.client_updated_at)),
            format_utc_secs(truncate_utc_secs(t.first_seen_at)),
            snap_json,
        ],
    )?;
    Ok(())
}

fn insert_server_tracked_event_conn(
    conn: &Connection,
    ev: &TrackedEvent,
) -> Result<TrackedEvent, StorageError> {
    let changes_json = serde_json::to_string(&ev.changed_fields)?;
    let snap_json = serde_json::to_string(&ev.snapshot)?;
    let recorded_at = truncate_utc_secs(ev.recorded_at);
    conn.execute(
        "INSERT INTO tracked_events (
            platform, external_id, event_kind, changed_fields_json,
            is_high_signal, snapshot_json, recorded_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            ev.platform.as_str(),
            ev.external_id,
            ev.event_kind.as_str(),
            changes_json,
            ev.is_high_signal as i64,
            snap_json,
            format_utc_secs(recorded_at),
        ],
    )?;
    let mut stored = ev.clone();
    stored.event_seq_id = conn.last_insert_rowid();
    stored.recorded_at = recorded_at;
    Ok(stored)
}

impl ServerStore {
    pub fn get_tracked(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<Option<TrackedJob>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        get_server_tracked_conn(&conn, platform, external_id)
    }

    pub fn count_active_tracked(&self) -> Result<usize, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        count_active_tracked_conn(&conn)
    }

    /// Returns all tracked rows, `latest_seq_id`, `pruned_through_seq`, and `active_count`
    /// under a single mutex lock for `GET /tracked` and `cursor_expired` recovery.
    pub fn list_tracked_snapshot(&self) -> Result<TrackedListResponse, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                    is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                    last_change_at, last_manual_check_at, consecutive_not_found,
                    consecutive_poll_failures, ownership_epoch, client_updated_at,
                    first_seen_at, latest_snapshot_json
             FROM tracked_jobs
             ORDER BY is_tracked DESC, client_updated_at DESC",
        )?;
        let tracked = stmt
            .query_map([], row_to_server_tracked_job)?
            .collect::<Result<Vec<_>, _>>()?;
        let active_count = tracked.iter().filter(|t| t.is_active_watch()).count();
        let (latest_seq_id, pruned_through_seq) = latest_and_pruned_seq_conn(&conn)?;
        Ok(TrackedListResponse {
            tracked,
            latest_seq_id,
            pruned_through_seq,
            active_count,
        })
    }

    /// Returns active/slow_poll rows due for polling at `now`.
    pub fn list_due_tracked(
        &self,
        now: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<TrackedJob>, StorageError> {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let now_str = format_utc_secs(truncate_utc_secs(now));
        let mut stmt = conn.prepare_cached(
            "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                    is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                    last_change_at, last_manual_check_at, consecutive_not_found,
                    consecutive_poll_failures, ownership_epoch, client_updated_at,
                    first_seen_at, latest_snapshot_json
             FROM tracked_jobs
             WHERE is_tracked = 1
               AND tracking_state IN ('active', 'slow_poll')
               AND (next_poll_at IS NULL OR next_poll_at <= ?1)
             ORDER BY COALESCE(next_poll_at, '') ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(
                params![now_str, limit.max(1) as i64],
                row_to_server_tracked_job,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Idempotent `PUT /tracked/{platform}/{external_id}` enforcing:
    /// - stale `client_updated_at` rejection (cannot resurrect auto-stopped jobs)
    /// - `ownership_epoch` baseline handoff without emitting duplicate change events
    /// - 25-active-job hard cap (`StorageError::TrackCapExceeded`)
    /// - job must already exist in `jobs` (`StorageError::NotFound`)
    pub fn upsert_tracked(
        &self,
        platform: Platform,
        external_id: &str,
        req: &UpsertTrackedRequest,
        now: DateTime<Utc>,
    ) -> Result<
        (
            TrackedJob,
            Option<TrackedEvent>,
            bool, /* rejected_stale */
        ),
        StorageError,
    > {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;

        let job_row: Option<(String, Option<String>, String)> = tx
            .query_row(
                "SELECT title, posted_at, scraped_at FROM jobs WHERE platform = ?1 AND external_id = ?2",
                params![platform.as_str(), external_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((job_title, _posted_raw, scraped_raw)) = job_row else {
            return Err(StorageError::NotFound(format!(
                "job {platform}:{external_id} not found; only ingested jobs can be tracked"
            )));
        };

        let now = truncate_utc_secs(now);
        let req_updated_at = truncate_utc_secs(req.client_updated_at);
        let existing = get_server_tracked_conn(&tx, platform, external_id)?;
        let is_handoff = matches!(
            (&existing, req.ownership_epoch),
            (Some(ex), Some(epoch)) if epoch > ex.ownership_epoch
        ) || (existing.is_none() && req.ownership_epoch.is_some_and(|e| e > 0));

        // Guard against stale offline writes resurrecting auto-stopped or newer state.
        if let Some(ex) = &existing
            && !is_handoff
        {
            if req_updated_at < ex.client_updated_at {
                return Ok((ex.clone(), None, true));
            }
            if ex.tracking_state == TrackingState::Stopped
                && ex.stop_reason != Some(TrackStopReason::UserUntracked)
                && req.is_tracked.unwrap_or(true)
                && let Some(stopped_at) = ex.last_poll_at
                && req_updated_at <= stopped_at
            {
                return Ok((ex.clone(), None, true));
            }
        }

        let want_tracked = req.is_tracked.unwrap_or(true);
        let already_active = existing.as_ref().is_some_and(TrackedJob::is_active_watch);
        let target_state = if let Some(explicit_state) = req.tracking_state {
            if want_tracked {
                explicit_state
            } else {
                TrackingState::Stopped
            }
        } else if !want_tracked {
            TrackingState::Stopped
        } else if let Some(ex) = &existing
            && ex.is_active_watch()
        {
            ex.tracking_state
        } else {
            let snap_ref = req
                .baseline_snapshot
                .as_ref()
                .or_else(|| existing.as_ref().and_then(|e| e.latest_snapshot.as_ref()));
            initial_tracking_state(
                platform,
                snap_ref,
                req.is_applied,
                req.manual_retrack_on_closed,
            )
            .0
        };

        let will_be_active = want_tracked && target_state.counts_toward_cap();
        if will_be_active {
            let tuning = crate::server_store::get_server_tuning_conn(&tx);
            let active_count = count_active_tracked_conn(&tx)?;
            check_track_cap_with_limits(
                active_count,
                already_active,
                tuning.tracked_warning_cap as usize,
                tuning.tracked_active_cap as usize,
            )
            .map_err(StorageError::TrackCapExceeded)?;
        }

        let first_seen_at = existing
            .as_ref()
            .map(|e| e.first_seen_at)
            .or(req.first_seen_at)
            .or_else(|| parse_dt(Some(scraped_raw)))
            .unwrap_or(now);

        let merged_snapshot = match (
            &req.baseline_snapshot,
            existing.as_ref().and_then(|e| e.latest_snapshot.as_ref()),
        ) {
            (Some(inc), Some(prev)) => Some(inc.merge_over(prev)),
            (Some(inc), None) => Some(inc.clone()),
            (None, Some(prev)) => Some(prev.clone()),
            (None, None) => None,
        };

        let (_, computed_manual_retrack) = initial_tracking_state(
            platform,
            merged_snapshot.as_ref(),
            req.is_applied,
            req.manual_retrack_on_closed,
        );

        let ownership_epoch = match (
            existing.as_ref().map(|e| e.ownership_epoch),
            req.ownership_epoch,
        ) {
            (Some(cur), Some(incoming)) => cur.max(incoming),
            (None, Some(incoming)) => incoming,
            (Some(cur), None) => cur,
            (None, None) => 0,
        };

        let is_newly_tracked = existing.is_none() && want_tracked;
        let updated = TrackedJob {
            platform,
            external_id: external_id.to_string(),
            is_tracked: want_tracked,
            tracking_state: target_state,
            stop_reason: if want_tracked && target_state != TrackingState::Stopped {
                None
            } else {
                req.stop_reason.or_else(|| {
                    existing
                        .as_ref()
                        .and_then(|e| e.stop_reason)
                        .or(if !want_tracked {
                            Some(TrackStopReason::UserUntracked)
                        } else {
                            None
                        })
                })
            },
            is_applied: req.is_applied,
            manual_retrack_on_closed: if let Some(explicit) = req.manual_retrack_on_closed {
                explicit
            } else if existing.as_ref().is_some_and(|e| e.is_active_watch()) {
                existing.as_ref().unwrap().manual_retrack_on_closed
            } else {
                computed_manual_retrack
            },
            next_poll_at: if want_tracked && target_state.counts_toward_cap() {
                existing
                    .as_ref()
                    .filter(|e| e.is_active_watch())
                    .and_then(|e| e.next_poll_at)
                    .or(Some(now))
            } else {
                None
            },
            last_poll_at: existing.as_ref().and_then(|e| e.last_poll_at),
            last_change_at: req
                .last_change_at
                .or_else(|| existing.as_ref().and_then(|e| e.last_change_at))
                .or(Some(now)),
            last_manual_check_at: existing.as_ref().and_then(|e| e.last_manual_check_at),
            consecutive_not_found: existing
                .as_ref()
                .filter(|e| e.is_active_watch())
                .map_or(0, |e| e.consecutive_not_found),
            consecutive_poll_failures: existing
                .as_ref()
                .filter(|e| e.is_active_watch())
                .map_or(0, |e| e.consecutive_poll_failures),
            ownership_epoch,
            client_updated_at: req_updated_at,
            first_seen_at: truncate_utc_secs(first_seen_at),
            latest_snapshot: merged_snapshot.clone(),
            sync_pending: false,
            has_unread_high_signal: false,
        };

        upsert_server_tracked_conn(&tx, &updated)?;

        // Emit a baseline event ONLY on initial track (never during fallback handoff!).
        let emitted = if is_newly_tracked && !is_handoff {
            let ev = TrackedEvent {
                event_seq_id: 0,
                platform,
                external_id: external_id.to_string(),
                event_kind: TrackedEventKind::Baseline,
                changed_fields: Vec::new(),
                is_high_signal: false,
                snapshot: merged_snapshot.unwrap_or_default(),
                recorded_at: now,
                job_title: Some(job_title),
            };
            Some(insert_server_tracked_event_conn(&tx, &ev)?)
        } else {
            None
        };

        tx.commit()?;
        Ok((updated, emitted, false))
    }

    /// Idempotent `DELETE /tracked/{platform}/{external_id}` with stale `client_updated_at` guard.
    pub fn delete_tracked(
        &self,
        platform: Platform,
        external_id: &str,
        client_updated_at: DateTime<Utc>,
        ownership_epoch: Option<i64>,
    ) -> Result<(Option<TrackedJob>, bool /* rejected_stale */), StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        let Some(mut existing) = get_server_tracked_conn(&tx, platform, external_id)? else {
            return Ok((None, false));
        };
        let req_ts = truncate_utc_secs(client_updated_at);
        let is_handoff = ownership_epoch.is_some_and(|e| e > existing.ownership_epoch);
        if !is_handoff && req_ts < existing.client_updated_at {
            return Ok((Some(existing), true));
        }
        existing.is_tracked = false;
        existing.tracking_state = TrackingState::Stopped;
        existing.stop_reason = Some(TrackStopReason::UserUntracked);
        existing.next_poll_at = None;
        existing.client_updated_at = req_ts;
        if let Some(ep) = ownership_epoch {
            existing.ownership_epoch = existing.ownership_epoch.max(ep);
        }
        upsert_server_tracked_conn(&tx, &existing)?;
        tx.commit()?;
        Ok((Some(existing), false))
    }

    /// Atomically persists a poll transition and appends any `TrackedEvent`.
    pub fn record_tracked_poll_result(
        &self,
        updated: &TrackedJob,
        event: Option<&TrackedEvent>,
        _detail: Option<&JobDetailData>,
    ) -> Result<Option<TrackedEvent>, StorageError> {
        self.record_tracked_poll_result_with_detail(updated, event, None)
            .map(|(ev, _)| ev)
    }

    /// Atomically persists a poll transition, appends any `TrackedEvent`, and optionally merges
    /// fresh detail metadata back into `jobs` within the same transaction.
    pub fn record_tracked_poll_result_with_detail(
        &self,
        updated: &TrackedJob,
        event: Option<&TrackedEvent>,
        detail: Option<(&JobDetailData, &DetailFetchMeta)>,
    ) -> Result<(Option<TrackedEvent>, Option<ServerJob>), StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        upsert_server_tracked_conn(&tx, updated)?;
        let stored_event = if let Some(ev) = event {
            let mut e = insert_server_tracked_event_conn(&tx, ev)?;
            if e.job_title.is_none() {
                e.job_title = tx
                    .prepare_cached(
                        "SELECT title FROM jobs WHERE platform = ?1 AND external_id = ?2",
                    )?
                    .query_row(params![ev.platform.as_str(), ev.external_id], |r| r.get(0))
                    .optional()?;
            }
            Some(e)
        } else {
            None
        };
        let updated_job = if let Some((detail_data, meta)) = detail {
            crate::server_store::update_job_detail_conn(
                &tx,
                updated.platform,
                &updated.external_id,
                Some(detail_data),
                meta,
            )?
        } else {
            None
        };
        tx.commit()?;
        Ok((stored_event, updated_job))
    }

    /// Persists `last_manual_check_at` right before running a manual Check now poll.
    pub fn set_tracked_manual_check_at(
        &self,
        platform: Platform,
        external_id: &str,
        checked_at: DateTime<Utc>,
    ) -> Result<Option<TrackedJob>, StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        let Some(mut tracked) = get_server_tracked_conn(&tx, platform, external_id)? else {
            return Ok(None);
        };
        tracked.last_manual_check_at = Some(truncate_utc_secs(checked_at));
        upsert_server_tracked_conn(&tx, &tracked)?;
        tx.commit()?;
        Ok(Some(tracked))
    }

    /// Returns ordered tracking events where `event_seq_id > since_seq`, or
    /// `StorageError::CursorExpired` when `since_seq < pruned_through_seq` (even if table is empty).
    pub fn list_tracked_events_since(
        &self,
        since_seq: i64,
        limit: usize,
    ) -> Result<
        (
            Vec<TrackedEvent>,
            i64, /* latest_seq_id */
            i64, /* pruned_through_seq */
        ),
        StorageError,
    > {
        let conn = self.conn.lock().expect("server db mutex poisoned");
        let (latest_seq_id, pruned_through_seq) = latest_and_pruned_seq_conn(&conn)?;
        if since_seq < pruned_through_seq {
            return Err(StorageError::CursorExpired {
                pruned_through_seq,
                latest_seq_id,
            });
        }
        let mut stmt = conn.prepare_cached(
            "SELECT e.event_seq_id, e.platform, e.external_id, e.event_kind,
                    e.changed_fields_json, e.is_high_signal, e.snapshot_json,
                    e.recorded_at, j.title
             FROM tracked_events e
             LEFT JOIN jobs j
               ON j.platform = e.platform AND j.external_id = e.external_id
             WHERE e.event_seq_id > ?1
             ORDER BY e.event_seq_id ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![since_seq, limit.clamp(1, 500) as i64], |r| {
                let mut ev = row_to_tracked_event(r)?;
                ev.job_title = r.get(8)?;
                Ok(ev)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((rows, latest_seq_id, pruned_through_seq))
    }

    /// Prunes tracking events older than `before_utc` and durably advances `pruned_through_seq`
    /// even when pruning empties `tracked_events`.
    pub fn prune_tracked_events(&self, before_utc: DateTime<Utc>) -> Result<i64, StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        let cutoff = format_utc_secs(truncate_utc_secs(before_utc));
        let max_deleted: Option<i64> = tx.query_row(
            "SELECT MAX(event_seq_id) FROM tracked_events WHERE recorded_at < ?1",
            params![cutoff],
            |r| r.get(0),
        )?;
        if let Some(seq) = max_deleted {
            tx.execute(
                "DELETE FROM tracked_events WHERE recorded_at < ?1",
                params![cutoff],
            )?;
            tx.execute(
                "UPDATE tracked_meta SET pruned_through_seq = MAX(pruned_through_seq, ?1) WHERE id = 1",
                params![seq],
            )?;
        }
        let watermark = pruned_through_seq_conn(&tx)?;
        tx.commit()?;
        Ok(watermark)
    }

    /// Staggers `next_poll_at` across the 5–10m window for all active/slow_poll watches
    /// on server startup or active-window resume so they don't stampede the `moli` gate.
    pub fn stagger_tracked_next_polls(&self, now: DateTime<Utc>) -> Result<usize, StorageError> {
        let mut conn = self.conn.lock().expect("server db mutex poisoned");
        let tx = conn.transaction()?;
        let tuning = crate::server_store::get_server_tuning_conn(&tx);
        let total = stagger_tracked_next_polls_conn(
            &tx,
            now,
            tuning.tracked_active_poll_min_secs(),
            tuning.tracked_active_poll_max_secs(),
        )?;
        tx.commit()?;
        Ok(total)
    }
}

fn get_desktop_tracked_conn(
    conn: &Connection,
    platform: Platform,
    external_id: &str,
) -> Result<Option<TrackedJob>, StorageError> {
    conn.query_row(
        "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                last_change_at, last_manual_check_at, consecutive_not_found,
                consecutive_poll_failures, ownership_epoch, client_updated_at,
                first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
         FROM tracked_jobs
         WHERE platform = ?1 AND external_id = ?2",
        params![platform.as_str(), external_id],
        row_to_desktop_tracked_job,
    )
    .optional()
    .map_err(StorageError::from)
}

fn upsert_desktop_tracked_conn(conn: &Connection, t: &TrackedJob) -> Result<(), StorageError> {
    let snap_json = t
        .latest_snapshot
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    conn.execute(
        "INSERT INTO tracked_jobs (
            platform, external_id, is_tracked, tracking_state, stop_reason,
            is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
            last_change_at, last_manual_check_at, consecutive_not_found,
            consecutive_poll_failures, ownership_epoch, client_updated_at,
            first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9,
            ?10, ?11, ?12,
            ?13, ?14, ?15,
            ?16, ?17, ?18, ?19
         )
         ON CONFLICT(platform, external_id) DO UPDATE SET
            is_tracked = excluded.is_tracked,
            tracking_state = excluded.tracking_state,
            stop_reason = excluded.stop_reason,
            is_applied = excluded.is_applied,
            manual_retrack_on_closed = excluded.manual_retrack_on_closed,
            next_poll_at = excluded.next_poll_at,
            last_poll_at = excluded.last_poll_at,
            last_change_at = excluded.last_change_at,
            last_manual_check_at = excluded.last_manual_check_at,
            consecutive_not_found = excluded.consecutive_not_found,
            consecutive_poll_failures = excluded.consecutive_poll_failures,
            ownership_epoch = excluded.ownership_epoch,
            client_updated_at = excluded.client_updated_at,
            first_seen_at = excluded.first_seen_at,
            latest_snapshot_json = excluded.latest_snapshot_json,
            sync_pending = excluded.sync_pending,
            has_unread_high_signal = excluded.has_unread_high_signal",
        params![
            t.platform.as_str(),
            t.external_id,
            t.is_tracked as i64,
            t.tracking_state.as_str(),
            t.stop_reason.map(TrackStopReason::as_str),
            t.is_applied as i64,
            t.manual_retrack_on_closed as i64,
            fmt_dt(t.next_poll_at),
            fmt_dt(t.last_poll_at),
            fmt_dt(t.last_change_at),
            fmt_dt(t.last_manual_check_at),
            i64::from(t.consecutive_not_found),
            i64::from(t.consecutive_poll_failures),
            t.ownership_epoch,
            format_utc_secs(truncate_utc_secs(t.client_updated_at)),
            format_utc_secs(truncate_utc_secs(t.first_seen_at)),
            snap_json,
            t.sync_pending as i64,
            t.has_unread_high_signal as i64,
        ],
    )?;
    Ok(())
}

impl DesktopStore {
    pub fn get_tracked(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<Option<TrackedJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_desktop_tracked_conn(&conn, platform, external_id)
    }

    pub fn list_tracked(&self, include_stopped: bool) -> Result<Vec<TrackedJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sql = if include_stopped {
            "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                    is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                    last_change_at, last_manual_check_at, consecutive_not_found,
                    consecutive_poll_failures, ownership_epoch, client_updated_at,
                    first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
             FROM tracked_jobs
             ORDER BY has_unread_high_signal DESC, is_tracked DESC, client_updated_at DESC"
        } else {
            "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                    is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                    last_change_at, last_manual_check_at, consecutive_not_found,
                    consecutive_poll_failures, ownership_epoch, client_updated_at,
                    first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
             FROM tracked_jobs
             WHERE is_tracked = 1 AND tracking_state IN ('active', 'slow_poll')
             ORDER BY has_unread_high_signal DESC, client_updated_at DESC"
        };
        let mut stmt = conn.prepare_cached(sql)?;
        let rows = stmt
            .query_map([], row_to_desktop_tracked_job)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn count_active_tracked(&self) -> Result<usize, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        count_active_tracked_conn(&conn)
    }

    /// Toggles tracking locally, enforcing the 25-active-job cap, persisting `sync_pending`
    /// when offline, and recording a local baseline event on initial track.
    #[allow(clippy::too_many_arguments)]
    pub fn set_tracked_local(
        &self,
        platform: Platform,
        external_id: &str,
        enabled: bool,
        is_applied: bool,
        baseline_snapshot: Option<TrackedSnapshot>,
        first_seen_at: DateTime<Utc>,
        now: DateTime<Utc>,
        sync_pending: bool,
    ) -> Result<(TrackedJob, bool /* warn_20 */), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let now = truncate_utc_secs(now);
        let existing = get_desktop_tracked_conn(&tx, platform, external_id)?;
        let already_active = existing.as_ref().is_some_and(TrackedJob::is_active_watch);
        let mut warn_20 = false;

        let merged_snap = match (
            &baseline_snapshot,
            existing.as_ref().and_then(|e| e.latest_snapshot.as_ref()),
        ) {
            (Some(inc), Some(prev)) => Some(inc.merge_over(prev)),
            (Some(inc), None) => Some(inc.clone()),
            (None, Some(prev)) => Some(prev.clone()),
            (None, None) => None,
        };

        let (tracking_state, manual_retrack_on_closed, stop_reason) = if enabled {
            let tuning = crate::desktop_store::get_desktop_tuning_conn(&tx).server;
            let cap = check_track_cap_with_limits(
                count_active_tracked_conn(&tx)?,
                already_active,
                tuning.tracked_warning_cap as usize,
                tuning.tracked_active_cap as usize,
            )
            .map_err(StorageError::TrackCapExceeded)?;
            warn_20 = cap.warn_threshold_reached;
            let (st, manual) =
                initial_tracking_state(platform, merged_snap.as_ref(), is_applied, None);
            (st, manual, None)
        } else {
            (
                TrackingState::Stopped,
                false,
                Some(TrackStopReason::UserUntracked),
            )
        };

        let is_new = existing.is_none() && enabled;
        let updated = TrackedJob {
            platform,
            external_id: external_id.to_string(),
            is_tracked: enabled,
            tracking_state,
            stop_reason,
            is_applied,
            manual_retrack_on_closed,
            next_poll_at: enabled.then_some(now),
            last_poll_at: existing.as_ref().and_then(|e| e.last_poll_at),
            last_change_at: existing
                .as_ref()
                .and_then(|e| e.last_change_at)
                .or(Some(now)),
            last_manual_check_at: existing.as_ref().and_then(|e| e.last_manual_check_at),
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: existing.as_ref().map_or(0, |e| e.ownership_epoch),
            client_updated_at: now,
            first_seen_at: existing
                .as_ref()
                .map_or_else(|| truncate_utc_secs(first_seen_at), |e| e.first_seen_at),
            latest_snapshot: merged_snap.clone(),
            sync_pending,
            has_unread_high_signal: existing
                .as_ref()
                .is_some_and(|e| e.has_unread_high_signal && enabled),
        };
        upsert_desktop_tracked_conn(&tx, &updated)?;

        if is_new {
            let snap_json = serde_json::to_string(&merged_snap.unwrap_or_default())?;
            tx.execute(
                "INSERT INTO tracked_events (
                    event_seq_id, platform, external_id, event_kind,
                    changed_fields_json, is_high_signal, snapshot_json, recorded_at
                 ) VALUES (NULL, ?1, ?2, 'baseline', '[]', 0, ?3, ?4)",
                params![
                    platform.as_str(),
                    external_id,
                    snap_json,
                    format_utc_secs(now),
                ],
            )?;
        }

        tx.commit()?;
        Ok((updated, warn_20))
    }

    pub fn set_tracked_applied_local(
        &self,
        platform: Platform,
        external_id: &str,
        is_applied: bool,
        now: DateTime<Utc>,
        sync_pending: bool,
    ) -> Result<Option<TrackedJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let Some(mut tracked) = get_desktop_tracked_conn(&tx, platform, external_id)? else {
            return Ok(None);
        };
        tracked.is_applied = is_applied;
        tracked.client_updated_at = truncate_utc_secs(now);
        tracked.sync_pending = sync_pending;
        upsert_desktop_tracked_conn(&tx, &tracked)?;
        tx.commit()?;
        Ok(Some(tracked))
    }

    pub fn clear_tracked_unread(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE tracked_jobs SET has_unread_high_signal = 0
             WHERE platform = ?1 AND external_id = ?2 AND has_unread_high_signal = 1",
            params![platform.as_str(), external_id],
        )?;
        Ok(changed > 0)
    }

    pub fn mark_tracked_synced(
        &self,
        platform: Platform,
        external_id: &str,
        server_state: &TrackedJob,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let existing = get_desktop_tracked_conn(&tx, platform, external_id)?;
        // Never overwrite a newer local offline mutation.
        if let Some(ex) = &existing
            && ex.sync_pending
            && ex.client_updated_at > server_state.client_updated_at
        {
            return Ok(());
        }
        let mut merged = server_state.clone();
        merged.sync_pending = false;
        merged.has_unread_high_signal = existing.is_some_and(|e| e.has_unread_high_signal);
        upsert_desktop_tracked_conn(&tx, &merged)?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_pending_sync_tracked(&self) -> Result<Vec<TrackedJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                    is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                    last_change_at, last_manual_check_at, consecutive_not_found,
                    consecutive_poll_failures, ownership_epoch, client_updated_at,
                    first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
             FROM tracked_jobs
             WHERE sync_pending = 1
             ORDER BY client_updated_at ASC",
        )?;
        let rows = stmt
            .query_map([], row_to_desktop_tracked_job)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Bumps `ownership_epoch` for all tracked watches on `platform` when returning control
    /// from local fallback back to `radar-server` (#18 single-owner handoff).
    pub fn bump_platform_ownership_epoch(
        &self,
        platform: Platform,
    ) -> Result<Vec<TrackedJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE tracked_jobs
             SET ownership_epoch = ownership_epoch + 1, sync_pending = 1
             WHERE platform = ?1",
            params![platform.as_str()],
        )?;
        let rows = {
            let mut stmt = tx.prepare_cached(
                "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                        is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                        last_change_at, last_manual_check_at, consecutive_not_found,
                        consecutive_poll_failures, ownership_epoch, client_updated_at,
                        first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
                 FROM tracked_jobs
                 WHERE platform = ?1",
            )?;
            stmt.query_map(params![platform.as_str()], row_to_desktop_tracked_job)?
                .collect::<Result<Vec<_>, _>>()?
        };
        tx.commit()?;
        Ok(rows)
    }

    /// Marks active desktop watches as `sync_pending = 1` and bumps `ownership_epoch` when
    /// switching from `Local` back to `Radar` mode so locally created/updated watches hand off
    /// to `radar-server` without stale-timestamp rejections or duplicate baseline events (#77).
    pub fn queue_active_tracked_for_remote_sync(&self) -> Result<usize, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE tracked_jobs
             SET ownership_epoch = ownership_epoch + 1, sync_pending = 1
             WHERE is_tracked = 1 AND tracking_state IN ('active', 'slow_poll')",
            [],
        )?;
        Ok(changed)
    }

    /// Clears `sync_pending = 0` for `(platform, external_id)` after a terminal server response
    /// without a returned `TrackedJob` body (e.g., HTTP `204 No Content` on `DELETE /tracked` or
    /// HTTP `404` for a locally scraped job absent from `radar-server`), preserving
    /// `sync_pending = 1` if a newer local mutation was written concurrently (#77, #100).
    pub fn clear_tracked_sync_pending(
        &self,
        platform: Platform,
        external_id: &str,
        expected_client_updated_at: DateTime<Utc>,
    ) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let expected = format_utc_secs(truncate_utc_secs(expected_client_updated_at));
        let changed = conn.execute(
            "UPDATE tracked_jobs
             SET sync_pending = 0
             WHERE platform = ?1
               AND external_id = ?2
               AND sync_pending = 1
               AND client_updated_at <= ?3",
            params![platform.as_str(), external_id, expected],
        )?;
        Ok(changed > 0)
    }

    pub fn list_tracked_events(
        &self,
        platform: Platform,
        external_id: &str,
        limit: usize,
    ) -> Result<Vec<TrackedEvent>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT event_seq_id, platform, external_id, event_kind,
                    changed_fields_json, is_high_signal, snapshot_json, recorded_at
             FROM tracked_events e
             WHERE e.platform = ?1 AND e.external_id = ?2
               AND NOT (
                   e.event_seq_id IS NULL
                   AND e.event_kind = 'baseline'
                   AND EXISTS (
                       SELECT 1 FROM tracked_events s
                       WHERE s.platform = e.platform
                         AND s.external_id = e.external_id
                         AND s.event_kind = 'baseline'
                         AND s.event_seq_id IS NOT NULL
                   )
               )
             ORDER BY e.local_id DESC
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(
                params![platform.as_str(), external_id, limit.clamp(1, 200) as i64],
                row_to_tracked_event,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_all_recent_tracked_events(
        &self,
        limit_per_job: usize,
    ) -> Result<HashMap<String, Vec<TrackedEvent>>, StorageError> {
        if limit_per_job == 0 {
            return Ok(HashMap::new());
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        // Filter top-N per `(platform, external_id)` directly in SQL so historical snapshots
        // beyond `limit_per_job` are never fetched or JSON-deserialized.
        let mut stmt = conn.prepare_cached(
            "WITH ranked AS (
                 SELECT event_seq_id, platform, external_id, event_kind,
                        changed_fields_json, is_high_signal, snapshot_json, recorded_at,
                        local_id,
                        ROW_NUMBER() OVER (
                            PARTITION BY platform, external_id
                            ORDER BY local_id DESC
                        ) AS rn
                 FROM tracked_events e
                 WHERE NOT (
                     e.event_seq_id IS NULL
                     AND e.event_kind = 'baseline'
                     AND EXISTS (
                         SELECT 1 FROM tracked_events s
                         WHERE s.platform = e.platform
                           AND s.external_id = e.external_id
                           AND s.event_kind = 'baseline'
                           AND s.event_seq_id IS NOT NULL
                     )
                 )
             )
             SELECT event_seq_id, platform, external_id, event_kind,
                    changed_fields_json, is_high_signal, snapshot_json, recorded_at
             FROM ranked
             WHERE rn <= ?1
             ORDER BY local_id DESC",
        )?;
        let rows = stmt.query_map(params![limit_per_job as i64], row_to_tracked_event)?;
        let mut map: HashMap<String, Vec<TrackedEvent>> = HashMap::new();
        for row in rows {
            let ev = row?;
            map.entry(ev.composite_key()).or_default().push(ev);
        }
        Ok(map)
    }

    /// Atomically applies a server-originated tracking state update and optional event,
    /// deduplicating by `event_seq_id` and advancing `last_event_seq_id` ONLY inside the
    /// committed transaction and ONLY when `advance_cursor` is true and `monitoring_mode = 'radar'`.
    pub fn apply_server_tracked_event(
        &self,
        tracked: Option<&TrackedJob>,
        event: Option<&TrackedEvent>,
        advance_cursor: bool,
    ) -> Result<bool /* inserted_new_event */, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        let mut inserted_new = false;
        let mut seq_to_advance: Option<i64> = None;

        if let Some(ev) = event {
            let changes_json = serde_json::to_string(&ev.changed_fields)?;
            let snap_json = serde_json::to_string(&ev.snapshot)?;
            let seq_opt = (ev.event_seq_id > 0).then_some(ev.event_seq_id);
            let changed = tx.execute(
                "INSERT OR IGNORE INTO tracked_events (
                    event_seq_id, platform, external_id, event_kind,
                    changed_fields_json, is_high_signal, snapshot_json, recorded_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    seq_opt,
                    ev.platform.as_str(),
                    ev.external_id,
                    ev.event_kind.as_str(),
                    changes_json,
                    ev.is_high_signal as i64,
                    snap_json,
                    format_utc_secs(truncate_utc_secs(ev.recorded_at)),
                ],
            )?;
            inserted_new = changed > 0;
            if let Some(s) = seq_opt {
                seq_to_advance = Some(s);
                // Replace the optimistic local baseline placeholder once the server's
                // numbered baseline event arrives so "Tracking started" is never duplicated.
                if ev.event_kind == TrackedEventKind::Baseline {
                    tx.execute(
                        "DELETE FROM tracked_events
                         WHERE platform = ?1
                           AND external_id = ?2
                           AND event_kind = 'baseline'
                           AND event_seq_id IS NULL",
                        params![ev.platform.as_str(), ev.external_id],
                    )?;
                }
            }
        }

        if let Some(srv) = tracked {
            let existing = get_desktop_tracked_conn(&tx, srv.platform, &srv.external_id)?;
            let keep_local = existing
                .as_ref()
                .is_some_and(|e| e.sync_pending && e.client_updated_at > srv.client_updated_at);
            if !keep_local {
                let mut merged = srv.clone();
                merged.sync_pending = false;
                let was_unread = existing.is_some_and(|e| e.has_unread_high_signal);
                let new_high = inserted_new && event.is_some_and(|e| e.is_high_signal);
                merged.has_unread_high_signal = was_unread || new_high;
                upsert_desktop_tracked_conn(&tx, &merged)?;
            }
        } else if let Some(ev) = event
            && inserted_new
            && ev.is_high_signal
        {
            tx.execute(
                "UPDATE tracked_jobs SET has_unread_high_signal = 1
                 WHERE platform = ?1 AND external_id = ?2",
                params![ev.platform.as_str(), ev.external_id],
            )?;
        }

        if advance_cursor && let Some(seq) = seq_to_advance {
            tx.execute(
                "UPDATE sync_state
                 SET last_event_seq_id = MAX(last_event_seq_id, ?1)
                 WHERE id = 1 AND monitoring_mode = 'radar'",
                params![seq],
            )?;
        }

        tx.commit()?;
        Ok(inserted_new)
    }

    /// Replaces desktop tracked state from a full `GET /tracked` snapshot (used for initial sync
    /// and `cursor_expired` recovery), preserving newer `sync_pending` local writes.
    pub fn replace_tracked_snapshot(
        &self,
        rows: &[TrackedJob],
        snapshot_seq_id: i64,
        advance_cursor: bool,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        for srv in rows {
            let existing = get_desktop_tracked_conn(&tx, srv.platform, &srv.external_id)?;
            if let Some(ex) = &existing
                && ex.sync_pending
                && ex.client_updated_at > srv.client_updated_at
            {
                continue;
            }
            let mut merged = srv.clone();
            merged.sync_pending = false;
            merged.has_unread_high_signal = existing.is_some_and(|e| e.has_unread_high_signal);
            upsert_desktop_tracked_conn(&tx, &merged)?;
        }
        if advance_cursor {
            tx.execute(
                "UPDATE sync_state
                 SET last_event_seq_id = MAX(last_event_seq_id, ?1)
                 WHERE id = 1 AND monitoring_mode = 'radar'",
                params![snapshot_seq_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Returns desktop-owned active/slow_poll watches due for local polling at `now`.
    pub fn list_due_local_tracked(
        &self,
        platform: Platform,
        now: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<TrackedJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let now_str = format_utc_secs(truncate_utc_secs(now));
        let mut stmt = conn.prepare_cached(
            "SELECT platform, external_id, is_tracked, tracking_state, stop_reason,
                    is_applied, manual_retrack_on_closed, next_poll_at, last_poll_at,
                    last_change_at, last_manual_check_at, consecutive_not_found,
                    consecutive_poll_failures, ownership_epoch, client_updated_at,
                    first_seen_at, latest_snapshot_json, sync_pending, has_unread_high_signal
             FROM tracked_jobs
             WHERE platform = ?1
               AND is_tracked = 1
               AND tracking_state IN ('active', 'slow_poll')
               AND (next_poll_at IS NULL OR next_poll_at <= ?2)
             ORDER BY COALESCE(next_poll_at, '') ASC
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(
                params![platform.as_str(), now_str, limit.max(1) as i64],
                row_to_desktop_tracked_job,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Records a local-mode or local-fallback tracking poll result WITHOUT mutating
    /// `last_event_seq_id` or `last_synced_seq_id` (mode isolation!).
    pub fn record_local_tracked_poll(
        &self,
        updated: &TrackedJob,
        event: Option<&TrackedEvent>,
    ) -> Result<(), StorageError> {
        self.record_local_tracked_poll_with_detail(updated, event, None)
            .map(|_| ())
    }

    /// Atomically records a local-mode or local-fallback tracking poll result, appends any
    /// `TrackedEvent`, and optionally merges fresh detail metadata back into `jobs` within
    /// the same SQLite transaction WITHOUT mutating `last_event_seq_id` or
    /// `last_synced_seq_id` (mode isolation!).
    pub fn record_local_tracked_poll_with_detail(
        &self,
        updated: &TrackedJob,
        event: Option<&TrackedEvent>,
        detail: Option<(&JobDetailData, &DetailFetchMeta)>,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let mut row = updated.clone();
        if event.is_some_and(|e| e.is_high_signal) {
            row.has_unread_high_signal = true;
        }
        upsert_desktop_tracked_conn(&tx, &row)?;
        if let Some(ev) = event {
            let changes_json = serde_json::to_string(&ev.changed_fields)?;
            let snap_json = serde_json::to_string(&ev.snapshot)?;
            tx.execute(
                "INSERT INTO tracked_events (
                    event_seq_id, platform, external_id, event_kind,
                    changed_fields_json, is_high_signal, snapshot_json, recorded_at
                 ) VALUES (NULL, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    ev.platform.as_str(),
                    ev.external_id,
                    ev.event_kind.as_str(),
                    changes_json,
                    ev.is_high_signal as i64,
                    snap_json,
                    format_utc_secs(truncate_utc_secs(ev.recorded_at)),
                ],
            )?;
        }
        let updated_job = if let Some((detail_data, meta)) = detail {
            crate::desktop_store::update_job_detail_conn(
                &tx,
                updated.platform,
                &updated.external_id,
                Some(detail_data),
                meta,
            )?
        } else {
            None
        };
        tx.commit()?;
        Ok(updated_job)
    }

    /// Staggers `next_poll_at` across the 5–10m window for all active/slow_poll watches
    /// on local tracking loop startup or active-window resume so they don't stampede the
    /// `moli` gate (#76).
    pub fn stagger_tracked_next_polls(&self, now: DateTime<Utc>) -> Result<usize, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let tuning = crate::desktop_store::get_desktop_tuning_conn(&tx).server;
        let total = stagger_tracked_next_polls_conn(
            &tx,
            now,
            tuning.tracked_active_poll_min_secs(),
            tuning.tracked_active_poll_max_secs(),
        )?;
        tx.commit()?;
        Ok(total)
    }

    /// Prunes desktop `tracked_events` rows older than `before_utc` (`recorded_at < cutoff`)
    /// using `idx_desktop_tracked_events_recorded` and returns the deleted row count (#76).
    pub fn prune_tracked_events(&self, before_utc: DateTime<Utc>) -> Result<usize, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let cutoff = format_utc_secs(truncate_utc_secs(before_utc));
        let deleted = conn.execute(
            "DELETE FROM tracked_events WHERE recorded_at < ?1",
            params![cutoff],
        )?;
        Ok(deleted)
    }

    pub fn set_tracked_manual_check_at(
        &self,
        platform: Platform,
        external_id: &str,
        checked_at: DateTime<Utc>,
    ) -> Result<Option<TrackedJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let Some(mut tracked) = get_desktop_tracked_conn(&tx, platform, external_id)? else {
            return Ok(None);
        };
        tracked.last_manual_check_at = Some(truncate_utc_secs(checked_at));
        upsert_desktop_tracked_conn(&tx, &tracked)?;
        tx.commit()?;
        Ok(Some(tracked))
    }
}
