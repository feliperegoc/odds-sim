"""Fixtures for integration tests against the infrastructure started by `make up`."""

import os
import shlex
import subprocess
from collections.abc import Iterator
from pathlib import Path

import psycopg
import pytest

from infra_tools import InfraSettings

REPO_ROOT = Path(__file__).resolve().parents[2]


def pytest_collection_modifyitems(items: list[pytest.Item]) -> None:
    for item in items:
        if Path(item.fspath).is_relative_to(Path(__file__).parent):
            item.add_marker(pytest.mark.integration)


@pytest.fixture(scope="session")
def settings() -> InfraSettings:
    return InfraSettings(_env_file=REPO_ROOT / ".env")  # type: ignore[call-arg]


@pytest.fixture(scope="session")
def compose() -> list[str]:
    return shlex.split(os.environ.get("COMPOSE", "docker compose"))


def run_compose(
    compose: list[str], *args: str, timeout: float = 120, env: dict[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    """Runs `docker compose`; `env` overrides variables of `.env` for this call only."""
    return subprocess.run(
        [*compose, *args], cwd=REPO_ROOT, capture_output=True, text=True, check=True,
        timeout=timeout, env={**os.environ, **(env or {})},
    )  # fmt: skip


@pytest.fixture
def pg(settings: InfraSettings) -> Iterator[psycopg.Connection]:
    """A connection whose work is rolled back after the test."""
    with psycopg.connect(settings.postgres_dsn()) as conn:
        yield conn
        conn.rollback()
