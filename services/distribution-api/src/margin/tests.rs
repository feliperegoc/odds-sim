use odds_proto::v1::{MarketKey, MarketState, MarketType, SelectionPrice};
use pricing_core::MarginMethod;
use proptest::prelude::*;

use super::*;

fn selection(market: MarketType, line: f64, id: &str, probability: f64) -> SelectionPrice {
    SelectionPrice {
        market: Some(MarketKey {
            match_id: "m-1".into(),
            market_type: market as i32,
            line,
            player_id: String::new(),
        }),
        selection_id: id.into(),
        probability,
        odds: 1.0 / (probability * 1.06),
        state: MarketState::Open as i32,
        withdrawn: false,
    }
}

fn result_market(home: f64, draw: f64) -> Vec<SelectionPrice> {
    vec![
        selection(MarketType::MatchResult, 0.0, "HOME", home),
        selection(MarketType::MatchResult, 0.0, "DRAW", draw),
        selection(MarketType::MatchResult, 0.0, "AWAY", 1.0 - home - draw),
    ]
}

fn implied_sum(quotes: &[ClientQuote]) -> f64 {
    quotes
        .iter()
        .filter(|q| !q.withdrawn)
        .map(|q| 1.0 / q.odds)
        .sum()
}

#[test]
fn the_engine_margin_gives_the_engine_odds() {
    let market = result_market(0.45, 0.27);
    let refs: Vec<&SelectionPrice> = market.iter().collect();
    let quotes = price_market(
        &refs,
        &ClientMargin::new(0.06, MarginMethod::Proportional, 1.01),
    )
    .unwrap();
    for (quote, engine) in quotes.iter().zip(&market) {
        assert!(
            (quote.odds - engine.odds).abs() < 1e-9,
            "{} vs {}",
            quote.odds,
            engine.odds
        );
    }
}

#[test]
fn two_clients_with_different_margins_get_different_odds() {
    let market = result_market(0.45, 0.27);
    let refs: Vec<&SelectionPrice> = market.iter().collect();
    let low = price_market(
        &refs,
        &ClientMargin::new(0.03, MarginMethod::Proportional, 1.01),
    )
    .unwrap();
    let high = price_market(
        &refs,
        &ClientMargin::new(0.10, MarginMethod::Proportional, 1.01),
    )
    .unwrap();
    for (l, h) in low.iter().zip(&high) {
        assert!(
            l.odds > h.odds,
            "a higher margin must pay less: {} vs {}",
            l.odds,
            h.odds
        );
    }
    assert!((implied_sum(&low) - 1.03).abs() < 1e-9);
    assert!((implied_sum(&high) - 1.10).abs() < 1e-9);
}

#[test]
fn withdrawn_selections_stay_withdrawn_and_out_of_the_margin() {
    let mut market = result_market(0.5, 0.3);
    market[2].withdrawn = true;
    let refs: Vec<&SelectionPrice> = market.iter().collect();
    let quotes = price_market(
        &refs,
        &ClientMargin::new(0.05, MarginMethod::Proportional, 1.01),
    )
    .unwrap();
    assert!(quotes[2].withdrawn);
    assert!((implied_sum(&quotes) - 1.05).abs() < 1e-9);
}

#[test]
fn selections_are_grouped_by_market() {
    let mut all = result_market(0.45, 0.27);
    all.push(selection(MarketType::TotalGoals, 2.5, "OVER", 0.52));
    all.push(selection(MarketType::TotalGoals, 2.5, "UNDER", 0.48));
    all.push(selection(MarketType::TotalGoals, 3.5, "OVER", 0.3));
    all.push(selection(MarketType::TotalGoals, 3.5, "UNDER", 0.7));
    let sizes: Vec<usize> = group_by_market(all.iter())
        .into_iter()
        .map(|g| g.len())
        .collect();
    assert_eq!(sizes, vec![3, 2, 2]);
}

fn method() -> impl Strategy<Value = MarginMethod> {
    prop_oneof![
        Just(MarginMethod::Proportional),
        Just(MarginMethod::Power),
        Just(MarginMethod::Shin)
    ]
}

/// A market as the API holds it: fair probabilities summing to about 1 (some come from a
/// slightly older repricing) and maybe a withdrawn selection.
fn market() -> impl Strategy<Value = Vec<SelectionPrice>> {
    (
        prop::collection::vec(0.02f64..1.0, 2..14),
        prop::collection::vec(-1e-4f64..1e-4, 14),
        any::<prop::sample::Index>(),
        any::<bool>(),
    )
        .prop_map(|(weights, noise, pick, withdraw)| {
            let total: f64 = weights.iter().sum();
            let mut out: Vec<SelectionPrice> = weights
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    let p = (w / total + noise[i]).clamp(1e-6, 1.0);
                    selection(MarketType::TotalGoals, 2.5, &format!("S{i}"), p)
                })
                .collect();
            if withdraw && out.len() > 2 {
                let i = pick.index(out.len());
                out[i].withdrawn = true;
            }
            out
        })
}

proptest! {
    /// Over the offered selections the implied probabilities sum to 1 + the client's margin
    /// (rule 3, ADR 0011 item 5), whatever the method, and no odds go below the minimum.
    #[test]
    fn implied_probabilities_sum_to_one_plus_the_client_margin(
        selections in market(),
        margin in 0.0f64..0.25,
        method in method(),
    ) {
        let refs: Vec<&SelectionPrice> = selections.iter().collect();
        let config = ClientMargin::new(margin, method, 1.0);
        let quotes = price_market(&refs, &config).unwrap();
        prop_assert_eq!(quotes.len(), selections.len());
        // A strong favourite with a big margin would need odds below 1: they stop at the floor,
        // and then the sum can only fall short of 1 + margin.
        let floored_any = quotes.iter().any(|q| !q.withdrawn && q.odds <= 1.0);
        let sum = implied_sum(&quotes);
        if floored_any {
            prop_assert!(sum <= 1.0 + margin + 1e-6, "sum {}", sum);
        } else {
            prop_assert!((sum - (1.0 + margin)).abs() < 1e-6, "sum {}", sum);
        }
        let floored = price_market(&refs, &ClientMargin::new(margin, method, 1.01)).unwrap();
        prop_assert!(floored.iter().filter(|q| !q.withdrawn).all(|q| q.odds >= 1.01));
    }
}
