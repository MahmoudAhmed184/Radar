use crate::ui::analytics::{
    card_header, fmt_count, fmt_pct, fmt_usd, panel_card, panel_empty, two_up,
};
use crate::ui::state::AppState;
use crate::ui::theme::{
    accent_blue, danger_color, kpi_cell, kpi_strip, meter_bar, platform_tile, success_color,
    tab_pill, warning_color,
};
use radar_core::Platform;
use radar_storage::{
    AnalyticsReport, ApplicationsAnalyticsReport, BreakdownDimension, OutcomeBreakdownRow,
    ProposalResultBucket,
};
use rune::{Align, Color, El, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, BarChart, Divider, Kit};
use rune_theme_opencode::icons as ic;

fn fmt_duration_secs(secs: i64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", (secs as f64 / 60.0).round() as i64)
    } else if secs < 86_400 {
        let hrs = secs as f64 / 3_600.0;
        if hrs >= 10.0 {
            format!("{hrs:.0}h")
        } else {
            format!("{hrs:.1}h")
        }
    } else {
        let days = secs as f64 / 86_400.0;
        if days >= 10.0 {
            format!("{days:.0}d")
        } else {
            format!("{days:.1}d")
        }
    }
}

fn fmt_days_opt(v: Option<f64>) -> String {
    match v {
        Some(d) if (d - d.round()).abs() < 0.05 => format!("{d:.0}d"),
        Some(d) => format!("{d:.1}d"),
        None => "—".to_string(),
    }
}

fn fmt_count_and_pct(count: u64, pct: Option<f64>) -> String {
    match pct {
        Some(p) => format!("{count}  ·  {p:.1}%"),
        None => format!("{count}  ·  —"),
    }
}

fn result_color(bucket: ProposalResultBucket, k: &Kit) -> Color {
    match bucket {
        ProposalResultBucket::Won => success_color(k),
        ProposalResultBucket::Lost => danger_color(k),
        ProposalResultBucket::Pending => accent_blue(k),
        ProposalResultBucket::ClosedNoHire => k.c.text_muted,
        ProposalResultBucket::Withdrawn | ProposalResultBucket::Cancelled => warning_color(k),
        ProposalResultBucket::Unknown => k.c.icon_faint,
    }
}

fn stacked_outcome_bar(r: &OutcomeBreakdownRow, k: &Kit) -> El {
    let segments = [
        (r.won, success_color(k)),
        (r.pending, accent_blue(k)),
        (r.lost, danger_color(k)),
        (r.closed_no_hire, k.c.text_muted),
        (r.withdrawn + r.cancelled, warning_color(k)),
        (r.unknown, k.c.icon_faint),
    ];
    let mut track = row()
        .w_full()
        .h(6.0)
        .radius(3.0)
        .fill(k.c.layer_03)
        .clip_rounded(3.0);
    if r.total > 0 {
        for (count, color) in segments {
            if count > 0 {
                track = track.child(el().grow(count as f32).h_full().fill(color));
            }
        }
    }
    track
}

fn scope_badge(label: &'static str, k: &Kit) -> El {
    Badge::new(label)
        .variant(BadgeVariant::Subtle)
        .mono()
        .build(k)
}

