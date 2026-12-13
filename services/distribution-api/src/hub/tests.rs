use odds_proto::v1::{
    MarketKey, MarketState, MarketStatusReason, MarketType, SelectionPrice, server_message,
};

use super::*;
use crate::clients::ClientConfig;

fn selection(market: MarketType, line: f64, id: &str, p: f64) -> SelectionPrice {
    SelectionPrice {
        market: Some(MarketKey {
            match_id: "m-1".into(),
            market_type: market as i32,
            line,
            player_id: String::new(),
        }),
        selection_id: id.into(),
        probability: p,
        odds: 1.0 / (p * 1.06),
        state: MarketState::Open as i32,
        withdrawn: false,
    }
}

fn result_market() -> Vec<SelectionPrice> {
    vec![
        selection(MarketType::MatchResult, 0.0, "HOME", 0.5),
        selection(MarketType::MatchResult, 0.0, "DRAW", 0.3),
        selection(MarketType::MatchResult, 0.0, "AWAY", 0.2),
    ]
}

fn goals_market() -> Vec<SelectionPrice> {
    vec![
        selection(MarketType::TotalGoals, 2.5, "OVER", 0.55),
        selection(MarketType::TotalGoals, 2.5, "UNDER", 0.45),
    ]
}

fn profile(margin: f64, catalog: &[&str]) -> Profile {
    Profile::new(
        &ClientConfig {
            id: "c".into(),
            code: "c".into(),
            name: "C".into(),
            margin,
            margin_method: "PROPORTIONAL".into(),
            odds_tolerance: 0.02,
            live_bet_delay_ms: 3000,
            max_stake_minor: 1,
            exposure_cap_minor: 1,
            currency: "BRL".into(),
            catalog: catalog.iter().map(|s| (*s).to_owned()).collect(),
        },
        1.01,
    )
}

fn event(sequence: u64, kind: BookEventKind) -> BookEvent {
    BookEvent {
        match_id: "m-1".into(),
        sequence,
        kind,
        source_event_id: "e-9".into(),
        source_event_created_at: None,
        published_at: None,
        received_ns: None,
        queued_ns: None,
    }
}

#[test]
fn a_delta_carries_the_client_odds_of_the_touched_markets_only_in_its_catalog() {
    let e = event(
        5,
        BookEventKind::Delta {
            state: MarketState::Open as i32,
            markets: vec![result_market(), goals_market()],
        },
    );
    let message = profile(0.05, &["MATCH_RESULT"]).render(&e);
    let Some(server_message::Payload::Delta(delta)) = message.payload else {
        panic!("{message:?}")
    };
    assert_eq!(delta.sequence, 5);
    assert_eq!(delta.source_event_id, "e-9");
    assert_eq!(
        delta.selections.len(),
        3,
        "TOTAL_GOALS is outside the catalog"
    );
    let implied: f64 = delta.selections.iter().map(|s| 1.0 / s.odds).sum();
    assert!((implied - 1.05).abs() < 1e-9);
}

#[test]
fn a_delta_outside_the_catalog_still_takes_its_sequence() {
    let e = event(
        6,
        BookEventKind::Delta {
            state: MarketState::Open as i32,
            markets: vec![goals_market()],
        },
    );
    let message = profile(0.05, &["MATCH_RESULT"]).render(&e);
    let Some(server_message::Payload::Delta(delta)) = message.payload else {
        panic!()
    };
    assert_eq!((delta.sequence, delta.selections.len()), (6, 0));
}

#[test]
fn a_snapshot_shows_a_match_without_commands_as_open() {
    let mut all = result_market();
    all.extend(goals_market());
    let e = event(
        1,
        BookEventKind::Snapshot {
            state: MarketState::Unspecified as i32,
            selections: all,
        },
    );
    let message = profile(0.04, &["MATCH_RESULT", "TOTAL_GOALS"]).render(&e);
    let Some(server_message::Payload::Snapshot(s)) = message.payload else {
        panic!()
    };
    assert_eq!(
        (s.sequence, s.state, s.selections.len()),
        (1, MarketState::Open as i32, 5)
    );
    assert!(
        s.selections
            .iter()
            .all(|x| x.state == MarketState::Open as i32)
    );
}

#[test]
fn a_match_without_commands_is_shown_open_and_others_keep_their_state() {
    assert_eq!(
        client_state(MarketState::Unspecified as i32),
        MarketState::Open as i32
    );
    assert_eq!(
        client_state(MarketState::Suspended as i32),
        MarketState::Suspended as i32
    );
}

