//! Pure pricing math for every market of business rules 1-4.
//!
//! A faithful port of `quant/src/odds_quant/reference_pricing.py`, which is the source of truth:
//! the parity test feeds both the same random states and requires every probability and odds to
//! agree within 1e-6. Keep the two in step: same market order, same cleaning, same margin rules.
//!
//! No I/O and no allocation beyond the score matrix and the returned markets.

pub mod brent;

use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_GOALS: usize = 12;
pub const TOTAL_LINES: [f64; 5] = [0.5, 1.5, 2.5, 3.5, 4.5];
pub const HANDICAP_LINES: [f64; 7] = [-1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5];
const SOLVER_TOLERANCE: f64 = 1e-14;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PricingError {
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("margin solver failed: {0}")]
    Solver(#[from] brent::BrentError),
}

type Result<T> = std::result::Result<T, PricingError>;

// ------------------------------------------------------------------------------------ inputs

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MarketType {
    #[serde(rename = "MATCH_RESULT")]
    MatchResult,
    #[serde(rename = "TOTAL_GOALS")]
    TotalGoals,
    #[serde(rename = "ASIAN_HANDICAP")]
    AsianHandicap,
    #[serde(rename = "BOTH_TEAMS_TO_SCORE")]
    BothTeamsToScore,
    #[serde(rename = "PLAYER_TO_SCORE")]
    PlayerToScore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MarginMethod {
    #[default]
    #[serde(rename = "PROPORTIONAL")]
    Proportional,
    #[serde(rename = "POWER")]
    Power,
    #[serde(rename = "SHIN")]
    Shin,
}

/// Pre-match expected goals over a full match and the Dixon-Coles low-score correction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MatchRates {
    pub home: f64,
    pub away: f64,
    #[serde(default)]
    pub rho: f64,
}

impl MatchRates {
    pub fn new(home: f64, away: f64, rho: f64) -> Result<Self> {
        if home < 0.0 || away < 0.0 || !home.is_finite() || !away.is_finite() {
            return Err(PricingError::Invalid(
                "rates must be finite and non-negative".into(),
            ));
        }
        check_rho(home, away, rho)?;
        Ok(Self { home, away, rho })
    }
}

/// What has happened so far. `MatchState::default()` is pre-match.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MatchState {
    pub minute: f64,
    pub duration: f64,
    pub home_goals: u32,
    pub away_goals: u32,
    pub home_reds: u32,
    pub away_reds: u32,
}

impl Default for MatchState {
    fn default() -> Self {
        Self {
            minute: 0.0,
            duration: 90.0,
            home_goals: 0,
            away_goals: 0,
            home_reds: 0,
            away_reds: 0,
        }
    }
}

impl MatchState {
    fn validate(&self) -> Result<()> {
        if !(0.0..=self.duration).contains(&self.minute) || self.duration <= 0.0 {
            return Err(PricingError::Invalid(
                "minute must lie within the match".into(),
            ));
        }
        Ok(())
    }

    pub fn remaining_fraction(&self) -> f64 {
        (self.duration - self.minute) / self.duration
    }

    pub fn goal_difference(&self) -> i64 {
        i64::from(self.home_goals) - i64::from(self.away_goals)
    }

    /// Kick-off not taken: minute 0, no goals, no cards (rates are unadjusted).
    pub fn is_pre_match(&self) -> bool {
        self.minute == 0.0
            && self.home_goals == 0
            && self.away_goals == 0
            && self.home_reds == 0
            && self.away_reds == 0
    }
}

/// Multipliers on a side's remaining scoring rate (1.0 = no effect).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LiveAdjustments {
    pub red_card_own: f64,
    pub red_card_opponent: f64,
    pub trailing: f64,
    pub leading: f64,
}

impl Default for LiveAdjustments {
    fn default() -> Self {
        Self {
            red_card_own: 0.75,
            red_card_opponent: 1.20,
            trailing: 1.0,
            leading: 1.0,
        }
    }
}

/// A player's share of his team's remaining goals (0 when he cannot play).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerShare {
    pub player_id: String,
    pub home: bool,
    pub share: f64,
    #[serde(default)]
    pub has_scored: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricingConfig {
    pub margin: f64,
    pub method: MarginMethod,
    pub min_odds: f64,
    pub min_probability: f64,
    pub total_lines: Vec<f64>,
    pub handicap_lines: Vec<f64>,
    pub max_goals: usize,
    pub adjustments: LiveAdjustments,
}

impl Default for PricingConfig {
    fn default() -> Self {
        Self {
            margin: 0.06,
            method: MarginMethod::Proportional,
            min_odds: 1.01,
            min_probability: 0.004,
            total_lines: TOTAL_LINES.to_vec(),
            handicap_lines: HANDICAP_LINES.to_vec(),
            max_goals: DEFAULT_MAX_GOALS,
            adjustments: LiveAdjustments::default(),
        }
    }
}

