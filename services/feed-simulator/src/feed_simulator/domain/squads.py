"""Deterministic generation of fake squads from a positional template."""

import hashlib
from collections.abc import Mapping

from pydantic import BaseModel, ConfigDict, Field

from feed_simulator.domain.models import DEFAULT_SCORING_WEIGHTS, Player, Position, Team

FIRST_NAMES = (
    "Abel", "Brenno", "Caio", "Davi", "Elton", "Fabio", "Gael", "Heitor", "Igor", "Jonas",
    "Kauan", "Lauro", "Murilo", "Nilo", "Otavio", "Pietro", "Quirino", "Rafael", "Saulo",
    "Tomas", "Ubiratan", "Vitor", "Wallace", "Yuri", "Zeca",
)  # fmt: skip
LAST_NAMES = (
    "Aranha", "Brasa", "Cordeiro", "Dourado", "Esteves", "Falcao", "Galvao", "Horta",
    "Ilha", "Jardim", "Lobato", "Macedo", "Nobre", "Orvalho", "Prado", "Quaresma",
    "Rocha", "Sereno", "Tavares", "Uchoa", "Valente", "Xavier", "Zanetti",
)  # fmt: skip

# Shirt numbers per position, in the order players are generated.
SHIRT_NUMBERS: Mapping[Position, tuple[int, ...]] = {
    Position.GOALKEEPER: (1, 12, 23),
    Position.DEFENDER: (2, 3, 4, 5, 13, 14, 15, 22),
    Position.MIDFIELDER: (6, 8, 10, 7, 16, 17, 18, 20),
    Position.FORWARD: (9, 11, 19, 21, 24, 25),
}


class _Frozen(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")


class SquadTemplate(_Frozen):
    starters: dict[Position, int] = Field(
        default_factory=lambda: {
            Position.GOALKEEPER: 1, Position.DEFENDER: 4,
            Position.MIDFIELDER: 4, Position.FORWARD: 2,
        }
    )  # fmt: skip
    bench: dict[Position, int] = Field(
        default_factory=lambda: {
            Position.GOALKEEPER: 1, Position.DEFENDER: 2,
            Position.MIDFIELDER: 2, Position.FORWARD: 2,
        }
    )  # fmt: skip
    scoring_weights: dict[Position, float] = Field(
        default_factory=lambda: dict(DEFAULT_SCORING_WEIGHTS)
    )


class PlayerOverride(_Frozen):
    name: str | None = None
    scoring_weight: float | None = Field(default=None, ge=0)


class TeamSpec(_Frozen):
    id: str
    name: str
    attack: float = Field(gt=0)
    defense: float = Field(gt=0)
    players: dict[int, PlayerOverride] = Field(default_factory=dict)


def fake_name(team_id: str, number: int) -> str:
    digest = hashlib.sha256(f"{team_id}:{number}".encode()).digest()
    return f"{FIRST_NAMES[digest[0] % len(FIRST_NAMES)]} {LAST_NAMES[digest[1] % len(LAST_NAMES)]}"


def build_team(spec: TeamSpec, template: SquadTemplate) -> Team:
    """Builds a full squad; explicit overrides (by shirt number) win over defaults."""
    players: list[Player] = []
    for position in Position:
        numbers = SHIRT_NUMBERS[position]
        n_starters = template.starters.get(position, 0)
        n_bench = template.bench.get(position, 0)
        if n_starters + n_bench > len(numbers):
            raise ValueError(f"template needs more {position} shirt numbers than available")
        for index, number in enumerate(numbers[: n_starters + n_bench]):
            override = spec.players.get(number, PlayerOverride())
            players.append(
                Player(
                    id=f"{spec.id}-{number:02d}",
                    name=override.name or fake_name(spec.id, number),
                    position=position,
                    starter=index < n_starters,
                    scoring_weight=(
                        override.scoring_weight
                        if override.scoring_weight is not None
                        else template.scoring_weights[position]
                    ),
                )
            )
    unknown = set(spec.players) - {int(p.id.rsplit("-", 1)[1]) for p in players}
    if unknown:
        raise ValueError(f"team {spec.id} overrides unknown shirt numbers {sorted(unknown)}")
    return Team(
        id=spec.id, name=spec.name, attack=spec.attack, defense=spec.defense, players=tuple(players)
    )
