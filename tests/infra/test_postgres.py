"""Postgres migrations and the invariants enforced by the schema."""

import uuid

import psycopg
import pytest
from psycopg import errors

from infra_tools import InfraSettings
from tests.infra.conftest import run_compose

EXPECTED_TABLES = {
    "clients",
    "client_catalog",
    "client_credentials",
    "bettors",
    "matches",
    "markets",
    "bets",
    "ledger_entries",
}


def _tables(settings: InfraSettings) -> set[str]:
    with psycopg.connect(settings.postgres_dsn()) as conn:
        rows = conn.execute(
            "SELECT table_name FROM information_schema.tables WHERE table_schema = 'public'"
        ).fetchall()
    return {row[0] for row in rows} - {"schema_migrations"}


def test_migrations_go_down_and_up_cleanly(settings: InfraSettings, compose: list[str]) -> None:
    run_compose(compose, "run", "--rm", "migrate", "down", "-all")
    assert _tables(settings) == set()

    run_compose(compose, "run", "--rm", "migrate", "up")
    assert _tables(settings) == EXPECTED_TABLES

    version = run_compose(compose, "run", "--rm", "migrate", "version")
    assert version.stderr.strip().splitlines()[-1] == "7"


# --------------------------------------------------------------------------- fixtures


def _client(conn: psycopg.Connection) -> uuid.UUID:
    row = conn.execute(
        """
        INSERT INTO clients (code, name, margin, odds_tolerance, live_bet_delay_ms,
                             max_stake_minor, exposure_cap_minor, currency)
        VALUES (%s, 'Test Book', 0.06, 0.02, 3000, 100000, 1000000, 'EUR')
        RETURNING id
        """,
        (f"book-{uuid.uuid4().hex[:8]}",),
    ).fetchone()
    assert row is not None
    return row[0]


def _bettor(conn: psycopg.Connection, client_id: uuid.UUID) -> uuid.UUID:
    row = conn.execute(
        "INSERT INTO bettors (client_id, external_ref) VALUES (%s, %s) RETURNING id",
        (client_id, uuid.uuid4().hex),
    ).fetchone()
    assert row is not None
    return row[0]


def _market(conn: psycopg.Connection) -> uuid.UUID:
    match = conn.execute(
        "INSERT INTO matches (home_team, away_team, kickoff_at) "
        "VALUES ('Home FC', 'Away FC', now()) RETURNING id"
    ).fetchone()
    assert match is not None
    market = conn.execute(
        "INSERT INTO markets (match_id, market_type) VALUES (%s, 'MATCH_RESULT') RETURNING id",
        (match[0],),
    ).fetchone()
    assert market is not None
    return market[0]


def _ledger_leg(
    conn: psycopg.Connection,
    tx: uuid.UUID,
    client_id: uuid.UUID,
    account: str,
    amount: int,
    bettor_id: uuid.UUID | None = None,
) -> None:
    conn.execute(
        """
        INSERT INTO ledger_entries (transaction_id, client_id, account, bettor_id, kind,
                                    amount_minor, currency)
        VALUES (%s, %s, %s, %s, 'DEPOSIT', %s, 'EUR')
        """,
        (tx, client_id, account, bettor_id, amount),
    )


# --------------------------------------------------------------------------- ledger


def test_balanced_ledger_transaction_commits(settings: InfraSettings) -> None:
    with psycopg.connect(settings.postgres_dsn()) as conn:
        client_id = _client(conn)
        bettor_id = _bettor(conn, client_id)
        tx = uuid.uuid4()
        _ledger_leg(conn, tx, client_id, "BETTOR_WALLET", 5_000, bettor_id)
        _ledger_leg(conn, tx, client_id, "HOUSE", -5_000)
        conn.commit()
        total = conn.execute(
            "SELECT sum(amount_minor) FROM ledger_entries WHERE transaction_id = %s", (tx,)
        ).fetchone()
    assert total == (0,)


def test_unbalanced_ledger_transaction_is_rejected_at_commit(settings: InfraSettings) -> None:
    with psycopg.connect(settings.postgres_dsn()) as conn:
        client_id = _client(conn)
        bettor_id = _bettor(conn, client_id)
        _ledger_leg(conn, uuid.uuid4(), client_id, "BETTOR_WALLET", 5_000, bettor_id)
        with pytest.raises(errors.CheckViolation, match="does not balance"):
            conn.commit()


