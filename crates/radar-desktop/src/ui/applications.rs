use crate::ui::state::{AppState, ApplicationsTab};
use crate::ui::theme::{DETAIL_TITLE, empty_state, platform_tile};
use radar_core::{ExecutionMode, ProposalOutcome};
use rune::{Direction, El, ScrollSpec, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Divider, IconButton,
    IconButtonVariant, Kit, ScrollBar, TextInput,
};
use rune_theme_opencode::icons as ic;

fn tab_pill(
    key: &'static str,
    label: &'static str,
    active: bool,
    target: ApplicationsTab,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(if active {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .pressed(active)
        .on_press(move |s: &mut AppState| s.applications_tab = target)
        .build(k)
        .key(key)
}

fn meta_cell(label: &'static str, value: String, mono: bool, k: &Kit) -> El {
    col()
        .gap(2.0)
        .min_w(0.0)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(
            text(value)
                .font(if mono { k.ty.ui.mono() } else { k.ty.ui })
                .color(k.c.text_base)
                .single_line(),
        )
}

fn outcome_badge(outcome: Option<ProposalOutcome>, fallback_label: &str, k: &Kit) -> El {
    let variant = match outcome {
        Some(ProposalOutcome::Won) => BadgeVariant::Success,
        Some(ProposalOutcome::Lost) => BadgeVariant::Danger,
        Some(ProposalOutcome::Withdrawn) => BadgeVariant::Warning,
        None => BadgeVariant::Subtle,
    };
    let label = outcome
        .map(|o| o.display_name().to_string())
        .unwrap_or_else(|| fallback_label.to_string());
    Badge::new(label).variant(variant).build(k)
}

/// Renders the persistent two-column Applications view (`Sent` default, `Drafts`), matching Inbox:
/// switching pills swaps only rows and detail content inside the exact same split-pane tree.
pub fn view(s: &AppState, k: &Kit, compact: bool) -> El {
    let list_w = if compact { 280.0 } else { 324.0 };
    let is_sent = s.applications_tab == ApplicationsTab::Sent;

    let is_searching = s.applications_search_results_sent.is_some()
        || s.applications_search_results_drafts.is_some();

    let visible_sent: Vec<_> = if s.applications_search_error.is_some() {
        Vec::new()
    } else if let Some(results) = &s.applications_search_results_sent {
        results.iter().collect()
    } else {
        s.sent_applications
            .iter()
            .filter(|p| !p.is_hidden)
            .filter(|p| s.platform_filter.is_none_or(|pf| pf == p.platform))
            .collect()
    };
    let visible_drafts: Vec<_> = if s.applications_search_error.is_some() {
        Vec::new()
    } else if let Some(results) = &s.applications_search_results_drafts {
        results.iter().collect()
    } else {
        s.all_drafts
            .iter()
            .filter(|d| s.platform_filter.is_none_or(|pf| pf == d.platform))
            .collect()
    };

    let count = if is_sent {
        visible_sent.len()
    } else {
        visible_drafts.len()
    };

    let draft_title = |d: &radar_core::ProposalDraft| -> String {
        d.job_id
            .and_then(|jid| s.jobs.iter().find(|j| j.id == jid))
            .map(|j| j.job.title.clone())
            .unwrap_or_else(|| {
                format!(
                    "{} #{}",
                    d.platform.display_name(),
                    d.external_job_id.as_deref().unwrap_or("-")
                )
            })
    };

    let draft_mode_label = |d: &radar_core::ProposalDraft| -> String {
        match d.execution_mode {
            Some(ExecutionMode::DirectApi) => "Gemini API".to_string(),
            Some(ExecutionMode::WebBridge) => d
                .provider
                .as_deref()
                .map(|p| format!("Bridge · {p}"))
                .unwrap_or_else(|| "Bridge".to_string()),
            Some(ExecutionMode::QuickApply) => "Quick Apply".to_string(),
            None => "Draft".to_string(),
        }
    };

    // Match Inbox list header: search bar + filter pills in one persistent container.
    let mut search_builder = TextInput::new(&s.applications_search_query)
        .label("Search applications")
        .placeholder(if is_sent {
            "Search sent applications"
        } else {
            "Search drafts"
        })
        .leading_icon(&ic::MAGNIFYING_GLASS)
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.applications_search_query)
        .on_change(|st: &mut AppState, _| {
            st.refresh_applications_search();
        });
    if !s.applications_search_query.text.is_empty() {
        search_builder = search_builder.trailing(
            IconButton::new(&ic::CLOSE_SMALL)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .side(20.0)
                .label("Clear search")
                .help("Clear search")
                .on_press(|st: &mut AppState| st.clear_applications_search())
                .build(k)
                .key("applications-search-clear"),
        );
    }
    let search_input = search_builder.build(k).key("applications-search-input");

    let pills_row = row()
        .key("applications-header")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(tab_pill(
            "applications-tab-sent",
            "Sent",
            is_sent,
            ApplicationsTab::Sent,
            k,
        ))
        .child(tab_pill(
            "applications-tab-drafts",
            "Drafts",
            !is_sent,
            ApplicationsTab::Drafts,
            k,
        ))
        .child(spacer())
        .child(
            text(count.to_string())
                .font(k.ty.small.mono())
                .color(k.c.text_faint),
        );

    let list_header = col()
        .key("applications-list-top")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(12.0)
        .gap(12.0)
        .child(el().w_full().min_w(0.0).child(search_input))
        .child(pills_row);

    let mut list_body: Option<El> = None;

    let mut list_items = col()
        .key(if is_sent {
            "applications-sent-list"
        } else {
            "applications-drafts-list"
        })
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(2.0);

    let detail_pane = if is_sent {
        let selected = s
            .selected_sent_id
            .and_then(|id| visible_sent.iter().copied().find(|p| p.id == id))
            .or_else(|| visible_sent.first().copied());

        if let Some(err) = &s.applications_search_error {
            list_body = Some(
                col()
                    .key("applications-search-error")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .padding(12.0)
                    .gap(10.0)
                    .child(
                        Callout::danger()
                            .title("Search failed")
                            .child(
                                text(err.clone())
                                    .font(k.ty.small)
                                    .color(k.c.danger.fg)
                                    .w_full()
                                    .wrap(),
                            )
                            .build(k),
                    )
                    .child(
                        row().w_full().gap(8.0).child(
                            Button::new("Clear search")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| st.clear_applications_search())
                                .build(k)
                                .key("applications-search-error-clear"),
                        ),
                    ),
            );
        } else if visible_sent.is_empty() {
            let (title, desc) = if is_searching {
                (
                    "No matching applications",
                    "Try a different keyword or clear the search filter.",
                )
            } else {
                (
                    "No sent applications",
                    "Synced from your logged-in browser.",
                )
            };
            list_body = Some(col().w_full().grow(1.0).min_h(0.0).child(empty_state(
                "applications-sent-list-empty",
                if is_searching {
                    &ic::MAGNIFYING_GLASS
                } else {
                    &ic::CIRCLE_CHECK
                },
                title,
                desc,
                k,
            )));
        } else {
            for p in &visible_sent {
                let pid = p.id;
                let active = selected.is_some_and(|sel| sel.id == pid);
                let bid_text = match (p.bid_amount, p.currency.as_deref()) {
                    (Some(amt), Some(cur)) => format!("{amt:.0} {cur}"),
                    (Some(amt), None) => format!("${amt:.0}"),
                    _ => "-".to_string(),
                };
                let item = col()
                    .key(format!("submitted-row-{pid}"))
                    .role("button")
                    .label(p.project_title.clone())
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(10.0)
                    .gap(5.0)
                    .radius(k.radius.md)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.selected_sent_id = Some(pid))
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(platform_tile(p.platform, 15.0, k))
                            .child(
                                text(p.platform.display_name())
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_faint)
                                    .single_line(),
                            )
                            .child(spacer())
                            .child(outcome_badge(p.outcome, p.status.display_name(), k)),
                    )
                    .child(
                        text(p.project_title.clone())
                            .font(if active { k.ty.ui_medium } else { k.ty.ui })
                            .color(k.c.text_base)
                            .w_full()
                            .wrap()
                            .max_lines(2)
                            .dir(Direction::Auto),
                    )
                    .child(
                        text(bid_text)
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    );
                let styled = if active {
                    item.fill(k.c.layer_03)
                } else {
                    k.hover_surface(item, rune::Color::TRANSPARENT, k.c.hover, false, true)
                };
                list_items = list_items.child(styled);
            }
        }

        if let Some(p) = selected {
            let pid = p.id;
            let open_url = p.project_url.clone();
            let has_url = !open_url.trim().is_empty();
            let bid_text = match (p.bid_amount, p.currency.as_deref()) {
                (Some(amt), Some(cur)) => format!("{amt:.0} {cur}"),
                (Some(amt), None) => format!("${amt:.0}"),
                _ => "Unset".to_string(),
            };
            let duration_text = p
                .duration_days
                .map(|d| format!("{d} days"))
                .unwrap_or_else(|| "Unset".to_string());
            let outcome_text = p
                .outcome
                .map(|o| o.display_name())
                .unwrap_or_else(|| p.status.display_name());

            let mut top_bar = row()
                .w_full()
                .h(48.0)
                .px(if compact { 16.0 } else { 24.0 })
                .gap(8.0)
                .center_y()
                .child(platform_tile(p.platform, 16.0, k))
                .child(
                    text(p.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_muted)
                        .single_line(),
                )
                .child(outcome_badge(p.outcome, p.status.display_name(), k))
                .child(spacer())
                .child(
                    IconButton::new(&ic::TRASH)
                        .variant(IconButtonVariant::GhostDanger)
                        .control_size(ControlSize::Regular)
                        .label("Delete application")
                        .on_press(move |st: &mut AppState| st.delete_submitted_proposal(pid))
                        .build(k)
                        .key(format!("submitted-delete-{pid}")),
                );
            if has_url {
                top_bar = top_bar.child(
                    Button::new("Open")
                        .icon(&ic::SQUARE_ARROW_TOP_RIGHT)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .on_press(move |st: &mut AppState| {
                            if let Err(err) = st.url_launcher.open_url(&open_url) {
                                st.push_toast(err, None);
                            } else {
                                st.push_toast("Opened in browser", None);
                            }
                        })
                        .build(k)
                        .key("submitted-open-url"),
                );
            }

            let meta_strip = row()
                .w_full()
                .min_w(0.0)
                .py(12.0)
                .gap(24.0)
                .flex_wrap()
                .child(meta_cell("Bid", bid_text, true, k))
                .child(meta_cell("Duration", duration_text, true, k))
                .child(meta_cell("Outcome", outcome_text.to_string(), false, k))
                .child(meta_cell("Source", p.source.as_str().to_string(), false, k));

            let proposal_body = match p.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(body) => text(body.to_string())
                    .font(k.ty.body)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto),
                None => text("No proposal text saved for this application.")
                    .font(k.ty.body)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            };

            let content = col()
                .w_full()
                .min_w(0.0)
                .px(if compact { 18.0 } else { 28.0 })
                .py(20.0)
                .gap(16.0)
                .child(
                    text(p.project_title.clone())
                        .font(DETAIL_TITLE)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                )
                .child(
                    col()
                        .w_full()
                        .child(Divider::horizontal().build(k))
                        .child(meta_strip)
                        .child(Divider::horizontal().build(k)),
                )
                .child(proposal_body);

            col()
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(top_bar)
                .child(Divider::horizontal().build(k))
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(content)
                        .scroll_bar(k),
                )
        } else if s.applications_search_error.is_some() {
            empty_state(
                "applications-sent-empty",
                &ic::MAGNIFYING_GLASS,
                "Search unavailable",
                "Clear search to view your saved applications.",
                k,
            )
        } else {
            empty_state(
                "applications-sent-empty",
                &ic::CIRCLE_CHECK,
                "No sent applications yet",
                "Sent applications are detected automatically from your logged-in browser once extension account sync is enabled.",
                k,
            )
        }
    } else {
        let selected = s
            .selected_draft_id
            .and_then(|id| visible_drafts.iter().copied().find(|d| d.id == id))
            .or_else(|| visible_drafts.first().copied());

        if let Some(err) = &s.applications_search_error {
            list_body = Some(
                col()
                    .key("applications-search-error")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .padding(12.0)
                    .gap(10.0)
                    .child(
                        Callout::danger()
                            .title("Search failed")
                            .child(
                                text(err.clone())
                                    .font(k.ty.small)
                                    .color(k.c.danger.fg)
                                    .w_full()
                                    .wrap(),
                            )
                            .build(k),
                    )
                    .child(
                        row().w_full().gap(8.0).child(
                            Button::new("Clear search")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| st.clear_applications_search())
                                .build(k)
                                .key("applications-search-error-clear"),
                        ),
                    ),
            );
        } else if visible_drafts.is_empty() {
            let (title, desc) = if is_searching {
                (
                    "No matching drafts",
                    "Try a different keyword or clear the search filter.",
                )
            } else {
                ("No drafts yet", "Draft a proposal from any job in Inbox.")
            };
            list_body = Some(col().w_full().grow(1.0).min_h(0.0).child(empty_state(
                "applications-drafts-list-empty",
                if is_searching {
                    &ic::MAGNIFYING_GLASS
                } else {
                    &ic::EDIT
                },
                title,
                desc,
                k,
            )));
        } else {
            for d in &visible_drafts {
                let did = d.id;
                let active = selected.is_some_and(|sel| sel.id == did);
                let title = draft_title(d);
                let mode = draft_mode_label(d);

                let item = col()
                    .key(format!("draft-row-{did}"))
                    .role("button")
                    .label(title.clone())
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(10.0)
                    .gap(5.0)
                    .radius(k.radius.md)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.selected_draft_id = Some(did))
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(platform_tile(d.platform, 15.0, k))
                            .child(
                                text(d.platform.display_name())
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_faint)
                                    .single_line(),
                            )
                            .child(spacer())
                            .child(Badge::new(mode).variant(BadgeVariant::Subtle).build(k)),
                    )
                    .child(
                        text(title)
                            .font(if active { k.ty.ui_medium } else { k.ty.ui })
                            .color(k.c.text_base)
                            .w_full()
                            .wrap()
                            .max_lines(2)
                            .dir(Direction::Auto),
                    );
                let styled = if active {
                    item.fill(k.c.layer_03)
                } else {
                    k.hover_surface(item, rune::Color::TRANSPARENT, k.c.hover, false, true)
                };
                list_items = list_items.child(styled);
            }
        }

        if let Some(d) = selected {
            let did = d.id;
            let job_id = d.job_id;
            let title = draft_title(d);
            let mode = draft_mode_label(d);

            let mut top_bar = row()
                .w_full()
                .h(48.0)
                .px(if compact { 16.0 } else { 24.0 })
                .gap(8.0)
                .center_y()
                .child(platform_tile(d.platform, 16.0, k))
                .child(
                    text(d.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_muted)
                        .single_line(),
                )
                .child(
                    Badge::new(mode.clone())
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                )
                .child(spacer())
                .child(
                    IconButton::new(&ic::TRASH)
                        .variant(IconButtonVariant::GhostDanger)
                        .control_size(ControlSize::Regular)
                        .label("Delete draft")
                        .on_press(move |st: &mut AppState| st.delete_draft(did))
                        .build(k)
                        .key(format!("draft-delete-{did}")),
                );
            if let Some(jid) = job_id {
                top_bar = top_bar.child(
                    Button::new("Open in Composer")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .on_press(move |st: &mut AppState| st.open_composer_for_job_draft(jid, did))
                        .build(k)
                        .key(format!("draft-open-{did}")),
                );
            }

            let body_text = if d.draft_text.trim().is_empty() {
                text("No draft text yet. Open in Composer to generate or paste a reply.")
                    .font(k.ty.body)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap()
            } else {
                text(d.draft_text.trim().to_string())
                    .font(k.ty.body)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto)
            };

            let meta_strip = row()
                .w_full()
                .min_w(0.0)
                .py(12.0)
                .gap(24.0)
                .flex_wrap()
                .child(meta_cell("Mode", mode, false, k))
                .child(meta_cell(
                    "Model",
                    d.model_name.clone().unwrap_or_else(|| "-".to_string()),
                    true,
                    k,
                ))
                .child(meta_cell(
                    "Length",
                    format!("{} chars", d.draft_text.chars().count()),
                    true,
                    k,
                ));

            col()
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(top_bar)
                .child(Divider::horizontal().build(k))
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(
                            col()
                                .w_full()
                                .min_w(0.0)
                                .px(if compact { 18.0 } else { 28.0 })
                                .py(20.0)
                                .gap(16.0)
                                .child(
                                    text(title)
                                        .font(DETAIL_TITLE)
                                        .color(k.c.text_base)
                                        .w_full()
                                        .wrap()
                                        .dir(Direction::Auto),
                                )
                                .child(
                                    col()
                                        .w_full()
                                        .child(Divider::horizontal().build(k))
                                        .child(meta_strip)
                                        .child(Divider::horizontal().build(k)),
                                )
                                .child(body_text),
                        )
                        .scroll_bar(k),
                )
        } else if s.applications_search_error.is_some() {
            empty_state(
                "applications-drafts-empty",
                &ic::MAGNIFYING_GLASS,
                "Search unavailable",
                "Clear search to view your saved drafts.",
                k,
            )
        } else {
            empty_state(
                "applications-drafts-empty",
                &ic::EDIT,
                "No drafts yet",
                "Open any job in the Inbox and click Propose to generate or write a reply.",
                k,
            )
        }
    };

    // Single persistent split container matching Inbox/Bookmarked surface color and width.
    let list_content = list_body.unwrap_or_else(|| {
        col()
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list_items)
            .scroll_bar(k)
    });

    let list_pane = col()
        .key("applications-list-pane")
        .w(list_w)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_header)
        .child(Divider::horizontal().build(k))
        .child(list_content);

    let detail_container = col()
        .key("applications-detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(detail_pane);

    row()
        .key("view-applications")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_pane)
        .child(Divider::vertical().build(k))
        .child(detail_container)
}
