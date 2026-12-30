use crate::profile_detect::detect_connected_account_defaults;
use crate::ui::state::AppState;
use crate::ui::theme::{status_dot, warning_color};
use chrono::Utc;
use radar_core::{
    DEFAULT_PERSONA_NAME, DetectedAccountDefaults, FreelancerPersona, PERSONA_EXPERIENCE_MAX_CHARS,
    PERSONA_PORTFOLIO_MAX_CHARS, PersonaFields, PersonaLanguage, Platform, normalize_text,
    seed_language_from_preferred, truncate_utc_secs,
};
use rune::{Direction, El, ScrollSpec, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Dialog, Divider, Kit,
    ScrollBar,
};
use rune_theme_opencode::icons as ic;
use std::collections::HashSet;
use std::sync::Arc;

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    trimmed.chars().take(max_chars).collect()
}

fn diff_additive(existing: &[String], candidates: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|s| normalize_text(s))
        .filter(|s| !s.is_empty())
        .collect();
    let mut additions = Vec::new();
    for item in candidates {
        let clean = item.trim();
        let key = normalize_text(clean);
        if !key.is_empty() && seen.insert(key) {
            additions.push(clean.to_string());
        }
    }
    additions
}

fn merge_additive(existing: &[String], additions: &[String]) -> Vec<String> {
    let mut merged = existing.to_vec();
    let mut seen: HashSet<String> = merged
        .iter()
        .map(|s| normalize_text(s))
        .filter(|s| !s.is_empty())
        .collect();
    for item in additions {
        let clean = item.trim();
        let key = normalize_text(clean);
        if !key.is_empty() && seen.insert(key) {
            merged.push(clean.to_string());
        }
    }
    merged
}

/// Interactive preview & selective confirmation state for **Detect from connected accounts** (`#90`).
#[derive(Debug, Clone)]
pub struct ProfileDetectDialogState {
    pub detected: DetectedAccountDefaults,
    pub new_skills: Vec<String>,
    pub new_languages: Vec<String>,
    pub new_khamsat_categories: Vec<String>,
    pub target_persona_id: Option<String>,
    pub target_persona_name: String,
    pub existing_experience_non_empty: bool,
    pub existing_portfolio_non_empty: bool,
    pub apply_skills: bool,
    pub apply_languages: bool,
    pub apply_khamsat_categories: bool,
    pub apply_bio: bool,
    pub apply_portfolio: bool,
}

impl ProfileDetectDialogState {
    pub fn from_detected(s: &AppState, detected: DetectedAccountDefaults) -> Self {
        let new_skills =
            diff_additive(&s.freelancer_profile.target_skills, &detected.target_skills);
        let new_languages = diff_additive(
            &s.freelancer_profile.preferred_languages,
            &detected.preferred_languages,
        );
        let new_khamsat_categories = diff_additive(
            &s.freelancer_profile.khamsat_categories,
            &detected.khamsat_categories,
        );
        let target_persona = s.default_persona();
        let target_persona_id = target_persona.map(|p| p.id.clone());
        let target_persona_name = target_persona
            .map(|p| p.name.clone())
            .unwrap_or_else(|| DEFAULT_PERSONA_NAME.to_string());
        let existing_experience_non_empty =
            target_persona.is_some_and(|p| !p.experience.trim().is_empty());
        let existing_portfolio_non_empty =
            target_persona.is_some_and(|p| !p.portfolio.trim().is_empty());

        let has_bio = detected
            .bio_seed
            .as_deref()
            .is_some_and(|b| !b.trim().is_empty());
        let has_portfolio = detected
            .portfolio_seed
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());

        Self {
            apply_skills: !new_skills.is_empty(),
            apply_languages: !new_languages.is_empty(),
            apply_khamsat_categories: !new_khamsat_categories.is_empty(),
            // Never pre-check overwrite when the user already wrote experience or portfolio text.
            apply_bio: has_bio && !existing_experience_non_empty,
            apply_portfolio: has_portfolio && !existing_portfolio_non_empty,
            detected,
            new_skills,
            new_languages,
            new_khamsat_categories,
            target_persona_id,
            target_persona_name,
            existing_experience_non_empty,
            existing_portfolio_non_empty,
        }
    }

    pub fn has_any_selected(&self) -> bool {
        (self.apply_skills && !self.new_skills.is_empty())
            || (self.apply_languages && !self.new_languages.is_empty())
            || (self.apply_khamsat_categories && !self.new_khamsat_categories.is_empty())
            || (self.apply_bio && self.detected.bio_seed.is_some())
            || (self.apply_portfolio && self.detected.portfolio_seed.is_some())
    }
}

