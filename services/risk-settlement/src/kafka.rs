//! Reads the state topics from `replay_s` ago, without a consumer group: the whole state is
//! rebuilt on every start, so nothing about it is committed (ADR 0012 item 2).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use odds_proto::v1::{MarketStatus, MatchEvent, PriceUpdate};
use prost::Message as _;
use rdkafka::consumer::{BaseConsumer, Consumer, StreamConsumer};
use rdkafka::message::Message;
use rdkafka::{ClientConfig, Offset, TopicPartitionList};
use tokio::sync::mpsc;

use crate::config::RiskConfig;
use crate::http::Shared;
use crate::store::{MatchRow, Store};

/// End offset of each state partition still to be read, by (topic, partition).
type Pending = HashMap<(String, i32), i64>;

fn state_topics(config: &RiskConfig) -> [String; 3] {
    [
        config.events_topic.clone(),
        config.control_topic.clone(),
        config.prices_topic.clone(),
    ]
}

fn client_config(config: &RiskConfig, group: &str) -> ClientConfig {
    let mut client = ClientConfig::new();
    client
        .set("bootstrap.servers", &config.brokers)
        .set("group.id", group)
        .set("enable.auto.commit", "false")
        .set("fetch.wait.max.ms", "10");
    client
}

/// Where each state partition starts (offsets `replay_s` ago) and where it ended at start.
fn plan_replay(config: &RiskConfig) -> anyhow::Result<(TopicPartitionList, Pending)> {
    let consumer: BaseConsumer = client_config(config, &format!("{}-replay", config.group_id))
        .create()
        .context("creating replay planner")?;
    let since_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64
        - i64::try_from(config.replay_s)? * 1000;
    let mut wanted = TopicPartitionList::new();
    let mut ends = HashMap::new();
    for topic in state_topics(config) {
        let metadata = consumer
            .fetch_metadata(Some(&topic), Duration::from_secs(10))
            .context("fetching metadata")?;
        let partitions = metadata
            .topics()
            .iter()
            .find(|t| t.name() == topic)
            .filter(|t| !t.partitions().is_empty())
            .with_context(|| format!("topic {topic} does not exist (run make up)"))?
            .partitions()
            .iter()
            .map(|p| p.id())
            .collect::<Vec<_>>();
        for partition in partitions {
            wanted.add_partition_offset(&topic, partition, Offset::Offset(since_ms))?;
            let (_, high) =
                consumer.fetch_watermarks(&topic, partition, Duration::from_secs(10))?;
            ends.insert((topic.clone(), partition), high);
        }
    }
    let starts = consumer
        .offsets_for_times(wanted, Duration::from_secs(10))
        .context("finding replay offsets")?;
    // A partition with nothing newer than the replay start answers End: already caught up.
    for element in starts.elements() {
        if matches!(element.offset(), Offset::End | Offset::Invalid) {
            ends.remove(&(element.topic().to_owned(), element.partition()));
        }
    }
    Ok((starts, ends))
}

/// Writes match rows in order, off the state loop.
pub fn spawn_row_writer(store: Arc<Store>) -> mpsc::UnboundedSender<MatchRow> {
    let (tx, mut rx) = mpsc::unbounded_channel::<MatchRow>();
    tokio::spawn(async move {
        while let Some(row) = rx.recv().await {
            if let Err(error) = store.upsert_match(&row).await {
                tracing::warn!(error = format!("{error:#}"), match_id = %row.match_id, "match row not written");
            }
        }
    });
    tx
}

pub async fn run(
    config: RiskConfig,
    shared: Arc<Shared>,
    rows: mpsc::UnboundedSender<MatchRow>,
) -> anyhow::Result<()> {
    let planner_config = config.clone();
    let (starts, mut pending) = tokio::task::spawn_blocking(move || plan_replay(&planner_config))
        .await
        .context("replay planner panicked")??;
    let consumer: StreamConsumer = client_config(&config, &format!("{}-state", config.group_id))
        .create()
        .context("creating state consumer")?;
    consumer
        .assign(&starts)
        .context("assigning state partitions")?;
    tracing::info!(
        partitions = starts.count(),
        behind = pending.len(),
        "replaying state topics"
    );
    if pending.is_empty() {
        shared.ready.store(true, Ordering::Relaxed);
    }
    let retain_ns = i64::try_from(config.retain_finished_s)? * 1_000_000_000;
    let mut eviction = tokio::time::interval(Duration::from_secs(10));
    loop {
        let message = tokio::select! {
            message = consumer.recv() => message.context("reading state topics")?,
            _ = eviction.tick() => {
                let now_ns = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos())?;
                let evicted = shared.book.lock().expect("book lock").evict(now_ns, retain_ns);
                shared.counters.evicted_matches.fetch_add(evicted as u64, Ordering::Relaxed);
                continue;
            }
        };
        let topic = message.topic();
        let payload = message.payload().unwrap_or_default();
        {
            let mut book = shared.book.lock().expect("book lock");
            if topic == config.events_topic {
                match MatchEvent::decode(payload) {
                    Ok(event) => {
                        if let Some(row) = book.on_event(&event) {
                            rows.send(row).ok();
                        }
                    }
                    Err(_) => {
                        shared
                            .counters
                            .decode_errors
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else if topic == config.control_topic {
                match MarketStatus::decode(payload) {
                    Ok(status) => book.on_status(&status),
                    Err(_) => {
                        shared
                            .counters
                            .decode_errors
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else if topic == config.prices_topic {
                match PriceUpdate::decode(payload) {
                    Ok(update) => book.on_price(&update),
                    Err(_) => {
                        shared
                            .counters
                            .decode_errors
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        shared
            .counters
            .state_messages
            .fetch_add(1, Ordering::Relaxed);
        if !pending.is_empty() {
            let key = (topic.to_owned(), message.partition());
            if pending
                .get(&key)
                .is_some_and(|high| message.offset() + 1 >= *high)
            {
                pending.remove(&key);
                if pending.is_empty() {
                    shared.ready.store(true, Ordering::Relaxed);
                    tracing::info!("state replay caught up");
                }
            }
        }
    }
}
