import pytest

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.domain.models import League, MatchRules, Team
from feed_simulator.domain.squads import SquadTemplate, TeamSpec, build_team


@pytest.fixture(scope="session")
def league() -> League:
    return load_league(DEFAULT_LEAGUE_PATH)


def make_team(team_id: str, attack: float = 1.0, defense: float = 1.0) -> Team:
    return build_team(
        TeamSpec(id=team_id, name=team_id.title(), attack=attack, defense=defense),
        SquadTemplate(),
    )


@pytest.fixture(scope="session")
def home() -> Team:
    return make_team("home-team", attack=1.2, defense=0.9)


@pytest.fixture(scope="session")
def away() -> Team:
    return make_team("away-team", attack=0.9, defense=1.1)


@pytest.fixture(scope="session")
def rules() -> MatchRules:
    return MatchRules()
