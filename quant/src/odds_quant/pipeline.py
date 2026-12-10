"""Dagster pipeline: data lake -> train and compare -> MLflow -> Kafka + Valkey.

Run it with `make train` (in-process materialisation) or open it in the Dagster UI with
`uv run dagster dev -m odds_quant.pipeline`.
"""

import argparse
import json
import logging
import time
from collections.abc import Sequence
from pathlib import Path
from typing import Any

import polars as pl
from dagster import AssetExecutionContext, Definitions, MaterializeResult, asset, materialize
from pydantic_settings import BaseSettings, SettingsConfigDict

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH
from infra_tools import InfraSettings
from odds_quant.history import read_from_lake
from odds_quant.publishing import MlflowRegistry, publish_to_kafka, publish_to_valkey
from odds_quant.training import (
    EvaluationReport,
    PairTable,
    TrainingConfig,
    champion_table,
    evaluate,
    to_json,
    to_proto,
)

logger = logging.getLogger(__name__)


class TrainingSettings(BaseSettings):
    """Which history to train on and which registered model to update (env prefix TRAIN_)."""

    model_config = SettingsConfigDict(env_prefix="TRAIN_", env_file=".env", extra="ignore")

    history_id: str = TrainingConfig().history_id
    model_name: str = TrainingConfig().model_name
    test_seasons: int = TrainingConfig().test_seasons
    # The synthetic history comes from this league; empty for real data.
    oracle_league: str = str(DEFAULT_LEAGUE_PATH)


def current_config() -> TrainingConfig:
    settings = TrainingSettings()
    return TrainingConfig(
        history_id=settings.history_id,
        model_name=settings.model_name,
        test_seasons=settings.test_seasons,
        oracle_league=Path(settings.oracle_league) if settings.oracle_league else None,
    )


@asset(description="Match history read from the data lake (Parquet on S3).")
def match_history(context: AssetExecutionContext) -> pl.DataFrame:
    config = current_config()
    frame = read_from_lake(config.history_id, InfraSettings())
    context.log.info(f"{frame.height} matches from history {config.history_id}")
    return frame


@asset(description="Dixon-Coles versus LightGBM on the latest seasons (time split).")
def evaluation(context: AssetExecutionContext, match_history: pl.DataFrame) -> EvaluationReport:
    report = evaluate(match_history, current_config())
    context.log.info(f"winner {report.winner}; RPS difference {report.comparison}")
    return report


@asset(description="The winner refitted on all history: rates for every ordered pair.")
def champion_parameters(match_history: pl.DataFrame, evaluation: EvaluationReport) -> PairTable:
    return champion_table(match_history, evaluation.winner, current_config())


@asset(description="Run, metrics and model version in MLflow, aliased as champion.")
def registered_model(
    evaluation: EvaluationReport, champion_parameters: PairTable
) -> dict[str, str]:
    registration = MlflowRegistry(InfraSettings().mlflow_tracking_uri).register(
        current_config(), evaluation, champion_parameters
    )
    return {"run_id": registration.run_id, "version": registration.version}


@asset(description="Parameters published to Kafka (Protobuf) and Valkey (JSON).")
def published_parameters(
    evaluation: EvaluationReport, champion_parameters: PairTable, registered_model: dict[str, str]
) -> MaterializeResult:  # type: ignore[type-arg]
    settings = InfraSettings()
    config = current_config()
    message = to_proto(
        champion_parameters,
        model_name=config.model_name,
        version=registered_model["version"],
        run_id=registered_model["run_id"],
        history_id=config.history_id,
        metrics=evaluation.winner_scores.as_dict(),
    )
    publish_to_kafka(message, settings)
    document = to_json(message)
    publish_to_valkey(document, settings)
    return MaterializeResult(metadata={"version": document["version"], "pairs": len(message.pairs)})


ASSETS = [match_history, evaluation, champion_parameters, registered_model, published_parameters]
defs = Definitions(assets=ASSETS)


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    argparse.ArgumentParser(prog="odds-train", description=__doc__).parse_args(argv)
    started = time.perf_counter()
    result = materialize(ASSETS)
    if not result.success:
        return 1
    report: EvaluationReport = result.output_for_node("evaluation")
    registered: dict[str, Any] = result.output_for_node("registered_model")
    summary = {
        "winner": report.winner,
        "mlflow_version": registered["version"],
        "mlflow_run_id": registered["run_id"],
        "seconds": round(time.perf_counter() - started, 1),
        "metrics": {k: round(v, 5) for k, v in report.metrics().items()},
    }
    print(json.dumps(summary, indent=2))
    return 0
