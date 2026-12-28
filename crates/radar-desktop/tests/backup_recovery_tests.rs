use chrono::{DateTime, Duration, Utc};
use radar_core::{
    BackupCadence, BoxFuture, Clock, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    JobSource, NotificationState, NotificationTraySink, Platform, ScrapedJob, TransportError,
};
use radar_desktop::actions::FileDialogPort;
use radar_desktop::ui::recovery::StartupRecoveryState;
use radar_desktop::ui::state::AppState;
use radar_desktop::{DesktopEngine, StartupDbOutcome, open_or_quarantine_store};
use radar_storage::{DesktopStore, default_backup_dir_for_db, list_auto_backups};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

struct FixedClock(Mutex<DateTime<Utc>>);
impl FixedClock {
    fn new(t: DateTime<Utc>) -> Self {
        Self(Mutex::new(t))
    }
    fn advance(&self, d: Duration) {
        *self.0.lock().unwrap() += d;
    }
}
impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct NoopTransport;
impl HttpTransport for NoopTransport {
    fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async { Err(TransportError::Network("unused".into())) })
    }
}

struct NoopSink;
impl NotificationTraySink for NoopSink {
    fn notify_job(
        &self,
        _job: &ScrapedJob,
        _matched_profile_names: &[String],
    ) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _platform: Platform, _count: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, _warning: &HealthWarning) -> Result<(), String> {
        Ok(())
    }
    fn notify_admin_message(
        &self,
        _title: &str,
        _body: &str,
        _url: Option<&str>,
    ) -> Result<(), String> {
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _count: u32) {}
}

struct ScriptedFileDialog {
    open_path: Mutex<Option<PathBuf>>,
    folder_path: Mutex<Option<PathBuf>>,
}
impl FileDialogPort for ScriptedFileDialog {
    fn pick_open_file(
        &self,
        _title: &str,
        _filter_label: &str,
        _ext: &str,
    ) -> Result<Option<PathBuf>, String> {
        Ok(self.open_path.lock().unwrap().take())
    }
    fn pick_save_file(
        &self,
        _title: &str,
        _default_name: &str,
        _filter_label: &str,
        _ext: &str,
    ) -> Result<Option<PathBuf>, String> {
        Ok(None)
    }
    fn pick_folder(&self, _title: &str) -> Result<Option<PathBuf>, String> {
        Ok(self.folder_path.lock().unwrap().take())
    }
}

fn make_job(ext: &str, title: &str, now: DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: ext.into(),
        title: title.into(),
        description: format!("Description for {title}"),
        url: format!("https://mostaql.com/project/{ext}"),
        budget_min: Some(100.0),
        budget_max: Some(250.0),
        currency: Some("USD".into()),
        budget_raw: Some("$100 - $250".into()),
        category: Some("programming_development".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(2),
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
    }
}

