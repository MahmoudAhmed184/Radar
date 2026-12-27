use radar_core::BridgeMessage;

#[test]
fn golden_bridge_messages_round_trip_cleanly() {
    let raw = include_str!("../../../fixtures/bridge/messages.json");
    let expected: serde_json::Value = serde_json::from_str(raw).unwrap();
    let messages: Vec<BridgeMessage> = serde_json::from_str(raw).unwrap();
    let reencoded = serde_json::to_value(&messages).unwrap();
    assert_eq!(reencoded, expected);
}
