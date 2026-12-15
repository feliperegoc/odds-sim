//! Risk and settlement (ADR 0012): bet decisions, exposure, ledger and settlement.
//!
//! `domain` has no I/O: it folds Kafka messages into per-match state and decides from it.

pub mod book;
pub mod config;
pub mod domain;
pub mod http;
pub mod kafka;
pub mod store;
