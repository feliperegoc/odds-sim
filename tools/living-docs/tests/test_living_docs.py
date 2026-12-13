"""Manifest validation and the three rendered views."""

import json
import re
import shutil
import subprocess
from pathlib import Path
from xml.dom import minidom

import pytest
import yaml
from pydantic import ValidationError

from living_docs.cli import Paths, render_all, stale_files
from living_docs.model import Status, load_metrics, load_system
from living_docs.readme import END_MARKER, START_MARKER, render_section, splice
from living_docs.simulator import build_data, render_simulator
from living_docs.svg import TRAFFIC_DOTS, render_svg

ROOT = Path(__file__).resolve().parents[3]
PATHS = Paths(ROOT)


@pytest.fixture(scope="module")
def system():  # type: ignore[no-untyped-def]
    return load_system(PATHS.system)


@pytest.fixture(scope="module")
def metrics(system):  # type: ignore[no-untyped-def]
    return load_metrics(PATHS.metrics, system)


def _raw() -> dict:  # type: ignore[type-arg]
    return yaml.safe_load(PATHS.system.read_text())


# ------------------------------------------------------------------ manifest


def test_manifest_is_valid(system) -> None:  # type: ignore[no-untyped-def]
    assert system.components and system.links and system.scenarios


def test_unknown_link_end_is_rejected() -> None:
    raw = _raw()
    link = {"from": "feed", "to": "nowhere", "kind": "event", "message": "x", "via": "y"}
    raw["links"].append(link)
    with pytest.raises(ValidationError, match="unknown component"):
        load_system_from(raw)


def test_scenario_step_must_follow_a_link() -> None:
    raw = _raw()
    raw["scenarios"][0]["steps"].append({"from": "clients", "to": "feed", "say": "x"})
    with pytest.raises(ValidationError, match="not a link"):
        load_system_from(raw)


def test_typo_in_yaml_mapping_is_rejected() -> None:
    raw = _raw()
    raw["phases"][0]["extra"] = None  # what an unquoted comma in a flow mapping produces
    with pytest.raises(ValidationError, match="Extra inputs"):
        load_system_from(raw)


def load_system_from(raw: dict) -> object:  # type: ignore[type-arg]
    from living_docs.model import System

    return System.model_validate(raw)


def test_status_follows_phases(system) -> None:  # type: ignore[no-untyped-def]
    for component in system.components:
        status = system.component_status(component)
        if component.phase <= system.approved_through:
            assert status is Status.READY
        elif component.phase == system.current_phase:
            assert status is Status.BUILDING
        else:
            assert status in {Status.PLANNED, Status.INFRA_READY}


def test_link_can_be_built_after_its_endpoints() -> None:
    raw = _raw()
    raw["approved_through"], raw["current_phase"] = 6, 7
    link = next(lk for lk in raw["links"] if (lk["from"], lk["to"]) == ("clients", "api"))
    link["phase"] = 7
    system = load_system_from(raw)
    built = next(lk for lk in system.links if (lk.from_, lk.to) == ("clients", "api"))
    assert system.link_phase(built) == 7
    assert system.link_status(built) is Status.BUILDING


def test_link_phase_cannot_precede_its_endpoints() -> None:
    raw = _raw()
    link = next(lk for lk in raw["links"] if (lk["from"], lk["to"]) == ("clients", "api"))
    link["phase"] = 1
    with pytest.raises(ValidationError, match="before its endpoints"):
        load_system_from(raw)


def test_metrics_never_come_from_future_phases(system, metrics) -> None:  # type: ignore[no-untyped-def]
    assert all(m.phase <= system.current_phase for m in metrics.metrics)


# ------------------------------------------------------------------ svg


def test_svg_is_well_formed_and_animated(system) -> None:  # type: ignore[no-untyped-def]
    svg = render_svg(system)
    minidom.parseString(svg)  # raises on invalid XML (e.g. duplicate attributes)
    hops = sum(len(s.steps) for s in system.scenarios)
    event_steps = len(next(s for s in system.scenarios if s.id == "event").steps)
    assert svg.count('class="traffic"') == TRAFFIC_DOTS * event_steps
    assert svg.count("<animateMotion") == hops + TRAFFIC_DOTS * event_steps
    for component in system.components:
        assert component.name.replace("&", "&amp;") in svg


