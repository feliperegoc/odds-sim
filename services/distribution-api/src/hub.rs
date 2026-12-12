//! Fan-out to the WebSocket clients (ADR 0011, item 6).
//!
//! The feed thread turns every change of the live book into a [`BookEvent`], consistent at
//! that sequence: a delta carries the *whole* markets it touched (margins other than the
//! proportional one depend on every selection of the market), a snapshot the whole book.
//! Clients with the same terms share a [`Profile`]; each event is rendered and encoded once
//! per profile ([`Frames`]), and every connection of the profile sends the same bytes.

use std::sync::Arc;

use axum::extract::ws::Utf8Bytes;
use bytes::Bytes;
use odds_proto::v1::{
    ClientMatchSnapshot, ClientSelection, MarketState, MarketType, MatchStateChange, OddsDelta,
    SelectionPrice, ServerMessage, server_message,
};
use pbjson_types::Timestamp;
use prost::Message as _;

use crate::clients::ClientConfig;
use crate::margin::{ClientMargin, group_by_market, price_market};

/// What changed in the book of one match, numbered with the match's API sequence.
#[derive(Debug, Clone, PartialEq)]
pub struct BookEvent {
    pub match_id: String,
    pub sequence: u64,
    pub kind: BookEventKind,
    pub source_event_id: String,
    pub source_event_created_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BookEventKind {
    /// The whole book of the match (after an engine snapshot or a Valkey reconcile).
    Snapshot {
        state: i32,
        selections: Vec<SelectionPrice>,
    },
    /// Changed odds: every selection of each market the update touched.
    Delta {
        state: i32,
        markets: Vec<Vec<SelectionPrice>>,
    },
    /// New market state.
    State {
        state: i32,
        reason: i32,
        changed_at: Option<Timestamp>,
    },
}

/// State shown to clients: a match without any command yet is open (ocorrência 26).
pub fn client_state(state: i32) -> i32 {
    if state == MarketState::Unspecified as i32 {
        MarketState::Open as i32
    } else {
        state
    }
}

/// The terms that decide what a client receives; clients with equal terms share one.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    margin: ClientMargin,
    method_name: String,
    catalog: Vec<String>,
}

impl Profile {
    pub fn new(client: &ClientConfig, min_odds: f64) -> Self {
        let mut catalog = client.catalog.clone();
        catalog.sort();
        catalog.dedup();
        Self {
            margin: ClientMargin::new(client.margin, client.method(), min_odds),
            method_name: client.margin_method.clone(),
            catalog,
        }
    }

    /// Identity of the profile (margin, method and catalog).
    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.margin.margin,
            self.method_name,
            self.catalog.join(",")
        )
    }

    fn offers(&self, selection: &SelectionPrice) -> bool {
        selection.market.as_ref().is_some_and(|m| {
            let name = MarketType::try_from(m.market_type).map_or("", |t| t.as_str_name());
            let short = name.trim_start_matches("MARKET_TYPE_");
            self.catalog.iter().any(|c| c == short)
        })
    }

    fn price<'a>(
        &self,
        markets: impl IntoIterator<Item = Vec<&'a SelectionPrice>>,
        state: i32,
    ) -> Vec<ClientSelection> {
        let mut out = Vec::new();
        for market in markets {
            if !market.first().is_some_and(|s| self.offers(s)) {
                continue;
            }
            let Ok(quotes) = price_market(&market, &self.margin) else {
                tracing::warn!("market could not be priced for a profile; skipped");
                continue;
            };
            for (selection, quote) in market.iter().zip(quotes) {
                out.push(ClientSelection {
                    market: selection.market.clone(),
                    selection_id: selection.selection_id.clone(),
                    odds: if quote.withdrawn { 0.0 } else { quote.odds },
                    state,
                    withdrawn: quote.withdrawn,
                });
            }
        }
        out
    }

    /// The snapshot of a match for this profile.
    pub fn snapshot(
        &self,
        match_id: &str,
        sequence: u64,
        state: i32,
        selections: &[SelectionPrice],
    ) -> ClientMatchSnapshot {
        let state = client_state(state);
        ClientMatchSnapshot {
            match_id: match_id.to_owned(),
            sequence,
            state,
            selections: self.price(group_by_market(selections), state),
        }
    }

    /// The message this profile's clients receive for an event. A delta with nothing in the
    /// catalog is still sent (empty), so the sequence a client sees never has a hole.
    pub fn render(&self, event: &BookEvent) -> ServerMessage {
        let payload = match &event.kind {
            BookEventKind::Snapshot { state, selections } => server_message::Payload::Snapshot(
                self.snapshot(&event.match_id, event.sequence, *state, selections),
            ),
            BookEventKind::Delta { state, markets } => {
                let state = client_state(*state);
                server_message::Payload::Delta(OddsDelta {
                    match_id: event.match_id.clone(),
                    sequence: event.sequence,
                    selections: self.price(markets.iter().map(|m| m.iter().collect()), state),
                    source_event_id: event.source_event_id.clone(),
                    source_event_created_at: event.source_event_created_at,
                })
            }
            BookEventKind::State {
                state,
                reason,
                changed_at,
            } => server_message::Payload::StateChange(MatchStateChange {
                match_id: event.match_id.clone(),
                sequence: event.sequence,
                state: client_state(*state),
                reason: *reason,
                changed_at: *changed_at,
            }),
        };
        ServerMessage {
            payload: Some(payload),
        }
    }
}

/// One message encoded in both WebSocket formats, shared by every connection of a profile.
#[derive(Debug, Clone)]
pub struct Frames {
    pub match_id: Arc<str>,
    pub sequence: u64,
    /// Canonical Protobuf JSON (text frames, default); cheap to clone.
    pub json: Utf8Bytes,
    /// Protobuf binary (subprotocol `oddsim.v1.proto`).
    pub binary: Bytes,
}

impl Frames {
    pub fn encode(message: &ServerMessage) -> Self {
        let (match_id, sequence) = match &message.payload {
            Some(server_message::Payload::Snapshot(s)) => (s.match_id.as_str(), s.sequence),
            Some(server_message::Payload::Delta(d)) => (d.match_id.as_str(), d.sequence),
            Some(server_message::Payload::StateChange(s)) => (s.match_id.as_str(), s.sequence),
            _ => ("", 0),
        };
        Self {
            match_id: match_id.into(),
            sequence,
            json: Utf8Bytes::from(
                serde_json::to_string(message).expect("protobuf messages always serialize"),
            ),
            binary: Bytes::from(message.encode_to_vec()),
        }
    }
}

#[cfg(test)]
mod tests;