/// Shared **Detect from connected accounts** button rendered in Settings (`#90`).
pub fn detect_button(s: &AppState, key: &'static str, k: &Kit) -> El {
    let busy = s.profile_detect_in_flight;
    let mut btn = Button::new(if busy {
        "Detecting…"
    } else {
        "Detect from connected accounts"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Small)
    .disabled(busy)
    .on_press(|st: &mut AppState| st.start_profile_detect());
    if busy {
        btn = btn.leading(status_dot(k.c.text_muted, 6.0));
    } else {
        btn = btn.icon(&ic::REFRESH);
    }
    btn.build(k).key(key)
}

struct PreviewRowSpec {
    row_key: &'static str,
    checkbox_key: &'static str,
    checked: bool,
    disabled: bool,
    title: String,
    subtitle: String,
    preview: Option<String>,
    warning: Option<String>,
}

fn preview_row(spec: PreviewRowSpec, k: &Kit, on_toggle: impl Fn(&mut AppState) + 'static) -> El {
    let mut details = col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            Checkbox::new(spec.checked)
                .label(spec.title)
                .disabled(spec.disabled)
                .on_toggle(on_toggle)
                .build(k)
                .key(spec.checkbox_key),
        )
        .child(
            text(spec.subtitle)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
    if let Some(warn) = spec.warning {
        details = details.child(
            text(warn)
                .font(k.ty.small)
                .color(warning_color(k))
                .w_full()
                .wrap(),
        );
    }
    if let Some(prev) = spec.preview {
        details = details.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .radius(k.radius.md)
                .fill(k.c.layer_02)
                .border(0.5, k.c.border_muted)
                .child(
                    text(prev)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                ),
        );
    }
    el().key(spec.row_key)
        .w_full()
        .min_w(0.0)
        .py(10.0)
        .child(details)
}

