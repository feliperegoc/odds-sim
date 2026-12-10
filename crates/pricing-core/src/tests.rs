use super::*;
use proptest::prelude::*;

fn fair(m: &MarketPrice) -> Vec<f64> {
    m.selections.iter().map(|s| s.fair_probability).collect()
}

#[test]
fn score_matrix_sums_to_one() {
    let m = score_matrix(1.6, 1.1, -0.05, DEFAULT_MAX_GOALS).unwrap();
    assert!((m.cells.iter().sum::<f64>() - 1.0).abs() < 1e-12);
}

#[test]
fn negative_rho_inflates_low_draws() {
    let plain = score_matrix(1.3, 1.1, 0.0, 12).unwrap();
    let corrected = score_matrix(1.3, 1.1, -0.1, 12).unwrap();
    assert!(corrected.get(0, 0) > plain.get(0, 0) && corrected.get(1, 1) > plain.get(1, 1));
    assert!(corrected.get(1, 0) < plain.get(1, 0) && corrected.get(0, 1) < plain.get(0, 1));
}

#[test]
fn invalid_rho_is_rejected() {
    assert!(MatchRates::new(2.0, 2.0, 0.5).is_err());
}

#[test]
fn pre_match_has_every_rule_1_market() {
    let markets = price_match(
        &MatchRates::new(1.5, 1.1, -0.05).unwrap(),
        &MatchState::default(),
        &PricingConfig::default(),
        &[PlayerShare {
            player_id: "p9".into(),
            home: true,
            share: 0.3,
            has_scored: false,
        }],
    )
    .unwrap();
    assert_eq!(markets.len(), 1 + 5 + 7 + 1 + 1);
    assert_eq!(markets[0].market_type, MarketType::MatchResult);
    assert_eq!(
        markets.last().unwrap().market_type,
        MarketType::PlayerToScore
    );
}

#[test]
fn rho_only_applies_to_a_true_pre_match_state() {
    let state = MatchState {
        minute: 0.0,
        home_goals: 4,
        away_goals: 1,
        away_reds: 2,
        ..MatchState::default()
    };
    let config = PricingConfig {
        adjustments: LiveAdjustments {
            trailing: 1.18,
            leading: 1.07,
            ..LiveAdjustments::default()
        },
        ..PricingConfig::default()
    };
    let with_rho = price_match(
        &MatchRates::new(3.58, 0.95, -0.2).unwrap(),
        &state,
        &config,
        &[],
    )
    .unwrap();
    let without = price_match(
        &MatchRates::new(3.58, 0.95, 0.0).unwrap(),
        &state,
        &config,
        &[],
    )
    .unwrap();
    assert_eq!(fair(&with_rho[0]), fair(&without[0]));
}

#[test]
fn proportional_margin_keeps_ratios() {
    let fair = [0.5, 0.3, 0.2];
    let q = apply_margin(&fair, 0.06, MarginMethod::Proportional).unwrap();
    for (implied, p) in q.iter().zip(fair) {
        assert!((implied - p * 1.06).abs() < 1e-12);
    }
}

#[test]
fn shin_falls_back_when_margin_is_unreachable() {
    let q = apply_margin(&[0.9999, 0.0001], 0.125, MarginMethod::Shin).unwrap();
    assert!((q.iter().sum::<f64>() - 1.125).abs() < 1e-9);
    assert!((q[0] - 0.9999 * 1.125).abs() < 1e-12);
}

#[test]
fn finished_match_is_decided_and_floors_odds() {
    let state = MatchState {
        minute: 90.0,
        home_goals: 2,
        away_goals: 1,
        ..MatchState::default()
    };
    let result = &price_match(
        &MatchRates::new(1.4, 1.2, 0.0).unwrap(),
        &state,
        &PricingConfig::default(),
        &[],
    )
    .unwrap()[0];
    assert_eq!(fair(result), vec![1.0, 0.0, 0.0]);
    assert_eq!(result.selections[0].odds, 1.01);
    assert!(!result.selections[1].published && !result.selections[2].published);
}

#[test]
fn level_handicap_pushes_on_a_draw() {
    let config = PricingConfig::default();
    let state = MatchState::default();
    let rates = MatchRates::new(1.4, 1.2, 0.0).unwrap();
    let matrix = final_score_distribution(&rates, &state, &config).unwrap();
    let draw = fair(&match_result(&matrix, &state, &config).unwrap())[1];
    let level = asian_handicap(&matrix, &state, 0.0, &config).unwrap();
    assert!((level.push_probability - draw).abs() < 1e-12);
}

fn rates_strategy() -> impl Strategy<Value = (f64, f64, f64)> {
    (0.05f64..4.0, 0.05f64..4.0).prop_flat_map(|(h, a)| {
        let low = -0.9 * (1.0f64).min(1.0 / h).min(1.0 / a).min(1.0 / (h * a));
        let high = 0.9 * (1.0f64).min(1.0 / (h * a));
        (Just(h), Just(a), low..high)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn every_market_is_a_distribution(
        (home, away, rho) in rates_strategy(),
        minute in 0.0f64..=90.0,
        goals in (0u32..5, 0u32..5),
        reds in (0u32..3, 0u32..3),
        margin in 0.0f64..0.2,
        method in prop_oneof![Just(MarginMethod::Proportional), Just(MarginMethod::Power), Just(MarginMethod::Shin)],
    ) {
        let state = MatchState { minute, duration: 90.0, home_goals: goals.0, away_goals: goals.1,
                                 home_reds: reds.0, away_reds: reds.1 };
        let config = PricingConfig { margin, method, ..PricingConfig::default() };
        let players = [PlayerShare { player_id: "p".into(), home: true, share: 0.3, has_scored: false }];
        let markets = price_match(&MatchRates::new(home, away, rho).unwrap(), &state, &config, &players).unwrap();
        for market in &markets {
            let probs = fair(market);
            prop_assert!(probs.iter().all(|p| (0.0..=1.0).contains(p)));
            prop_assert!((probs.iter().sum::<f64>() - 1.0).abs() < 1e-9);
            for s in &market.selections {
                prop_assert!(s.odds >= config.min_odds);
                prop_assert_eq!(s.published, s.fair_probability >= config.min_probability);
            }
            if probs.iter().copied().fold(0.0, f64::max) < 0.999 {
                let implied: f64 = market.selections.iter().map(|s| s.implied_probability).sum();
                prop_assert!((implied - (1.0 + margin)).abs() < 1e-6, "implied sum {implied}");
            }
        }
    }
}
