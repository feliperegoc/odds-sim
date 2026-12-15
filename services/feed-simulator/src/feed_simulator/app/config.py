"""Simulator configuration.

Precedence (lowest to highest): code defaults < league YAML < environment variables
(prefix SIM_, or .env) < command-line flags.
"""

from pathlib import Path
from typing import Any, Literal

import yaml
from pydantic import Field, field_validator
from pydantic_settings import BaseSettings, SettingsConfigDict

from feed_simulator.domain.models import League, MatchRules
from feed_simulator.domain.squads import SquadTemplate, TeamSpec, build_team

# Shipped inside the package so an installed wheel (e.g. the Docker image) finds it.
DEFAULT_LEAGUE_PATH = Path(__file__).resolve().parents[1] / "league.yaml"
MAX_SPEED = 100.0


class SimulatorSettings(BaseSettings):
    model_config = SettingsConfigDict(
        env_prefix="SIM_", env_file=".env", extra="ignore", frozen=True
    )

    matches: int = Field(default=10, ge=1, le=20_000)
    speed: float = Field(default=10.0, description="1 to 100; 0 runs as fast as possible")
    seed: int = 42
    minutes: int | None = Field(default=None, ge=2, le=150, description="overrides league rules")
    pre_match_s: float = Field(
        default=0.0, ge=0, le=3600, description="wall seconds between lineups and kick-off"
    )
    league_path: Path = DEFAULT_LEAGUE_PATH
    run_id: str | None = None
    topic: str = "match.events"
    dry_run: bool = False
    kafka_linger_ms: int = Field(default=1, ge=0, le=1000)
    kafka_compression: Literal["none", "lz4", "zstd", "snappy", "gzip"] = "none"
    # Send each small event at once instead of letting TCP coalesce packets (Nagle).
    kafka_nagle_disable: bool = True
    flush_timeout_seconds: float = Field(default=30.0, gt=0)
    lookahead_seconds: int = Field(
        default=120, ge=0, description="match-clock seconds simulated ahead of the schedule"
    )

    @field_validator("speed")
    @classmethod
    def _check_speed(cls, value: float) -> float:
        if value != 0 and not 1 <= value <= MAX_SPEED:
            raise ValueError(f"speed must be 0 (unthrottled) or between 1 and {MAX_SPEED:g}")
        return value

    @property
    def throttled(self) -> bool:
        return self.speed > 0

    def kafka_config(self) -> dict[str, Any]:
        return {
            "linger.ms": self.kafka_linger_ms,
            "compression.type": self.kafka_compression,
            "socket.nagle.disable": self.kafka_nagle_disable,
        }


def load_league(path: Path, minutes_override: int | None = None) -> League:
    """Reads the league YAML and builds full squads for every team."""
    raw = yaml.safe_load(path.read_text())
    rules_data = dict(raw.get("rules") or {})
    if minutes_override is not None:
        rules_data["minutes"] = minutes_override
        window = rules_data.get("substitution_window")
        low, high = window if window else MatchRules().substitution_window
        half = minutes_override // 2 + 1
        rules_data["substitution_window"] = (min(low, half), min(high, minutes_override))
    template = SquadTemplate.model_validate(raw.get("squad_template") or {})
    teams = tuple(
        build_team(TeamSpec.model_validate(team), template) for team in raw.get("teams") or ()
    )
    return League(rules=MatchRules.model_validate(rules_data), teams=teams)
