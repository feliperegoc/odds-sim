"""Domain events produced by the simulator (transport-independent)."""

from dataclasses import dataclass, field
from enum import StrEnum


class Side(StrEnum):
    HOME = "HOME"
    AWAY = "AWAY"

    @property
    def other(self) -> "Side":
        return Side.AWAY if self is Side.HOME else Side.HOME


class EventType(StrEnum):
    LINEUP_ANNOUNCED = "LINEUP_ANNOUNCED"
    KICK_OFF = "KICK_OFF"
    GOAL = "GOAL"
    PENALTY_AWARDED = "PENALTY_AWARDED"
    PENALTY_MISSED = "PENALTY_MISSED"
    YELLOW_CARD = "YELLOW_CARD"
    RED_CARD = "RED_CARD"
    VAR_REVIEW_STARTED = "VAR_REVIEW_STARTED"
    VAR_REVIEW_ENDED = "VAR_REVIEW_ENDED"
    CORNER = "CORNER"
    SUBSTITUTION = "SUBSTITUTION"
    PRESSURE_STARTED = "PRESSURE_STARTED"
    PRESSURE_ENDED = "PRESSURE_ENDED"
    HALF_TIME = "HALF_TIME"
    SECOND_HALF_STARTED = "SECOND_HALF_STARTED"
    FULL_TIME = "FULL_TIME"
    ABANDONED = "ABANDONED"


TERMINAL_EVENTS = frozenset({EventType.FULL_TIME, EventType.ABANDONED})


@dataclass(frozen=True, slots=True)
class MatchEvent:
    """One event of a simulated match, numbered per match from 1."""

    event_id: str
    match_id: str
    sequence: int
    type: EventType
    clock_seconds: int
    home_score: int
    away_score: int
    side: Side | None = None
    player_id: str = ""
    replaced_player_id: str = ""
    lineup_player_ids: tuple[str, ...] = field(default=())
    var_overturned: bool = False
    home_team_id: str = ""
    away_team_id: str = ""
