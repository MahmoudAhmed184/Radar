use chrono::Utc;
use radar_core::{
    HealthWarning, HttpRequest, HttpResponse, HttpTransport, JobSource, NotificationDispatchMode,
    NotificationTraySink, Platform, ProposalStatus, ProposalSyncOutcome, ProposalSyncPayload,
    ScrapedJob, SyncedProposal, SystemClock, TransportError,
};
use radar_desktop::DesktopEngine;
use radar_desktop::ui::state::{
    AppState, NOTE_AUTOSAVE_DEBOUNCE_SECS, NoteSaveState, SettingsTab, SidebarView,
};
use radar_desktop::ui::unsaved::{DirtyEditor, PendingAction};
use radar_desktop::ui::{poll, view};
use radar_storage::DesktopStore;
use rune::{Env, QuitReason, QuitResponse, Runtime, TextEdit};
use std::future::Future;
use std::pin::Pin;
use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tempfile::tempdir;

struct NoopSink;
impl NotificationTraySink for NoopSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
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

struct StubTransport;
impl HttpTransport for StubTransport {
    fn get(
        &self,
        _: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send>> {
        Box::pin(async { Err(TransportError::Network("stub".into())) })
    }
}

fn exec_sql(db_path: &std::path::Path, sql: &str) {
    let status = Command::new("python3")
        .arg("-c")
        .arg("import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.commit(); c.close()")
        .arg(db_path)
        .arg(sql)
        .status()
        .expect("python3 sqlite3 helper");
    assert!(status.success(), "sqlite helper failed for: {sql}");
}

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s
}

#[track_caller]
fn tap(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element with key '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn make_scraped_job(ext_id: &str, title: &str) -> ScrapedJob {
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: ext_id.to_string(),
        title: title.to_string(),
        description: "Test job description".to_string(),
        url: format!("https://mostaql.com/project/{ext_id}"),
        budget_min: Some(300.0),
        budget_max: Some(600.0),
        currency: Some("USD".into()),
        budget_raw: Some("$300 - $600".into()),
        category: None,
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
        posted_at: Some(Utc::now()),
        posted_raw: Some("just now".into()),
        scraped_at: Utc::now(),
    }
}

