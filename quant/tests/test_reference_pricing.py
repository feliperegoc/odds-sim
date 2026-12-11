"""Reference pricing: analytic cross-checks and properties of rules 1-4."""

from math import exp

import numpy as np
import pytest
from hypothesis import assume, given, settings
from hypothesis import strategies as st
from scipy.stats import poisson, skellam

from odds_quant.reference_pricing import (
    LiveAdjustments,
    MarginMethod,
    MarketType,
    MatchRates,
    MatchState,
    PlayerShare,
    PricingConfig,
    apply_margin,
    asian_handicap,
    final_score_distribution,
    price_match,
    score_matrix,
)

rates_st = st.floats(min_value=0.05, max_value=4.0, allow_nan=False)
margin_st = st.floats(min_value=0.0, max_value=0.2, allow_nan=False)
method_st = st.sampled_from(list(MarginMethod))


@st.composite
def matches(draw: st.DrawFn) -> tuple[MatchRates, MatchState]:
    home, away = draw(rates_st), draw(rates_st)
    rho_limit = min(1.0, 1 / (home * away), 1 / home, 1 / away)
    rho = draw(st.floats(min_value=-0.9 * rho_limit, max_value=0.9 * min(1.0, 1 / (home * away))))
    minute = draw(st.floats(min_value=0, max_value=90))
    state = MatchState(
        minute=minute,
        home_goals=draw(st.integers(0, 4)),
        away_goals=draw(st.integers(0, 4)),
        home_reds=draw(st.integers(0, 2)),
        away_reds=draw(st.integers(0, 2)),
    )
    return MatchRates(home, away, rho), state


def fair(market) -> list[float]:  # type: ignore[no-untyped-def]
    return [s.fair_probability for s in market.selections]


# ---------------------------------------------------------------------------- score model


@given(rates_st, rates_st)
def test_score_matrix_is_a_distribution(home: float, away: float) -> None:
    matrix = score_matrix(home, away)
    assert matrix.min() >= 0
    assert matrix.sum() == pytest.approx(1.0, abs=1e-12)


def test_independent_poisson_matches_skellam() -> None:
    home, away = 1.6, 1.1
    matrix = score_matrix(home, away, rho=0.0, max_goals=25)
    diff = np.subtract.outer(np.arange(26), np.arange(26))
    assert matrix[diff > 0].sum() == pytest.approx(skellam.sf(0, home, away), abs=1e-9)
    assert matrix[diff == 0].sum() == pytest.approx(skellam.pmf(0, home, away), abs=1e-9)
    assert matrix[0, 0] == pytest.approx(poisson.pmf(0, home) * poisson.pmf(0, away), rel=1e-9)


def test_negative_rho_inflates_draws_at_low_scores() -> None:
    plain = score_matrix(1.3, 1.1, rho=0.0)
    corrected = score_matrix(1.3, 1.1, rho=-0.1)
    assert corrected[0, 0] > plain[0, 0] and corrected[1, 1] > plain[1, 1]
    assert corrected[1, 0] < plain[1, 0] and corrected[0, 1] < plain[0, 1]


def test_invalid_rho_is_rejected() -> None:
    with pytest.raises(ValueError, match="rho"):
        MatchRates(2.0, 2.0, rho=0.5)  # 1 - 2*2*0.5 < 0


# ---------------------------------------------------------------------------- margins


@settings(max_examples=300)
@given(
    st.lists(st.floats(min_value=0.001, max_value=1.0), min_size=2, max_size=6),
    margin_st,
    method_st,
)
def test_margin_sum_is_one_plus_margin(
    weights: list[float], margin: float, method: MarginMethod
) -> None:
    total = sum(weights)
    probs = [w / total for w in weights]
    assume(max(probs) < 0.999)
    implied = apply_margin(probs, margin, method)
    assert sum(implied) == pytest.approx(1 + margin, abs=1e-6)
    assert all(q >= p - 1e-12 for p, q in zip(probs, implied, strict=True))


def test_proportional_keeps_ratios() -> None:
    implied = apply_margin([0.5, 0.3, 0.2], 0.06, MarginMethod.PROPORTIONAL)
    assert implied == pytest.approx([0.53, 0.318, 0.212])


@pytest.mark.parametrize("method", [MarginMethod.POWER, MarginMethod.SHIN])
def test_longshots_carry_more_margin(method: MarginMethod) -> None:
    probs = [0.7, 0.2, 0.1]
    implied = apply_margin(probs, 0.08, method)
    loads = [q / p for p, q in zip(probs, implied, strict=True)]
    assert loads[0] < loads[1] < loads[2]


def test_decided_market_gets_no_margin() -> None:
    assert apply_margin([1.0, 0.0], 0.06, MarginMethod.SHIN) == [1.0, 0.0]


# ---------------------------------------------------------------------------- markets


@settings(max_examples=200, deadline=None)
@given(matches(), margin_st, method_st)
def test_every_market_is_a_distribution(
    match: tuple[MatchRates, MatchState], margin: float, method: MarginMethod
) -> None:
    rates, state = match
    config = PricingConfig(margin=margin, method=method)
    players = [PlayerShare("p9", home=True, share=0.3), PlayerShare("q7", home=False, share=0.2)]
    for market in price_match(rates, state, config, players):
        probs = fair(market)
        assert all(0 <= p <= 1 for p in probs)
        assert sum(probs) == pytest.approx(1.0, abs=1e-9)
        assert 0 <= market.push_probability <= 1
        for selection in market.selections:
            assert selection.odds >= config.min_odds
            assert selection.published == (selection.fair_probability >= config.min_probability)
        if max(probs) < 0.999:
            implied = sum(s.implied_probability for s in market.selections)
            assert implied == pytest.approx(1 + margin, abs=1e-6)


