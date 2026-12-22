use crate::ui::state::AppState;
use crate::ui::theme::Palette;
use radar_core::{DesktopJob, JobSource, NotificationState, Platform, TriageStatus};
use radar_storage::JobListFilter;
use rune::tok::{radius, type_};
use rune::{El, col, el, row, text};

fn filter_tab(
    key: &'static str,
    label: &'static str,
    active: bool,
    p: Palette,
    target: JobListFilter,
) -> El {
    row()
        .key(key)
        .role("tab")
        .label(label)
        .focusable(true)
        .h(30.0)
        .px(12.0)
        .items_center()
        .justify_center()
        .radius(radius::MD)
        .fill(if active { p.accent } else { p.surface_alt })
        .border(1.0, if active { p.accent } else { p.border_subtle })
        .on_press(move |s: &mut AppState| {
            s.inbox_filter = target;
            if let Some(eng) = &s.engine
                && let Ok(jobs) = eng.store.list_jobs(target, s.platform_filter, 500)
            {
                s.jobs = jobs;
            }
            if let Some(first) = s.visible_jobs().first() {
                s.selected_job_id = Some(first.id);
            }
        })
        .child(text(label).font(type_::LABEL).color(if active {
            p.on_accent
        } else {
            p.theme.text
        }))
}

fn platform_chip(
    key: &'static str,
    label: &'static str,
    active: bool,
    p: Palette,
    target: Option<Platform>,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(26.0)
        .px(8.0)
        .items_center()
        .justify_center()
        .radius(radius::SM)
        .fill(if active { p.selected_bg } else { p.theme.card })
        .border(1.0, if active { p.accent } else { p.border_subtle })
        .on_press(move |s: &mut AppState| {
            s.platform_filter = target;
            if let Some(eng) = &s.engine
                && let Ok(jobs) = eng.store.list_jobs(s.inbox_filter, target, 500)
            {
                s.jobs = jobs;
            }
        })
        .child(text(label).font(crate::ui::theme::MICRO).color(if active {
            p.accent
        } else {
            p.theme.text_secondary
        }))
}

fn format_budget(job: &DesktopJob) -> String {
    match (job.job.budget_min, job.job.budget_max) {
        (Some(lo), Some(hi)) if (lo - hi).abs() < 0.01 => format!("${lo:.0}"),
        (Some(lo), Some(hi)) => format!("${lo:.0} – ${hi:.0}"),
        _ => "Unlisted budget".to_string(),
    }
}

fn badge(label: String, fg: rune::Color, bg: rune::Color) -> El {
    row()
        .h(22.0)
        .px(8.0)
        .items_center()
        .justify_center()
        .radius(radius::SM)
        .fill(bg)
        .child(text(label).font(crate::ui::theme::MICRO).color(fg))
}

fn job_row_card(item: &DesktopJob, selected: bool, p: Palette) -> El {
    let job_id = item.id;
    let (plat_fg, plat_bg) = p.platform_colors(item.job.platform);
    let (tri_fg, tri_bg) = p.triage_colors(item.triage_status);
    let budget = format_budget(item);
    let offers = item
        .job
        .offers_count
        .map(|n| format!("{n} offers"))
        .unwrap_or_else(|| "— offers".to_string());

    col()
        .key(format!("job-row-{job_id}"))
        .role("button")
        .label(item.job.title.clone())
        .focusable(true)
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(radius::MD)
        .fill(if selected {
            p.selected_bg
        } else {
            p.theme.card
        })
        .border(1.0, if selected { p.accent } else { p.border_subtle })
        .on_press(move |s: &mut AppState| {
            s.selected_job_id = Some(job_id);
        })
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(badge(
                    item.job.platform.display_name().to_string(),
                    plat_fg,
                    plat_bg,
                ))
                .child(badge(
                    item.triage_status.display_name().to_string(),
                    tri_fg,
                    tri_bg,
                ))
                .child(el().grow(1.0))
                .child(
                    text(item.job.posted_raw.as_deref().unwrap_or("recent"))
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                ),
        )
        .child(
            text(item.job.title.clone())
                .font(type_::BODY)
                .color(p.theme.text)
                .w_full()
                .wrap()
                .max_lines(2),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(text(budget).font(type_::LABEL).color(p.theme.text))
                .child(
                    text(offers)
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                )
                .child(el().grow(1.0))
                .child(
                    text(if item.is_matched { "MATCHED" } else { "" })
                        .font(crate::ui::theme::MICRO)
                        .color(p.success),
                ),
        )
}

