"""Parity: the Rust pricing core reproduces the Python reference on 10,000 random states.

Every probability, implied probability, publication flag and push probability of every market,
and the odds of every published selection, must agree within 1e-6 (phase 4 acceptance). The
cases cover pre-match and live states, red cards, all three margin methods and player props,
with a fixed seed.
"""

import json
import os
import shutil
import subprocess
from dataclasses import asdict
from pathlib import Path

import numpy as np
import pytest

from odds_quant.reference_pricing import (
    LiveAdjustments,
    MarginMethod,
    MatchRates,
    MatchState,
    PlayerShare,
    PricingConfig,
    price_match,
)

pytestmark = pytest.mark.parity

ROOT = Path(__file__).resolve().parents[2]
CASES = 10_000
TOLERANCE = 1e-6


def _cargo() -> list[str] | None:
    wrapper = ROOT / "scripts" / "cargo.sh"
    if wrapper.exists() and (
        shutil.which("cargo")
        or Path(os.path.expanduser("~/.cargo/bin/cargo")).exists()
        or Path("/opt/homebrew/opt/rustup/bin/cargo").exists()
    ):
        return [str(wrapper)]
    return None


def random_cases(n: int, seed: int) -> list[dict[str, object]]:
    rng = np.random.default_rng(seed)
    methods = list(MarginMethod)
    cases = []
    for k in range(n):
        home, away = rng.uniform(0.05, 4.0, size=2)
        limit_low = min(1.0, 1 / home, 1 / away, 1 / (home * away))
        limit_high = min(1.0, 1 / (home * away))
        rho = float(rng.uniform(-0.9 * limit_low, 0.9 * limit_high)) if k % 3 else 0.0
        minute = float(rng.choice([0.0, 90.0])) if k % 10 == 0 else float(rng.uniform(0, 90))
        state = MatchState(
            minute=minute,
            home_goals=int(rng.integers(0, 5)),
            away_goals=int(rng.integers(0, 5)),
            home_reds=int(rng.integers(0, 3)),
            away_reds=int(rng.integers(0, 3)),
        )
        config = PricingConfig(
            margin=float(rng.uniform(0, 0.2)),
            method=methods[k % 3],
            adjustments=LiveAdjustments(
                trailing=float(rng.uniform(0.9, 1.3)), leading=float(rng.uniform(0.8, 1.1))
            ),
        )
        players = [
            PlayerShare("home-09", True, float(rng.uniform(0, 0.6)), bool(rng.random() < 0.2)),
            PlayerShare("away-11", False, float(rng.uniform(0, 0.6)), False),
        ]
        cases.append(
            {
                "rates": MatchRates(float(home), float(away), rho),
                "state": state,
                "config": config,
                "players": players,
            }
        )
    return cases


def to_json(case: dict[str, object]) -> str:
    config: PricingConfig = case["config"]  # type: ignore[assignment]
    payload = {
        "rates": asdict(case["rates"]),  # type: ignore[arg-type]
        "state": asdict(case["state"]),  # type: ignore[arg-type]
        "config": {
            **asdict(config),
            "method": config.method.value,
            "total_lines": list(config.total_lines),
            "handicap_lines": list(config.handicap_lines),
        },
        "players": [asdict(p) for p in case["players"]],  # type: ignore[attr-defined]
    }
    return json.dumps(payload)


@pytest.fixture(scope="module")
def parity_binary() -> Path:
    cargo = _cargo()
    if cargo is None:
        pytest.skip("Rust toolchain not available")
    subprocess.run(
        [*cargo, "build", "--release", "-q", "-p", "pricing-core", "--bin", "pricing-parity"],
        cwd=ROOT,
        check=True,
    )
    return ROOT / "target" / "release" / "pricing-parity"


def test_rust_matches_python_reference(parity_binary: Path) -> None:
    cases = random_cases(CASES, seed=20261210)
    stdin = "\n".join(to_json(c) for c in cases) + "\n"
    result = subprocess.run(
        [str(parity_binary)], input=stdin, capture_output=True, text=True, check=True
    )
    rust_lines = result.stdout.splitlines()
    assert len(rust_lines) == CASES

    worst = 0.0
    compared = 0
    for case, line in zip(cases, rust_lines, strict=True):
        expected = price_match(case["rates"], case["state"], case["config"], case["players"])  # type: ignore[arg-type]
        actual = json.loads(line)
        assert len(actual) == len(expected)
        for py, rs in zip(expected, actual, strict=True):
            assert rs["market_type"] == py.market_type.value
            assert rs["line"] == py.line and rs["player_id"] == py.player_id
            assert abs(rs["push_probability"] - py.push_probability) <= TOLERANCE
            for ps, rsel in zip(py.selections, rs["selections"], strict=True):
                assert rsel["selection_id"] == ps.selection_id
                assert rsel["published"] == ps.published, (case, py.market_type, ps)
                # Odds of unpublished selections (p < min_probability) never leave the engine and
                # are 1/q for q ~ 0, where 1e-16 of round-off is the gap between 9e15 and inf.
                fields = ["fair_probability", "implied_probability"]
                if ps.published:
                    fields.append("odds")
                for field in fields:
                    rust_value, python_value = rsel[field], getattr(ps, field)
                    if rust_value is None:  # JSON has no infinity: serde writes null
                        assert python_value == float("inf"), (field, case)
                        continue
                    gap = abs(rust_value - python_value)
                    worst = max(worst, gap)
                    assert gap <= TOLERANCE, (field, rsel[field], getattr(ps, field), case)
                compared += 1
    assert compared > CASES * 30
    print(f"\nparity: {CASES} states, {compared} selections, worst absolute gap {worst:.3e}")
