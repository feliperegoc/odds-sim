"""Orchestration: pacing, fixtures and statistics, with a fake clock."""

import asyncio

from feed_simulator.adapters.clock import FakeClock, SystemClock
from feed_simulator.adapters.memory import InMemoryPublisher
from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.app.runner import NS_PER_SECOND, plan_fixtures, run_matches
from feed_simulator.domain.events import EventType
from feed_simulator.domain.models import League


def test_fixtures_are_deterministic_and_never_pair_a_team_with_itself(league: League) -> None:
    first = plan_fixtures(league, 50, seed=7, run_id="r")
    again = plan_fixtures(league, 50, seed=7, run_id="r")
    assert [(f.home.id, f.away.id) for f in first] == [(f.home.id, f.away.id) for f in again]
    assert all(f.home.id != f.away.id for f in first)
    assert len({f.match_id for f in first}) == 50


def test_run_id_changes_match_ids_but_not_pairings(league: League) -> None:
    a = plan_fixtures(league, 10, seed=7, run_id="a")
    b = plan_fixtures(league, 10, seed=7, run_id="b")
    assert {f.match_id for f in a}.isdisjoint({f.match_id for f in b})
    assert [(f.home.id, f.seed) for f in a] == [(f.home.id, f.seed) for f in b]


def test_events_are_published_at_clock_divided_by_speed(league: League) -> None:
    clock = FakeClock()
    start = clock.now_ns()
    publisher = InMemoryPublisher()
    fixtures = plan_fixtures(league, 3, seed=1, run_id="pace")
    stats = asyncio.run(run_matches(fixtures, league.rules, publisher, clock, speed=50))

    assert stats.events == len(publisher.published) > 0
    for event, occurred_at_ns in publisher.published:
        assert occurred_at_ns == start + int(event.clock_seconds * NS_PER_SECOND / 50)
    # A 90-minute match at 50x lasts 108 s of wall time. FakeClock does not model
    # concurrent sleepers, so schedule lag is only checked with the real clock below.
    assert stats.wall_seconds == league.rules.minutes * 60 / 50


def test_stats_count_every_match_outcome(league: League) -> None:
    publisher = InMemoryPublisher()
    fixtures = plan_fixtures(league, 40, seed=3, run_id="stats")
    stats = asyncio.run(run_matches(fixtures, league.rules, publisher, FakeClock(), speed=0))
    assert stats.completed + stats.abandoned == 40
    assert stats.events_by_type[EventType.KICK_OFF] == 40
    assert stats.delivery is not None and stats.delivery.delivered == stats.events
    final_scores = [e for e, _ in publisher.published if e.type is EventType.FULL_TIME]
    assert stats.home_goals == sum(e.home_score for e in final_scores)


def test_events_of_one_match_keep_their_order_across_concurrency(league: League) -> None:
    publisher = InMemoryPublisher()
    fixtures = plan_fixtures(league, 25, seed=9, run_id="order")
    asyncio.run(run_matches(fixtures, league.rules, publisher, FakeClock(), speed=100))
    last_sequence: dict[str, int] = {}
    for event, _ in publisher.published:
        assert event.sequence == last_sequence.get(event.match_id, 0) + 1
        last_sequence[event.match_id] = event.sequence


def test_real_clock_keeps_schedule() -> None:
    """2-minute matches at 100x take 1.2 s; events go out close to their due time."""
    short = load_league(DEFAULT_LEAGUE_PATH, minutes_override=2)
    fixtures = plan_fixtures(short, 20, seed=5, run_id="real-clock")
    stats = asyncio.run(
        run_matches(fixtures, short.rules, InMemoryPublisher(), SystemClock(), speed=100)
    )
    assert 1.2 <= stats.wall_seconds < 1.5
    assert stats.lag_percentile(0.99) < 20.0, f"p99 lag {stats.lag_percentile(0.99):.2f} ms"