impl PricingConfig {
    pub fn validate(&self) -> Result<()> {
        if !(0.0..0.5).contains(&self.margin) {
            return Err(PricingError::Invalid("margin must be in [0, 0.5)".into()));
        }
        if self.min_odds < 1.0 {
            return Err(PricingError::Invalid("min_odds must be at least 1".into()));
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------ outputs

/// Output only: serialised for the parity harness, never read back.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SelectionPrice {
    pub selection_id: &'static str,
    pub fair_probability: f64,
    pub implied_probability: f64,
    pub odds: f64,
    pub published: bool,
}

/// Output only: serialised for the parity harness, never read back.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarketPrice {
    pub market_type: MarketType,
    pub line: f64,
    pub player_id: String,
    pub selections: Vec<SelectionPrice>,
    pub push_probability: f64,
}

// ------------------------------------------------------------------------------------ score model

pub fn check_rho(home: f64, away: f64, rho: f64) -> Result<()> {
    let taus = [
        1.0 - home * away * rho,
        1.0 + home * rho,
        1.0 + away * rho,
        1.0 - rho,
    ];
    if taus.iter().any(|t| *t < 0.0) {
        return Err(PricingError::Invalid(format!(
            "rho={rho} is outside the valid range for rates {home}, {away}"
        )));
    }
    Ok(())
}

/// Low-score correction of Dixon and Coles (1997).
pub fn dixon_coles_tau(x: usize, y: usize, home: f64, away: f64, rho: f64) -> f64 {
    match (x, y) {
        (0, 0) => 1.0 - home * away * rho,
        (0, 1) => 1.0 + home * rho,
        (1, 0) => 1.0 + away * rho,
        (1, 1) => 1.0 - rho,
        _ => 1.0,
    }
}

fn poisson_pmf(rate: f64, max_goals: usize) -> Vec<f64> {
    let mut pmf = Vec::with_capacity(max_goals + 1);
    let mut p = (-rate).exp();
    pmf.push(p);
    for k in 1..=max_goals {
        p *= rate / k as f64;
        pmf.push(p);
    }
    pmf
}

/// Square matrix (row-major, side `max_goals + 1`) of further goals: P[i][j] = P(home scores i,
/// away scores j). Truncated and renormalised so it sums to exactly 1.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreMatrix {
    pub side: usize,
    pub cells: Vec<f64>,
}

impl ScoreMatrix {
    #[inline]
    pub fn get(&self, i: usize, j: usize) -> f64 {
        self.cells[i * self.side + j]
    }

    fn sum_where<F: Fn(usize, usize) -> bool>(&self, keep: F) -> f64 {
        let mut total = 0.0;
        for i in 0..self.side {
            for j in 0..self.side {
                if keep(i, j) {
                    total += self.cells[i * self.side + j];
                }
            }
        }
        total
    }
}

pub fn score_matrix(home: f64, away: f64, rho: f64, max_goals: usize) -> Result<ScoreMatrix> {
    check_rho(home, away, rho)?;
    let side = max_goals + 1;
    let ph = poisson_pmf(home, max_goals);
    let pa = poisson_pmf(away, max_goals);
    let mut cells = Vec::with_capacity(side * side);
    for (i, h) in ph.iter().enumerate() {
        for (j, a) in pa.iter().enumerate() {
            cells.push(h * a * dixon_coles_tau(i, j, home, away, rho));
        }
    }
    let total: f64 = cells.iter().sum();
    if total <= 0.0 {
        return Err(PricingError::Invalid("score matrix has no mass".into()));
    }
    for c in &mut cells {
        *c /= total;
    }
    Ok(ScoreMatrix { side, cells })
}

/// Expected goals still to come for each side (rule 2).
pub fn remaining_rates(
    rates: &MatchRates,
    state: &MatchState,
    adj: &LiveAdjustments,
) -> (f64, f64) {
    let fraction = state.remaining_fraction();
    let mut home = rates.home * fraction;
    let mut away = rates.away * fraction;
    home *= adj.red_card_own.powi(state.home_reds as i32);
    home *= adj.red_card_opponent.powi(state.away_reds as i32);
    away *= adj.red_card_own.powi(state.away_reds as i32);
    away *= adj.red_card_opponent.powi(state.home_reds as i32);
    match state.goal_difference() {
        d if d < 0 => {
            home *= adj.trailing;
            away *= adj.leading;
        }
        d if d > 0 => {
            home *= adj.leading;
            away *= adj.trailing;
        }
        _ => {}
    }
    (home, away)
}