fn selected_platforms_label(report: &AnalyticsReport) -> String {
    if report.query.platforms.is_empty() {
        "selected platforms".to_string()
    } else {
        report
            .query
            .platforms
            .iter()
            .map(|p| p.display_name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub fn build_applications_kpis(apps: &ApplicationsAnalyticsReport, compact: bool, k: &Kit) -> El {
    let kpi = &apps.kpi;
    let sub = |s: String| {
        text(s)
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .single_line()
    };
    let bids_sub = if kpi.excluded_unlinked_for_scope > 0 {
        format!("{} unlinked excl.", kpi.excluded_unlinked_for_scope)
    } else {
        "Incl. hidden".to_string()
    };
    let won_value = if kpi.decided_count > 0 {
        format!("{} ({})", kpi.won, fmt_pct(kpi.win_rate_of_decided_pct))
    } else {
        kpi.won.to_string()
    };
    let wins_per_10 = kpi
        .wins_per_10_bids
        .map(|v| format!("{v:.1}"))
        .unwrap_or_else(|| "—".to_string());
    let pending_val = if apps.values.pending_count > 0 {
        fmt_usd(apps.values.pending_usd)
    } else {
        "—".to_string()
    };
    let won_usd_val = if apps.values.won_count > 0 {
        fmt_usd(apps.values.won_usd)
    } else {
        "—".to_string()
    };

    let mut cells = vec![
        kpi_cell(
            "Proposals",
            kpi.total_proposals.to_string(),
            sub(bids_sub),
            compact,
            k,
        ),
        kpi_cell(
            "Won",
            won_value,
            sub(format!("{}/{} decided", kpi.won, kpi.decided_count)),
            compact,
            k,
        ),
        kpi_cell(
            "Wins / 10 bids",
            wins_per_10,
            sub(format!("{} of {} bids", kpi.won, kpi.total_proposals)),
            compact,
            k,
        ),
        kpi_cell(
            "Pending value",
            pending_val,
            sub(format!("{} USD bids", apps.values.pending_count)),
            compact,
            k,
        ),
        kpi_cell(
            "Won value",
            won_usd_val,
            sub(format!("{} USD bids", apps.values.won_count)),
            compact,
            k,
        ),
    ];
    if !compact {
        cells.push(kpi_cell(
            "Time to outcome",
            "—".to_string(),
            sub("Needs #8 history".to_string()),
            compact,
            k,
        ));
    }
    kpi_strip("analytics-apps-panel-kpis", cells, k)
}

fn build_results_funnel_panel(apps: &ApplicationsAnalyticsReport, k: &Kit) -> El {
    let total = apps.kpi.total_proposals;
    let header = card_header(
        "Proposal outcomes",
        Some("Raw counts alongside share % so small samples stay clear".to_string()),
        Some(scope_badge(
            if total == 1 { "1 bid" } else { "All outcomes" },
            k,
        )),
        k,
    );

    let body = if total == 0 {
        panel_empty(
            "analytics-apps-outcomes-empty",
            &ic::FILE_DOCUMENT,
            "No proposals in this range",
            "Submit or sync proposals, or expand the date range and platform filters.",
            168.0,
            k,
        )
    } else {
        let mut list = col().w_full().min_w(0.0).gap(10.0).pt(2.0);
        for item in &apps.results {
            let frac = (item.count as f32 / total.max(1) as f32).clamp(0.0, 1.0);
            let color = result_color(item.bucket, k);
            let usd_note = if item.usd_count > 0 {
                format!("{} ({})", fmt_usd(item.usd_total), item.usd_count)
            } else {
                "—".to_string()
            };
            list = list.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(el().size(8.0, 8.0).radius(4.0).fill(color).a11y_hidden())
                            .child(
                                text(item.bucket.label())
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_base)
                                    .single_line(),
                            )
                            .child(spacer())
                            .child(
                                text(usd_note)
                                    .font(k.ty.small.mono())
                                    .color(k.c.text_faint)
                                    .single_line(),
                            )
                            .child(
                                text(fmt_count_and_pct(item.count, item.share_pct))
                                    .w(104.0)
                                    .font(k.ty.small.mono())
                                    .color(k.c.text_base)
                                    .align(Align::End)
                                    .single_line(),
                            ),
                    )
                    .child(meter_bar(frac, color, k)),
            );
        }

        let mut footer_parts = vec![format!(
            "Decided win rate: {} ({}/{})",
            fmt_pct(apps.kpi.win_rate_of_decided_pct),
            apps.kpi.won,
            apps.kpi.decided_count
        )];
        if let Some(avg_w) = apps.values.avg_won_bid_usd {
            footer_parts.push(format!("Avg won bid: {}", fmt_usd(avg_w)));
        }
        if let Some(avg_l) = apps.values.avg_lost_bid_usd {
            footer_parts.push(format!("Avg lost bid: {}", fmt_usd(avg_l)));
        }
        if apps.values.non_usd_or_missing_count > 0 {
            footer_parts.push(format!(
                "Non-USD / missing amount: {}",
                apps.values.non_usd_or_missing_count
            ));
        }

        list.child(Divider::horizontal().build(k)).child(
            text(footer_parts.join("  ·  "))
                .key("analytics-apps-outcomes-footer")
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        )
    };

    panel_card(
        "analytics-apps-panel-outcomes",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_draft_funnel_and_quota_panel(apps: &ApplicationsAnalyticsReport, k: &Kit) -> El {
    let df = &apps.draft_funnel;
    let header = card_header(
        "Draft funnel & quota efficiency",
        Some("Drafts created in range alongside wins per 10 bids spent".to_string()),
        Some(
            Badge::new(format!("{} drafts", df.total_drafts))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ),
        k,
    );

    let draft_stages: [(&'static str, u64, Color); 5] = [
        ("Prefilled", df.prefilled, success_color(k)),
        ("Draft / final", df.draft_or_final, accent_blue(k)),
        ("Failed", df.failed, danger_color(k)),
        ("Expired", df.expired, warning_color(k)),
        (
            "Archived / superseded",
            df.archived_or_superseded,
            k.c.text_faint,
        ),
    ];

    let funnel_el = if df.total_drafts == 0 && df.sent_proposals == 0 {
        text("No drafts or bids recorded in this time range.")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap()
    } else {
        let denom = df.total_drafts.max(1) as f32;
        let mut rows = col().w_full().min_w(0.0).gap(7.0);
        for (label, count, color) in draft_stages {
            let pct =
                (df.total_drafts > 0).then_some(count as f64 * 100.0 / df.total_drafts as f64);
            let frac = (count as f32 / denom).clamp(0.0, 1.0);
            rows = rows.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(label)
                            .w(126.0)
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .single_line(),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(meter_bar(frac, color, k)))
                    .child(
                        text(fmt_count_and_pct(count, pct))
                            .w(96.0)
                            .font(k.ty.small.mono())
                            .color(k.c.text_base)
                            .align(Align::End)
                            .single_line(),
                    ),
            );
        }
        rows = rows.child(
            text(format!(
                "Sent proposals in slice: {} (unlinked manual bids included)",
                df.sent_proposals
            ))
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .w_full()
            .wrap(),
        );
        rows
    };

    let mut quota_rows = col()
        .key("analytics-apps-quota-table")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text("Platform")
                        .grow(1.0)
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    text("Spent")
                        .w(46.0)
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("Won")
                        .w(38.0)
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("W/10")
                        .w(48.0)
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("Quota left")
                        .w(82.0)
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                ),
        );
    for q in &apps.quota_efficiency {
        let left_str = if !q.has_bid_quota {
            "No quota".to_string()
        } else {
            match (q.available_bids, q.max_bids_limit) {
                (Some(a), Some(m)) => format!("{a}/{m}"),
                (Some(a), None) => format!("{a} left"),
                _ => "Not synced".to_string(),
            }
        };
        let w10_str = q
            .wins_per_10_bids
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "—".to_string());
        quota_rows = quota_rows.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(platform_tile(q.platform, 15.0, k))
                        .child(
                            text(q.platform.display_name())
                                .font(k.ty.small_medium)
                                .color(k.c.text_base)
                                .single_line(),
                        ),
                )
                .child(
                    text(q.bids_spent.to_string())
                        .w(46.0)
                        .font(k.ty.small.mono())
                        .color(k.c.text_base)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(q.won.to_string())
                        .w(38.0)
                        .font(k.ty.small.mono())
                        .color(if q.won > 0 {
                            success_color(k)
                        } else {
                            k.c.text_muted
                        })
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(w10_str)
                        .w(48.0)
                        .font(k.ty.small.mono())
                        .color(k.c.text_base)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(left_str)
                        .w(82.0)
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                ),
        );
    }

    panel_card(
        "analytics-apps-panel-funnel-quota",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(funnel_el)
            .child(Divider::horizontal().build(k))
            .child(quota_rows),
    )
}

