"""grafana/otel-lgtm is up and accepts OTLP data (profile `obs`)."""

import base64
import json
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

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


DASHBOARDS = Path(__file__).parents[2] / "infra" / "otel" / "dashboards"


@pytest.mark.parametrize("file", sorted(p.name for p in DASHBOARDS.glob("*.json")))
def test_every_dashboard_is_loaded_and_its_queries_run(settings: InfraSettings, file: str) -> None:
    """Grafana provisions the versioned dashboards, and Prometheus accepts every query in them
    (a renamed metric shows up as an empty panel, not an error; a broken query fails here)."""
    dashboard = json.loads((DASHBOARDS / file).read_text())
    base = f"http://{settings.infra_host}:{settings.grafana_port}"
    auth = base64.b64encode(b"admin:admin").decode()
    deadline = time.monotonic() + 30  # provisioning rescans the folder periodically
    while True:
        try:
            with urllib.request.urlopen(urllib.request.Request(
                f"{base}/api/dashboards/uid/{dashboard['uid']}",
                headers={"Authorization": f"Basic {auth}"}), timeout=5) as response:  # fmt: skip
                assert json.load(response)["dashboard"]["title"] == dashboard["title"]
                break
        except urllib.error.HTTPError:
            if time.monotonic() > deadline:
                raise
            time.sleep(2)
    for panel in dashboard["panels"]:
        for target in panel.get("targets", []):
            query = urllib.parse.urlencode({"query": target["expr"]})
            url = f"{base}/api/datasources/proxy/uid/prometheus/api/v1/query?{query}"
            request = urllib.request.Request(url, headers={"Authorization": f"Basic {auth}"})
            with urllib.request.urlopen(request, timeout=5) as response:
                assert json.load(response)["status"] == "success", (panel["title"], target)
