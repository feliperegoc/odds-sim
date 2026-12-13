//! Event-to-frame latency (ADR 0011, item 11): from the creation of the feed event behind a
//! message (`source_event_created_at`, stamped by the generator) to the moment its frame was
//! written to a client's socket, per frame format and kind. The same end measured from the
//! engine's publication (`published_at`) isolates the API's share from the engine's.
//!
//! Exact percentiles stay in-process (HDR histograms, `GET /stats`); the same samples go to
//! an OpenTelemetry histogram exported over OTLP/HTTP when a collector is configured. Both
//! clocks are the same only inside one machine or the compose network (ocorrência 15).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hdrhistogram::Histogram;
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Histogram as OtelHistogram, MeterProvider as _};
use opentelemetry_otlp::{MetricExporter, Protocol, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
use serde_json::{Map, Value, json};

use crate::hub::FrameKind;

/// Bucket boundaries in milliseconds: fine up to the 10 ms target of ADR 0005.
const LATENCY_BOUNDS_MS: [f64; 18] = [
    0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 15.0, 25.0, 50.0, 100.0,
    250.0,
];

/// Frame format of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Binary,
}

impl Format {
    const ALL: [Self; 2] = [Self::Json, Self::Binary];

    fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Binary => "binary",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Json => 0,
            Self::Binary => 1,
        }
    }
}

fn kind_index(kind: FrameKind) -> usize {
    match kind {
        FrameKind::Snapshot => 0,
        FrameKind::Delta => 1,
        FrameKind::State => 2,
        FrameKind::Other => 3,
    }
}

pub fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// Percentiles in milliseconds of a histogram in microseconds.
fn summary(h: &Histogram<u64>) -> Value {
    let ms = |q: f64| h.value_at_quantile(q) as f64 / 1_000.0;
    json!({
        "count": h.len(),
        "p50": ms(0.50),
        "p90": ms(0.90),
        "p99": ms(0.99),
        "p999": ms(0.999),
        "max": h.max() as f64 / 1_000.0,
    })
}

fn new_histogram() -> Histogram<u64> {
    // 1 µs .. 60 s in microseconds, 3 significant digits.
    Histogram::new_with_bounds(1, 60_000_000, 3).expect("valid histogram bounds")
}

/// The measured spans, all ending when the frame was written to the socket.
#[derive(Debug, Clone, Copy)]
enum Span {
    /// From the feed event's creation (generator): the whole path.
    Event,
    /// From the engine's publication: broker transit plus the API.
    Publish,
    /// From the API's consumer receiving the update: the API alone.
    Receive,
}

impl Span {
    const ALL: [Self; 3] = [Self::Event, Self::Publish, Self::Receive];

    fn key(self) -> &'static str {
        match self {
            Self::Event => "event_to_frame_ms",
            Self::Publish => "publish_to_frame_ms",
            Self::Receive => "receive_to_frame_ms",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Stages inside the API, to see where its share of the latency goes.
#[derive(Debug, Clone, Copy)]
pub enum Stage {
    /// Update received by the consumer to its book event queued for the profile workers.
    Feed,
    /// Book event queued to the profile's frames encoded (worker wait, margin, encoding).
    Render,
    /// Frames encoded to written to one socket (connection task wake-up and the write).
    Fanout,
}

impl Stage {
    const ALL: [Self; 3] = [Self::Feed, Self::Render, Self::Fanout];

    fn name(self) -> &'static str {
        match self {
            Self::Feed => "feed",
            Self::Render => "render",
            Self::Fanout => "fanout",
        }
    }
}

/// Where a frame's spans start (ns since the epoch); unknown ones are not measured.
#[derive(Debug, Clone, Copy, Default)]
pub struct Starts {
    pub created_ns: Option<i64>,
    pub published_ns: Option<i64>,
    pub received_ns: Option<i64>,
}

impl Starts {
    pub fn any(&self) -> bool {
        self.created_ns.is_some() || self.published_ns.is_some() || self.received_ns.is_some()
    }
}

struct Otel {
    /// Kept alive so the periodic reader keeps exporting.
    _meters: SdkMeterProvider,
    /// Per [`Span`].
    histograms: [OtelHistogram<f64>; 3],
    /// Attributes per [format][kind], built once.
    attributes: Vec<Vec<[KeyValue; 2]>>,
}

type Grid = [[Mutex<Histogram<u64>>; 4]; 2];

pub struct Latency {
    /// [span][format][kind], microseconds.
    histograms: [Grid; 3],
    /// Per [`Stage`], microseconds.
    stages: [Mutex<Histogram<u64>>; 3],
    /// Samples whose start looks later than the send (the clocks disagree); not recorded.
    clock_skew: AtomicU64,
    otel: Option<Otel>,
}

impl Latency {
    /// In-process histograms only (tests, or no collector configured).
    pub fn local() -> Self {
        Self {
            histograms: std::array::from_fn(|_| {
                std::array::from_fn(|_| std::array::from_fn(|_| Mutex::new(new_histogram())))
            }),
            stages: std::array::from_fn(|_| Mutex::new(new_histogram())),
            clock_skew: AtomicU64::new(0),
            otel: None,
        }
    }

