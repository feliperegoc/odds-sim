"""The k6 message reader (tests/load/lib/messages.js) against the real contract: messages are
encoded here with the generated Protobuf bindings, in both WebSocket formats, and the k6
self-test (tests/load/selftest.js) must read back exactly what was written. Needs Docker."""

import json
import subprocess
import uuid
from pathlib import Path

from google.protobuf.json_format import MessageToDict
from google.protobuf.timestamp_pb2 import Timestamp

from oddsim.v1 import distribution_pb2 as pb
from tests.infra.conftest import REPO_ROOT

K6_IMAGE = "grafana/k6:2.4.0"


def _ts(seconds: int, nanos: int) -> Timestamp:
    return Timestamp(seconds=seconds, nanos=nanos)


def _cases() -> list[tuple[str, pb.ServerMessage, dict[str, object]]]:
    m = str(uuid.uuid4())
    created = _ts(1_797_089_063, 66_494_123)
    created_ms = 1_797_089_063_000 + 66.494123
    big = 2**40 + 3  # sequences above 32 bits stay exact
    return [
        ("delta", pb.ServerMessage(delta=pb.OddsDelta(
            match_id=m, sequence=big, source_event_id="e-1", source_event_created_at=created,
            selections=[pb.ClientSelection(selection_id="HOME", odds=2.1, withdrawn=False)],
        )), {"kind": "delta", "matchId": m, "sequence": big, "createdMs": created_ms}),
        ("state", pb.ServerMessage(state_change=pb.MatchStateChange(
            match_id=m, sequence=7, state=2, reason=1, changed_at=_ts(1, 2),
            source_event_created_at=created,
        )), {"kind": "state", "matchId": m, "sequence": 7, "createdMs": created_ms}),
        ("stream-snapshot", pb.ServerMessage(snapshot=pb.ClientMatchSnapshot(
            match_id=m, sequence=9, state=1, source_event_created_at=created,
            selections=[pb.ClientSelection(selection_id="DRAW", odds=3.3)] * 3,
        )), {"kind": "snapshot", "matchId": m, "sequence": 9, "createdMs": created_ms}),
        ("subscribe-snapshot", pb.ServerMessage(snapshot=pb.ClientMatchSnapshot(
            match_id=m, sequence=1, state=1,
        )), {"kind": "snapshot", "matchId": m, "sequence": 1, "createdMs": None}),
        ("heartbeat", pb.ServerMessage(heartbeat=pb.Heartbeat(server_time=created)),
         {"kind": "heartbeat", "matchId": "", "sequence": 0, "createdMs": None}),
        ("error", pb.ServerMessage(error=pb.Error(code=2, message="unknown", match_id=m)),
         {"kind": "error", "matchId": m, "sequence": 0, "createdMs": None,
          "code": "UNKNOWN_MATCH"}),
    ]  # fmt: skip


def test_the_k6_reader_matches_the_protobuf_contract(tmp_path: Path) -> None:
    cases = []
    for name, message, expected in _cases():
        expected = {"code": None, **expected}
        (tmp_path / f"{name}.bin").write_bytes(message.SerializeToString())
        # Compact, fields in number order: what the API sends (pbjson), which the fast
        # reader relies on.
        compact = json.dumps(MessageToDict(message), separators=(",", ":"))
        (tmp_path / f"{name}.json").write_text(compact)
        cases += [
            {"file": f"{name}.bin", "format": "binary", "expected": expected},
            {"file": f"{name}.json", "format": "json", "expected": expected},
        ]
    (tmp_path / "cases.json").write_text(json.dumps(cases))
    match_id = str(uuid.uuid4())
    subscribe = pb.ClientMessage(subscribe=pb.Subscribe())
    request = pb.ClientMessage(snapshot_request=pb.SnapshotRequest(match_id=match_id))
    # Enough ids for a multi-byte length (a load round has hundreds of matches).
    ids = [str(uuid.uuid4()) for _ in range(300)]
    subscribe_ids = pb.ClientMessage(subscribe=pb.Subscribe(match_ids=ids))
    (tmp_path / "requests.json").write_text(json.dumps({
        "match_id": match_id,
        "subscribe_all_binary": subscribe.SerializeToString().hex(),
        "subscribe_all_json": json.dumps(MessageToDict(subscribe), separators=(",", ":")),
        "snapshot_request_binary": request.SerializeToString().hex(),
        "snapshot_request_json": json.dumps(MessageToDict(request), separators=(",", ":")),
        "match_ids": ids,
        "subscribe_ids_binary": subscribe_ids.SerializeToString().hex(),
        "subscribe_ids_json": json.dumps(MessageToDict(subscribe_ids), separators=(",", ":")),
    }))  # fmt: skip
    tmp_path.chmod(0o755)
    for path in tmp_path.iterdir():
        path.chmod(0o644)
    result = subprocess.run(
        ["docker", "run", "--rm", "-v", f"{REPO_ROOT / 'tests' / 'load'}:/scripts:ro",
         "-v", f"{tmp_path}:/fixtures:ro", K6_IMAGE, "run", "-q", "/scripts/selftest.js"],
        capture_output=True, text=True, timeout=120,
    )  # fmt: skip
    output = result.stdout[-3000:] + result.stderr[-3000:]
    assert result.returncode == 0, output
    assert f"selftest ok: {len(cases)} messages, 6 requests" in output, output
