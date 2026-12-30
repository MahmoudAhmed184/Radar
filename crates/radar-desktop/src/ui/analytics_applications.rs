use crate::ui::analytics::{fmt_pct, panel_empty};
use crate::ui::state::AppState;
use crate::ui::theme::{
    danger_color, empty_state, kpi_cell, kpi_strip, platform_tile, success_color, tab_pill,
    warning_color,
};
use radar_core::Platform;
use radar_storage::{
    AnalyticsReport, ApplicationsAnalyticsReport, BreakdownDimension, OutcomeBreakdownRow,
    ProposalResultBucket,
};
use rune::{Align, Color, El, TextStyle, col, el, row, spacer, text};
use rune_kit::{BarChart, Divider, Kit, Progress};
use rune_theme_opencode::icons as ic;

const CHART_TOP_CLEARANCE: f32 = 12.0;

fn fmt_int_tick(v: f32) -> String {
    if (v - v.round()).abs() < 0.01 {
        format!("{:.0}", v.round())
    } else {
        String::new()
    }
}

fn centered_meter(fraction: f32, fill_color: Color, k: &Kit) -> El {
    Progress::new(Some(fraction.clamp(0.0, 1.0)))
        .height(4.0)
        .color(fill_color)
        .track_color(k.c.layer_03)
        .build(k)
}

