#!/usr/bin/env python3
"""Move finished tasks from tasks.md to tasks-done.md, so that tasks.md holds open work only (FND-72).

A ticked entry (`- [x] ...`) moves with its indented lines, to the same heading in tasks-done.md. A section with no open
entry left moves whole, with its text. Nothing is reworded and nothing is dropped: every line is in one of the two
files. Running it again moves what was ticked since.

    python3 scripts/archive-tasks.py             move the finished tasks
    python3 scripts/archive-tasks.py --check     exit 1 when a task is in both files, or its number is used twice
    python3 scripts/archive-tasks.py --self-test
"""

from __future__ import annotations

import re
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OPEN, DONE = ROOT / "tasks.md", ROOT / "tasks-done.md"
# Sections that are about the list, not in it.
KEPT = {"## Conventions"}
DONE_HEAD = """# Finished tasks

The tasks that are done, with the check that showed it, under the headings they had in [`tasks.md`](tasks.md). A
document that cites "tasks.md" and a number means the entry here once it is finished. `scripts/archive-tasks.py` moves
them; do not move them by hand.
"""
ENTRY = re.compile(r"- \[([ x])\] ")
ID = re.compile(r"^- \[[ x]\] \*\*([A-Z]+-\d+[a-z]?)\b", re.M)

# The lines under each heading. A heading is its place: "## ...", "### ..." and "#### ...", each of which may be empty.
Key = tuple[str, str, str]
Sections = dict[Key, list[str]]


def sections(text: str) -> Sections:
    key: Key = ("", "", "")
    out: Sections = {key: []}
    fenced = False
    for line in text.splitlines():
        fenced ^= line.startswith("```")
        if not fenced and line.startswith("## "):
            key = (line, "", "")
        elif not fenced and line.startswith("### "):
            key = (key[0], line, "")
        elif not fenced and line.startswith("#### "):
            key = (key[0], key[1], line)
        else:
            out[key].append(line)
            continue
        out.setdefault(key, [])
    return out


def entries(lines: list[str]) -> list[tuple[str, list[str]]]:
    """The lines as blocks: ("x", ...) a finished entry, (" ", ...) an open one, ("", [line]) anything else."""
    out: list[tuple[str, list[str]]] = []
    i = 0
    while i < len(lines):
        line = lines[i]
        m = ENTRY.match(line)
        if m:
            out.append((m.group(1), [line]))
        elif line.startswith("  ") and out and out[-1][0]:
            out[-1][1].append(line)
        elif not line and out and out[-1][0]:
            j = i
            while j < len(lines) and not lines[j]:
                j += 1
            if j < len(lines) and lines[j].startswith("  "):
                out[-1][1].extend(lines[i:j])
                i = j
                continue
            out.append(("", [line]))
        else:
            out.append(("", [line]))
        i += 1
    return out


def tidy(lines: list[str]) -> list[str]:
    """No blank lines at either end, and never two together."""
    out: list[str] = []
    for line in lines:
        if line or (out and out[-1]):
            out.append(line)
    while out and not out[-1]:
        out.pop()
    return out


def write(parts: Sections) -> str:
    out: list[str] = []
    last: Key = ("", "", "")
    for key, lines in parts.items():
        for depth, heading in enumerate(key):
            if heading and key[: depth + 1] != last[: depth + 1]:
                out += ["", heading]
        last = key
        if tidy(lines):
            out += ["", *tidy(lines)]
    return "\n".join(out).strip("\n") + "\n"


def bare(lines: list[str]) -> bool:
    return tidy(lines) in ([], ["---"])


