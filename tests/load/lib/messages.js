// Reading and writing the WebSocket messages of proto/oddsim/v1/distribution.proto in k6,
// which has no Protobuf library: a minimal decoder that reads only what the load tests need
// (kind, match, sequence, source event time, error code) and skips every other field.
// Canonical JSON frames are parsed with JSON.parse.

const KINDS = { 1: "snapshot", 2: "delta", 3: "state", 4: "heartbeat", 5: "error" };
// Field number of source_event_created_at in each payload.
const CREATED_FIELD = { snapshot: 5, delta: 5, state: 6 };
const ERROR_CODES = {
  0: "UNSPECIFIED",
  1: "BAD_REQUEST",
  2: "UNKNOWN_MATCH",
  3: "TOKEN_EXPIRED",
  4: "SLOW_CONSUMER",
};

class Reader {
  constructor(bytes, start = 0, end = bytes.length) {
    this.bytes = bytes;
    this.pos = start;
    this.end = end;
  }

  done() {
    return this.pos >= this.end;
  }

  varint() {
    let value = 0;
    let scale = 1;
    for (;;) {
      const b = this.bytes[this.pos++];
      value += (b & 0x7f) * scale; // multiplication keeps 53 bits exact (no 32-bit shifts)
      if (b < 0x80) return value;
      scale *= 128;
    }
  }

  skip(wireType) {
    if (wireType === 0) this.varint();
    else if (wireType === 1) this.pos += 8;
    else if (wireType === 2) {
      const length = this.varint(); // read before moving: `pos += varint()` reads pos first
      this.pos += length;
    } else if (wireType === 5) this.pos += 4;
    else throw new Error(`unsupported wire type ${wireType}`);
  }

  // [field, wireType] of the next field.
  tag() {
    const tag = this.varint();
    return [Math.floor(tag / 8), tag % 8];
  }

  // A length-delimited field as a sub-reader.
  sub() {
    const length = this.varint();
    const reader = new Reader(this.bytes, this.pos, this.pos + length);
    this.pos += length;
    return reader;
  }

  ascii() {
    const r = this.sub();
    let s = "";
    for (let i = r.pos; i < r.end; i++) s += String.fromCharCode(this.bytes[i]);
    return s;
  }
}

// google.protobuf.Timestamp as milliseconds since the epoch (with the fraction).
function timestampMs(reader) {
  let seconds = 0;
  let nanos = 0;
  while (!reader.done()) {
    const [field, wire] = reader.tag();
    if (field === 1 && wire === 0) seconds = reader.varint();
    else if (field === 2 && wire === 0) nanos = reader.varint();
    else reader.skip(wire);
  }
  return seconds * 1000 + nanos / 1e6;
}

// { kind, matchId, sequence, createdMs, code } of a binary ServerMessage.
export function decodeBinary(buffer) {
  const top = new Reader(new Uint8Array(buffer));
  const out = { kind: "unknown", matchId: "", sequence: 0, createdMs: null, code: null };
  while (!top.done()) {
    const [field, wire] = top.tag();
    const kind = KINDS[field];
    if (!kind || wire !== 2) {
      top.skip(wire);
      continue;
    }
    out.kind = kind;
    const body = top.sub();
    while (!body.done()) {
      const [f, w] = body.tag();
      if (kind === "heartbeat") body.skip(w);
      else if (kind === "error") {
        if (f === 1 && w === 0) out.code = ERROR_CODES[body.varint()] || "UNSPECIFIED";
        else if (f === 3 && w === 2) out.matchId = body.ascii();
        else body.skip(w);
      } else if (f === 1 && w === 2) out.matchId = body.ascii();
      else if (f === 2 && w === 0) out.sequence = body.varint();
      else if (f === CREATED_FIELD[kind] && w === 2) out.createdMs = timestampMs(body.sub());
      else body.skip(w);
    }
  }
  return out;
}

