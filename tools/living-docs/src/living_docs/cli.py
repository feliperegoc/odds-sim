"""`living-docs render` writes the views; `living-docs check` fails when they are stale."""

import argparse
import sys
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

from living_docs.model import load_metrics, load_system
from living_docs.readme import render_section, splice
from living_docs.simulator import render_simulator
from living_docs.svg import render_svg


@dataclass(frozen=True)
class Paths:
    root: Path

    @property
    def system(self) -> Path:
        return self.root / "docs/architecture/system.yaml"

    @property
    def metrics(self) -> Path:
        return self.root / "docs/architecture/metrics.yaml"

    @property
    def league(self) -> Path:
        return self.root / "services/feed-simulator/src/feed_simulator/league.yaml"

    @property
    def readme(self) -> Path:
        return self.root / "README.md"

    @property
    def svg(self) -> Path:
        return self.root / "docs/architecture/flow.svg"

    @property
    def simulator(self) -> Path:
        return self.root / "docs/simulator/index.html"


def render_all(paths: Paths) -> dict[Path, str]:
    """Every generated file and its expected content."""
    system = load_system(paths.system)
    metrics = load_metrics(paths.metrics, system)
    return {
        paths.readme: splice(paths.readme.read_text(), render_section(system, metrics)),
        paths.svg: render_svg(system),
        paths.simulator: render_simulator(system, metrics, paths.league),
    }


def stale_files(paths: Paths) -> list[Path]:
    return [
        path
        for path, content in render_all(paths).items()
        if not path.exists() or path.read_text() != content
    ]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="living-docs")
    parser.add_argument("command", choices=["render", "check"])
    parser.add_argument("--root", type=Path, default=Path.cwd())
    args = parser.parse_args(argv)
    paths = Paths(args.root.resolve())

    if args.command == "render":
        for path, content in render_all(paths).items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
            print(f"wrote {path.relative_to(paths.root)}")
        return 0

    stale = stale_files(paths)
    for path in stale:
        print(f"stale: {path.relative_to(paths.root)} (run `make docs`)", file=sys.stderr)
    return 1 if stale else 0
