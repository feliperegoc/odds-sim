// Checks lib/messages.js against messages encoded by the real Protobuf bindings
// (tests/infra/test_load_messages.py writes them to /fixtures). Everything runs in setup():
// an exception there aborts k6 with a non-zero exit code (one in default() would not).
import {
  decodeBinary,
  decodeJson,
  decodeJsonFast,
  snapshotRequest,
  subscribe,
  subscribeAll,
} from "./lib/messages.js";

const cases = JSON.parse(open("/fixtures/cases.json"));
const payloads = cases.map((c) =>
  c.format === "binary" ? open(`/fixtures/${c.file}`, "b") : open(`/fixtures/${c.file}`),
);
const requests = JSON.parse(open("/fixtures/requests.json"));

export const options = { iterations: 1, vus: 1 };

function hex(buffer) {
  return Array.from(new Uint8Array(buffer), (b) => b.toString(16).padStart(2, "0")).join("");
}

function same(got, expected) {
  return (
    got.kind === expected.kind &&
    got.matchId === expected.matchId &&
    got.sequence === expected.sequence &&
    got.code === expected.code &&
    (expected.createdMs === null
      ? got.createdMs === null
      : got.createdMs !== null && Math.abs(got.createdMs - expected.createdMs) < 1e-3)
  );
}

export function setup() {
  const wrong = [];
  cases.forEach((c, i) => {
    let got;
    try {
      got = c.format === "binary" ? decodeBinary(payloads[i]) : decodeJson(payloads[i]);
    } catch (error) {
      got = { error: String(error) };
    }
    if (!same(got, c.expected)) {
      wrong.push(`${c.file}: got ${JSON.stringify(got)}, expected ${JSON.stringify(c.expected)}`);
    }
    if (c.format === "json") {
      const fast = decodeJsonFast(payloads[i]);
      if (!same(fast, c.expected)) {
        wrong.push(
          `${c.file} (fast): got ${JSON.stringify(fast)}, expected ${JSON.stringify(c.expected)}`,
        );
      }
    }
  });
  const encoded = {
    subscribe_all_binary: hex(subscribeAll(true)),
    subscribe_all_json: JSON.stringify(JSON.parse(subscribeAll(false))),
    snapshot_request_binary: hex(snapshotRequest(true, requests.match_id)),
    snapshot_request_json: JSON.stringify(JSON.parse(snapshotRequest(false, requests.match_id))),
    subscribe_ids_binary: hex(subscribe(true, requests.match_ids)),
    subscribe_ids_json: JSON.stringify(JSON.parse(subscribe(false, requests.match_ids))),
  };
  for (const [name, value] of Object.entries(encoded)) {
    if (value !== requests[name]) wrong.push(`${name}: got ${value}, expected ${requests[name]}`);
  }
  if (wrong.length)
    throw new Error(`k6 message reader differs from Protobuf:\n${wrong.join("\n")}`);
  console.log(`selftest ok: ${cases.length} messages, ${Object.keys(encoded).length} requests`);
}

export default function () {}