fn fmt_usd_whole(v: f64) -> String {
    let rounded = v.round() as i64;
    let abs = rounded.unsigned_abs().to_string();
    let mut out = String::with_capacity(abs.len() + abs.len() / 3 + 2);
    if rounded < 0 {
        out.push('-');
    }
    out.push('$');
    for (i, ch) in abs.chars().enumerate() {
        if i > 0 && (abs.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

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

fn fmt_days(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{v:.0}d")
    } else {
        format!("{v:.1}d")
    }
}

fn result_color(bucket: ProposalResultBucket, k: &Kit) -> Color {
    match bucket {
        ProposalResultBucket::Won => success_color(k),
        ProposalResultBucket::Lost => danger_color(k),
        ProposalResultBucket::Pending => k.c.icon_accent,
        ProposalResultBucket::ClosedNoHire => k.c.text_muted,
        ProposalResultBucket::Withdrawn | ProposalResultBucket::Cancelled => warning_color(k),
        ProposalResultBucket::Unknown => k.c.icon_faint,
    }
}

fn apps_card(key: &'static str, k: &Kit, content: El) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .padding(20.0)
        .gap(16.0)
        .child(content)
}

fn section_header(
    title: &'static str,
    subtitle: Option<&str>,
    trailing: Option<El>,
    k: &Kit,
) -> El {
    let mut left = col().grow(1.0).min_w(0.0).gap(4.0).child(
        text(title)
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .single_line(),
    );
    if let Some(sub) = subtitle {
        left = left.child(
            text(sub.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
    }
    let mut hdr = row()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .items_start()
        .child(left);
    if let Some(t) = trailing {
        hdr = hdr.child(t);
    }
    hdr
}

fn quiet_meta(label: String, k: &Kit) -> El {
    text(label)
        .font(k.ty.small.mono())
        .color(k.c.text_faint)
        .single_line()
}

fn stat_pair(
    label: &'static str,
    value: String,
    sub: Option<String>,
    value_color: Color,
    k: &Kit,
) -> El {
    let mut c = col()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(
            text(value)
                .font(k.ty.ui_medium.mono())
                .color(value_color)
                .single_line(),
        );
    if let Some(s) = sub {
        c = c.child(
            text(s)
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    c
}

fn split_pair(left: El, left_grow: f32, right: El, right_grow: f32, compact: bool) -> El {
    if compact {
        col().w_full().min_w(0.0).gap(16.0).child(left).child(right)
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .items_stretch()
            .child(left.grow(left_grow).flex_basis(0.0))
            .child(right.grow(right_grow).flex_basis(0.0))
    }
}

fn stacked_outcome_bar(r: &OutcomeBreakdownRow, height: f32, k: &Kit) -> El {
    let segments = [
        (r.won, success_color(k)),
        (r.pending, k.c.icon_accent),
        (r.lost, danger_color(k)),
        (r.closed_no_hire, k.c.text_muted),
        (r.withdrawn + r.cancelled, warning_color(k)),
        (r.unknown, k.c.icon_faint),
    ];
    let mut track = row()
        .w_full()
        .h(height)
        .radius(height * 0.5)
        .fill(k.c.layer_03)
        .clip_rounded(height * 0.5);
    if r.total > 0 {
        for (count, color) in segments {
            if count > 0 {
                track = track.child(el().grow(count as f32).h_full().fill(color));
            }
        }
    }
    track
}

fn card_empty(
    key: &'static str,
    glyph: &'static rune::Icon,
    title: &'static str,
    description: &'static str,
    min_h: f32,
    compact: bool,
    k: &Kit,
) -> El {
    if compact {
        panel_empty(key, glyph, title, description, min_h, k)
    } else {
        el().w_full()
            .grow(1.0)
            .min_h(min_h)
            .min_w(0.0)
            .child(empty_state(key, glyph, title, description, k))
    }
}

fn distribution_rows(
    key: &'static str,
    buckets: &[(String, u64)],
    total: u64,
    label_width: f32,
    accent_peak: Color,
    stretch: bool,
    k: &Kit,
) -> El {
    let max_count = buckets.iter().map(|(_, c)| *c).max().unwrap_or(0);
    let unique_peak = max_count > 0 && buckets.iter().filter(|(_, c)| *c == max_count).count() == 1;
    let mut list = col().key(key).w_full().min_w(0.0).gap(8.0);
    if stretch {
        list = list.grow(1.0).justify_between();
    }
    for (label, count) in buckets {
        let is_peak = unique_peak && *count == max_count;
        let has_val = *count > 0;
        let frac = if max_count > 0 {
            (*count as f32 / max_count as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill = if is_peak {
            accent_peak
        } else if has_val {
            k.c.text_muted
        } else {
            k.c.layer_03
        };
        let pct_str = if total > 0 && has_val {
            format!("{:.0}%", *count as f64 * 100.0 / total as f64)
        } else {
            "—".to_string()
        };
        list = list.child(
            row()
                .w_full()
                .min_w(0.0)
                .h(20.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(label.clone())
                        .w(label_width)
                        .font(k.ty.small.mono())
                        .color(if has_val {
                            k.c.text_base
                        } else {
                            k.c.text_faint
                        })
                        .single_line(),
                )
                .child(
                    el().grow(1.0)
                        .min_w(0.0)
                        .child(centered_meter(frac, fill, k)),
                )
                .child(
                    text(count.to_string())
                        .w(32.0)
                        .font(k.ty.small.mono())
                        .color(if has_val {
                            k.c.text_base
                        } else {
                            k.c.text_faint
                        })
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(pct_str)
                        .w(40.0)
                        .font(k.ty.small.mono())
                        .color(if has_val {
                            k.c.text_muted
                        } else {
                            k.c.text_faint
                        })
                        .align(Align::End)
                        .single_line(),
                ),
        );
    }
    list
}

fn build_applications_kpis(apps: &ApplicationsAnalyticsReport, compact: bool, k: &Kit) -> El {
    let kpi = &apps.kpi;
    let sub = |s: String| {
        text(s)
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .single_line()
            .truncate()
    };
    let bids_sub = if kpi.excluded_unlinked_for_scope > 0 {
        if compact {
            format!("{} excl.", kpi.excluded_unlinked_for_scope)
        } else {
            format!("{} unlinked excluded", kpi.excluded_unlinked_for_scope)
        }
    } else {
        "All statuses".to_string()
    };
    let won_sub = if kpi.decided_count > 0 {
        if compact {
            format!(
                "{} ({}/{})",
                fmt_pct(kpi.win_rate_of_decided_pct),
                kpi.won,
                kpi.decided_count
            )
        } else {
            format!(
                "{} of {} decided",
                fmt_pct(kpi.win_rate_of_decided_pct),
                kpi.decided_count
            )
        }
    } else {
        "0 decided".to_string()
    };
    let wins_label = if compact {
        "Wins / 10"
    } else {
        "Wins per 10 bids"
    };
    let wins_sub = if compact {
        format!("{}/{} bids", kpi.won, kpi.total_proposals)
    } else {
        format!("{} of {} bids", kpi.won, kpi.total_proposals)
    };
    let wins_per_10 = kpi
        .wins_per_10_bids
        .map(|v| format!("{v:.1}"))
        .unwrap_or_else(|| "—".to_string());
    let pending_val = if apps.values.pending_count > 0 {
        fmt_usd_whole(apps.values.pending_usd)
    } else {
        "—".to_string()
    };
    let won_usd_val = if apps.values.won_count > 0 {
        fmt_usd_whole(apps.values.won_usd)
    } else {
        "—".to_string()
    };

    kpi_strip(
        "analytics-apps-panel-kpis",
        vec![
            kpi_cell(
                "Proposals",
                kpi.total_proposals.to_string(),
                sub(bids_sub),
                compact,
                k,
            ),
            kpi_cell("Won", kpi.won.to_string(), sub(won_sub), compact, k),
            kpi_cell(wins_label, wins_per_10, sub(wins_sub), compact, k),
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
        ],
        k,
    )
}

fn build_outcomes_panel(apps: &ApplicationsAnalyticsReport, compact: bool, k: &Kit) -> El {
    let total = apps.kpi.total_proposals;
    let count_note = if total == 1 {
        "1 bid".to_string()
    } else {
        format!("{total} bids")
    };
    let header = section_header(
        "Proposal outcomes",
        Some("Counts and share across all bid statuses"),
        Some(quiet_meta(count_note, k)),
        k,
    );

    let body = if total == 0 {
        card_empty(
            "analytics-apps-outcomes-empty",
            &ic::FILE_DOCUMENT,
            "No proposals in this range",
            "Submit or sync proposals, or widen the date range and platform filters.",
            160.0,
            compact,
            k,
        )
    } else {
        let mut overview_bar = row()
            .w_full()
            .h(8.0)
            .radius(4.0)
            .fill(k.c.layer_03)
            .clip_rounded(4.0);
        for item in &apps.results {
            if item.count > 0 {
                overview_bar = overview_bar.child(
                    el().grow(item.count as f32)
                        .h_full()
                        .fill(result_color(item.bucket, k)),
                );
            }
        }

        let mut rows = col().w_full().min_w(0.0).gap(8.0);
        if !compact {
            rows = rows.grow(1.0).justify_between();
        }
        for item in &apps.results {
            let frac = (item.count as f32 / total.max(1) as f32).clamp(0.0, 1.0);
            let color = result_color(item.bucket, k);
            let has_val = item.count > 0;
            let usd_note = if item.usd_count > 0 {
                fmt_usd_whole(item.usd_total)
            } else {
                "—".to_string()
            };
            let pct_note = item
                .share_pct
                .map(|p| format!("{p:.1}%"))
                .unwrap_or_else(|| "—".to_string());
            rows = rows.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .h(24.0)
                    .gap(8.0)
                    .center_y()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(color).a11y_hidden())
                    .child(
                        text(item.bucket.label())
                            .w(128.0)
                            .font(if has_val {
                                k.ty.small_medium
                            } else {
                                k.ty.small
                            })
                            .color(if has_val {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            })
                            .single_line(),
                    )
                    .child(
                        el().grow(1.0)
                            .min_w(0.0)
                            .child(centered_meter(frac, color, k)),
                    )
                    .child(
                        text(usd_note)
                            .w(64.0)
                            .font(k.ty.small.mono())
                            .color(if item.usd_count > 0 {
                                k.c.text_muted
                            } else {
                                k.c.text_faint
                            })
                            .align(Align::End)
                            .single_line(),
                    )
                    .child(
                        text(item.count.to_string())
                            .w(28.0)
                            .font(k.ty.small.mono())
                            .color(if has_val {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            })
                            .align(Align::End)
                            .single_line(),
                    )
                    .child(
                        text(pct_note)
                            .w(48.0)
                            .font(k.ty.small.mono())
                            .color(if has_val {
                                k.c.text_muted
                            } else {
                                k.c.text_faint
                            })
                            .align(Align::End)
                            .single_line(),
                    ),
            );
        }

        let mut summary = row()
            .key("analytics-apps-outcomes-footer")
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .child(stat_pair(
                "Decided win rate",
                fmt_pct(apps.kpi.win_rate_of_decided_pct),
                Some(format!(
                    "{}/{} decided",
                    apps.kpi.won, apps.kpi.decided_count
                )),
                if apps.kpi.won > 0 {
                    success_color(k)
                } else {
                    k.c.text_base
                },
                k,
            ))
            .child(stat_pair(
                "Avg won bid",
                apps.values
                    .avg_won_bid_usd
                    .map(fmt_usd_whole)
                    .unwrap_or_else(|| "—".to_string()),
                None,
                k.c.text_base,
                k,
            ))
            .child(stat_pair(
                "Avg lost bid",
                apps.values
                    .avg_lost_bid_usd
                    .map(fmt_usd_whole)
                    .unwrap_or_else(|| "—".to_string()),
                None,
                k.c.text_base,
                k,
            ));
        if apps.values.non_usd_or_missing_count > 0 {
            summary = summary.child(stat_pair(
                "Unpriced / non-USD",
                apps.values.non_usd_or_missing_count.to_string(),
                None,
                k.c.text_muted,
                k,
            ));
        }

        let mut body_col = col()
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .child(overview_bar)
            .child(rows)
            .child(Divider::horizontal().build(k))
            .child(summary);
        if !compact {
            body_col = body_col.grow(1.0);
        }
        body_col
    };

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(body);
    if !compact {
        inner = inner.grow(1.0);
    }
    apps_card("analytics-apps-panel-outcomes", k, inner)
}

fn build_draft_funnel_and_quota_panel(
    apps: &ApplicationsAnalyticsReport,
    compact: bool,
    k: &Kit,
) -> El {
    let df = &apps.draft_funnel;
    let draft_note = if df.total_drafts == 1 {
        "1 draft".to_string()
    } else {
        format!("{} drafts", df.total_drafts)
    };
    let header = section_header(
        "Draft funnel & quota",
        Some("Draft pipeline and bid quota usage"),
        Some(quiet_meta(draft_note, k)),
        k,
    );

    let draft_stages: [(&'static str, u64, Color); 5] = [
        ("Prefilled", df.prefilled, success_color(k)),
        ("Draft / final", df.draft_or_final, k.c.icon_accent),
        ("Failed", df.failed, danger_color(k)),
        ("Expired", df.expired, warning_color(k)),
        ("Archived", df.archived_or_superseded, k.c.text_muted),
    ];

    let funnel_el = if df.total_drafts == 0 && df.sent_proposals == 0 {
        text("No drafts or bids recorded in this range.")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap()
    } else {
        let denom = df.total_drafts.max(1) as f32;
        let mut rows = col().w_full().min_w(0.0).gap(8.0);
        if !compact {
            rows = rows.grow(1.0).justify_between();
        }
        for (label, count, color) in draft_stages {
            let has_val = count > 0;
            let pct_str = if df.total_drafts > 0 && has_val {
                format!("{:.0}%", count as f64 * 100.0 / df.total_drafts as f64)
            } else {
                "—".to_string()
            };
            let frac = (count as f32 / denom).clamp(0.0, 1.0);
            rows = rows.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .h(20.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(label)
                            .w(88.0)
                            .font(k.ty.small)
                            .color(if has_val {
                                k.c.text_muted
                            } else {
                                k.c.text_faint
                            })
                            .single_line(),
                    )
                    .child(
                        el().grow(1.0)
                            .min_w(0.0)
                            .child(centered_meter(frac, color, k)),
                    )
                    .child(
                        text(count.to_string())
                            .w(28.0)
                            .font(k.ty.small.mono())
                            .color(if has_val {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            })
                            .align(Align::End)
                            .single_line(),
                    )
                    .child(
                        text(pct_str)
                            .w(40.0)
                            .font(k.ty.small.mono())
                            .color(if has_val {
                                k.c.text_muted
                            } else {
                                k.c.text_faint
                            })
                            .align(Align::End)
                            .single_line(),
                    ),
            );
        }
        let mut funnel_wrap = col().w_full().min_w(0.0).gap(8.0).child(rows).child(
            text(format!("{} sent in range", df.sent_proposals))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
        if !compact {
            funnel_wrap = funnel_wrap.grow(1.0);
        }
        funnel_wrap
    };

    let mut quota = col()
        .key("analytics-apps-quota-table")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text("Bid quota")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text("Platform")
                        .grow(1.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    text("Spent")
                        .w(40.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("Won")
                        .w(36.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("Win/10")
                        .w(48.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("Left")
                        .w(76.0)
                        .font(k.ty.small)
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
        quota = quota.child(Divider::horizontal().build(k)).child(
            row()
                .w_full()
                .min_w(0.0)
                .h(24.0)
                .gap(8.0)
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(platform_tile(q.platform, 16.0, k))
                        .child(
                            text(q.platform.display_name())
                                .font(k.ty.small_medium)
                                .color(k.c.text_base)
                                .single_line(),
                        ),
                )
                .child(
                    text(q.bids_spent.to_string())
                        .w(40.0)
                        .font(k.ty.small.mono())
                        .color(if q.bids_spent > 0 {
                            k.c.text_base
                        } else {
                            k.c.text_faint
                        })
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(q.won.to_string())
                        .w(36.0)
                        .font(k.ty.small.mono())
                        .color(if q.won > 0 {
                            success_color(k)
                        } else {
                            k.c.text_faint
                        })
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(w10_str)
                        .w(48.0)
                        .font(k.ty.small.mono())
                        .color(if q.bids_spent > 0 {
                            k.c.text_muted
                        } else {
                            k.c.text_faint
                        })
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(left_str)
                        .w(76.0)
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                ),
        );
    }

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(funnel_el);
    if !compact && df.total_drafts == 0 && df.sent_proposals == 0 {
        inner = inner.child(spacer());
    }
    if !compact {
        inner = inner.grow(1.0);
    }
    apps_card(
        "analytics-apps-panel-funnel-quota",
        k,
        inner.child(Divider::horizontal().build(k)).child(quota),
    )
}

fn breakdown_ledger(rows: &[OutcomeBreakdownRow], compact: bool, k: &Kit) -> El {
    let hdr_cell = |label: &'static str, w: f32| {
        text(label)
            .w(w)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .align(Align::End)
            .single_line()
    };

    let mut hdr = row().w_full().min_w(0.0).h(28.0).gap(8.0).center_y().child(
        text("Segment")
            .grow(1.0)
            .min_w(112.0)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .single_line(),
    );
    if !compact {
        hdr = hdr.child(
            text("Mix")
                .w(84.0)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    hdr = hdr
        .child(hdr_cell("Bids", 44.0))
        .child(hdr_cell("Pending", 52.0))
        .child(hdr_cell("Won", 36.0))
        .child(hdr_cell("Lost", 36.0));
    if !compact {
        hdr = hdr
            .child(hdr_cell("No hire", 52.0))
            .child(hdr_cell("Withdrawn", 64.0))
            .child(hdr_cell("Win rate", 84.0))
            .child(hdr_cell("Bid value", 76.0));
    } else {
        hdr = hdr.child(hdr_cell("Win rate", 56.0));
    }

    let mut body = col().w_full().min_w(0.0).child(hdr);

    for r in rows {
        let label_el = if let Some(plat) = r.platform {
            row()
                .grow(1.0)
                .min_w(112.0)
                .gap(8.0)
                .center_y()
                .child(platform_tile(plat, 16.0, k))
                .child(
                    text(r.label.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .single_line()
                        .truncate(),
                )
        } else {
            row().grow(1.0).min_w(112.0).gap(8.0).center_y().child(
                text(r.label.clone())
                    .font(if r.total > 0 {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if r.total > 0 {
                        k.c.text_base
                    } else {
                        k.c.text_faint
                    })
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
            .h(32.0)
            .gap(8.0)
            .center_y()
            .child(label_el);
        if !compact {
            line = line.child(el().w(84.0).child(stacked_outcome_bar(r, 6.0, k)));
        }
        line = line
            .child(num_cell(
                r.total,
                44.0,
                if r.total > 0 {
                    k.c.text_base
                } else {
                    k.c.text_faint
                },
            ))
            .child(num_cell(
                r.pending,
                52.0,
                if r.pending > 0 {
                    k.c.text_muted
                } else {
                    k.c.text_faint
                },
            ))
            .child(num_cell(
                r.won,
                36.0,
                if r.won > 0 {
                    success_color(k)
                } else {
                    k.c.text_faint
                },
            ))
            .child(num_cell(
                r.lost,
                36.0,
                if r.lost > 0 {
                    danger_color(k)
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
                fmt_usd_whole(r.bid_usd_total)
            } else {
                "—".to_string()
            };
            line = line
                .child(num_cell(
                    r.closed_no_hire,
                    52.0,
                    if r.closed_no_hire > 0 {
                        k.c.text_muted
                    } else {
                        k.c.text_faint
                    },
                ))
                .child(num_cell(
                    wc,
                    64.0,
                    if wc > 0 {
                        k.c.text_muted
                    } else {
                        k.c.text_faint
                    },
                ))
                .child(
                    text(dec_win)
                        .w(84.0)
                        .font(k.ty.small.mono())
                        .color(if r.decided_count > 0 {
                            k.c.text_base
                        } else {
                            k.c.text_faint
                        })
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text(usd_txt)
                        .w(76.0)
                        .font(k.ty.small.mono())
                        .color(if r.bid_usd_count > 0 {
                            k.c.text_muted
                        } else {
                            k.c.text_faint
                        })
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
                    .w(56.0)
                    .font(k.ty.small.mono())
                    .color(if r.decided_count > 0 {
                        k.c.text_base
                    } else {
                        k.c.text_faint
                    })
                    .align(Align::End)
                    .single_line(),
            );
        }
        body = body.child(Divider::horizontal().build(k)).child(line);
    }
    body
}

fn breakdown_pill_key(d: BreakdownDimension) -> &'static str {
    match d {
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
    }
}

fn build_breakdowns_panel(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let apps = &report.applications;
    let dim = s.analytics.breakdown_dimension;
    let header = section_header(
        "Outcome breakdowns",
        Some("Group bids and outcomes by listing or draft attribute"),
        None,
        k,
    );

    let job_dims = [
        BreakdownDimension::Platform,
        BreakdownDimension::Category,
        BreakdownDimension::Skill,
        BreakdownDimension::Language,
        BreakdownDimension::BudgetBand,
        BreakdownDimension::OfferCount,
        BreakdownDimension::ScoreTier,
    ];
    let attr_dims = [
        BreakdownDimension::Template,
        BreakdownDimension::Persona,
        BreakdownDimension::SendMethod,
        BreakdownDimension::Rule,
    ];

    let mut dim_pills = row().w_full().min_w(0.0).gap(4.0).flex_wrap().center_y();
    for d in job_dims {
        dim_pills = dim_pills.child(tab_pill(
            breakdown_pill_key(d),
            d.label(),
            None,
            dim == d,
            k,
            move |st: &mut AppState| st.set_analytics_breakdown_dimension(d),
        ));
    }
    if !compact {
        dim_pills = dim_pills.child(el().w(1.0).h(16.0).mx(4.0).fill(k.c.border_muted));
    }
    for d in attr_dims {
        dim_pills = dim_pills.child(tab_pill(
            breakdown_pill_key(d),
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
            Some("Proposal category, falling back to linked job".to_string()),
        ),
        BreakdownDimension::Skill => (
            &b.by_skill,
            if report.query.platforms.is_empty()
                || report.query.platforms.contains(&Platform::Khamsat)
            {
                Some("Arabic and English skill tags are normalized and merged. Khamsat listings do not include skill tags.".to_string())
            } else {
                Some("Arabic and English skill tags are normalized and merged across proposals and linked jobs".to_string())
            },
        ),
        BreakdownDimension::Language => (&b.by_language, None),
        BreakdownDimension::BudgetBand => (
            &b.by_budget_band,
            Some(
                "USD midpoint from linked job listings; unlinked or non-USD jobs appear separately"
                    .to_string(),
            ),
        ),
        BreakdownDimension::OfferCount => (
            &b.by_offer_count,
            Some(if b.offers_from_baseline_events > 0 {
                format!(
                    "Current offer count from job listings ({} from earliest tracked snapshot)",
                    b.offers_from_baseline_events
                )
            } else {
                "Current offer count from job listings".to_string()
            }),
        ),
        BreakdownDimension::ScoreTier => (
            &b.by_score_tier,
            Some(format!(
                "Score bands: High {}+ · Mid {}–{} · Low <{}",
                b.high_score_threshold,
                b.mid_score_threshold,
                b.high_score_threshold.saturating_sub(1),
                b.mid_score_threshold
            )),
        ),
        BreakdownDimension::Template
        | BreakdownDimension::Persona
        | BreakdownDimension::SendMethod => {
            let bucket_rows = match dim {
                BreakdownDimension::Template => &b.by_template,
                BreakdownDimension::Persona => &b.by_persona,
                _ => &b.by_send_method,
            };
            (
                bucket_rows,
                Some(format!(
                    "{} of {} bids linked via drafts",
                    b.draft_linked_proposals, apps.kpi.total_proposals
                )),
            )
        }
        BreakdownDimension::Rule => (&[], None),
    };

    let content = if dim == BreakdownDimension::Rule {
        panel_empty(
            "analytics-apps-rule-pending",
            &ic::SLIDERS,
            "No rule attribution yet",
            "Apply rule attribution is not recorded for saved proposals.",
            128.0,
            k,
        )
    } else if apps.kpi.total_proposals == 0 || rows.is_empty() {
        panel_empty(
            "analytics-apps-breakdown-empty",
            &ic::FILE_DOCUMENT,
            "No proposal data for this breakdown",
            "Widen the date range or platform filter to inspect outcome segments.",
            128.0,
            k,
        )
    } else {
        breakdown_ledger(rows, compact, k)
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
    apps_card("analytics-apps-panel-breakdowns", k, inner)
}

fn build_response_speed_panel(
    s: &AppState,
    apps: &ApplicationsAnalyticsReport,
    compact: bool,
    k: &Kit,
) -> El {
    let rs = &apps.response_speed;
    let inline_stats = row()
        .gap(16.0)
        .center_y()
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text("Median")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    text(
                        rs.median_secs
                            .map(fmt_duration_secs)
                            .unwrap_or_else(|| "—".to_string()),
                    )
                    .font(k.ty.small_medium.mono())
                    .color(k.c.text_base)
                    .single_line(),
                ),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text("Won median")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    text(
                        rs.won_median_secs
                            .map(fmt_duration_secs)
                            .unwrap_or_else(|| "—".to_string()),
                    )
                    .font(k.ty.small_medium.mono())
                    .color(if rs.won_median_secs.is_some() {
                        success_color(k)
                    } else {
                        k.c.text_faint
                    })
                    .single_line(),
                ),
        );

    let header = section_header(
        "Response speed",
        Some("Time from job post to bid submission"),
        (!compact).then_some(inline_stats.clone()),
        k,
    );

    let body = if rs.sample_count == 0 {
        panel_empty(
            "analytics-apps-speed-empty",
            &ic::OUTLINE_ROTATE_CLOCKWISE,
            "No response-speed samples",
            "Requires both a submission time and a linked job post time.",
            144.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-apps-speed-chart")
            .label("Response speed distribution")
            .height(if compact { 148.0 } else { 184.0 })
            .color(k.c.icon_accent)
            .format(fmt_int_tick)
            .hovered(s.analytics.speed_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.speed_hover = i);
        for b in &rs.buckets {
            chart = chart.bar(b.label.clone(), b.total as f32);
        }
        let mut inner = col().w_full().min_w(0.0).gap(16.0);
        if compact {
            inner = inner.child(inline_stats);
        }
        inner
            .child(
                el().w_full()
                    .min_w(0.0)
                    .pt(CHART_TOP_CLEARANCE)
                    .child(chart.build(k)),
            )
            .child(breakdown_ledger(&rs.buckets, compact, k))
    };

    let mut note_parts = vec![format!(
        "{} of {} bids measured",
        rs.sample_count, apps.kpi.total_proposals
    )];
    if rs.missing_link_or_posted_at > 0 {
        note_parts.push(format!(
            "{} missing job post time",
            rs.missing_link_or_posted_at
        ));
    }
    if rs.negative_delta_skipped > 0 {
        note_parts.push(format!(
            "{} skipped due to clock skew",
            rs.negative_delta_skipped
        ));
    }

    apps_card(
        "analytics-apps-panel-response-speed",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .child(header)
            .child(body)
            .child(
                text(note_parts.join(" · "))
                    .key("analytics-apps-speed-note")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            ),
    )
}

fn build_avg_offer_panel(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let cmp = &report.applications.avg_offer_comparison;
    let header = section_header(
        "Market offer benchmark",
        Some("Market average offers compared with your USD bids"),
        Some(quiet_meta("Mostaql · Kafiil".to_string(), k)),
        k,
    );

    let body = if !cmp.in_scope {
        let non_offer_selected = report
            .query
            .platforms
            .iter()
            .any(|p| matches!(p, Platform::Khamsat | Platform::Nafezly));
        panel_empty(
            "analytics-apps-avg-offer-unsupported",
            &ic::STATUS,
            "Platform-limited metric",
            if non_offer_selected {
                "Average offer data is available on Mostaql and Kafiil only."
            } else {
                "Select Mostaql or Kafiil to inspect average offers."
            },
            144.0,
            k,
        )
    } else if cmp.total_jobs_with_metric == 0
        && cmp.mostaql.my_bid_count == 0
        && cmp.kafiil.my_bid_count == 0
    {
        panel_empty(
            "analytics-apps-avg-offer-empty",
            &ic::STATUS,
            "No average offer data yet",
            "No average offer figures recorded for this range.",
            144.0,
            k,
        )
    } else {
        let chart_el = if cmp.total_jobs_with_metric > 0 {
            let mut chart = BarChart::new("analytics-apps-avg-offer-chart")
                .label("Market average offer amounts")
                .height(148.0)
                .color(k.c.text_muted)
                .format(fmt_int_tick)
                .hovered(s.analytics.avg_offer_hover)
                .on_hover(|st: &mut AppState, i| st.analytics.avg_offer_hover = i);
            for bucket in &cmp.buckets {
                chart = chart.bar(bucket.label, bucket.count as f32);
            }
            el().w_full()
                .min_w(0.0)
                .pt(CHART_TOP_CLEARANCE)
                .child(chart.build(k))
        } else {
            text("No market offer buckets in this range.")
                .font(k.ty.small)
                .color(k.c.text_faint)
        };

        let mut plat_table = col().w_full().min_w(0.0).child(
            row()
                .w_full()
                .h(24.0)
                .gap(8.0)
                .center_y()
                .child(
                    text("Platform")
                        .grow(1.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                )
                .child(
                    text("Market med")
                        .w(76.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("Your med")
                        .w(72.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                )
                .child(
                    text("n")
                        .w(32.0)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .align(Align::End)
                        .single_line(),
                ),
        );

        for ps in [&cmp.mostaql, &cmp.kafiil] {
            if !ps.in_scope {
                continue;
            }
            let market_med = ps
                .market_stats
                .as_ref()
                .map(|st| fmt_usd_whole(st.median))
                .unwrap_or_else(|| "—".to_string());
            let my_med = ps
                .my_bid_median
                .map(fmt_usd_whole)
                .unwrap_or_else(|| "—".to_string());
            plat_table = plat_table.child(Divider::horizontal().build(k)).child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .h(32.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(platform_tile(ps.platform, 16.0, k))
                            .child(
                                text(ps.platform.display_name())
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_base)
                                    .single_line(),
                            ),
                    )
                    .child(
                        text(market_med)
                            .w(76.0)
                            .font(k.ty.small.mono())
                            .color(k.c.text_base)
                            .align(Align::End)
                            .single_line(),
                    )
                    .child(
                        text(my_med)
                            .w(72.0)
                            .font(k.ty.small.mono())
                            .color(if ps.my_bid_median.is_some() {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            })
                            .align(Align::End)
                            .single_line(),
                    )
                    .child(
                        text(ps.market_count.to_string())
                            .w(32.0)
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .align(Align::End)
                            .single_line(),
                    ),
            );
        }

        if cmp.non_usd_skipped > 0 {
            plat_table = plat_table.child(el().h(8.0)).child(
                text(format!("{} non-USD listings skipped", cmp.non_usd_skipped))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
        }

        split_pair(chart_el, 3.0, plat_table, 2.0, compact)
    };

    apps_card(
        "analytics-apps-panel-avg-offer",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .child(header)
            .child(body),
    )
}

fn build_kafiil_agreed_panel(report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let ka = &report.applications.kafiil_agreed;
    let header = section_header(
        "Agreed price & duration",
        Some("Completed contract benchmarks vs. your bids"),
        Some(quiet_meta("Kafiil".to_string(), k)),
        k,
    );

    let body = if !ka.in_scope {
        card_empty(
            "analytics-apps-kafiil-unsupported",
            &ic::STATUS,
            "Kafiil-only metric",
            "Agreed price and duration are published on Kafiil only.",
            144.0,
            compact,
            k,
        )
    } else if ka.price_count == 0 && ka.duration_count == 0 {
        card_empty(
            "analytics-apps-kafiil-empty",
            &ic::STATUS,
            "No completed contracts yet",
            "No completed contract benchmarks recorded in this range.",
            144.0,
            compact,
            k,
        )
    } else {
        let price_buckets: Vec<(String, u64)> = ka
            .price_buckets
            .iter()
            .map(|b| (b.label.to_string(), b.count))
            .collect();
        let dur_buckets: Vec<(String, u64)> = ka
            .duration_buckets
            .iter()
            .map(|b| (b.label.to_string(), b.count))
            .collect();

        let price_range = ka.price_stats.as_ref().map(|st| {
            format!(
                "Min {} · Med {} · Max {} (n={})",
                fmt_usd_whole(st.min),
                fmt_usd_whole(st.median),
                fmt_usd_whole(st.max),
                ka.price_count
            )
        });
        let my_price = ka
            .my_bid_median
            .map(|m| format!("Your bids {}", fmt_usd_whole(m)))
            .unwrap_or_else(|| "No bids yet".to_string());

        let dur_range = ka.duration_stats.as_ref().map(|st| {
            if st.min == st.max {
                format!("{}d (n={})", st.min, ka.duration_count)
            } else {
                format!(
                    "{}d–{}d · Med {} (n={})",
                    st.min,
                    st.max,
                    fmt_days(st.median),
                    ka.duration_count
                )
            }
        });
        let my_dur = ka
            .my_duration_median
            .map(|m| format!("Your bids {}", fmt_days(m)))
            .unwrap_or_else(|| "No bids yet".to_string());

        let mut price_section = col()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Agreed price (USD)")
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .single_line(),
                    )
                    .child(spacer())
                    .child(quiet_meta(my_price, k)),
            )
            .child(if let Some(r) = price_range {
                text(r)
                    .font(TextStyle::new(11.0, 400.0).lh(16.0).mono())
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap()
            } else {
                el().size(0.0, 0.0).a11y_hidden()
            })
            .child(distribution_rows(
                "analytics-apps-kafiil-price-chart",
                &price_buckets,
                ka.price_count,
                72.0,
                k.c.icon_accent,
                !compact,
                k,
            ));
        let mut dur_section = col()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Agreed duration")
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .single_line(),
                    )
                    .child(spacer())
                    .child(quiet_meta(my_dur, k)),
            )
            .child(if let Some(r) = dur_range {
                text(r)
                    .font(TextStyle::new(11.0, 400.0).lh(16.0).mono())
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap()
            } else {
                el().size(0.0, 0.0).a11y_hidden()
            })
            .child(distribution_rows(
                "analytics-apps-kafiil-duration-chart",
                &dur_buckets,
                ka.duration_count,
                72.0,
                k.c.icon_accent,
                !compact,
                k,
            ));
        if !compact {
            price_section = price_section.grow(1.0);
            dur_section = dur_section.grow(1.0);
        }
        let mut content = col()
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .child(price_section)
            .child(Divider::horizontal().build(k))
            .child(dur_section);
        if !compact {
            content = content.grow(1.0);
        }
        if ka.non_usd_price_skipped > 0 {
            content = content.child(
                text(format!(
                    "{} non-USD listings skipped",
                    ka.non_usd_price_skipped
                ))
                .font(k.ty.small)
                .color(k.c.text_faint),
            );
        }
        content
    };

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(body);
    if !compact {
        inner = inner.grow(1.0);
    }
    apps_card("analytics-apps-panel-kafiil-agreed", k, inner)
}

fn build_mostaql_comms_panel(report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let mc = &report.applications.mostaql_comms;
    let header = section_header(
        "Client chat activity",
        Some("Ongoing client chats and tracked increases"),
        Some(quiet_meta("Mostaql".to_string(), k)),
        k,
    );

    let body = if !mc.in_scope {
        card_empty(
            "analytics-apps-comms-unsupported",
            &ic::STATUS,
            "Mostaql-only metric",
            "Client chat activity is tracked on Mostaql only.",
            144.0,
            compact,
            k,
        )
    } else if mc.jobs_with_metric == 0 && mc.total_tracked_events == 0 {
        card_empty(
            "analytics-apps-comms-empty",
            &ic::STATUS,
            "No chat activity yet",
            "No Mostaql listings or tracked events in this range report client chats.",
            144.0,
            compact,
            k,
        )
    } else {
        let active_pct = if mc.jobs_with_metric > 0 {
            Some(format!(
                "{:.0}%",
                mc.jobs_with_active_comms as f64 * 100.0 / mc.jobs_with_metric as f64
            ))
        } else {
            None
        };
        let stat_row = row()
            .w_full()
            .min_w(0.0)
            .gap(16.0)
            .child(stat_pair(
                "Active chats",
                format!("{}/{}", mc.jobs_with_active_comms, mc.jobs_with_metric),
                active_pct,
                k.c.text_base,
                k,
            ))
            .child(stat_pair(
                "Chat increases",
                mc.comms_increased_events.to_string(),
                Some(format!(
                    "{} {}",
                    mc.distinct_jobs_with_comms_increase,
                    if mc.distinct_jobs_with_comms_increase == 1 {
                        "job"
                    } else {
                        "jobs"
                    }
                )),
                if mc.comms_increased_events > 0 {
                    success_color(k)
                } else {
                    k.c.text_base
                },
                k,
            ))
            .child(stat_pair(
                "Status changes",
                mc.status_changed_events.to_string(),
                Some(format!("{} events", mc.total_tracked_events)),
                k.c.text_base,
                k,
            ));

        let mut content = col().w_full().min_w(0.0).gap(16.0).child(stat_row);
        if !compact {
            content = content.grow(1.0);
        }

        if mc.jobs_with_metric > 0 {
            let buckets: Vec<(String, u64)> = mc
                .buckets
                .iter()
                .map(|b| (b.label.to_string(), b.count))
                .collect();
            let mut chats_section = col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(
                    text("Chats per job")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(distribution_rows(
                    "analytics-apps-comms-chart",
                    &buckets,
                    mc.jobs_with_metric,
                    48.0,
                    k.c.icon_accent,
                    !compact,
                    k,
                ));
            if !compact {
                chats_section = chats_section.grow(1.0);
            }
            content = content
                .child(Divider::horizontal().build(k))
                .child(chats_section);
        }

        if !mc.activity_by_day.is_empty() {
            let mut ev_chart = BarChart::new("analytics-apps-comms-events-chart")
                .label("Daily chat increases")
                .height(96.0)
                .color(success_color(k))
                .format(fmt_int_tick);
            for d in &mc.activity_by_day {
                ev_chart = ev_chart.bar(d.label.clone(), d.comms_increased as f32);
            }
            content = content.child(Divider::horizontal().build(k)).child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .child(
                        text("Daily chat increases")
                            .font(k.ty.small_medium)
                            .color(k.c.text_base),
                    )
                    .child(
                        el().w_full()
                            .min_w(0.0)
                            .pt(CHART_TOP_CLEARANCE)
                            .child(ev_chart.build(k)),
                    ),
            );
        }
        content
    };

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(body);
    if !compact {
        inner = inner.grow(1.0);
    }
    apps_card("analytics-apps-panel-mostaql-comms", k, inner)
}

pub fn view_applications_tab(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let apps = &report.applications;
    col()
        .key("analytics-apps-tab-body")
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(build_applications_kpis(apps, compact, k))
        .child(split_pair(
            build_outcomes_panel(apps, compact, k),
            3.0,
            build_draft_funnel_and_quota_panel(apps, compact, k),
            2.0,
            compact,
        ))
        .child(build_breakdowns_panel(s, report, compact, k))
        .child(build_response_speed_panel(s, apps, compact, k))
        .child(build_avg_offer_panel(s, report, compact, k))
        .child(split_pair(
            build_kafiil_agreed_panel(report, compact, k),
            1.0,
            build_mostaql_comms_panel(report, compact, k),
            1.0,
            compact,
        ))
}
