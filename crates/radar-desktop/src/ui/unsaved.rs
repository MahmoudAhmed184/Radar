use crate::ui::state::{AppState, SettingsTab, SidebarView};
use radar_core::{JobCategory, KeywordMode, Platform, ProjectTypeFilter};
use rune::{El, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

/// Reusable snapshot-based dirty tracker for explicit-save editors (#35).
///
/// Compares the live editable value `draft` against `saved_snapshot` using `PartialEq`
/// so undoing edits back to the persisted snapshot automatically clears dirty state.
#[derive(Debug, Clone, PartialEq)]
pub struct DirtyEditor<T: PartialEq> {
    saved_snapshot: T,
    pub draft: T,
}

impl<T: PartialEq> DirtyEditor<T> {
    pub fn new(initial: T) -> Self
    where
        T: Clone,
    {
        Self {
            saved_snapshot: initial.clone(),
            draft: initial,
        }
    }

    pub fn saved(&self) -> &T {
        &self.saved_snapshot
    }

    pub fn is_dirty(&self) -> bool {
        self.draft != self.saved_snapshot
    }

    /// Compares normalized projections of `draft` and `saved_snapshot`.
    pub fn is_dirty_by<U: PartialEq>(&self, normalize: impl Fn(&T) -> U) -> bool {
        normalize(&self.draft) != normalize(&self.saved_snapshot)
    }

    /// Replaces both `saved_snapshot` and `draft` after a successful save or reload.
    pub fn commit(&mut self, saved: T)
    where
        T: Clone,
    {
        self.saved_snapshot = saved.clone();
        self.draft = saved;
    }

    /// Marks the current `draft` as the persisted snapshot.
    pub fn mark_saved(&mut self)
    where
        T: Clone,
    {
        self.saved_snapshot = self.draft.clone();
    }

    /// Reverts `draft` back to the last persisted snapshot.
    pub fn discard(&mut self)
    where
        T: Clone,
    {
        self.draft = self.saved_snapshot.clone();
    }
}

/// Interrupted user action resumed when the shared Unsaved changes dialog resolves to Save/Discard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingAction {
    CloseModal,
    SwitchSettingsTab(SettingsTab),
    SwitchSidebarView(SidebarView),
    /// Item switch target ID (string so integer IDs and #31 UUID personas both fit cleanly).
    SwitchItem {
        id: String,
    },
    QuitApp,
}

/// Explicit-save editors currently guarded by the shared Unsaved changes dialog.
/// Idle `Propose` drafts are intentionally excluded because `Propose` auto-saves on close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedEditorKind {
    FilterProfile,
    SystemPrompt,
    PromptTemplate,
    DefaultTemplate,
    PrefillSettings,
    Persona,
    ScoringPolicy,
}

impl UnsavedEditorKind {
    pub fn label(self) -> &'static str {
        match self {
            UnsavedEditorKind::FilterProfile => "this filter profile",
            UnsavedEditorKind::SystemPrompt => "this system prompt",
            UnsavedEditorKind::PromptTemplate => "this prompt template",
            UnsavedEditorKind::DefaultTemplate => "this Prefill template",
            UnsavedEditorKind::PrefillSettings => "Prefill pricing & delivery settings",
            UnsavedEditorKind::Persona => "this persona",
            UnsavedEditorKind::ScoringPolicy => "scoring & prefill policy settings",
        }
    }
}

/// Active state for the shared **Unsaved changes** confirmation modal (#35).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedChangesDialog {
    pub editor: UnsavedEditorKind,
    pub pending: PendingAction,
}

/// Normalized snapshot of a Filter Profile form for dirty comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSnapshot {
    pub name: String,
    pub enabled: bool,
    pub platforms: Vec<Platform>,
    pub categories: Vec<JobCategory>,
    pub allow_missing_category: bool,
    pub project_type_filter: ProjectTypeFilter,
    pub include_keywords: Vec<String>,
    pub include_mode: KeywordMode,
    pub exclude_keywords: Vec<String>,
    pub tags: Vec<String>,
    pub min_budget: String,
    pub max_budget: String,
    pub allow_missing_budget: bool,
    pub max_offers: String,
}

/// Normalized snapshot of a `#21` System Prompt editor for dirty comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPromptSnapshot {
    pub name: String,
    pub body: String,
    pub is_default: bool,
}

/// Normalized snapshot of a `#21` Prompt Template editor for dirty comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateSnapshot {
    pub name: String,
    pub category: String,
    pub system_prompt_id: Option<i64>,
    pub body: String,
}

/// Normalized snapshot of `#23` freelancer hard-gate profile & scoring policy for `#35` dirty tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoringPolicySnapshot {
    pub fp_min_budget: String,
    pub fp_max_budget: String,
    pub fp_min_days: String,
    pub fp_max_days: String,
    pub fp_active_cap: String,
    pub fp_target_skills: String,
    pub fp_preferred_langs: String,
    pub fp_hard_exclusions: String,
    pub fp_khamsat_cats: String,
    pub fp_available: bool,
    pub pol_min_score: String,
    pub pol_draft_threshold: String,
    pub pol_min_hiring_rate: String,
    pub pol_min_age_days: String,
    pub pol_daily_cap: String,
    pub pol_cooldown_secs: String,
    pub pol_credit_floor: String,
    pub pol_active_limit: String,
    pub pol_max_open: String,
    pub pol_max_in_progress: String,
    pub pol_max_comms: String,
    pub pol_max_offers: String,
    pub pol_style_limit: String,
    pub pol_allow_new_client: bool,
    pub pol_allow_missing_client: bool,
    pub pol_allow_missing_budget: bool,
    pub pol_system_prompt_id: Option<i64>,
}

