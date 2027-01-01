#!/usr/bin/env python3
"""Facts in the documents that have gone wrong before, checked against what they describe (standard library only).

* Every numbered finding of an audit has a task (FND-231): the number in the audit's own "## Tasks" table, or else
  FND-<number>, in tasks.md or tasks-done.md. Findings 148 to 192 had none for six days.
* Every test file that the testing guide names exists (FND-228). Fourteen did not.
* Every migration that says to stop the server first is named in the deployment guide (FND-189).
* Every setting that the web UI and the operator pages read is in the deployment guide or the runbook (FND-240).
* The number of languages, and the release of axa, are the ones in the tree (FND-245).

    python3 scripts/check-docs-facts.py              # exit 1, naming each fault
    python3 scripts/check-docs-facts.py --self-test
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUST = "patient-administration-system-with-rust"
UI = "patient-administration-system-ui-with-svelte"
PAGES = "patient-administration-system-frontend"
# Read by the operator pages and set by Cargo, not by an operator.
NOT_SETTINGS = re.compile(r"CARGO_")


def findings(audit):
    """The numbers of an audit's findings: its numbered headings, and the rows of its tables that begin with a number."""
    found = set()
    for first, last in re.findall(r"^### (\d+)(?: to (\d+))?\. ", audit, re.M):
        found.update(range(int(first), int(last or first) + 1))
    found.update(int(n) for n in re.findall(r"^\| (\d+) \|", audit.split("\n## Tasks\n")[0], re.M))
    return found


def findings_without_a_task(name, audit, tasks):
    entries = set(re.findall(r"^- \[[ x]\] \*\*(FND-\d+)\b", tasks, re.M))
    table = audit.partition("\n## Tasks\n")[2].partition("\n## ")[0]
    named = {int(n): re.findall(r"FND-\d+", row) for n, row in re.findall(r"^\| (\d+) \|(.*)$", table, re.M)}
    for n in sorted(findings(audit)):
        wanted = named.get(n) or [f"FND-{n}"]
        for task in wanted:
            if task not in entries:
                yield f"docs/audits/{name}: finding {n} has no task ({task} is in neither tasks.md nor tasks-done.md)"


def missing_test_files(guide, exists):
    for name in sorted(set(re.findall(r"`(?:tests/)?((?:\w+/)*\w+_test\.rs)", guide))):
        if not exists(name):
            yield f"{RUST}/AGENTS/testing.md names tests/{name}, which does not exist"


def undocumented(settings, guide):
    for name in sorted(settings):
        if not re.search(r"`" + name + r"[`=<]", guide):
            yield f"{name} is read by the UI or the operator pages and is in neither operations/deployment.md nor the runbook"


def unsaid_stops(migrations, guide):
    """A migration that says to stop the server first must be named, by its number, where the guide says how to upgrade (FND-189)."""
    for name, sql in sorted(migrations.items()):
        number = int(re.match(r"\d{8}(\d{6})_", name).group(1))
        if re.search(r"^-- Stop the server", sql, re.M) and not re.search(rf"[Ss]top the server[^\n]*migration {number}\b", guide):
            yield f"migration {number} says to stop the server first; operations/deployment.md does not"


def read(path):
    return (ROOT / path).read_text(encoding="utf-8")


def ui_settings():
    declared = re.findall(r"^  ([A-Z][A-Z0-9_]+): ", read(f"{UI}/src/env.ts"), re.M)
    serve = re.findall(r"env\.([A-Z][A-Z0-9_]+)", read(f"{UI}/container-server.mjs"))
    return set(declared) | set(serve)


def page_settings():
    out = set()
    for path in (ROOT / PAGES / "src").rglob("*.rs"):
        code = path.read_text(encoding="utf-8").split("#[cfg(test)]")[0]
        out.update(re.findall(r'"([A-Z][A-Z0-9]*_[A-Z0-9_]+)"', code))
    return {name for name in out if not NOT_SETTINGS.match(name)}


def wrong_facts():
    languages = {p.stem.split("-")[0] for p in (ROOT / UI / "src/lib/messages").glob("*-*.json")}
    for path in ["docs/faq/index.md", "README.md", "spec/locales.md", f"{UI}/README.md"]:
        for said in re.findall(r"across (\d+) languages", read(path)):
            if int(said) != len(languages):
                yield f"{path} says {said} languages; the web UI has {len(languages)}"
    release = re.search(r'^axa = .*?version = "(\d+\.\d+)', read(f"{RUST}/Cargo.toml"), re.M).group(1)
    for said in re.findall(r"[Aa]xa (\d+\.\d+)", read(f"{RUST}/README.md")):
        if said != release:
            yield f"{RUST}/README.md says axa {said}; Cargo.toml has {release}"


def self_test():
    audit = "### 7. A\n### 8 to 9. B\n| 10 | x |\n\n## Tasks\n\n| Finding | Task |\n|---|---|\n| 8 | FND-20, FND-21 |\n"
    tasks = "- [x] **FND-7 (S), a.**\n- [ ] **FND-20 (S), b.**\n- [ ] **FND-10 (S), c.** FND-9\n"
    faults = list(findings_without_a_task("a.md", audit, tasks))
    assert [re.search(r"finding (\d+).*\((FND-\d+)", f).groups() for f in faults] == [("8", "FND-21"), ("9", "FND-9")], faults
    guide = "| `tests/a_test.rs` | `b_test.rs::x` | `sub/c_test.rs` |"
    assert len(list(missing_test_files(guide, lambda n: n == "a_test.rs"))) == 2
    sql = {"20260101000105_a.up.sql": "-- x\n-- Stop the server before", "20260101000106_b.up.sql": "-- c\n"}
    assert len(list(unsaid_stops(sql, "**Stop the server first when it lists migration 106"))) == 1
    assert not list(unsaid_stops(sql, "**Stop the server first when it lists migration 105 (x)"))
    assert list(undocumented({"A_B", "A_C"}, "`A_B=x` A_C `A_C_D`"))[0].startswith("A_C ")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    faults = []
    tasks = read("tasks.md") + read("tasks-done.md")
    for path in sorted((ROOT / "docs/audits").glob("*.md")):
        faults += findings_without_a_task(path.name, path.read_text(encoding="utf-8"), tasks)
    faults += missing_test_files(read(f"{RUST}/AGENTS/testing.md"), lambda n: (ROOT / RUST / "tests" / n).is_file())
    guide = read("operations/deployment.md") + read("operations/runbook.md")
    faults += undocumented(ui_settings() | page_settings(), guide)
    sql = {p.name: p.read_text(encoding="utf-8") for p in (ROOT / RUST / "migrations/sql").glob("*.up.sql")}
    faults += unsaid_stops(sql, read("operations/deployment.md"))
    faults += wrong_facts()
    for fault in faults:
        print(fault)
    print(f"{len(faults)} fact(s) in the documents are wrong")
    return 1 if faults else 0


if __name__ == "__main__":
    sys.exit(main())
