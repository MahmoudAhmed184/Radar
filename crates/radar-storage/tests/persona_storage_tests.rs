use chrono::Utc;
use radar_core::{
    DraftStatus, ExecutionMode, FreelancerPersona, PERSONA_MAX_COUNT, PersonaFields,
    PersonaLanguage, Platform, ProposalDraft, SettingsImportMode,
};
use radar_storage::{DesktopStore, PersonaError, StorageError, parse_settings_import_json};
use rusqlite::Connection;
use tempfile::tempdir;

fn fields(name: &str, lang: PersonaLanguage, is_default: bool) -> PersonaFields {
    PersonaFields {
        name: name.to_string(),
        experience: format!("Experience for {name}"),
        portfolio: format!(
            "https://example.com/{}",
            name.to_lowercase().replace(' ', "-")
        ),
        tone: "Concise and direct.".to_string(),
        language: lang,
        is_default,
    }
}

fn sample_draft(persona_id: Option<String>, persona_name: Option<String>) -> ProposalDraft {
    let now = Utc::now();
    ProposalDraft {
        id: 0,
        job_id: None,
        platform: Platform::Mostaql,
        external_job_id: Some("99001".into()),
        system_prompt_id: None,
        template_id: None,
        prompt_template_id: None,
        draft_text: "Proposal draft body".into(),
        model_name: None,
        execution_mode: Some(ExecutionMode::WebBridge),
        provider: Some("claude".into()),
        prompt_snapshot: Some("prompt".into()),
        suggested_bid: None,
        suggested_days: None,
        currency: Some("USD".into()),
        request_id: None,
        error_reason: None,
        expires_at: None,
        user_edited: false,
        style_example_ids: vec![],
        linter_flags: vec![],
        persona_id,
        persona_name,
        status: DraftStatus::Draft,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn fresh_db_seeds_single_default_arabic_persona_at_v16() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let personas = store.list_personas().unwrap();
    assert_eq!(personas.len(), 1);
    let p = &personas[0];
    assert_eq!(p.name, "Default");
    assert_eq!(p.language, PersonaLanguage::Ar);
    assert!(p.is_default);
    assert_eq!(p.id.len(), 36);
    assert_eq!(p.id.chars().nth(14), Some('4'));

    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 16, "expected user_version >= 16, got {ver}");
    let fk_errors: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check;", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fk_errors, 0);

    // Reopening is idempotent and keeps the exact seeded row.
    drop(store);
    let reopened = DesktopStore::open(&db_path).unwrap();
    assert_eq!(reopened.list_personas().unwrap(), personas);
}

#[test]
fn migrates_legacy_freelancer_profile_bio_into_default_persona_once() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");

    // Create a v15 database with legacy `freelancer_profile.bio`.
    {
        let store = DesktopStore::open(&db_path).unwrap();
        drop(store);
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DELETE FROM freelancer_personas;
             DROP TABLE freelancer_personas;
             DROP TABLE IF EXISTS freelancer_profile;
             CREATE TABLE freelancer_profile (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 bio TEXT,
                 preferred_languages TEXT
             );
             INSERT INTO freelancer_profile (id, bio, preferred_languages)
             VALUES (1, '  Senior Rust engineer with 9 years experience.  ', '[\"en\",\"ar\"]');
             PRAGMA user_version = 15;",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let personas = store.list_personas().unwrap();
    assert_eq!(personas.len(), 1);
    assert_eq!(personas[0].name, "Default");
    assert_eq!(
        personas[0].experience,
        "Senior Rust engineer with 9 years experience."
    );
    assert_eq!(personas[0].language, PersonaLanguage::En);
    assert!(personas[0].is_default);
}

