"""Fake match feed. The real simulation arrives in phase 2."""

__version__ = "0.0.0"


def expected_goals(rate_per_90: float, minutes: float) -> float:
    """Expected goals for a Poisson process with a given rate per 90 minutes."""
    if rate_per_90 < 0 or minutes < 0:
        raise ValueError("rate and minutes must be non-negative")
    return rate_per_90 * minutes / 90.0