@pytest.mark.parametrize(
    "statement",
    [
        "UPDATE ledger_entries SET amount_minor = amount_minor * 2",
        "DELETE FROM ledger_entries",
        "TRUNCATE ledger_entries",
    ],
)
def test_ledger_is_append_only(settings: InfraSettings, statement: str) -> None:
    with psycopg.connect(settings.postgres_dsn()) as conn:
        client_id = _client(conn)
        bettor_id = _bettor(conn, client_id)
        tx = uuid.uuid4()
        _ledger_leg(conn, tx, client_id, "BETTOR_WALLET", 100, bettor_id)
        _ledger_leg(conn, tx, client_id, "HOUSE", -100)
        conn.commit()
        with pytest.raises(errors.InsufficientPrivilege, match="append-only"):
            conn.execute(statement)


# --------------------------------------------------------------------------- market states

VALID_PATHS = [
    ["SUSPENDED", "OPEN", "CLOSED", "SETTLED"],
    ["SUSPENDED", "VOIDED"],
    ["CLOSED", "VOIDED"],
]
INVALID_STEPS = [
    ("OPEN", "SETTLED"),
    ("SUSPENDED", "CLOSED"),
    ("CLOSED", "OPEN"),
    ("SETTLED", "OPEN"),
    ("VOIDED", "OPEN"),
]


@pytest.mark.parametrize("path", VALID_PATHS, ids=lambda p: "->".join(["OPEN", *p]))
def test_valid_market_state_paths(pg: psycopg.Connection, path: list[str]) -> None:
    market_id = _market(pg)
    for state in path:
        pg.execute("UPDATE markets SET state = %s WHERE id = %s", (state, market_id))
    row = pg.execute("SELECT state FROM markets WHERE id = %s", (market_id,)).fetchone()
    assert row == (path[-1],)


def _reach(pg: psycopg.Connection, market_id: uuid.UUID, target: str) -> None:
    route = {
        "OPEN": [],
        "SUSPENDED": ["SUSPENDED"],
        "CLOSED": ["CLOSED"],
        "SETTLED": ["CLOSED", "SETTLED"],
        "VOIDED": ["VOIDED"],
    }[target]
    for state in route:
        pg.execute("UPDATE markets SET state = %s WHERE id = %s", (state, market_id))


@pytest.mark.parametrize("from_state,to_state", INVALID_STEPS, ids=lambda s: str(s))
def test_invalid_market_state_transition_is_rejected(
    pg: psycopg.Connection, from_state: str, to_state: str
) -> None:
    market_id = _market(pg)
    _reach(pg, market_id, from_state)
    with pytest.raises(errors.CheckViolation, match="invalid market state transition"):
        pg.execute("UPDATE markets SET state = %s WHERE id = %s", (to_state, market_id))


def test_accepted_bet_requires_accepted_odds(pg: psycopg.Connection) -> None:
    client_id = _client(pg)
    bettor_id = _bettor(pg, client_id)
    market_id = _market(pg)
    with pytest.raises(errors.CheckViolation, match="bets_accepted_has_odds"):
        pg.execute(
            """
            INSERT INTO bets (client_id, bettor_id, market_id, selection_id, requested_odds,
                              stake_minor, currency, is_live, status, placed_at, request_hash)
            VALUES (%s, %s, %s, 'HOME', 2.10, 1000, 'EUR', false, 'ACCEPTED', now(), '\\x01')
            """,
            (client_id, bettor_id, market_id),
        )


def test_bettor_ml_factor_defaults_to_one(pg: psycopg.Connection) -> None:
    """The ML multiplier stays neutral until the ML wins against the CLV rule (ADR 0012)."""
    bettor_id = _bettor(pg, _client(pg))
    row = pg.execute("SELECT ml_factor FROM bettors WHERE id = %s", (bettor_id,)).fetchone()
    assert row is not None and row[0] == 1


def test_bet_requires_its_request_hash(pg: psycopg.Connection) -> None:
    """A resent bet_id is compared by request hash, so every bet must store one (ADR 0012)."""
    client_id = _client(pg)
    bettor_id = _bettor(pg, client_id)
    market_id = _market(pg)
    with pytest.raises(errors.NotNullViolation, match="request_hash"):
        pg.execute(
            """
            INSERT INTO bets (client_id, bettor_id, market_id, selection_id, requested_odds,
                              stake_minor, currency, is_live, placed_at, request_hash)
            VALUES (%s, %s, %s, 'HOME', 2.10, 1000, 'EUR', false, now(), NULL)
            """,
            (client_id, bettor_id, market_id),
        )