fn setup_engine_with_two_jobs() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    tokio::runtime::Runtime,
    AppState,
    i64,
    i64,
) {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let transport = Arc::new(StubTransport);
    let clock = Arc::new(SystemClock);
    let sink = Arc::new(NoopSink);
    let engine = DesktopEngine::new(store.clone(), transport, clock, sink);
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let j1 = engine
        .ingest_job_with_mode(
            &make_scraped_job("job-1", "First Job"),
            JobSource::Server,
            Some(1),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .unwrap();
    let j2 = engine
        .ingest_job_with_mode(
            &make_scraped_job("job-2", "Second Job"),
            JobSource::Server,
            Some(2),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .unwrap();

    let mut state = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
    state.selected_job_id = Some(j1.id);
    state.note_job_id = None;
    state.sync_note_editor_for_selection();
    (dir, db_path, tokio_rt, state, j1.id, j2.id)
}

#[test]
fn dirty_editor_tracks_undo_commit_discard() {
    let mut ed = DirtyEditor::new("hello".to_string());
    assert!(!ed.is_dirty());
    assert_eq!(ed.saved(), "hello");

    ed.draft = "hello world".to_string();
    assert!(ed.is_dirty());

    // Undo back to saved snapshot clears dirty automatically.
    ed.draft = "hello".to_string();
    assert!(!ed.is_dirty());

    // Normalized comparison ignores surrounding whitespace.
    ed.draft = "  hello  ".to_string();
    assert!(!ed.is_dirty_by(|s| s.trim().to_string()));

    // Discard restores saved snapshot.
    ed.draft = "changed".to_string();
    ed.discard();
    assert_eq!(ed.draft, "hello");
    assert!(!ed.is_dirty());

    // Commit updates saved snapshot and clears dirty.
    ed.commit("persisted".to_string());
    assert_eq!(ed.saved(), "persisted");
    assert_eq!(ed.draft, "persisted");
    assert!(!ed.is_dirty());

    // mark_saved promotes live draft.
    ed.draft = "promoted".to_string();
    assert!(ed.is_dirty());
    ed.mark_saved();
    assert!(!ed.is_dirty());
    assert_eq!(ed.saved(), "promoted");
}

#[test]
fn filter_profile_snapshot_undo_and_order_insensitive_toggles() {
    let mut s = init_demo();
    s.open_edit_filter(1);
    assert!(!s.is_filter_draft_dirty());

    // Editing name marks dirty; undoing back clears dirty.
    let orig_name = s.draft.name.text.clone();
    s.draft.name = TextEdit::new("Modified");
    assert!(s.is_filter_draft_dirty());
    s.draft.name = TextEdit::new(format!("  {orig_name}  "));
    assert!(!s.is_filter_draft_dirty());

    // Toggling a platform off and back on pushes to end of Vec; snapshot stays clean.
    s.draft.platforms.remove(0);
    assert!(s.is_filter_draft_dirty());
    s.draft.platforms.push(Platform::Mostaql);
    assert!(!s.is_filter_draft_dirty());
}

#[test]
fn unsaved_dialog_stay_discard_save_success_and_save_error() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // 1. Filter Profile: dirty close opens dialog; Stay keeps edits intact.
    rt.update(|s, _| {
        s.open_edit_filter(1);
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let orig_name = rt.state.profiles[0].name.clone();
    rt.update(|s, _| {
        s.draft.name = TextEdit::new("Unsaved Filter Name");
    });
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "ff-cancel-btn");
    assert!(rt.state.unsaved_dialog.is_some());
    assert!(has_elem(&rt, "unsaved-changes-dialog"));
    tap(&mut rt, "unsaved-stay-btn");
    assert!(rt.state.unsaved_dialog.is_none());
    assert!(rt.state.filter_form_open);
    assert_eq!(rt.state.draft.name.text, "Unsaved Filter Name");

    // 2. Discard reverts draft and completes CloseModal.
    tap(&mut rt, "ff-cancel-btn");
    tap(&mut rt, "unsaved-discard-btn");
    assert!(rt.state.unsaved_dialog.is_none());
    assert!(!rt.state.filter_form_open);
    assert_eq!(rt.state.draft.name.text, orig_name);
    assert_eq!(rt.state.profiles[0].name, orig_name);

    // 3. Save with invalid number closes ONLY the prompt, retains edits, shows inline error.
    rt.update(|s, _| {
        s.open_edit_filter(1);
        s.draft.min_budget = TextEdit::new("not-a-number");
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "ff-cancel-btn");
    tap(&mut rt, "unsaved-save-btn");
    assert!(rt.state.unsaved_dialog.is_none());
    assert!(rt.state.filter_form_open);
    assert_eq!(rt.state.draft.min_budget.text, "not-a-number");
    assert!(rt.state.filter_form_error.is_some());

    // 4. Fixing value and clicking Save commits changes and executes CloseModal.
    rt.update(|s, _| {
        s.draft.min_budget = TextEdit::new("250");
    });
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "ff-cancel-btn");
    tap(&mut rt, "unsaved-save-btn");
    assert!(rt.state.unsaved_dialog.is_none());
    assert!(!rt.state.filter_form_open);
    assert_eq!(rt.state.profiles[0].min_budget, Some(250.0));

    // 5. System Prompt editor: closing with invalid empty name auto-attempts save, toasts error, and closes.
    rt.state.open_settings(SettingsTab::Prompts);
    rt.state.open_edit_system_prompt_editor(1);
    rt.state.sys_prompt_editor.as_mut().unwrap().name = TextEdit::new("   ");
    rt.state.request_close_system_prompt_editor();
    assert!(rt.state.unsaved_dialog.is_none());
    assert!(rt.state.sys_prompt_editor.is_none());

    // 6. Prompt Template editor: closing with valid edits auto-saves immediately.
    rt.state.open_edit_template_editor(1);
    rt.state.tpl_editor.as_mut().unwrap().body = TextEdit::new("Saved on close body");
    rt.state.request_close_template_editor();
    assert!(rt.state.unsaved_dialog.is_none());
    assert!(rt.state.tpl_editor.is_none());
    assert_eq!(rt.state.prompt_templates[0].body, "Saved on close body");
}

#[test]
fn switch_item_settings_tab_and_sidebar_view_guards() {
    let mut s = init_demo();

    // Filter profile SwitchItem { id: "2" }.
    s.open_edit_filter(1);
    s.draft.name = TextEdit::new("Edited #1");
    s.open_edit_filter(2);
    assert_eq!(
        s.unsaved_dialog.as_ref().unwrap().pending,
        PendingAction::SwitchItem { id: "2".into() }
    );
    s.resolve_unsaved_discard();
    assert!(s.filter_form_open);
    assert_eq!(s.draft.id, 2);
    assert_eq!(s.profiles[0].name, "Rust & Systems");

    // Settings tab switch while SystemPrompt editor is dirty auto-saves and switches without dialog.
    s.close_filter_form();
    s.open_settings(SettingsTab::Prompts);
    s.open_edit_system_prompt_editor(1);
    s.sys_prompt_editor.as_mut().unwrap().body = TextEdit::new("Dirty prompt body");
    s.request_switch_settings_tab(SettingsTab::Appearance);
    assert!(s.unsaved_dialog.is_none());
    assert!(s.sys_prompt_editor.is_none());
    assert_eq!(s.settings_tab, SettingsTab::Appearance);
    assert_eq!(s.system_prompts[0].prompt_text, "Dirty prompt body");

    // Sidebar view switch while Filter Profile is dirty.
    s.open_edit_filter(1);
    s.draft.name = TextEdit::new("Rename before switch");
    s.set_sidebar_view(SidebarView::Bookmarked);
    assert_eq!(
        s.unsaved_dialog.as_ref().unwrap().pending,
        PendingAction::SwitchSidebarView(SidebarView::Bookmarked)
    );
    s.resolve_unsaved_discard();
    assert!(!s.filter_form_open);
    assert_eq!(s.sidebar_view, SidebarView::Bookmarked);
}

#[test]
fn close_to_tray_vs_quit_guard_behavior() {
    let reopen_count = Arc::new(AtomicUsize::new(0));
    let mut s = init_demo();
    let c = Arc::clone(&reopen_count);
    s.reopen_window = Some(Arc::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));

    // Clean state allows immediate quit.
    assert!(s.prepare_quit());
    assert!(s.unsaved_dialog.is_none());
    assert_eq!(reopen_count.load(Ordering::SeqCst), 0);

    // Dirty Filter Profile: close-to-tray does not open dialog or clear drafts.
    s.open_edit_filter(1);
    s.draft.name = TextEdit::new("Tray preserved draft");
    assert!(s.unsaved_dialog.is_none());
    assert_eq!(s.draft.name.text, "Tray preserved draft");

    // Actual Quit reopens window and opens Unsaved changes dialog with QuitApp.
    assert!(!s.prepare_quit());
    assert_eq!(reopen_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        s.unsaved_dialog.as_ref().unwrap().pending,
        PendingAction::QuitApp
    );

    // Resolving via Discard sets quit_now_requested so poll issues tx.quit().
    s.resolve_unsaved_discard();
    assert!(s.take_quit_now_request());

    // Note flush failure aborts quit, reopens window, and expands failing note.
    let (_dir, db_path, _rt, mut live, j1, _j2) = setup_engine_with_two_jobs();
    let c2 = Arc::clone(&reopen_count);
    live.reopen_window = Some(Arc::new(move || {
        c2.fetch_add(1, Ordering::SeqCst);
    }));
    exec_sql(
        &db_path,
        "CREATE TRIGGER fail_note_update BEFORE UPDATE OF notes ON jobs
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );
    live.note_popover_open = false;
    live.note_editor = TextEdit::new("Important note");
    live.on_note_editor_changed();
    assert!(!live.prepare_quit());
    assert_eq!(reopen_count.load(Ordering::SeqCst), 2);
    assert_eq!(live.selected_job_id, Some(j1));
    assert!(live.note_popover_open);
    assert_eq!(live.note_save_state, NoteSaveState::SaveFailed);
    assert!(live.unsaved_dialog.is_none());
    assert!(live.toasts.entries().is_empty());
}

#[test]
fn private_notes_debounce_600ms_blur_switch_and_failed_flush_retry() {
    let (_dir, db_path, _tokio_rt, state, j1, j2) = setup_engine_with_two_jobs();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Open note popover and type text -> Unsaved + debounced.
    rt.state.note_popover_open = true;
    rt.state.note_editor = TextEdit::new("Debounced note");
    rt.state.on_note_editor_changed();
    assert_eq!(rt.state.note_save_state, NoteSaveState::Unsaved);

    // Arm timer via poll at t=1.0; at t=1.59 (590ms) it must still be Unsaved.
    rt.update(|s, tx| {
        s.poll_note_autosave(1.0, tx);
    });
    rt.update(|s, tx| {
        s.poll_note_autosave(1.59, tx);
    });
    assert_eq!(rt.state.note_save_state, NoteSaveState::Unsaved);
    assert_eq!(
        rt.state.jobs.iter().find(|j| j.id == j1).unwrap().notes,
        None
    );

    // Undo back to saved value cancels debounce and returns to Clean.
    rt.state.note_editor = TextEdit::new("   ");
    rt.state.on_note_editor_changed();
    assert_eq!(rt.state.note_save_state, NoteSaveState::Clean);
    rt.update(|s, tx| {
        s.poll_note_autosave(2.0, tx);
    });
    assert_eq!(rt.state.note_save_state, NoteSaveState::Clean);

    // Type again and advance full 600ms -> Saved!
    rt.state.note_editor = TextEdit::new("Saved after 600ms");
    rt.state.on_note_editor_changed();
    rt.update(|s, tx| {
        s.poll_note_autosave(2.0, tx);
    });
    rt.update(|s, tx| {
        s.poll_note_autosave(2.0 + NOTE_AUTOSAVE_DEBOUNCE_SECS, tx);
    });
    assert_eq!(rt.state.note_save_state, NoteSaveState::Saved);
    assert_eq!(
        rt.state
            .jobs
            .iter()
            .find(|j| j.id == j1)
            .unwrap()
            .notes
            .as_deref(),
        Some("Saved after 600ms")
    );

    // Switching jobs with valid flush saves synchronously and moves to j2.
    rt.state.note_editor = TextEdit::new("Flushed before switch");
    rt.state.on_note_editor_changed();
    rt.state.select_job(j2);
    assert_eq!(rt.state.selected_job_id, Some(j2));
    assert_eq!(
        rt.state
            .jobs
            .iter()
            .find(|j| j.id == j1)
            .unwrap()
            .notes
            .as_deref(),
        Some("Flushed before switch")
    );

    // Simulate SQLite write failure via BEFORE UPDATE trigger.
    exec_sql(
        &db_path,
        "CREATE TRIGGER fail_note_update BEFORE UPDATE OF notes ON jobs
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );
    rt.state.note_popover_open = true;
    rt.state.note_editor = TextEdit::new("Must not lose this");
    rt.state.on_note_editor_changed();
    rt.state.select_job(j1);

    // Job switch aborted, error shown inline with Retry button, NO toast emitted.
    assert_eq!(rt.state.selected_job_id, Some(j2));
    assert_eq!(rt.state.note_editor.text, "Must not lose this");
    assert_eq!(rt.state.note_save_state, NoteSaveState::SaveFailed);
    assert!(rt.state.note_save_error.is_some());
    assert!(rt.state.toasts.entries().is_empty());
    rt.frame(1.0 / 60.0);
    assert!(has_elem(&rt, "note-status-failed"));
    assert!(has_elem(&rt, "note-retry-btn"));

    // Clear trigger and click Retry -> saves cleanly and unlocks job switch.
    exec_sql(&db_path, "DROP TRIGGER fail_note_update;");
    tap(&mut rt, "note-retry-btn");
    assert_eq!(rt.state.note_save_state, NoteSaveState::Saved);
    assert!(rt.state.note_save_error.is_none());
    rt.state.select_job(j1);
    assert_eq!(rt.state.selected_job_id, Some(j1));
    assert_eq!(
        rt.state
            .jobs
            .iter()
            .find(|j| j.id == j2)
            .unwrap()
            .notes
            .as_deref(),
        Some("Must not lose this")
    );
}

#[test]
fn close_to_tray_and_session_end_flush_job_and_proposal_notes_to_sqlite() {
    let (_dir, db_path, _rt, mut state, j1, _j2) = setup_engine_with_two_jobs();
    let store = DesktopStore::open(&db_path).unwrap();
    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![SyncedProposal {
                external_bid_id: Some("bid-9001".into()),
                external_job_id: Some("unrelated-job-999".into()),
                project_title: Some("Independent Proposal".into()),
                project_url: Some("https://mostaql.com/project/999".into()),
                status: ProposalStatus::Pending,
                raw_status: Some("قيد الانتظار".into()),
                bid_amount: Some(400.0),
                currency: Some("USD".into()),
                duration_days: Some(7),
                body: Some("Proposal body".into()),
                submitted_at: Some(Utc::now()),
            }],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    let prop_id = store.list_proposals(true).unwrap()[0].id;
    state.reload_from_store();
    state.selected_job_id = Some(j1);
    state.sync_note_editor_for_selection();
    state.selected_sent_id = Some(prop_id);
    state.sync_proposal_note_editor_for_selection();

    // 1. Close-to-tray (`on_window_closed`) flushes both job and proposal debounced notes.
    state.window_open = true;
    state.note_editor = TextEdit::new("Job note flushed on tray close");
    state.on_note_editor_changed();
    state.proposal_note_editor = TextEdit::new("Proposal note flushed on tray close");
    state.on_proposal_note_editor_changed();
    assert_eq!(state.note_save_state, NoteSaveState::Unsaved);
    assert_eq!(state.proposal_note_save_state, NoteSaveState::Unsaved);

    state.on_window_closed();
    assert!(!state.window_open);
    assert_eq!(state.note_save_state, NoteSaveState::Saved);
    assert_eq!(state.proposal_note_save_state, NoteSaveState::Saved);
    let jobs_after_close = store
        .list_jobs(radar_storage::JobListFilter::AllVisible, None, 20)
        .unwrap();
    assert_eq!(
        jobs_after_close
            .iter()
            .find(|j| j.id == j1)
            .unwrap()
            .notes
            .as_deref(),
        Some("Job note flushed on tray close")
    );
    let props_after_close = store.list_proposals(true).unwrap();
    assert_eq!(
        props_after_close
            .iter()
            .find(|p| p.id == prop_id)
            .unwrap()
            .notes
            .as_deref(),
        Some("Proposal note flushed on tray close")
    );

    // 2. `QuitReason::SessionEnd` flushes both job and proposal debounced notes and quits.
    state.note_editor = TextEdit::new("Job note flushed on session end");
    state.on_note_editor_changed();
    state.proposal_note_editor = TextEdit::new("Proposal note flushed on session end");
    state.on_proposal_note_editor_changed();
    assert_eq!(
        state.handle_quit_request(QuitReason::SessionEnd),
        QuitResponse::Quit
    );
    let jobs_after_session = store
        .list_jobs(radar_storage::JobListFilter::AllVisible, None, 20)
        .unwrap();
    assert_eq!(
        jobs_after_session
            .iter()
            .find(|j| j.id == j1)
            .unwrap()
            .notes
            .as_deref(),
        Some("Job note flushed on session end")
    );
    let props_after_session = store.list_proposals(true).unwrap();
    assert_eq!(
        props_after_session
            .iter()
            .find(|p| p.id == prop_id)
            .unwrap()
            .notes
            .as_deref(),
        Some("Proposal note flushed on session end")
    );
}