// RFC 3339 with up to nanoseconds ("2026-12-12T15:24:23.066494123Z") to epoch milliseconds.
export function rfc3339Ms(text) {
  const dot = text.indexOf(".");
  if (dot < 0) return Date.parse(text);
  const zone = text.search(/([Zz]|[+-]\d\d:\d\d)$/);
  const fraction = text.slice(dot + 1, zone);
  const whole = Date.parse(text.slice(0, dot) + text.slice(zone));
  return whole + Number(`0.${fraction}`) * 1000;
}

const JSON_KINDS = {
  snapshot: "snapshot",
  delta: "delta",
  stateChange: "state",
  heartbeat: "heartbeat",
  error: "error",
};

// The same view of a canonical JSON ServerMessage.
export function decodeJson(text) {
  const message = JSON.parse(text);
  const key = Object.keys(message)[0];
  const body = message[key] || {};
  const kind = JSON_KINDS[key] || "unknown";
  return {
    kind,
    matchId: body.matchId || "",
    sequence: Number(body.sequence || 0),
    createdMs: body.sourceEventCreatedAt ? rfc3339Ms(body.sourceEventCreatedAt) : null,
    code: kind === "error" ? String(body.code || "").replace("ERROR_CODE_", "") : null,
  };
}

function varintBytes(value) {
  const out = [];
  while (value >= 0x80) {
    out.push((value % 128) | 0x80);
    value = Math.floor(value / 128);
  }
  out.push(value);
  return out;
}

function lengthDelimited(field, bytes) {
  return [field * 8 + 2, ...varintBytes(bytes.length), ...bytes];
}

const FAST_KINDS = [
  ['{"delta":', "delta"],
  ['{"stateChange":', "state"],
  ['{"snapshot":', "snapshot"],
  ['{"heartbeat":', "heartbeat"],
  ['{"error":', "error"],
];

function stringField(text, key) {
  const start = text.indexOf(key);
  if (start < 0) return null;
  const from = start + key.length;
  return text.slice(from, text.indexOf('"', from));
}

// decodeJson without JSON.parse, for the load test: a busy socket reads tens of messages per
// second and parsing whole snapshots costs the k6 CPU the measurement needs. Canonical JSON
// writes fields in field-number order, so the first "matchId" is the message's own (the
// selections' market keys come after it). The self-test checks it against decodeJson.
export function decodeJsonFast(text) {
  let kind = "unknown";
  for (const [prefix, name] of FAST_KINDS) {
    if (text.startsWith(prefix)) {
      kind = name;
      break;
    }
  }
  if (kind === "heartbeat" || kind === "unknown") {
    return { kind, matchId: "", sequence: 0, createdMs: null, code: null };
  }
  const created = stringField(text, '"sourceEventCreatedAt":"');
  const code = kind === "error" ? stringField(text, '"code":"') : null;
  return {
    kind,
    matchId: stringField(text, '"matchId":"') || "",
    sequence: Number(stringField(text, '"sequence":"') || 0),
    createdMs: created ? rfc3339Ms(created) : null,
    code: code === null ? null : code.replace("ERROR_CODE_", ""),
  };
}

// ClientMessage { subscribe { match_ids } }; no ids = every live match.
export function subscribe(binary, matchIds = []) {
  if (!binary) return JSON.stringify({ subscribe: matchIds.length ? { matchIds } : {} });
  const inner = [];
  for (const id of matchIds) {
    inner.push(
      ...lengthDelimited(
        1,
        Array.from(id, (c) => c.charCodeAt(0)),
      ),
    );
  }
  return new Uint8Array(lengthDelimited(1, inner)).buffer;
}

// ClientMessage { subscribe {} }: every live match.
export function subscribeAll(binary) {
  return subscribe(binary, []);
}

// ClientMessage { snapshot_request { match_id } } (match ids are ASCII UUIDs, < 128 bytes).
export function snapshotRequest(binary, matchId) {
  if (!binary) return JSON.stringify({ snapshotRequest: { matchId } });
  const bytes = [0x12, matchId.length + 2, 0x0a, matchId.length];
  for (let i = 0; i < matchId.length; i++) bytes.push(matchId.charCodeAt(i));
  return new Uint8Array(bytes).buffer;
}