/// Review and selective confirmation modal before saving auto-detected account defaults (`#90`).
pub fn build_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.profile_detect_dialog else {
        return;
    };

    let mut handles_row = row().w_full().gap(6.0).center_y().flex_wrap();
    for (platform, handle) in &dlg.detected.handles {
        handles_row = handles_row.child(
            Badge::new(format!("{}: @{handle}", platform.display_name()))
                .variant(BadgeVariant::Success)
                .build(k)
                .key(format!("profile-detect-handle-{}", platform.as_str())),
        );
    }
    if dlg.detected.handles.is_empty() {
        handles_row = handles_row.child(
            Badge::new("No signed-in handles found")
                .variant(BadgeVariant::Warning)
                .build(k),
        );
    }

    let mut content = col().w_full().min_w(0.0).gap(10.0).child(
        col()
            .w_full()
            .gap(6.0)
            .child(
                text("Connected accounts detected")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(handles_row),
    );

    if !dlg.detected.errors.is_empty() {
        let mut errs = col()
            .key("profile-detect-errors")
            .w_full()
            .gap(2.0)
            .px(10.0)
            .py(8.0)
            .radius(k.radius.md)
            .fill(k.c.layer_02)
            .border(0.5, k.c.border_muted);
        for (platform, msg) in &dlg.detected.errors {
            errs = errs.child(
                text(format!("{}: {msg}", platform.display_name()))
                    .font(k.ty.small)
                    .color(warning_color(k))
                    .w_full()
                    .wrap(),
            );
        }
        content = content.child(errs);
    }

    let mut items = col().w_full().min_w(0.0);

    // 1. Target skills (additive)
    let skills_subtitle = if dlg.new_skills.is_empty() {
        if dlg.detected.target_skills.is_empty() {
            "No skills found on connected profiles.".to_string()
        } else {
            "All detected skills are already in your Target skills.".to_string()
        }
    } else {
        format!(
            "Adds {} new skill(s) without removing existing manual entries.",
            dlg.new_skills.len()
        )
    };
    items = items.child(preview_row(
        PreviewRowSpec {
            row_key: "profile-detect-row-skills",
            checkbox_key: "profile-detect-chk-skills",
            checked: dlg.apply_skills,
            disabled: dlg.new_skills.is_empty(),
            title: format!("Target skills (+{})", dlg.new_skills.len()),
            subtitle: skills_subtitle,
            preview: (!dlg.new_skills.is_empty()).then(|| dlg.new_skills.join(", ")),
            warning: None,
        },
        k,
        |st: &mut AppState| {
            if let Some(d) = st.profile_detect_dialog.as_mut() {
                d.apply_skills = !d.apply_skills;
            }
        },
    ));
    items = items.child(Divider::horizontal().build(k));

    // 2. Preferred languages (additive)
    let langs_subtitle = if dlg.new_languages.is_empty() {
        if dlg.detected.preferred_languages.is_empty() {
            "No languages detected from profile bios.".to_string()
        } else {
            "All detected languages are already in your Preferred languages.".to_string()
        }
    } else {
        format!(
            "Adds {} language code(s) without removing existing entries.",
            dlg.new_languages.len()
        )
    };
    items = items.child(preview_row(
        PreviewRowSpec {
            row_key: "profile-detect-row-langs",
            checkbox_key: "profile-detect-chk-langs",
            checked: dlg.apply_languages,
            disabled: dlg.new_languages.is_empty(),
            title: format!("Preferred languages (+{})", dlg.new_languages.len()),
            subtitle: langs_subtitle,
            preview: (!dlg.new_languages.is_empty()).then(|| dlg.new_languages.join(", ")),
            warning: None,
        },
        k,
        |st: &mut AppState| {
            if let Some(d) = st.profile_detect_dialog.as_mut() {
                d.apply_languages = !d.apply_languages;
            }
        },
    ));
    items = items.child(Divider::horizontal().build(k));

    // 3. Khamsat categories (additive)
    let cats_subtitle = if dlg.new_khamsat_categories.is_empty() {
        if dlg.detected.khamsat_categories.is_empty() {
            "No Khamsat services found to infer categories.".to_string()
        } else {
            "All detected Khamsat categories are already saved.".to_string()
        }
    } else {
        format!(
            "Adds {} category label(s) from your Khamsat services.",
            dlg.new_khamsat_categories.len()
        )
    };
    items = items.child(preview_row(
        PreviewRowSpec {
            row_key: "profile-detect-row-khamsat",
            checkbox_key: "profile-detect-chk-khamsat",
            checked: dlg.apply_khamsat_categories,
            disabled: dlg.new_khamsat_categories.is_empty(),
            title: format!("Khamsat categories (+{})", dlg.new_khamsat_categories.len()),
            subtitle: cats_subtitle,
            preview: (!dlg.new_khamsat_categories.is_empty())
                .then(|| dlg.new_khamsat_categories.join(", ")),
            warning: None,
        },
        k,
        |st: &mut AppState| {
            if let Some(d) = st.profile_detect_dialog.as_mut() {
                d.apply_khamsat_categories = !d.apply_khamsat_categories;
            }
        },
    ));
    items = items.child(Divider::horizontal().build(k));

    // 4. Persona experience seed (never silently overwrites)
    let bio_preview = dlg
        .detected
        .bio_seed
        .as_deref()
        .map(|b| truncate_chars(b, 420));
    let bio_title = if dlg.existing_experience_non_empty {
        format!(
            "Replace experience in persona \"{}\"",
            dlg.target_persona_name
        )
    } else {
        format!("Seed experience in persona \"{}\"", dlg.target_persona_name)
    };
    let bio_warn = (dlg.existing_experience_non_empty && bio_preview.is_some()).then(|| {
        "Existing experience is already populated — left unchecked to avoid overwriting your edits."
            .to_string()
    });
    let bio_sub = if bio_preview.is_none() {
        "No bio text found on connected profiles.".to_string()
    } else {
        "Extracted from the richest connected marketplace bio. Updates your default persona in Drafting.".to_string()
    };
    items = items.child(preview_row(
        PreviewRowSpec {
            row_key: "profile-detect-row-bio",
            checkbox_key: "profile-detect-chk-bio",
            checked: dlg.apply_bio,
            disabled: bio_preview.is_none(),
            title: bio_title,
            subtitle: bio_sub,
            preview: bio_preview,
            warning: bio_warn,
        },
        k,
        |st: &mut AppState| {
            if let Some(d) = st.profile_detect_dialog.as_mut() {
                d.apply_bio = !d.apply_bio;
            }
        },
    ));
    items = items.child(Divider::horizontal().build(k));

    // 5. Persona portfolio seed (never silently overwrites)
    let port_preview = dlg
        .detected
        .portfolio_seed
        .as_deref()
        .map(|p| truncate_chars(p, 420));
    let port_title = if dlg.existing_portfolio_non_empty {
        format!(
            "Replace portfolio in persona \"{}\"",
            dlg.target_persona_name
        )
    } else {
        format!("Seed portfolio in persona \"{}\"", dlg.target_persona_name)
    };
    let port_warn = (dlg.existing_portfolio_non_empty && port_preview.is_some()).then(|| {
        "Existing portfolio is already populated — left unchecked to avoid overwriting your edits."
            .to_string()
    });
    let port_sub = if port_preview.is_none() {
        "No portfolio items or services found on connected profiles.".to_string()
    } else {
        "Combined unique portfolio and Khamsat service links. Updates your default persona in Drafting.".to_string()
    };
    items = items.child(preview_row(
        PreviewRowSpec {
            row_key: "profile-detect-row-portfolio",
            checkbox_key: "profile-detect-chk-portfolio",
            checked: dlg.apply_portfolio,
            disabled: port_preview.is_none(),
            title: port_title,
            subtitle: port_sub,
            preview: port_preview,
            warning: port_warn,
        },
        k,
        |st: &mut AppState| {
            if let Some(d) = st.profile_detect_dialog.as_mut() {
                d.apply_portfolio = !d.apply_portfolio;
            }
        },
    ));

    let scroll = col()
        .key("profile-detect-scroll")
        .w_full()
        .max_h(440.0)
        .min_h(120.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content.child(items))
        .scroll_bar(k);

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.profile_detect_dialog = None)
                .build(k)
                .key("profile-detect-cancel-btn"),
        )
        .child(
            Button::new("Apply selected")
                .variant(ButtonVariant::Contrast)
                .disabled(!dlg.has_any_selected())
                .on_press(|st: &mut AppState| st.apply_profile_detect_selection())
                .build(k)
                .key("profile-detect-apply-btn"),
        );

    Dialog::new("profile-detect", "Detected account defaults")
        .open(true)
        .width(640.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.profile_detect_dialog = None)
        .child(scroll)
        .footer(footer)
        .build(k, layer);
}

