"""Deterministic random source.

Only `random.Random.random()` is used, because it is the one method whose output
Python guarantees to stay the same across versions for a given seed. Every other
draw (Bernoulli, integers, weighted choice) is derived from it here.
"""

import random
from collections.abc import Sequence


class Rng:
    """Seeded random source with the draws the simulator needs."""

    __slots__ = ("_random",)

    def __init__(self, seed: str | int) -> None:
        self._random = random.Random(str(seed))

    def uniform(self) -> float:
        """Uniform float in [0, 1)."""
        return self._random.random()

    def bernoulli(self, probability: float) -> bool:
        """True with the given probability (clamped to [0, 1])."""
        return self._random.random() < probability

    def integer(self, low: int, high: int) -> int:
        """Uniform integer in [low, high], both inclusive."""
        if high < low:
            raise ValueError(f"empty range [{low}, {high}]")
        return low + min(int(self._random.random() * (high - low + 1)), high - low)

    def choice[T](self, items: Sequence[T]) -> T:
        """Uniform choice from a non-empty sequence."""
        if not items:
            raise ValueError("cannot choose from an empty sequence")
        return items[self.integer(0, len(items) - 1)]

    def weighted_choice[T](self, items: Sequence[T], weights: Sequence[float]) -> T:
        """Choice proportional to non-negative weights with a positive total."""
        if len(items) != len(weights) or not items:
            raise ValueError("items and weights must be non-empty and of equal length")
        total = sum(weights)
        if total <= 0:
            raise ValueError("weights must have a positive total")
        target = self._random.random() * total
        cumulative = 0.0
        for item, weight in zip(items, weights, strict=True):
            cumulative += weight
            if target < cumulative:
                return item
        return items[-1]
