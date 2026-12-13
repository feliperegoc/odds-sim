//! The critical path: one thread consumes events, suspends, prices and publishes.
//!
//! Partitions are assigned directly (no consumer-group rebalances). At start the engine reads
//! the latest checkpoint of every partition from the compacted `engine.checkpoints` topic,
//! restores those matches and resumes `match.events` right after them; partitions without a
//! checkpoint start at the end. Market commands start at the end; model parameters at the
//! beginning of their compacted topic.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use odds_proto::v1::{
    EngineCheckpoint, MarketState, MarketStatus, MatchEvent, ModelParameters, PriceUpdate,
};
use prost::Message as _;
use rdkafka::config::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use rdkafka::message::{Headers, Message};
use rdkafka::producer::{BaseRecord, DeliveryResult, Producer, ProducerContext, ThreadedProducer};
use rdkafka::{ClientContext, Offset, TopicPartitionList};

use crate::config::EngineConfig;
use crate::engine::{Counters, ENGINE_ORIGIN, Engine, Outcome};
use crate::sinks::SinkHandle;
use crate::telemetry::{Delivery, Stages, Telemetry, now_ns};

pub const CREATED_AT_HEADER: &str = "x-created-at-ns";

/// What the HTTP endpoint shows about the pricing thread.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct EngineStatus {
    pub model_version: Option<String>,
    pub live_matches: usize,
    pub events: u64,
    pub updates: u64,
    pub quotes: u64,
    pub statuses: u64,
    pub suspensions: u64,
    pub held_while_suspended: u64,
    pub without_rates: u64,
    pub pricing_errors: u64,
    pub restored_matches: u64,
    pub checkpoints: u64,
    pub decode_errors: u64,
}

pub struct DeliveryContext {
    telemetry: Arc<Telemetry>,
}

impl ClientContext for DeliveryContext {}

impl ProducerContext for DeliveryContext {
    type DeliveryOpaque = Box<Stages>;

    fn delivery(&self, result: &DeliveryResult<'_>, stages: Self::DeliveryOpaque) {
        self.telemetry
            .record_delivery(&stages, now_ns(), result.is_ok());
    }
}

type EngineProducer = ThreadedProducer<DeliveryContext>;

