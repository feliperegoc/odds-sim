"""Animated architecture diagram for the README (SVG + SMIL, no JavaScript).

GitHub renders SVG images from the repository with their SMIL animations, so the README
can show messages travelling between components. Every scenario of the manifest plays in
turn; a dot on a link that does not exist yet is drawn hollow and faint.
"""

from dataclasses import dataclass
from xml.sax.saxutils import escape

from living_docs.model import KIND_LABELS, Component, Status, System

COLUMN_WIDTH = 240
ROW_HEIGHT = 128
NODE_W = 200
NODE_H = 74
LEFT = 20
TOP = 92
WIDTH = LEFT * 2 + COLUMN_WIDTH * 4 + NODE_W
HEIGHT = TOP + ROW_HEIGHT * 3 + NODE_H + 86
HOP_SECONDS = 0.45
SCENARIO_GAP_SECONDS = 0.9
# Background traffic: small dots that keep running along the critical path ("event" scenario).
TRAFFIC_DOTS = 4
TRAFFIC_HOP_SECONDS = 0.35

KIND_COLOURS = {"event": "#d9480f", "odds": "#2b8a3e", "bet": "#1864ab", "control": "#5c636a"}
INK = "#1f2328"
MUTED = "#6e7781"
PAPER = "#ffffff"
CRITICAL_BAND = "#fff4e6"
BUILDING_ACCENT = "#c8371e"


@dataclass(frozen=True)
class Box:
    x: float
    y: float

    @property
    def centre(self) -> tuple[float, float]:
        return self.x + NODE_W / 2, self.y + NODE_H / 2


def box_of(component: Component) -> Box:
    col, row = component.at
    return Box(LEFT + col * COLUMN_WIDTH, TOP + row * ROW_HEIGHT)


def _edge_point(box: Box, towards: tuple[float, float]) -> tuple[float, float]:
    """Point where the segment from the box centre to `towards` leaves the box."""
    cx, cy = box.centre
    dx, dy = towards[0] - cx, towards[1] - cy
    if dx == 0 and dy == 0:
        return cx, cy
    scale = min(
        (NODE_W / 2) / abs(dx) if dx else float("inf"),
        (NODE_H / 2) / abs(dy) if dy else float("inf"),
    )
    return cx + dx * scale, cy + dy * scale


def segment(system: System, source: str, target: str) -> tuple[float, float, float, float]:
    a, b = box_of(system.component(source)), box_of(system.component(target))
    x1, y1 = _edge_point(a, b.centre)
    x2, y2 = _edge_point(b, a.centre)
    return x1, y1, x2, y2


def _fmt(value: float) -> str:
    return f"{value:.1f}".rstrip("0").rstrip(".")


def _node(system: System, component: Component) -> str:
    box = box_of(component)
    status = system.component_status(component)
    planned = status is Status.PLANNED
    stroke = BUILDING_ACCENT if status is Status.BUILDING else (MUTED if planned else INK)
    dash = ' stroke-dasharray="6 5"' if planned or status is Status.INFRA_READY else ""
    ink = MUTED if planned else INK
    pulse = (
        '<animate attributeName="stroke-opacity" values="1;0.35;1" dur="1.6s" '
        'repeatCount="indefinite"/>'
        if status is Status.BUILDING
        else ""
    )
    caption = f"Fase {component.phase} · {status.value}"
    if status is Status.INFRA_READY:
        caption = f"infra pronta · uso na Fase {component.phase}"
    cx = box.x + NODE_W / 2
    return (
        f'<g opacity="{0.62 if planned else 1}">'
        f'<rect x="{_fmt(box.x)}" y="{_fmt(box.y)}" width="{NODE_W}" height="{NODE_H}" rx="10" '
        f'fill="{PAPER}" stroke="{stroke}" stroke-width="{2.4 if not planned else 1.4}"{dash}>'
        f"{pulse}</rect>"
        f'<text x="{_fmt(cx)}" y="{_fmt(box.y + 26)}" text-anchor="middle" font-size="15" '
        f'font-weight="700" fill="{ink}">{escape(component.name)}</text>'
        f'<text x="{_fmt(cx)}" y="{_fmt(box.y + 45)}" text-anchor="middle" font-size="11.5" '
        f'fill="{MUTED}">{escape(_shorten(component.tech, 30))}</text>'
        f'<text x="{_fmt(cx)}" y="{_fmt(box.y + 63)}" text-anchor="middle" font-size="11" '
        f'font-weight="600" fill="{stroke}">{escape(caption)}</text>'
        "</g>"
    )


