//! Each client's odds, computed from the engine's fair probabilities (rule 7, ADR 0011
//! item 5) with the same margin functions the engine uses (`pricing_core::apply_margin`).
//!
//! The margin applies over the **offered** selections of a market: withdrawn selections (the
//! engine withdraws those below the minimum probability) stay out, and the fair probabilities
//! of the rest are renormalised to sum to 1 before the margin. They may not sum to 1 exactly
//! in the book, because the engine re-sends a selection only when its odds move, so some come
//! from a slightly older repricing. The implied probabilities of the offered selections then
//! sum to exactly 1 + the client's margin.

use odds_proto::v1::SelectionPrice;
use pricing_core::{MarginMethod, PricingError, apply_margin};

/// How one client is priced.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientMargin {
    pub margin: f64,
    pub method: MarginMethod,
    pub min_odds: f64,
}

impl ClientMargin {
    pub fn new(margin: f64, method: MarginMethod, min_odds: f64) -> Self {
        Self {
            margin,
            method,
            min_odds,
        }
    }
}

/// Odds of one selection for one client, in the order of the input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientQuote {
    pub odds: f64,
    pub withdrawn: bool,
}

/// Prices the selections of one market for a client.
pub fn price_market(
    selections: &[&SelectionPrice],
    client: &ClientMargin,
) -> Result<Vec<ClientQuote>, PricingError> {
    let offered: Vec<f64> = selections
        .iter()
        .filter(|s| !s.withdrawn)
        .map(|s| s.probability.max(0.0))
        .collect();
    let total: f64 = offered.iter().sum();
    let implied = if total > 0.0 {
        let fair: Vec<f64> = offered.iter().map(|p| p / total).collect();
        apply_margin(&fair, client.margin, client.method)?
    } else {
        Vec::new()
    };
    let mut implied = implied.into_iter();
    Ok(selections
        .iter()
        .map(|s| {
            if s.withdrawn {
                return ClientQuote {
                    odds: 0.0,
                    withdrawn: true,
                };
            }
            let q = implied.next().unwrap_or(0.0);
            ClientQuote {
                odds: if q > 0.0 {
                    client.min_odds.max(1.0 / q)
                } else {
                    f64::INFINITY
                },
                withdrawn: false,
            }
        })
        .collect())
}

fn same_market(a: &SelectionPrice, b: &SelectionPrice) -> bool {
    match (&a.market, &b.market) {
        (Some(x), Some(y)) => {
            x.market_type == y.market_type
                && x.line.to_bits() == y.line.to_bits()
                && x.player_id == y.player_id
        }
        _ => false,
    }
}

/// Splits selections (sorted so that a market's selections are adjacent, as in the book) into
/// markets.
pub fn group_by_market<'a>(
    selections: impl IntoIterator<Item = &'a SelectionPrice>,
) -> Vec<Vec<&'a SelectionPrice>> {
    let mut groups: Vec<Vec<&SelectionPrice>> = Vec::new();
    for selection in selections {
        match groups.last_mut() {
            Some(group) if same_market(group[0], selection) => group.push(selection),
            _ => groups.push(vec![selection]),
        }
    }
    groups
}

#[cfg(test)]
mod tests;
