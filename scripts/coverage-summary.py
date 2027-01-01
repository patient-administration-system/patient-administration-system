#!/usr/bin/env python3
"""Print line coverage per crate from an LCOV file (QUAL-17, written by `just rust-db-coverage`).

`cargo llvm-cov --lcov` writes `lcov.info`; this reads its `SF:` (source file), `LH:` (lines hit) and `LF:` (lines
found) records, groups the files by crate, and prints a Markdown table with the total, so the CI run page
shows the same summary on every run.

Test code is left out (FND-69): it runs whenever the tests run, so counting it makes the figure look better than it is.
That is the `tests/` and `benches/` directories, and each item marked `#[cfg(test)]`, whose lines are found by reading
the source file the record names.

The lines inside a log call (`tracing::warn!(` up to its closing bracket) are left out too, run or not. With tracing's
`log` feature, which sqlx turns on, the macro writes its arguments out twice, once in a branch that never runs, and
LLVM then gives those lines a count of 0 although they ran.

    python3 scripts/coverage-summary.py [lcov.info]
    python3 scripts/coverage-summary.py lcov.info --floor 98.5    # exit 1 when the total is lower
    python3 scripts/coverage-summary.py lcov.info --missing       # the lines no test runs, per file
    python3 scripts/coverage-summary.py --self-test
"""

from __future__ import annotations

import math
import re
import subprocess
import sys
import tempfile
from pathlib import Path

# Longest prefix first: the domain crate sits inside the server crate's directory.
CRATES = [
    ("patient-administration-system-with-rust/domain/", "domain"),
    ("patient-administration-system-with-rust/hl7v2/", "hl7v2"),
    ("patient-administration-system-with-rust/migrations/", "migrations"),
    ("patient-administration-system-with-rust/load/", "load"),
    ("patient-administration-system-with-rust/", "server"),
    ("patient-administration-system-frontend/", "frontend"),
]


def crate_of(path: str) -> str | None:
    p = path.replace("\\", "/")
    for prefix, name in CRATES:
        i = p.find(prefix)
        if i >= 0:
            rest = p[i + len(prefix):]
            # Tests and benchmarks are the measuring stick, not what is measured.
            if rest.startswith(("tests/", "benches/")):
                return None
            return name
    return None


TEST_ONLY = re.compile(r"\s*#\[cfg\((?:all\()?test\b")


LOG_CALL = re.compile(r"(\s*).*\btracing::(?:trace|debug|info|warn|error|event)!\($")


def log_lines(source: list[str]) -> set[int]:
    """The line numbers inside each log call that rustfmt has laid out over several lines."""
    out: set[int] = set()
    for i, line in enumerate(source):
        if call := LOG_CALL.match(line):
            end = i + 1
            while end < len(source) and not source[end].startswith(call[1] + ")"):
                end += 1
            out.update(range(i + 2, end + 1))
    return out


def test_lines(source: list[str]) -> set[int]:
    """The line numbers of each item marked `#[cfg(test)]`. The sources are formatted by rustfmt, so an item that
    opens a block ends at the first closing brace with the indentation of its attribute."""
    out: set[int] = set()
    i = 0
    while i < len(source):
        if not TEST_ONLY.match(source[i]):
            i += 1
            continue
        indent = source[i][: len(source[i]) - len(source[i].lstrip())]
        end = i
        while end < len(source) - 1 and not source[end].rstrip().endswith(("{", ";")):
            end += 1
        if source[end].rstrip().endswith("{"):
            while end < len(source) - 1 and not source[end].startswith(indent + "}"):
                end += 1
        out.update(range(i + 1, end + 2))
        i = end + 1
    return out


ROOT = Path(__file__).resolve().parent.parent


def source_of(path: str) -> Path:
    """The source file a record names. A build cache can give a file the path it had where it was first compiled, such as
    `/src/…` in a container; then it is the file at that place in this repository."""
    source = Path(path)
    if not source.is_file():
        for prefix, _ in CRATES:
            if (i := path.find(prefix)) >= 0:
                source = ROOT / path[i:]
                break
    if not source.is_file():
        raise SystemExit(f"{path} is in the coverage report but cannot be read: run this where it was measured")
    return source


