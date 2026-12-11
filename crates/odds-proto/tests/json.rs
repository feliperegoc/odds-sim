//! The WebSocket JSON format is the canonical Protobuf JSON mapping (ADR 0011).

use odds_proto::Timestamp;
use odds_proto::v1::{
    ClientMessage, ClientSelection, MarketKey, MarketState, MarketType, OddsDelta, ServerMessage,
    SnapshotRequest, client_message, server_message,
};

fn delta() -> ServerMessage {
    ServerMessage {
        payload: Some(server_message::Payload::Delta(OddsDelta {
            match_id: "m-1".into(),
            sequence: 42,
            selections: vec![ClientSelection {
                market: Some(MarketKey {
                    match_id: "m-1".into(),
                    market_type: MarketType::TotalGoals as i32,
                    line: 2.5,
                    player_id: String::new(),
                }),
                selection_id: "OVER".into(),
                odds: 1.95,
                state: MarketState::Open as i32,
                withdrawn: false,
            }],
            source_event_id: "e-1".into(),
            source_event_created_at: Some(Timestamp {
                seconds: 1_797_000_000,
                nanos: 5_000,
            }),
        })),
    }
}

#[test]
fn server_messages_use_the_canonical_json_mapping() {
    let json: serde_json::Value = serde_json::to_value(delta()).unwrap();
    let d = &json["delta"];
    assert_eq!(d["matchId"], "m-1");
    assert_eq!(d["sequence"], "42", "uint64 is a JSON string");
    assert_eq!(d["selections"][0]["state"], "MARKET_STATE_OPEN");
    assert_eq!(
        d["selections"][0]["market"]["marketType"],
        "MARKET_TYPE_TOTAL_GOALS"
    );
    assert_eq!(d["selections"][0]["odds"], 1.95);
    // RFC 3339; pbjson writes the UTC offset as "+00:00" rather than "Z", which every
    // Protobuf JSON parser accepts.
    assert_eq!(
        d["sourceEventCreatedAt"],
        "2026-12-11T14:40:00.000005+00:00"
    );
}

#[test]
fn json_round_trips_without_loss() {
    let original = delta();
    let text = serde_json::to_string(&original).unwrap();
    let back: ServerMessage = serde_json::from_str(&text).unwrap();
    assert_eq!(back, original);
}

#[test]
fn client_messages_parse_from_json() {
    let parsed: ClientMessage =
        serde_json::from_str(r#"{"snapshotRequest":{"matchId":"m-9"}}"#).unwrap();
    assert_eq!(
        parsed.payload,
        Some(client_message::Payload::SnapshotRequest(SnapshotRequest {
            match_id: "m-9".into()
        }))
    );
}
