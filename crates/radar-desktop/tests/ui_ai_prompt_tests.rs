use radar_core::{HealthWarning, NotificationTraySink, Platform, ScrapedJob};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{handle_shortcut_key, poll, view};
use radar_storage::DesktopStore;
use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use std::sync::Arc;
use tempfile::tempdir;

struct NoopTraySink;
impl NotificationTraySink for NoopTraySink {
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

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s
}

fn settle_frame(rt: &mut Runtime<AppState>) {
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    settle_frame(rt);
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element with key '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    settle_frame(rt);
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn key_event(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods::default(),
    }
}

fn text_key(ch: &str) -> KeyEvent {
    key_event(Key::Text(ch.to_string()))
}

#[test]
fn settings_crud_validation_delete_confirmation_and_command_palette_manage_prompts() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ui_prompts.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let mut state = AppState::empty();
    state.seed_demo_data();
    // Swap in a real SQLite-backed store via a minimal DesktopEngine so CRUD persists.
    let transport = Arc::new(radar_core::WreqTransport::plain_local().unwrap());
    let clock = Arc::new(radar_core::SystemClock);
    let sink = Arc::new(NoopTraySink);
    let engine = radar_desktop::DesktopEngine::new(store.clone(), transport, clock, sink);
    state.engine = Some(engine);
    state.reload_ai_from_store();

    let env = Env::default();
    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Command palette "Manage prompts…" jumps directly to Settings -> Drafting.
    rt.state.cmd_palette_open = true;
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "cmd-manage-prompts");
    assert!(rt.state.settings_open);
    assert_eq!(rt.state.settings_tab, SettingsTab::Drafting);

    // Inline validation: blank fields and duplicate case-insensitive names fail.
    rt.state.open_new_template_editor();
    assert!(rt.state.try_save_template_editor().is_err());
    assert!(
        rt.state
            .tpl_editor
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .is_some()
    );
    let existing_name = rt.state.prompt_templates[0].name.clone();
    {
        let ed = rt.state.tpl_editor.as_mut().unwrap();
        ed.name = TextEdit::new(existing_name.to_uppercase());
        ed.body = TextEdit::new("Body {title}");
    }
    assert!(rt.state.try_save_template_editor().is_err());

    // Recasing own name succeeds.
    let own_id = rt.state.prompt_templates[0].id;
    rt.state.request_close_template_editor();
    rt.state.resolve_unsaved_discard();
    rt.state.open_edit_template_editor(own_id);
    rt.state.tpl_editor.as_mut().unwrap().name = TextEdit::new(existing_name.to_lowercase());
    assert!(rt.state.try_save_template_editor().is_ok());
    assert_eq!(
        rt.state.prompt_templates[0].name,
        existing_name.to_lowercase()
    );

    // Deleting a template requires confirmation and persists to SQLite immediately.
    let delete_id = rt.state.prompt_templates[1].id;
    rt.state.request_delete_prompt_template(delete_id);
    assert!(rt.state.confirm_delete_prompt_template.is_some());
    settle_frame(&mut rt);
    assert!(has_elem(&rt, "confirm-delete-prompt-template-dialog"));
    tap(&mut rt, "confirm-delete-tpl-ok");
    assert!(!rt.state.prompt_templates.iter().any(|t| t.id == delete_id));
    assert!(
        !store
            .list_prompt_templates()
            .unwrap()
            .iter()
            .any(|t| t.id == delete_id)
    );

    // Restore defaults reports exact restored count and repeat reports already present.
    rt.state.restore_default_prompts_now();
    settle_frame(&mut rt);
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|t| t.options.message.contains("Restored 1 default"))
    );
    rt.state.restore_default_prompts_now();
    settle_frame(&mut rt);
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|t| t.options.message == "All default prompts are already present")
    );
}