def _shorten(text: str, limit: int) -> str:
    return text if len(text) <= limit else text[: limit - 1].rstrip(" ·") + "…"


def _timeline(system: System) -> list[tuple[str, str, float, float, int]]:
    """(scenario title, link key, start, end, scenario index) for every hop, in seconds."""
    hops: list[tuple[str, str, float, float, int]] = []
    clock = 0.0
    for index, scenario in enumerate(system.scenarios):
        for step in scenario.steps:
            key = f"{step.from_}>{step.to}"
            hops.append((scenario.title, key, clock, clock + HOP_SECONDS, index))
            clock += HOP_SECONDS * 0.85
        clock += HOP_SECONDS * 0.15 + SCENARIO_GAP_SECONDS
    return hops


def _cycle_seconds(system: System) -> float:
    hops = _timeline(system)
    return hops[-1][3] + SCENARIO_GAP_SECONDS


def _window(start: float, end: float, total: float) -> tuple[str, str]:
    """keyTimes and opacity values that show something only between start and end."""
    eps = 0.0005
    s, e = start / total, min(end / total, 1 - eps)
    times = [0.0, max(s - eps, 0.0), s, e, min(e + eps, 1.0), 1.0]
    times = [round(t, 4) for t in times]
    for i in range(1, len(times)):
        times[i] = max(times[i], times[i - 1])
    return ";".join(map(str, times)), "0;0;1;1;0;0"


def _dots(system: System) -> str:
    total = _cycle_seconds(system)
    out: list[str] = []
    for _, key, start, end, _ in _timeline(system):
        source, target = key.split(">")
        link = next(lk for lk in system.links if (lk.from_, lk.to) == (source, target))
        x1, y1, x2, y2 = segment(system, source, target)
        colour = KIND_COLOURS[link.kind]
        planned = system.link_status(link) is Status.PLANNED
        # Visibility is animated through `opacity`; a planned path's dot is hollow instead.
        fill = (
            f'fill="{PAPER}" stroke="{colour}" stroke-width="2" stroke-opacity="0.75"'
            if planned
            else f'fill="{colour}"'
        )
        key_times, values = _window(start, end, total)
        s, e = round(start / total, 4), round(min(end / total, 0.9995), 4)
        motion_times = f"0;{s};{e};1"
        out.append(
            f'<circle r="6.5" {fill} opacity="0">'
            f'<animateMotion dur="{_fmt(total)}s" repeatCount="indefinite" calcMode="linear" '
            f'keyPoints="0;0;1;1" keyTimes="{motion_times}" '
            f'path="M {_fmt(x1)} {_fmt(y1)} L {_fmt(x2)} {_fmt(y2)}"/>'
            f'<animate attributeName="opacity" dur="{_fmt(total)}s" repeatCount="indefinite" '
            f'keyTimes="{key_times}" values="{values}"/>'
            "</circle>"
        )
    return "".join(out)


def _traffic(system: System) -> str:
    """Continuous, staggered flow along the critical path so the diagram never sits still."""
    scenario = next((s for s in system.scenarios if s.id == "event"), None)
    if scenario is None:
        return ""
    steps = scenario.steps
    period = len(steps) * TRAFFIC_HOP_SECONDS
    out: list[str] = []
    for dot in range(TRAFFIC_DOTS):
        begin = -dot * period / TRAFFIC_DOTS  # negative begin: already in flight at load
        for index, step in enumerate(steps):
            link = system.link_for(step)
            x1, y1, x2, y2 = segment(system, step.from_, step.to)
            colour = KIND_COLOURS[link.kind]
            planned = system.link_status(link) is Status.PLANNED
            paint = (
                f'fill="{PAPER}" stroke="{colour}" stroke-width="1.5"'
                if planned
                else f'fill="{colour}"'
            )
            start = index * TRAFFIC_HOP_SECONDS
            end = start + TRAFFIC_HOP_SECONDS
            key_times, values = _window(start, end, period)
            s, e = round(start / period, 4), round(min(end / period, 0.9995), 4)
            out.append(
                f'<circle class="traffic" r="4" {paint} opacity="0">'
                f'<animateMotion dur="{_fmt(period)}s" begin="{_fmt(begin)}s" '
                f'repeatCount="indefinite" calcMode="linear" keyPoints="0;0;1;1" '
                f'keyTimes="0;{s};{e};1" path="M {_fmt(x1)} {_fmt(y1)} L {_fmt(x2)} {_fmt(y2)}"/>'
                f'<animate attributeName="opacity" dur="{_fmt(period)}s" begin="{_fmt(begin)}s" '
                f'repeatCount="indefinite" keyTimes="{key_times}" '
                f'values="{values.replace("1", "0.55")}"/>'
                "</circle>"
            )
    return "".join(out)