fn breakdown_table_rows(rows: &[OutcomeBreakdownRow], compact: bool, k: &Kit) -> El {
    let hdr_cell = |label: &'static str, w: f32| {
        text(label)
            .w(w)
            .font(k.ty.small_medium)
            .color(k.c.text_faint)
            .align(Align::End)
            .single_line()
    };

    let mut hdr = row()
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.layer_02)
        .child(
            text("Segment")
                .grow(1.0)
                .min_w(110.0)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        );
    if !compact {
        hdr = hdr.child(
            text("Mix")
                .w(78.0)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    hdr = hdr
        .child(hdr_cell("Bids", 42.0))
        .child(hdr_cell("Pend", 40.0))
        .child(hdr_cell("Won", 38.0))
        .child(hdr_cell("Lost", 38.0))
        .child(hdr_cell("Closed", 48.0));
    if !compact {
        hdr = hdr
            .child(hdr_cell("W/C", 38.0))
            .child(hdr_cell("Dec. win", 78.0))
            .child(hdr_cell("USD", 72.0));
    } else {
        hdr = hdr.child(hdr_cell("Win%", 52.0));
    }

    let mut body = col()
        .w_full()
        .min_w(0.0)
        .radius(k.radius.md)
        .border(0.5, k.c.border_weak)
        .clip_rounded(k.radius.md)
        .child(hdr);

    for (idx, r) in rows.iter().enumerate() {
        let label_el = if let Some(plat) = r.platform {
            row()
                .grow(1.0)
                .min_w(110.0)
                .gap(6.0)
                .center_y()
                .child(platform_tile(plat, 15.0, k))
                .child(
                    text(r.label.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .single_line()
                        .truncate(),
                )
        } else {
            row().grow(1.0).min_w(110.0).gap(6.0).center_y().child(
                text(r.label.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .single_line()
                    .truncate(),
            )
        };
        let num_cell = |v: u64, w: f32, col: Color| {
            text(v.to_string())
                .w(w)
                .font(k.ty.small.mono())
                .color(col)
                .align(Align::End)
                .single_line()
        };

        let mut line = row()
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .fill(if idx % 2 == 1 {
                k.c.layer_02
            } else {
                rune::Color::TRANSPARENT
            })
            .child(label_el);
        if !compact {
            line = line.child(el().w(78.0).child(stacked_outcome_bar(r, k)));
        }
        line = line
            .child(num_cell(r.total, 42.0, k.c.text_base))
            .child(num_cell(
                r.pending,
                40.0,
                if r.pending > 0 {
                    accent_blue(k)
                } else {
                    k.c.text_faint
                },
            ))
            .child(num_cell(
                r.won,
                38.0,
                if r.won > 0 {
                    success_color(k)
                } else {
                    k.c.text_faint
                },
            ))
            .child(num_cell(
                r.lost,
                38.0,
                if r.lost > 0 {
                    danger_color(k)
                } else {
                    k.c.text_faint
                },
            ))
            .child(num_cell(
                r.closed_no_hire,
                48.0,
                if r.closed_no_hire > 0 {
                    k.c.text_muted
                } else {
                    k.c.text_faint
                },
            ));
        if !compact {
            let wc = r.withdrawn + r.cancelled;
            let dec_win = if r.decided_count > 0 {
                format!(
                    "{} ({}/{})",
                    fmt_pct(r.win_rate_of_decided_pct),
                    r.won,
                    r.decided_count
                )
            } else {
                "—".to_string()
            };
            let usd_txt = if r.bid_usd_count > 0 {
                fmt_usd(r.bid_usd_total)
            } else {
                "—".to_string()
            };
            line = line
                .child(num_cell(
                    wc,
                    38.0,
                    if wc > 0 {
                        warning_color(k)
                    } else {
                        k.c.text_faint
                    },
                ))
                .child(
                    text(dec_win)
                        .w(78.0)
                        .font(k.ty.small.mono())
                        .color(k.c.text_base)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(usd_txt)
                        .w(72.0)
                        .font(k.ty.small.mono())
                        .color(k.c.text_muted)
                        .align(Align::End)
                        .single_line(),
                );
        } else {
            let win_s = r
                .win_rate_of_decided_pct
                .map(|p| format!("{p:.0}%"))
                .unwrap_or_else(|| "—".to_string());
            line = line.child(
                text(win_s)
                    .w(52.0)
                    .font(k.ty.small.mono())
                    .color(k.c.text_base)
                    .align(Align::End)
                    .single_line(),
            );
        }
        body = body.child(Divider::horizontal().build(k)).child(line);
    }
    body
}

fn build_breakdowns_panel(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let apps = &report.applications;
    let dim = s.analytics.breakdown_dimension;
    let header = card_header(
        "Outcome breakdowns",
        Some("Slice bids and results by job attributes or draft attribution".to_string()),
        Some(scope_badge(
            if apps.kpi.total_proposals > 0 {
                "Counts + decided win %"
            } else {
                "No bids yet"
            },
            k,
        )),
        k,
    );

    let mut dim_pills = row().w_full().min_w(0.0).gap(4.0).flex_wrap().center_y();
    for d in BreakdownDimension::ALL {
        let key: &'static str = match d {
            BreakdownDimension::Platform => "analytics-apps-dim-platform",
            BreakdownDimension::Category => "analytics-apps-dim-category",
            BreakdownDimension::Skill => "analytics-apps-dim-skill",
            BreakdownDimension::Language => "analytics-apps-dim-language",
            BreakdownDimension::BudgetBand => "analytics-apps-dim-budget",
            BreakdownDimension::OfferCount => "analytics-apps-dim-offers",
            BreakdownDimension::ScoreTier => "analytics-apps-dim-score-tier",
            BreakdownDimension::Template => "analytics-apps-dim-template",
            BreakdownDimension::Persona => "analytics-apps-dim-persona",
            BreakdownDimension::SendMethod => "analytics-apps-dim-send-method",
            BreakdownDimension::Rule => "analytics-apps-dim-rule",
        };
        dim_pills = dim_pills.child(tab_pill(
            key,
            d.label(),
            None,
            dim == d,
            k,
            move |st: &mut AppState| st.set_analytics_breakdown_dimension(d),
        ));
    }

    let b = &apps.breakdowns;
    let (rows, note): (&[OutcomeBreakdownRow], Option<String>) = match dim {
        BreakdownDimension::Platform => (&b.by_platform, None),
        BreakdownDimension::Category => (
            &b.by_category,
            Some("Uses proposal category when saved, otherwise linked job category.".to_string()),
        ),
        BreakdownDimension::Skill => {
            (
                &b.by_skill,
                if report.query.platforms.is_empty()
                    || report.query.platforms.contains(&Platform::Khamsat)
                {
                    Some("Normalized Arabic/English skill merge. Note: Khamsat listings do not include skill tags.".to_string())
                } else {
                    Some("Normalized Arabic/English skill merge across proposal and linked job tags.".to_string())
                },
            )
        }
        BreakdownDimension::Language => (&b.by_language, None),
        BreakdownDimension::BudgetBand => (
            &b.by_budget_band,
            Some(
                "USD midpoint from linked job listing. Unlinked or non-USD jobs appear separately."
                    .to_string(),
            ),
        ),
        BreakdownDimension::OfferCount => (
            &b.by_offer_count,
            Some(if b.offers_from_baseline_events > 0 {
                format!(
                    "Uses current job offers count ({} from earliest tracked snapshot; apply-time snapshots require #8).",
                    b.offers_from_baseline_events
                )
            } else {
                "Uses current job offers count (apply-time snapshots require #8).".to_string()
            }),
        ),
        BreakdownDimension::ScoreTier => (
            &b.by_score_tier,
            Some(format!(
                "Aligned with apply_policies bands: High {}+ · Mid {}–{} · Low <{}.",
                b.high_score_threshold,
                b.mid_score_threshold,
                b.high_score_threshold.saturating_sub(1),
                b.mid_score_threshold
            )),
        ),
        BreakdownDimension::Template => (
            &b.by_template,
            Some(format!(
                "{} of {} bids linked via drafts (direct proposal template links arrive with #8).",
                b.draft_linked_proposals, apps.kpi.total_proposals
            )),
        ),
        BreakdownDimension::Persona => (
            &b.by_persona,
            Some(format!(
                "{} of {} bids linked via drafts (direct proposal persona links arrive with #8).",
                b.draft_linked_proposals, apps.kpi.total_proposals
            )),
        ),
        BreakdownDimension::SendMethod => (
            &b.by_send_method,
            Some(format!(
                "{} of {} bids linked via drafts (direct send-method attribution arrives with #8).",
                b.draft_linked_proposals, apps.kpi.total_proposals
            )),
        ),
        BreakdownDimension::Rule => (&[], None),
    };

    let content = if dim == BreakdownDimension::Rule && !b.rule_attribution_available {
        panel_empty(
            "analytics-apps-rule-pending",
            &ic::SLIDERS,
            "Apply Rule attribution not recorded yet",
            "Existing proposals do not store winning Apply Rule IDs yet. This breakdown activates once #8 saves rule links at apply time.",
            128.0,
            k,
        )
    } else if apps.kpi.total_proposals == 0 || rows.is_empty() {
        panel_empty(
            "analytics-apps-breakdown-empty",
            &ic::FILE_DOCUMENT,
            "No proposal data for this breakdown",
            "Expand the time range or platform filter to inspect outcome segments.",
            128.0,
            k,
        )
    } else {
        breakdown_table_rows(rows, compact, k)
    };

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(header)
        .child(dim_pills)
        .child(content);
    if let Some(n) = note {
        inner = inner.child(
            text(n)
                .key("analytics-apps-breakdown-note")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
    }
    panel_card("analytics-apps-panel-breakdowns", k, inner)
}

fn build_response_speed_panel(
    s: &AppState,
    apps: &ApplicationsAnalyticsReport,
    compact: bool,
    k: &Kit,
) -> El {
    let rs = &apps.response_speed;
    let badges = row()
        .gap(6.0)
        .center_y()
        .child(
            Badge::new(format!(
                "Median: {}",
                rs.median_secs
                    .map(fmt_duration_secs)
                    .unwrap_or_else(|| "—".to_string())
            ))
            .variant(BadgeVariant::Subtle)
            .mono()
            .build(k),
        )
        .child(
            Badge::new(format!(
                "Won: {}",
                rs.won_median_secs
                    .map(fmt_duration_secs)
                    .unwrap_or_else(|| "—".to_string())
            ))
            .variant(BadgeVariant::Success)
            .mono()
            .build(k),
        );

    let header = card_header(
        "Response speed vs. outcome",
        Some("submitted_at - posted_at (strictly linked jobs with posted_at)".to_string()),
        (!compact).then_some(badges.clone()),
        k,
    );

    let body = if rs.sample_count == 0 {
        panel_empty(
            "analytics-apps-speed-empty",
            &ic::OUTLINE_ROTATE_CLOCKWISE,
            "No linked response-speed samples",
            "Bids need both submitted_at and a linked job posted_at timestamp (never falls back to scraped_at).",
            136.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-apps-speed-chart")
            .label("Response speed distribution")
            .height(142.0)
            .format(fmt_count)
            .hovered(s.analytics.speed_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.speed_hover = i);
        for b in &rs.buckets {
            chart = chart.bar(b.label.clone(), b.total as f32);
        }
        let mut inner = col().w_full().min_w(0.0).gap(12.0);
        if compact {
            inner = inner.child(badges);
        }
        inner
            .child(chart.build(k))
            .child(breakdown_table_rows(&rs.buckets, compact, k))
    };

    let mut note_parts = vec![format!(
        "{} of {} bids measured",
        rs.sample_count, apps.kpi.total_proposals
    )];
    if rs.missing_link_or_posted_at > 0 {
        note_parts.push(format!(
            "{} unlinked or missing posted_at",
            rs.missing_link_or_posted_at
        ));
    }
    if rs.negative_delta_skipped > 0 {
        note_parts.push(format!(
            "{} negative clock-skew skipped",
            rs.negative_delta_skipped
        ));
    }

    panel_card(
        "analytics-apps-panel-response-speed",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body)
            .child(
                text(note_parts.join("  ·  "))
                    .key("analytics-apps-speed-note")
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            ),
    )
}

fn build_avg_offer_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let cmp = &report.applications.avg_offer_comparison;
    let header = card_header(
        "Average offer amount comparison",
        Some("Market avg_offer_amount vs. your USD bids".to_string()),
        Some(scope_badge("Mostaql & Kafiil", k)),
        k,
    );

    let body = if !cmp.in_scope {
        let sel = selected_platforms_label(report);
        panel_empty(
            "analytics-apps-avg-offer-unsupported",
            &ic::STATUS,
            "Platform-limited metric",
            if sel.contains("Khamsat") || sel.contains("Nafezly") {
                "avg_offer_amount is reported on Mostaql and Kafiil only."
            } else {
                "Select Mostaql or Kafiil to inspect average offer amounts."
            },
            148.0,
            k,
        )
    } else if cmp.total_jobs_with_metric == 0
        && cmp.mostaql.my_bid_count == 0
        && cmp.kafiil.my_bid_count == 0
    {
        panel_empty(
            "analytics-apps-avg-offer-empty",
            &ic::STATUS,
            "No avg_offer_amount values yet",
            "Mostaql and Kafiil jobs in this slice do not contain avg_offer_amount metadata yet.",
            148.0,
            k,
        )
    } else {
        let mut content = col().w_full().min_w(0.0).gap(10.0);
        if cmp.total_jobs_with_metric > 0 {
            let mut chart = BarChart::new("analytics-apps-avg-offer-chart")
                .label("Market average offer amounts")
                .height(142.0)
                .format(fmt_count)
                .hovered(s.analytics.avg_offer_hover)
                .on_hover(|st: &mut AppState, i| st.analytics.avg_offer_hover = i);
            for bucket in &cmp.buckets {
                chart = chart.bar(bucket.label, bucket.count as f32);
            }
            content = content.child(chart.build(k));
        }

        for ps in [&cmp.mostaql, &cmp.kafiil] {
            if !ps.in_scope {
                continue;
            }
            let market_txt = match &ps.market_stats {
                Some(st) => format!(
                    "Market median {} · mean {} (n={})",
                    fmt_usd(st.median),
                    fmt_usd(ps.market_mean.unwrap_or(st.median)),
                    ps.market_count
                ),
                None => "Market: no data yet".to_string(),
            };
            let my_txt = match ps.my_bid_median {
                Some(med) => format!("Your median {} (n={})", fmt_usd(med), ps.my_bid_count),
                None => "Your bids: none".to_string(),
            };
            content = content.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(platform_tile(ps.platform, 16.0, k))
                    .child(
                        text(ps.platform.display_name())
                            .w(60.0)
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .single_line(),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(market_txt)
                                    .font(k.ty.small.mono())
                                    .color(k.c.text_muted)
                                    .w_full()
                                    .wrap(),
                            )
                            .child(
                                text(my_txt)
                                    .font(k.ty.small.mono())
                                    .color(k.c.text_faint)
                                    .w_full()
                                    .wrap(),
                            ),
                    ),
            );
        }

        if cmp.non_usd_skipped > 0 {
            content = content.child(
                text(format!("Non-USD skipped: {}", cmp.non_usd_skipped))
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint),
            );
        }
        content
    };

    panel_card(
        "analytics-apps-panel-avg-offer",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_kafiil_agreed_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let ka = &report.applications.kafiil_agreed;
    let header = card_header(
        "Agreed price & duration",
        Some("Completed contract benchmarks vs. your Kafiil bids".to_string()),
        Some(scope_badge("Kafiil only", k)),
        k,
    );

    let body = if !ka.in_scope {
        panel_empty(
            "analytics-apps-kafiil-unsupported",
            &ic::STATUS,
            "Kafiil-only metric",
            "agreed_price and agreed_duration_days are only published on Kafiil listings.",
            148.0,
            k,
        )
    } else if ka.price_count == 0 && ka.duration_count == 0 {
        panel_empty(
            "analytics-apps-kafiil-empty",
            &ic::STATUS,
            "No Kafiil agreed contracts yet",
            "Kafiil listings in this time range have not exposed agreed_price or agreed_duration_days yet.",
            148.0,
            k,
        )
    } else {
        let mut price_chart = BarChart::new("analytics-apps-kafiil-price-chart")
            .label("Kafiil agreed prices")
            .height(124.0)
            .format(fmt_count)
            .hovered(s.analytics.kafiil_price_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.kafiil_price_hover = i);
        for b in &ka.price_buckets {
            price_chart = price_chart.bar(b.label, b.count as f32);
        }

        let mut dur_chart = BarChart::new("analytics-apps-kafiil-duration-chart")
            .label("Kafiil agreed durations")
            .height(124.0)
            .format(fmt_count)
            .hovered(s.analytics.kafiil_duration_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.kafiil_duration_hover = i);
        for b in &ka.duration_buckets {
            dur_chart = dur_chart.bar(b.label, b.count as f32);
        }

        let price_meta = match &ka.price_stats {
            Some(st) => format!(
                "Price: min {} · med {} · max {} (n={})  ·  Your bids: {}",
                fmt_usd(st.min),
                fmt_usd(st.median),
                fmt_usd(st.max),
                ka.price_count,
                ka.my_bid_median
                    .map(|m| format!("{} (n={})", fmt_usd(m), ka.my_bid_count))
                    .unwrap_or_else(|| "none".to_string())
            ),
            None => "Price: no data".to_string(),
        };
        let dur_meta = match &ka.duration_stats {
            Some(st) => format!(
                "Duration: {}d–{}d (med {:.1}d, n={})  ·  Your bids: {}",
                st.min,
                st.max,
                st.median,
                ka.duration_count,
                ka.my_duration_median
                    .map(|m| format!("{} (n={})", fmt_days_opt(Some(m)), ka.my_duration_count))
                    .unwrap_or_else(|| "none".to_string())
            ),
            None => "Duration: no data".to_string(),
        };

        let mut content = col()
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text("Agreed price (USD)")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
                    .child(price_chart.build(k)),
            )
            .child(
                text(price_meta)
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            )
            .child(Divider::horizontal().build(k))
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text("Agreed duration (days)")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
                    .child(dur_chart.build(k)),
            )
            .child(
                text(dur_meta)
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            );
        if ka.non_usd_price_skipped > 0 {
            content = content.child(
                text(format!("Non-USD skipped: {}", ka.non_usd_price_skipped))
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint),
            );
        }
        content
    };

    panel_card(
        "analytics-apps-panel-kafiil-agreed",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_mostaql_comms_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let mc = &report.applications.mostaql_comms;
    let header = card_header(
        "Ongoing communications activity",
        Some("Mostaql client chat distribution and tracked_events increases".to_string()),
        Some(scope_badge("Mostaql only", k)),
        k,
    );

    let body = if !mc.in_scope {
        panel_empty(
            "analytics-apps-comms-unsupported",
            &ic::STATUS,
            "Mostaql-only metric",
            "ongoing_communications is only exposed on Mostaql listings and tracked Mostaql events.",
            148.0,
            k,
        )
    } else if mc.jobs_with_metric == 0 && mc.total_tracked_events == 0 {
        panel_empty(
            "analytics-apps-comms-empty",
            &ic::STATUS,
            "No Mostaql comms data yet",
            "No Mostaql listings or tracked events in this slice report ongoing_communications.",
            148.0,
            k,
        )
    } else {
        let mut content = col().w_full().min_w(0.0).gap(10.0);
        if mc.jobs_with_metric > 0 {
            let mut chart = BarChart::new("analytics-apps-comms-chart")
                .label("Mostaql ongoing communications per job")
                .height(132.0)
                .format(fmt_count)
                .hovered(s.analytics.comms_hover)
                .on_hover(|st: &mut AppState, i| st.analytics.comms_hover = i);
            for b in &mc.buckets {
                chart = chart.bar(b.label, b.count as f32);
            }
            let active_pct = mc.jobs_with_active_comms as f64 * 100.0 / mc.jobs_with_metric as f64;
            content = content.child(chart.build(k)).child(
                text(format!(
                    "Jobs with active chats (1+): {} of {} ({active_pct:.1}%)",
                    mc.jobs_with_active_comms, mc.jobs_with_metric
                ))
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
            );
        }

        content = content.child(Divider::horizontal().build(k)).child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .child(
                    Badge::new(format!("Comms +: {}", mc.comms_increased_events))
                        .variant(if mc.comms_increased_events > 0 {
                            BadgeVariant::Success
                        } else {
                            BadgeVariant::Subtle
                        })
                        .mono()
                        .build(k),
                )
                .child(
                    Badge::new(format!(
                        "Jobs w/ increase: {}",
                        mc.distinct_jobs_with_comms_increase
                    ))
                    .variant(BadgeVariant::Subtle)
                    .mono()
                    .build(k),
                )
                .child(
                    Badge::new(format!("Status changes: {}", mc.status_changed_events))
                        .variant(BadgeVariant::Subtle)
                        .mono()
                        .build(k),
                )
                .child(
                    Badge::new(format!("Tracked events: {}", mc.total_tracked_events))
                        .variant(BadgeVariant::Subtle)
                        .mono()
                        .build(k),
                ),
        );

        if !mc.activity_by_day.is_empty() {
            let mut ev_chart = BarChart::new("analytics-apps-comms-events-chart")
                .label("Tracked Mostaql comms increases by day")
                .height(108.0)
                .format(fmt_count);
            for d in &mc.activity_by_day {
                ev_chart = ev_chart.bar(d.label.clone(), d.comms_increased as f32);
            }
            content = content.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text("Daily tracked comms_increased events")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
                    .child(ev_chart.build(k)),
            );
        }
        content
    };

    panel_card(
        "analytics-apps-panel-mostaql-comms",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

pub fn view_applications_tab(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let apps = &report.applications;
    col()
        .key("analytics-apps-tab-body")
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .child(build_applications_kpis(apps, compact, k))
        .child(two_up(
            build_results_funnel_panel(apps, k),
            build_draft_funnel_and_quota_panel(apps, k),
            compact,
        ))
        .child(build_breakdowns_panel(s, report, compact, k))
        .child(build_response_speed_panel(s, apps, compact, k))
        .child(build_avg_offer_panel(s, report, k))
        .child(two_up(
            build_kafiil_agreed_panel(s, report, k),
            build_mostaql_comms_panel(s, report, k),
            compact,
        ))
}
