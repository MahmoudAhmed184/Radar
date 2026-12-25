use radar_core::{HealthWarning, NotificationTraySink, Platform, ScrapedJob};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{handle_shortcut_key, poll, view};
use radar_desktop::{PromptActionRequest, PromptActionSink};
use radar_storage::DesktopStore;
use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use std::sync::{Arc, Mutex};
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

#[derive(Default)]
struct RecordingPromptSink {
    calls: Mutex<Vec<RecordedCall>>,
    fail_with: Mutex<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedCall {
    job_id: i64,
    template_id: i64,
    system_prompt_id: Option<i64>,
    system: String,
    user: String,
}

impl PromptActionSink for RecordingPromptSink {
    fn execute(&self, req: &PromptActionRequest<'_>) -> Result<(), String> {
        if let Some(err) = self.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        self.calls.lock().unwrap().push(RecordedCall {
            job_id: req.job_id,
            template_id: req.template_id,
            system_prompt_id: req.system_prompt_id,
            system: req.rendered.system.clone(),
            user: req.rendered.user.clone(),
        });
        Ok(())
    }
}

fn init_demo_with_sink() -> (AppState, Arc<RecordingPromptSink>) {
    let mut s = AppState::empty();
    s.seed_demo_data();
    let sink = Arc::new(RecordingPromptSink::default());
    s.prompt_action_sink = Some(sink.clone());
    (s, sink)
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
fn prompt_split_button_menu_sink_edit_empty_state_and_manage_prompts() {
    let (mut state, sink) = init_demo_with_sink();
    // Ensure a non-default second system prompt exists so we can verify effective ID resolution.
    state.system_prompts.push(radar_core::SystemPrompt {
        id: 99,
        name: "Technical Reviewer".into(),
        prompt_text: "Be strictly technical.".into(),
        is_default: false,
        updated_at: chrono::Utc::now(),
    });
    // Mark template #2 to override system prompt #99, leaving #1 inheriting default (#1).
    let tpl1_id = state.prompt_templates[0].id;
    let tpl2_id = state.prompt_templates[1].id;
    state.prompt_templates[0].system_prompt_id = None;
    state.prompt_templates[1].system_prompt_id = Some(99);
    state.last_used_template_id = Some(tpl1_id);
    // Start job #1 unread, unbookmarked, unapplied so we prove running prompt doesn't mutate state.
    let job_id = state.selected_job_id.unwrap();
    if let Some(j) = state.jobs.iter_mut().find(|j| j.id == job_id) {
        j.is_read = false;
        j.is_bookmarked = false;
        j.is_applied = false;
    }

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Split button, divider, chevron, and explicit tooltip are present.
    assert!(has_elem(&rt, "prompt-split"));
    assert!(has_elem(&rt, "prompt-split-divider"));
    assert!(has_elem(&rt, "prompt-split-btn"));
    assert!(has_elem(&rt, "prompt-menu-btn"));
    let main_label = rt
        .elements()
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("prompt-split-btn"))
        .and_then(|e| e.label.clone())
        .unwrap_or_default();
    assert!(
        main_label.starts_with("Copy rendered prompt: "),
        "unexpected tooltip/label: {main_label}"
    );

    // Clicking main button invokes sink with resolved default system_prompt_id.
    tap(&mut rt, "prompt-split-btn");
    {
        let calls = sink.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].job_id, job_id);
        assert_eq!(calls[0].template_id, tpl1_id);
        assert_eq!(calls[0].system_prompt_id, Some(1));
        assert!(calls[0].user.contains("[[BEGIN_UNTRUSTED_TITLE]]"));
    }

    // Running a prompt must leave is_read, is_bookmarked, and is_applied untouched.
    let job = rt.state.jobs.iter().find(|j| j.id == job_id).unwrap();
    assert!(!job.is_read);
    assert!(!job.is_bookmarked);
    assert!(!job.is_applied);

    // Open chevron menu and verify inline Edit opens editor WITHOUT invoking sink.
    tap(&mut rt, "prompt-menu-btn");
    assert!(has_elem(&rt, "prompt-menu-list"));
    tap(&mut rt, &format!("prompt-menu-tpl-edit-{tpl2_id}"));
    assert!(rt.state.tpl_editor.is_some());
    assert_eq!(rt.state.tpl_editor.as_ref().unwrap().id, Some(tpl2_id));
    assert_eq!(sink.calls.lock().unwrap().len(), 1);
    rt.state.request_close_template_editor();
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    // Clicking template #2 row switches last_used_template_id and resolves override system_prompt_id = 99.
    tap(&mut rt, "prompt-menu-btn");
    tap(&mut rt, &format!("prompt-menu-tpl-{tpl2_id}"));
    assert_eq!(rt.state.last_used_template_id, Some(tpl2_id));
    {
        let calls = sink.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].template_id, tpl2_id);
        assert_eq!(calls[1].system_prompt_id, Some(99));
        assert_eq!(calls[1].system, "Be strictly technical.");
    }

    // Sink failure surfaces an error toast instead of a copy confirmation.
    *sink.fail_with.lock().unwrap() = Some("clipboard unavailable".into());
    tap(&mut rt, "prompt-split-btn");
    assert!(
        rt.state.toasts.entries().iter().any(|t| t
            .options
            .message
            .contains("Failed to copy prompt: clipboard unavailable")),
        "expected failure toast"
    );
    assert!(
        !rt.state.toasts.entries().iter().any(|t| t
            .options
            .message
            .starts_with("Copied rendered prompt:")
            && t.id == rt.state.toasts.entries().last().unwrap().id)
    );
    *sink.fail_with.lock().unwrap() = None;

    // Manage prompts… jumps to Settings -> Drafting.
    tap(&mut rt, "prompt-menu-btn");
    tap(&mut rt, "prompt-menu-manage");
    assert!(rt.state.settings_open);
    assert_eq!(rt.state.settings_tab, SettingsTab::Drafting);

    // Deleting all templates switches main AI button tooltip to "Add a prompt template" and opens editor.
    rt.state.settings_open = false;
    rt.state.prompt_templates.clear();
    rt.state.last_used_template_id = None;
    settle_frame(&mut rt);
    let empty_label = rt
        .elements()
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("prompt-split-btn"))
        .and_then(|e| e.label.clone())
        .unwrap_or_default();
    assert_eq!(empty_label, "Add a prompt template");
    tap(&mut rt, "prompt-split-btn");
    assert!(rt.state.tpl_editor.is_some());
    assert_eq!(rt.state.tpl_editor.as_ref().unwrap().id, None);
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
    let (mut s, _) = init_demo_with_sink();
    let initial_id = s.selected_job_id.unwrap();
    let keys = ["j", "k", "b", "o", "a", "t"];

    // 1. Blocked when AI dropdown menu is open.
    s.prompt_menu_open = true;
    for k in keys {
        assert!(
            !handle_shortcut_key(&mut s, &text_key(k)),
            "shortcut '{k}' should be blocked while prompt_menu_open"
        );
    }
    assert_eq!(s.selected_job_id, Some(initial_id));

    // 2. Blocked when delete confirmation dialog is open (even with Settings behind it).
    s.prompt_menu_open = false;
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

    // 5. Unblocked when no overlay/input is active: J moves selection; P does nothing.
    assert!(!handle_shortcut_key(&mut s, &text_key("p")));
    assert!(handle_shortcut_key(&mut s, &text_key("j")));
    assert_ne!(s.selected_job_id, Some(initial_id));
}
