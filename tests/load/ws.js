// WebSocket load test of the distribution API (ADR 0005 and ADR 0011), run by
// scripts/load/run.sh inside the compose network (same clock as the feed generator).
//
// CONNS sockets are opened at an even pace over RAMP_S seconds and all stay open until
// RAMP_S + HOLD_S; each VU holds PER_VU sockets on its event loop (one VU per socket would
// not fit in memory). Per message:
//   * latency = arrival - source_event_created_at; arrival is the message event's
//     `timestamp`, taken when the frame is read off the socket (sub-millisecond), so the
//     JavaScript queue of a busy VU does not count;
//   * the per-match sequence must have no hole; a hole is counted and repaired with a
//     snapshot request (a hole still open when the socket closes is "unrecovered");
//   * the p99 of each socket is kept, for the distribution of p99 per connection.
// Sockets subscribe to MATCH_IDS (the generator round's matches), or to every live match.
//
// Environment: WS_URL, TOKEN_URL, CLIENT_IDS (JSON list), CLIENT_SECRET, CONNS, PER_VU,
// RAMP_S, HOLD_S, FORMAT (json | binary | mixed: alternate sockets), MATCH_IDS (JSON list),
// RESULT (summary path).
import { sleep } from "k6";
import exec from "k6/execution";
import http from "k6/http";
import { Counter, Trend } from "k6/metrics";
import { WebSocket } from "k6/websockets";

import { decodeBinary, decodeJsonFast, snapshotRequest, subscribe } from "./lib/messages.js";

const int = (name, fallback) => parseInt(__ENV[name] || `${fallback}`, 10);
const CONNS = int("CONNS", 1000);
const PER_VU = int("PER_VU", 50);
const RAMP_S = int("RAMP_S", 20);
const HOLD_S = int("HOLD_S", 120);
const FORMAT = __ENV.FORMAT || "mixed";
const WS_URL = __ENV.WS_URL || "ws://gateway:8000/ws";
const TOKEN_URL = __ENV.TOKEN_URL || "http://gateway:8000/oauth/token";
const PROTOCOLS = { json: "oddsim.v1.json", binary: "oddsim.v1.proto" };
// The matches of the generator round under test (a sportsbook subscribes to what it offers);
// none = every live match, which on a shared machine includes matches other runs left open.
const MATCH_IDS = __ENV.MATCH_IDS ? JSON.parse(__ENV.MATCH_IDS) : [];
// Every message counts in its socket's p99; the global event_to_client trend takes one in
// SAMPLE_EVERY per socket (a uniform sample), since k6 handles each trend sample one by one.
const SAMPLE_EVERY = int("SAMPLE_EVERY", 1);

const latency = new Trend("event_to_client", true);
const connectionP99 = new Trend("connection_p99", true);
const firstSnapshot = new Trend("time_to_first_snapshot", true);
const errors = new Counter("ws_errors");
const gaps = new Counter("sequence_gaps");
const unrecovered = new Counter("unrecovered_gaps");
const opened = new Counter("ws_opened");
const messages = new Counter("ws_messages");

export const options = {
  scenarios: {
    sockets: {
      executor: "per-vu-iterations",
      vus: Math.ceil(CONNS / PER_VU),
      iterations: 1,
      maxDuration: `${RAMP_S + HOLD_S + 60}s`,
    },
  },
  // ADR 0005 service levels; a run that breaks one exits non-zero.
  thresholds: {
    ws_errors: ["count==0"],
    unrecovered_gaps: ["count==0"],
    event_to_client: ["p(99)<10"],
    // Per format too, so the summary reports each one (ADR 0011, item 7).
    "event_to_client{format:json}": ["p(99)<10"],
    "event_to_client{format:binary}": ["p(99)<10"],
    connection_p99: ["p(99.9)<25"],
    time_to_first_snapshot: ["p(99)<200"],
  },
  summaryTrendStats: ["min", "med", "avg", "p(90)", "p(99)", "p(99.9)", "max", "count"],
  setupTimeout: "120s",
};

// One token per load client. The API caches a client's record for 30 s, so a secret just
// rotated by provision_clients.py may need a few tries.
export function setup() {
  const ids = JSON.parse(__ENV.CLIENT_IDS);
  const deadline = Date.now() + 60000;
  const tokens = ids.map((id) => {
    for (;;) {
      const r = http.post(TOKEN_URL, {
        grant_type: "client_credentials",
        client_id: id,
        client_secret: __ENV.CLIENT_SECRET,
      });
      if (r.status === 200) return r.json("access_token");
      if (Date.now() > deadline) throw new Error(`no token for ${id}: HTTP ${r.status}`);
      sleep(2);
    }
  });
  return { tokens, closeAt: Date.now() + (RAMP_S + HOLD_S) * 1000 };
}

// Latencies of one socket: 0.1 ms buckets up to 100 ms, exact values above (rare).
class SocketHistogram {
  constructor() {
    this.buckets = new Uint32Array(1000);
    this.above = [];
    this.count = 0;
  }

  add(ms) {
    this.count += 1;
    if (ms >= 100) this.above.push(ms);
    else this.buckets[Math.max(0, Math.floor(ms * 10))] += 1;
  }

  p99() {
    const rank = Math.max(1, Math.ceil(this.count * 0.99));
    let seen = 0;
    for (let i = 0; i < this.buckets.length; i++) {
      seen += this.buckets[i];
      if (seen >= rank) return (i + 1) / 10; // upper edge of the bucket
    }
    const above = this.above.slice().sort((a, b) => a - b);
    return above[Math.min(above.length - 1, rank - seen - 1)];
  }
}