fn created_at(message: &impl Message) -> Option<i64> {
    let headers = message.headers()?;
    headers
        .iter()
        .find(|h| h.key == CREATED_AT_HEADER)
        .and_then(|h| std::str::from_utf8(h.value?).ok()?.parse().ok())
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

/// Keeps, per events partition, the checkpoint that resumes furthest. Offsets only grow, so
/// this does not depend on the order the checkpoint topic's partitions are read in.
fn keep_newest(latest: &mut HashMap<i32, EngineCheckpoint>, checkpoint: EngineCheckpoint) {
    match latest.get(&checkpoint.partition) {
        Some(current) if current.next_offset > checkpoint.next_offset => {}
        _ => {
            latest.insert(checkpoint.partition, checkpoint);
        }
    }
}

/// Latest checkpoint per events partition, read to the end of the compacted topic.
fn read_checkpoints(config: &EngineConfig) -> anyhow::Result<HashMap<i32, EngineCheckpoint>> {
    let consumer: BaseConsumer = ClientConfig::new()
        .set("bootstrap.servers", &config.brokers)
        .set("group.id", "pricing-engine-restore")
        .set("enable.auto.commit", "false")
        .create()
        .context("creating checkpoint reader")?;
    let mut list = TopicPartitionList::new();
    let mut remaining = HashMap::new();
    for partition in partitions_of(&consumer, &config.checkpoint_topic)? {
        let (low, high) = consumer.fetch_watermarks(
            &config.checkpoint_topic,
            partition,
            Duration::from_secs(10),
        )?;
        if high > low {
            list.add_partition_offset(&config.checkpoint_topic, partition, Offset::Beginning)?;
            remaining.insert(partition, high);
        }
    }
    let mut latest = HashMap::new();
    if remaining.is_empty() {
        return Ok(latest);
    }
    consumer.assign(&list)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !remaining.is_empty() && std::time::Instant::now() < deadline {
        let Some(Ok(message)) = consumer.poll(Duration::from_millis(200)) else {
            continue;
        };
        if let Ok(checkpoint) = EngineCheckpoint::decode(message.payload().unwrap_or_default()) {
            keep_newest(&mut latest, checkpoint);
        }
        if remaining
            .get(&message.partition())
            .is_some_and(|high| message.offset() + 1 >= *high)
        {
            remaining.remove(&message.partition());
        }
    }
    anyhow::ensure!(
        remaining.is_empty(),
        "timed out reading {}",
        config.checkpoint_topic
    );
    Ok(latest)
}

fn assign(
    consumer: &BaseConsumer,
    config: &EngineConfig,
    resume: &HashMap<i32, i64>,
) -> anyhow::Result<Vec<i32>> {
    let mut list = TopicPartitionList::new();
    let events = partitions_of(consumer, &config.events_topic)?;
    for &partition in &events {
        let offset = resume
            .get(&partition)
            .map_or(Offset::End, |o| Offset::Offset(*o));
        list.add_partition_offset(&config.events_topic, partition, offset)?;
    }
    for partition in partitions_of(consumer, &config.control_topic)? {
        list.add_partition_offset(&config.control_topic, partition, Offset::End)?;
    }
    for partition in partitions_of(consumer, &config.params_topic)? {
        list.add_partition_offset(&config.params_topic, partition, Offset::Beginning)?;
    }
    consumer.assign(&list)?;
    Ok(events)
}

fn send(producer: &EngineProducer, topic: &str, key: &str, bytes: &[u8], stages: Stages) {
    let record = BaseRecord::with_opaque_to(topic, Box::new(stages))
        .key(key)
        .payload(bytes);
    if let Err((error, _)) = producer.send(record) {
        tracing::warn!(%error, topic, "produce failed");
    }
}

/// Per-message context for the producer callbacks.
#[derive(Clone, Copy)]
struct Received {
    created_ns: Option<i64>,
    consumed_ns: i64,
    decoded_ns: i64,
    suspended_ns: Option<i64>,
}

impl Received {
    fn stages(&self, kind: Delivery, priced_ns: i64, traced: bool) -> Stages {
        Stages {
            kind,
            created_ns: self.created_ns,
            consumed_ns: self.consumed_ns,
            decoded_ns: self.decoded_ns,
            priced_ns,
            enqueued_ns: now_ns(),
            suspended_ns: self.suspended_ns,
            reopened_ns: None,
            traced,
        }
    }
}

pub fn run(
    config: &EngineConfig,
    telemetry: &Arc<Telemetry>,
    sinks: &SinkHandle,
    status: &Arc<Mutex<EngineStatus>>,
    stop: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let mut engine = Engine::new(
        config.pricing(),
        config.min_odds_change,
        config.match_minutes,
        &config.model_name,
    );
    let checkpoints = read_checkpoints(config)?;
    let mut next_offsets: HashMap<i32, i64> = HashMap::new();
    for (partition, checkpoint) in &checkpoints {
        engine.restore(checkpoint, now_ns());
        next_offsets.insert(*partition, checkpoint.next_offset);
    }
    tracing::info!(
        partitions = checkpoints.len(),
        matches = engine.counters.restored_matches,
        "restored from checkpoints"
    );

    let consumer: BaseConsumer = ClientConfig::new()
        .set("bootstrap.servers", &config.brokers)
        .set("group.id", "pricing-engine")
        .set("enable.auto.commit", "false")
        .set("fetch.wait.max.ms", config.fetch_wait_max_ms.to_string())
        .set("fetch.min.bytes", "1")
        .set(
            "socket.nagle.disable",
            config.socket_nagle_disable.to_string(),
        )
        .create()
        .context("creating consumer")?;
    let event_partitions = assign(&consumer, config, &next_offsets)?;
    let producer: EngineProducer = ClientConfig::new()
        .set("bootstrap.servers", &config.brokers)
        .set("linger.ms", "0")
        .set(
            "socket.nagle.disable",
            config.socket_nagle_disable.to_string(),
        )
        .set("acks", "all")
        .set("enable.idempotence", "true")
        .create_with_context(DeliveryContext {
            telemetry: Arc::clone(telemetry),
        })
        .context("creating producer")?;

    let mut decode_errors = 0u64;
    let mut published = 0u64;
    let mut checkpoints_written = 0u64;
    let mut last_status = now_ns();
    // One partition per slot, in turn, and only if it changed: the pause on this thread is
    // a fraction of a full checkpoint and idle partitions cost nothing.
    let slots = i64::try_from(event_partitions.len().max(1)).unwrap_or(1);
    let checkpoint_slot =
        i64::try_from(config.checkpoint_interval_ms).unwrap_or(1_000) * 1_000_000 / slots;
    let idle_ttl = i64::try_from(config.idle_match_ttl_s).unwrap_or(10_800) * 1_000_000_000;
    let mut last_checkpoint = now_ns();
    let mut last_eviction = now_ns();
    let mut rotation = 0usize;

    while !stop.load(Ordering::Relaxed) {
        if let Some(polled) = consumer.poll(Duration::from_millis(100)) {
            match polled {
                Ok(message) => {
                    let received = Received {
                        created_ns: created_at(&message),
                        consumed_ns: now_ns(),
                        decoded_ns: 0,
                        suspended_ns: None,
                    };
                    let topic = message.topic().to_owned();
                    let payload = message.payload().unwrap_or_default();
                    let outcome = if topic == config.events_topic {
                        next_offsets.insert(message.partition(), message.offset() + 1);
                        match MatchEvent::decode(payload) {
                            Ok(event) => {
                                let mut received = Received {
                                    decoded_ns: now_ns(),
                                    ..received
                                };
                                let suspended_at = std::cell::Cell::new(None);
                                let out = engine.handle_event(
                                    &event,
                                    received.created_ns,
                                    message.partition(),
                                    now_ns,
                                    |s, u| {
                                        send_status(
                                            &producer, config, sinks, &s, u, received, true,
                                        );
                                        suspended_at.set(Some(now_ns()));
                                    },
                                );
                                received.suspended_ns = suspended_at.get();
                                Some((out, received))
                            }
                            Err(_) => {
                                decode_errors += 1;
                                None
                            }
                        }
                    } else if topic == config.control_topic {
                        match MarketStatus::decode(payload) {
                            Ok(command) => {
                                // The engine's own commands reached the book when sent.
                                if command.origin != ENGINE_ORIGIN {
                                    sinks.offer_status(Arc::new(command.clone()));
                                }
                                let received = Received {
                                    created_ns: None,
                                    decoded_ns: now_ns(),
                                    ..received
                                };
                                let out = engine.handle_status(&command, now_ns, |s, u| {
                                    send_status(&producer, config, sinks, &s, u, received, false);
                                });
                                Some((out, received))
                            }
                            Err(_) => {
                                decode_errors += 1;
                                None
                            }
                        }
                    } else {
                        match ModelParameters::decode(payload) {
                            Ok(params) => {
                                if engine.handle_parameters(&params) {
                                    tracing::info!(version = %params.version, pairs = params.pairs.len(), "model parameters loaded");
                                }
                            }
                            Err(_) => decode_errors += 1,
                        }
                        None
                    };
                    if let Some((out, received)) = outcome {
                        published += publish_outcome(
                            &producer, config, telemetry, sinks, out, received, published,
                        );
                    }
                }
                Err(error) => tracing::warn!(%error, "consume error"),
            }
        }
        let now = now_ns();
        if now - last_checkpoint >= checkpoint_slot && !event_partitions.is_empty() {
            let partition = event_partitions[rotation % event_partitions.len()];
            rotation = rotation.wrapping_add(1);
            if let Some(next_offset) = next_offsets.get(&partition).copied()
                && engine.take_dirty(partition)
            {
                let checkpoint = engine.checkpoint(partition, next_offset, now);
                let bytes = checkpoint.encode_to_vec();
                let stages = Received {
                    created_ns: None,
                    consumed_ns: now,
                    decoded_ns: now,
                    suspended_ns: None,
                }
                .stages(Delivery::Other, now, false);
                send(
                    &producer,
                    &config.checkpoint_topic,
                    &partition.to_string(),
                    &bytes,
                    stages,
                );
                checkpoints_written += 1;
            }
            last_checkpoint = now;
        }
        if now - last_eviction >= 60_000_000_000 {
            let evicted = engine.evict_idle(now, idle_ttl);
            if evicted > 0 {
                tracing::info!(evicted, "dropped idle matches");
            }
            last_eviction = now;
        }
        if now - last_status > 1_000_000_000 {
            publish_status(status, &engine, decode_errors, checkpoints_written);
            last_status = now;
        }
    }
    producer.flush(Duration::from_secs(10)).ok();
    publish_status(status, &engine, decode_errors, checkpoints_written);
    Ok(())
}

/// Publishes a transition: the command on `markets.control` (first: it is what the suspension
/// latency measures) and the same transition as the next update of `prices.updates`.
fn send_status(
    producer: &EngineProducer,
    config: &EngineConfig,
    sinks: &SinkHandle,
    command: &MarketStatus,
    update: PriceUpdate,
    received: Received,
    from_event: bool,
) {
    let suspension = from_event && command.state == MarketState::Suspended as i32;
    let kind = if suspension {
        Delivery::Suspension
    } else {
        Delivery::Other
    };
    let stages = received.stages(kind, now_ns(), false);
    send(
        producer,
        &config.control_topic,
        &command.match_id,
        &command.encode_to_vec(),
        stages,
    );
    send(
        producer,
        &config.prices_topic,
        &update.match_id,
        &update.encode_to_vec(),
        received.stages(Delivery::Other, now_ns(), false),
    );
    // After the sends, so the book in Valkey never delays a suspension. The state update
    // goes to the sinks too: Valkey must see every sequence of the price stream.
    sinks.offer_status(Arc::new(command.clone()));
    sinks.offer(Arc::new(update));
}

/// Publishes the price update and then the reopening commands. Returns 1 if an update went out.
fn publish_outcome(
    producer: &EngineProducer,
    config: &EngineConfig,
    telemetry: &Telemetry,
    sinks: &SinkHandle,
    out: Outcome,
    received: Received,
    published: u64,
) -> u64 {
    if out.pricing_ns > 0 {
        telemetry.record_pricing(out.pricing_ns);
    }
    let mut sent = 0;
    if let Some(update) = out.update {
        let priced_ns = now_ns();
        // Every suspension is traced; other updates are sampled.
        let sampled = config.trace_every > 0 && (published + 1).is_multiple_of(config.trace_every);
        let reopening = out
            .statuses_after
            .iter()
            .find(|c| c.state == MarketState::Open as i32);
        let mut stages = received.stages(
            Delivery::Price,
            priced_ns,
            out.suspended || reopening.is_some() || sampled,
        );
        stages.reopened_ns = reopening
            .and_then(|c| c.changed_at.as_ref())
            .map(|t| t.seconds * 1_000_000_000 + i64::from(t.nanos));
        send(
            producer,
            &config.prices_topic,
            &update.match_id,
            &update.encode_to_vec(),
            stages,
        );
        sinks.offer(Arc::new(update));
        sent = 1;
    }
    for (command, update) in out.statuses_after.iter().zip(out.state_updates_after) {
        send_status(producer, config, sinks, command, update, received, false);
    }
    sent
}

fn publish_status(
    status: &Arc<Mutex<EngineStatus>>,
    engine: &Engine,
    decode_errors: u64,
    checkpoints: u64,
) {
    let Counters {
        events,
        updates,
        quotes,
        statuses,
        suspensions,
        held_while_suspended,
        without_rates,
        pricing_errors,
        restored_matches,
    } = engine.counters;
    if let Ok(mut s) = status.lock() {
        *s = EngineStatus {
            model_version: engine.model_version().map(str::to_owned),
            live_matches: engine.live_matches(),
            events,
            updates,
            quotes,
            statuses,
            suspensions,
            held_while_suspended,
            without_rates,
            pricing_errors,
            restored_matches,
            checkpoints,
            decode_errors,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(partition: i32, next_offset: i64) -> EngineCheckpoint {
        EngineCheckpoint {
            partition,
            next_offset,
            ..EngineCheckpoint::default()
        }
    }

    #[test]
    fn the_newest_checkpoint_wins_whatever_the_reading_order() {
        // Checkpoints of one events partition can sit on several partitions of the
        // compacted topic (e.g. written under an older key), read in any order.
        let mut latest = HashMap::new();
        keep_newest(&mut latest, checkpoint(0, 900));
        keep_newest(&mut latest, checkpoint(0, 120));
        keep_newest(&mut latest, checkpoint(1, 50));
        assert_eq!(latest[&0].next_offset, 900);
        assert_eq!(latest[&1].next_offset, 50);
        keep_newest(&mut latest, checkpoint(0, 901));
        assert_eq!(latest[&0].next_offset, 901);
    }
}
