"""The generated part of README.md, kept between two markers."""

from living_docs.model import KIND_LABELS, Metrics, PhaseStatus, Status, System

START_MARKER = "<!-- living-docs:start -->"
GENERATED_NOTICE = "<!-- Gerado por `make docs` a partir de docs/architecture. Não edite à mão. -->"
END_MARKER = "<!-- living-docs:end -->"

STATUS_MARK = {
    Status.READY: "✅ pronto",
    Status.BUILDING: "🛠️ em construção",
    Status.INFRA_READY: "🧱 infra pronta",
    Status.PLANNED: "⏳ planejado",
}
PHASE_MARK = {
    PhaseStatus.APPROVED: "✅ aprovada",
    PhaseStatus.IN_PROGRESS: "🛠️ em andamento",
    PhaseStatus.PLANNED: "⏳ planejada",
}


def _cell(text: str) -> str:
    return text.replace("|", "\\|").replace("\n", " ")


def _number(value: float) -> str:
    if value == int(value):
        return f"{int(value):,}".replace(",", ".")
    return f"{value:,.1f}".replace(",", "X").replace(".", ",").replace("X", ".")


def render_section(system: System, metrics: Metrics) -> str:
    out: list[str] = [START_MARKER, "", GENERATED_NOTICE, ""]
    out += [
        "## Como as peças conversam",
        "",
        "![Arquitetura animada: mensagens percorrendo os componentes]"
        "(docs/architecture/flow.svg)",
        "",
        "Cada bolinha é uma mensagem. Os cenários se alternam: um lance comum, um gol que "
        "suspende os mercados, uma aposta ao vivo e o treino dos modelos. O que já existe "
        "aparece sólido, a fase em construção pulsa em vermelho, e o que ainda está planejado "
        "aparece tracejado, com as mensagens vazadas.",
        "",
    ]
    if system.simulator_url:
        out += [
            f"**Simulador interativo:** [abrir]({system.simulator_url}). Dá para forçar gol, "
            "cartão vermelho e carga 10 vezes maior, e clicar em cada bloco para ver o que "
            "ele faz. A página também está em `docs/simulator/index.html`.",
            "",
        ]
    else:
        out += [
            "**Simulador interativo:** abra `docs/simulator/index.html` no navegador.",
            "",
        ]

    out += ["### Progresso por fase", "", "| Fase | Nome | Situação |", "|---:|---|---|"]
    out += [
        f"| {p.number} | {_cell(p.name)} | {PHASE_MARK[system.phase_status(p)]} |"
        for p in system.phases
    ]

    out += ["", "### Componentes", "", "| Componente | Tecnologia | O que faz | Fase | Situação |",
            "|---|---|---|---:|---|"]  # fmt: skip
    for c in sorted(system.components, key=lambda c: (c.phase, c.at[1], c.at[0])):
        out.append(
            f"| [{_cell(c.name)}]({c.path}) | {_cell(c.tech)} | {_cell(c.role)} | {c.phase} "
            f"| {STATUS_MARK[system.component_status(c)]} |"
        )

    out += [
        "",
        "### Mensagens entre componentes",
        "",
        "| De → para | Mensagem | Por onde | Tipo | Situação |",
        "|---|---|---|---|---|",
    ]
    for link in system.links:
        source, target = system.component(link.from_), system.component(link.to)
        out.append(
            f"| {_cell(source.name)} → {_cell(target.name)} | {_cell(link.message)} "
            f"| {_cell(link.via)} | {KIND_LABELS[link.kind]} "
            f"| {STATUS_MARK[system.link_status(link)]} |"
        )

    out += ["", "### Cenários passo a passo", ""]
    for scenario in system.scenarios:
        out += [f"**{_cell(scenario.title)}**", ""]
        for number, step in enumerate(scenario.steps, start=1):
            link = system.link_for(step)
            source, target = system.component(step.from_), system.component(step.to)
            status = system.link_status(link)
            suffix = (
                ""
                if status is Status.READY
                else f" _({status.value}, Fase {system.link_phase(link)})_"
            )
            out.append(f"{number}. **{source.name} → {target.name}:** {step.say}{suffix}")
        out.append("")

    out += [
        "### Números medidos",
        "",
        "Só entram valores medidos, cada um com a data e o comando que o reproduz.",
        "",
        "| Medida | Valor | Fase | Medido em | Como reproduzir |",
        "|---|---:|---:|---|---|",
    ]
    for m in sorted(metrics.metrics, key=lambda m: (m.phase, m.id)):
        note = f" {m.note}" if m.note else ""
        out.append(
            f"| {_cell(m.label)}.{_cell(note)} | {_number(m.value)} {_cell(m.unit)} | {m.phase} "
            f"| {m.measured_on.strftime('%d/%m/%Y')} | `{_cell(m.command)}` |"
        )
    out += ["", END_MARKER]
    return "\n".join(out)


def splice(readme: str, section: str) -> str:
    """Replaces the text between the markers; fails if they are missing or out of order."""
    start = readme.find(START_MARKER)
    end = readme.find(END_MARKER)
    if start == -1 or end == -1 or end < start:
        raise ValueError("README.md must contain the living-docs start and end markers, in order")
    return readme[:start] + section + readme[end + len(END_MARKER) :]
