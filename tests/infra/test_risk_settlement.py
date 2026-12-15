"""Risk and settlement service: state per match, rebuilt on restart (ADR 0012)."""

import asyncio
import json
import time
import urllib.error
import urllib.request
import uuid

import psycopg
import pytest

from feed_simulator.adapters.clock import SystemClock
from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.app.runner import plan_fixtures, run_matches
from infra_tools import InfraSettings
from tests.infra.conftest import run_compose

pytestmark = pytest.mark.integration

RISK_URL = "http://localhost:9300"
EVENTS = "match.events"


def _get(path: str) -> tuple[int, dict]:  # type: ignore[type-arg]
    try:
        with urllib.request.urlopen(f"{RISK_URL}{path}", timeout=5) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, {}


def _wait_ready(timeout: float = 120) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if _get("/health")[1].get("ready"):
                return
        except OSError:
            pass
        time.sleep(0.5)
    pytest.fail("risk-settlement did not become ready")


def _wait_match(
    match_id: str, phase: str, state: str = "MARKET_STATE_CLOSED", timeout: float = 30
) -> dict:  # type: ignore[type-arg]
    """The feed's end and the engine's command arrive on different topics: wait for both."""
    deadline = time.monotonic() + timeout
    body: dict = {}  # type: ignore[type-arg]
    while time.monotonic() < deadline:
        status, body = _get(f"/internal/matches/{match_id}")
        if status == 200 and body.get("phase") == phase and body.get("state") == state:
            return body
        time.sleep(0.3)
    pytest.fail(f"match {match_id} never reached {phase}: {body}")


@pytest.fixture(scope="module", autouse=True)
def risk(compose: list[str]) -> None:
    run_compose(
        compose, "--profile", "engine", "--profile", "risk", "up", "-d", "--wait",
        "pricing-engine", "risk-settlement", timeout=900,
    )  # fmt: skip
    _wait_ready()


def _play_one_match(settings: InfraSettings, minutes: int = 4) -> tuple[str, int, int]:
    league = load_league(DEFAULT_LEAGUE_PATH, minutes_override=minutes)
    fixtures = plan_fixtures(league, 1, seed=707, run_id=f"risk-{uuid.uuid4()}")
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    stats = asyncio.run(
        run_matches(
            fixtures, league.rules, publisher, SystemClock(), speed=100, pre_match_seconds=1
        )
    )
    assert stats.completed + stats.abandoned == 1
    return fixtures[0].match_id, stats.home_goals, stats.away_goals


def test_risk_follows_a_match_and_records_it(settings: InfraSettings) -> None:
    match_id, home, away = _play_one_match(settings)
    body = _wait_match(match_id, "FINISHED")
    assert (body["home_goals"], body["away_goals"]) == (home, away)
    assert body["played"] >= 22
    assert body["priced_selections"] > 0

    with psycopg.connect(settings.postgres_dsn()) as conn:
        row = conn.execute(
            "SELECT home_team, away_team, status::text, home_score, away_score "
            "FROM matches WHERE id = %s",
            (match_id,),
        ).fetchone()
    assert row is not None, "risk creates the match row the bets point to"
    assert row[0] and row[1] and row[0] != row[1]
    assert row[2:] == ("FINISHED", home, away)


def test_risk_rebuilds_match_state_after_restart(
    settings: InfraSettings, compose: list[str]
) -> None:
    match_id, home, away = _play_one_match(settings)
    before = _wait_match(match_id, "FINISHED")

    run_compose(compose, "--profile", "risk", "restart", "risk-settlement", timeout=120)
    _wait_ready()
    after = _wait_match(match_id, "FINISHED", timeout=5)
    assert after == before
    assert (after["home_goals"], after["away_goals"]) == (home, away)


def test_unknown_match_is_404() -> None:
    assert _get(f"/internal/matches/{uuid.uuid4()}")[0] == 404
