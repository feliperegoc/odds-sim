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
use odds_book::format::{KEY_PREFIX, StoredBook};
use odds_book::live::LiveBook;
use odds_proto::v1::{MarketStatus, MatchEvent, PriceUpdate};
use prost::Message as _;
use rdkafka::config::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use rdkafka::message::Message;
use rdkafka::{Offset, TopicPartitionList};
use redis::Commands as _;

use crate::config::ApiConfig;
use crate::fixtures::FixtureBook;

/// Shared between the feed thread and HTTP.
#[derive(Debug, Default)]
pub struct FeedStatus {
    /// Valkey was loaded: the book can be served.
    pub ready: AtomicBool,
    /// The second look at Valkey was done.
    pub reconciled: AtomicBool,
    pub loaded_matches: AtomicU64,
    pub bad_books: AtomicU64,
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

/// Every match stored in Valkey. A hash that does not follow the layout is skipped and counted.
pub fn read_valkey(url: &str, status: &FeedStatus) -> anyhow::Result<Vec<StoredBook>> {
    let client = redis::Client::open(url).context("valkey url")?;
    let mut connection = client.get_connection().context("connecting to valkey")?;
    let keys: Vec<String> = connection
        .scan_match::<_, String>(format!("{KEY_PREFIX}*"))?
        .filter_map(Result::ok)
        .collect();
    let mut books = Vec::with_capacity(keys.len());
    for key in keys {
        let fields: std::collections::HashMap<String, String> = connection.hgetall(&key)?;
        let match_id = key.trim_start_matches(KEY_PREFIX);
        match StoredBook::decode(match_id, &fields) {
            Ok(book) => books.push(book),
            Err(error) => {
                status.bad_books.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(%key, %error, "skipping malformed book");
            }
        }
    }
    Ok(books)
}

/// Books the feed thread keeps current.
#[derive(Clone, Default)]
pub struct Books {
    pub live: Arc<RwLock<LiveBook>>,
    pub fixtures: Arc<RwLock<FixtureBook>>,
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

    let stored = read_valkey(&config.valkey_url, status)?;
    {
        let mut book = book.write().expect("book lock");
        for match_book in stored {
            book.load(match_book);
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
    let reconcile_at = Instant::now() + Duration::from_millis(config.lookback_ms);
    let mut last_eviction = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        if let Some(polled) = consumer.poll(Duration::from_millis(100)) {
            match polled {
                Ok(message) => apply(config, books, status, &message),
                Err(error) => tracing::warn!(%error, "consume error"),
            }
        }
        if !status.reconciled.load(Ordering::Relaxed) && Instant::now() >= reconcile_at {
            match read_valkey(&config.valkey_url, status) {
                Ok(stored) => {
                    let mut book = book.write().expect("book lock");
                    for match_book in &stored {
                        book.reconcile(match_book);
                    }
                    status.reconciled.store(true, Ordering::Relaxed);
                    tracing::info!(matches = stored.len(), "reconciled with valkey");
                }
                Err(error) => tracing::warn!(%error, "second look at valkey failed; retrying"),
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
            last_eviction = Instant::now();
        }
    }
    Ok(())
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
        match PriceUpdate::decode(payload) {
            Ok(update) => {
                books.live.write().expect("book lock").apply_price(&update);
            }
            Err(_) => {
                status.decode_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    } else if topic == config.control_topic {
        match MarketStatus::decode(payload) {
            Ok(command) => {
                books
                    .live
                    .write()
                    .expect("book lock")
                    .apply_status(&command);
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
