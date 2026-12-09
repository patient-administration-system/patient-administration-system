#!/usr/bin/env python3
"""Keep the DTAC self-assessment from going stale unnoticed (OEMR-9).

The self-assessment carries one line saying what it assessed and when it must
be looked at again:

    **Assessed:** 2026-10-18, server v0.44.0. **Review by:** 2027-04-18.

The check fails when that line is missing or malformed, when the review date
is not after the assessment or more than a year after it, when today is past
the review date, or when the server's major version (`version` in the Rust
crate's Cargo.toml) differs from the one assessed. A 0.x version has major 0:
until 1.0 the review date is what forces a fresh look.

    python3 scripts/check-dtac-review.py
    python3 scripts/check-dtac-review.py --today 2027-05-01
    python3 scripts/check-dtac-review.py --self-test
"""

import datetime
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOC = ROOT / "docs/united-kingdom/national-health-service/digital-technology-assessment-criteria/2.0/index.md"
CARGO = ROOT / "patient-administration-system-with-rust/Cargo.toml"
LINE = re.compile(
    r"^\*\*Assessed:\*\* (\d{4}-\d{2}-\d{2}), server v(\d+)\.(\d+)\.(\d+)\. "
    r"\*\*Review by:\*\* (\d{4}-\d{2}-\d{2})\.$",
    re.MULTILINE,
)
VERSION = re.compile(r'^version\s*=\s*"(\d+)\.(\d+)\.(\d+)', re.MULTILINE)


def problems(doc_text, cargo_text, today):
    """The reasons the self-assessment needs review; empty when it does not."""
    found = LINE.findall(doc_text)
    if len(found) != 1:
        return [f"expected one '**Assessed:** ... **Review by:** ...' line in {DOC.name}, found {len(found)}"]
    assessed_s, major_s, _minor, _patch, review_s = found[0]
    try:
        assessed = datetime.date.fromisoformat(assessed_s)
        review = datetime.date.fromisoformat(review_s)
    except ValueError as e:
        return [f"a date on the assessment line is not a date: {e}"]
    out = []
    if review <= assessed:
        out.append(f"the review date {review} is not after the assessment {assessed}")
    if review > assessed + datetime.timedelta(days=366):
        out.append(f"the review date {review} is more than a year after the assessment {assessed}")
    if today > review:
        out.append(f"the DTAC self-assessment was due for review on {review}")
    v = VERSION.search(cargo_text)
    if v is None:
        out.append("no version in the server's Cargo.toml")
    elif v.group(1) != major_s:
        out.append(f"the server is v{'.'.join(v.groups())}; the self-assessment covers major version {major_s}")
    return out


def self_test():
    cargo = 'version = "0.51.0"\n'
    good = "**Assessed:** 2026-10-18, server v0.44.0. **Review by:** 2027-04-18.\n"
    day = datetime.date(2026, 12, 9)
    cases = [
        ("current", good, cargo, day, 0),
        ("on the review date", good, cargo, datetime.date(2027, 4, 18), 0),
        ("past the review date", good, cargo, datetime.date(2027, 4, 19), 1),
        ("major version moved on", good, 'version = "1.0.0"\n', day, 1),
        ("both", good, 'version = "1.0.0"\n', datetime.date(2027, 5, 1), 2),
        ("no line", "Assessed 2026-10-18.\n", cargo, day, 1),
        ("two lines", good + good, cargo, day, 1),
        ("review before assessment", good.replace("2027-04-18", "2026-10-01"), cargo, day, 2),
        ("review over a year out", good.replace("2027-04-18", "2028-01-01"), cargo, day, 1),
    ]
    failed = 0
    for name, doc, cg, today, want in cases:
        got = problems(doc, cg, today)
        if len(got) != want:
            failed += 1
            print(f"self-test FAILED: {name}: wanted {want} problem(s), got {got}")
    if failed:
        return 1
    print(f"check-dtac-review self-test: {len(cases)} cases pass")
    return 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    today = datetime.date.today()
    if "--today" in argv:
        today = datetime.date.fromisoformat(argv[argv.index("--today") + 1])
    out = problems(DOC.read_text(encoding="utf-8"), CARGO.read_text(encoding="utf-8"), today)
    for p in out:
        print(f"DTAC: {p}")
    if out:
        return 1
    print("DTAC self-assessment is within its review date and major version")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
