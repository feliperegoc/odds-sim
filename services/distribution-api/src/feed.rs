//! Keeps the in-memory books current (ADR 0011, item 3): one thread reads `prices.updates`,
//! `markets.control` and `match.events` from every partition, without a consumer group.
//! `match.events` only feeds the fixtures (teams, score, clock), read from
//! `fixtures_lookback` before now.
//!
//! Start-up without gaps:
//! 1. assign both topics at the offsets of `now - lookback` (positions are fixed, so nothing
//!    published from then on can be missed while Valkey loads);
//! 2. load every `odds:book:` hash from Valkey into the book and report ready;
//! 3. apply the messages in order (the book discards what Valkey already held);
//! 4. after `lookback`, look at Valkey once more and reconcile.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use odds_book::format::{KEY_PREFIX, StoredBook, last_write_ns};
use odds_book::live::{LiveBook, LiveMatch, PriceOutcome, StateOutcome};
use odds_proto::v1::{MarketStatus, MarketStatusReason, MatchEvent, PriceUpdate};
use pbjson_types::Timestamp;
use prost::Message as _;
use rdkafka::config::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use rdkafka::message::Message;
use rdkafka::{Offset, TopicPartitionList};
use redis::Commands as _;
use tokio::sync::broadcast;

use crate::config::ApiConfig;
use crate::fixtures::FixtureBook;

/// `MarketStatus.origin` of the pricing engine's commands.
pub const ENGINE_ORIGIN: &str = "pricing-engine";
use crate::hub::{BookEvent, BookEventKind};

