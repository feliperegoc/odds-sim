"""Teams, players and the parameters of the match model."""

from enum import StrEnum

from pydantic import BaseModel, ConfigDict, Field, model_validator

from feed_simulator.domain.events import Side


class Position(StrEnum):
    GOALKEEPER = "GK"
    DEFENDER = "DF"
    MIDFIELDER = "MF"
    FORWARD = "FW"


DEFAULT_SCORING_WEIGHTS: dict[Position, float] = {
    Position.GOALKEEPER: 0.0,
    Position.DEFENDER: 0.15,
    Position.MIDFIELDER: 0.35,
    Position.FORWARD: 1.0,
}


class _Frozen(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")


class Player(_Frozen):
    id: str = Field(min_length=1)
    name: str = Field(min_length=1)
    position: Position
    starter: bool
    scoring_weight: float = Field(ge=0)


class Team(_Frozen):
    """A fake team. `attack` and `defense` are multiplicative strengths around 1.0.

    Expected goals of the home team per 90 minutes:
    base_goals_per_90 * home_advantage * home.attack * away.defense.
    A higher `defense` means the team concedes more.
    """

    id: str = Field(pattern=r"^[a-z0-9-]+$")
    name: str = Field(min_length=1)
    attack: float = Field(gt=0)
    defense: float = Field(gt=0)
    players: tuple[Player, ...]

    @model_validator(mode="after")
    def _check_squad(self) -> "Team":
        starters = [p for p in self.players if p.starter]
        if len(starters) != 11:
            raise ValueError(f"team {self.id} must have exactly 11 starters, has {len(starters)}")
        if sum(p.position is Position.GOALKEEPER for p in starters) != 1:
            raise ValueError(f"team {self.id} must start exactly one goalkeeper")
        if len({p.id for p in self.players}) != len(self.players):
            raise ValueError(f"team {self.id} has duplicate player ids")
        if not any(p.scoring_weight > 0 for p in starters):
            raise ValueError(f"team {self.id} has no starter able to score")
        return self


class MatchRules(_Frozen):
    """Parameters of the match model. Rates are per team per 90 minutes."""

    minutes: int = Field(default=90, ge=2, le=150)
    base_goals_per_90: float = Field(default=1.30, gt=0)
    home_advantage: float = Field(default=1.25, gt=0)

    penalties_per_90: float = Field(default=0.12, ge=0)
    penalty_conversion: float = Field(default=0.78, ge=0, le=1)
    penalty_kick_delay_seconds: int = Field(default=75, ge=1)

    var_review_probability: float = Field(default=0.12, ge=0, le=1)
    var_overturn_probability: float = Field(default=0.30, ge=0, lt=1)
    var_review_start_delay_seconds: int = Field(default=20, ge=1)
    var_review_duration_seconds: int = Field(default=90, ge=1)

    yellow_cards_per_90: float = Field(default=1.9, ge=0)
    red_cards_per_90: float = Field(default=0.06, ge=0)
    red_card_own_multiplier: float = Field(default=0.75, gt=0)
    red_card_opponent_multiplier: float = Field(default=1.20, gt=0)

    corners_per_90: float = Field(default=5.0, ge=0)

    pressure_starts_per_90: float = Field(default=4.0, ge=0)
    pressure_duration_minutes: int = Field(default=5, ge=1)
    pressure_multiplier: float = Field(default=1.6, gt=0)

    max_substitutions: int = Field(default=5, ge=0)
    substitution_window: tuple[int, int] = (46, 88)

    abandonment_probability: float = Field(default=0.002, ge=0, le=1)

    @model_validator(mode="after")
    def _check_consistency(self) -> "MatchRules":
        low, high = self.substitution_window
        if not 1 <= low <= high <= self.minutes:
            raise ValueError("substitution_window must lie inside the match")
        for name in ("penalties_per_90", "yellow_cards_per_90", "red_cards_per_90",
                     "corners_per_90", "pressure_starts_per_90"):  # fmt: skip
            if getattr(self, name) / 90 >= 1:
                raise ValueError(f"{name} implies more than one event per minute")
        return self

    @property
    def half_minutes(self) -> int:
        return self.minutes // 2

    @property
    def goal_survival_probability(self) -> float:
        """Probability that a scored goal is not disallowed by VAR."""
        return 1 - self.var_review_probability * self.var_overturn_probability

    def expected_goals(self, home: Team, away: Team, side: Side) -> float:
        """Configured expected goals per 90 minutes for one side of a fixture."""
        if side is Side.HOME:
            return self.base_goals_per_90 * self.home_advantage * home.attack * away.defense
        return self.base_goals_per_90 * away.attack * home.defense

    def check_fixture(self, home: Team, away: Team) -> None:
        """Rejects fixtures whose rates cannot be represented by the model."""
        for side in Side:
            raw_goals = self.expected_goals(home, away, side) / self.goal_survival_probability
            if raw_goals < self.penalties_per_90 * self.penalty_conversion:
                raise ValueError(
                    f"{side} expected goals are below the penalty goal rate; "
                    "lower penalties_per_90 or raise team strengths"
                )


class League(_Frozen):
    rules: MatchRules
    teams: tuple[Team, ...] = Field(min_length=2)

    @model_validator(mode="after")
    def _unique_teams(self) -> "League":
        if len({t.id for t in self.teams}) != len(self.teams):
            raise ValueError("duplicate team ids")
        return self
