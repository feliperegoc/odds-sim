use std::collections::HashMap;

use odds_proto::v1::{MarketKey, MarketState, MarketType, SelectionPrice};
use proptest::prelude::*;

use super::*;

fn price(
    market: MarketType,
    line: f64,
    player: &str,
    selection: &str,
    p: f64,
    odds: f64,
) -> SelectionPrice {
    SelectionPrice {
        market: Some(MarketKey {
            match_id: "m-1".into(),
            market_type: market as i32,
            line,
            player_id: player.into(),
        }),
        selection_id: selection.into(),
        probability: p,
        odds,
        state: MarketState::Open as i32,
        withdrawn: false,
    }
}

fn book(selections: Vec<SelectionPrice>) -> StoredBook {
    StoredBook {
        match_id: "m-1".into(),
        sequence: 7,
        valid: true,
        state: MarketState::Suspended as i32,
        state_at_ns: 1_700_000_000_123_456_789,
        selections,
    }
}

fn as_map(fields: Vec<(String, String)>) -> HashMap<String, String> {
    fields.into_iter().collect()
}

#[test]
fn fields_keep_the_layout_the_engine_already_writes() {
    let p = price(MarketType::AsianHandicap, -0.5, "", "HOME", 0.52, 1.83);
    assert_eq!(selection_field(&p).unwrap(), "ASIAN_HANDICAP|-0.5||HOME");
    assert_eq!(selection_value(&p), "0.52;1.83;0");
    let scorer = price(
        MarketType::PlayerToScore,
        0.0,
        "lagoa-funda-09",
        "YES",
        0.3,
        3.1,
    );
    assert_eq!(
        selection_field(&scorer).unwrap(),
        "PLAYER_TO_SCORE|0|lagoa-funda-09|YES"
    );
    let fields = as_map(book(vec![p]).encode());
    assert_eq!(fields[SEQUENCE], "7");
    assert_eq!(fields[VALID], "1");
    assert_eq!(fields[STATE], "MARKET_STATE_SUSPENDED");
    assert_eq!(fields[STATE_AT_NS], "1700000000123456789");
}

#[test]
fn a_book_without_metadata_or_with_an_unknown_market_is_rejected() {
    let mut fields = as_map(book(vec![]).encode());
    fields.remove(VALID);
    assert_eq!(
        StoredBook::decode("m-1", &fields),
        Err(FormatError::Missing(VALID))
    );
    let mut fields = as_map(book(vec![]).encode());
    fields.insert("CORNERS|0||OVER".into(), "0.5;2;0".into());
    assert!(matches!(
        StoredBook::decode("m-1", &fields),
        Err(FormatError::Field { .. })
    ));
    let mut fields = as_map(book(vec![]).encode());
    fields.insert("MATCH_RESULT|0||HOME".into(), "0.5;2".into());
    assert!(matches!(
        StoredBook::decode("m-1", &fields),
        Err(FormatError::Field { .. })
    ));
}

fn market() -> impl Strategy<Value = MarketType> {
    prop_oneof![
        Just(MarketType::MatchResult),
        Just(MarketType::TotalGoals),
        Just(MarketType::AsianHandicap),
        Just(MarketType::BothTeamsToScore),
        Just(MarketType::PlayerToScore),
    ]
}

fn selection() -> impl Strategy<Value = SelectionPrice> {
    (
        market(),
        -40i32..40,
        "[a-z]{0,8}(-[0-9]{2})?",
        "[A-Z_]{1,6}",
        0.0f64..1.0,
        1.01f64..1_000.0,
        any::<bool>(),
    )
        .prop_map(
            |(m, quarter, player, sel, p, odds, withdrawn)| SelectionPrice {
                withdrawn,
                ..price(m, f64::from(quarter) * 0.25, &player, &sel, p, odds)
            },
        )
}

proptest! {
    /// Whatever the engine writes, the API reads back bit for bit.
    #[test]
    fn encode_then_decode_is_exact(
        selections in prop::collection::vec(selection(), 0..40),
        sequence in any::<u64>(),
        valid in any::<bool>(),
        state_at_ns in any::<i64>(),
    ) {
        let mut unique: HashMap<String, SelectionPrice> = HashMap::new();
        for s in selections {
            unique.insert(selection_field(&s).unwrap(), s);
        }
        let mut names: Vec<_> = unique.keys().cloned().collect();
        names.sort();
        let original = StoredBook {
            sequence,
            valid,
            state_at_ns,
            selections: names.iter().map(|n| unique[n].clone()).collect(),
            ..book(vec![])
        };
        let decoded = StoredBook::decode("m-1", &as_map(original.encode())).unwrap();
        prop_assert_eq!(decoded, original);
    }
}

#[test]
fn the_last_write_comes_from_the_time_left_on_the_key() {
    let now = 1_800_000_000_000_000_000;
    let hour_ms = 3_600_000;
    // Written one hour ago: 23 h left of the 24 h TTL.
    assert_eq!(
        last_write_ns(now, KEY_TTL_S * 1_000 - hour_ms),
        Some(now - hour_ms * 1_000_000)
    );
    assert_eq!(last_write_ns(now, KEY_TTL_S * 1_000), Some(now));
    assert_eq!(last_write_ns(now, -1), None, "no expiry: unknown");
    assert_eq!(last_write_ns(now, -2), None, "key gone");
}
