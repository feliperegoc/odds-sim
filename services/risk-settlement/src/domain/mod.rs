//! Pure rules of risk and settlement, without I/O.

pub mod match_state;
pub mod settle;
pub mod timeline;

pub use match_state::{MarketRef, MatchState, Phase, PricePoint};
pub use settle::{OpenBet, Outcome, payout, settle};
pub use timeline::StateTimeline;

#[cfg(test)]
mod tests;
