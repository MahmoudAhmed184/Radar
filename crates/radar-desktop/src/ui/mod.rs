pub mod filters;
pub mod inbox;
pub mod settings;
pub mod state;
pub mod theme;

use crate::ui::state::{ActiveView, AppState};
use crate::ui::theme::{MONO_XS, health_dot_color, platform_tile, status_dot};
use radar_core::{HealthStatus, Platform};
use rune::{Color, Cx, El, Icon, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, Kit};
use rune_theme_opencode::icons as ic;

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

const SIDEBAR_INDICATOR_SLOT_W: f32 = 24.0;

fn sidebar_indicator_slot(row_key: &str, child: Option<El>) -> El {
    let mut slot = el()
        .key(format!("{row_key}-trailing"))
        .w(SIDEBAR_INDICATOR_SLOT_W)
        .h_full()
        .center();
    if let Some(item) = child {
        slot = slot.child(item.key(format!("{row_key}-indicator")));
    }
    slot
}

fn sidebar_nav_row(
    key: &'static str,
    label: &'static str,
    glyph: &'static Icon,
    target: ActiveView,
    active: bool,
    trailing: Option<El>,
    k: &Kit,
) -> El {
    row()
        .key(key)
        .role("tab")
        .label(label)
        .focusable(true)
        .w_full()
        .h(30.0)
        .pl(8.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .justify_between()
        .radius(k.radius.md)
        .fill(if active {
            k.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover(if active {
            Color::TRANSPARENT
        } else {
            k.c.hover
        })
        .on_press(move |s: &mut AppState| {
            s.active_view = target;
            if target == ActiveView::Filters {
                s.recompute_dry_run();
            }
        })
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    icon(glyph, 15.0)
                        .color(if active {
                            k.c.icon_base
                        } else {
                            k.c.icon_muted
                        })
                        .a11y_hidden(),
                )
                .child(
                    text(label)
                        .font(TextStyle::new(13.0, if active { 560.0 } else { 440.0 }).lh(18.0))
                        .color(if active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line(),
                ),
        )
        .child(sidebar_indicator_slot(key, trailing))
}

fn source_filter_row(
    key: &'static str,
    label: &'static str,
    leading: El,
    active: bool,
    trailing: El,
    target: Option<Platform>,
    k: &Kit,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .h(28.0)
        .pl(8.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .justify_between()
        .radius(k.radius.md)
        .fill(if active {
            k.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover(if active {
            Color::TRANSPARENT
        } else {
            k.c.hover
        })
        .on_press(move |s: &mut AppState| {
            s.active_view = ActiveView::Inbox;
            s.platform_filter = target;
            if let Some(eng) = &s.engine
                && let Ok(jobs) = eng.store.list_jobs(s.inbox_filter, target, 500)
            {
                s.jobs = jobs;
            }
            let first_visible = s.visible_jobs().first().map(|j| j.id);
            if s.selected_job_id
                .is_none_or(|id| !s.visible_jobs().iter().any(|j| j.id == id))
            {
                s.selected_job_id = first_visible;
            }
        })
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(leading)
                .child(
                    text(label)
                        .font(TextStyle::new(12.5, if active { 560.0 } else { 440.0 }).lh(18.0))
                        .color(if active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line(),
                ),
        )
        .child(sidebar_indicator_slot(key, Some(trailing)))
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let k = theme::kit(cx.system_dark());
    let hair = (1.0 / cx.env().scale).min(1.0);
    let width = cx.layout_size("radar-root").map_or(1280.0, |[w, _]| w);
    let compact = width < 1040.0;
    let sidebar_w = if compact { 196.0 } else { 216.0 };

    let active_profiles = s.profiles.iter().filter(|p| p.enabled).count();
    let health_dot = any_health_issue(s).map(|st| status_dot(health_dot_color(st, k), 6.0));

    let brand_row = row()
        .key("sidebar-brand")
        .w_full()
        .h(32.0)
        .pl(8.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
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
                        .font(TextStyle::new(14.0, 620.0).lh(20.0))
                        .color(k.c.text_base),
                ),
        )
        .child(sidebar_indicator_slot(
            "sidebar-brand",
            Some(
                Badge::new("v1")
                    .variant(BadgeVariant::Subtle)
                    .mono()
                    .build(k),
            ),
        ));

    let nav_group = col()
        .key("sidebar-nav")
        .w_full()
        .gap(2.0)
        .child(sidebar_nav_row(
            "nav-inbox",
            "Inbox",
            &ic::BULLET_LIST,
            ActiveView::Inbox,
            s.active_view == ActiveView::Inbox,
            (s.unread_matched_count > 0).then(|| {
                Badge::new(s.unread_matched_count.to_string())
                    .variant(BadgeVariant::Subtle)
                    .mono()
                    .build(k)
            }),
            k,
        ))
        .child(sidebar_nav_row(
            "nav-filters",
            "Filters",
            &ic::SLIDERS,
            ActiveView::Filters,
            s.active_view == ActiveView::Filters,
            Some(
                text(active_profiles.to_string())
                    .font(MONO_XS)
                    .color(k.c.text_faint),
            ),
            k,
        ))
        .child(sidebar_nav_row(
            "nav-settings",
            "Settings & Health",
            &ic::SETTINGS_GEAR,
            ActiveView::Settings,
            s.active_view == ActiveView::Settings,
            health_dot,
            k,
        ));

    let sources_group = Platform::ALL.into_iter().fold(
        col()
            .key("sidebar-sources")
            .w_full()
            .gap(2.0)
            .child(
                text("SOURCES")
                    .font(TextStyle::new(10.5, 560.0).lh(16.0).tracking(0.4))
                    .color(k.c.text_faint)
                    .px(8.0)
                    .pb(2.0),
            )
            .child(source_filter_row(
                "plat-all",
                "All sources",
                el().size(18.0, 18.0)
                    .center()
                    .a11y_hidden()
                    .child(icon(&ic::GLOBE, 14.0).color(k.c.icon_muted)),
                s.active_view == ActiveView::Inbox && s.platform_filter.is_none(),
                text(s.jobs.len().to_string())
                    .font(MONO_XS)
                    .color(k.c.text_faint),
                None,
                k,
            )),
        |c, plat| {
            let key = match plat {
                Platform::Mostaql => "plat-mostaql",
                Platform::Khamsat => "plat-khamsat",
                Platform::Nafezly => "plat-nafezly",
                Platform::Kafiil => "plat-kafiil",
            };
            let st = platform_effective_health(s, plat);
            c.child(source_filter_row(
                key,
                plat.display_name(),
                platform_tile(plat, 18.0, k),
                s.active_view == ActiveView::Inbox && s.platform_filter == Some(plat),
                status_dot(health_dot_color(st, k), 6.0),
                Some(plat),
                k,
            ))
        },
    );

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
        ButtonVariant::GhostMuted
    })
    .control_size(ControlSize::Regular)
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
        st.status_message = if st.alerts_paused {
            "Desktop notifications paused".to_string()
        } else {
            "Desktop notifications resumed".to_string()
        };
    })
    .build(k)
    .w_full()
    .key("alerts-pause-btn");

    let sidebar = col()
        .key("sidebar")
        .w(sidebar_w)
        .h_full()
        .px(10.0)
        .py(12.0)
        .gap(16.0)
        .child(brand_row)
        .child(nav_group)
        .child(sources_group)
        .child(spacer())
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(Divider::horizontal().build(k))
                .child(alerts_btn)
                .child(
                    text(format!("seq {} · Tailscale", s.last_synced_seq_id))
                        .font(MONO_XS)
                        .color(k.c.text_faint)
                        .px(8.0),
                ),
        );

    let body = match s.active_view {
        ActiveView::Inbox => inbox::view(s, k, hair, compact),
        ActiveView::Filters => filters::view(s, k, hair, compact),
        ActiveView::Settings => settings::view(s, k, hair, compact),
    };

    let status_bar = row()
        .key("status-bar")
        .w_full()
        .h(28.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .child(
            text(s.status_message.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(spacer())
        .child(
            text(format!(
                "{} unread · seq {}",
                s.unread_matched_count, s.last_synced_seq_id
            ))
            .font(MONO_XS)
            .color(k.c.text_faint),
        );

    let workspace = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(8.0)
        .pl(0.0)
        .child(
            col()
                .key("workspace-canvas")
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .radius(k.radius.xl)
                .fill(k.c.bg_base)
                .border(1.0, k.c.border_muted)
                .clip_rounded(k.radius.xl)
                .child(col().grow(1.0).w_full().min_w(0.0).min_h(0.0).child(body))
                .child(Divider::horizontal().build(k))
                .child(status_bar),
        );

    row()
        .key("radar-root")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(sidebar)
        .child(workspace)
}