/// Shared between the feed thread and HTTP.
#[derive(Debug, Default)]
pub struct FeedStatus {
    /// Valkey was loaded: the book can be served.
    pub ready: AtomicBool,
    /// The second look at Valkey was done.
    pub reconciled: AtomicBool,
    pub loaded_matches: AtomicU64,
    pub bad_books: AtomicU64,
    /// Books in Valkey not written for longer than the idle time: finished matches, skipped.
    pub idle_books: AtomicU64,
    pub messages: AtomicU64,
    pub decode_errors: AtomicU64,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn partitions_of(consumer: &BaseConsumer, topic: &str) -> anyhow::Result<Vec<i32>> {
    let metadata = consumer
        .fetch_metadata(Some(topic), Duration::from_secs(10))
        .context("fetching metadata")?;
    let found = metadata
        .topics()
        .iter()
        .find(|t| t.name() == topic)
        .filter(|t| !t.partitions().is_empty())
        .with_context(|| format!("topic {topic} does not exist (run make up)"))?;
    Ok(found.partitions().iter().map(|p| p.id()).collect())
}

/// Assigns every partition of each topic at the first offset written at or after its time
/// (the end of the partition when nothing was written since).
fn assign_since(consumer: &BaseConsumer, topics: &[(&str, i64)]) -> anyhow::Result<()> {
    let mut wanted = TopicPartitionList::new();
    for &(topic, since_ms) in topics {
        for partition in partitions_of(consumer, topic)? {
            wanted.add_partition_offset(topic, partition, Offset::Offset(since_ms))?;
        }
    }
    let found = consumer
        .offsets_for_times(wanted, Duration::from_secs(10))
        .context("looking up offsets by time")?;
    let mut list = TopicPartitionList::new();
    for element in found.elements() {
        let offset = match element.offset() {
            Offset::Offset(o) => Offset::Offset(o),
            _ => Offset::End,
        };
        list.add_partition_offset(element.topic(), element.partition(), offset)?;
    }
    consumer.assign(&list)?;
    Ok(())
}

/// Books read from Valkey per round trip.
const VALKEY_BATCH: usize = 500;
/// Books reconciled per turn of the feed loop, so prices keep flowing in between.
const RECONCILE_CHUNK: usize = 256;

/// Every match stored in Valkey and written within `idle_ns` of `now_ns`, with the time of its
/// last write (read back from the time left on the key; 0 if unknown). Books of matches idle
/// for longer (finished ones, kept by Valkey for a day) are skipped and counted, like hashes
/// that do not follow the layout.
pub fn read_valkey(
    url: &str,
    status: &FeedStatus,
    now_ns: i64,
    idle_ns: i64,
) -> anyhow::Result<Vec<(StoredBook, i64)>> {
    let client = redis::Client::open(url).context("valkey url")?;
    let mut connection = client.get_connection().context("connecting to valkey")?;
    let keys: Vec<String> = connection
        .scan_match::<_, String>(format!("{KEY_PREFIX}*"))?
        .filter_map(Result::ok)
        .collect();
    let mut books = Vec::with_capacity(keys.len());
    // Pipelined: one round trip per batch instead of two per book.
    for batch in keys.chunks(VALKEY_BATCH) {
        let mut pipe = redis::pipe();
        for key in batch {
            pipe.hgetall(key).pttl(key);
        }
        let replies: Vec<redis::Value> = pipe.query(&mut connection)?;
        let mut replies = replies.into_iter();
        for key in batch {
            let (Some(hash), Some(ttl)) = (replies.next(), replies.next()) else {
                break;
            };
            let fields: std::collections::HashMap<String, String> = redis::from_redis_value(hash)?;
            let pttl: i64 = redis::from_redis_value(ttl)?;
            let written = last_write_ns(now_ns, pttl).unwrap_or(0);
            if written > 0 && now_ns.saturating_sub(written) >= idle_ns {
                status.idle_books.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let match_id = key.trim_start_matches(KEY_PREFIX);
            match StoredBook::decode(match_id, &fields) {
                Ok(book) => books.push((book, written)),
                Err(error) => {
                    status.bad_books.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(%key, %error, "skipping malformed book");
                }
            }
        }
    }
    Ok(books)
}

/// Books the feed thread keeps current, and the stream of their changes for the clients.
#[derive(Clone)]
pub struct Books {
    pub live: Arc<RwLock<LiveBook>>,
    pub fixtures: Arc<RwLock<FixtureBook>>,
    pub events: broadcast::Sender<Arc<BookEvent>>,
}

impl Books {
    /// `capacity`: book events buffered for the profile workers.
    pub fn new(capacity: usize) -> Self {
        Self {
            live: Arc::default(),
            fixtures: Arc::default(),
            events: broadcast::channel(capacity.max(1)).0,
        }
    }

    fn publish(&self, mut event: BookEvent) {
        event.queued_ns = Some(now_ns());
        // No receiver yet (no client connected) is fine: the book itself is the state.
        let _ = self.events.send(Arc::new(event));
    }
}

fn snapshot_kind(live: &LiveMatch) -> BookEventKind {
    BookEventKind::Snapshot {
        state: live.state,
        selections: live.selections.values().cloned().collect(),
    }
}

/// The book event of a price update, built under the write lock so it matches its sequence.
fn price_event(
    book: &LiveBook,
    update: &PriceUpdate,
    outcome: PriceOutcome,
    received_ns: i64,
) -> Option<BookEvent> {
    let live = book.get(&update.match_id)?;
    let (sequence, kind) = match outcome {
        PriceOutcome::Snapshot { sequence } => (sequence, snapshot_kind(live)),
        PriceOutcome::Delta { sequence, changed } => (
            sequence,
            BookEventKind::Delta {
                state: live.state,
                markets: live.markets_of(&changed),
            },
        ),
        PriceOutcome::State { sequence } => {
            let change = update.state_change.as_ref()?;
            (
                sequence,
                BookEventKind::State {
                    state: change.state,
                    reason: change.reason,
                    changed_at: change.changed_at,
                },
            )
        }
        PriceOutcome::Stale | PriceOutcome::Gap | PriceOutcome::Ignored => return None,
    };
    Some(BookEvent {
        match_id: update.match_id.clone(),
        sequence,
        kind,
        source_event_id: update.source_event_id.clone(),
        source_event_created_at: update.source_event_created_at,
        published_at: update.published_at,
        received_ns: Some(received_ns),
        queued_ns: None,
    })
}

fn state_event(
    match_id: &str,
    sequence: u64,
    state: i32,
    reason: i32,
    at: Option<Timestamp>,
) -> BookEvent {
    BookEvent {
        match_id: match_id.to_owned(),
        sequence,
        kind: BookEventKind::State {
            state,
            reason,
            changed_at: at,
        },
        source_event_id: String::new(),
        source_event_created_at: None,
        published_at: None,
        received_ns: None,
        queued_ns: None,
    }
}

fn timestamp(ns: i64) -> Timestamp {
    Timestamp {
        seconds: ns.div_euclid(1_000_000_000),
        nanos: i32::try_from(ns.rem_euclid(1_000_000_000)).unwrap_or(0),
    }
}

pub fn run(
    config: &ApiConfig,
    books: &Books,
    status: &Arc<FeedStatus>,
    stop: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let book = &books.live;
    let consumer: BaseConsumer = ClientConfig::new()
        .set("bootstrap.servers", &config.brokers)
        .set("group.id", "distribution-api")
        .set("enable.auto.commit", "false")
        .set("fetch.wait.max.ms", config.fetch_wait_max_ms.to_string())
        .set("fetch.min.bytes", "1")
        .set(
            "socket.nagle.disable",
            config.socket_nagle_disable.to_string(),
        )
        .create()
        .context("creating consumer")?;
    let lookback = i64::try_from(config.lookback_ms).unwrap_or(10_000);
    let fixtures_lookback = i64::try_from(config.fixtures_lookback_ms).unwrap_or(10_800_000);
    let now = now_ms();
    assign_since(
        &consumer,
        &[
            (&config.prices_topic, now - lookback),
            (&config.control_topic, now - lookback),
            (&config.events_topic, now - fixtures_lookback),
        ],
    )?;

    let idle_ns = fixtures_lookback.saturating_mul(1_000_000);
    let stored = read_valkey(&config.valkey_url, status, now_ns(), idle_ns)?;
    {
        let mut book = book.write().expect("book lock");
        for (match_book, written) in stored {
            book.load_at(match_book, written);
        }
        status
            .loaded_matches
            .store(book.len() as u64, Ordering::Relaxed);
    }
    status.ready.store(true, Ordering::Release);
    tracing::info!(
        matches = status.loaded_matches.load(Ordering::Relaxed),
        "book loaded from valkey"
    );
    // The second look at Valkey (step 4) is read off this thread, which must keep applying
    // prices, and applied in short chunks between them.
    let (reconcile_tx, reconcile_rx) = std::sync::mpsc::channel::<Vec<StoredBook>>();
    {
        let (url, status) = (config.valkey_url.clone(), Arc::clone(status));
        let wait = Duration::from_millis(config.lookback_ms);
        std::thread::Builder::new()
            .name("valkey-reconcile".into())
            .spawn(move || {
                std::thread::sleep(wait);
                loop {
                    match read_valkey(&url, &status, now_ns(), idle_ns) {
                        Ok(stored) => {
                            let stored = stored.into_iter().map(|(book, _)| book).collect();
                            let _ = reconcile_tx.send(stored);
                            return;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "second look at valkey failed; retrying");
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    }
                }
            })
            .context("starting the valkey reconcile thread")?;
    }
    let mut reconciling: std::collections::VecDeque<StoredBook> = std::collections::VecDeque::new();
    let mut reconcile_total = 0usize;
    let mut reconcile_received = false;
    let mut last_eviction = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        if let Some(polled) = consumer.poll(Duration::from_millis(100)) {
            match polled {
                Ok(message) => apply(config, books, status, &message),
                Err(error) => tracing::warn!(%error, "consume error"),
            }
        }
        if !status.reconciled.load(Ordering::Relaxed) {
            if reconciling.is_empty()
                && let Ok(stored) = reconcile_rx.try_recv()
            {
                reconcile_total = stored.len();
                reconciling = stored.into();
                reconcile_received = true;
            }
            for _ in 0..RECONCILE_CHUNK.min(reconciling.len()) {
                if let Some(match_book) = reconciling.pop_front() {
                    reconcile_one(books, &match_book);
                }
            }
            if reconcile_received && reconciling.is_empty() {
                status.reconciled.store(true, Ordering::Relaxed);
                tracing::info!(matches = reconcile_total, "reconciled with valkey");
            }
        }
        if last_eviction.elapsed() >= Duration::from_secs(60) {
            let ttl = fixtures_lookback.saturating_mul(1_000_000);
            let evicted = books
                .fixtures
                .write()
                .expect("fixtures lock")
                .evict_idle(now_ns(), ttl);
            if evicted > 0 {
                tracing::info!(evicted, "dropped idle fixtures");
            }
            // Books too, with the same idle time: memory holds the matches of the last hours.
            let dropped = books
                .live
                .write()
                .expect("book lock")
                .evict_idle(now_ns(), ttl);
            if dropped > 0 {
                tracing::info!(dropped, "dropped idle books");
            }
            last_eviction = Instant::now();
        }
    }
    Ok(())
}

/// The second look at one match: the book takes Valkey's if it is ahead (ADR 0011, 3).
fn reconcile_one(books: &Books, match_book: &StoredBook) {
    let mut book = books.live.write().expect("book lock");
    let (prices, state) = book.reconcile(match_book);
    if let Some(PriceOutcome::Snapshot { sequence }) = prices
        && let Some(live) = book.get(&match_book.match_id)
    {
        books.publish(BookEvent {
            match_id: match_book.match_id.clone(),
            sequence,
            kind: snapshot_kind(live),
            source_event_id: String::new(),
            source_event_created_at: None,
            published_at: None,
            received_ns: None,
            queued_ns: None,
        });
    }
    if let StateOutcome::Changed { sequence } = state {
        books.publish(state_event(
            &match_book.match_id,
            sequence,
            match_book.state,
            MarketStatusReason::Unspecified as i32,
            Some(timestamp(match_book.state_at_ns)),
        ));
    }
}

fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

fn apply(
    config: &ApiConfig,
    books: &Books,
    status: &FeedStatus,
    message: &rdkafka::message::BorrowedMessage<'_>,
) {
    status.messages.fetch_add(1, Ordering::Relaxed);
    let payload = message.payload().unwrap_or_default();
    let topic = message.topic();
    if topic == config.prices_topic {
        let received_ns = now_ns();
        match PriceUpdate::decode(payload) {
            Ok(update) => {
                let event = {
                    let mut book = books.live.write().expect("book lock");
                    let outcome = book.apply_price(&update);
                    price_event(&book, &update, outcome, received_ns)
                };
                if let Some(event) = event {
                    books.publish(event);
                }
            }
            Err(_) => {
                status.decode_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    } else if topic == config.control_topic {
        match MarketStatus::decode(payload) {
            // The engine's own states come in order inside prices.updates (ADR 0011, 3b);
            // here only commands from other origins (traders) apply.
            Ok(command) if command.origin == ENGINE_ORIGIN => {}
            Ok(command) => {
                let outcome = books
                    .live
                    .write()
                    .expect("book lock")
                    .apply_status(&command);
                if let StateOutcome::Changed { sequence } = outcome {
                    books.publish(state_event(
                        &command.match_id,
                        sequence,
                        command.state,
                        command.reason,
                        command.changed_at,
                    ));
                }
            }
            Err(_) => {
                status.decode_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    } else if topic == config.events_topic {
        match MatchEvent::decode(payload) {
            Ok(event) => {
                books
                    .fixtures
                    .write()
                    .expect("fixtures lock")
                    .apply(&event, now_ns());
            }
            Err(_) => {
                status.decode_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
