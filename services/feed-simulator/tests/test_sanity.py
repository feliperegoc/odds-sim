import pytest
from hypothesis import given
from hypothesis import strategies as st

from feed_simulator import __version__, expected_goals


def test_version_is_set() -> None:
    assert __version__ == "0.0.0"


def test_full_match_returns_rate() -> None:
    assert expected_goals(1.5, 90) == pytest.approx(1.5)


def test_negative_rate_is_rejected() -> None:
    with pytest.raises(ValueError):
        expected_goals(-1.0, 90)


@given(
    st.floats(min_value=0, max_value=10, allow_nan=False),
    st.floats(min_value=0, max_value=90, allow_nan=False),
)
def test_expected_goals_never_exceeds_full_match(rate: float, minutes: float) -> None:
    assert 0 <= expected_goals(rate, minutes) <= rate + 1e-12