impl AppState {
    /// Fetches authenticated freelancer profiles via `#14`'s `auth_fetch` bridge and opens the
    /// selective confirmation preview without mutating any saved settings (`#90`).
    pub fn start_profile_detect(&mut self) {
        if self.profile_detect_in_flight {
            return;
        }
        let platforms: Vec<Platform> = Platform::ALL
            .into_iter()
            .filter(|&p| self.is_platform_enabled(p))
            .collect();
        if platforms.is_empty() {
            self.push_toast(
                "Enable at least one marketplace in Settings -> Platforms.",
                None,
            );
            return;
        }

        let bridge_srv = self.bridge_server.clone();
        let Some(port) = self.auth_fetch_port.clone() else {
            self.push_toast(
                "Connect the Radar Companion extension to detect profile defaults.",
                None,
            );
            return;
        };
        if bridge_srv.is_none() && !port.is_connected() {
            self.push_toast(
                "Extension offline — open your browser with Radar Companion to detect accounts.",
                None,
            );
            return;
        }
        let (Some(engine), Some(rt)) = (self.engine.clone(), self.tokio_handle.clone()) else {
            self.push_toast("Profile detection is unavailable in preview mode.", None);
            return;
        };

        if !port.is_connected() {
            self.push_toast("Waiting for Radar Companion…", None);
        }
        self.profile_detect_in_flight = true;
        let slot = Arc::clone(&self.profile_detect_async_result);
        let launch_url = crate::proposal_sync::primary_sync_launch_url(platforms[0]);
        let close_tab_fallback = self.ai_settings.close_cold_launched_tab;

        rt.spawn(async move {
            let mut launched_tab = false;
            if let Some(ref srv) = bridge_srv
                && !srv.is_connected()
            {
                let (connected, did_launch) = srv.ensure_connected_or_launch(launch_url).await;
                launched_tab = did_launch;
                if !connected {
                    *slot.lock().expect("profile detect result mutex") =
                        Some(DetectedAccountDefaults {
                            errors: vec![(
                                platforms[0],
                                "Extension offline — open your browser with Radar Companion."
                                    .to_string(),
                            )],
                            ..DetectedAccountDefaults::default()
                        });
                    engine.notify_ui();
                    return;
                }
            }

            let detected = detect_connected_account_defaults(port, platforms, Utc::now()).await;
            *slot.lock().expect("profile detect result mutex") = Some(detected);
            engine.notify_ui();

            let should_close = engine
                .store
                .get_ai_settings()
                .map(|s| s.close_cold_launched_tab)
                .unwrap_or(close_tab_fallback);
            if launched_tab
                && should_close
                && let Some(ref srv) = bridge_srv
            {
                srv.close_launched_tab(launch_url);
            }
        });
    }

