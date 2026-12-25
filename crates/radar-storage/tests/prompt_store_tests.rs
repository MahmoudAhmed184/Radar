use radar_storage::{DesktopStore, StorageError};
use tempfile::tempdir;

#[test]
fn migrate_v13_to_v14_deduplicates_defaults_and_enforces_indexes() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("prompts_v14.db");
    {
        // Create schema via normal open, then simulate a legacy v13 DB with two default rows.
        let store = DesktopStore::open(&db_path).unwrap();
        drop(store);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_system_prompts_single_default;
             DROP INDEX IF EXISTS idx_system_prompts_name_nocase;
             PRAGMA user_version = 13;
             INSERT INTO system_prompts (name, prompt_text, is_default, updated_at)
             VALUES ('Legacy A', 'Alpha instructions', 1, '2026-12-20T00:00:00Z');
             INSERT INTO system_prompts (name, prompt_text, is_default, updated_at)
             VALUES ('Legacy B', 'Beta instructions', 1, '2026-12-21T00:00:00Z');",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let defaults: Vec<_> = store
        .list_system_prompts()
        .unwrap()
        .into_iter()
        .filter(|s| s.is_default)
        .collect();
    assert_eq!(
        defaults.len(),
        1,
        "migration must leave exactly one default"
    );

    // Partial unique index must reject inserting a duplicate case-insensitive system prompt name.
    let dup = store.create_system_prompt("legacy a", "Other text", false);
    assert!(
        matches!(dup, Err(StorageError::Validation(_))),
        "expected validation error for case-insensitive duplicate, got {dup:?}"
    );
}

#[test]
fn prompt_templates_and_system_prompts_crud_uniqueness_delete_and_seeding() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("prompts_crud.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // First-launch seeding populates starters once.
    let initial_sps = store.list_system_prompts().unwrap();
    let initial_tpls = store.list_prompt_templates().unwrap();
    assert!(!initial_sps.is_empty());
    assert_eq!(initial_tpls.len(), 3);
    assert_eq!(initial_sps.iter().filter(|s| s.is_default).count(), 1);

    let default_sp = initial_sps.iter().find(|s| s.is_default).unwrap().clone();
    assert!(
        matches!(
            store.delete_system_prompt(default_sp.id),
            Err(StorageError::Validation(_))
        ),
        "deleting active default system prompt must fail"
    );

    // Create custom system prompt, recase own name (succeeds), fail colliding with default name.
    let custom_sp = store
        .create_system_prompt("Concise Arabic", "Write concisely in Arabic.", false)
        .unwrap();
    store
        .update_system_prompt(custom_sp.id, "concise arabic", "Updated text.", false)
        .unwrap();
    let collide_sp = store.update_system_prompt(
        custom_sp.id,
        &default_sp.name.to_uppercase(),
        "Updated text.",
        false,
    );
    assert!(matches!(collide_sp, Err(StorageError::Validation(_))));

    // Blank category normalizes to NULL; recasing own name succeeds; duplicate fails.
    let created_tpl = store
        .create_prompt_template(
            "Architecture Bid",
            Some("   "),
            "Draft for {title}",
            Some(custom_sp.id),
        )
        .unwrap();
    assert_eq!(created_tpl.category, None);
    assert_eq!(created_tpl.system_prompt_id, Some(custom_sp.id));

    store
        .update_prompt_template(
            created_tpl.id,
            "architecture bid",
            Some(""),
            "Draft for {title} ({budget})",
            Some(custom_sp.id),
        )
        .unwrap();
    let dup_tpl = store.create_prompt_template("ARCHITECTURE BID", None, "Dup", None);
    assert!(matches!(dup_tpl, Err(StorageError::Validation(_))));

    let reloaded_tpl = store
        .list_prompt_templates()
        .unwrap()
        .into_iter()
        .find(|t| t.id == created_tpl.id)
        .unwrap();
    assert_eq!(reloaded_tpl.name, "architecture bid");
    assert_eq!(reloaded_tpl.category, None);

    // Last-used template persists and clears via ON DELETE SET NULL.
    store
        .set_last_used_template_id(Some(created_tpl.id))
        .unwrap();
    assert_eq!(
        store.get_last_used_template_id().unwrap(),
        Some(created_tpl.id)
    );

    // Switching default allows deleting the former default? No, delete custom_sp first while non-default.
    store.delete_system_prompt(custom_sp.id).unwrap();
    let after_sp_del = store
        .list_prompt_templates()
        .unwrap()
        .into_iter()
        .find(|t| t.id == created_tpl.id)
        .unwrap();
    assert_eq!(
        after_sp_del.system_prompt_id, None,
        "FK ON DELETE SET NULL must clear deleted system prompt link"
    );

    // Delete all templates and reopen — starters must stay deleted (prompts_seeded = 1).
    for tpl in store.list_prompt_templates().unwrap() {
        store.delete_prompt_template(tpl.id).unwrap();
    }
    drop(store);

    let reopened = DesktopStore::open(&db_path).unwrap();
    assert!(reopened.list_prompt_templates().unwrap().is_empty());
    assert_eq!(reopened.get_last_used_template_id().unwrap(), None);
    assert!(
        !reopened
            .list_system_prompts()
            .unwrap()
            .iter()
            .any(|s| s.id == custom_sp.id),
        "deleted system prompt must remain gone across reopen"
    );

    // Non-destructive restore_default_prompts brings back only missing starters (3 templates).
    let restored = reopened.restore_default_prompts().unwrap();
    assert_eq!(restored, 3);
    assert_eq!(reopened.restore_default_prompts().unwrap(), 0);
}

#[test]
fn migrate_v14_to_v15_renames_drafts_style_example_ids_column_preserving_data() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("drafts_v15.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        drop(store);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "ALTER TABLE drafts RENAME COLUMN style_example_ids_json TO past_proposal_ids_json;
             INSERT INTO drafts (platform, external_job_id, draft_text, status, past_proposal_ids_json, created_at, updated_at)
             VALUES ('mostaql', '42', 'Saved draft', 'draft', '[7,11]', '2026-12-25T10:00:00Z', '2026-12-25T10:00:00Z');
             PRAGMA user_version = 14;",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let drafts = store.list_drafts().unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].style_example_ids, vec![7, 11]);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(version >= 15, "expected user_version >= 15, got {version}");
    let mut stmt = conn.prepare("PRAGMA table_info(drafts)").unwrap();
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(cols.iter().any(|c| c == "style_example_ids_json"));
    assert!(!cols.iter().any(|c| c == "past_proposal_ids_json"));
}
