"""The Dagster pipeline module imports and builds its configuration from the environment."""

import pytest


def test_default_config_points_at_the_synthetic_history_and_league() -> None:
    from odds_quant import pipeline

    config = pipeline.current_config()
    assert config.history_id == "synthetic-v1"
    assert config.oracle_league is not None and config.oracle_league.exists()
    assert {a.key.path[-1] for a in pipeline.ASSETS} == {
        "match_history",
        "evaluation",
        "champion_parameters",
        "registered_model",
        "published_parameters",
    }


def test_environment_overrides_history_and_model(monkeypatch: pytest.MonkeyPatch) -> None:
    from odds_quant import pipeline

    monkeypatch.setenv("TRAIN_HISTORY_ID", "other")
    monkeypatch.setenv("TRAIN_MODEL_NAME", "other-model")
    monkeypatch.setenv("TRAIN_ORACLE_LEAGUE", "")
    config = pipeline.current_config()
    assert (config.history_id, config.model_name, config.oracle_league) == (
        "other",
        "other-model",
        None,
    )
