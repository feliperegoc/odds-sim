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
    ClientMatchSnapshot, ClientSelection, MarketType, MatchStateChange, OddsDelta, SelectionPrice,
    ServerMessage, server_message,
};
use pbjson_types::Timestamp;
use prost::Message as _;

use crate::clients::ClientConfig;
use client_pricing::{ClientMargin, group_by_market, price_market};

/// What changed in the book of one match, numbered with the match's API sequence.
#[derive(Debug, Clone, PartialEq)]
pub struct BookEvent {
    pub match_id: String,
    pub sequence: u64,
    pub kind: BookEventKind,
    pub source_event_id: String,
    pub source_event_created_at: Option<Timestamp>,
    /// When the engine published the update behind this event; `None` for events the API
    /// made itself (state commands from `markets.control`, the second look at Valkey).
    pub published_at: Option<Timestamp>,
    /// When the API's consumer received the update (ns since the epoch), if it came from
    /// a topic: the start of the API-only span.
    pub received_ns: Option<i64>,
    /// When the feed thread queued it for the profile workers (ns since the epoch).
    pub queued_ns: Option<i64>,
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

/// State shown to clients: a match without any command yet is open (ocorrência 26). The
/// book applies the same rule to send a state change only when this changes.
pub fn client_state(state: i32) -> i32 {
    odds_book::live::shown_state(state)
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
            source_event_created_at: None,
        }
    }

    /// The message this profile's clients receive for an event. A delta with nothing in the
    /// catalog is still sent (empty), so the sequence a client sees never has a hole.
    pub fn render(&self, event: &BookEvent) -> ServerMessage {
        let payload = match &event.kind {
            BookEventKind::Snapshot { state, selections } => {
                server_message::Payload::Snapshot(ClientMatchSnapshot {
                    source_event_created_at: event.source_event_created_at,
                    ..self.snapshot(&event.match_id, event.sequence, *state, selections)
                })
            }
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
                source_event_created_at: event.source_event_created_at,
            }),
        };
        ServerMessage {
            payload: Some(payload),
        }
    }
}

/// What a streamed frame is, for the latency histograms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameKind {
    Snapshot,
    Delta,
    State,
    Other,
}

impl FrameKind {
    pub const ALL: [Self; 4] = [Self::Snapshot, Self::Delta, Self::State, Self::Other];

    pub fn name(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Delta => "delta",
            Self::State => "state",
            Self::Other => "other",
        }
    }
}

/// Nanoseconds since the Unix epoch of a Protobuf timestamp.
pub fn timestamp_ns(timestamp: &Timestamp) -> i64 {
    timestamp
        .seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(timestamp.nanos))
}

/// One message encoded in both WebSocket formats, shared by every connection of a profile.
#[derive(Debug, Clone)]
pub struct Frames {
    pub match_id: Arc<str>,
    pub sequence: u64,
    pub kind: FrameKind,
    /// Creation time of the event behind the message (ns since the epoch), if any: the start
    /// of the event-to-frame latency measured when the frame reaches each socket.
    pub source_created_ns: Option<i64>,
    /// When the engine published the update (ns since the epoch): the start of the
    /// publish-to-frame latency, the API's own share (broker transit included).
    pub published_ns: Option<i64>,
    /// When the API received the update (ns since the epoch).
    pub received_ns: Option<i64>,
    /// When the profile worker finished encoding these frames (ns since the epoch).
    pub encoded_ns: Option<i64>,
    /// Canonical Protobuf JSON (text frames, default); cheap to clone.
    pub json: Utf8Bytes,
    /// Protobuf binary (subprotocol `oddsim.v1.proto`).
    pub binary: Bytes,
}

impl Frames {
    /// The frames of a book event for one profile.
    pub fn for_event(profile: &Profile, event: &BookEvent) -> Self {
        Self {
            published_ns: event.published_at.as_ref().map(timestamp_ns),
            received_ns: event.received_ns,
            ..Self::encode(&profile.render(event))
        }
    }

    pub fn encode(message: &ServerMessage) -> Self {
        use server_message::Payload;
        let (match_id, sequence, kind, created) = match &message.payload {
            Some(Payload::Snapshot(s)) => (
                s.match_id.as_str(),
                s.sequence,
                FrameKind::Snapshot,
                s.source_event_created_at,
            ),
            Some(Payload::Delta(d)) => (
                d.match_id.as_str(),
                d.sequence,
                FrameKind::Delta,
                d.source_event_created_at,
            ),
            Some(Payload::StateChange(s)) => (
                s.match_id.as_str(),
                s.sequence,
                FrameKind::State,
                s.source_event_created_at,
            ),
            _ => ("", 0, FrameKind::Other, None),
        };
        Self {
            match_id: match_id.into(),
            sequence,
            kind,
            source_created_ns: created.as_ref().map(timestamp_ns),
            published_ns: None,
            received_ns: None,
            encoded_ns: None,
            json: Utf8Bytes::from(
                serde_json::to_string(message).expect("protobuf messages always serialize"),
            ),
            binary: Bytes::from(message.encode_to_vec()),
        }
    }
}

#[cfg(test)]
mod tests;