    /// Adds OTLP/HTTP export of the histograms every `export_ms`.
    pub fn with_otlp(endpoint: &str, export_ms: u64) -> anyhow::Result<Self> {
        let exporter = MetricExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(format!("{endpoint}/v1/metrics"))
            .build()?;
        let reader = PeriodicReader::builder(exporter)
            .with_interval(Duration::from_millis(export_ms))
            .build();
        let meters = SdkMeterProvider::builder()
            .with_reader(reader)
            .with_resource(
                Resource::builder()
                    .with_service_name("distribution-api")
                    .build(),
            )
            .build();
        let meter = meters.meter("distribution-api");
        let histogram = |name: &'static str, description: &'static str| {
            meter
                .f64_histogram(name)
                .with_unit("ms")
                .with_description(description)
                .with_boundaries(LATENCY_BOUNDS_MS.to_vec())
                .build()
        };
        let histograms = [
            histogram(
                "api.event_to_frame",
                "feed event creation to WebSocket frame written to the socket",
            ),
            histogram(
                "api.publish_to_frame",
                "engine publication to WebSocket frame written to the socket",
            ),
            histogram(
                "api.receive_to_frame",
                "update received by the API to WebSocket frame written to the socket",
            ),
        ];
        let attributes = Format::ALL
            .iter()
            .map(|format| {
                FrameKind::ALL
                    .iter()
                    .map(|kind| {
                        [
                            KeyValue::new("format", format.name()),
                            KeyValue::new("kind", kind.name()),
                        ]
                    })
                    .collect()
            })
            .collect();
        Ok(Self {
            otel: Some(Otel {
                _meters: meters,
                histograms,
                attributes,
            }),
            ..Self::local()
        })
    }

    /// One frame written to a socket at `sent_ns`, for the given span starts.
    pub fn record(&self, format: Format, kind: FrameKind, starts: Starts, sent_ns: i64) {
        let all = [starts.created_ns, starts.published_ns, starts.received_ns];
        for (span, start) in Span::ALL.into_iter().zip(all) {
            if let Some(start) = start {
                self.sample(span, format, kind, sent_ns.saturating_sub(start));
            }
        }
    }

    /// Time spent in one stage (`elapsed_ns` < 0 means the clocks disagree: not recorded).
    pub fn stage(&self, stage: Stage, elapsed_ns: i64) {
        if elapsed_ns < 0 {
            return;
        }
        let micros = u64::try_from(elapsed_ns / 1_000).unwrap_or(0).max(1);
        self.stages[stage as usize]
            .lock()
            .expect("histogram lock")
            .saturating_record(micros);
    }

