//! Distribution API (ADR 0011). This step: the in-memory book of every live match, started
//! without gaps from Valkey and the recent messages, and kept current from Redpanda.

pub mod auth;
pub mod clients;
pub mod config;
pub mod feed;
pub mod fixtures;
pub mod http;
pub mod hub;
pub mod margin;
pub mod ws;
