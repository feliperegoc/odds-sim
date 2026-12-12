"""Client credentials, per-client config and per-client odds of the distribution API
(ADR 0011, items 5 and 8; rule 7). Profiles `engine` and `api`; needs a trained model."""

import base64
import json
import secrets
import urllib.error
import urllib.parse
import urllib.request
import uuid
from collections import defaultdict
from collections.abc import Iterator
from dataclasses import dataclass

import psycopg
import pytest
from argon2 import PasswordHasher

from feed_simulator.adapters.kafka import KafkaEventPublisher
from infra_tools import InfraSettings
from tests.infra.matches import EVENTS, start_match
from tests.infra.test_distribution_api import API, _converged, _up, _validate


@dataclass(frozen=True)
class Client:
    id: str
    code: str
    secret: str
    margin: float
    catalog: tuple[str, ...]


def _call(method: str, path: str, *, token: str | None = None, form: dict[str, str] | None = None,
          basic: tuple[str, str] | None = None) -> tuple[int, dict]:  # type: ignore[type-arg]  # fmt: skip
    data = urllib.parse.urlencode(form).encode() if form is not None else None
    request = urllib.request.Request(f"{API}{path}", data=data, method=method)
    if form is not None:
        request.add_header("Content-Type", "application/x-www-form-urlencoded")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    if basic:
        pair = base64.b64encode(f"{basic[0]}:{basic[1]}".encode()).decode()
        request.add_header("Authorization", f"Basic {pair}")
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        body = error.read()
        return error.code, json.loads(body) if body else {}


@pytest.fixture
def clients(settings: InfraSettings) -> Iterator[list[Client]]:
    """Two fake sportsbooks with different margins and catalogs, removed after the test."""
    made = [
        Client(str(uuid.uuid4()), f"low-{secrets.token_hex(4)}", secrets.token_urlsafe(24), 0.03,
               ("MATCH_RESULT", "TOTAL_GOALS")),
        Client(str(uuid.uuid4()), f"high-{secrets.token_hex(4)}", secrets.token_urlsafe(24), 0.10,
               ("MATCH_RESULT",)),
    ]  # fmt: skip
    hasher = PasswordHasher()
    with psycopg.connect(settings.postgres_dsn(), autocommit=True) as conn:
        for c in made:
            conn.execute(
                "INSERT INTO clients (id, code, name, margin, margin_method, odds_tolerance,"
                " live_bet_delay_ms, max_stake_minor, exposure_cap_minor, currency)"
                " VALUES (%s, %s, %s, %s, 'PROPORTIONAL', 0.02, 3000, 100000, 1000000, 'BRL')",
                (c.id, c.code, f"Sportsbook {c.code}", c.margin),
            )
            for market in c.catalog:
                conn.execute("INSERT INTO client_catalog VALUES (%s, %s)", (c.id, market))
            conn.execute(
                "INSERT INTO client_credentials (client_id, secret_hash) VALUES (%s, %s)",
                (c.id, hasher.hash(c.secret)),
            )
        yield made
        conn.execute("DELETE FROM clients WHERE id = ANY(%s)", ([c.id for c in made],))


def _token(client: Client) -> str:
    status, body = _call("POST", "/oauth/token", form={
        "grant_type": "client_credentials", "client_id": client.id, "client_secret": client.secret,
    })  # fmt: skip
    assert status == 200, body
    _validate(body, "/oauth/token", method="post")
    assert body["token_type"] == "Bearer" and body["expires_in"] == 900
    return str(body["access_token"])


def test_tokens_only_for_the_right_secret(compose: list[str], clients: list[Client]) -> None:
    _up(compose)
    low = clients[0]
    _token(low)
    status, _ = _call("POST", "/oauth/token", basic=(low.id, low.secret),
                      form={"grant_type": "client_credentials"})  # fmt: skip
    assert status == 200, "HTTP Basic client authentication is accepted too"
    for form in (
        {"grant_type": "client_credentials", "client_id": low.id, "client_secret": "wrong"},
        {"grant_type": "client_credentials", "client_id": str(uuid.uuid4()), "client_secret": "x"},
        {"grant_type": "password", "client_id": low.id, "client_secret": low.secret},
    ):
        status, body = _call("POST", "/oauth/token", form=form)
        assert status in (400, 401), (form, status)
        assert "error" in body
    status, jwks = _call("GET", "/.well-known/jwks.json")
    assert status == 200 and jwks["keys"][0]["crv"] == "Ed25519"


def test_each_client_sees_only_its_own_config(compose: list[str], clients: list[Client]) -> None:
    _up(compose)
    low, high = clients
    token = _token(low)
    status, config = _call("GET", f"/clients/{low.id}/config", token=token)
    assert status == 200
    _validate(config, "/clients/{client_id}/config")
    assert config["margin"] == pytest.approx(0.03)
    assert sorted(config["catalog"]) == sorted(low.catalog)
    assert _call("GET", f"/clients/{high.id}/config", token=token)[0] == 403
    assert _call("GET", f"/clients/{low.id}/config")[0] == 401
    assert _call("GET", f"/clients/{low.id}/config", token=token[:-4] + "AAAA")[0] == 401


def test_two_clients_get_their_own_margins_and_catalogs(
    settings: InfraSettings, compose: list[str], clients: list[Client]
) -> None:
    _up(compose)
    match_id = str(uuid.uuid4())
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    start_match(publisher, match_id)
    _converged(settings, match_id)
    odds: dict[str, dict[tuple[str, float, str], float]] = {}
    for client in clients:
        status, body = _call("GET", f"/markets?match_id={match_id}", token=_token(client))
        assert status == 200, body
        _validate(body, "/markets")
        # Same canonical Protobuf JSON as the WebSocket snapshot (ClientMatchSnapshot).
        assert body["matchId"] == match_id and int(body["sequence"]) >= 1
        markets: dict[tuple[str, float], list[float]] = defaultdict(list)
        odds[client.code] = {}
        for s in body["selections"]:
            if s.get("withdrawn"):  # no odds field: canonical JSON omits defaults
                continue
            market = s["market"]["marketType"].removeprefix("MARKET_TYPE_")
            line = s["market"].get("line", 0.0)
            assert market in client.catalog
            assert s["odds"] >= 1.01
            markets[(market, line)].append(s["odds"])
            odds[client.code][(market, line, s["selectionId"])] = s["odds"]
        for prices in markets.values():
            if min(prices) > 1.01:  # the odds floor did not bind
                assert sum(1 / o for o in prices) == pytest.approx(1 + client.margin, abs=1e-6)
    low, high = (odds[c.code] for c in clients)
    shared = set(low) & set(high)
    assert shared and all(low[k] > high[k] for k in shared), "the 3% client pays more than the 10%"
    assert any(k[0] == "TOTAL_GOALS" for k in low) and not any(k[0] == "TOTAL_GOALS" for k in high)
    assert _call("GET", f"/markets?match_id={uuid.uuid4()}", token=_token(clients[0]))[0] == 404
