pub mod filters;
pub mod inbox;
pub mod settings;
pub mod state;
pub mod theme;

use crate::ui::state::{ActiveView, AppState};
use crate::ui::theme::Palette;
use rune::tok::{radius, type_};
use rune::{Cx, El, col, el, row, text};

fn nav_button(
    key: &'static str,
    label: &'static str,
    target: ActiveView,
    active: bool,
    badge_count: Option<u32>,
    p: Palette,
) -> El {
    let mut r = row()
        .key(key)
        .role("tab")
        .label(label)
        .focusable(true)
        .h(34.0)
        .px(16.0)
        .items_center()
        .gap(8.0)
        .radius(radius::MD)
        .fill(if active {
            p.accent_soft
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.0,
            if active {
                p.accent
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .on_press(move |s: &mut AppState| {
            s.active_view = target;
            if target == ActiveView::Filters {
                s.recompute_dry_run();
            }
        })
        .child(
            text(label)
                .font(type_::LABEL)
                .color(if active { p.accent } else { p.theme.text }),
        );

    if let Some(count) = badge_count
        && count > 0
    {
        r = r.child(
            row()
                .h(20.0)
                .px(6.0)
                .items_center()
                .justify_center()
                .radius(radius::SM)
                .fill(p.accent)
                .child(
                    text(count.to_string())
                        .font(crate::ui::theme::MICRO)
                        .color(p.on_accent),
                ),
        );
    }

    r
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = Palette::for_mode(cx.system_dark());

    let top_bar = row()
        .key("top-nav")
        .w_full()
        .h(54.0)
        .px(20.0)
        .items_center()
        .gap(12.0)
        .fill(p.sidebar_bg)
        .border(1.0, p.border_subtle)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(el().size(10.0, 10.0).radius(5.0).fill(p.accent))
                .child(text("Radar").font(type_::TITLE).color(p.theme.text))
                .child(
                    text("v1")
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                ),
        )
        .child(el().w(16.0))
        .child(nav_button(
            "nav-inbox",
            "Inbox",
            ActiveView::Inbox,
            s.active_view == ActiveView::Inbox,
            Some(s.unread_matched_count),
            p,
        ))
        .child(nav_button(
            "nav-filters",
            "Filters",
            ActiveView::Filters,
            s.active_view == ActiveView::Filters,
            None,
            p,
        ))
        .child(nav_button(
            "nav-settings",
            "Settings & Health",
            ActiveView::Settings,
            s.active_view == ActiveView::Settings,
            None,
            p,
        ))
        .child(el().grow(1.0))
        .child(
            row()
                .key("alerts-pause-btn")
                .role("button")
                .label(if s.alerts_paused {
                    "Resume Alerts"
                } else {
                    "Pause Alerts"
                })
                .focusable(true)
                .h(30.0)
                .px(12.0)
                .items_center()
                .justify_center()
                .radius(radius::MD)
                .fill(if s.alerts_paused {
                    p.warning_soft
                } else {
                    p.theme.card
                })
                .border(
                    1.0,
                    if s.alerts_paused {
                        p.warning
                    } else {
                        p.border_subtle
                    },
                )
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
                .child(
                    text(if s.alerts_paused {
                        "Alerts Paused"
                    } else {
                        "Alerts On"
                    })
                    .font(crate::ui::theme::MICRO)
                    .color(if s.alerts_paused {
                        p.warning
                    } else {
                        p.success
                    }),
                ),
        );

    let body = match s.active_view {
        ActiveView::Inbox => inbox::view(s, p),
        ActiveView::Filters => filters::view(s, p),
        ActiveView::Settings => settings::view(s, p),
    };

    let status_bar = row()
        .key("status-bar")
        .w_full()
        .h(28.0)
        .px(20.0)
        .items_center()
        .gap(12.0)
        .fill(p.sidebar_bg)
        .border(1.0, p.border_subtle)
        .child(
            text(s.status_message.clone())
                .font(crate::ui::theme::MICRO)
                .color(p.theme.text_secondary),
        )
        .child(el().grow(1.0))
        .child(
            text(format!(
                "Unread matched: {} · Last seq: {}",
                s.unread_matched_count, s.last_synced_seq_id
            ))
            .font(crate::ui::theme::MICRO)
            .color(p.theme.text_secondary),
        );

    col()
        .key("radar-root")
        .w_full()
        .h_full()
        .fill(p.theme.bg)
        .child(top_bar)
        .child(col().grow(1.0).w_full().padding(16.0).child(body))
        .child(status_bar)
}
