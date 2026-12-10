"""Minute-by-minute match simulation.

Each simulated minute first draws what happens (pressure, penalties, goals, corners,
cards, substitutions) and schedules it as actions at a second inside the minute. Actions
are then executed in clock order, so score and players on the pitch are always
consistent at the time of each event. Follow-ups that take time (penalty kick, VAR
review) are scheduled later and may spill into the next minute, but never past the end
of the current half.

The simulator is a pure function of (match id, teams, rules, seed): no wall clock and no
I/O. The application layer decides when to publish each event.
"""

import heapq
import uuid
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from functools import partial
from typing import Final

from feed_simulator.domain.events import EventType, MatchEvent, Side
from feed_simulator.domain.intensity import expected_multipliers, state_multiplier
from feed_simulator.domain.models import MatchRules, Player, Position, Team
from feed_simulator.domain.rng import Rng

EVENT_ID_NAMESPACE: Final = uuid.UUID("6f1c7c52-5d0e-4c2b-9a4e-2f8b8d1e7a10")
SECONDS_PER_MINUTE: Final = 60


@dataclass(frozen=True, slots=True)
class MinuteEvents:
    """Events of one simulated minute (minute 0 holds lineups and kick-off)."""

    minute: int
    events: tuple[MatchEvent, ...]


@dataclass(slots=True)
class _TeamState:
    team: Team
    on_pitch: list[Player]
    bench: list[Player]
    booked: set[str] = field(default_factory=set)
    sent_off: set[str] = field(default_factory=set)
    reds: int = 0
    pressure_minutes_left: int = 0
    substitution_minutes: list[int] = field(default_factory=list)

    @property
    def under_pressure(self) -> bool:
        return self.pressure_minutes_left > 0


@dataclass(order=True, slots=True)
class _Action:
    clock_seconds: int
    order: int
    run: Callable[[int], None] = field(compare=False)


