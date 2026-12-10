//! The critical path: one thread consumes events, prices them and produces the delta.
//!
//! Partitions are assigned directly (no consumer-group rebalances): match events and market
//! commands from the end, model parameters from the beginning of the compacted topic so the
//! latest version is known before the first event.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use odds_proto::v1::{MarketStatus, MatchEvent, ModelParameters};
use prost::Message as _;
use rdkafka::config::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use rdkafka::message::{Headers, Message};
use rdkafka::producer::{BaseRecord, DeliveryResult, Producer, ProducerContext, ThreadedProducer};
use rdkafka::{ClientContext, Offset, TopicPartitionList};

use crate::config::EngineConfig;
use crate::engine::{Counters, Engine};
use crate::sinks::SinkHandle;
use crate::telemetry::{Stages, Telemetry, now_ns};

pub const CREATED_AT_HEADER: &str = "x-created-at-ns";

/// What the HTTP endpoint shows about the pricing thread.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct EngineStatus {
    pub model_version: Option<String>,
    pub live_matches: usize,
    pub events: u64,
    pub updates: u64,
    pub quotes: u64,
    pub held_while_suspended: u64,
    pub without_rates: u64,
    pub pricing_errors: u64,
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

fn created_at(message: &impl Message) -> Option<i64> {
    let headers = message.headers()?;
    headers
        .iter()
        .find(|h| h.key == CREATED_AT_HEADER)
        .and_then(|h| std::str::from_utf8(h.value?).ok()?.parse().ok())
}

fn assign(consumer: &BaseConsumer, config: &EngineConfig) -> anyhow::Result<()> {
    let metadata = consumer
        .fetch_metadata(None, Duration::from_secs(10))
        .context("fetching metadata")?;
    let mut list = TopicPartitionList::new();
    for (topic, offset) in [
        (&config.events_topic, Offset::End),
        (&config.control_topic, Offset::End),
        (&config.params_topic, Offset::Beginning),
    ] {
        let found = metadata
            .topics()
            .iter()
            .find(|t| t.name() == topic.as_str())
            .with_context(|| format!("topic {topic} does not exist (run make up)"))?;
        for partition in found.partitions() {
            list.add_partition_offset(topic, partition.id(), offset)?;
        }
    }
    consumer.assign(&list)?;
    Ok(())
}

pub fn run(
    config: &EngineConfig,
    telemetry: &Arc<Telemetry>,
    sinks: &SinkHandle,
    status: &Arc<Mutex<EngineStatus>>,
    stop: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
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
    assign(&consumer, config)?;
    let producer: ThreadedProducer<DeliveryContext> = ClientConfig::new()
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

    let pricing = config.pricing();
    let mut engine = Engine::new(
        pricing,
        config.min_odds_change,
        config.match_minutes,
        &config.model_name,
    );
    let mut decode_errors = 0u64;
    let mut published = 0u64;
    let mut last_status = now_ns();

    while !stop.load(Ordering::Relaxed) {
        let Some(polled) = consumer.poll(Duration::from_millis(100)) else {
            publish_status(status, &engine, decode_errors);
            continue;
        };
        let message = match polled {
            Ok(message) => message,
            Err(error) => {
                tracing::warn!(%error, "consume error");
                continue;
            }
        };
        let consumed_ns = now_ns();
        let payload = message.payload().unwrap_or_default();
        let topic = message.topic();
        let outcome = if topic == config.events_topic {
            match MatchEvent::decode(payload) {
                Ok(event) => {
                    let decoded_ns = now_ns();
                    let created = created_at(&message);
                    let out = engine.handle_event(&event, created, now_ns);
                    Some((out, created, decoded_ns))
                }
                Err(_) => {
                    decode_errors += 1;
                    None
                }
            }
        } else if topic == config.control_topic {
            match MarketStatus::decode(payload) {
                Ok(status_msg) => Some((engine.handle_status(&status_msg, now_ns), None, now_ns())),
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

        if let Some((out, created, decoded_ns)) = outcome {
            if out.pricing_ns > 0 {
                telemetry.record_pricing(out.pricing_ns);
            }
            if let Some(update) = out.update {
                let priced_ns = now_ns();
                published += 1;
                // Sample published updates, not raw events: many events change no price.
                let traced = config.trace_every > 0 && published.is_multiple_of(config.trace_every);
                let bytes = update.encode_to_vec();
                let stages = Box::new(Stages {
                    created_ns: created,
                    consumed_ns,
                    decoded_ns,
                    priced_ns,
                    enqueued_ns: now_ns(),
                    traced,
                });
                let record = BaseRecord::with_opaque_to(&config.prices_topic, stages)
                    .key(update.match_id.as_str())
                    .payload(&bytes);
                if let Err((error, _)) = producer.send(record) {
                    tracing::warn!(%error, "produce failed");
                }
                sinks.offer(Arc::new(update));
            }
        }
        if now_ns() - last_status > 1_000_000_000 {
            publish_status(status, &engine, decode_errors);
            last_status = now_ns();
        }
    }
    producer.flush(Duration::from_secs(10)).ok();
    publish_status(status, &engine, decode_errors);
    Ok(())
}

fn publish_status(status: &Arc<Mutex<EngineStatus>>, engine: &Engine, decode_errors: u64) {
    let Counters {
        events,
        updates,
        quotes,
        held_while_suspended,
        without_rates,
        pricing_errors,
    } = engine.counters;
    if let Ok(mut s) = status.lock() {
        *s = EngineStatus {
            model_version: engine.model_version().map(str::to_owned),
            live_matches: engine.live_matches(),
            events,
            updates,
            quotes,
            held_while_suspended,
            without_rates,
            pricing_errors,
            decode_errors,
        };
    }
}
