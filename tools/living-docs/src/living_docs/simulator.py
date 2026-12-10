"""Interactive simulator page: the HTML template filled with the manifest as JSON."""

import json
from importlib.resources import files
from pathlib import Path
from typing import Any

from feed_simulator.app.config import load_league
from feed_simulator.domain.events import Side
from living_docs.model import Metric, Metrics, System

PLACEHOLDER = "__DATA__"
MIN_ODDS = 1.01  # business rule 4
MIN_PROBABILITY = 0.004  # business rule 4


def _value_text(metric: Metric) -> str:
    value = metric.value
    if value == int(value):
        return f"{int(value):,}".replace(",", ".")
    return f"{value:,.1f}".replace(",", "X").replace(".", ",").replace("X", ".")


def build_data(system: System, metrics: Metrics, league_path: Path) -> dict[str, Any]:
    league = load_league(league_path)
    teams = {team.id: team for team in league.teams}
    home, away = teams[system.simulator.home], teams[system.simulator.away]
    rules = league.rules
    return {
        "components": [
            {
                "id": c.id, "name": c.name, "tech": c.tech, "role": c.role, "phase": c.phase,
                "path": c.path, "at": list(c.at), "status": system.component_status(c).value,
            }
            for c in system.components
        ],
        "links": [
            {
                "from": lk.from_, "to": lk.to, "kind": lk.kind, "message": lk.message,
                "via": lk.via, "status": system.link_status(lk).value,
                "phase": system.link_phase(lk),
            }
            for lk in system.links
        ],
        "scenarios": [
            {"id": s.id, "title": s.title,
             "steps": [{"from": st.from_, "to": st.to, "say": st.say} for st in s.steps]}
            for s in system.scenarios
        ],
        "phases": [
            {"number": p.number, "name": p.name, "status": system.phase_status(p).value}
            for p in system.phases
        ],
        "metrics": [
            {
                "component": m.component, "label": m.label, "value_text": _value_text(m),
                "unit": m.unit, "date": m.measured_on.strftime("%d/%m/%Y"), "command": m.command,
            }
            for m in metrics.metrics
        ],
        "fixture": {
            "home": home.name,
            "away": away.name,
            "lambda_home": round(rules.expected_goals(home, away, Side.HOME), 6),
            "lambda_away": round(rules.expected_goals(home, away, Side.AWAY), 6),
            "margin": system.simulator.margin,
            "min_odds": MIN_ODDS,
            "min_probability": MIN_PROBABILITY,
            "red_own": rules.red_card_own_multiplier,
            "red_opponent": rules.red_card_opponent_multiplier,
        },
    }  # fmt: skip


def render_simulator(system: System, metrics: Metrics, league_path: Path) -> str:
    template = files("living_docs").joinpath("templates/simulator.html").read_text()
    if template.count(PLACEHOLDER) != 1:
        raise ValueError("simulator template must contain the data placeholder exactly once")
    data = json.dumps(build_data(system, metrics, league_path), ensure_ascii=False, sort_keys=True)
    # Keep the JSON from closing the script element early.
    data = data.replace("</", "<\\/")
    return template.replace(PLACEHOLDER, data)
