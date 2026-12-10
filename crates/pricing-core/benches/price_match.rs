use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pricing_core::{MarginMethod, MatchRates, MatchState, PlayerShare, PricingConfig, price_match};

fn bench(c: &mut Criterion) {
    let rates = MatchRates::new(1.625, 1.235, -0.05).unwrap();
    let players = vec![
        PlayerShare {
            player_id: "home-09".into(),
            home: true,
            share: 0.28,
            has_scored: false,
        },
        PlayerShare {
            player_id: "away-09".into(),
            home: false,
            share: 0.25,
            has_scored: false,
        },
    ];
    let live = MatchState {
        minute: 63.0,
        home_goals: 1,
        away_goals: 1,
        home_reds: 1,
        ..MatchState::default()
    };
    for (name, method) in [
        ("proportional", MarginMethod::Proportional),
        ("power", MarginMethod::Power),
        ("shin", MarginMethod::Shin),
    ] {
        let config = PricingConfig {
            method,
            ..PricingConfig::default()
        };
        c.bench_function(&format!("price_match/live/{name}"), |b| {
            b.iter(|| price_match(black_box(&rates), black_box(&live), &config, &players).unwrap())
        });
    }
    let config = PricingConfig::default();
    c.bench_function("price_match/pre_match/proportional", |b| {
        b.iter(|| {
            price_match(black_box(&rates), &MatchState::default(), &config, &players).unwrap()
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
