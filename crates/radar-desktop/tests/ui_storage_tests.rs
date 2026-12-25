use chrono::Utc;
use radar_core::{
    AutoVacuumMode, CleanupPreview, MonitoringMode, SettingsImportMode, SettingsImportPreview,
    ThemeMode,
};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::view;
use rune::{Env, Runtime};

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn is_within(all: &[rune::ElementInfo], parent_idx: usize, mut idx: usize) -> bool {
    if idx == parent_idx {
        return true;
    }
    while let Some(up) = all[idx].parent {
        if up == parent_idx {
            return true;
        }
        idx = up;
    }
    false
}

fn text_inside(rt: &Runtime<AppState>, parent_key: &str) -> String {
    let all = rt.elements();
    let p = all
        .iter()
        .position(|e| e.key.as_deref() == Some(parent_key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing parent '{parent_key}'"));
    all.iter()
        .enumerate()
        .filter(|(i, e)| !e.exiting && is_within(&all, p, *i))
        .flat_map(|(_, e)| {
            [e.text.as_deref(), e.label.as_deref()]
                .into_iter()
                .flatten()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn elem_of(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key '{key}'"))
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

#[test]
fn storage_data_section_renders_controls_without_raw_table_names() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    s.monitoring_mode = MonitoringMode::Radar;
    s.auto_vacuum_mode = AutoVacuumMode::Incremental;
    s.open_settings(SettingsTab::Storage);

    let mut rt = Runtime::new(s, view, (1220.0, 760.0), env);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    for key in [
        "storage-export-settings-btn",
        "storage-import-settings-btn",
        "storage-export-desktop-backup-btn",
        "storage-export-server-backup-btn",
        "storage-cleanup-cutoff-seg",
        "storage-cleanup-history-btn",
    ] {
        assert!(has_elem(&rt, key), "missing Storage control '{key}'");
    }

    let txt = text_inside(&rt, "settings-modal-body");
    assert!(txt.contains("Local storage"));
    assert!(txt.contains("Data"));
    assert!(txt.contains("SQLite WAL"));
    assert!(txt.contains("KWallet"));
    assert!(txt.contains("Incremental vacuum"));
    for forbidden in [
        "past_proposals",
        "system_prompts",
        "prompt_templates",
        "ai_settings",
        "proposal_sync_state",
        "filter_profiles",
        "tracked_jobs",
    ] {
        assert!(
            !txt.contains(forbidden),
            "raw table name '{forbidden}' leaked into Settings -> Storage"
        );
    }

    // Outside Radar mode, server backup button is disabled, and legacy NONE wording is accurate.
    let mut s_local = init_demo();
    s_local.monitoring_mode = MonitoringMode::Local;
    s_local.auto_vacuum_mode = AutoVacuumMode::None;
    s_local.open_settings(SettingsTab::Storage);
    let mut rt_local = Runtime::new(s_local, view, (1220.0, 760.0), env);
    for _ in 0..4 {
        rt_local.frame(1.0 / 60.0);
    }
    assert!(elem_of(&rt_local, "storage-export-server-backup-btn").disabled);
    let legacy_txt = text_inside(&rt_local, "settings-modal-body");
    assert!(legacy_txt.contains("Standard mode"));
    assert!(legacy_txt.contains("may not shrink immediately"));
}

#[test]
fn import_settings_and_cleanup_dialogs_render_counts_and_modes() {
    let env = Env {
        system_dark: false,
        scale: 1.0,
    };
    let mut s = init_demo();
    s.theme_mode = ThemeMode::Light;
    let export = radar_core::SettingsExport {
        schema_version: 1,
        exported_at: Utc::now(),
        theme_mode: ThemeMode::Light,
        alerts_paused: false,
        quiet_hours_config: radar_core::QuietHoursConfig::default(),
        monitoring_mode: MonitoringMode::Radar,
        platform_preferences: Vec::new(),
        filter_profiles: Vec::new(),
        price_position_pct: 0,
        extra_days: 0,
        personas: Vec::new(),
        default_persona_id: None,
    };
    s.pending_settings_import = Some((
        export,
        SettingsImportPreview {
            schema_version: 1,
            exported_at: Utc::now(),
            incoming_profile_count: 3,
            merge_replaced_count: 1,
            merge_added_count: 2,
            replace_added_count: 3,
            replace_removed_count: 4,
            incoming_persona_count: 2,
            persona_merge_replaced_count: 1,
            persona_merge_added_count: 1,
            persona_replace_added_count: 2,
            persona_replace_removed_count: 1,
            persona_merge_exceeds_limit: false,
        },
    ));
    s.import_settings_mode = SettingsImportMode::Merge;
    assert!(s.has_open_modal());

    let mut rt = Runtime::new(s, view, (1220.0, 760.0), env);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let merge_txt = text_inside(&rt, "import-settings-dialog-body");
    assert!(merge_txt.contains("2 added, 1 replaced"));
    tap(&mut rt, "import-mode-replace");
    let replace_txt = text_inside(&rt, "import-settings-dialog-body");
    assert!(replace_txt.contains("3 profiles imported (4 removed)"));
    tap(&mut rt, "import-settings-cancel");
    assert!(rt.state.pending_settings_import.is_none());

    // Cleanup history confirmation dialog renders protection counts.
    let mut s_cleanup = init_demo();
    s_cleanup.theme_mode = ThemeMode::Light;
    s_cleanup.pending_cleanup_preview = Some(CleanupPreview {
        cutoff_days: 90,
        cutoff_at: Utc::now(),
        total_jobs: 25,
        eligible_to_delete: 5,
        protected_old_count: 6,
        protected_bookmarked: 1,
        protected_applied: 1,
        protected_noted: 1,
        protected_tracked: 1,
        protected_proposal_linked: 1,
        protected_active_draft: 1,
        auto_vacuum: AutoVacuumMode::None,
    });
    let mut rt_cleanup = Runtime::new(s_cleanup, view, (1220.0, 760.0), env);
    for _ in 0..4 {
        rt_cleanup.frame(1.0 / 60.0);
    }
    let cleanup_txt = text_inside(&rt_cleanup, "cleanup-history-dialog-body");
    assert!(cleanup_txt.contains("5 job(s)"));
    assert!(cleanup_txt.contains("Protected old jobs (6)"));
    assert!(cleanup_txt.contains("1 active draft"));
    tap(&mut rt_cleanup, "cleanup-history-cancel");
    assert!(rt_cleanup.state.pending_cleanup_preview.is_none());
}
