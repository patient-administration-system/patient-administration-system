#!/usr/bin/env python3
"""QUAL-41: every project command in the CI workflow is a `just` call.

A step's run block may also set up the runner (install the Rust toolchain), report (echo, du) or
check a job's own outcome (test); anything else belongs in a justfile recipe, so a laptop, GitHub
and another CI run the same commands. Usage: check-ci-entry-points.py [workflow] | --self-test
"""
import re
import sys

SETUP = re.compile(r"^(just |rustup |du |echo |test |\{ echo .*just )")


def run_blocks(text):
    """Yield (line number, command lines) for each run: of a workflow, without a YAML parser."""
    lines = text.splitlines()
    i = 0
    while i < len(lines):
        m = re.match(r"^(\s*)(?:- )?run:\s*(.*)$", lines[i])
        if not m or lines[i].strip().startswith("#"):
            i += 1
            continue
        start, indent, rest = i + 1, len(m.group(1)), m.group(2).strip()
        body = []
        if rest and rest not in ("|", ">-", ">", "|-"):
            body.append(rest)
            i += 1
        elif not rest and i + 1 < len(lines) and lines[i + 1].strip().startswith("working-directory"):
            # 'defaults: run: working-directory:' is not a step.
            i += 1
            continue
        else:
            i += 1
            while i < len(lines) and (not lines[i].strip() or len(lines[i]) - len(lines[i].lstrip()) > indent):
                body.append(lines[i].strip())
                i += 1
            if rest.startswith(">"):
                body = [" ".join(x for x in body if x)]
        yield start, [x for x in body if x and not x.startswith("#") and x not in ("{", "}") and not x.startswith("} ")]


def offences(text):
    out = []
    for line, cmds in run_blocks(text):
        for c in cmds:
            if not SETUP.match(c):
                out.append(f"line {line}: {c}")
    return out


def self_test():
    good = "jobs:\n  a:\n    defaults:\n      run:\n        working-directory: ui\n    steps:\n      - run: just ui\n      - run: rustup default x\n      - name: n\n        run: |\n          {\n            echo hi\n            just coverage-summary\n          } >> f\n"
    assert offences(good) == [], offences(good)
    bad = "    steps:\n      - run: pnpm run build\n      - name: p\n        run: >-\n          docker run --rm x\n          promtool test\n"
    got = offences(bad)
    assert len(got) == 2 and "pnpm run build" in got[0] and "docker run" in got[1], got
    print("check-ci-entry-points self-test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    path = sys.argv[1] if len(sys.argv) > 1 else ".github/workflows/ci.yml"
    found = offences(open(path, encoding="utf-8").read())
    for o in found:
        print(f"{path} {o}: a project command outside a justfile recipe (QUAL-41)", file=sys.stderr)
    sys.exit(1 if found else 0)
