"""League loading and settings precedence."""

from pathlib import Path

import pytest
from pydantic import ValidationError

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, SimulatorSettings, load_league
from feed_simulator.domain.models import MatchRules, Position
from feed_simulator.domain.squads import PlayerOverride, SquadTemplate, TeamSpec, build_team


def test_default_league_is_valid() -> None:
    league = load_league(DEFAULT_LEAGUE_PATH)
    assert len(league.teams) == 20
    for home in league.teams:
        for away in league.teams:
            if home is not away:
                league.rules.check_fixture(home, away)


def test_yaml_overrides_rule_defaults(tmp_path: Path) -> None:
    path = tmp_path / "league.yaml"
    path.write_text(
        "rules: {base_goals_per_90: 1.1, corners_per_90: 7}\n"
        "teams:\n"
        "  - {id: a, name: A, attack: 1, defense: 1}\n"
        "  - {id: b, name: B, attack: 1, defense: 1}\n"
    )
    rules = load_league(path).rules
    assert rules.base_goals_per_90 == 1.1
    assert rules.corners_per_90 == 7
    assert rules.home_advantage == MatchRules().home_advantage


def test_minutes_override_shrinks_substitution_window() -> None:
    rules = load_league(DEFAULT_LEAGUE_PATH, minutes_override=20).rules
    assert rules.minutes == 20
    low, high = rules.substitution_window
    assert 1 <= low <= high <= 20


def test_env_overrides_defaults_and_cli_overrides_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("SIM_MATCHES", "7")
    monkeypatch.setenv("SIM_SPEED", "50")
    assert SimulatorSettings(_env_file=None).matches == 7  # type: ignore[call-arg]
    settings = SimulatorSettings(_env_file=None, speed=20)  # type: ignore[call-arg]
    assert (settings.matches, settings.speed) == (7, 20)


@pytest.mark.parametrize("speed", [0.5, 101, -1])
def test_speed_outside_range_is_rejected(speed: float) -> None:
    with pytest.raises(ValidationError, match="speed"):
        SimulatorSettings(_env_file=None, speed=speed)  # type: ignore[call-arg]


@pytest.mark.parametrize("speed", [0, 1, 100])
def test_speed_limits_are_accepted(speed: float) -> None:
    assert SimulatorSettings(_env_file=None, speed=speed).speed == speed  # type: ignore[call-arg]


def test_built_squad_follows_template_and_overrides() -> None:
    team = build_team(
        TeamSpec(
            id="t",
            name="T",
            attack=1,
            defense=1,
            players={9: PlayerOverride(name="Star", scoring_weight=2.0)},
        ),
        SquadTemplate(),
    )
    starters = [p for p in team.players if p.starter]
    assert len(starters) == 11 and len(team.players) == 18
    assert sum(p.position is Position.GOALKEEPER for p in starters) == 1
    star = next(p for p in team.players if p.id == "t-09")
    assert (star.name, star.scoring_weight, star.position) == ("Star", 2.0, Position.FORWARD)


def test_override_of_unknown_shirt_number_is_rejected() -> None:
    with pytest.raises(ValueError, match="unknown shirt numbers"):
        build_team(
            TeamSpec(id="t", name="T", attack=1, defense=1, players={99: PlayerOverride()}),
            SquadTemplate(),
        )


def test_fixture_with_too_few_goals_for_penalties_is_rejected() -> None:
    weak = build_team(TeamSpec(id="w", name="W", attack=0.01, defense=0.01), SquadTemplate())
    with pytest.raises(ValueError, match="penalty goal rate"):
        MatchRules().check_fixture(weak, weak)


def test_default_league_ships_inside_the_package() -> None:
    """Installed as a wheel (e.g. in the Docker image), the league must still be found."""
    import feed_simulator

    package_dir = Path(feed_simulator.__file__).resolve().parent
    assert DEFAULT_LEAGUE_PATH.is_file()
    assert DEFAULT_LEAGUE_PATH.is_relative_to(package_dir)
