use radar_core::PersonaLanguage;
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::unsaved::{PendingAction, UnsavedEditorKind};
use radar_desktop::ui::{poll, view};
use rune::{Env, Runtime, TextEdit};

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s
}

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

fn assert_no_oob_or_zero_interactive(rt: &Runtime<AppState>, width: f32, height: f32) {
    let elements = rt.elements();
    let in_vp = |x: f32, y: f32, w: f32, h: f32| {
        x >= -1.0 && y >= -1.0 && x + w <= width + 1.0 && y + h <= height + 1.0
    };
    let is_clipped = |mut idx: usize| {
        while let Some(up) = elements[idx].parent {
            let p = &elements[up];
            let [px, py, pw, ph] = p.rect;
            if p.clips && in_vp(px, py, pw, ph) {
                return true;
            }
            idx = up;
        }
        false
    };
    for (idx, el) in elements.iter().enumerate() {
        if el.exiting {
            continue;
        }
        let [x, y, w, h] = el.rect;
        if matches!(el.role, "button" | "tab" | "switch" | "checkbox") {
            assert!(
                w > 0.0 && h > 0.0,
                "zero-size interactive {:?} ({:?}): {:?}",
                el.key,
                el.label,
                el.rect
            );
        }
        if !in_vp(x, y, w, h) && !is_clipped(idx) {
            panic!(
                "OOB element {:?} ({:?}) at {width}x{height}: {:?}",
                el.key, el.label, el.rect
            );
        }
    }
}

#[test]
fn settings_templates_personas_render_cleanly_at_960x620_and_1280x800() {
    for (w, h, dark) in [(960.0, 620.0, true), (1280.0, 800.0, false)] {
        let mut s = init_demo();
        s.theme_mode = if dark {
            radar_core::ThemeMode::Dark
        } else {
            radar_core::ThemeMode::Light
        };
        s.open_settings(SettingsTab::Templates);
        let mut rt = Runtime::new(
            s,
            view,
            (w, h),
            Env {
                system_dark: dark,
                scale: 1.0,
            },
        );
        rt.poll = Some(poll);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(has_elem(&rt, "settings-personas-section"));
        assert!(has_elem(&rt, "new-persona-open-btn"));
        assert_no_oob_or_zero_interactive(&rt, w, h);
    }
}

#[test]
fn persona_crud_delete_guards_unsaved_guard_and_shortcut_blocking() {
    let mut s = init_demo();
    s.open_settings(SettingsTab::Templates);
    let default_id = s.default_persona().unwrap().id.clone();
    let other_id = s
        .personas
        .iter()
        .find(|p| !p.is_default)
        .unwrap()
        .id
        .clone();

    // Deleting active default when >1 exist is blocked with clear feedback.
    s.delete_persona_now(&default_id);
    assert_eq!(s.personas.len(), 2);
    assert!(
        s.persona_error
            .as_deref()
            .is_some_and(|e| e.contains("default"))
    );

    // Shortcut blocking + Unsaved changes guard for persona editor.
    s.open_new_persona_editor();
    assert!(s.should_block_single_key_shortcuts());
    s.persona_editor.as_mut().unwrap().name = TextEdit::new("Database Tuning");
    s.persona_editor.as_mut().unwrap().language = PersonaLanguage::Ar;
    s.request_close_persona_editor();
    assert!(matches!(
        s.unsaved_dialog.as_ref().map(|d| (d.editor, &d.pending)),
        Some((UnsavedEditorKind::Persona, PendingAction::CloseModal))
    ));
    s.cancel_unsaved_dialog();

    // Switching to another persona UUID while dirty triggers SwitchItem { id: String }.
    s.open_edit_persona_editor(&other_id);
    assert!(matches!(
        s.unsaved_dialog.as_ref().map(|d| &d.pending),
        Some(PendingAction::SwitchItem { id }) if id == &other_id
    ));
    s.resolve_unsaved_save();
    assert_eq!(s.personas.len(), 3);
    assert_eq!(
        s.persona_editor.as_ref().and_then(|e| e.id.as_deref()),
        Some(other_id.as_str())
    );
    s.request_close_persona_editor();
    assert!(s.persona_editor.is_none());

    // Open composer targeting `other_id`, then delete `other_id`: selector resets to default.
    s.open_composer_for_job(1);
    s.set_composer_persona(other_id.clone());
    assert_eq!(
        s.composer.as_ref().and_then(|c| c.persona_id.as_deref()),
        Some(other_id.as_str())
    );
    s.delete_persona_now(&other_id);
    assert_eq!(
        s.composer.as_ref().and_then(|c| c.persona_id.as_deref()),
        Some(default_id.as_str())
    );

    // Delete the remaining non-default persona, then verify last-persona guard blocks deletion.
    let third_id = s
        .personas
        .iter()
        .find(|p| !p.is_default)
        .unwrap()
        .id
        .clone();
    s.delete_persona_now(&third_id);
    assert_eq!(s.personas.len(), 1);
    s.delete_persona_now(&default_id);
    assert_eq!(s.personas.len(), 1);
    assert!(
        s.persona_error
            .as_deref()
            .is_some_and(|e| e.contains("last remaining"))
    );
}

#[test]
fn composer_persona_picker_is_per_draft_and_keeps_prompt_private() {
    let mut s = init_demo();
    let default_id = s.default_persona().unwrap().id.clone();
    let rust_persona = s.personas.iter().find(|p| !p.is_default).unwrap().clone();
    let unused_persona = s.personas.iter().find(|p| p.is_default).unwrap().clone();

    s.open_composer_for_job(1);
    assert_eq!(
        s.composer.as_ref().and_then(|c| c.persona_id.as_deref()),
        Some(default_id.as_str())
    );

    // Override persona for this draft only — global default must stay unchanged.
    s.set_composer_persona(rust_persona.id.clone());
    assert_eq!(s.default_persona().unwrap().id, default_id);

    let prompt = &s.composer.as_ref().unwrap().preview_prompt;
    assert!(prompt.contains("Language: English (en)"));
    assert!(prompt.contains(&rust_persona.experience));
    assert!(prompt.contains(&rust_persona.portfolio));
    assert!(prompt.contains(&rust_persona.tone));
    // Privacy contract: never emit persona ID, name, or unused persona contents.
    assert!(!prompt.contains(&rust_persona.id));
    assert!(!prompt.contains(&rust_persona.name));
    assert!(!prompt.contains(&unused_persona.id));
    assert!(!prompt.contains(&unused_persona.name));
    assert!(!prompt.contains(&unused_persona.experience));

    // Closing composer with non-empty body persists persona_id and persona_name snapshot.
    s.composer.as_mut().unwrap().body = TextEdit::new("Draft with Rust persona");
    s.close_composer();
    let saved = s
        .all_drafts
        .iter()
        .find(|d| d.draft_text == "Draft with Rust persona")
        .unwrap();
    assert_eq!(saved.persona_id.as_deref(), Some(rust_persona.id.as_str()));
    assert_eq!(
        saved.persona_name.as_deref(),
        Some(rust_persona.name.as_str())
    );

    // Render composer dialog and confirm persona picker element is mounted cleanly.
    s.open_composer_for_job(1);
    let mut rt = Runtime::new(
        s,
        view,
        (960.0, 620.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.poll = Some(poll);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "composer-persona-row"));
    assert!(has_elem(&rt, "composer-persona-select-trigger"));
    assert_no_oob_or_zero_interactive(&rt, 960.0, 620.0);
    tap(&mut rt, "composer-close-btn");
}
