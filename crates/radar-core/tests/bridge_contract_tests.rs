use radar_core::{
    AiGenerateStatus, AuthFetchStatus, AutofillFieldOutcome, AutofillStatus, BridgeMessage,
};

#[test]
fn golden_bridge_messages_round_trip_cleanly() {
    let raw = include_str!("../../../fixtures/bridge/messages.json");
    let expected: serde_json::Value = serde_json::from_str(raw).unwrap();
    let messages: Vec<BridgeMessage> = serde_json::from_str(raw).unwrap();
    let reencoded = serde_json::to_value(&messages).unwrap();
    assert_eq!(reencoded, expected);
}

#[test]
fn shared_status_enums_serialize_to_canonical_snake_case() {
    let ai = serde_json::to_value(AiGenerateStatus::PermissionRequired).unwrap();
    assert_eq!(ai, "permission_required");
    let af = serde_json::to_value(AuthFetchStatus::ForbiddenUrl).unwrap();
    assert_eq!(af, "forbidden_url");
    let auto = serde_json::to_value(AutofillStatus::AlreadyBid).unwrap();
    assert_eq!(auto, "already_bid");
    let field = serde_json::to_value(AutofillFieldOutcome::SkippedNonEmpty).unwrap();
    assert_eq!(field, "skipped_non_empty");
}
