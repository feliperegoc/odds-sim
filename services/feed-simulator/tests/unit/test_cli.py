import json

import pytest

from feed_simulator.app.cli import main


def test_dry_run_prints_summary(capsys: pytest.CaptureFixture[str]) -> None:
    code = main(["--dry-run", "--matches", "5", "--speed", "0", "--seed", "1", "--json",
                 "--run-id", "cli-test"])  # fmt: skip
    assert code == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["matches"] == 5
    assert summary["completed"] + summary["abandoned"] == 5
    assert summary["failed"] == 0 and summary["delivered"] == summary["events"]


def test_invalid_speed_exits_with_usage_error(capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["--dry-run", "--speed", "500"]) == 2
    assert "speed" in capsys.readouterr().err


def test_pre_match_window_is_reported_in_the_summary(capsys: pytest.CaptureFixture[str]) -> None:
    code = main(["--dry-run", "--matches", "1", "--speed", "100", "--minutes", "2",
                 "--pre-match-s", "0.5", "--json", "--run-id", "cli-pre"])  # fmt: skip
    assert code == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["pre_match_s"] == 0.5
    assert summary["wall_seconds"] >= 0.5 + 2 * 60 / 100


def test_negative_pre_match_window_is_a_usage_error(capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["--dry-run", "--pre-match-s", "-1"]) == 2
    assert "pre_match_s" in capsys.readouterr().err
