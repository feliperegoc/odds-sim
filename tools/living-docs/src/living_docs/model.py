"""Typed architecture manifest and the status rules shared by every view."""

from datetime import date
from enum import StrEnum
from pathlib import Path
from typing import Literal

import yaml
from pydantic import BaseModel, ConfigDict, Field, model_validator


class _Frozen(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")


class Status(StrEnum):
    READY = "pronto"
    BUILDING = "em construção"
    INFRA_READY = "infra pronta"
    PLANNED = "planejado"


class PhaseStatus(StrEnum):
    APPROVED = "aprovada"
    IN_PROGRESS = "em andamento"
    PLANNED = "planejada"


LinkKind = Literal["event", "odds", "bet", "control"]

KIND_LABELS: dict[str, str] = {
    "event": "evento",
    "odds": "odd",
    "bet": "aposta",
    "control": "controle, dados e telemetria",
}


class Phase(_Frozen):
    number: int = Field(ge=0)
    name: str


class Component(_Frozen):
    id: str = Field(pattern=r"^[a-z][a-z0-9-]*$")
    name: str
    tech: str
    role: str
    phase: int = Field(ge=0)
    infra_since: int | None = Field(default=None, ge=0)
    path: str
    critical: bool = False
    at: tuple[int, int]


class Link(_Frozen):
    from_: str = Field(alias="from")
    to: str
    kind: LinkKind
    message: str
    via: str
    # Phase that builds the link, when later than both endpoints (e.g. bets over an existing API).
    phase: int | None = Field(default=None, ge=0)


class Step(_Frozen):
    from_: str = Field(alias="from")
    to: str
    say: str


class Scenario(_Frozen):
    id: str
    title: str
    steps: tuple[Step, ...] = Field(min_length=1)


class SimulatorFixture(_Frozen):
    home: str
    away: str
    margin: float = Field(ge=0, lt=0.5)


class System(_Frozen):
    title: str
    approved_through: int = Field(ge=-1)
    current_phase: int = Field(ge=0)
    simulator_url: str = ""
    phases: tuple[Phase, ...]
    components: tuple[Component, ...]
    links: tuple[Link, ...]
    scenarios: tuple[Scenario, ...]
    simulator: SimulatorFixture

    @model_validator(mode="after")
    def _check_references(self) -> "System":
        ids = [c.id for c in self.components]
        if len(set(ids)) != len(ids):
            raise ValueError("duplicate component ids")
        cells = [c.at for c in self.components]
        if len(set(cells)) != len(cells):
            raise ValueError("two components share a grid cell")
        known = set(ids)
        pairs = {(link.from_, link.to) for link in self.links}
        for link in self.links:
            for end in (link.from_, link.to):
                if end not in known:
                    raise ValueError(f"link references unknown component {end!r}")
        for link in self.links:
            ends = max(self.component(link.from_).phase, self.component(link.to).phase)
            if link.phase is not None and link.phase < ends:
                raise ValueError(
                    f"link {link.from_}->{link.to} cannot be built in phase {link.phase}, "
                    f"before its endpoints (phase {ends})"
                )
        for scenario in self.scenarios:
            for step in scenario.steps:
                if (step.from_, step.to) not in pairs:
                    raise ValueError(
                        f"scenario {scenario.id!r} uses {step.from_}->{step.to}, "
                        "which is not a link"
                    )
        numbers = [p.number for p in self.phases]
        if numbers != list(range(len(numbers))):
            raise ValueError("phases must be numbered 0..n without gaps")
        if not self.approved_through < self.current_phase <= numbers[-1] + 1:
            raise ValueError("current_phase must come after approved_through")
        return self

    def component(self, component_id: str) -> Component:
        return next(c for c in self.components if c.id == component_id)

    def component_status(self, component: Component) -> Status:
        if component.phase <= self.approved_through:
            return Status.READY
        if component.phase == self.current_phase:
            return Status.BUILDING
        if component.infra_since is not None and component.infra_since <= self.approved_through:
            return Status.INFRA_READY
        return Status.PLANNED

    def link_phase(self, link: Link) -> int:
        ends = max(self.component(link.from_).phase, self.component(link.to).phase)
        return ends if link.phase is None else max(link.phase, ends)

    def link_status(self, link: Link) -> Status:
        phase = self.link_phase(link)
        if phase <= self.approved_through:
            return Status.READY
        if phase == self.current_phase:
            return Status.BUILDING
        return Status.PLANNED

    def link_for(self, step: Step) -> Link:
        return next(lk for lk in self.links if (lk.from_, lk.to) == (step.from_, step.to))

    def phase_status(self, phase: Phase) -> PhaseStatus:
        if phase.number <= self.approved_through:
            return PhaseStatus.APPROVED
        if phase.number == self.current_phase:
            return PhaseStatus.IN_PROGRESS
        return PhaseStatus.PLANNED


class Metric(_Frozen):
    id: str
    component: str
    label: str
    value: float
    unit: str
    measured_on: date
    phase: int
    command: str
    note: str = ""


class Metrics(_Frozen):
    metrics: tuple[Metric, ...]


def load_system(path: Path) -> System:
    return System.model_validate(yaml.safe_load(path.read_text()))


def load_metrics(path: Path, system: System) -> Metrics:
    metrics = Metrics.model_validate(yaml.safe_load(path.read_text()))
    known = {c.id for c in system.components}
    for metric in metrics.metrics:
        if metric.component not in known:
            raise ValueError(f"metric {metric.id!r} references unknown component")
        if metric.phase > system.current_phase:
            raise ValueError(f"metric {metric.id!r} comes from a future phase")
    return metrics


def format_value(value: float) -> str:
    """Brazilian number format that keeps the measured precision.

    Integers get thousands separators (75.469); decimals keep up to 5 significant digits
    (0,21458; 5,82); tiny values use scientific notation (7,6e-11).
    """
    if value == int(value) and abs(value) >= 1:
        return f"{int(value):,}".replace(",", ".")
    if value != 0 and abs(value) < 1e-3:
        mantissa, exponent = f"{value:.1e}".split("e")
        return f"{mantissa.replace('.', ',')}e{int(exponent)}"
    text = f"{value:.5g}"
    whole, _, fraction = text.partition(".")
    whole = f"{int(whole):,}".replace(",", ".") if whole.lstrip("-").isdigit() else whole
    return whole + ("," + fraction if fraction else "")
