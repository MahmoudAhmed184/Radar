pub mod filters;
pub mod inbox;
pub mod settings;
pub mod state;
pub mod theme;

use crate::engine::ServerConnectionState;
use crate::ui::state::{ActiveView, AppState};
use crate::ui::theme::{health_dot_color, platform_tile, status_dot};
use radar_core::{HealthStatus, Platform};
use rune::{Cx, El, Spring, Tx, col, el, icon, row, spacer, text};
use rune_kit::shell::{
    PaneMotion, RowStatus, Sidebar, SidebarPeek, SidebarRow, SidebarSection, SidebarToggle,
    SplitView, Toolbar, toolbar_height,
};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, Kit};
use rune_theme_opencode::icons as ic;
use std::time::Duration;

fn platform_effective_health(s: &AppState, plat: Platform) -> HealthStatus {
    let local_entry = s.local_fallbacks.iter().find(|e| e.platform == plat);
    if local_entry.is_some_and(|e| e.enabled) {
        return local_entry
            .map(|e| e.health.status)
            .unwrap_or(HealthStatus::Idle);
    }
    s.server_health
        .as_ref()
        .and_then(|snap| snap.platforms.iter().find(|h| h.platform == plat))
        .map(|h| h.status)
        .unwrap_or(HealthStatus::Idle)
}

fn any_health_issue(s: &AppState) -> Option<HealthStatus> {
    let mut saw_backoff = false;
    for plat in Platform::ALL {
        match platform_effective_health(s, plat) {
            HealthStatus::Warning => return Some(HealthStatus::Warning),
            HealthStatus::Backoff => saw_backoff = true,
            _ => {}
        }
    }
    saw_backoff.then_some(HealthStatus::Backoff)
}

fn platform_row_status(st: HealthStatus, k: &Kit) -> RowStatus {
    match st {
        HealthStatus::Backoff => RowStatus::Attention,
        other => RowStatus::Other(status_dot(health_dot_color(other, k), 7.0)),
    }
}

pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.sync_status_timer(now, tx)
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    s.sync_sidebar_persistence();
    let k = theme::kit(cx.system_dark());
    let main_w = cx.layout_size("main-pane").map_or(1056.0, |[w, _]| w);
    let compact = main_w < 840.0;
    let header_h = toolbar_height(k);
    let mono_meta = k.ty.caption().mono();

    let active_profiles = s.profiles.iter().filter(|p| p.enabled).count();

    let brand_row = row()
        .key("sidebar-brand")
        .w_full()
        .h(header_h)
        .pl(8.0)
        .pr(36.0)
        .gap(8.0)
        .center_y()
        .child(
            el().size(18.0, 18.0)
                .radius(k.radius.sm)
                .fill(rune_theme_opencode::brand(k.dark))
                .center()
                .a11y_hidden()
                .child(el().size(6.0, 6.0).radius(3.0).fill(k.c.white)),
        )
        .child(
            text("Radar")
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .single_line(),
        )
        .child(
            Badge::new("v1")
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        );

    let mut inbox_row = SidebarRow::new("Inbox")
        .icon(&ic::BULLET_LIST)
        .selected(s.active_view == ActiveView::Inbox)
        .on_select(|st: &mut AppState, _| {
            st.active_view = ActiveView::Inbox;
        });
    if s.unread_matched_count > 0 {
        inbox_row = inbox_row.status(RowStatus::Other(
            Badge::new(s.unread_matched_count.to_string())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ));
    }

    let filters_row = SidebarRow::new("Filters")
        .icon(&ic::SLIDERS)
        .selected(s.active_view == ActiveView::Filters)
        .status(RowStatus::Other(
            text(active_profiles.to_string())
                .font(mono_meta)
                .color(k.c.text_faint),
        ))
        .on_select(|st: &mut AppState, _| {
            st.active_view = ActiveView::Filters;
            st.recompute_dry_run();
        });

    let mut settings_row = SidebarRow::new("Settings")
        .icon(&ic::SETTINGS_GEAR)
        .selected(s.active_view == ActiveView::Settings)
        .on_select(|st: &mut AppState, _| {
            st.active_view = ActiveView::Settings;
        });
    if let Some(st) = any_health_issue(s) {
        settings_row = settings_row.status(platform_row_status(st, k));
    }

    let mut source_rows = Vec::with_capacity(Platform::ALL.len() + 1);
    source_rows.push(
        SidebarRow::new("All sources")
            .icon(&ic::GLOBE)
            .selected(s.active_view == ActiveView::Inbox && s.platform_filter.is_none())
            .status(RowStatus::Other(
                text(s.jobs.len().to_string())
                    .font(mono_meta)
                    .color(k.c.text_faint),
            ))
            .on_select(|st: &mut AppState, _| {
                st.active_view = ActiveView::Inbox;
                st.platform_filter = None;
                if let Some(eng) = &st.engine
                    && let Ok(jobs) = eng.store.list_jobs(st.inbox_filter, None, 500)
                {
                    st.jobs = jobs;
                }
                let first_visible = st.visible_jobs().first().map(|j| j.id);
                if st
                    .selected_job_id
                    .is_none_or(|id| !st.visible_jobs().iter().any(|j| j.id == id))
                {
                    st.selected_job_id = first_visible;
                }
            })
            .build(k)
            .key("plat-all"),
    );

    for plat in Platform::ALL {
        let key = match plat {
            Platform::Mostaql => "plat-mostaql",
            Platform::Khamsat => "plat-khamsat",
            Platform::Nafezly => "plat-nafezly",
            Platform::Kafiil => "plat-kafiil",
        };
        let st = platform_effective_health(s, plat);
        source_rows.push(
            SidebarRow::new(plat.display_name())
                .avatar(platform_tile(plat, 16.0, k))
                .selected(s.active_view == ActiveView::Inbox && s.platform_filter == Some(plat))
                .status(platform_row_status(st, k))
                .on_select(move |app: &mut AppState, _| {
                    app.active_view = ActiveView::Inbox;
                    app.platform_filter = Some(plat);
                    if let Some(eng) = &app.engine
                        && let Ok(jobs) = eng.store.list_jobs(app.inbox_filter, Some(plat), 500)
                    {
                        app.jobs = jobs;
                    }
                    let first_visible = app.visible_jobs().first().map(|j| j.id);
                    if app
                        .selected_job_id
                        .is_none_or(|id| !app.visible_jobs().iter().any(|j| j.id == id))
                    {
                        app.selected_job_id = first_visible;
                    }
                })
                .build(k)
                .key(key),
        );
    }

    let sources_section = SidebarSection::new("Sources")
        .key("sidebar-sources")
        .rows(source_rows);

    let alerts_btn = Button::new(if s.alerts_paused {
        "Alerts Paused"
    } else {
        "Alerts On"
    })
    .icon(if s.alerts_paused {
        &ic::CIRCLE_BAN_SIGN
    } else {
        &ic::NOTIFICATIONS
    })
    .variant(if s.alerts_paused {
        ButtonVariant::Warning
    } else {
        ButtonVariant::Neutral
    })
    .control_size(ControlSize::Large)
    .help(if s.alerts_paused {
        "Resume desktop popups"
    } else {
        "Pause desktop popups"
    })
    .on_press(|st: &mut AppState| {
        st.alerts_paused = !st.alerts_paused;
        if let Some(eng) = &st.engine {
            let _ = eng.store.set_alerts_paused(st.alerts_paused);
        }
        st.set_transient_status(if st.alerts_paused {
            "Desktop notifications paused"
        } else {
            "Desktop notifications resumed"
        });
    })
    .build(k)
    .key("alerts-pause-btn");

    let conn_label = match &s.connection_state {
        ServerConnectionState::Connected { sse_live: true, .. } => "Live SSE",
        ServerConnectionState::Connected {
            sse_live: false, ..
        } => "Connected",
        ServerConnectionState::Connecting { .. } => "Connecting…",
        ServerConnectionState::Error { .. } => "Unreachable",
        ServerConnectionState::Disconnected => "Disconnected",
    };

    let sidebar_footer = col()
        .w_full()
        .gap(8.0)
        .child(Divider::horizontal().build(k))
        .child(alerts_btn)
        .child(
            text(format!("seq {} · {conn_label}", s.last_synced_seq_id))
                .key("sidebar-conn-status")
                .font(mono_meta)
                .color(k.c.text_faint)
                .px(8.0),
        );

    let sidebar = Sidebar::new()
        .label("Navigation")
        .inset(0.0)
        .header_gap(0.0)
        .header_padding(8.0, 4.0)
        .row_gap(2.0)
        .header(brand_row)
        .child(inbox_row.build(k).key("nav-inbox"))
        .child(filters_row.build(k).key("nav-filters"))
        .child(settings_row.build(k).key("nav-settings"))
        .child(el().h(8.0).a11y_hidden())
        .section(sources_section)
        .footer(sidebar_footer)
        .build(k);

    let breadcrumb = match s.active_view {
        ActiveView::Inbox => {
            let (lead, scope) = match s.platform_filter {
                Some(plat) => (platform_tile(plat, 18.0, k), plat.display_name()),
                None => (
                    icon(&ic::BULLET_LIST, 15.0)
                        .color(k.c.icon_muted)
                        .a11y_hidden(),
                    "All sources",
                ),
            };
            row()
                .center_y()
                .gap(6.0)
                .child(lead)
                .child(
                    text("Inbox")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(text("/").font(k.ty.ui).color(k.c.text_faint))
                .child(
                    text(scope)
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .single_line(),
                )
        }
        ActiveView::Filters => {
            let profile_name = s
                .selected_profile_id
                .and_then(|id| s.profiles.iter().find(|p| p.id == id))
                .map(|p| p.name.as_str())
                .unwrap_or("New Profile");
            row()
                .center_y()
                .gap(6.0)
                .child(icon(&ic::SLIDERS, 15.0).color(k.c.icon_muted).a11y_hidden())
                .child(
                    text("Filters")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(text("/").font(k.ty.ui).color(k.c.text_faint))
                .child(
                    text(profile_name)
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .single_line(),
                )
        }
        ActiveView::Settings => row()
            .center_y()
            .gap(6.0)
            .child(
                icon(&ic::SETTINGS_GEAR, 15.0)
                    .color(k.c.icon_muted)
                    .a11y_hidden(),
            )
            .child(
                text("Settings")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .single_line(),
            ),
    };

    let mut toolbar = Toolbar::new().label("Main toolbar").leading(breadcrumb);
    if s.alerts_paused {
        toolbar = toolbar.trailing(
            Badge::new("Alerts Paused")
                .variant(BadgeVariant::Warning)
                .build(k),
        );
    }
    if s.unread_matched_count > 0 {
        toolbar = toolbar.trailing(
            Badge::new(format!("{} unread", s.unread_matched_count))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        );
    }
    toolbar = toolbar.trailing(
        text(format!("seq {}", s.last_synced_seq_id))
            .font(mono_meta)
            .color(k.c.text_faint),
    );

    let body = match s.active_view {
        ActiveView::Inbox => inbox::view(s, cx, k, compact),
        ActiveView::Filters => filters::view(s, k, compact),
        ActiveView::Settings => settings::view(s, k, compact),
    };

    let status_bar = row()
        .key("status-bar")
        .w_full()
        .h(28.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .fill(k.c.layer_01)
        .child(
            text(s.status_message.clone())
                .key("status-bar-message")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .min_w(0.0)
                .shrink()
                .nowrap()
                .truncate(),
        )
        .child(spacer())
        .child(
            text(format!(
                "{} unread · seq {}",
                s.unread_matched_count, s.last_synced_seq_id
            ))
            .key("status-bar-meta")
            .font(mono_meta)
            .color(k.c.text_faint)
            .shrink_by(0.0),
        );

    let main_body = col()
        .key("workspace-body")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(Divider::horizontal().build(k))
        .child(
            col()
                .key("workspace-content")
                .grow(1.0)
                .w_full()
                .min_w(0.0)
                .min_h(0.0)
                .clip_y()
                .child(body),
        )
        .child(Divider::horizontal().build(k).key("status-bar-divider"))
        .child(status_bar);

    SplitView::new(main_body)
        .key("radar-root")
        .sidebar(&s.sidebar, |s: &mut AppState| &mut s.sidebar, sidebar)
        .toolbar(toolbar)
        .titlebar(false)
        .titlebar_inset(if cfg!(target_os = "macos") {
            cx.titlebar_inset()
        } else {
            0.0
        })
        .frame_inset(8.0)
        .toolbar_in_panel()
        .sidebar_padding(10.0, 10.0)
        .background(Some(k.c.page))
        .sidebar_toggle(
            SidebarToggle::new()
                .size(ControlSize::Large)
                .past_lights(16.0)
                .edge(18.0)
                .gap(8.0)
                .in_header()
                .unread(s.unread_matched_count > 0),
        )
        .pane_motion(
            PaneMotion::new()
                .spring(Spring::new(0.3, 0.0))
                .scale_with_width(480.0, 0.15, 0.3)
                .fade_tail(0.15),
        )
        .sidebar_peek(
            SidebarPeek::new()
                .edge(16.0, Duration::from_millis(40))
                .toggle_delay(Duration::from_millis(80))
                .below(56.0)
                .hold(15.0, Duration::from_millis(100))
                .spring(Spring::new(0.18, 0.0)),
        )
        .reduced_motion(cx.is_reduced_motion())
        .build(k)
}
