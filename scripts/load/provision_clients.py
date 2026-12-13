"""Creates (or refreshes) the fake sportsbooks used by the k6 load tests.

Clients get stable ids (`uuid5` of their code) and are spread over `--profiles` profiles
(different margins and catalogs), so the API's per-profile fan-out (ADR 0011, item 6) is
exercised. The secret is given by the caller for each run and never stored anywhere but as
an Argon2id hash in Postgres. Prints the client ids as JSON, one list, for k6.

    uv run python scripts/load/provision_clients.py --clients 20 --profiles 4 --secret "$S"
"""

import argparse
import json
import uuid
from pathlib import Path

import psycopg
from argon2 import PasswordHasher

from infra_tools import InfraSettings

NAMESPACE = uuid.UUID("5b0c3a8e-2f0e-4d65-9a51-6a2f0b7d1c11")
MARGINS = (0.03, 0.05, 0.07, 0.10)
CATALOGS = (
    ("MATCH_RESULT", "TOTAL_GOALS", "BOTH_TEAMS_TO_SCORE"),
    ("MATCH_RESULT", "TOTAL_GOALS"),
    ("MATCH_RESULT",),
    ("MATCH_RESULT", "BOTH_TEAMS_TO_SCORE"),
)


def client_id(index: int) -> str:
    return str(uuid.uuid5(NAMESPACE, f"load-{index:04d}"))


def provision(dsn: str, clients: int, profiles: int, secret: str) -> list[str]:
    hashed = PasswordHasher().hash(secret)  # one hash for all: same secret, faster set-up
    ids = []
    with psycopg.connect(dsn, autocommit=True) as conn:
        for i in range(clients):
            profile = i % profiles
            cid = client_id(i)
            ids.append(cid)
            conn.execute(
                "INSERT INTO clients (id, code, name, margin, margin_method, odds_tolerance,"
                " live_bet_delay_ms, max_stake_minor, exposure_cap_minor, currency)"
                " VALUES (%s, %s, %s, %s, 'PROPORTIONAL', 0.02, 3000, 100000, 1000000, 'BRL')"
                " ON CONFLICT (id) DO UPDATE SET margin = EXCLUDED.margin",
                (cid, f"load-{i:04d}", f"Load sportsbook {i}", MARGINS[profile % len(MARGINS)]),
            )
            conn.execute("DELETE FROM client_catalog WHERE client_id = %s", (cid,))
            for market in CATALOGS[profile % len(CATALOGS)]:
                conn.execute("INSERT INTO client_catalog VALUES (%s, %s)", (cid, market))
            conn.execute(
                "INSERT INTO client_credentials (client_id, secret_hash) VALUES (%s, %s)"
                " ON CONFLICT (client_id) DO UPDATE SET secret_hash = EXCLUDED.secret_hash",
                (cid, hashed),
            )
    return ids


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--clients", type=int, default=20)
    parser.add_argument("--profiles", type=int, default=4)
    parser.add_argument("--secret", required=True, help="secret of every load client")
    args = parser.parse_args()
    env_file = Path(__file__).resolve().parents[2] / ".env"
    settings = InfraSettings(_env_file=env_file)  # type: ignore[call-arg]
    ids = provision(settings.postgres_dsn(), args.clients, args.profiles, args.secret)
    print(json.dumps(ids))


if __name__ == "__main__":
    main()