// Tag sets built once (an object per message would cost the VU's garbage collector).
const TAGS = {};
for (const format of ["json", "binary"]) {
  TAGS[format] = { format };
  for (const kind of ["snapshot", "delta", "state"]) TAGS[`${format}:${kind}`] = { format, kind };
}

function socket(n, token, closeAt, done) {
  const format = FORMAT === "mixed" ? (n % 2 ? "binary" : "json") : FORMAT;
  const binary = format === "binary";
  const tags = TAGS[format];
  for (const counter of [errors, gaps, unrecovered]) counter.add(0, tags); // thresholds need data
  const started = Date.now();
  const ws = new WebSocket(WS_URL, null, {
    headers: { Authorization: `Bearer ${token}`, "Sec-WebSocket-Protocol": PROTOCOLS[format] },
    tags,
  });
  ws.binaryType = "arraybuffer";
  const last = new Map(); // match -> last sequence seen
  const pending = new Set(); // matches with a hole, snapshot requested
  const histogram = new SocketHistogram();
  let streamed = 0;
  let snapshotSeen = false;
  let closing = false;
  let failed = false;
  let finished = false;

  const fail = (reason) => {
    if (closing || failed) return;
    failed = true;
    errors.add(1, { ...tags, reason });
  };
  const finish = () => {
    if (finished) return;
    finished = true;
    if (histogram.count) connectionP99.add(histogram.p99(), tags);
    if (pending.size) unrecovered.add(pending.size, tags);
    done();
  };

  ws.onopen = () => {
    opened.add(1, tags);
    ws.send(subscribe(binary, MATCH_IDS));
    setTimeout(
      () => {
        closing = true;
        ws.close();
      },
      Math.max(0, closeAt - Date.now()),
    );
  };
  ws.onmessage = (e) => {
    let m;
    try {
      m = binary ? decodeBinary(e.data) : decodeJsonFast(e.data);
    } catch (error) {
      fail("decode");
      return;
    }
    messages.add(1, tags);
    if (m.kind === "heartbeat") return;
    if (m.kind === "error") {
      if (m.code === "UNKNOWN_MATCH")
        pending.delete(m.matchId); // the match ended meanwhile
      else fail(`server_${m.code}`);
      return;
    }
    if (m.kind === "snapshot") {
      if (!snapshotSeen) {
        snapshotSeen = true;
        firstSnapshot.add(e.timestamp - started, tags);
      }
      last.set(m.matchId, m.sequence);
      pending.delete(m.matchId);
    } else {
      const previous = last.get(m.matchId);
      if (previous !== undefined && m.sequence <= previous) return; // already seen
      if (previous !== undefined && m.sequence !== previous + 1) {
        gaps.add(1, tags);
        pending.add(m.matchId);
        ws.send(snapshotRequest(binary, m.matchId));
      }
      last.set(m.matchId, m.sequence);
    }
    if (m.createdMs !== null) {
      const ms = e.timestamp - m.createdMs;
      histogram.add(ms);
      streamed += 1;
      if (streamed % SAMPLE_EVERY === 0) latency.add(ms, TAGS[`${format}:${m.kind}`]);
    }
  };
  ws.onerror = () => fail("error");
  ws.onclose = (e) => {
    if (!closing) fail(`close_${e.code}`);
    finish();
  };
}

export default async function (data) {
  const first = (exec.vu.idInTest - 1) * PER_VU;
  const count = Math.min(PER_VU, CONNS - first);
  const spacingMs = (RAMP_S * 1000) / CONNS; // even opening pace across all VUs
  const t0 = data.closeAt - (RAMP_S + HOLD_S) * 1000;
  await Promise.all(
    Array.from(
      { length: count },
      (_, i) =>
        new Promise((resolve) => {
          const n = first + i;
          const wait = Math.max(0, t0 + n * spacingMs - Date.now());
          setTimeout(
            () => socket(n, data.tokens[n % data.tokens.length], data.closeAt, resolve),
            wait,
          );
        }),
    ),
  );
}

export function handleSummary(data) {
  const out = { stdout: summaryText(data) };
  if (__ENV.RESULT) out[__ENV.RESULT] = JSON.stringify(data, null, 1);
  return out;
}

function summaryText(data) {
  const lines = [];
  const metric = (name) => data.metrics[name];
  for (const name of ["event_to_client", "connection_p99", "time_to_first_snapshot"]) {
    const v = metric(name) && metric(name).values;
    if (v) {
      lines.push(
        `${name.padEnd(24)} n=${v.count} p50=${v.med.toFixed(3)} p99=${v["p(99)"].toFixed(3)} ` +
          `p99.9=${v["p(99.9)"].toFixed(3)} max=${v.max.toFixed(3)} ms`,
      );
    }
  }
  for (const name of [
    "ws_opened",
    "ws_messages",
    "ws_errors",
    "sequence_gaps",
    "unrecovered_gaps",
  ]) {
    const v = metric(name) && metric(name).values;
    lines.push(`${name.padEnd(24)} ${v ? v.count : 0}`);
  }
  for (const [name, m] of Object.entries(data.metrics)) {
    for (const [threshold, result] of Object.entries(m.thresholds || {})) {
      lines.push(`threshold ${name} ${threshold}: ${result.ok ? "ok" : "FAILED"}`);
    }
  }
  return `${lines.join("\n")}\n`;
}
