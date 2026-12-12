//! Client WebSocket, `GET /ws` (ADR 0011, items 4, 6, 7 and 8).
//!
//! * The bearer token is checked in the handshake; when it expires, the server sends
//!   `ERROR_CODE_TOKEN_EXPIRED` and closes with [`CLOSE_TOKEN_EXPIRED`].
//! * Frames are canonical Protobuf JSON (text) by default, or Protobuf binary for clients that
//!   ask for the subprotocol `oddsim.v1.proto`.
//! * A connection subscribes to its profile's frames **before** building the snapshots it
//!   sends, and drops any frame whose sequence is not above the one it sent for that match:
//!   no race between a snapshot and the stream.
//! * A client too slow for its profile's queue gets `ERROR_CODE_SLOW_CONSUMER` and a close
//!   with [`CLOSE_SLOW_CONSUMER`]; it reconnects and resubscribes. Nothing is dropped silently.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::SinkExt as _;
use odds_proto::v1::{
    ClientMessage, Error as WsError, ErrorCode, Heartbeat, ServerMessage, client_message,
    server_message,
};
use prost::Message as _;
use tokio::sync::broadcast::{self, error::RecvError};

use crate::fixtures::FixtureStatus;
use crate::http::AppState;
use crate::hub::{BookEvent, Frames, Profile};
use crate::latency::{Format, Latency, Stage, Starts, now_ns};

/// Subprotocol of binary Protobuf frames.
pub const BINARY_PROTOCOL: &str = "oddsim.v1.proto";
/// Subprotocol of canonical JSON frames (the default).
pub const JSON_PROTOCOL: &str = "oddsim.v1.json";
/// Close code: the access token expired; reconnect with a new one.
pub const CLOSE_TOKEN_EXPIRED: u16 = 4001;
/// Close code: the client did not keep up; reconnect and resubscribe.
pub const CLOSE_SLOW_CONSUMER: u16 = 4002;
/// Most frames written with one flush (a burst behind the first one).
const MAX_BATCH: usize = 64;

/// Close code: a client message over the limit (RFC 6455, "message too big").
pub const CLOSE_TOO_BIG: u16 = 1009;

/// A client message or frame over the configured size.
fn too_big(error: &axum::Error) -> bool {
    std::error::Error::source(error)
        .and_then(|inner| inner.downcast_ref::<tungstenite::Error>())
        .is_some_and(|e| matches!(e, tungstenite::Error::Capacity(_)))
}

/// Per-connection WebSocket buffers. The library defaults (128 KiB read buffer allocated up
/// front, a write buffer that keeps its largest size) cost ~256 KiB per socket, most of the
/// API's memory with a thousand of them; clients only send small requests.
#[derive(Debug, Clone, Copy)]
pub struct WsLimits {
    /// Initial read buffer (it grows for a larger message, up to `max_client_message`).
    pub read_buffer: usize,
    /// Most bytes a socket may have waiting to be written; past it the send fails.
    pub max_write_buffer: usize,
    /// Largest message (and frame) a client may send.
    pub max_client_message: usize,
}

/// One worker per profile: renders and encodes every book event once for all its clients.
pub struct ProfileHub {
    events: broadcast::Sender<Arc<BookEvent>>,
    queue: usize,
    latency: Arc<Latency>,
    profiles: Mutex<HashMap<String, broadcast::Sender<Arc<Frames>>>>,
}

impl ProfileHub {
    pub fn new(
        events: broadcast::Sender<Arc<BookEvent>>,
        queue: usize,
        latency: Arc<Latency>,
    ) -> Self {
        Self {
            events,
            queue: queue.max(1),
            latency,
            profiles: Mutex::new(HashMap::new()),
        }
    }

