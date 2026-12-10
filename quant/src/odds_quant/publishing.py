"""Adapters that record and publish a trained model: MLflow, Kafka and Valkey."""

import json
import os
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import mlflow
import redis
from confluent_kafka import KafkaException, Producer
from mlflow.exceptions import MlflowException
from mlflow.tracking import MlflowClient

from infra_tools import InfraSettings
from odds_quant.training import EvaluationReport, PairTable, TrainingConfig
from oddsim.v1 import model_parameters_pb2

PARAMETERS_TOPIC = "models.parameters"
CURRENT_KEY = "model:params:{name}:current"
VERSION_KEY = "model:params:{name}:v{version}"
CHAMPION_ALIAS = "champion"
EXPERIMENT = "odds-score-model"


@dataclass(frozen=True, slots=True)
class Registration:
    run_id: str
    version: str


class MlflowRegistry:
    def __init__(self, tracking_uri: str) -> None:
        os.environ.setdefault("MLFLOW_DISABLE_AGENT_HINT", "1")
        mlflow.set_tracking_uri(tracking_uri)
        self.client = MlflowClient(tracking_uri)

    def register(
        self, config: TrainingConfig, report: EvaluationReport, table: PairTable
    ) -> Registration:
        """Logs the run (parameters, metrics, the pair table) and registers a model version."""
        mlflow.set_experiment(EXPERIMENT)
        with mlflow.start_run(run_name=f"{report.winner}-{config.history_id}") as run:
            mlflow.log_params(
                {
                    "history_id": config.history_id,
                    "test_seasons": config.test_seasons,
                    "winner": report.winner,
                    "challenger.window": config.challenger.window,
                    "challenger.n_estimators": config.challenger.n_estimators,
                    "challenger.learning_rate": config.challenger.learning_rate,
                    "challenger.num_leaves": config.challenger.num_leaves,
                    "bootstrap_resamples": config.bootstrap_resamples,
                    "train_matches": report.train_matches,
                    "test_matches": report.test_matches,
                }
            )
            mlflow.log_metrics(report.metrics() | {"rho": table.rho})
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "pairs.json"
                path.write_text(
                    json.dumps(
                        {f"{h}|{a}": rates for (h, a), rates in sorted(table.pairs.items())},
                        indent=1,
                    )
                )
                mlflow.log_artifact(str(path), artifact_path="parameters")
            run_id = run.info.run_id
        try:
            self.client.create_registered_model(config.model_name)
        except MlflowException as error:
            if "RESOURCE_ALREADY_EXISTS" not in str(error.error_code):
                raise
        version = self.client.create_model_version(
            config.model_name,
            source=f"runs:/{run_id}/parameters",
            run_id=run_id,
            tags={"algorithm": table.algorithm},
        )
        self.client.set_registered_model_alias(config.model_name, CHAMPION_ALIAS, version.version)
        return Registration(run_id, str(version.version))

    def champion_version(self, model_name: str) -> str:
        return str(self.client.get_model_version_by_alias(model_name, CHAMPION_ALIAS).version)


def publish_to_kafka(
    message: model_parameters_pb2.ModelParameters, settings: InfraSettings
) -> None:
    producer = Producer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "acks": "all",
            "enable.idempotence": True,
        }
    )
    errors: list[Any] = []
    producer.produce(
        PARAMETERS_TOPIC,
        key=message.model_name.encode(),
        value=message.SerializeToString(),
        headers={"x-proto-type": b"oddsim.v1.ModelParameters"},
        on_delivery=lambda err, _msg: errors.append(err) if err else None,
    )
    if producer.flush(10) != 0 or errors:
        raise KafkaException(errors[0] if errors else "parameters not delivered within 10 s")


def publish_to_valkey(document: dict[str, Any], settings: InfraSettings) -> None:
    client = redis.Redis(host=settings.infra_host, port=settings.valkey_port)
    payload = json.dumps(document)
    name, version = document["model_name"], document["version"]
    pipe = client.pipeline(transaction=True)
    pipe.set(VERSION_KEY.format(name=name, version=version), payload)
    pipe.set(CURRENT_KEY.format(name=name), payload)
    pipe.execute()