#[test]
fn single_key_shortcuts_blocked_and_escape_dismisses_topmost_only() {
    let mut s = init_demo();
    let initial_id = s.selected_job_id.unwrap();
    let keys = ["j", "k", "b", "o", "a", "p", "t"];

    // 1. Blocked when Apply dropdown menu is open.
    s.apply_menu_open = true;
    for k in keys {
        assert!(
            !handle_shortcut_key(&mut s, &text_key(k)),
            "shortcut '{k}' should be blocked while apply_menu_open"
        );
    }
    assert_eq!(s.selected_job_id, Some(initial_id));

    // 2. Blocked when delete confirmation dialog is open (even with Settings behind it).
    s.apply_menu_open = false;
    s.settings_open = true;
    s.confirm_delete_prompt_template = Some((1, "Standard".into()));
    for k in keys {
        assert!(
            !handle_shortcut_key(&mut s, &text_key(k)),
            "shortcut '{k}' should be blocked while delete confirm is open"
        );
    }

    // Escape closes ONLY the topmost overlay (delete confirm), leaving Settings open.
    assert!(handle_shortcut_key(&mut s, &key_event(Key::Escape)));
    assert!(s.confirm_delete_prompt_template.is_none());
    assert!(s.settings_open);

    // Next Escape closes Settings.
    assert!(handle_shortcut_key(&mut s, &key_event(Key::Escape)));
    assert!(!s.settings_open);

    // 3. Blocked when any text input is focused.
    s.search_query.focused = true;
    for k in keys {
        assert!(
            !handle_shortcut_key(&mut s, &text_key(k)),
            "shortcut '{k}' should be blocked while search_query focused"
        );
    }
    s.search_query.focused = false;

    s.note_editor.focused = true;
    for k in keys {
        assert!(
            !handle_shortcut_key(&mut s, &text_key(k)),
            "shortcut '{k}' should be blocked while note_editor focused"
        );
    }
    s.note_editor.focused = false;

    // 4. Nested Escape order: delete confirm -> editor modal -> Settings.
    s.settings_open = true;
    s.open_new_template_editor();
    s.confirm_delete_system_prompt = Some((2, "Custom".into()));
    assert!(handle_shortcut_key(&mut s, &key_event(Key::Escape)));
    assert!(s.confirm_delete_system_prompt.is_none());
    assert!(s.tpl_editor.is_some());
    assert!(s.settings_open);
    assert!(handle_shortcut_key(&mut s, &key_event(Key::Escape)));
    assert!(s.tpl_editor.is_none());
    assert!(s.settings_open);
    assert!(handle_shortcut_key(&mut s, &key_event(Key::Escape)));
    assert!(!s.settings_open);

    // 5. Unblocked when no overlay/input is active: P opens Composer (Escape closes it); J moves selection (#63).
    assert!(handle_shortcut_key(&mut s, &text_key("p")));
    assert!(s.composer.is_some());
    assert!(handle_shortcut_key(&mut s, &key_event(Key::Escape)));
    assert!(s.composer.is_none());
    assert!(handle_shortcut_key(&mut s, &text_key("j")));
    assert_ne!(s.selected_job_id, Some(initial_id));
}

struct RecordingUrlLauncher {
    opened: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl radar_desktop::UrlLauncher for RecordingUrlLauncher {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.opened.lock().unwrap().push(url.to_string());
        Ok(())
    }
}

#[test]
fn single_key_job_shortcuts_guarded_by_sidebar_view_and_proposal_note_popover() {
    use radar_desktop::ui::state::{ApplicationsTab, SidebarView};

    let mut s = init_demo();
    let opened_urls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    s.url_launcher = std::sync::Arc::new(RecordingUrlLauncher {
        opened: std::sync::Arc::clone(&opened_urls),
    });

    let job_id = s.selected_job_id.expect("initial selected job");
    let was_bookmarked = s
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .unwrap()
        .is_bookmarked;
    let was_tracked = s.is_job_tracked(s.jobs.iter().find(|j| j.id == job_id).unwrap());

    // 1. In Analytics, Applications, and Notes, J/K/B/T/O/A must not mutate hidden Inbox jobs.
    for view_kind in [
        SidebarView::Analytics,
        SidebarView::Applications,
        SidebarView::Notes,
    ] {
        s.sidebar_view = view_kind;
        for key in ["j", "k", "b", "t", "o", "a"] {
            assert!(
                !handle_shortcut_key(&mut s, &text_key(key)),
                "shortcut '{key}' must be ignored in {view_kind:?}"
            );
        }
        assert_eq!(s.selected_job_id, Some(job_id));
        let job = s.jobs.iter().find(|j| j.id == job_id).unwrap();
        assert_eq!(job.is_bookmarked, was_bookmarked);
        assert_eq!(s.is_job_tracked(job), was_tracked);
        assert!(
            opened_urls.lock().unwrap().is_empty(),
            "'o' must not launch browser in {view_kind:?}"
        );
    }

    // 2. When proposal_note_popover_open is true (even if editor is unfocused), all single-key
    // shortcuts including 'n' are blocked.
    s.sidebar_view = SidebarView::Applications;
    s.applications_tab = ApplicationsTab::Sent;
    s.selected_sent_id = s.sent_applications.first().map(|p| p.id);
    s.proposal_note_popover_open = true;
    s.proposal_note_editor.focused = false;
    assert!(s.should_block_single_key_shortcuts());
    for key in ["j", "k", "b", "t", "o", "a", "n"] {
        assert!(
            !handle_shortcut_key(&mut s, &text_key(key)),
            "shortcut '{key}' must be blocked while proposal_note_popover_open"
        );
    }
    s.proposal_note_popover_open = false;

    // 3. In job-inspector views (Inbox, Bookmarked, Tracked), job shortcuts remain active.
    s.sidebar_view = SidebarView::Inbox;
    assert!(handle_shortcut_key(&mut s, &text_key("o")));
    assert_eq!(opened_urls.lock().unwrap().len(), 1);
    assert!(handle_shortcut_key(&mut s, &text_key("b")));
    assert_ne!(
        s.jobs
            .iter()
            .find(|j| j.id == job_id)
            .unwrap()
            .is_bookmarked,
        was_bookmarked
    );
    assert!(handle_shortcut_key(&mut s, &text_key("t")));
    assert_ne!(
        s.is_job_tracked(s.jobs.iter().find(|j| j.id == job_id).unwrap()),
        was_tracked
    );
}
