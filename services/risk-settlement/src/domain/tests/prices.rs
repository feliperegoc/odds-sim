//! Prices per selection with their time, for the bet decision and the closing line.

use odds_proto::v1::{MarketKey, MarketType, PriceUpdate, SelectionPrice};

use crate::domain::{MarketRef, MatchState};

fn price(selection: &str, probability: f64, withdrawn: bool) -> SelectionPrice {
    SelectionPrice {
        market: Some(MarketKey {
            match_id: "m-1".into(),
            market_type: MarketType::MatchResult as i32,
            line: 0.0,
            player_id: String::new(),
        }),
        selection_id: selection.into(),
        probability,
        odds: 1.0 / probability,
        withdrawn,
        ..SelectionPrice::default()
    }
}

fn update(prices: Vec<SelectionPrice>) -> PriceUpdate {
    PriceUpdate {
        match_id: "m-1".into(),
        prices,
        ..PriceUpdate::default()
    }
}

fn home() -> MarketRef {
    MarketRef::new(MarketType::MatchResult, 0.0, "")
}

#[test]
fn the_latest_price_of_a_selection_is_kept() {
    let mut state = MatchState::new("m-1");
    state.apply_price(
        &update(vec![price("HOME", 0.5, false), price("AWAY", 0.3, false)]),
        1_000,
    );
    state.apply_price(&update(vec![price("HOME", 0.55, false)]), 2_000);
    assert_eq!(state.latest(&home(), "HOME").unwrap().probability, 0.55);
    assert_eq!(state.latest(&home(), "AWAY").unwrap().probability, 0.3);
    assert!(state.latest(&home(), "DRAW").is_none());
}

#[test]
fn the_market_of_a_selection_is_the_latest_of_each_of_its_selections() {
    let mut state = MatchState::new("m-1");
    state.apply_price(
        &update(vec![
            price("HOME", 0.5, false),
            price("DRAW", 0.25, false),
            price("AWAY", 0.25, false),
        ]),
        1_000,
    );
    state.apply_price(&update(vec![price("DRAW", 0.003, true)]), 2_000);
    let market = state.market(&home());
    let ids: Vec<_> = market.iter().map(|(id, p)| (*id, p.withdrawn)).collect();
    assert_eq!(ids, vec![("AWAY", false), ("DRAW", true), ("HOME", false)]);
}

#[test]
fn price_at_and_first_price_after_follow_time() {
    let mut state = MatchState::new("m-1");
    state.apply_price(&update(vec![price("HOME", 0.5, false)]), 1_000);
    state.apply_price(&update(vec![price("HOME", 0.6, false)]), 3_000);
    assert!(state.price_at(&home(), "HOME", 999).is_none());
    assert_eq!(
        state.price_at(&home(), "HOME", 2_999).unwrap().probability,
        0.5
    );
    assert_eq!(
        state.price_at(&home(), "HOME", 3_000).unwrap().probability,
        0.6
    );
    assert_eq!(
        state
            .first_price_after(&home(), "HOME", 1_000)
            .unwrap()
            .probability,
        0.6
    );
    assert!(state.first_price_after(&home(), "HOME", 3_000).is_none());
}

#[test]
fn a_price_point_keeps_only_what_risk_needs() {
    // 1,127 replayed matches took 170 of 192 MiB with whole proto messages stored per price.
    assert!(std::mem::size_of::<crate::domain::PricePoint>() <= 32);
    let mut state = MatchState::new("m-1");
    state.apply_price(&update(vec![price("HOME", 0.5, false)]), 1_000);
    let point = state.latest(&home(), "HOME").unwrap();
    assert_eq!(
        (point.at_ns, point.probability, point.odds, point.withdrawn),
        (1_000, 0.5, 2.0, false)
    );
}
