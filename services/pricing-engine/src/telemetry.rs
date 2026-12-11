//! Latency measurement: exact percentiles in-process (HDR histograms) and OpenTelemetry
//! metrics and traces exported over OTLP/HTTP to Grafana.
//!
//! Stages of one event, all in nanoseconds since the Unix epoch:
//! created (header `x-created-at-ns`, set by the generator) → consumed → priced → enqueued →
//! acked (the broker confirmed the PriceUpdate). "event to publish" = acked − created.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hdrhistogram::Histogram;
use opentelemetry::KeyValue;
use opentelemetry::metrics::Histogram as OtelHistogram;
use opentelemetry::trace::{Span, SpanKind, TraceContextExt, Tracer, TracerProvider as _};
use opentelemetry::{Context, metrics::MeterProvider as _};
use opentelemetry_otlp::{MetricExporter, Protocol, SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
use opentelemetry_sdk::trace::SdkTracerProvider;
use serde::Serialize;

/// Bucket boundaries in milliseconds: fine below 2 ms, where the target is.
const LATENCY_BOUNDS_MS: [f64; 18] = [
    0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.8, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 5.0, 10.0, 25.0, 100.0,
];

pub fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

fn to_system_time(ns: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_nanos(u64::try_from(ns).unwrap_or(0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Price,
    Suspension,
    Other,
}

/// Timestamps of one published message, carried to the delivery callback.
#[derive(Debug, Clone, Copy)]
pub struct Stages {
    /// What was published: a price update or a suspension command.
    pub kind: Delivery,
    pub created_ns: Option<i64>,
    pub consumed_ns: i64,
    pub decoded_ns: i64,
    pub priced_ns: i64,
    pub enqueued_ns: i64,
    /// When the SUSPENDED command was handed to the producer, for dangerous events.
    pub suspended_ns: Option<i64>,
    /// When the OPEN command that follows this (reopening) snapshot was stamped.
    pub reopened_ns: Option<i64>,
    pub traced: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Percentiles {
    pub count: u64,
    pub p50: f64,
    pub p90: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
}

fn percentiles(histogram: &Histogram<u64>, scale: f64) -> Percentiles {
    Percentiles {
        count: histogram.len(),
        p50: histogram.value_at_quantile(0.50) as f64 / scale,
        p90: histogram.value_at_quantile(0.90) as f64 / scale,
        p99: histogram.value_at_quantile(0.99) as f64 / scale,
        p999: histogram.value_at_quantile(0.999) as f64 / scale,
        max: histogram.max() as f64 / scale,
    }
}

fn new_histogram() -> Histogram<u64> {
    // 1 µs .. 60 s in microseconds, 3 significant digits.
    Histogram::new_with_bounds(1, 60_000_000, 3).expect("valid histogram bounds")
}

#[derive(Debug, Serialize, PartialEq)]
pub struct LatencyReport {
    /// Event creation (generator) to broker acknowledgement of the price update, in ms.
    pub event_to_publish_ms: Percentiles,
    /// Consumed to enqueued inside the engine, in ms.
    pub engine_internal_ms: Percentiles,
    /// Event creation (generator) to consumption by the engine, in ms.
    pub event_transit_ms: Percentiles,
    /// Price update enqueued to broker acknowledgement, in ms.
    pub publish_ack_ms: Percentiles,
    /// Dangerous event creation (generator) to broker acknowledgement of the SUSPENDED command.
    pub event_to_suspend_ms: Percentiles,
    /// Pricing core only, in microseconds.
    pub pricing_us: Percentiles,
    pub delivered: u64,
    pub delivery_failed: u64,
}

struct Otel {
    meters: SdkMeterProvider,
    tracer: SdkTracerProvider,
    event_to_suspend: OtelHistogram<f64>,
    event_to_publish: OtelHistogram<f64>,
    engine_internal: OtelHistogram<f64>,
    pricing: OtelHistogram<f64>,
}

pub struct Telemetry {
    event_to_publish_us: Mutex<Histogram<u64>>,
    engine_internal_us: Mutex<Histogram<u64>>,
    event_transit_us: Mutex<Histogram<u64>>,
    publish_ack_us: Mutex<Histogram<u64>>,
    event_to_suspend_us: Mutex<Histogram<u64>>,
    pricing_us: Mutex<Histogram<u64>>,
    delivered: AtomicU64,
    delivery_failed: AtomicU64,
    otel: Option<Otel>,
}

impl Telemetry {
    /// In-process histograms only (tests and when no collector is configured).
    pub fn local() -> Self {
        Self {
            event_to_publish_us: Mutex::new(new_histogram()),
            engine_internal_us: Mutex::new(new_histogram()),
            event_transit_us: Mutex::new(new_histogram()),
            publish_ack_us: Mutex::new(new_histogram()),
            event_to_suspend_us: Mutex::new(new_histogram()),
            pricing_us: Mutex::new(new_histogram()),
            delivered: AtomicU64::new(0),
            delivery_failed: AtomicU64::new(0),
            otel: None,
        }
    }

    /// Adds OTLP/HTTP export of metrics every `export_ms` and of sampled traces.
    pub fn with_otlp(endpoint: &str, export_ms: u64) -> anyhow::Result<Self> {
        let resource = Resource::builder()
            .with_service_name("pricing-engine")
            .build();
        let metric_exporter = MetricExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(format!("{endpoint}/v1/metrics"))
            .build()?;
        let reader = PeriodicReader::builder(metric_exporter)
            .with_interval(Duration::from_millis(export_ms))
            .build();
        let meters = SdkMeterProvider::builder()
            .with_reader(reader)
            .with_resource(resource.clone())
            .build();
        let span_exporter = SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(format!("{endpoint}/v1/traces"))
            .build()?;
        let tracer = SdkTracerProvider::builder()
            .with_batch_exporter(span_exporter)
            .with_resource(resource)
            .build();
        let meter = meters.meter("pricing-engine");
        let histogram = |name: &'static str, description: &'static str| {
            meter
                .f64_histogram(name)
                .with_unit("ms")
                .with_description(description)
                .with_boundaries(LATENCY_BOUNDS_MS.to_vec())
                .build()
        };
        let otel = Otel {
            event_to_suspend: histogram(
                "engine.event_to_suspend",
                "dangerous event creation to SUSPENDED command acked",
            ),
            event_to_publish: histogram(
                "engine.event_to_publish",
                "generator event creation to price update acked",
            ),
            engine_internal: histogram(
                "engine.internal",
                "event consumed to price update enqueued",
            ),
            pricing: histogram("engine.pricing", "pricing core time per event"),
            meters,
            tracer,
        };
        Ok(Self {
            otel: Some(otel),
            ..Self::local()
        })
    }

    pub fn record_pricing(&self, ns: u64) {
        self.pricing_us
            .lock()
            .expect("histogram lock")
            .saturating_record((ns / 1_000).max(1));
        if let Some(otel) = &self.otel {
            otel.pricing.record(ns as f64 / 1e6, &[]);
        }
    }

    /// Called from the producer's delivery callback.
    pub fn record_delivery(&self, stages: &Stages, acked_ns: i64, ok: bool) {
        if !ok {
            self.delivery_failed.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.delivered.fetch_add(1, Ordering::Relaxed);
        if stages.kind == Delivery::Suspension {
            if let Some(created) = stages.created_ns {
                let ns = (acked_ns - created).max(0);
                self.event_to_suspend_us
                    .lock()
                    .expect("histogram lock")
                    .saturating_record((ns as u64 / 1_000).max(1));
                if let Some(otel) = &self.otel {
                    otel.event_to_suspend.record(ns as f64 / 1e6, &[]);
                }
            }
            return;
        }
        if stages.kind == Delivery::Other {
            return;
        }
        let internal_ns = (stages.enqueued_ns - stages.consumed_ns).max(0);
        self.engine_internal_us
            .lock()
            .expect("histogram lock")
            .saturating_record((internal_ns as u64 / 1_000).max(1));
        let ack_ns = (acked_ns - stages.enqueued_ns).max(0);
        self.publish_ack_us
            .lock()
            .expect("histogram lock")
            .saturating_record((ack_ns as u64 / 1_000).max(1));
        if let Some(created) = stages.created_ns {
            let transit = (stages.consumed_ns - created).max(0) as u64;
            self.event_transit_us
                .lock()
                .expect("histogram lock")
                .saturating_record((transit / 1_000).max(1));
        }
        let e2e_ns = stages.created_ns.map(|created| (acked_ns - created).max(0));
        if let Some(e2e) = e2e_ns {
            self.event_to_publish_us
                .lock()
                .expect("histogram lock")
                .saturating_record((e2e as u64 / 1_000).max(1));
        }
        if let Some(otel) = &self.otel {
            otel.engine_internal.record(internal_ns as f64 / 1e6, &[]);
            if let Some(e2e) = e2e_ns {
                otel.event_to_publish.record(e2e as f64 / 1e6, &[]);
            }
            if stages.traced {
                trace_stages(&otel.tracer, stages, acked_ns);
            }
        }
    }

    pub fn report(&self) -> LatencyReport {
        LatencyReport {
            event_to_publish_ms: percentiles(
                &self.event_to_publish_us.lock().expect("histogram lock"),
                1_000.0,
            ),
            engine_internal_ms: percentiles(
                &self.engine_internal_us.lock().expect("histogram lock"),
                1_000.0,
            ),
            event_transit_ms: percentiles(
                &self.event_transit_us.lock().expect("histogram lock"),
                1_000.0,
            ),
            publish_ack_ms: percentiles(
                &self.publish_ack_us.lock().expect("histogram lock"),
                1_000.0,
            ),
            event_to_suspend_ms: percentiles(
                &self.event_to_suspend_us.lock().expect("histogram lock"),
                1_000.0,
            ),
            pricing_us: percentiles(&self.pricing_us.lock().expect("histogram lock"), 1.0),
            delivered: self.delivered.load(Ordering::Relaxed),
            delivery_failed: self.delivery_failed.load(Ordering::Relaxed),
        }
    }

    /// Clears the in-process histograms (e.g. after a benchmark warm-up).
    pub fn reset(&self) {
        for h in [
            &self.event_to_publish_us,
            &self.engine_internal_us,
            &self.event_transit_us,
            &self.publish_ack_us,
            &self.event_to_suspend_us,
            &self.pricing_us,
        ] {
            h.lock().expect("histogram lock").reset();
        }
    }

    pub fn shutdown(&self) {
        if let Some(otel) = &self.otel {
            let _ = otel.meters.shutdown();
            let _ = otel.tracer.shutdown();
        }
    }
}

/// One trace per sampled event, one span per stage, with the measured timestamps.
fn trace_stages(provider: &SdkTracerProvider, s: &Stages, acked_ns: i64) {
    let tracer = provider.tracer("pricing-engine");
    let start = s.created_ns.unwrap_or(s.consumed_ns);
    let root = tracer
        .span_builder("event_to_publish")
        .with_kind(SpanKind::Consumer)
        .with_start_time(to_system_time(start))
        .with_attributes(vec![KeyValue::new("stage", "end_to_end")])
        .start(&tracer);
    let cx = Context::current_with_span(root);
    let stage = |name: &'static str, from: i64, to: i64| {
        let mut span = tracer
            .span_builder(name)
            .with_start_time(to_system_time(from))
            .start_with_context(&tracer, &cx);
        span.end_with_timestamp(to_system_time(to));
    };
    if let Some(created) = s.created_ns {
        stage("kafka.event_transit", created, s.consumed_ns);
    }
    stage("decode", s.consumed_ns, s.decoded_ns);
    let price_from = match s.suspended_ns {
        Some(suspended) => {
            stage("suspend", s.decoded_ns, suspended);
            suspended
        }
        None => s.decoded_ns,
    };
    stage("price", price_from, s.priced_ns);
    if let Some(reopened) = s.reopened_ns {
        // The whole window in which the market was closed to bets, with pricing inside it.
        stage(
            "market.suspended",
            s.suspended_ns.unwrap_or(s.decoded_ns),
            reopened,
        );
    }
    stage("produce.enqueue", s.priced_ns, s.enqueued_ns);
    stage("kafka.publish_ack", s.enqueued_ns, acked_ns);
    cx.span().end_with_timestamp(to_system_time(acked_ns));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stages() -> Stages {
        Stages {
            kind: Delivery::Price,
            created_ns: Some(1_000_000),
            consumed_ns: 2_000_000,
            decoded_ns: 2_100_000,
            priced_ns: 2_200_000,
            suspended_ns: None,
            reopened_ns: None,
            enqueued_ns: 2_300_000,
            traced: false,
        }
    }

    #[test]
    fn delivery_feeds_every_stage() {
        let telemetry = Telemetry::local();
        telemetry.record_delivery(&stages(), 3_000_000, true);
        let report = telemetry.report();
        assert_eq!(report.event_to_publish_ms.count, 1);
        assert_eq!(report.event_transit_ms.count, 1);
        assert_eq!(report.publish_ack_ms.count, 1);
        assert_eq!(report.engine_internal_ms.count, 1);
        assert!((report.event_to_publish_ms.p50 - 2.0).abs() < 0.01);
    }

    #[test]
    fn reset_clears_every_histogram() {
        let telemetry = Telemetry::local();
        telemetry.record_delivery(&stages(), 3_000_000, true);
        telemetry.record_pricing(5_000);
        telemetry.reset();
        let report = telemetry.report();
        for p in [
            &report.event_to_publish_ms,
            &report.event_transit_ms,
            &report.publish_ack_ms,
            &report.engine_internal_ms,
            &report.pricing_us,
        ] {
            assert_eq!(p.count, 0);
        }
    }
}