    /// Opens the confirmation modal once background profile detection finishes (`#90`).
    pub fn drain_profile_detect_result(&mut self) -> bool {
        let maybe_res = self
            .profile_detect_async_result
            .lock()
            .expect("profile detect result mutex")
            .take();
        let Some(detected) = maybe_res else {
            return false;
        };
        self.profile_detect_in_flight = false;
        if detected.handles.is_empty() && !detected.errors.is_empty() {
            let summary = detected
                .errors
                .iter()
                .map(|(p, e)| format!("{}: {e}", p.display_name()))
                .collect::<Vec<_>>()
                .join(" · ");
            self.push_toast(format!("Account detection failed — {summary}"), None);
            return true;
        }
        self.profile_detect_dialog = Some(ProfileDetectDialogState::from_detected(self, detected));
        true
    }

    /// Applies ONLY the user-checked suggestions from [`Self::profile_detect_dialog`] without
    /// silently overwriting manual edits (`#90`).
    pub fn apply_profile_detect_selection(&mut self) {
        let Some(dlg) = self.profile_detect_dialog.take() else {
            return;
        };
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);

        let mut applied_parts: Vec<String> = Vec::new();
        let mut next_fp = self.freelancer_profile.clone();
        let mut fp_changed = false;

        if dlg.apply_skills && !dlg.new_skills.is_empty() {
            let merged = merge_additive(&next_fp.target_skills, &dlg.new_skills);
            let added = merged.len().saturating_sub(next_fp.target_skills.len());
            if added > 0 {
                next_fp.target_skills = merged;
                fp_changed = true;
                applied_parts.push(format!("{added} skill(s)"));
            }
        }
        if dlg.apply_languages && !dlg.new_languages.is_empty() {
            let merged = merge_additive(&next_fp.preferred_languages, &dlg.new_languages);
            let added = merged
                .len()
                .saturating_sub(next_fp.preferred_languages.len());
            if added > 0 {
                next_fp.preferred_languages = merged;
                fp_changed = true;
                applied_parts.push(format!("{added} language(s)"));
            }
        }
        if dlg.apply_khamsat_categories && !dlg.new_khamsat_categories.is_empty() {
            let merged = merge_additive(&next_fp.khamsat_categories, &dlg.new_khamsat_categories);
            let added = merged
                .len()
                .saturating_sub(next_fp.khamsat_categories.len());
            if added > 0 {
                next_fp.khamsat_categories = merged;
                fp_changed = true;
                applied_parts.push(format!("{added} Khamsat category(s)"));
            }
        }