def lines_of(text: str) -> dict[str, tuple[str, dict[int, bool]]]:
    """For each source file that counts: its crate, and for each line whether a test ran it."""
    files: dict[str, tuple[str, dict[int, bool]]] = {}
    current: dict[int, bool] | None = None
    leave_out: set[int] = set()
    for line in text.splitlines():
        if line.startswith("SF:"):
            path = line[3:]
            crate = crate_of(path)
            current = None
            if crate is not None:
                source = source_of(path)
                text_of = source.read_text(encoding="utf-8").splitlines()
                leave_out = test_lines(text_of) | log_lines(text_of)
                current = files.setdefault(str(source), (crate, {}))[1]
        elif current is not None and line.startswith("DA:"):
            number, count = line[3:].split(",")[:2]
            if int(number) not in leave_out:
                current[int(number)] = current.get(int(number), False) or int(count) > 0
        elif line == "end_of_record":
            current = None
    return files


def parse(text: str) -> dict[str, tuple[int, int]]:
    """Lines (hit, found) per crate."""
    totals: dict[str, tuple[int, int]] = {}
    for crate, lines in lines_of(text).values():
        hit, found = totals.get(crate, (0, 0))
        totals[crate] = (hit + sum(lines.values()), found + len(lines))
    return totals


def missing(text: str) -> str:
    """The lines no test runs, as ranges, the file with the most of them first."""
    rows = []
    for path, (_, lines) in lines_of(text).items():
        ranges: list[list[int]] = []
        for number in sorted(n for n, hit in lines.items() if not hit):
            if ranges and number == ranges[-1][1] + 1:
                ranges[-1][1] = number
            else:
                ranges.append([number, number])
        if ranges:
            count = sum(b - a + 1 for a, b in ranges)
            rows.append((count, path, " ".join(str(a) if a == b else f"{a}-{b}" for a, b in ranges)))
    rows.sort(key=lambda r: (-r[0], r[1]))
    return "".join(f"{count} {path}: {where}\n" for count, path, where in rows)


def pct(hit: int, found: int) -> str:
    return f"{100.0 * hit / found:.3f}%" if found else "n/a"


