//! Off the critical path: the current book to Valkey, history to ClickHouse in batches.
//!
//! The pricing thread hands updates over with `try_send` on a bounded channel: when the
//! channel is full the update is dropped and counted, never waited for. The Valkey task keeps
//! its own copy of every book (`valkey_book`), so a dropped update shows up as `_valid = 0`
//! instead of a silently stale book.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use odds_proto::Timestamp;
use odds_proto::v1::{MarketStatus, MarketType, PriceUpdate};
use time::OffsetDateTime;
use time::macros::format_description;
use tokio::sync::mpsc;

use crate::config::EngineConfig;
use crate::valkey_book::{BookCache, MatchWrite};

/// A Valkey key lives this long after its last write (the API reads the last write back from
/// the time left on the key).
const BOOK_KEY_TTL_S: i64 = odds_book::format::KEY_TTL_S;

#[derive(Debug, Default)]
pub struct SinkCounters {
    pub dropped: AtomicU64,
    pub valkey_writes: AtomicU64,
    pub valkey_errors: AtomicU64,
    pub history_rows: AtomicU64,
    pub history_errors: AtomicU64,
}

/// What the Valkey task receives.
#[derive(Debug)]
pub enum BookItem {
    Price(Arc<PriceUpdate>),
    Status(Arc<MarketStatus>),
}

#[derive(Clone)]
pub struct SinkHandle {
    valkey: mpsc::Sender<BookItem>,
    history: mpsc::Sender<Arc<PriceUpdate>>,
    pub counters: Arc<SinkCounters>,
}

