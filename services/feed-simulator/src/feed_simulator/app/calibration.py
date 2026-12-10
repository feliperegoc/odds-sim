"""Calibration report: expected versus simulated means over many matches.

Usage: odds-sim-calibrate --matches 10000 --seed 1
Prints a Markdown table with the 99% confidence interval of each simulated mean.
"""

import argparse
import statistics
from collections.abc import Sequence
from dataclasses import dataclass

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.domain.events import EventType, Side
from feed_simulator.domain.intensity import pressure_activity
from feed_simulator.domain.models import League, MatchRules, Team
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator

Z_99 = statistics.NormalDist().inv_cdf(0.995)


@dataclass(frozen=True)
class Row:
    fixture: str
    metric: str
    expected: float
    mean: float
    half_width: float

    @property
    def within(self) -> bool:
        return abs(self.mean - self.expected) <= self.half_width


def _row(fixture: str, metric: str, expected: float, values: list[float]) -> Row:
    half_width = Z_99 * statistics.stdev(values) / len(values) ** 0.5
    return Row(fixture, metric, expected, statistics.fmean(values), half_width)


def calibrate(league: League, home: Team, away: Team, matches: int, seed: int) -> list[Row]:
    rules: MatchRules = league.rules
    finals, reds, corners = [], [], []
    for i in range(matches):
        events = MatchSimulator(f"cal-{i}", home, away, rules, Rng(f"cal:{seed}:{i}")).run()
        if events[-1].type is not EventType.FULL_TIME:
            continue
        finals.append(events[-1])
        home_events = [e for e in events if e.side is Side.HOME]
        reds.append(float(sum(e.type is EventType.RED_CARD for e in home_events)))
        corners.append(float(sum(e.type is EventType.CORNER for e in home_events)))
    scale = rules.minutes / 90
    label = f"{home.name} x {away.name}"
    expected_corners = sum(
        rules.corners_per_90 / 90 * (1 + q * (rules.pressure_multiplier - 1))
        for q in pressure_activity(rules)
    )
    return [
        _row(label, "home goals", rules.expected_goals(home, away, Side.HOME) * scale,
             [float(e.home_score) for e in finals]),
        _row(label, "away goals", rules.expected_goals(home, away, Side.AWAY) * scale,
             [float(e.away_score) for e in finals]),
        _row(label, "home red cards", rules.red_cards_per_90 * scale, reds),
        _row(label, "home corners", expected_corners, corners),
    ]  # fmt: skip


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="odds-sim-calibrate")
    parser.add_argument("--matches", type=int, default=10_000)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args(argv)

    league = load_league(DEFAULT_LEAGUE_PATH)
    by_id = {team.id: team for team in league.teams}
    pairs = [("porto-azul", "operario-central"), ("lagoa-funda", "estrela-polar"),
             ("santa-brisa", "vale-verde")]  # fmt: skip
    rows = [
        row
        for home_id, away_id in pairs
        for row in calibrate(league, by_id[home_id], by_id[away_id], args.matches, args.seed)
    ]
    print(f"{args.matches} matches per fixture, seed {args.seed}, 99% confidence interval\n")
    print("| Fixture | Metric | Expected | Simulated | 99% CI | Within |")
    print("|---|---|---:|---:|---:|:---:|")
    for r in rows:
        print(
            f"| {r.fixture} | {r.metric} | {r.expected:.4f} | {r.mean:.4f} "
            f"| ±{r.half_width:.4f} | {'yes' if r.within else 'NO'} |"
        )
    return 0 if all(r.within for r in rows) else 1
