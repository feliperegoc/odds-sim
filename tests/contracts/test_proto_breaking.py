"""`make proto-breaking` must fail when a change breaks the wire or JSON format."""

import shutil
import subprocess
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]

pytestmark = pytest.mark.skipif(shutil.which("buf") is None, reason="buf not installed")


def _git(cwd: Path, *args: str) -> None:
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True)


@pytest.fixture
def proto_repo(tmp_path: Path) -> Path:
    """A throwaway git repo holding a committed copy of proto/."""
    shutil.copytree(REPO_ROOT / "proto", tmp_path / "proto")
    _git(tmp_path, "init", "-q", "-b", "main")
    _git(tmp_path, "add", "proto")
    _git(
        tmp_path,
        "-c", "user.name=test", "-c", "user.email=test@example.invalid",
        "commit", "-q", "--no-verify", "-m", "base",
    )  # fmt: skip
    return tmp_path


def _proto_breaking(cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["make", "-f", str(REPO_ROOT / "Makefile"), "proto-breaking", "BUF_BASE_REF=main"],
        cwd=cwd,
        capture_output=True,
        text=True,
    )


def test_unchanged_contracts_pass(proto_repo: Path) -> None:
    result = _proto_breaking(proto_repo)
    assert result.returncode == 0, result.stdout + result.stderr


def test_breaking_change_fails(proto_repo: Path) -> None:
    proto_file = proto_repo / "proto/oddsim/v1/match_event.proto"
    source = proto_file.read_text()
    assert "uint64 sequence = 3;" in source
    proto_file.write_text(source.replace("uint64 sequence = 3;", "uint32 sequence = 3;"))

    result = _proto_breaking(proto_repo)

    assert result.returncode != 0, "a breaking change must fail the target"
    assert 'changed type from "uint64" to "uint32"' in result.stdout + result.stderr