    /// The frames of a profile, starting its worker on first use.
    pub fn subscribe(&self, profile: &Profile) -> broadcast::Receiver<Arc<Frames>> {
        let mut profiles = self.profiles.lock().expect("profiles lock");
        if let Some(sender) = profiles.get(&profile.key()) {
            return sender.subscribe();
        }
        let (sender, receiver) = broadcast::channel(self.queue);
        profiles.insert(profile.key(), sender.clone());
        let mut events = self.events.subscribe();
        let profile = profile.clone();
        let latency = Arc::clone(&self.latency);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        let mut frames = Frames::for_event(&profile, &event);
                        let encoded = now_ns();
                        frames.encoded_ns = Some(encoded);
                        if let (Some(received), Some(queued)) = (event.received_ns, event.queued_ns)
                        {
                            latency.stage(Stage::Feed, queued - received);
                        }
                        if let Some(queued) = event.queued_ns {
                            latency.stage(Stage::Render, encoded - queued);
                        }
                        let _ = sender.send(Arc::new(frames));
                    }
                    Err(RecvError::Lagged(missed)) => {
                        // Clients see the hole in the sequence and ask for snapshots.
                        tracing::warn!(missed, profile = %profile.key(), "profile worker lagged");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        receiver
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

pub async fn upgrade(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(claims) = bearer(&headers).and_then(|t| state.issuer.verify(t, now_s()).ok()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !state
        .status
        .ready
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let client = match state.clients.get(&claims.sub).await {
        Ok(Some(record)) => record,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let profile = Profile::new(&client.config, state.min_odds);
    let expires_in = Duration::from_secs(u64::try_from(claims.exp - now_s()).unwrap_or(0));
    let limits = state.ws_limits;
    ws.protocols([BINARY_PROTOCOL, JSON_PROTOCOL])
        .read_buffer_size(limits.read_buffer)
        .write_buffer_size(0) // every frame is flushed at once anyway
        .max_write_buffer_size(limits.max_write_buffer)
        .max_message_size(limits.max_client_message)
        .max_frame_size(limits.max_client_message)
        .on_upgrade(move |socket| async move {
            let binary = socket
                .protocol()
                .is_some_and(|p| p.as_bytes() == BINARY_PROTOCOL.as_bytes());
            let connection = Connection {
                state,
                profile,
                binary,
                subscription: None,
                sent: HashMap::new(),
            };
            connection.run(socket, expires_in).await;
        })
}

struct Connection {
    state: AppState,
    profile: Profile,
    binary: bool,
    /// `None` before the first Subscribe; an empty set follows every live match.
    subscription: Option<HashSet<String>>,
    /// Last sequence sent per match.
    sent: HashMap<String, u64>,
}

enum Flow {
    Continue,
    Close(u16, &'static str),
}

impl Connection {
    async fn run(mut self, mut socket: WebSocket, expires_in: Duration) {
        // Subscribe to the stream before any snapshot is built (see the module docs).
        let mut frames = self.state.hub.subscribe(&self.profile);
        let mut heartbeat = tokio::time::interval(self.state.heartbeat);
        heartbeat.tick().await;
        let expiry = tokio::time::sleep(expires_in);
        tokio::pin!(expiry);
        let flow = loop {
            let flow = tokio::select! {
                incoming = socket.recv() => match incoming {
                    Some(Ok(Message::Text(text))) => self.handle(&mut socket, text.as_bytes()).await,
                    Some(Ok(Message::Binary(bytes))) => self.handle(&mut socket, &bytes).await,
                    Some(Ok(Message::Close(_))) => {
                        // The library has queued the answer to the client's close frame; one
                        // more read sends it and ends the handshake (no abnormal 1006).
                        let _ = tokio::time::timeout(Duration::from_secs(1), socket.recv()).await;
                        break Flow::Continue;
                    }
                    Some(Err(error)) if too_big(&error) => {
                        break Flow::Close(CLOSE_TOO_BIG, "message too big");
                    }
                    None | Some(Err(_)) => break Flow::Continue,
                    Some(Ok(_)) => Flow::Continue, // ping/pong are answered by the library
                },
                frame = frames.recv() => match frame {
                    Ok(frame) => self.forward_batch(&mut socket, frame, &mut frames).await,
                    Err(RecvError::Lagged(_)) => self.refuse(&mut socket, ErrorCode::SlowConsumer, CLOSE_SLOW_CONSUMER, "slow consumer").await,
                    Err(RecvError::Closed) => break Flow::Continue,
                },
                _ = heartbeat.tick() => self.heartbeat(&mut socket).await,
                () = &mut expiry => self.refuse(&mut socket, ErrorCode::TokenExpired, CLOSE_TOKEN_EXPIRED, "token expired").await,
            };
            if let Flow::Close(..) = flow {
                break flow;
            }
        };
        if let Flow::Close(code, reason) = flow {
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code,
                    reason: Utf8Bytes::from_static(reason),
                })))
                .await;
        }
    }

    async fn send(&self, socket: &mut WebSocket, message: &ServerMessage) -> Flow {
        let frame = if self.binary {
            Message::Binary(message.encode_to_vec().into())
        } else {
            Message::Text(
                serde_json::to_string(message)
                    .expect("protobuf messages always serialize")
                    .into(),
            )
        };
        match socket.send(frame).await {
            Ok(()) => Flow::Continue,
            Err(_) => Flow::Close(1011, "send failed"),
        }
    }

    async fn refuse(
        &self,
        socket: &mut WebSocket,
        code: ErrorCode,
        close: u16,
        reason: &'static str,
    ) -> Flow {
        let _ = self.send(socket, &error(code, reason, "")).await;
        Flow::Close(close, reason)
    }

    async fn heartbeat(&self, socket: &mut WebSocket) -> Flow {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let message = ServerMessage {
            payload: Some(server_message::Payload::Heartbeat(Heartbeat {
                server_time: Some(pbjson_types::Timestamp {
                    seconds: i64::try_from(now.as_secs()).unwrap_or(i64::MAX),
                    nanos: i32::try_from(now.subsec_nanos()).unwrap_or(0),
                }),
            })),
        };
        self.send(socket, &message).await
    }

    fn follows(&self, match_id: &str) -> bool {
        self.subscription
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.contains(match_id))
    }