fn triage_button(
    key: &'static str,
    label: &'static str,
    active: bool,
    p: Palette,
    job_id: i64,
    status: TriageStatus,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(30.0)
        .px(12.0)
        .items_center()
        .justify_center()
        .radius(radius::MD)
        .fill(if active { p.accent } else { p.surface_alt })
        .border(1.0, if active { p.accent } else { p.border_subtle })
        .on_press(move |s: &mut AppState| {
            s.set_triage(job_id, status);
        })
        .child(text(label).font(type_::LABEL).color(if active {
            p.on_accent
        } else {
            p.theme.text
        }))
}

pub fn view(s: &AppState, p: Palette) -> El {
    let visible = s.visible_jobs();
    let list_col = visible
        .iter()
        .fold(col().key("inbox-list").w_full().gap(8.0), |c, item| {
            c.child(job_row_card(item, s.selected_job_id == Some(item.id), p))
        });

    let list_pane = col()
        .w(430.0)
        .h_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(filter_tab(
                    "tab-all",
                    "All",
                    s.inbox_filter == JobListFilter::All,
                    p,
                    JobListFilter::All,
                ))
                .child(filter_tab(
                    "tab-matched",
                    "Matched",
                    s.inbox_filter == JobListFilter::Matched,
                    p,
                    JobListFilter::Matched,
                ))
                .child(filter_tab(
                    "tab-unread",
                    "Unread",
                    s.inbox_filter == JobListFilter::Unread,
                    p,
                    JobListFilter::Unread,
                ))
                .child(filter_tab(
                    "tab-saved",
                    "Saved",
                    s.inbox_filter == JobListFilter::Saved,
                    p,
                    JobListFilter::Saved,
                ))
                .child(filter_tab(
                    "tab-applied",
                    "Applied",
                    s.inbox_filter == JobListFilter::Applied,
                    p,
                    JobListFilter::Applied,
                ))
                .child(filter_tab(
                    "tab-dismissed",
                    "Dismissed",
                    s.inbox_filter == JobListFilter::Dismissed,
                    p,
                    JobListFilter::Dismissed,
                )),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(platform_chip(
                    "plat-all",
                    "All Sites",
                    s.platform_filter.is_none(),
                    p,
                    None,
                ))
                .child(platform_chip(
                    "plat-mostaql",
                    "Mostaql",
                    s.platform_filter == Some(Platform::Mostaql),
                    p,
                    Some(Platform::Mostaql),
                ))
                .child(platform_chip(
                    "plat-khamsat",
                    "Khamsat",
                    s.platform_filter == Some(Platform::Khamsat),
                    p,
                    Some(Platform::Khamsat),
                ))
                .child(platform_chip(
                    "plat-nafezly",
                    "Nafezly",
                    s.platform_filter == Some(Platform::Nafezly),
                    p,
                    Some(Platform::Nafezly),
                ))
                .child(platform_chip(
                    "plat-kafiil",
                    "Kafiil",
                    s.platform_filter == Some(Platform::Kafiil),
                    p,
                    Some(Platform::Kafiil),
                )),
        )
        .child(if visible.is_empty() {
            col()
                .w_full()
                .grow(1.0)
                .items_center()
                .justify_center()
                .radius(radius::MD)
                .fill(p.theme.card)
                .border(1.0, p.border_subtle)
                .child(
                    text("No jobs match this view yet.")
                        .font(type_::BODY)
                        .color(p.theme.text_secondary),
                )
        } else {
            list_col
        });

    let detail_pane = if let Some(item) = s.selected_job() {
        let (plat_fg, plat_bg) = p.platform_colors(item.job.platform);
        let (tri_fg, tri_bg) = p.triage_colors(item.triage_status);
        let open_url = item.job.url.clone();
        let source_label = match item.source {
            JobSource::Server => "Synced from server",
            JobSource::LocalFallback => "Scraped locally (residential IP)",
        };
        let notif_label = match item.notification_state {
            NotificationState::Dispatched => "Alert sent",
            NotificationState::SuppressedQuietHours => "Silent (Quiet Hours)",
            NotificationState::SuppressedPaused => "Silent (Alerts Paused)",
            NotificationState::NotMatched => "No active filter match",
        };
        let matched_names: Vec<String> = s
            .profiles
            .iter()
            .filter(|pr| item.matched_profile_ids.contains(&pr.id))
            .map(|pr| pr.name.clone())
            .collect();
        let tags_row = item.job.skills.iter().fold(row().gap(6.0), |r, skill| {
            r.child(badge(skill.clone(), p.theme.text, p.muted_soft))
        });

        col()
            .key("inbox-detail")
            .grow(1.0)
            .h_full()
            .padding(20.0)
            .gap(14.0)
            .radius(radius::LG)
            .fill(p.theme.card)
            .border(1.0, p.border_subtle)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(badge(
                        item.job.platform.display_name().to_string(),
                        plat_fg,
                        plat_bg,
                    ))
                    .child(badge(
                        item.triage_status.display_name().to_string(),
                        tri_fg,
                        tri_bg,
                    ))
                    .child(badge(
                        notif_label.to_string(),
                        p.theme.text_secondary,
                        p.muted_soft,
                    ))
                    .child(el().grow(1.0))
                    .child(
                        row()
                            .key("open-in-browser")
                            .role("button")
                            .label("Open in Browser")
                            .focusable(true)
                            .h(32.0)
                            .px(16.0)
                            .items_center()
                            .justify_center()
                            .radius(radius::MD)
                            .fill(p.accent)
                            .on_press(move |s: &mut AppState| {
                                if !rune::is_headless() {
                                    let _ = open::that_detached(&open_url);
                                }
                                s.status_message = format!("Opened {open_url} in browser");
                            })
                            .child(
                                text("Open in Browser")
                                    .font(type_::LABEL)
                                    .color(p.on_accent),
                            ),
                    ),
            )
            .child(
                text(item.job.title.clone())
                    .font(crate::ui::theme::HEADING)
                    .color(p.theme.text)
                    .w_full()
                    .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .padding(12.0)
                    .gap(24.0)
                    .radius(radius::MD)
                    .fill(p.surface_alt)
                    .border(1.0, p.border_subtle)
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text("Budget")
                                    .font(crate::ui::theme::MICRO)
                                    .color(p.theme.text_secondary),
                            )
                            .child(
                                text(format_budget(item))
                                    .font(type_::BODY)
                                    .color(p.theme.text),
                            ),
                    )
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text("Existing Offers")
                                    .font(crate::ui::theme::MICRO)
                                    .color(p.theme.text_secondary),
                            )
                            .child(
                                text(
                                    item.job
                                        .offers_count
                                        .map(|n| n.to_string())
                                        .unwrap_or_else(|| "—".into()),
                                )
                                .font(type_::BODY)
                                .color(p.theme.text),
                            ),
                    )
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text("Category")
                                    .font(crate::ui::theme::MICRO)
                                    .color(p.theme.text_secondary),
                            )
                            .child(
                                text(item.job.category.as_deref().unwrap_or("Uncategorized"))
                                    .font(type_::BODY)
                                    .color(p.theme.text),
                            ),
                    )
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text("Origin")
                                    .font(crate::ui::theme::MICRO)
                                    .color(p.theme.text_secondary),
                            )
                            .child(text(source_label).font(type_::BODY).color(p.theme.text)),
                    ),
            )
            .child(tags_row)
            .child(if matched_names.is_empty() {
                text("Matched Profiles: None")
                    .font(crate::ui::theme::MICRO)
                    .color(p.theme.text_secondary)
            } else {
                text(format!("Matched Profiles: {}", matched_names.join(", ")))
                    .font(crate::ui::theme::MICRO)
                    .color(p.success)
            })
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .padding(16.0)
                    .radius(radius::MD)
                    .fill(p.surface_alt)
                    .border(1.0, p.border_subtle)
                    .child(
                        text(if item.job.description.is_empty() {
                            "No full description available for this listing."
                        } else {
                            item.job.description.as_str()
                        })
                        .font(type_::BODY)
                        .color(p.theme.text)
                        .w_full()
                        .wrap(),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text("Triage:")
                            .font(type_::LABEL)
                            .color(p.theme.text_secondary),
                    )
                    .child(triage_button(
                        "triage-unread",
                        "Unread",
                        item.triage_status == TriageStatus::Unread,
                        p,
                        item.id,
                        TriageStatus::Unread,
                    ))
                    .child(triage_button(
                        "triage-saved",
                        "Saved",
                        item.triage_status == TriageStatus::Saved,
                        p,
                        item.id,
                        TriageStatus::Saved,
                    ))
                    .child(triage_button(
                        "triage-applied",
                        "Applied",
                        item.triage_status == TriageStatus::Applied,
                        p,
                        item.id,
                        TriageStatus::Applied,
                    ))
                    .child(triage_button(
                        "triage-dismissed",
                        "Dismissed",
                        item.triage_status == TriageStatus::Dismissed,
                        p,
                        item.id,
                        TriageStatus::Dismissed,
                    )),
            )
    } else {
        col()
            .grow(1.0)
            .h_full()
            .items_center()
            .justify_center()
            .radius(radius::LG)
            .fill(p.theme.card)
            .border(1.0, p.border_subtle)
            .child(
                text("Select a job to inspect details.")
                    .font(type_::BODY)
                    .color(p.theme.text_secondary),
            )
    };

    row()
        .key("view-inbox")
        .w_full()
        .h_full()
        .gap(16.0)
        .child(list_pane)
        .child(detail_pane)
}
