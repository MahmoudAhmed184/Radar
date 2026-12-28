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
        moli_enabled: true,
        moli_readiness_timeout_secs: 30,
        moli_process_timeout_secs: 40,
        proxy_mode: radar_core::ProxyMode::Direct,
        proxy_custom_url: None,
        high_score_threshold: radar_core::DEFAULT_HIGH_SCORE_THRESHOLD,
        mid_score_threshold: radar_core::DEFAULT_MID_SCORE_THRESHOLD,
        weight_client_trust: radar_core::DEFAULT_WEIGHT_CLIENT_TRUST,
        weight_fit: radar_core::DEFAULT_WEIGHT_FIT,
        weight_budget: radar_core::DEFAULT_WEIGHT_BUDGET,
        tracked_alerts_enabled: true,
        health_warnings_enabled: true,
        coverage_gap_os_alerts: false,
        notification_sound_enabled: true,
        tray_unread_badge_enabled: true,
        notification_batch_threshold: radar_core::DEFAULT_NOTIFICATION_BATCH_THRESHOLD,
        notification_click_action: radar_core::NotificationClickAction::OpenWindow,
        mute_low_quality_alerts: false,
        proposal_auto_sync_enabled: radar_core::DEFAULT_PROPOSAL_AUTO_SYNC_ENABLED,
        proposal_auto_sync_interval_mins: radar_core::DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS,
        proposal_post_prefill_delay_secs: radar_core::DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS,
        ui_zoom: radar_core::DEFAULT_UI_ZOOM,
        start_minimized: false,
        inbox_auto_mark_read: true,
        inbox_show_deferred_banner: true,
        analytics_timezone: radar_core::AnalyticsTimezone::UtcPlus2,
        analytics_time_range: radar_core::AnalyticsTimeRange::Days30,
        default_include_style_examples: false,
        close_cold_launched_tab: true,
        cleanup_cutoff_days: radar_core::DEFAULT_CLEANUP_CUTOFF_DAYS,
        history_auto_prune_schedule: radar_core::HistoryAutoPruneSchedule::Off,
        tracked_event_retention_days: radar_core::DEFAULT_TRACKED_EVENT_RETENTION_DAYS,
        drafting_model_config: radar_core::DraftingModelConfig::default(),
        estimate_model_config: radar_core::EstimateModelConfig::default(),
        scoring_model_config: radar_core::ScoringModelConfig::default(),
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

    // Local-mode server backup button disabled + cleanup history confirmation dialog counts on same Runtime.
    rt.update(|st, _| {
        st.monitoring_mode = MonitoringMode::Local;
        st.auto_vacuum_mode = AutoVacuumMode::None;
        st.open_settings(SettingsTab::Maintenance);
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(elem_of(&rt, "storage-export-server-backup-btn").disabled);

    rt.update(|st, _| {
        st.pending_cleanup_preview = Some(CleanupPreview {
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
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let cleanup_txt = text_inside(&rt, "cleanup-history-dialog-body");
    assert!(cleanup_txt.contains("5 job(s)"));
    assert!(cleanup_txt.contains("Protected old jobs (6)"));
    assert!(cleanup_txt.contains("1 active draft"));
    tap(&mut rt, "cleanup-history-cancel");
    assert!(rt.state.pending_cleanup_preview.is_none());
}
