use chrono::{DateTime, Utc};
use radar_core::BackupValidationInfo;
use radar_storage::{
    DesktopStore, StorageError, default_backup_dir_for_db, find_newest_verified_auto_backup,
    quarantine_database_files,
};
use std::path::{Path, PathBuf};

/// Outcome of opening `desktop.db` at startup with corruption detection and quarantine (#84).
pub enum StartupDbOutcome {
    Ready(DesktopStore),
    Quarantined {
        db_path: PathBuf,
        reason: String,
        quarantined_paths: Vec<PathBuf>,
        newest_auto_backup: Option<BackupValidationInfo>,
    },
}

/// Attempts to open `db_path`, quarantining damaged `.db`, `-wal`, and `-shm` files on
/// `StorageError::DatabaseCorrupt` instead of panicking or deleting user data (#84).
///
/// Non-corruption errors (for example permission denied) are returned unchanged.
pub fn open_or_quarantine_store(
    db_path: &Path,
    now: DateTime<Utc>,
) -> Result<StartupDbOutcome, StorageError> {
    match DesktopStore::open(db_path) {
        Ok(store) => Ok(StartupDbOutcome::Ready(store)),
        Err(StorageError::DatabaseCorrupt { path, reason }) => {
            let quarantined_paths = quarantine_database_files(db_path, now)?;
            let newest_auto_backup =
                find_newest_verified_auto_backup(&default_backup_dir_for_db(db_path));
            Ok(StartupDbOutcome::Quarantined {
                db_path: path,
                reason,
                quarantined_paths,
                newest_auto_backup,
            })
        }
        Err(err) => Err(err),
    }
}