def test_pre_match_has_every_rule_1_market() -> None:
    markets = price_match(MatchRates(1.5, 1.1, -0.05), players=[PlayerShare("p9", True, 0.3)])
    kinds = [(m.market_type, m.line) for m in markets]
    assert kinds.count((MarketType.MATCH_RESULT, 0.0)) == 1
    assert {line for kind, line in kinds if kind is MarketType.TOTAL_GOALS} == {
        0.5,
        1.5,
        2.5,
        3.5,
        4.5,
    }
    assert {line for kind, line in kinds if kind is MarketType.ASIAN_HANDICAP} == {
        -1.5,
        -1.0,
        -0.5,
        0.0,
        0.5,
        1.0,
        1.5,
    }
    assert (MarketType.BOTH_TEAMS_TO_SCORE, 0.0) in kinds
    assert (MarketType.PLAYER_TO_SCORE, 0.0) in kinds


def test_handicap_minus_half_equals_home_win() -> None:
    rates, state, config = MatchRates(1.4, 1.2), MatchState(), PricingConfig()
    markets = price_match(rates, state, config)
    home_win = fair(markets[0])[0]
    matrix = final_score_distribution(rates, state, config)
    handicap = asian_handicap(matrix, state, -0.5, config)
    assert fair(handicap)[0] == pytest.approx(home_win, abs=1e-12)
    assert handicap.push_probability == 0


def test_level_handicap_pushes_on_a_draw() -> None:
    rates, state, config = MatchRates(1.4, 1.2), MatchState(), PricingConfig()
    draw = fair(price_match(rates, state, config)[0])[1]
    level = asian_handicap(final_score_distribution(rates, state, config), state, 0.0, config)
    assert level.push_probability == pytest.approx(draw, abs=1e-12)


def test_finished_match_is_decided() -> None:
    state = MatchState(minute=90, home_goals=2, away_goals=1)
    result = price_match(MatchRates(1.4, 1.2), state)[0]
    assert fair(result) == [1.0, 0.0, 0.0]
    assert [s.published for s in result.selections] == [True, False, False]


def test_over_is_decided_once_the_line_is_passed() -> None:
    state = MatchState(minute=60, home_goals=2, away_goals=1)
    over_2_5 = next(m for m in price_match(MatchRates(1.4, 1.2), state) if m.line == 2.5)
    assert fair(over_2_5) == [1.0, 0.0]


def test_time_running_out_lowers_the_over_at_0_0() -> None:
    def over(minute: float) -> float:
        markets = price_match(MatchRates(1.4, 1.2), MatchState(minute=minute))
        return fair(
            next(m for m in markets if m.market_type is MarketType.TOTAL_GOALS and m.line == 2.5)
        )[0]

    values = [over(minute) for minute in (0, 30, 60, 85)]
    assert values == sorted(values, reverse=True)


def test_red_card_lowers_home_chances() -> None:
    before = fair(price_match(MatchRates(1.4, 1.2), MatchState(minute=30))[0])[0]
    after = fair(price_match(MatchRates(1.4, 1.2), MatchState(minute=30, home_reds=1))[0])[0]
    assert after < before


def test_player_prop_uses_poisson_thinning() -> None:
    markets = price_match(MatchRates(1.5, 1.0), players=[PlayerShare("p9", True, 0.4)])
    prop = markets[-1]
    assert fair(prop)[0] == pytest.approx(1 - exp(-0.4 * 1.5))
    benched = price_match(MatchRates(1.5, 1.0), players=[PlayerShare("p9", True, 0.0)])[-1]
    assert fair(benched)[0] == 0 and not benched.selections[0].published


def test_min_odds_and_min_probability() -> None:
    config = PricingConfig(margin=0.06)
    state = MatchState(minute=89, home_goals=3, away_goals=0)
    result = price_match(MatchRates(1.4, 1.2), state, config)[0]
    home, _draw, away = result.selections
    assert home.odds == 1.01  # 1 / 1.06 would be below the floor
    assert not away.published and away.fair_probability < 0.004


def test_shin_falls_back_to_proportional_when_margin_is_unreachable() -> None:
    # Shin's booksum is at most (sum of sqrt(p))**2, about 1.02 here: 12.5% cannot be reached.
    probs = [0.9999, 0.0001]
    implied = apply_margin(probs, 0.125, MarginMethod.SHIN)
    assert implied == pytest.approx(apply_margin(probs, 0.125, MarginMethod.PROPORTIONAL))
    assert sum(implied) == pytest.approx(1.125, abs=1e-9)


def test_rho_only_applies_to_a_true_pre_match_state() -> None:
    # Minute 0 with goals or cards already recorded is not pre-match: the low-score correction
    # describes the whole match and must not be applied to adjusted remaining rates.
    rates = MatchRates(3.58, 0.95, -0.2)
    state = MatchState(minute=0, home_goals=4, away_goals=1, away_reds=2)
    config = PricingConfig(adjustments=LiveAdjustments(trailing=1.18, leading=1.07))
    markets = price_match(rates, state, config)
    assert sum(fair(markets[0])) == pytest.approx(1.0)
    plain = price_match(MatchRates(3.58, 0.95, 0.0), state, config)
    assert fair(markets[0]) == pytest.approx(fair(plain[0]))
