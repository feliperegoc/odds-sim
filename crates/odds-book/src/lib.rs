//! The current book of every live match, shared by the pricing engine and the distribution
//! API (ADR 0011).
//!
//! * [`format`]: layout of the `odds:book:<match_id>` hash in Valkey. The engine writes it,
//!   the API reads it; one implementation, so the two can never disagree.
//! * [`live`]: the in-memory book of the API, loaded from Valkey and kept current from
//!   `prices.updates` and `markets.control` without gaps.

pub mod format;
pub mod live;
