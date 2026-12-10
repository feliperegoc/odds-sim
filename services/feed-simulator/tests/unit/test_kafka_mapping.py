"""Domain events map losslessly onto oddsim.v1.MatchEvent."""

from feed_simulator.adapters.kafka import to_proto
from feed_simulator.domain.events import EventType, MatchEvent, Side
from oddsim.v1 import common_pb2, match_event_pb2


def test_every_event_type_has_a_wire_value() -> None:
    for event_type in EventType:
        event = MatchEvent("id", "m", 1, event_type, 0, 0, 0)
        assert to_proto(event, 0).type != match_event_pb2.MATCH_EVENT_TYPE_UNSPECIFIED


def test_fields_survive_serialization() -> None:
    event = MatchEvent(
        event_id="e-1",
        match_id="m-1",
        sequence=12,
        type=EventType.SUBSTITUTION,
        clock_seconds=3_725,
        home_score=2,
        away_score=1,
        side=Side.AWAY,
        player_id="b-16",
        replaced_player_id="b-08",
        var_overturned=False,
        home_team_id="team-a",
        away_team_id="team-b",
    )
    wire = match_event_pb2.MatchEvent.FromString(
        to_proto(event, 1_700_000_000_123_456_789).SerializeToString()
    )
    assert wire.type == match_event_pb2.MATCH_EVENT_TYPE_SUBSTITUTION
    assert wire.team == common_pb2.TEAM_AWAY
    assert (wire.sequence, wire.match_clock_seconds) == (12, 3_725)
    assert (wire.home_score, wire.away_score) == (2, 1)
    assert (wire.player_id, wire.replaced_player_id) == ("b-16", "b-08")
    assert wire.occurred_at.ToNanoseconds() == 1_700_000_000_123_456_789
    assert (wire.home_team_id, wire.away_team_id) == ("team-a", "team-b")


def test_lineup_and_var_fields() -> None:
    lineup = MatchEvent("e", "m", 1, EventType.LINEUP_ANNOUNCED, 0, 0, 0, Side.HOME,
                        lineup_player_ids=("a-01", "a-02"))  # fmt: skip
    assert list(to_proto(lineup, 0).lineup_player_ids) == ["a-01", "a-02"]
    var = MatchEvent("e", "m", 2, EventType.VAR_REVIEW_ENDED, 60, 0, 0, Side.HOME,
                     var_overturned=True)  # fmt: skip
    assert to_proto(var, 0).var_overturned is True
