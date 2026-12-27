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
fn persona_seed_bounds_default_switch_delete_guards_and_draft_snapshots() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // 1. Fresh DB seeds a single default Arabic persona at v16+, idempotent across reopen.
    let personas = store.list_personas().unwrap();
    assert_eq!(personas.len(), 1);
    let seeded = &personas[0];
    assert_eq!(seeded.name, "Default");
    assert_eq!(seeded.language, PersonaLanguage::Ar);
    assert!(seeded.is_default);
    assert_eq!(seeded.id.len(), 36);
    assert_eq!(seeded.id.chars().nth(14), Some('4'));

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

    // Cannot delete last remaining persona.
    assert!(matches!(
        store.delete_persona(&seeded.id).unwrap_err(),
        StorageError::Persona(PersonaError::LastPersona)
    ));

    // Reopening is idempotent.
    drop(conn);
    drop(store);
    let store = DesktopStore::open(&db_path).unwrap();
    assert_eq!(store.list_personas().unwrap(), personas);

    // 2. Bounds, NOCASE uniqueness, max count, partial unique index, and atomic default switch.
    assert!(matches!(
        store
            .create_persona(&fields("default", PersonaLanguage::En, false))
            .unwrap_err(),
        StorageError::Persona(PersonaError::DuplicateName(_))
    ));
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

    let mut created_ids = Vec::new();
    for i in 2..=PERSONA_MAX_COUNT {
        let p = store
            .create_persona(&fields(&format!("Persona {i}"), PersonaLanguage::En, false))
            .unwrap();
        created_ids.push(p.id);
    }
    assert_eq!(store.list_personas().unwrap().len(), PERSONA_MAX_COUNT);
    assert!(matches!(
        store
            .create_persona(&fields("Persona 11", PersonaLanguage::Ar, false))
            .unwrap_err(),
        StorageError::Persona(PersonaError::MaxPersonasReached)
    ));

    // Cannot delete active default when >1 exist.
    assert!(matches!(
        store.delete_persona(&seeded.id).unwrap_err(),
        StorageError::Persona(PersonaError::CannotDeleteDefault)
    ));

    // Partial unique index prevents two default rows at SQLite layer.
    let conn = Connection::open(&db_path).unwrap();
    assert!(
        conn.execute(
            "UPDATE freelancer_personas SET is_default = 1 WHERE id = ?1",
            [&created_ids[0]],
        )
        .is_err(),
        "partial unique index must reject second default"
    );

    // Atomic switch moves default cleanly.
    let switched = store.set_default_persona(&created_ids[0]).unwrap();
    assert!(switched.is_default);
    assert!(!store.get_persona(&seeded.id).unwrap().unwrap().is_default);

    // 3. Delete via API and direct SQL sets persona_id = NULL while preserving persona_name snapshot.
    let rust_id = &created_ids[1];
    let ext_id = &created_ids[2];
    let mut draft = store
        .create_draft(&sample_draft(
            Some(rust_id.clone()),
            Some("Rust Systems".into()),
        ))
        .unwrap();
    draft.persona_id = Some(ext_id.clone());
    draft.persona_name = Some("Browser Extensions Snapshot".into());
    store.update_draft(&draft).unwrap();

    store.delete_persona(ext_id).unwrap();
    let saved = store
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|d| d.id == draft.id)
        .unwrap();
    assert!(saved.persona_id.is_none());
    assert_eq!(
        saved.persona_name.as_deref(),
        Some("Browser Extensions Snapshot")
    );

    let draft2 = store
        .create_draft(&sample_draft(
            Some(rust_id.clone()),
            Some("Rust Snapshot".into()),
        ))
        .unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    conn.execute("DELETE FROM freelancer_personas WHERE id = ?1", [rust_id])
        .unwrap();
    let saved2 = store
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|d| d.id == draft2.id)
        .unwrap();
    assert!(saved2.persona_id.is_none());
    assert_eq!(saved2.persona_name.as_deref(), Some("Rust Snapshot"));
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

    // Legacy pre-persona v1 export (empty personas + None default) is accepted and preserves local personas.
    let mut legacy_v1 = export.clone();
    legacy_v1.personas.clear();
    legacy_v1.default_persona_id = None;
    let legacy_json = serde_json::to_string(&legacy_v1).unwrap();
    let legacy_parsed = parse_settings_import_json(legacy_json.as_bytes()).unwrap();
    let legacy_preview = dst.preview_settings_import(&legacy_parsed).unwrap();
    assert_eq!(legacy_preview.incoming_persona_count, 0);
    assert_eq!(legacy_preview.persona_merge_added_count, 0);
    assert_eq!(legacy_preview.persona_merge_replaced_count, 0);
    assert_eq!(legacy_preview.persona_replace_added_count, 0);
    assert_eq!(legacy_preview.persona_replace_removed_count, 0);
    assert!(!legacy_preview.persona_merge_exceeds_limit);

    // Importing legacy v1 in Replace mode preserves existing local personas intact.
    let local_before = dst.list_personas().unwrap();
    dst.import_settings(&legacy_parsed, SettingsImportMode::Replace)
        .unwrap();
    assert_eq!(dst.list_personas().unwrap(), local_before);
    dst.import_settings(&legacy_parsed, SettingsImportMode::Merge)
        .unwrap();
    assert_eq!(dst.list_personas().unwrap(), local_before);

    // Pre-persona JSON omitting `personas` and `default_persona_id` keys completely also imports cleanly.
    let mut raw_obj: serde_json::Value = serde_json::from_str(&legacy_json).unwrap();
    raw_obj.as_object_mut().unwrap().remove("personas");
    raw_obj
        .as_object_mut()
        .unwrap()
        .remove("default_persona_id");
    let stripped_json = serde_json::to_string(&raw_obj).unwrap();
    let stripped_parsed = parse_settings_import_json(stripped_json.as_bytes()).unwrap();
    assert!(stripped_parsed.personas.is_empty());
    assert!(stripped_parsed.default_persona_id.is_none());
    let stripped_preview = dst.preview_settings_import(&stripped_parsed).unwrap();
    assert_eq!(stripped_preview.persona_replace_removed_count, 0);
    dst.import_settings(&stripped_parsed, SettingsImportMode::Replace)
        .unwrap();
    assert_eq!(dst.list_personas().unwrap(), local_before);

    // Empty personas paired with a dangling `Some(default_persona_id)` is still rejected.
    let mut dangling_empty = export.clone();
    dangling_empty.personas.clear();
    dangling_empty.default_persona_id = Some("nonexistent-persona-id".into());
    assert!(dst.preview_settings_import(&dangling_empty).is_err());
    assert!(
        dst.import_settings(&dangling_empty, SettingsImportMode::Replace)
            .is_err()
    );
    let dangling_json = serde_json::to_string(&dangling_empty).unwrap();
    assert!(matches!(
        parse_settings_import_json(dangling_json.as_bytes()),
        Err(StorageError::SettingsImport(_))
    ));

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
