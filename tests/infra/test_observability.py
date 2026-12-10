"""grafana/otel-lgtm is up and accepts OTLP data (profile `obs`)."""

import json
import os
import time
import urllib.error
import urllib.request

import pytest

from infra_tools import InfraSettings

pytestmark = pytest.mark.skipif(
    "obs" not in os.environ.get("PROFILES", "obs").split(),
    reason="observability profile not started",
)


def test_grafana_is_healthy(settings: InfraSettings) -> None:
    url = f"http://{settings.infra_host}:{settings.grafana_port}/api/health"
    with urllib.request.urlopen(url, timeout=5) as response:
        assert json.load(response)["database"] == "ok"


def test_otlp_http_accepts_a_trace(settings: InfraSettings) -> None:
    now = time.time_ns()
    span = {
        "traceId": os.urandom(16).hex(),
        "spanId": os.urandom(8).hex(),
        "name": "infra-test",
        "kind": 1,
        "startTimeUnixNano": str(now - 1_000_000),
        "endTimeUnixNano": str(now),
    }
    payload = {
        "resourceSpans": [
            {
                "resource": {
                    "attributes": [{"key": "service.name", "value": {"stringValue": "infra-test"}}]
                },
                "scopeSpans": [{"spans": [span]}],
            }
        ]
    }
    request = urllib.request.Request(
        f"http://{settings.infra_host}:{settings.otlp_http_port}/v1/traces",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            assert response.status == 200
    except urllib.error.HTTPError as error:  # pragma: no cover - diagnostic
        pytest.fail(f"OTLP rejected the trace: {error.code} {error.read()!r}")