/// Matrix of the remaining goals; the low-score correction only applies to a true pre-match state.
pub fn final_score_distribution(
    rates: &MatchRates,
    state: &MatchState,
    config: &PricingConfig,
) -> Result<ScoreMatrix> {
    let (home, away) = remaining_rates(rates, state, &config.adjustments);
    let rho = if state.is_pre_match() { rates.rho } else { 0.0 };
    if home == 0.0 && away == 0.0 {
        let side = config.max_goals + 1;
        let mut cells = vec![0.0; side * side];
        cells[0] = 1.0;
        return Ok(ScoreMatrix { side, cells });
    }
    score_matrix(home, away, rho, config.max_goals)
}

// ------------------------------------------------------------------------------------ margins

/// Implied probabilities summing to 1 + margin (rule 3).
pub fn apply_margin(probabilities: &[f64], margin: f64, method: MarginMethod) -> Result<Vec<f64>> {
    let p = probabilities.to_vec();
    let total: f64 = p.iter().sum();
    if p.iter().any(|x| *x < 0.0) || (total - 1.0).abs() > 1e-9 {
        return Err(PricingError::Invalid(
            "fair probabilities must be non-negative and sum to 1".into(),
        ));
    }
    let target = 1.0 + margin;
    let max = p.iter().copied().fold(f64::MIN, f64::max);
    if target <= 1.0 || max >= 1.0 - 1e-12 {
        return Ok(p);
    }
    match method {
        MarginMethod::Proportional => Ok(p.iter().map(|x| x * target).collect()),
        MarginMethod::Power => {
            let positive: Vec<f64> = p.iter().copied().filter(|x| *x > 0.0).collect();
            let gap = |k: f64| positive.iter().map(|x| x.powf(k)).sum::<f64>() - target;
            if gap(1.0) >= 0.0 {
                return Ok(p);
            }
            let k = brent::brentq(gap, 1e-9, 1.0, SOLVER_TOLERANCE)?;
            Ok(p.iter()
                .map(|x| if *x > 0.0 { x.powf(k) } else { 0.0 })
                .collect())
        }
        MarginMethod::Shin => {
            let terms = |z: f64| -> Vec<f64> {
                p.iter()
                    .map(|x| (z * x + (1.0 - z) * x * x).sqrt())
                    .collect()
            };
            let gap = |z: f64| terms(z).iter().sum::<f64>().powi(2) - target;
            if p.iter().map(|x| x.sqrt()).sum::<f64>().powi(2) < target {
                // Shin's booksum peaks at (sum sqrt p)^2; beyond it, fall back to proportional.
                return Ok(p.iter().map(|x| x * target).collect());
            }
            if gap(0.0) >= 0.0 {
                return Ok(p);
            }
            let z = brent::brentq(gap, 0.0, 1.0 - 1e-12, SOLVER_TOLERANCE)?;
            let t = terms(z);
            let scale: f64 = t.iter().sum();
            Ok(t.iter().map(|x| scale * x).collect())
        }
    }
}

