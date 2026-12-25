use chrono::Utc;
use radar_core::{
    BridgeTarget, ExecutionMode, SettingsImportMode, is_standing_consent_valid,
    standing_consent_base_url, standing_consent_model, standing_consent_provider_id,
};
use radar_storage::{DesktopStore, parse_settings_import_json};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn standing_consent_defaults_false_and_enforces_v18_singleton() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 18, "expected user_version >= 18, got {ver}");

    let err = conn.execute(
        "INSERT INTO ai_standing_consent (id, enabled, provider, model, key_revision, base_url, accepted_at)
         VALUES (2, 1, 'gemini', 'gemini-helium', 1, NULL, '2026-12-25T00:00:00Z')",
        [],
    );
    assert!(err.is_err(), "singleton CHECK (id = 1) must reject id = 2");

    let consent = store.get_ai_standing_consent().unwrap();
    assert!(!consent.enabled);
    assert!(consent.provider.is_empty());
    assert!(consent.model.is_empty());
    assert_eq!(consent.key_revision, 0);
    assert_eq!(consent.base_url, None);
    assert!(consent.accepted_at.is_none());
}

#[test]
fn standing_consent_invalidates_on_provider_model_base_url_or_key_revision_change() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc::now();

    let mut cfg = store.get_ai_settings().unwrap();
    cfg.default_execution_mode = ExecutionMode::DirectApi;
    cfg.gemini_model_id = "gemini-helium".to_string();
    cfg.gemini_base_url = None;
    store
        .update_ai_settings_and_invalidate_consent(&cfg, 1)
        .unwrap();

    let enabled = store
        .enable_ai_standing_consent(
            &standing_consent_provider_id(&cfg),
            &standing_consent_model(&cfg),
            1,
            standing_consent_base_url(&cfg).as_deref(),
            now,
        )
        .unwrap();
    assert!(enabled.enabled);
    assert!(is_standing_consent_valid(
        &enabled,
        "gemini",
        "gemini-helium",
        1,
        None
    ));

    // Unrelated setting change (temperature) preserves consent when tuple and key_revision match.
    cfg.gemini_temperature = Some(0.5);
    assert!(
        !store
            .update_ai_settings_and_invalidate_consent(&cfg, 1)
            .unwrap()
    );
    assert!(store.get_ai_standing_consent().unwrap().enabled);

    // Model change clears consent inside the same write.
    let mut model_changed = cfg.clone();
    model_changed.gemini_model_id = "gemini-2.5-pro".to_string();
    assert!(
        store
            .update_ai_settings_and_invalidate_consent(&model_changed, 1)
            .unwrap()
    );
    assert!(!store.get_ai_standing_consent().unwrap().enabled);

    // Re-enable on new model, then change custom base_url.
    cfg = model_changed;
    store
        .enable_ai_standing_consent("gemini", "gemini-2.5-pro", 1, None, now)
        .unwrap();
    let mut base_changed = cfg.clone();
    base_changed.gemini_base_url = Some("https://proxy.example.com/gemini/v1beta/".to_string());
    assert!(
        store
            .update_ai_settings_and_invalidate_consent(&base_changed, 1)
            .unwrap()
    );
    assert!(!store.get_ai_standing_consent().unwrap().enabled);
    assert_eq!(
        store.get_ai_settings().unwrap().gemini_base_url.as_deref(),
        Some("https://proxy.example.com/gemini")
    );

    // Re-enable with custom base URL, then switch provider (DirectApi -> WebBridge).
    cfg = base_changed;
    store
        .enable_ai_standing_consent(
            "gemini",
            "gemini-2.5-pro",
            1,
            Some("https://proxy.example.com/gemini"),
            now,
        )
        .unwrap();
    let mut provider_changed = cfg.clone();
    provider_changed.default_execution_mode = ExecutionMode::WebBridge;
    provider_changed.default_bridge_target = BridgeTarget::Claude;
    assert!(
        store
            .update_ai_settings_and_invalidate_consent(&provider_changed, 1)
            .unwrap()
    );
    assert!(!store.get_ai_standing_consent().unwrap().enabled);

    // Switching web bridge target also invalidates consent.
    store
        .enable_ai_standing_consent("web_bridge:claude", "web_session", 0, None, now)
        .unwrap();
    let mut bridge_target_changed = provider_changed;
    bridge_target_changed.default_bridge_target = BridgeTarget::Chatgpt;
    assert!(
        store
            .update_ai_settings_and_invalidate_consent(&bridge_target_changed, 0)
            .unwrap()
    );
    assert!(!store.get_ai_standing_consent().unwrap().enabled);

    // Changing key_revision clears consent on atomic save even when ai_settings is unchanged.
    cfg.default_execution_mode = ExecutionMode::DirectApi;
    store
        .update_ai_settings_and_invalidate_consent(&cfg, 2)
        .unwrap();
    store
        .enable_ai_standing_consent(
            "gemini",
            "gemini-2.5-pro",
            2,
            Some("https://proxy.example.com/gemini"),
            now,
        )
        .unwrap();
    assert!(
        store
            .update_ai_settings_and_invalidate_consent(&cfg, 3)
            .unwrap()
    );
    assert!(!store.get_ai_standing_consent().unwrap().enabled);
}

#[test]
fn settings_export_omits_standing_consent_and_import_forces_it_off() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    store
        .enable_ai_standing_consent("gemini", "gemini-helium", 2, None, Utc::now())
        .unwrap();
    assert!(store.get_ai_standing_consent().unwrap().enabled);

    let exported_json = store.export_settings_json().unwrap();
    assert!(!exported_json.contains("ai_standing_consent"));
    assert!(!exported_json.contains("standing_consent"));
    assert!(!exported_json.contains("key_revision"));

    // Even if a crafted import JSON tries to inject standing consent = true, import forces it off.
    let mut val: serde_json::Value = serde_json::from_str(&exported_json).unwrap();
    val["ai_standing_consent"] = serde_json::json!({
        "enabled": true,
        "provider": "gemini",
        "model": "gemini-helium",
        "key_revision": 2,
        "accepted_at": "2026-12-25T00:00:00Z"
    });
    let crafted = serde_json::to_vec(&val).unwrap();
    let parsed = parse_settings_import_json(&crafted).unwrap();
    store
        .import_settings(&parsed, SettingsImportMode::Merge)
        .unwrap();

    let after = store.get_ai_standing_consent().unwrap();
    assert!(!after.enabled);
    assert!(after.provider.is_empty());
    assert!(after.accepted_at.is_none());
}