    /// Sends `first` and every frame already waiting behind it with one flush: one write to
    /// the socket for a burst (a goal is a suspension, a snapshot and a reopening within a
    /// millisecond) instead of one per frame. Nothing waits for more frames to come.
    async fn forward_batch(
        &mut self,
        socket: &mut WebSocket,
        first: Arc<Frames>,
        frames: &mut broadcast::Receiver<Arc<Frames>>,
    ) -> Flow {
        let mut batch = vec![first];
        while batch.len() < MAX_BATCH {
            match frames.try_recv() {
                Ok(frame) => batch.push(frame),
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    return self
                        .refuse(
                            socket,
                            ErrorCode::SlowConsumer,
                            CLOSE_SLOW_CONSUMER,
                            "slow consumer",
                        )
                        .await;
                }
                Err(_) => break,
            }
        }
        let mut queued: Vec<&Frames> = Vec::with_capacity(batch.len());
        for frame in &batch {
            if !self.follows(&frame.match_id) {
                continue;
            }
            match self.sent.get(frame.match_id.as_ref()) {
                // A match first seen in follow-all mode starts with a fresh snapshot (sent
                // after what is queued so far, so the order on the socket is kept).
                None => {
                    if let Flow::Close(code, reason) = self.flush(socket, &mut queued).await {
                        return Flow::Close(code, reason);
                    }
                    if let Flow::Close(code, reason) = self.snapshot(socket, &frame.match_id).await
                    {
                        return Flow::Close(code, reason);
                    }
                    continue;
                }
                Some(last) if frame.sequence <= *last => continue,
                Some(_) => {}
            }
            self.sent.insert(frame.match_id.to_string(), frame.sequence);
            let message = if self.binary {
                Message::Binary(frame.binary.clone())
            } else {
                Message::Text(frame.json.clone())
            };
            if socket.feed(message).await.is_err() {
                return Flow::Close(1011, "send failed");
            }
            queued.push(frame);
        }
        self.flush(socket, &mut queued).await
    }

    /// Flushes what was fed and records each frame as written (the end of event-to-frame,
    /// ADR 0011, item 11).
    async fn flush(&self, socket: &mut WebSocket, queued: &mut Vec<&Frames>) -> Flow {
        if queued.is_empty() {
            return Flow::Continue;
        }
        if socket.flush().await.is_err() {
            return Flow::Close(1011, "send failed");
        }
        let sent = now_ns();
        let format = if self.binary {
            Format::Binary
        } else {
            Format::Json
        };
        for frame in queued.drain(..) {
            if let Some(encoded) = frame.encoded_ns {
                self.state.latency.stage(Stage::Fanout, sent - encoded);
            }
            let starts = Starts {
                created_ns: frame.source_created_ns,
                published_ns: frame.published_ns,
                received_ns: frame.received_ns,
            };
            if starts.any() {
                self.state.latency.record(format, frame.kind, starts, sent);
            }
        }
        Flow::Continue
    }

    /// Sends the current snapshot of a match (or UNKNOWN_MATCH) and records its sequence.
    async fn snapshot(&mut self, socket: &mut WebSocket, match_id: &str) -> Flow {
        // Only the copy happens under the lock: the feed thread waits for it to apply updates,
        // so pricing it for this client's profile is done after.
        let copied = {
            let book = self.state.books.live.read().expect("book lock");
            book.get(match_id).filter(|m| m.valid).map(|m| {
                let selections: Vec<_> = m.selections.values().cloned().collect();
                (m.sequence, m.state, selections)
            })
        };
        let snapshot = copied.map(|(sequence, state, selections)| {
            self.profile
                .snapshot(match_id, sequence, state, &selections)
        });
        let Some(snapshot) = snapshot else {
            return self
                .send(
                    socket,
                    &error(ErrorCode::UnknownMatch, "unknown or not served", match_id),
                )
                .await;
        };
        self.sent.insert(match_id.to_owned(), snapshot.sequence);
        let message = ServerMessage {
            payload: Some(server_message::Payload::Snapshot(snapshot)),
        };
        self.send(socket, &message).await
    }

    async fn handle(&mut self, socket: &mut WebSocket, raw: &[u8]) -> Flow {
        let parsed = if self.binary {
            ClientMessage::decode(raw).ok()
        } else {
            serde_json::from_slice::<ClientMessage>(raw).ok()
        };
        match parsed.and_then(|m| m.payload) {
            Some(client_message::Payload::Subscribe(subscribe)) => {
                let wanted: HashSet<String> = subscribe.match_ids.into_iter().collect();
                let targets: Vec<String> = if wanted.is_empty() {
                    self.live_matches()
                } else {
                    wanted.iter().cloned().collect()
                };
                self.subscription = Some(wanted);
                self.sent.clear();
                for match_id in targets {
                    if let Flow::Close(code, reason) = self.snapshot(socket, &match_id).await {
                        return Flow::Close(code, reason);
                    }
                }
                Flow::Continue
            }
            Some(client_message::Payload::SnapshotRequest(request)) => {
                self.snapshot(socket, &request.match_id).await
            }
            None => {
                self.send(
                    socket,
                    &error(ErrorCode::BadRequest, "unreadable message", ""),
                )
                .await
            }
        }
    }

    /// Live matches (by their fixtures) that have a valid book.
    fn live_matches(&self) -> Vec<String> {
        let live: Vec<String> = self
            .state
            .books
            .fixtures
            .read()
            .expect("fixtures lock")
            .list(Some(FixtureStatus::Live))
            .into_iter()
            .map(|f| f.match_id)
            .collect();
        let book = self.state.books.live.read().expect("book lock");
        live.into_iter()
            .filter(|id| book.get(id).is_some_and(|m| m.valid))
            .collect()
    }
}

fn error(code: ErrorCode, message: &str, match_id: &str) -> ServerMessage {
    ServerMessage {
        payload: Some(server_message::Payload::Error(WsError {
            code: code as i32,
            message: message.to_owned(),
            match_id: match_id.to_owned(),
        })),
    }
}