class MatchSimulator:
    """Simulates one match. Iterate `play()` to get its events minute by minute."""

    def __init__(self, match_id: str, home: Team, away: Team, rules: MatchRules, rng: Rng) -> None:
        rules.check_fixture(home, away)
        self.match_id = match_id
        self.rules = rules
        self._rng = rng
        self._teams = {Side.HOME: self._initial_state(home), Side.AWAY: self._initial_state(away)}
        self._score = {Side.HOME: 0, Side.AWAY: 0}
        self._expected_goals = {
            side: rules.expected_goals(home, away, side) for side in (Side.HOME, Side.AWAY)
        }
        self._normalizers = expected_multipliers(rules)
        self._sequence = 0
        self._action_order = 0
        self._pending: list[_Action] = []
        self._emitted: list[MatchEvent] = []

    # ------------------------------------------------------------------ public API

    def play(self) -> Iterator[MinuteEvents]:
        """Yields the kick-off block, then one block per minute, ending at full time
        or abandonment."""
        abandoned = self._rng.bernoulli(self.rules.abandonment_probability)
        abandon_minute = self._rng.integer(1, self.rules.minutes)
        for side in (Side.HOME, Side.AWAY):
            self._teams[side].substitution_minutes = sorted(
                self._rng.integer(*self.rules.substitution_window)
                for _ in range(self.rules.max_substitutions)
            )

        for side in (Side.HOME, Side.AWAY):
            state = self._teams[side]
            self._emit(EventType.LINEUP_ANNOUNCED, 0, side,
                       lineup_player_ids=tuple(p.id for p in state.on_pitch))  # fmt: skip
        self._emit(EventType.KICK_OFF, 0)
        yield self._flush(0)

        for minute in range(1, self.rules.minutes + 1):
            if abandoned and minute == abandon_minute:
                self._pending.clear()
                clock = (minute - 1) * SECONDS_PER_MINUTE
                self._end_open_pressure(clock)
                self._emit(EventType.ABANDONED, clock)
                yield self._flush(minute)
                return
            self._simulate_minute(minute)
            self._run_actions_until(minute * SECONDS_PER_MINUTE)
            if minute == self.rules.half_minutes:
                clock = minute * SECONDS_PER_MINUTE
                self._emit(EventType.HALF_TIME, clock)
                self._emit(EventType.SECOND_HALF_STARTED, clock)
            if minute == self.rules.minutes:
                clock = minute * SECONDS_PER_MINUTE
                self._end_open_pressure(clock)
                self._emit(EventType.FULL_TIME, clock)
            yield self._flush(minute)

    def run(self) -> list[MatchEvent]:
        """Simulates the whole match and returns every event."""
        return [event for block in self.play() for event in block.events]

    # ------------------------------------------------------------------ one minute

    def _simulate_minute(self, minute: int) -> None:
        rules = self.rules
        start = (minute - 1) * SECONDS_PER_MINUTE
        last_second = minute * SECONDS_PER_MINUTE - 1

        for side in (Side.HOME, Side.AWAY):
            state = self._teams[side]
            if not state.under_pressure and self._rng.bernoulli(rules.pressure_starts_per_90 / 90):
                state.pressure_minutes_left = rules.pressure_duration_minutes
                self._schedule(start, partial(self._emit_for, EventType.PRESSURE_STARTED, side))

        # Multipliers use the state at the start of the minute: pressure decided above,
        # red cards shown in earlier minutes.
        multipliers = {
            side: state_multiplier(
                rules,
                under_pressure=self._teams[side].under_pressure,
                own_reds=self._teams[side].reds,
                opponent_reds=self._teams[side.other].reds,
            )
            / self._normalizers[minute - 1]
            for side in (Side.HOME, Side.AWAY)
        }

        for side in (Side.HOME, Side.AWAY):
            state = self._teams[side]
            factor = multipliers[side]
            raw_goals_per_90 = self._expected_goals[side] / rules.goal_survival_probability
            open_play_per_90 = raw_goals_per_90 - rules.penalties_per_90 * rules.penalty_conversion

            if self._rng.bernoulli(rules.penalties_per_90 / 90 * factor):
                self._schedule(self._second(start), partial(self._award_penalty, side))
            if self._rng.bernoulli(open_play_per_90 / 90 * factor):
                self._schedule(self._second(start), partial(self._score_goal, side))
            corner_factor = rules.pressure_multiplier if state.under_pressure else 1.0
            if self._rng.bernoulli(rules.corners_per_90 / 90 * corner_factor):
                self._schedule(self._second(start), partial(self._emit_for, EventType.CORNER, side))
            if self._rng.bernoulli(rules.yellow_cards_per_90 / 90):
                self._schedule(self._second(start), partial(self._show_yellow, side))
            if self._rng.bernoulli(rules.red_cards_per_90 / 90):
                self._schedule(self._second(start), partial(self._show_red, side))
            for _ in range(state.substitution_minutes.count(minute)):
                self._schedule(self._second(start), partial(self._substitute, side))

        for side in (Side.HOME, Side.AWAY):
            state = self._teams[side]
            if state.under_pressure:
                state.pressure_minutes_left -= 1
                if not state.under_pressure:
                    self._schedule(
                        last_second, partial(self._emit_for, EventType.PRESSURE_ENDED, side)
                    )

    # ------------------------------------------------------------------ actions

    def _score_goal(self, side: Side, clock: int, *, scorer: Player | None = None) -> None:
        player = scorer or self._pick_scorer(side)
        self._score[side] += 1
        self._emit(EventType.GOAL, clock, side, player_id=player.id)
        if self._rng.bernoulli(self.rules.var_review_probability):
            overturned = self._rng.bernoulli(self.rules.var_overturn_probability)
            review_start = clock + self.rules.var_review_start_delay_seconds
            review_end = review_start + self.rules.var_review_duration_seconds
            self._schedule_follow_up(
                clock, review_start, partial(self._emit_for, EventType.VAR_REVIEW_STARTED, side)
            )
            self._schedule_follow_up(
                clock, review_end, partial(self._end_var_review, side, overturned=overturned)
            )

    def _end_var_review(self, side: Side, clock: int, *, overturned: bool) -> None:
        if overturned:
            self._score[side] -= 1
        self._emit(EventType.VAR_REVIEW_ENDED, clock, side, var_overturned=overturned)

    def _award_penalty(self, side: Side, clock: int) -> None:
        scored = self._rng.bernoulli(self.rules.penalty_conversion)
        self._emit(EventType.PENALTY_AWARDED, clock, side)
        kick = clock + self.rules.penalty_kick_delay_seconds
        self._schedule_follow_up(clock, kick, partial(self._take_penalty, side, scored=scored))

    def _take_penalty(self, side: Side, clock: int, *, scored: bool) -> None:
        # The taker is chosen at kick time: the best finisher still on the pitch.
        taker = max(self._teams[side].on_pitch, key=lambda p: p.scoring_weight)
        if scored:
            self._score_goal(side, clock, scorer=taker)
        else:
            self._emit(EventType.PENALTY_MISSED, clock, side, player_id=taker.id)

    def _pick_scorer(self, side: Side) -> Player:
        on_pitch = self._teams[side].on_pitch
        weights = [p.scoring_weight for p in on_pitch]
        if sum(weights) > 0:
            return self._rng.weighted_choice(on_pitch, weights)
        return self._rng.choice(on_pitch)

    def _show_yellow(self, side: Side, clock: int) -> None:
        state = self._teams[side]
        candidates = [p for p in state.on_pitch if p.id not in state.booked]
        if not candidates:
            return
        player = self._rng.choice(candidates)
        state.booked.add(player.id)
        self._emit(EventType.YELLOW_CARD, clock, side, player_id=player.id)

    def _show_red(self, side: Side, clock: int) -> None:
        state = self._teams[side]
        candidates = [p for p in state.on_pitch if p.position is not Position.GOALKEEPER]
        if not candidates:
            return
        player = self._rng.choice(candidates)
        if player.id in state.booked:  # second yellow
            self._emit(EventType.YELLOW_CARD, clock, side, player_id=player.id)
        state.on_pitch.remove(player)
        state.sent_off.add(player.id)
        state.reds += 1
        self._emit(EventType.RED_CARD, clock, side, player_id=player.id)

    def _substitute(self, side: Side, clock: int) -> None:
        state = self._teams[side]
        leaving = [p for p in state.on_pitch if p.position is not Position.GOALKEEPER]
        entering = [p for p in state.bench if p.position is not Position.GOALKEEPER]
        if not leaving or not entering:
            return
        off = self._rng.choice(leaving)
        on = self._rng.choice(entering)
        state.on_pitch[state.on_pitch.index(off)] = on
        state.bench.remove(on)
        self._emit(EventType.SUBSTITUTION, clock, side, player_id=on.id, replaced_player_id=off.id)

    def _emit_for(self, event_type: EventType, side: Side, clock: int) -> None:
        self._emit(event_type, clock, side)

    def _end_open_pressure(self, clock: int) -> None:
        """Closes pressure spells still running when the match stops."""
        for side in (Side.HOME, Side.AWAY):
            state = self._teams[side]
            if state.under_pressure:
                state.pressure_minutes_left = 0
                self._emit(EventType.PRESSURE_ENDED, clock, side)

    # ------------------------------------------------------------------ plumbing

    @staticmethod
    def _initial_state(team: Team) -> _TeamState:
        return _TeamState(
            team=team,
            on_pitch=[p for p in team.players if p.starter],
            bench=[p for p in team.players if not p.starter],
        )

    def _second(self, minute_start: int) -> int:
        return minute_start + self._rng.integer(0, SECONDS_PER_MINUTE - 1)

    def _half_end(self, clock: int) -> int:
        half_end = self.rules.half_minutes * SECONDS_PER_MINUTE
        return half_end - 1 if clock < half_end else self.rules.minutes * SECONDS_PER_MINUTE - 1

    def _schedule(self, clock: int, run: Callable[[int], None]) -> None:
        self._action_order += 1
        heapq.heappush(self._pending, _Action(clock, self._action_order, run))

    def _schedule_follow_up(self, origin: int, clock: int, run: Callable[[int], None]) -> None:
        self._schedule(min(clock, self._half_end(origin)), run)

    def _run_actions_until(self, end_clock: int) -> None:
        while self._pending and self._pending[0].clock_seconds < end_clock:
            action = heapq.heappop(self._pending)
            action.run(action.clock_seconds)

    def _emit(
        self,
        event_type: EventType,
        clock: int,
        side: Side | None = None,
        *,
        player_id: str = "",
        replaced_player_id: str = "",
        lineup_player_ids: tuple[str, ...] = (),
        var_overturned: bool = False,
    ) -> None:
        self._sequence += 1
        self._emitted.append(
            MatchEvent(
                event_id=str(uuid.uuid5(EVENT_ID_NAMESPACE, f"{self.match_id}:{self._sequence}")),
                match_id=self.match_id,
                sequence=self._sequence,
                type=event_type,
                clock_seconds=clock,
                home_score=self._score[Side.HOME],
                away_score=self._score[Side.AWAY],
                side=side,
                player_id=player_id,
                replaced_player_id=replaced_player_id,
                lineup_player_ids=lineup_player_ids,
                var_overturned=var_overturned,
                home_team_id=self._teams[Side.HOME].team.id,
                away_team_id=self._teams[Side.AWAY].team.id,
            )
        )

    def _flush(self, minute: int) -> MinuteEvents:
        block = MinuteEvents(minute, tuple(self._emitted))
        self._emitted.clear()
        return block