        if fp_changed {
            if let Some(engine) = &self.engine {
                match engine.store.save_freelancer_profile(&next_fp, now) {
                    Ok(saved) => self.freelancer_profile = saved,
                    Err(err) => {
                        self.push_toast(
                            format!("Failed to save detected preferences: {err}"),
                            None,
                        );
                        return;
                    }
                }
            } else {
                next_fp.profile_version += 1;
                next_fp.updated_at = truncate_utc_secs(now);
                self.freelancer_profile = next_fp;
            }
            self.sync_scoring_inputs_from_models();
            self.recompute_visible_scores_for_policy(now);
        }

        let want_bio = dlg.apply_bio
            && dlg
                .detected
                .bio_seed
                .as_deref()
                .is_some_and(|b| !b.trim().is_empty());
        let want_port = dlg.apply_portfolio
            && dlg
                .detected
                .portfolio_seed
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty());

        if want_bio || want_port {
            let existing = dlg
                .target_persona_id
                .as_deref()
                .and_then(|id| self.personas.iter().find(|p| p.id == id))
                .cloned()
                .or_else(|| self.default_persona().cloned());

            let next_exp = if want_bio {
                truncate_chars(
                    dlg.detected.bio_seed.as_deref().unwrap_or(""),
                    PERSONA_EXPERIENCE_MAX_CHARS,
                )
            } else {
                existing
                    .as_ref()
                    .map(|p| p.experience.clone())
                    .unwrap_or_default()
            };
            let next_port = if want_port {
                truncate_chars(
                    dlg.detected.portfolio_seed.as_deref().unwrap_or(""),
                    PERSONA_PORTFOLIO_MAX_CHARS,
                )
            } else {
                existing
                    .as_ref()
                    .map(|p| p.portfolio.clone())
                    .unwrap_or_default()
            };

            let lang = existing.as_ref().map(|p| p.language).unwrap_or_else(|| {
                let joined = dlg.detected.preferred_languages.join(",");
                if joined.is_empty() {
                    PersonaLanguage::Ar
                } else {
                    seed_language_from_preferred(Some(&joined))
                }
            });
            let fields = PersonaFields {
                name: existing
                    .as_ref()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| DEFAULT_PERSONA_NAME.to_string()),
                experience: next_exp,
                portfolio: next_port,
                tone: existing
                    .as_ref()
                    .map(|p| p.tone.clone())
                    .unwrap_or_default(),
                language: lang,
                is_default: existing.as_ref().is_none_or(|p| p.is_default),
            };

            if let Some(engine) = &self.engine {
                let res = if let Some(ref ex) = existing {
                    engine.store.update_persona(&ex.id, &fields)
                } else {
                    engine.store.create_persona(&fields)
                };
                match res {
                    Ok(_) => {
                        if let Ok(list) = engine.store.list_personas() {
                            self.personas = list;
                        }
                    }
                    Err(err) => {
                        self.push_toast(format!("Failed to save persona seed text: {err}"), None);
                        return;
                    }
                }
            } else if let Some(ref ex) = existing {
                if let Some(p) = self.personas.iter_mut().find(|p| p.id == ex.id) {
                    p.experience = fields.experience;
                    p.portfolio = fields.portfolio;
                    p.updated_at = truncate_utc_secs(now);
                }
            } else {
                self.personas.push(FreelancerPersona {
                    id: radar_core::generate_uuid_v4(),
                    name: fields.name,
                    experience: fields.experience,
                    portfolio: fields.portfolio,
                    tone: fields.tone,
                    language: fields.language,
                    is_default: true,
                    created_at: truncate_utc_secs(now),
                    updated_at: truncate_utc_secs(now),
                });
            }

            if want_bio {
                applied_parts.push("persona experience".to_string());
            }
            if want_port {
                applied_parts.push("persona portfolio".to_string());
            }
        }

        if applied_parts.is_empty() {
            self.push_toast("No new defaults selected to apply.", None);
        } else {
            self.push_toast(
                format!("Applied detected defaults: {}", applied_parts.join(", ")),
                None,
            );
        }
    }
}