def move(open_text: str, done_text: str) -> tuple[str, str]:
    todo, done = sections(open_text), sections(done_text or DONE_HEAD)
    is_open = {key for key, lines in todo.items() if any(kind == " " for kind, _ in entries(lines))}
    left: Sections = {}
    for key, lines in todo.items():
        depth = sum(1 for heading in key if heading)
        # An introduction stays for as long as something below it is open.
        needed = any(key[:depth] == other[:depth] for other in is_open)
        if depth == 0 or key[0] in KEPT:
            left[key] = lines
        elif needed:
            blocks = entries(lines)
            left[key] = [line for kind, block in blocks if kind != "x" for line in block]
            add(done, key, [line for kind, block in blocks if kind == "x" for line in block])
        else:
            add(done, key, lines)
    return write(left), write(done)


def add(parts: Sections, key: Key, lines: list[str]) -> None:
    if bare(lines):
        return
    if key in parts:
        parts[key] = [*tidy(parts[key]), *tidy(lines)]
        return
    # After its nearest fellows, so that a heading is written once.
    items = list(parts.items())
    at = len(items)
    for depth in (2, 1):
        fellows = [i for i, (k, _) in enumerate(items) if key[depth - 1] and k[:depth] == key[:depth]]
        if fellows:
            at = fellows[-1] + 1
            break
    items.insert(at, (key, lines))
    parts.clear()
    parts.update(items)


def problems(open_text: str, done_text: str) -> list[str]:
    counts = Counter(ID.findall(open_text) + ID.findall(done_text))
    return [f"{task} is entered {n} times" for task, n in sorted(counts.items()) if n > 1]


def self_test() -> None:
    before = """# Tasks

Intro.

## Conventions

- **Sizes.** S.

## Open

### A

About A.

- [x] **A-1 (S), done.** Text
  more of it

  and a paragraph after a blank line
- [ ] **A-2 (S), open.**
- [x] **A-3 (S), done.**

### B

About B.

- [x] **B-1 (S), done.**

### C

About C.

#### One

- [x] **C-1 (S), done.**

#### Two

- [x] **C-2 (S), done.**
- [ ] **C-3 (S), open.**
"""
    todo, done = move(before, "")
    assert "A-1" not in todo and "A-2" in todo and "About A." in todo and "Intro." in todo and "Sizes" in todo, todo
    assert "### B" not in todo and "About B." not in todo, todo
    assert (
        "- [x] **A-1 (S), done.** Text\n  more of it\n\n  and a paragraph after a blank line\n- [x] **A-3 (S), done.**"
        in done
    ), done
    assert "and a paragraph after a blank line" not in todo, todo
    assert "### B\n\nAbout B.\n\n- [x] **B-1" in done and done.count("## Open") == 1, done
    assert "About C." in todo and "#### One" not in todo and "#### Two\n\n- [ ] **C-3" in todo, todo
    assert "### C\n\n#### One\n\n- [x] **C-1 (S), done.**\n\n#### Two\n\n- [x] **C-2" in done, done
    for line in before.splitlines():
        assert line in todo or line in done, f"lost: {line}"
    assert move(todo, done) == (todo, done), "running it again changes nothing"
    later, more = move(todo.replace("- [ ] **A-2", "- [x] **A-2"), done)
    assert "A-2" not in later and "### A" not in later and "### C" in later, later
    last, _ = move(later.replace("- [ ] **C-3", "- [x] **C-3"), more)
    assert "## Open" not in last and "## Conventions" in last, last
    assert more.index("A-3") < more.index("A-2") < more.index("### B"), more
    assert problems(before, "") == [] and problems(before, "- [x] **A-2 (S)") == ["A-2 is entered 2 times"]
    print("archive-tasks self-test passed")


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        self_test()
        return 0
    todo = OPEN.read_text(encoding="utf-8")
    done = DONE.read_text(encoding="utf-8") if DONE.exists() else ""
    if argv[1:] != ["--check"]:
        todo, done = move(todo, done)
        OPEN.write_text(todo, encoding="utf-8")
        DONE.write_text(done, encoding="utf-8")
        print(f"tasks.md has {todo.count(chr(10) + '- [ ] ')} open entries, tasks-done.md {done.count(chr(10) + '- [x] ')} finished")
    wrong = problems(todo, done)
    print("\n".join(wrong) or "each task is entered once")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