def test_svg_key_times_are_valid(system) -> None:  # type: ignore[no-untyped-def]
    for key_times in re.findall(r'keyTimes="([^"]+)"', render_svg(system)):
        values = [float(v) for v in key_times.split(";")]
        assert values[0] == 0 and values[-1] == 1
        assert values == sorted(values)


# ------------------------------------------------------------------ readme


def test_readme_section_lists_every_component_and_metric(system, metrics) -> None:  # type: ignore[no-untyped-def]
    section = render_section(system, metrics)
    assert section.startswith(START_MARKER) and section.endswith(END_MARKER)
    for component in system.components:
        assert component.name in section
    for metric in metrics.metrics:
        assert metric.command in section


def test_splice_replaces_only_between_markers() -> None:
    readme = f"before\n{START_MARKER}\nold\n{END_MARKER}\nafter\n"
    assert splice(readme, f"{START_MARKER}\nnew\n{END_MARKER}") == (
        f"before\n{START_MARKER}\nnew\n{END_MARKER}\nafter\n"
    )
    with pytest.raises(ValueError, match="markers"):
        splice("no markers here", "x")


# ------------------------------------------------------------------ simulator


def test_simulator_data_uses_league_rates(system, metrics) -> None:  # type: ignore[no-untyped-def]
    data = build_data(system, metrics, PATHS.league)
    fixture = data["fixture"]
    assert fixture["lambda_home"] == pytest.approx(1.3 * 1.25 * 1.0 * 1.0)
    assert fixture["margin"] == system.simulator.margin
    assert {c["id"] for c in data["components"]} == {c.id for c in system.components}


def test_simulator_embeds_valid_json_and_script(system, metrics, tmp_path: Path) -> None:  # type: ignore[no-untyped-def]
    page = render_simulator(system, metrics, PATHS.league)
    assert "__DATA__" not in page
    data = re.search(r'<script type="application/json" id="data">(.*?)</script>', page, re.S)
    assert data is not None
    json.loads(data.group(1))
    script = re.findall(r"<script>(.*?)</script>", page, re.S)[-1]
    node = shutil.which("node")
    if node is None:
        pytest.skip("node not installed")
    file = tmp_path / "sim.js"
    file.write_text(script)
    result = subprocess.run([node, "--check", str(file)], capture_output=True, text=True)
    assert result.returncode == 0, result.stderr


# ------------------------------------------------------------------ check


def test_committed_docs_are_up_to_date() -> None:
    assert stale_files(PATHS) == [], "run `make docs` and commit the result"


def test_render_all_covers_three_files() -> None:
    assert set(render_all(PATHS)) == {PATHS.readme, PATHS.svg, PATHS.simulator}


@pytest.mark.parametrize(
    ("value", "text"),
    [(75469, "75.469"), (14, "14"), (5.82, "5,82"), (3.5, "3,5"), (0.21458, "0,21458"),
     (7.6e-11, "7,6e-11"), (1663, "1.663")],
)  # fmt: skip
def test_measured_values_keep_their_precision(value: float, text: str) -> None:
    from living_docs.model import format_value

    assert format_value(value) == text


def test_blocks_open_a_modal_instead_of_a_panel(system, metrics) -> None:  # type: ignore[no-untyped-def]
    page = render_simulator(system, metrics, PATHS.league)
    assert '<dialog class="info" id="info"' in page
    assert "showModal()" in page and "openInfo(c)" in page
    assert 'id="detail"' not in page


def test_animation_is_brisk(system) -> None:  # type: ignore[no-untyped-def]
    """The whole scenario cycle fits in 12 s and background traffic never stops."""
    durations = {float(d) for d in re.findall(r'dur="([0-9.]+)s"', render_svg(system))}
    assert max(durations) <= 12
    assert TRAFFIC_DOTS >= 3
