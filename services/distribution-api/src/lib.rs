//! Distribution API (ADR 0011): the in-memory book of every live match, started without
//! gaps from Valkey and the recent messages and kept current from Redpanda, served to the
//! sportsbooks over REST and WebSocket with each client's margin and catalog.

pub mod auth;
pub mod clients;
pub mod config;
pub mod feed;
pub mod fixtures;
pub mod http;
pub mod hub;
pub mod latency;
pub mod margin;
pub mod ws;
