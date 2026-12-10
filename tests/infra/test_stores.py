"""ClickHouse, Valkey and S3 storage respond and keep data as expected."""

import uuid
from datetime import UTC, datetime

import clickhouse_connect
import pytest
import redis

from infra_tools import InfraSettings
from infra_tools.storage import ensure_buckets, s3_client


@pytest.fixture(scope="module")
def clickhouse(settings: InfraSettings):  # type: ignore[no-untyped-def]
    return clickhouse_connect.get_client(
        host=settings.infra_host,
        port=settings.clickhouse_http_port,
        username=settings.clickhouse_user,
        password=settings.clickhouse_password.get_secret_value(),
        database=settings.clickhouse_database,
    )


HISTORY_COLUMNS = [
    "match_id",
    "sequence",
    "market_type",
    "line",
    "player_id",
    "selection_id",
    "probability",
    "odds",
    "market_state",
    "is_snapshot",
    "source_event_id",
    "source_event_at",
    "published_at",
]


def _history_row(match_id: uuid.UUID, sequence: int, odds: float) -> list[object]:
    now = datetime.now(UTC)
    return [
        match_id, sequence, "MATCH_RESULT", 0.0, "", "HOME", 1 / odds, odds, "OPEN", False,
        "", now, now,
    ]  # fmt: skip


def test_clickhouse_odds_history_and_closing_line(clickhouse) -> None:  # type: ignore[no-untyped-def]
    match_id = uuid.uuid4()
    rows = [_history_row(match_id, seq, odds) for seq, odds in [(1, 2.10), (2, 2.05), (3, 1.95)]]
    clickhouse.insert("odds_history", rows, column_names=HISTORY_COLUMNS)

    count = clickhouse.query(
        "SELECT count() FROM odds_history WHERE match_id = {m:UUID}", parameters={"m": match_id}
    ).result_rows
    assert count == [(3,)]

    closing = clickhouse.query(
        "SELECT odds, sequence FROM closing_odds FINAL WHERE match_id = {m:UUID}",
        parameters={"m": match_id},
    ).result_rows
    assert closing == [(1.95, 3)]


def test_valkey_stores_current_price_with_ttl(settings: InfraSettings) -> None:
    client = redis.Redis(host=settings.infra_host, port=settings.valkey_port)
    key = f"test:price:{uuid.uuid4()}"
    client.hset(key, mapping={"odds": "1.95", "sequence": "3"})
    client.expire(key, 30)
    assert client.hgetall(key) == {b"odds": b"1.95", b"sequence": b"3"}
    assert 0 < client.ttl(key) <= 30
    client.delete(key)


def test_object_storage_buckets_exist_and_store_objects(settings: InfraSettings) -> None:
    s3 = s3_client(settings)
    assert ensure_buckets(settings, s3) == [], "make up should have created every bucket"

    bucket = settings.bucket_names[0]
    key = f"tests/{uuid.uuid4()}.bin"
    body = uuid.uuid4().bytes * 1024
    s3.put_object(Bucket=bucket, Key=key, Body=body)
    try:
        assert s3.get_object(Bucket=bucket, Key=key)["Body"].read() == body
    finally:
        s3.delete_object(Bucket=bucket, Key=key)