#[test]
fn enforces_bounds_uniqueness_partial_unique_default_and_atomic_switch() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // Seeded "Default" occupies slot 1/10.
    let seeded = store.get_default_persona().unwrap();

    // Case-insensitive duplicate name rejected.
    let err = store
        .create_persona(&fields("default", PersonaLanguage::En, false))
        .unwrap_err();
    assert!(matches!(
        err,
        StorageError::Persona(PersonaError::DuplicateName(_))
    ));

    // Field bounds enforced.
    assert!(
        store
            .create_persona(&fields("   ", PersonaLanguage::En, false))
            .is_err()
    );
    assert!(
        store
            .create_persona(&fields(&"x".repeat(61), PersonaLanguage::En, false))
            .is_err()
    );
    let mut too_long_exp = fields("LongExp", PersonaLanguage::En, false);
    too_long_exp.experience = "a".repeat(3001);
    assert!(store.create_persona(&too_long_exp).is_err());

    let mut too_long_port = fields("LongPort", PersonaLanguage::En, false);
    too_long_port.portfolio = "a".repeat(3001);
    assert!(store.create_persona(&too_long_port).is_err());

    let mut too_long_tone = fields("LongTone", PersonaLanguage::En, false);
    too_long_tone.tone = "a".repeat(501);
    assert!(store.create_persona(&too_long_tone).is_err());

    // Create 9 more personas -> total 10 succeeds, 11th fails.
    let mut created_ids = Vec::new();
    for i in 2..=PERSONA_MAX_COUNT {
        let p = store
            .create_persona(&fields(&format!("Persona {i}"), PersonaLanguage::En, false))
            .unwrap();
        created_ids.push(p.id);
    }
    assert_eq!(store.list_personas().unwrap().len(), PERSONA_MAX_COUNT);
    let eleventh = store
        .create_persona(&fields("Persona 11", PersonaLanguage::Ar, false))
        .unwrap_err();
    assert!(matches!(
        eleventh,
        StorageError::Persona(PersonaError::MaxPersonasReached)
    ));

    // Partial unique index prevents two default rows at the SQLite layer.
    let conn = Connection::open(&db_path).unwrap();
    let res = conn.execute(
        "UPDATE freelancer_personas SET is_default = 1 WHERE id = ?1",
        [&created_ids[0]],
    );
    assert!(
        res.is_err(),
        "partial unique index must reject second default"
    );

    // Atomic switch moves default cleanly.
    let switched = store.set_default_persona(&created_ids[0]).unwrap();
    assert!(switched.is_default);
    assert!(!store.get_persona(&seeded.id).unwrap().unwrap().is_default);
}

#[test]
fn delete_guards_and_draft_snapshot_preservation() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let default_p = store.get_default_persona().unwrap();
    // Cannot delete last persona.
    let err = store.delete_persona(&default_p.id).unwrap_err();
    assert!(matches!(
        err,
        StorageError::Persona(PersonaError::LastPersona)
    ));

    let rust = store
        .create_persona(&fields("Rust Systems", PersonaLanguage::En, false))
        .unwrap();
    let ext = store
        .create_persona(&fields("Browser Extensions", PersonaLanguage::En, false))
        .unwrap();

    // Cannot delete active default when >1 exist.
    let err = store.delete_persona(&default_p.id).unwrap_err();
    assert!(matches!(
        err,
        StorageError::Persona(PersonaError::CannotDeleteDefault)
    ));

    // Save draft bound to `rust` and verify `update_draft` persists persona snapshot.
    let mut draft = store
        .create_draft(&sample_draft(
            Some(rust.id.clone()),
            Some(rust.name.clone()),
        ))
        .unwrap();
    draft.persona_id = Some(ext.id.clone());
    draft.persona_name = Some("Browser Extensions Snapshot".into());
    store.update_draft(&draft).unwrap();

    // Delete via store API: FK sets persona_id = NULL, persona_name snapshot stays intact.
    store.delete_persona(&ext.id).unwrap();
    let after = store.list_drafts().unwrap();
    let saved = after.iter().find(|d| d.id == draft.id).unwrap();
    assert!(saved.persona_id.is_none());
    assert_eq!(
        saved.persona_name.as_deref(),
        Some("Browser Extensions Snapshot")
    );

    // Direct SQL DELETE also triggers `ON DELETE SET NULL` and keeps `persona_name`.
    let draft2 = store
        .create_draft(&sample_draft(
            Some(rust.id.clone()),
            Some("Rust Snapshot".into()),
        ))
        .unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute("DELETE FROM freelancer_personas WHERE id = ?1", [&rust.id])
            .unwrap();
    }
    let after2 = store.list_drafts().unwrap();
    let saved2 = after2.iter().find(|d| d.id == draft2.id).unwrap();
    assert!(saved2.persona_id.is_none());
    assert_eq!(saved2.persona_name.as_deref(), Some("Rust Snapshot"));
}