pub fn price_selections(
    ids: &[&'static str],
    fair: &[f64],
    config: &PricingConfig,
) -> Result<Vec<SelectionPrice>> {
    let implied = apply_margin(fair, config.margin, config.method)?;
    Ok(ids
        .iter()
        .zip(fair)
        .zip(implied)
        .map(|((id, p), q)| SelectionPrice {
            selection_id: id,
            fair_probability: *p,
            implied_probability: q,
            odds: if q > 0.0 {
                config.min_odds.max(1.0 / q)
            } else {
                f64::INFINITY
            },
            published: *p >= config.min_probability,
        })
        .collect())
}

// ------------------------------------------------------------------------------------ markets

/// Clips round-off so probabilities stay in [0, 1] and sum to 1.
fn clean(values: &[f64]) -> Vec<f64> {
    let clipped: Vec<f64> = values.iter().map(|v| v.clamp(0.0, 1.0)).collect();
    let total: f64 = clipped.iter().sum();
    clipped.iter().map(|v| v / total).collect()
}

fn diff_at(i: usize, j: usize, state: &MatchState) -> i64 {
    i as i64 - j as i64 + state.goal_difference()
}

fn total_at(i: usize, j: usize, state: &MatchState) -> u64 {
    (i + j) as u64 + u64::from(state.home_goals) + u64::from(state.away_goals)
}

pub fn match_result(
    m: &ScoreMatrix,
    state: &MatchState,
    config: &PricingConfig,
) -> Result<MarketPrice> {
    let fair = clean(&[
        m.sum_where(|i, j| diff_at(i, j, state) > 0),
        m.sum_where(|i, j| diff_at(i, j, state) == 0),
        m.sum_where(|i, j| diff_at(i, j, state) < 0),
    ]);
    Ok(MarketPrice {
        market_type: MarketType::MatchResult,
        line: 0.0,
        player_id: String::new(),
        selections: price_selections(&["HOME", "DRAW", "AWAY"], &fair, config)?,
        push_probability: 0.0,
    })
}

pub fn total_goals(
    m: &ScoreMatrix,
    state: &MatchState,
    line: f64,
    config: &PricingConfig,
) -> Result<MarketPrice> {
    if (line * 2.0) % 2.0 != 1.0 {
        return Err(PricingError::Invalid(
            "total lines are half-goal lines such as 2.5".into(),
        ));
    }
    let over = m.sum_where(|i, j| total_at(i, j, state) as f64 > line);
    let fair = clean(&[over, 1.0 - over]);
    Ok(MarketPrice {
        market_type: MarketType::TotalGoals,
        line,
        player_id: String::new(),
        selections: price_selections(&["OVER", "UNDER"], &fair, config)?,
        push_probability: 0.0,
    })
}

pub fn asian_handicap(
    m: &ScoreMatrix,
    state: &MatchState,
    line: f64,
    config: &PricingConfig,
) -> Result<MarketPrice> {
    if (line * 2.0) % 1.0 != 0.0 {
        return Err(PricingError::Invalid(
            "handicap lines move in half-goal steps".into(),
        ));
    }
    let win = m.sum_where(|i, j| diff_at(i, j, state) as f64 + line > 0.0);
    let push = m.sum_where(|i, j| diff_at(i, j, state) as f64 + line == 0.0);
    let lose = m.sum_where(|i, j| diff_at(i, j, state) as f64 + line < 0.0);
    let decided = win + lose;
    let fair = if decided > 0.0 {
        clean(&[win / decided, lose / decided])
    } else {
        vec![0.5, 0.5]
    };
    Ok(MarketPrice {
        market_type: MarketType::AsianHandicap,
        line,
        player_id: String::new(),
        selections: price_selections(&["HOME", "AWAY"], &fair, config)?,
        push_probability: push,
    })
}

pub fn both_teams_to_score(
    m: &ScoreMatrix,
    state: &MatchState,
    config: &PricingConfig,
) -> Result<MarketPrice> {
    let yes = m.sum_where(|i, j| {
        (i as u64 + u64::from(state.home_goals)) > 0 && (j as u64 + u64::from(state.away_goals)) > 0
    });
    let fair = clean(&[yes, 1.0 - yes]);
    Ok(MarketPrice {
        market_type: MarketType::BothTeamsToScore,
        line: 0.0,
        player_id: String::new(),
        selections: price_selections(&["YES", "NO"], &fair, config)?,
        push_probability: 0.0,
    })
}

/// P(scores at least once) = 1 - exp(-share * team's remaining rate) (Poisson thinning).
pub fn player_to_score(
    player: &PlayerShare,
    remaining: (f64, f64),
    config: &PricingConfig,
) -> Result<MarketPrice> {
    if !(0.0..=1.0).contains(&player.share) {
        return Err(PricingError::Invalid("share must be in [0, 1]".into()));
    }
    let yes = if player.has_scored {
        1.0
    } else {
        let team_rate = if player.home {
            remaining.0
        } else {
            remaining.1
        };
        1.0 - (-player.share * team_rate).exp()
    };
    let fair = clean(&[yes, 1.0 - yes]);
    Ok(MarketPrice {
        market_type: MarketType::PlayerToScore,
        line: 0.0,
        player_id: player.player_id.clone(),
        selections: price_selections(&["YES", "NO"], &fair, config)?,
        push_probability: 0.0,
    })
}

/// Every market of rule 1 for one match, in the same order as the Python reference.
pub fn price_match(
    rates: &MatchRates,
    state: &MatchState,
    config: &PricingConfig,
    players: &[PlayerShare],
) -> Result<Vec<MarketPrice>> {
    state.validate()?;
    config.validate()?;
    let matrix = final_score_distribution(rates, state, config)?;
    let remaining = remaining_rates(rates, state, &config.adjustments);
    let mut markets = Vec::with_capacity(
        2 + config.total_lines.len() + config.handicap_lines.len() + players.len(),
    );
    markets.push(match_result(&matrix, state, config)?);
    for line in &config.total_lines {
        markets.push(total_goals(&matrix, state, *line, config)?);
    }
    for line in &config.handicap_lines {
        markets.push(asian_handicap(&matrix, state, *line, config)?);
    }
    markets.push(both_teams_to_score(&matrix, state, config)?);
    for player in players {
        markets.push(player_to_score(player, remaining, config)?);
    }
    Ok(markets)
}

#[cfg(test)]
mod tests;
