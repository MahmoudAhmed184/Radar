use crate::ui::state::AppState;
use crate::ui::theme::{danger_color, warning_color};
use radar_core::BackupValidationInfo;
use rune::{El, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Dialog, Kit};
use std::path::PathBuf;

/// Startup database corruption recovery dialog state (#84).
///
/// Shown before `BridgeServer`, `run_mode_coordinator`, or background sync loops are spawned.
#[derive(Debug, Clone)]
pub struct StartupRecoveryState {
    pub db_path: PathBuf,
    pub error_reason: String,
    pub quarantined_paths: Vec<PathBuf>,
    pub newest_auto_backup: Option<BackupValidationInfo>,
    pub error_message: Option<String>,
    pub busy: bool,
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Renders the non-dismissible startup database corruption recovery dialog (#84).
pub fn build_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref rec) = s.startup_recovery else {
        return;
    };

    let quarantine_summary = if rec.quarantined_paths.is_empty() {
        "No damaged files needed to be moved.".to_string()
    } else {
        let names = rec
            .quarantined_paths
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect::<Vec<_>>()
            .join(", ");
        format!("Preserved damaged files: {names}")
    };

    let mut body = col()
        .key("startup-recovery-dialog-body")
        .w_full()
        .gap(12.0)
        .child(
            text(
                "Radar detected that your local database could not be opened safely. \
                 Damaged files were quarantined instead of deleted, and background sync \
                 has been paused until you choose how to recover.",
            )
            .font(k.ty.ui)
            .color(k.c.text_base)
            .w_full()
            .wrap(),
        )
        .child(
            col()
                .w_full()
                .gap(4.0)
                .padding(12.0)
                .radius(k.radius.md)
                .fill(k.c.bg_base)
                .border(0.5, k.c.border_muted)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("Details")
                                .font(k.ty.small_medium)
                                .color(warning_color(k)),
                        )
                        .child(
                            Badge::new("Quarantined")
                                .variant(BadgeVariant::Warning)
                                .build(k),
                        ),
                )
                .child(
                    text(rec.error_reason.clone())
                        .font(k.ty.caption().mono())
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap(),
                )
                .child(
                    text(quarantine_summary)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap(),
                ),
        );

    if let Some(ref backup) = rec.newest_auto_backup {
        let name = backup
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| backup.path.display().to_string());
        body = body.child(
            col()
                .key("startup-recovery-latest-card")
                .w_full()
                .gap(4.0)
                .padding(12.0)
                .radius(k.radius.md)
                .fill(k.c.bg_base)
                .border(0.5, k.c.border_muted)
                .child(
                    text("Newest verified automatic backup")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text(format!(
                        "{name} · {} · schema v{} · {} tables",
                        format_bytes(backup.size_bytes),
                        backup.user_version,
                        backup.table_count
                    ))
                    .font(k.ty.caption().mono())
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
                ),
        );
    } else {
        body = body.child(
            text("No verified automatic backup was found in the default backups folder. Choose a backup file or start with a fresh database.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap()
                .key("startup-recovery-no-backup-note"),
        );
    }

    if let Some(ref err) = rec.error_message {
        body = body.child(
            text(err.clone())
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap()
                .key("startup-recovery-error"),
        );
    }

    let has_latest = rec.newest_auto_backup.is_some();
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(
            Button::new(if rec.busy {
                "Working…"
            } else {
                "Start fresh"
            })
            .variant(ButtonVariant::Neutral)
            .disabled(rec.busy)
            .on_press(|st: &mut AppState| st.trigger_recovery_start_fresh())
            .build(k)
            .key("recovery-start-fresh-btn"),
        )
        .child(spacer())
        .child(
            Button::new("Choose backup file…")
                .variant(ButtonVariant::Neutral)
                .disabled(rec.busy)
                .on_press(|st: &mut AppState| st.trigger_recovery_pick_file())
                .build(k)
                .key("recovery-pick-file-btn"),
        )
        .child(
            Button::new("Restore newest backup")
                .variant(ButtonVariant::Contrast)
                .disabled(rec.busy || !has_latest)
                .on_press(|st: &mut AppState| st.trigger_recovery_restore_latest())
                .build(k)
                .key("recovery-restore-latest-btn"),
        );

    Dialog::alert("startup-recovery-dialog", "Database recovery required")
        .open(true)
        .width(560.0)
        .fit()
        .body_padded(true)
        .close_button(false)
        .click_outside(false)
        .on_close(|_: &mut AppState| {})
        .child(body)
        .footer(footer)
        .build(k, layer);
}