impl SinkHandle {
    /// Never blocks: a full queue drops the update and counts it.
    pub fn offer(&self, update: Arc<PriceUpdate>) {
        if self
            .valkey
            .try_send(BookItem::Price(Arc::clone(&update)))
            .is_err()
        {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
        if self.history.try_send(update).is_err() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Never blocks: a market state command for the book in Valkey.
    pub fn offer_status(&self, status: Arc<MarketStatus>) {
        if self.valkey.try_send(BookItem::Status(status)).is_err() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn market_name(value: i32) -> &'static str {
    MarketType::try_from(value)
        .map_or("MARKET_TYPE_UNSPECIFIED", |m| m.as_str_name())
        .trim_start_matches("MARKET_TYPE_")
}

fn datetime(ts: Option<&Timestamp>) -> String {
    let format =
        format_description!("[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:6]");
    ts.and_then(|t| {
        OffsetDateTime::from_unix_timestamp_nanos(
            i128::from(t.seconds) * 1_000_000_000 + i128::from(t.nanos),
        )
        .ok()
    })
    .and_then(|dt| dt.format(&format).ok())
    .unwrap_or_else(|| "1970-01-01 00:00:00.000000".into())
}

/// One JSONEachRow line per selection for `odds.odds_history`.
pub fn history_rows(update: &PriceUpdate) -> Vec<String> {
    update
        .prices
        .iter()
        .filter_map(|p| {
            let market = p.market.as_ref()?;
            Some(
                serde_json::json!({
                    "match_id": update.match_id,
                    "sequence": update.sequence,
                    "market_type": market_name(market.market_type),
                    "line": market.line,
                    "player_id": market.player_id,
                    "selection_id": p.selection_id,
                    "probability": p.probability,
                    "odds": p.odds,
                    "market_state": if p.withdrawn { "WITHDRAWN" } else { "OPEN" },
                    "is_snapshot": update.is_snapshot,
                    "source_event_id": update.source_event_id,
                    "source_event_at": datetime(update.source_event_created_at.as_ref()),
                    "published_at": datetime(update.published_at.as_ref()),
                })
                .to_string(),
            )
        })
        .collect()
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

pub fn spawn(config: &EngineConfig) -> SinkHandle {
    let counters = Arc::new(SinkCounters::default());
    let (valkey_tx, valkey_rx) = mpsc::channel(config.sink_queue);
    let (history_tx, history_rx) = mpsc::channel(config.sink_queue);
    let idle_ttl_ns = i64::try_from(config.idle_match_ttl_s)
        .unwrap_or(i64::MAX / 1_000_000_000)
        .saturating_mul(1_000_000_000);
    tokio::spawn(valkey_writer(
        config.valkey_url.clone(),
        idle_ttl_ns,
        valkey_rx,
        Arc::clone(&counters),
    ));
    tokio::spawn(history_writer(
        config.clone(),
        history_rx,
        Arc::clone(&counters),
    ));
    SinkHandle {
        valkey: valkey_tx,
        history: history_tx,
        counters,
    }
}

fn wall_ns() -> i64 {
    let now = OffsetDateTime::now_utc().unix_timestamp_nanos();
    i64::try_from(now).unwrap_or(i64::MAX)
}

fn apply(cache: &mut BookCache, item: &BookItem, now_ns: i64) {
    match item {
        BookItem::Price(update) => cache.apply_price(update, now_ns),
        BookItem::Status(status) => cache.apply_status(status, now_ns),
    }
}

async fn write_books(
    conn: &mut redis::aio::MultiplexedConnection,
    writes: &[MatchWrite],
) -> redis::RedisResult<()> {
    let mut pipe = redis::pipe();
    for write in writes {
        // One MULTI/EXEC per match: readers never see a half-written book.
        pipe.cmd("MULTI").ignore();
        if write.replace {
            pipe.del(&write.key).ignore();
        }
        pipe.hset_multiple(&write.key, &write.fields).ignore();
        pipe.expire(&write.key, BOOK_KEY_TTL_S).ignore();
        pipe.cmd("EXEC").ignore();
    }
    pipe.query_async::<()>(conn).await
}

async fn valkey_writer(
    url: String,
    idle_ttl_ns: i64,
    mut rx: mpsc::Receiver<BookItem>,
    counters: Arc<SinkCounters>,
) {
    let client = match redis::Client::open(url) {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "valkey url invalid; current prices will not be stored");
            return;
        }
    };
    let mut cache = BookCache::default();
    let mut conn: Option<redis::aio::MultiplexedConnection> = None;
    let mut last_eviction_ns = wall_ns();
    while let Some(item) = rx.recv().await {
        let now = wall_ns();
        apply(&mut cache, &item, now);
        // Drain whatever queued up meanwhile: one round trip for the whole batch.
        while let Ok(item) = rx.try_recv() {
            apply(&mut cache, &item, now);
        }
        if now - last_eviction_ns > 60_000_000_000 {
            cache.evict_idle(now, idle_ttl_ns);
            last_eviction_ns = now;
        }
        if conn.is_none() {
            conn = client.get_multiplexed_async_connection().await.ok();
        }
        let writes = cache.take_writes();
        if writes.is_empty() {
            continue;
        }
        let Some(c) = conn.as_mut() else {
            counters.valkey_errors.fetch_add(1, Ordering::Relaxed);
            cache.mark_all_for_rewrite();
            continue;
        };
        match write_books(c, &writes).await {
            Ok(()) => {
                counters
                    .valkey_writes
                    .fetch_add(writes.len() as u64, Ordering::Relaxed);
                cache.forget_finished();
            }
            Err(error) => {
                counters.valkey_errors.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(%error, "valkey write failed; every book will be rewritten");
                cache.mark_all_for_rewrite();
                conn = None;
            }
        }
    }
}

async fn history_writer(
    config: EngineConfig,
    mut rx: mpsc::Receiver<Arc<PriceUpdate>>,
    counters: Arc<SinkCounters>,
) {
    let client = reqwest::Client::new();
    let url = format!(
        "{}/?query=INSERT%20INTO%20odds.odds_history%20FORMAT%20JSONEachRow",
        config.clickhouse_url
    );
    let mut buffer: Vec<String> = Vec::with_capacity(config.history_batch_rows);
    let mut ticker = tokio::time::interval(Duration::from_millis(config.history_flush_ms));
    loop {
        tokio::select! {
            received = rx.recv() => match received {
                Some(update) => {
                    if is_uuid(&update.match_id) {
                        buffer.extend(history_rows(&update));
                    }
                    if buffer.len() >= config.history_batch_rows {
                        flush(&client, &url, &config, &mut buffer, &counters).await;
                    }
                }
                None => {
                    flush(&client, &url, &config, &mut buffer, &counters).await;
                    return;
                }
            },
            _ = ticker.tick() => flush(&client, &url, &config, &mut buffer, &counters).await,
        }
    }
}

async fn flush(
    client: &reqwest::Client,
    url: &str,
    config: &EngineConfig,
    buffer: &mut Vec<String>,
    counters: &SinkCounters,
) {
    if buffer.is_empty() {
        return;
    }
    let rows = buffer.len() as u64;
    let body = std::mem::take(buffer).join("\n");
    let result = client
        .post(url)
        .header("X-ClickHouse-User", &config.clickhouse_user)
        .header("X-ClickHouse-Key", &config.clickhouse_password)
        .body(body)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    match result {
        Ok(_) => {
            counters.history_rows.fetch_add(rows, Ordering::Relaxed);
        }
        Err(error) => {
            counters.history_errors.fetch_add(rows, Ordering::Relaxed);
            tracing::warn!(%error, rows, "clickhouse insert failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use odds_proto::v1::{MarketKey, SelectionPrice};

    #[test]
    fn history_row_matches_the_clickhouse_columns() {
        let update = PriceUpdate {
            match_id: "0b9f3a8e-2f61-4a51-8f6a-9c3d1e5b7a24".into(),
            sequence: 3,
            is_snapshot: false,
            prices: vec![SelectionPrice {
                market: Some(MarketKey {
                    match_id: String::new(),
                    market_type: MarketType::TotalGoals as i32,
                    line: 2.5,
                    player_id: String::new(),
                }),
                selection_id: "OVER".into(),
                probability: 0.55,
                odds: 1.72,
                state: 1,
                withdrawn: false,
            }],
            source_event_id: "e".into(),
            source_event_created_at: Some(Timestamp {
                seconds: 1_765_370_000,
                nanos: 123_456_000,
            }),
            published_at: None,
            state_change: None,
        };
        let row: serde_json::Value = serde_json::from_str(&history_rows(&update)[0]).unwrap();
        assert_eq!(row["market_type"], "TOTAL_GOALS");
        assert_eq!(row["source_event_at"], "2025-12-10 12:33:20.123456");
        assert_eq!(row["market_state"], "OPEN");
    }

    #[test]
    fn uuid_check() {
        assert!(is_uuid("0b9f3a8e-2f61-4a51-8f6a-9c3d1e5b7a24"));
        assert!(!is_uuid("m-1"));
    }
}
