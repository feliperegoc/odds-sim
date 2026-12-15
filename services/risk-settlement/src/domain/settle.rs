//! Settlement of one bet from the match state (rule 10, ADR 0012 item 7).

use odds_proto::v1::{MarketType, VoidReason};

use super::{MarketRef, MatchState, Phase};

/// An accepted bet not settled yet.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenBet {
    pub bet_id: String,
    pub market: MarketRef,
    pub selection_id: String,
    pub stake_minor: i64,
    pub accepted_odds: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Won,
    Lost,
    Push,
    Void(VoidReason),
    /// The match is still going and the market is not decided.
    Undecided,
}

/// Result of a market's selection: `Some(true)` won, `Some(false)` lost, `None` push.
type Verdict = Option<bool>;

/// Settles at full time; on abandonment only markets already decided settle, the rest are
/// void; during the match nothing is decided here (ADR 0012 item 7).
pub fn settle(bet: &OpenBet, state: &MatchState) -> Outcome {
    let market = &bet.market;
    if market.market_type == MarketType::PlayerToScore
        && matches!(state.phase, Phase::Finished | Phase::Abandoned)
        && !state.played.contains(&market.player_id)
    {
        return Outcome::Void(VoidReason::PlayerDidNotPlay);
    }
    let verdict = match state.phase {
        Phase::Finished => Some(final_verdict(market, &bet.selection_id, state)),
        Phase::Abandoned => decided_verdict(market, &bet.selection_id, state),
        Phase::PreMatch | Phase::Live => return Outcome::Undecided,
    };
    match verdict {
        Some(Some(true)) => Outcome::Won,
        Some(Some(false)) => Outcome::Lost,
        Some(None) => Outcome::Push,
        None => Outcome::Void(VoidReason::MatchAbandoned),
    }
}

fn final_verdict(market: &MarketRef, selection: &str, state: &MatchState) -> Verdict {
    let (home, away) = (i64::from(state.home_goals), i64::from(state.away_goals));
    let total = f64::from(state.home_goals + state.away_goals);
    match market.market_type {
        MarketType::MatchResult => Some(match selection {
            "HOME" => home > away,
            "AWAY" => away > home,
            _ => home == away,
        }),
        MarketType::TotalGoals => {
            let over = total > market.line();
            Some(if selection == "OVER" { over } else { !over })
        }
        MarketType::AsianHandicap => {
            // The line applies to the home side, as in the pricing core.
            #[allow(clippy::cast_precision_loss)]
            let margin = (home - away) as f64 + market.line();
            if margin == 0.0 {
                None
            } else {
                Some((margin > 0.0) == (selection == "HOME"))
            }
        }
        MarketType::BothTeamsToScore => {
            let both = home > 0 && away > 0;
            Some(if selection == "YES" { both } else { !both })
        }
        MarketType::PlayerToScore | MarketType::Unspecified => {
            let scored = state.goals_of(&market.player_id) > 0;
            Some(if selection == "YES" { scored } else { !scored })
        }
    }
}

/// Only what more play could not change: goals already scored.
fn decided_verdict(market: &MarketRef, selection: &str, state: &MatchState) -> Option<Verdict> {
    let decided = match market.market_type {
        MarketType::TotalGoals => f64::from(state.home_goals + state.away_goals) > market.line(),
        MarketType::BothTeamsToScore => state.home_goals > 0 && state.away_goals > 0,
        MarketType::PlayerToScore => state.goals_of(&market.player_id) > 0,
        MarketType::MatchResult | MarketType::AsianHandicap | MarketType::Unspecified => false,
    };
    decided.then(|| final_verdict(market, selection, state))
}

/// Amount returned to the bettor: `floor(stake × odds)` on a win, the stake on push or void.
/// Odds are taken to 4 decimals, as stored (`numeric(10, 4)`), so the product is exact.
pub fn payout(outcome: Outcome, stake_minor: i64, odds: f64) -> i64 {
    match outcome {
        Outcome::Won => {
            #[allow(clippy::cast_possible_truncation)]
            let odds_e4 = (odds * 10_000.0).round() as i64;
            stake_minor * odds_e4 / 10_000
        }
        Outcome::Lost => 0,
        Outcome::Push | Outcome::Void(_) => stake_minor,
        Outcome::Undecided => 0,
    }
}
