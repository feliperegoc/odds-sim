//! Pricing engine: match events in, numbered price deltas out (phase 4).
//!
//! `book` and `engine` are pure (no I/O, no clock): they turn events into `PriceUpdate`s and are
//! tested directly. `kafka`, `sinks`, `telemetry` and `http` connect them to the world.

pub mod book;
pub mod config;
pub mod engine;
pub mod http;
pub mod kafka;
pub mod params;
pub mod sinks;
pub mod telemetry;
pub mod valkey_book;
