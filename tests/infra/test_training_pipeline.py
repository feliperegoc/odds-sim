"""`make train` end to end: data lake -> MLflow -> Kafka and Valkey (profile quant)."""

import json
import uuid

import polars as pl
import pytest
import redis
from confluent_kafka import Consumer, TopicPartition
from mlflow.tracking import MlflowClient

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from infra_tools import InfraSettings
from odds_quant import pipeline
from odds_quant.history import HistorySpec, simulate_history, write_to_lake
from odds_quant.publishing import CHAMPION_ALIAS, CURRENT_KEY, PARAMETERS_TOPIC
from oddsim.v1 import model_parameters_pb2
from tests.infra.conftest import run_compose


@pytest.fixture(scope="module", autouse=True)
def mlflow_up(compose: list[str]) -> None:
    run_compose(compose, "--profile", "quant", "up", "-d", "--wait", "mlflow")


HISTORY_ID = "integration-test"
MODEL_NAME = "odds-score-model-integration-test"


@pytest.fixture(scope="module")
def trained(settings: InfraSettings) -> dict[str, str]:
    """Trains on its own history and model name, leaving the real ones untouched."""
    patch = pytest.MonkeyPatch()
    patch.setenv("TRAIN_HISTORY_ID", HISTORY_ID)
    patch.setenv("TRAIN_MODEL_NAME", MODEL_NAME)
    frame = simulate_history(load_league(DEFAULT_LEAGUE_PATH), HistorySpec(seasons=12, seed=11))
    write_to_lake(frame, HISTORY_ID, settings)
    try:
        result = pipeline.materialize(pipeline.ASSETS)
    finally:
        patch.undo()
    assert result.success
    return result.output_for_node("registered_model")  # type: ignore[no-any-return]


def test_mlflow_has_the_champion_version(settings: InfraSettings, trained: dict[str, str]) -> None:
    client = MlflowClient(settings.mlflow_tracking_uri)
    champion = client.get_model_version_by_alias(MODEL_NAME, CHAMPION_ALIAS)
    assert champion.version == trained["version"]
    run = client.get_run(trained["run_id"])
    assert "dixon-coles.rps_1x2" in run.data.metrics and "lightgbm.rps_1x2" in run.data.metrics
    artifacts = [a.path for a in client.list_artifacts(trained["run_id"], "parameters")]
    assert artifacts == ["parameters/pairs.json"]


def test_kafka_holds_the_same_version(settings: InfraSettings, trained: dict[str, str]) -> None:
    consumer = Consumer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "group.id": f"params-{uuid.uuid4()}",
            "enable.auto.commit": False,
        }
    )
    latest = None
    for partition in range(settings.topic_partitions):
        low, high = consumer.get_watermark_offsets(TopicPartition(PARAMETERS_TOPIC, partition), 10)
        if high > low:
            consumer.assign([TopicPartition(PARAMETERS_TOPIC, partition, high - 1)])
            msg = consumer.poll(10)
            assert msg is not None and msg.error() is None
            if msg.key() == MODEL_NAME.encode():
                latest = model_parameters_pb2.ModelParameters.FromString(msg.value())
    consumer.close()
    assert latest is not None
    assert latest.version == trained["version"] and latest.mlflow_run_id == trained["run_id"]
    assert len(latest.pairs) == 380


def test_valkey_holds_the_same_version(settings: InfraSettings, trained: dict[str, str]) -> None:
    client = redis.Redis(host=settings.infra_host, port=settings.valkey_port)
    raw = client.get(CURRENT_KEY.format(name=MODEL_NAME))
    assert raw is not None
    document = json.loads(raw)
    assert document["version"] == trained["version"]
    assert document["schema"] == "oddsim.v1.ModelParameters" and len(document["pairs"]) == 380


def test_history_in_the_lake_is_readable(settings: InfraSettings, trained: dict[str, str]) -> None:
    from odds_quant.history import read_from_lake

    frame = read_from_lake(HISTORY_ID, settings)
    assert frame.height == 12 * 380 and frame.filter(pl.col("completed")).height > 4500