/// Renders the shared OpenCode-styled **Unsaved changes** `Dialog` (**Discard**, **Stay**, **Save**).
pub fn build_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dialog) = s.unsaved_dialog else {
        return;
    };
    let description = match dialog.pending {
        PendingAction::QuitApp => format!(
            "You have unsaved changes in {}. Save them before quitting Radar?",
            dialog.editor.label()
        ),
        _ => format!(
            "You have unsaved changes in {}. Save them before leaving?",
            dialog.editor.label()
        ),
    };

    let body = text(description)
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .w_full()
        .wrap();

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(
            Button::new("Discard")
                .variant(ButtonVariant::Danger)
                .on_press(|st: &mut AppState| st.resolve_unsaved_discard())
                .build(k)
                .key("unsaved-discard-btn"),
        )
        .child(spacer())
        .child(
            Button::new("Stay")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.cancel_unsaved_dialog())
                .build(k)
                .key("unsaved-stay-btn"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.resolve_unsaved_save())
                .build(k)
                .key("unsaved-save-btn"),
        );

    Dialog::alert("unsaved-changes", "Unsaved changes")
        .open(true)
        .width(440.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.cancel_unsaved_dialog())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::BridgeDispatchResult;
    use crate::ui::state::InFlightDraftMeta;
    use radar_core::{BridgeTarget, ExecutionMode};
    use rune::TextEdit;

    #[test]
    fn propose_idle_excluded_and_in_flight_close_saves_silently_to_drafts() {
        let mut s = AppState::empty();
        s.seed_demo_data();
        s.all_drafts.clear();

        // 1. Idle dirty Propose draft never opens Unsaved changes dialog and auto-saves on close.
        s.open_composer_for_job(1);
        s.composer.as_mut().unwrap().body = TextEdit::new("Idle auto-saved proposal");
        assert!(s.any_explicit_editor_dirty().is_none());
        s.close_composer();
        assert!(s.composer.is_none());
        assert!(s.unsaved_dialog.is_none());
        assert_eq!(s.all_drafts.len(), 1);
        assert_eq!(s.all_drafts[0].draft_text, "Idle auto-saved proposal");

        // 2. Closing Propose during active in-flight Direct Gemini generation shows no dialog,
        //    and persists completed output to a new Drafts row even when draft_id was None.
        s.all_drafts.clear();
        s.open_composer_for_job(1);
        s.in_flight_ai = Some(InFlightDraftMeta {
            seq: 42,
            job_id: 1,
            platform: Platform::Mostaql,
            external_job_id: "1293010".into(),
            draft_id: None,
            mode: ExecutionMode::DirectApi,
            provider: Some("gemini".into()),
            model_name: Some("gemini-helium".into()),
            system_prompt_id: Some(1),
            prompt_template_id: Some(1),
            prompt_snapshot: Some("prompt".into()),
            style_example_ids: vec![],
            persona_id: None,
            persona_name: None,
            user_edited: false,
        });
        s.composer.as_mut().unwrap().generating = true;
        s.composer.as_mut().unwrap().in_flight_seq = Some(42);
        s.close_composer();
        assert!(s.composer.is_none());
        assert!(s.unsaved_dialog.is_none());
        assert!(s.any_explicit_editor_dirty().is_none());

        // Reopen composer on job 2 before job 1's background Gemini call finishes.
        s.open_composer_for_job(2);
        s.composer.as_mut().unwrap().body = TextEdit::new("Job 2 untouched");
        *s.ai_async_result.lock().unwrap() = Some((0, Ok("Background Gemini output".into())));
        assert!(s.drain_ai_async_result());

        assert_eq!(s.composer.as_ref().unwrap().body.text, "Job 2 untouched");
        assert_eq!(s.all_drafts.len(), 1);
        assert_eq!(s.all_drafts[0].job_id, Some(1));
        assert_eq!(s.all_drafts[0].draft_text, "Background Gemini output");

        // 3. Background Web Bridge offline result does NOT overwrite clipboard or launch URL.
        s.close_composer();
        s.in_flight_bridge = Some(InFlightDraftMeta {
            seq: 43,
            job_id: 1,
            platform: Platform::Mostaql,
            external_job_id: "1293010".into(),
            draft_id: None,
            mode: ExecutionMode::WebBridge,
            provider: Some("claude".into()),
            model_name: None,
            system_prompt_id: Some(1),
            prompt_template_id: Some(1),
            prompt_snapshot: Some("prompt".into()),
            style_example_ids: vec![],
            persona_id: None,
            persona_name: None,
            user_edited: false,
        });
        *s.bridge_async_result.lock().unwrap() = Some((
            None,
            BridgeTarget::Claude,
            "bridge prompt".into(),
            BridgeDispatchResult::Offline,
        ));
        assert!(s.drain_bridge_async_result());
        assert_eq!(s.clipboard.read_text().unwrap(), "");
    }
}