def _captions(system: System) -> str:
    total = _cycle_seconds(system)
    hops = _timeline(system)
    out: list[str] = []
    for index, scenario in enumerate(system.scenarios):
        mine = [h for h in hops if h[4] == index]
        key_times, values = _window(mine[0][2], mine[-1][3] + SCENARIO_GAP_SECONDS * 0.8, total)
        out.append(
            f'<text x="{LEFT}" y="62" font-size="15" font-weight="600" fill="{INK}" opacity="0">'
            f"Cenário {index + 1}/{len(system.scenarios)}: {escape(scenario.title)}"
            f'<animate attributeName="opacity" dur="{_fmt(total)}s" repeatCount="indefinite" '
            f'keyTimes="{key_times}" values="{values}"/></text>'
        )
    return "".join(out)


def _legend(system: System) -> str:
    y = HEIGHT - 30
    parts: list[str] = []
    x: float = LEFT
    for kind, colour in KIND_COLOURS.items():
        parts.append(f'<circle cx="{_fmt(x + 6)}" cy="{y - 4}" r="6" fill="{colour}"/>')
        label = KIND_LABELS[kind]
        parts.append(
            f'<text x="{_fmt(x + 18)}" y="{y}" font-size="12.5" fill="{INK}">{escape(label)}</text>'
        )
        x += 30 + len(label) * 7.2
    parts.append(
        f'<circle cx="{_fmt(x + 6)}" cy="{y - 4}" r="5.5" fill="{PAPER}" stroke="{MUTED}" '
        f'stroke-width="2"/><text x="{_fmt(x + 18)}" y="{y}" font-size="12.5" fill="{INK}">'
        "mensagem por um caminho ainda planejado</text>"
    )
    approved = system.approved_through
    parts.append(
        f'<text x="{WIDTH - LEFT}" y="{y}" text-anchor="end" font-size="12.5" fill="{MUTED}">'
        f"Fases aprovadas: 0 a {approved} · em construção: Fase {system.current_phase}</text>"
    )
    return "".join(parts)


def render_svg(system: System) -> str:
    lines = []
    for link in system.links:
        x1, y1, x2, y2 = segment(system, link.from_, link.to)
        planned = system.link_status(link) is Status.PLANNED
        lines.append(
            f'<line x1="{_fmt(x1)}" y1="{_fmt(y1)}" x2="{_fmt(x2)}" y2="{_fmt(y2)}" '
            f'stroke="{KIND_COLOURS[link.kind]}" stroke-opacity="{0.28 if planned else 0.55}" '
            f'stroke-width="{1.5 if planned else 2.2}"'
            f'{" stroke-dasharray=\"5 5\"" if planned else ""}/>'
        )
    band_y = TOP + ROW_HEIGHT - 16
    critical = (
        f'<rect x="8" y="{band_y}" width="{WIDTH - 16}" height="{NODE_H + 32}" rx="14" '
        f'fill="{CRITICAL_BAND}"/>'
        f'<text x="{WIDTH - 20}" y="{band_y + NODE_H + 26}" text-anchor="end" font-size="11.5" '
        f'fill="{KIND_COLOURS["event"]}" font-weight="600">caminho crítico · meta p99 &lt; 2 ms '
        "no motor</text>"
    )
    nodes = "".join(_node(system, c) for c in system.components)
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" '
        f'width="{WIDTH}" height="{HEIGHT}" role="img" '
        f'aria-label="{escape(system.title)}: arquitetura animada" '
        'font-family="-apple-system, Segoe UI, Helvetica, Arial, sans-serif">'
        f"<title>{escape(system.title)}: como as peças conversam</title>"
        f'<rect width="{WIDTH}" height="{HEIGHT}" rx="16" fill="{PAPER}"/>'
        f'<text x="{LEFT}" y="34" font-size="20" font-weight="700" fill="{INK}">'
        f"{escape(system.title)}</text>"
        f"{critical}{''.join(lines)}{_traffic(system)}{_dots(system)}{nodes}"
        f"{_captions(system)}{_legend(system)}"
        "</svg>\n"
    )