#[test]
fn a_state_change_is_the_same_for_every_profile() {
    let e = event(
        7,
        BookEventKind::State {
            state: MarketState::Suspended as i32,
            reason: MarketStatusReason::Goal as i32,
            changed_at: None,
        },
    );
    let a = profile(0.03, &["MATCH_RESULT"]).render(&e);
    let b = profile(0.10, &["TOTAL_GOALS"]).render(&e);
    assert_eq!(a, b);
    let Some(server_message::Payload::StateChange(s)) = a.payload else {
        panic!()
    };
    assert_eq!(
        (s.sequence, s.state, s.reason),
        (
            7,
            MarketState::Suspended as i32,
            MarketStatusReason::Goal as i32
        )
    );
}

#[test]
fn clients_with_the_same_terms_share_a_profile() {
    let a = profile(0.05, &["TOTAL_GOALS", "MATCH_RESULT"]);
    let b = profile(0.05, &["MATCH_RESULT", "TOTAL_GOALS"]);
    let c = profile(0.06, &["MATCH_RESULT", "TOTAL_GOALS"]);
    assert_eq!(a.key(), b.key());
    assert_ne!(a.key(), c.key());
}

#[test]
fn frames_are_canonical_json_or_protobuf_binary() {
    let e = event(
        7,
        BookEventKind::State {
            state: MarketState::Suspended as i32,
            reason: MarketStatusReason::Goal as i32,
            changed_at: None,
        },
    );
    let message = profile(0.03, &["MATCH_RESULT"]).render(&e);
    let frames = Frames::encode(&message);
    let json: serde_json::Value = serde_json::from_str(frames.json.as_str()).unwrap();
    assert_eq!(json["stateChange"]["sequence"], "7");
    assert_eq!(json["stateChange"]["state"], "MARKET_STATE_SUSPENDED");
    use prost::Message as _;
    assert_eq!(
        odds_proto::v1::ServerMessage::decode(frames.binary.as_ref()).unwrap(),
        message
    );
}

#[test]
fn every_streamed_message_carries_the_source_event_time() {
    let created = Timestamp {
        seconds: 1_800_000_000,
        nanos: 123_456_789,
    };
    let kinds = [
        BookEventKind::Snapshot {
            state: MarketState::Open as i32,
            selections: result_market(),
        },
        BookEventKind::Delta {
            state: MarketState::Open as i32,
            markets: vec![result_market()],
        },
        BookEventKind::State {
            state: MarketState::Suspended as i32,
            reason: MarketStatusReason::Goal as i32,
            changed_at: None,
        },
    ];
    let expected = [FrameKind::Snapshot, FrameKind::Delta, FrameKind::State];
    for (kind, expected) in kinds.into_iter().zip(expected) {
        let mut e = event(3, kind);
        e.source_event_created_at = Some(created);
        let message = profile(0.05, &["MATCH_RESULT"]).render(&e);
        let carried = match message.payload.as_ref().unwrap() {
            server_message::Payload::Snapshot(s) => s.source_event_created_at,
            server_message::Payload::Delta(d) => d.source_event_created_at,
            server_message::Payload::StateChange(s) => s.source_event_created_at,
            _ => None,
        };
        assert_eq!(carried, Some(created));
        let frames = Frames::encode(&message);
        assert_eq!(frames.kind, expected);
        assert_eq!(frames.source_created_ns, Some(1_800_000_000_123_456_789));
    }
}

#[test]
fn a_snapshot_for_a_subscription_has_no_source_event() {
    let snapshot = profile(0.05, &["MATCH_RESULT"]).snapshot(
        "m-1",
        4,
        MarketState::Open as i32,
        &result_market(),
    );
    assert_eq!(snapshot.source_event_created_at, None);
    let message = ServerMessage {
        payload: Some(server_message::Payload::Snapshot(snapshot)),
    };
    assert_eq!(Frames::encode(&message).source_created_ns, None);
}

#[test]
fn frames_keep_the_engine_publish_time_of_their_event() {
    let mut e = event(
        5,
        BookEventKind::Delta {
            state: MarketState::Open as i32,
            markets: vec![result_market()],
        },
    );
    e.published_at = Some(Timestamp {
        seconds: 1_800_000_001,
        nanos: 5,
    });
    e.received_ns = Some(1_800_000_001_000_700_000);
    let frames = Frames::for_event(&profile(0.05, &["MATCH_RESULT"]), &e);
    assert_eq!(frames.published_ns, Some(1_800_000_001_000_000_005));
    assert_eq!(frames.received_ns, Some(1_800_000_001_000_700_000));
    assert_eq!(frames.kind, FrameKind::Delta);
}