def shortfall(hit: int, found: int) -> str:
    """Extra hits to reach 99% at this denominator. At most one line in each full hundred can be missed."""
    return str(max(0, found - found // 100 - hit)) if found else "n/a"


def table(totals: dict[str, tuple[int, int]]) -> str:
    if not totals:
        return "No coverage records found.\n"
    order = [name for _, name in CRATES]
    rows = ["| Crate | Lines hit | Lines | Coverage | More hits for 99% |", "|---|---:|---:|---:|---:|"]
    hit_all = found_all = 0
    for name in sorted(totals, key=lambda n: order.index(n) if n in order else len(order)):
        hit, found = totals[name]
        hit_all += hit
        found_all += found
        rows.append(f"| {name} | {hit} | {found} | {pct(hit, found)} | {shortfall(hit, found)} |")
    rows.append(f"| **total** | {hit_all} | {found_all} | **{pct(hit_all, found_all)}** | {shortfall(hit_all, found_all)} |")
    return "\n".join(rows) + "\n"


def self_test() -> None:
    with tempfile.TemporaryDirectory() as d:
        server = Path(d) / "patient-administration-system-with-rust"
        web = Path(d) / "patient-administration-system-frontend"
        sources = {
            server / "src/lib.rs": "fn a() {\n    b();\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n    }\n}\nfn c() {}\n",
            server / "domain/src/time.rs": "fn a() {}\n    #[cfg(test)]\n    use x;\nfn b() {}\n"
            "    Err(e) => tracing::warn!(\n        error = %e,\n        \"(late)\"\n    ),\n    c(),\n",
            server / "tests/a_test.rs": "fn a() {}\n",
            web / "src/app.rs": "fn a() {}\nfn b() {}\n",
        }
        for path, text in sources.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        hits = [
            (server / "src/lib.rs", {1: 1, 2: 0, 3: 1, 7: 5, 8: 5, 9: 5, 11: 0}),
            (server / "domain/src/time.rs", {1: 1, 3: 0, 4: 2, 5: 1, 6: 0, 7: 0, 8: 1, 9: 1}),
            (server / "tests/a_test.rs", {1: 9}),
            (web / "src/app.rs", {1: 1, 2: 0}),
        ]
        sample = "\n".join(
            "\n".join([f"SF:{path}", *(f"DA:{n},{c}" for n, c in lines.items()), "end_of_record"])
            for path, lines in hits
        )
        totals = parse(sample)
        assert totals == {"server": (2, 4), "domain": (5, 5), "frontend": (1, 2)}, totals
        out = table(totals)
        assert "| domain | 5 | 5 | 100.000% | 0 |" in out, out
        assert "| server | 2 | 4 | 50.000% | 2 |" in out, out
        assert "| **total** | 8 | 11 | **72.727%** | 3 |" in out, out
        assert "| server | 39973 | 40379 | 98.995% | 3 |" in table({"server": (39973, 40379)})
        assert shortfall(99, 100) == "0" and shortfall(98, 99) == "1"
        assert shortfall(0, 0) == "n/a"
        assert out.index("| domain") < out.index("| server"), "domain is listed before the server, as CRATES orders"
        assert "No coverage records" in table({})
        assert missing(sample).splitlines()[0] == f"2 {server / 'src/lib.rs'}: 2 11", missing(sample)
        assert below(totals, 72.7) is None and below(totals, 72.8) is not None
        elsewhere = "/src/patient-administration-system-with-rust/domain/src/lib.rs"
        assert source_of(elsewhere) == ROOT / elsewhere[5:], "a path from a container is found here"
        assert below({}, 1.0) is not None, "an empty report is not a pass"
        report = Path(d) / "lcov.info"
        report.write_text(sample)
        script = [sys.executable, __file__, str(report)]
        assert subprocess.run([*script, "--floor", "72.7"], capture_output=True).returncode == 0
        low = subprocess.run([*script, "--floor", "72.8"], capture_output=True, text=True)
        assert low.returncode == 1 and "| **total** |" in low.stdout and "below the floor" in low.stdout, low
    said = room({"server": (990, 1000), "domain": (995, 1000)}, 99.0)
    assert "0.25 points above" in said and " 5 more lines" in said, said
    print("coverage-summary self-test passed")


def below(totals: dict[str, tuple[int, int]], floor: float) -> str | None:
    """Why the total does not reach `floor` per cent, or None when it does."""
    hit = sum(h for h, _ in totals.values())
    found = sum(f for _, f in totals.values())
    if found and 100.0 * hit / found >= floor:
        return None
    return f"Line coverage is {100.0 * hit / found if found else 0:.2f}%, below the floor of {floor}%."


def room(totals: dict[str, tuple[int, int]], floor: float) -> str:
    """How far a passing total is above `floor`, in points and in lines, so that a floor about to fail is seen (FND-192)."""
    hit = sum(h for h, _ in totals.values())
    found = sum(f for _, f in totals.values())
    spare = hit - math.ceil(floor * found / 100.0)
    return f"Line coverage is {100.0 * hit / found - floor:.2f} points above the floor of {floor}%: {spare} more lines may go without a test."


def main(argv: list[str]) -> int:
    args = argv[1:]
    if args == ["--self-test"]:
        self_test()
        return 0
    path = Path(args[0]) if args else Path("lcov.info")
    if not path.exists():
        sys.stderr.write(f"{path} not found: run `just rust-db-coverage` first\n")
        return 1
    text = path.read_text()
    if args[1:] == ["--missing"]:
        sys.stdout.write(missing(text))
        return 0
    totals = parse(text)
    sys.stdout.write(table(totals))
    if args[1:2] == ["--floor"]:
        why = below(totals, float(args[2]))
        if why:
            sys.stdout.write(f"\n**{why}** `just coverage-missing` lists the lines no test runs.\n")
            return 1
        sys.stdout.write(f"\n{room(totals, float(args[2]))}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