#[tokio::test]
async fn scheduled_backup_respects_toggle_cadence_retention_and_reset_after_restore() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let t0 = DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock::new(t0));
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
        Arc::new(NoopSink),
    );

    store
        .insert_incoming_job(
            &make_job("snap-1", "Original job", t0),
            JobSource::Server,
            Some(42),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store.advance_last_event_seq_id(17).unwrap();
    store.set_backup_retention_count(2).unwrap();

    // Disabled -> skips backup.
    store.set_auto_backup_enabled(false).unwrap();
    assert!(engine.maybe_run_scheduled_backup().is_none());

    // Enabled + Daily -> first run creates snapshot #1 immediately.
    store.set_auto_backup_enabled(true).unwrap();
    store.set_backup_cadence(BackupCadence::Daily).unwrap();
    let b1 = engine.maybe_run_scheduled_backup().expect("backup #1");
    assert!(b1.path.exists());

    // Not due after 12h.
    clock.advance(Duration::hours(12));
    assert!(engine.maybe_run_scheduled_backup().is_none());

    // Due after another 12h (24h total) -> snapshot #2.
    clock.advance(Duration::hours(12));
    store
        .insert_incoming_job(
            &make_job("snap-2", "Second job", clock.now_utc()),
            JobSource::Server,
            Some(43),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    let b2 = engine.maybe_run_scheduled_backup().expect("backup #2");
    assert!(b2.path.exists());

    // Switch to Weekly -> skipped after 2 days, runs after 7 days and prunes #1.
    store.set_backup_cadence(BackupCadence::Weekly).unwrap();
    clock.advance(Duration::days(2));
    assert!(engine.maybe_run_scheduled_backup().is_none());
    clock.advance(Duration::days(5));
    let b3 = engine.maybe_run_scheduled_backup().expect("backup #3");
    assert!(b3.path.exists());
    let listed = list_auto_backups(&default_backup_dir_for_db(&db_path));
    assert_eq!(listed.len(), 2, "retention=2 must prune oldest backup");
    assert!(!b1.path.exists());
    assert!(b2.path.exists());
    assert!(b3.path.exists());

    // Hot-swap restore to b2 -> safety copy saved, stale cursor reset via engine.reset_after_restore.
    let gen_before = engine.current_generation();
    let restored = store.restore_from_backup(&b3.path).unwrap();
    assert!(
        restored
            .safety_backup_path
            .as_ref()
            .is_some_and(|p| p.exists())
    );
    let gen_after = engine.reset_after_restore().unwrap();
    assert!(gen_after > gen_before);
    let sync = store.get_sync_state().unwrap();
    assert_eq!(sync.last_synced_seq_id, 0);
    assert_eq!(sync.last_event_seq_id, 0);
}

#[test]
fn open_or_quarantine_store_handles_corrupt_db_and_recovery_flows() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let now = Utc::now();

    // Create a healthy store with an auto backup snapshot first.
    {
        let healthy = DesktopStore::open(&db_path).unwrap();
        healthy
            .insert_incoming_job(
                &make_job("rec-1", "Recoverable job", now),
                JobSource::LocalFallback,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        healthy.create_auto_backup_at(now).unwrap();
    }

    // Corrupt desktop.db with non-SQLite bytes and plant -wal/-shm sidecars.
    std::fs::write(&db_path, b"not a valid sqlite database at all").unwrap();
    std::fs::write(
        PathBuf::from(format!("{}-wal", db_path.display())),
        b"wal-junk",
    )
    .unwrap();
    std::fs::write(
        PathBuf::from(format!("{}-shm", db_path.display())),
        b"shm-junk",
    )
    .unwrap();

    let outcome = open_or_quarantine_store(&db_path, now).unwrap();
    let (reason, quarantined, latest) = match outcome {
        StartupDbOutcome::Quarantined {
            reason,
            quarantined_paths,
            newest_auto_backup,
            ..
        } => (reason, quarantined_paths, newest_auto_backup),
        StartupDbOutcome::Ready(_) => panic!("expected corrupt db to be quarantined"),
    };
    assert!(!reason.is_empty());
    assert_eq!(
        quarantined.len(),
        3,
        "expected .db, -wal, and -shm to be quarantined"
    );
    for q in &quarantined {
        assert!(
            q.exists(),
            "quarantined file must be preserved: {}",
            q.display()
        );
    }
    assert!(!db_path.exists(), "corrupt db must have been moved aside");
    let latest = latest.expect("verified auto backup should be discovered");

    // 1. Invalid file chosen during recovery reports inline error and leaves dialog open.
    let bad_file = dir.path().join("invalid.db");
    std::fs::write(&bad_file, b"nope").unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut app_state = AppState::empty();
    app_state.tokio_handle = Some(rt.handle().clone());
    app_state.file_dialog = Arc::new(ScriptedFileDialog {
        open_path: Mutex::new(Some(bad_file)),
        folder_path: Mutex::new(None),
    });
    app_state.startup_recovery = Some(StartupRecoveryState {
        db_path: db_path.clone(),
        error_reason: reason.clone(),
        quarantined_paths: quarantined.clone(),
        newest_auto_backup: Some(latest.clone()),
        error_message: None,
        busy: false,
    });
    let notify = Arc::new(tokio::sync::Notify::new());
    let n_wake = Arc::clone(&notify);
    app_state.recovery_ui_wake = Some(Arc::new(move || n_wake.notify_one()));
    app_state.trigger_recovery_pick_file();
    rt.block_on(notify.notified());
    app_state.drain_storage_async_results();
    let rec = app_state.startup_recovery.as_ref().unwrap();
    assert!(!rec.busy);
    assert!(rec.error_message.as_deref().unwrap().contains("SQLite"));

    // 2. Restore newest verified backup completes recovery and brings back data.
    let completed: Arc<Mutex<Option<(DesktopStore, String)>>> = Arc::new(Mutex::new(None));
    let c_slot = Arc::clone(&completed);
    let n_done = Arc::clone(&notify);
    app_state.recovery_complete_cb = Some(Arc::new(move |store, msg| {
        *c_slot.lock().unwrap() = Some((store, msg));
        n_done.notify_one();
    }));
    app_state.trigger_recovery_restore_latest();
    rt.block_on(notify.notified());
    let (restored_store, msg) = completed
        .lock()
        .unwrap()
        .take()
        .expect("recovery completed");
    assert!(msg.contains("restored"));
    assert!(restored_store.has_job(Platform::Mostaql, "rec-1").unwrap());
    drop(restored_store);

    // 3. Start-fresh path creates a brand new empty store.
    let fresh_path = dir.path().join("fresh.db");
    app_state.startup_recovery = Some(StartupRecoveryState {
        db_path: fresh_path.clone(),
        error_reason: "SQLITE_CORRUPT".into(),
        quarantined_paths: vec![],
        newest_auto_backup: None,
        error_message: None,
        busy: false,
    });
    app_state.trigger_recovery_start_fresh();
    rt.block_on(notify.notified());
    let (fresh_store, fresh_msg) = completed.lock().unwrap().take().expect("fresh completed");
    assert!(fresh_msg.contains("fresh"));
    assert!(!fresh_store.has_job(Platform::Mostaql, "rec-1").unwrap());

    // Sanity check: restored SQLite file opens cleanly with sqlite directly.
    let check: String = Connection::open(Path::new(&db_path))
        .unwrap()
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(check, "ok");
}