    fn sample(&self, span: Span, format: Format, kind: FrameKind, elapsed_ns: i64) {
        if elapsed_ns < 0 {
            self.clock_skew.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let (s, f, k) = (span.index(), format.index(), kind_index(kind));
        let micros = u64::try_from(elapsed_ns / 1_000).unwrap_or(0).max(1);
        self.histograms[s][f][k]
            .lock()
            .expect("histogram lock")
            .saturating_record(micros);
        if let Some(otel) = &self.otel {
            otel.histograms[s].record(elapsed_ns as f64 / 1e6, &otel.attributes[f][k]);
        }
    }

    /// Clears the in-process histograms (before a benchmark run).
    pub fn reset(&self) {
        for histogram in self.histograms.iter().flatten().flatten() {
            histogram.lock().expect("histogram lock").reset();
        }
        for histogram in &self.stages {
            histogram.lock().expect("histogram lock").reset();
        }
        self.clock_skew.store(0, Ordering::Relaxed);
    }

    /// `{"event_to_frame_ms": {"json": {"delta": {count, p50, ...}, ...}, ...},
    /// "publish_to_frame_ms": {...}, "receive_to_frame_ms": {...}, "clock_skew": n}`; kinds
    /// without samples are left out.
    pub fn report(&self) -> Value {
        let mut out = Map::new();
        for span in Span::ALL {
            let mut formats = Map::new();
            for format in Format::ALL {
                let mut kinds = Map::new();
                for kind in FrameKind::ALL {
                    let h = self.histograms[span.index()][format.index()][kind_index(kind)]
                        .lock()
                        .expect("histogram lock");
                    if h.is_empty() {
                        continue;
                    }
                    kinds.insert(kind.name().into(), summary(&h));
                }
                formats.insert(format.name().into(), Value::Object(kinds));
            }
            out.insert(span.key().into(), Value::Object(formats));
        }
        let mut stages = Map::new();
        for stage in Stage::ALL {
            let h = self.stages[stage as usize].lock().expect("histogram lock");
            if !h.is_empty() {
                stages.insert(stage.name().into(), summary(&h));
            }
        }
        out.insert("stages_ms".into(), Value::Object(stages));
        out.insert(
            "clock_skew".into(),
            self.clock_skew.load(Ordering::Relaxed).into(),
        );
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn samples_are_kept_per_format_and_kind() {
        let latency = Latency::local();
        for i in 1..=100 {
            latency.record(
                Format::Json,
                FrameKind::Delta,
                Starts {
                    created_ns: Some(0),
                    published_ns: None,
                    received_ns: None,
                },
                i * MS,
            );
        }
        latency.record(
            Format::Binary,
            FrameKind::State,
            Starts {
                created_ns: Some(10 * MS),
                published_ns: None,
                received_ns: None,
            },
            12 * MS,
        );
        let report = latency.report();
        let delta = &report["event_to_frame_ms"]["json"]["delta"];
        assert_eq!(delta["count"], 100);
        assert!(
            (delta["p50"].as_f64().unwrap() - 50.0).abs() < 0.1,
            "{delta}"
        );
        assert!(
            (delta["p99"].as_f64().unwrap() - 99.0).abs() < 0.1,
            "{delta}"
        );
        let state = &report["event_to_frame_ms"]["binary"]["state"];
        assert_eq!(state["count"], 1);
        assert!(
            (state["max"].as_f64().unwrap() - 2.0).abs() < 0.01,
            "{state}"
        );
        assert!(report["event_to_frame_ms"]["json"].get("state").is_none());
    }

    #[test]
    fn publish_to_frame_is_kept_apart_from_event_to_frame() {
        let latency = Latency::local();
        latency.record(
            Format::Json,
            FrameKind::Delta,
            Starts {
                created_ns: Some(0),
                published_ns: Some(8 * MS),
                received_ns: None,
            },
            10 * MS,
        );
        latency.record(
            Format::Json,
            FrameKind::Delta,
            Starts {
                created_ns: None,
                published_ns: Some(9 * MS),
                received_ns: None,
            },
            10 * MS,
        );
        let report = latency.report();
        let event = &report["event_to_frame_ms"]["json"]["delta"];
        let publish = &report["publish_to_frame_ms"]["json"]["delta"];
        assert_eq!(
            (event["count"].as_u64(), publish["count"].as_u64()),
            (Some(1), Some(2))
        );
        assert!(
            (event["max"].as_f64().unwrap() - 10.0).abs() < 0.01,
            "{event}"
        );
        assert!(
            (publish["max"].as_f64().unwrap() - 2.0).abs() < 0.01,
            "{publish}"
        );
    }

    #[test]
    fn receive_to_frame_is_the_api_alone() {
        let latency = Latency::local();
        let starts = Starts {
            created_ns: Some(0),
            published_ns: Some(6 * MS),
            received_ns: Some(9 * MS),
        };
        latency.record(Format::Binary, FrameKind::State, starts, 10 * MS);
        let report = latency.report();
        let api = &report["receive_to_frame_ms"]["binary"]["state"];
        assert!((api["max"].as_f64().unwrap() - 1.0).abs() < 0.01, "{api}");
        assert_eq!(report["publish_to_frame_ms"]["binary"]["state"]["count"], 1);
        assert_eq!(report["event_to_frame_ms"]["binary"]["state"]["count"], 1);
    }

    #[test]
    fn the_api_stages_are_reported_apart() {
        let latency = Latency::local();
        latency.stage(Stage::Feed, 50_000);
        latency.stage(Stage::Render, 120_000);
        latency.stage(Stage::Fanout, 2 * MS);
        latency.stage(Stage::Fanout, -1); // clocks: never recorded
        let stages = &latency.report()["stages_ms"];
        assert_eq!(stages["feed"]["count"], 1);
        assert!((stages["render"]["max"].as_f64().unwrap() - 0.12).abs() < 0.001);
        assert!((stages["fanout"]["max"].as_f64().unwrap() - 2.0).abs() < 0.01);
        assert_eq!(stages["fanout"]["count"], 1);
        latency.reset();
        assert_eq!(latency.report()["stages_ms"], json!({}));
    }

    #[test]
    fn an_event_from_the_future_is_counted_apart_not_recorded() {
        let latency = Latency::local();
        latency.record(
            Format::Json,
            FrameKind::Delta,
            Starts {
                created_ns: Some(5 * MS),
                published_ns: None,
                received_ns: None,
            },
            4 * MS,
        );
        let report = latency.report();
        assert_eq!(report["clock_skew"], 1);
        assert!(report["event_to_frame_ms"]["json"].get("delta").is_none());
    }

    #[test]
    fn reset_clears_everything() {
        let latency = Latency::local();
        latency.record(
            Format::Json,
            FrameKind::Delta,
            Starts {
                created_ns: Some(0),
                published_ns: None,
                received_ns: None,
            },
            MS,
        );
        latency.record(
            Format::Json,
            FrameKind::Delta,
            Starts {
                created_ns: Some(5 * MS),
                published_ns: None,
                received_ns: None,
            },
            4 * MS,
        );
        latency.reset();
        let report = latency.report();
        assert_eq!(report["clock_skew"], 0);
        assert_eq!(report["event_to_frame_ms"]["json"], json!({}));
    }
}
