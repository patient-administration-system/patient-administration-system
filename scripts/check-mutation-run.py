#!/usr/bin/env python3
"""Validate complete cargo-mutants evidence before applying survivor policy."""
from collections import Counter
import json
from pathlib import Path
import sys
import tempfile

CATEGORIES = {"caught": "CaughtMutant", "missed": "MissedMutant", "timeout": "Timeout", "unviable": "Unviable"}


def check(directory, status):
    selected = json.loads((directory / "mutants.json").read_text())
    report = json.loads((directory / "outcomes.json").read_text())
    rows = report["outcomes"]
    baseline = [row for row in rows if row["scenario"] == "Baseline"]
    if len(baseline) != 1 or baseline[0]["summary"] != "Success" or not report.get("end_time"):
        raise ValueError("missing successful baseline or run completion")
    outcomes = Counter(row["summary"] for row in rows if row["scenario"] != "Baseline")
    if not selected or len(rows) != len(selected) + 1 or report["total_mutants"] != len(selected):
        raise ValueError("incomplete mutation run")
    if outcomes.keys() - set(CATEGORIES.values()):
        raise ValueError("unexpected mutant outcome")
    for key, summary in CATEGORIES.items():
        entries = (directory / (key + ".txt")).read_text().splitlines()
        if report[key] != outcomes[summary] or len(entries) != report[key]:
            raise ValueError("inconsistent " + key + " results")
    expected = 3 if report["timeout"] else 2 if report["missed"] else 0
    if status != expected:
        raise ValueError(f"cargo-mutants exited {status}, expected {expected}")


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp)
        report = dict.fromkeys(CATEGORIES, 0)
        report.update(end_time="done", caught=1, total_mutants=1, outcomes=[
            {"scenario": "Baseline", "summary": "Success"},
            {"scenario": {"Mutant": {}}, "summary": "CaughtMutant"},
        ])
        for key in CATEGORIES:
            (path / (key + ".txt")).write_text("one\n" if key == "caught" else "")
        for count, rc, data in [(1, 70, report), (2, 0, report), (1, 0, {}), (1, 0, dict(report, end_time=None))]:
            (path / "mutants.json").write_text(json.dumps([{}] * count))
            (path / "outcomes.json").write_text(json.dumps(data))
            try:
                check(path, rc)
            except (KeyError, ValueError):
                continue
            raise AssertionError("accepted an incomplete mutation run")
        (path / "outcomes.json").write_text(json.dumps(report))
        check(path, 0)
        (path / "missed.txt").unlink()
        try:
            check(path, 0)
        except FileNotFoundError:
            return
        raise AssertionError("accepted missing list")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        check(Path(sys.argv[1]), int(sys.argv[2]))