#[test]
fn settings_export_merge_replace_and_validation_round_trip() {
    let dir = tempdir().unwrap();
    let src = DesktopStore::open(dir.path().join("src.db")).unwrap();
    let dst = DesktopStore::open(dir.path().join("dst.db")).unwrap();

    let src_default = src.get_default_persona().unwrap();
    let src_rust = src
        .create_persona(&fields("Rust API", PersonaLanguage::En, false))
        .unwrap();
    let mut export = src.export_settings().unwrap();
    assert_eq!(export.personas.len(), 2);
    assert_eq!(
        export.default_persona_id.as_deref(),
        Some(src_default.id.as_str())
    );

    let json = src.export_settings_json().unwrap();
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert_eq!(parsed.personas, export.personas);

    // Invalid language rejected by parser.
    let bad_lang = json.replace("\"ar\"", "\"fr\"");
    assert!(matches!(
        parse_settings_import_json(bad_lang.as_bytes()),
        Err(StorageError::SettingsImport(_))
    ));

    // Empty personas or wrong default rejected.
    let mut empty = export.clone();
    empty.personas.clear();
    empty.default_persona_id = None;
    assert!(dst.preview_settings_import(&empty).is_err());

    let mut wrong_default = export.clone();
    wrong_default.default_persona_id = Some(src_rust.id.clone());
    assert!(dst.preview_settings_import(&wrong_default).is_err());

    // Merge into dst keeps dst's default, adds src personas (rename incoming Default to avoid collision).
    let dst_default = dst.get_default_persona().unwrap();
    export.personas[0].name = "Imported Default".to_string();
    let preview = dst.preview_settings_import(&export).unwrap();
    assert_eq!(preview.incoming_persona_count, 2);
    assert_eq!(preview.persona_merge_added_count, 2);
    assert_eq!(preview.persona_merge_replaced_count, 0);
    assert!(!preview.persona_merge_exceeds_limit);

    dst.import_settings(&export, SettingsImportMode::Merge)
        .unwrap();
    assert_eq!(dst.list_personas().unwrap().len(), 3);
    assert_eq!(dst.get_default_persona().unwrap().id, dst_default.id);

    // Merge cap rejection: fill dst to 10 rows, then attempt adding 1 more new persona.
    for i in 4..=10 {
        dst.create_persona(&fields(&format!("Local {i}"), PersonaLanguage::Ar, false))
            .unwrap();
    }
    let now = Utc::now();
    let mut overflow = export.clone();
    overflow.personas = vec![FreelancerPersona {
        id: "overflow-id-11".into(),
        name: "Overflow".into(),
        experience: String::new(),
        portfolio: String::new(),
        tone: String::new(),
        language: PersonaLanguage::En,
        is_default: true,
        created_at: now,
        updated_at: now,
    }];
    overflow.default_persona_id = Some("overflow-id-11".into());
    let overflow_preview = dst.preview_settings_import(&overflow).unwrap();
    assert!(overflow_preview.persona_merge_exceeds_limit);
    assert!(matches!(
        dst.import_settings(&overflow, SettingsImportMode::Merge),
        Err(StorageError::SettingsImport(_))
    ));
    assert_eq!(dst.list_personas().unwrap().len(), 10);

    // Replace swaps cleanly, keeps FK for matching ID, and nulls FK for removed ID while keeping snapshot.
    let kept_draft = dst
        .create_draft(&sample_draft(
            Some(src_rust.id.clone()),
            Some("Rust API".into()),
        ))
        .unwrap();
    let removed_draft = dst
        .create_draft(&sample_draft(
            Some(dst_default.id.clone()),
            Some("Original Default".into()),
        ))
        .unwrap();

    // Swap names AND set src_rust as default inside Replace.
    export.personas[0].name = "Rust API".into();
    export.personas[0].is_default = false;
    export.personas[1].name = "Imported Default".into();
    export.personas[1].is_default = true;
    export.default_persona_id = Some(src_rust.id.clone());

    dst.import_settings(&export, SettingsImportMode::Replace)
        .unwrap();
    assert_eq!(dst.list_personas().unwrap().len(), 2);
    assert_eq!(dst.get_default_persona().unwrap().id, src_rust.id);

    let after_drafts = dst.list_drafts().unwrap();
    assert_eq!(
        after_drafts
            .iter()
            .find(|d| d.id == kept_draft.id)
            .unwrap()
            .persona_id
            .as_deref(),
        Some(src_rust.id.as_str())
    );
    let rem = after_drafts
        .iter()
        .find(|d| d.id == removed_draft.id)
        .unwrap();
    assert!(rem.persona_id.is_none());
    assert_eq!(rem.persona_name.as_deref(), Some("Original Default"));
}
