//! Pricing engine. The real engine arrives in phase 4.

/// Converts a probability into decimal odds without margin.
///
/// Returns `None` when the probability is outside `(0, 1]`.
pub fn fair_odds(probability: f64) -> Option<f64> {
    if probability > 0.0 && probability <= 1.0 {
        Some(1.0 / probability)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn even_probability_gives_two() {
        assert_eq!(fair_odds(0.5), Some(2.0));
    }

    #[test]
    fn invalid_probability_is_rejected() {
        assert_eq!(fair_odds(0.0), None);
        assert_eq!(fair_odds(1.5), None);
    }

    proptest! {
        #[test]
        fn odds_are_at_least_one(p in 0.0001f64..=1.0) {
            let odds = fair_odds(p).unwrap();
            prop_assert!(odds >= 1.0);
            prop_assert!((odds * p - 1.0).abs() < 1e-9);
        }
    }
}
