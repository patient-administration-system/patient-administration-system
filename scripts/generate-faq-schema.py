#!/usr/bin/env python3
"""Generate docs/faq/schema.jsonld (Schema.org @graph: SoftwareApplication + FAQPage).

    python3 scripts/generate-faq-schema.py            # rewrite docs/faq/schema.jsonld
    python3 scripts/generate-faq-schema.py --check    # exit 1 if stale or missing
    python3 scripts/generate-faq-schema.py --self-test

Reads docs/faq/index.md and spec/licenses/index.md. Standard library only.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FAQ_MD = ROOT / "docs" / "faq" / "index.md"
LICENCES_MD = ROOT / "spec" / "licenses" / "index.md"
OUT_PATH = ROOT / "docs" / "faq" / "schema.jsonld"

SITE_URL = "https://patient-administration-system.github.io"
REPO_URL = "https://github.com/patient-administration-system/patient-administration-system"
FAQ_URL = f"{REPO_URL}/blob/main/docs/faq/index.md"

LINK_RE = re.compile(r"\[([^\]]+)\]\([^)]+\)")
STRONG_RE = re.compile(r"\*\*([^*]+)\*\*")
EM_RE = re.compile(r"(?<!\w)\*([^*\n]+)\*(?!\w)")
CODE_RE = re.compile(r"`([^`]+)`")
SPDX_URL_RE = re.compile(r"https://spdx\.org/licenses/[A-Za-z0-9.\-+]+\.html")


def strip_markdown(text: str) -> str:
    """Flatten Markdown links, emphasis, and inline code into plain text."""
    text = LINK_RE.sub(r"\1", text)
    text = STRONG_RE.sub(r"\1", text)
    text = EM_RE.sub(r"\1", text)
    text = CODE_RE.sub(r"\1", text)
    text = re.sub(r"\s+", " ", text).strip()
    return text


def licence_urls(licences_text: str) -> list[str]:
    """Extract unique SPDX licence URLs in table order from spec/licenses/index.md."""
    seen: list[str] = []
    for url in SPDX_URL_RE.findall(licences_text):
        if url not in seen:
            seen.append(url)
    return seen


def extract_faqs(faq_text: str) -> list[tuple[str, str]]:
    """Extract (question, plain-text answer) pairs from every `### ` heading in docs/faq/index.md."""
    faqs: list[tuple[str, str]] = []
    current_q: str | None = None
    buf: list[str] = []

    def flush() -> None:
        if current_q is not None:
            raw_answer = " ".join(part.strip() for part in buf if part.strip())
            answer = strip_markdown(raw_answer)
            # Drop trailing cross-reference-only link clusters separated by middle dots if a sentence ended before them.
            answer = re.sub(r"\s*\|\s*", " ", answer).strip()
            if answer:
                faqs.append((strip_markdown(current_q), answer))

    for line in faq_text.splitlines():
        if line.startswith("## "):
            flush()
            current_q = None
            buf = []
            continue
        if line.startswith("### "):
            flush()
            current_q = line[4:].strip()
            buf = []
            continue
        if current_q is not None:
            if line.startswith("|") or line.startswith("- "):
                continue
            buf.append(line)
    flush()
    return faqs


def build_jsonld(faq_text: str, licences_text: str) -> str:
    """Build deterministic Schema.org @graph JSON-LD."""
    faqs = extract_faqs(faq_text)
    licences = licence_urls(licences_text)
    doc = {
        "@context": "https://schema.org",
        "@graph": [
            {
                "@type": "SoftwareApplication",
                "@id": f"{SITE_URL}/#software",
                "name": "Patient Administration System",
                "description": (
                    "Hospital patient administration software: admissions, appointments, waiting lists, "
                    "referrals, reminders and patient notifications. Administrative, not clinical."
                ),
                "applicationCategory": "HealthApplication",
                "operatingSystem": "Web, Linux, macOS, iOS, Android",
                "url": SITE_URL,
                "codeRepository": REPO_URL,
                "isAccessibleForFree": True,
                "license": licences,
            },
            {
                "@type": "FAQPage",
                "@id": f"{FAQ_URL}#faq",
                "url": FAQ_URL,
                "inLanguage": "en-001",
                "about": {"@id": f"{SITE_URL}/#software"},
                "mainEntity": [
                    {
                        "@type": "Question",
                        "name": question,
                        "acceptedAnswer": {
                            "@type": "Answer",
                            "text": answer,
                        },
                    }
                    for question, answer in faqs
                ],
            },
        ],
    }
    return json.dumps(doc, indent=2, ensure_ascii=False) + "\n"


def self_test() -> None:
    faq_text = FAQ_MD.read_text(encoding="utf-8")
    lic_text = LICENCES_MD.read_text(encoding="utf-8")
    lics = licence_urls(lic_text)
    assert len(lics) == 8, f"expected 8 SPDX licence URLs, got {len(lics)}: {lics}"
    faqs = extract_faqs(faq_text)
    assert len(faqs) >= 20, f"expected >= 20 FAQ entries, got {len(faqs)}"
    assert strip_markdown("See [**My appointments**](x/y) and `FR-261`.") == "See My appointments and FR-261."
    rendered = build_jsonld(faq_text, lic_text)
    parsed = json.loads(rendered)
    assert parsed["@context"] == "https://schema.org"
    graph = parsed["@graph"]
    assert len(graph) == 2
    assert graph[0]["@type"] == "SoftwareApplication"
    assert graph[0]["license"] == lics
    assert graph[1]["@type"] == "FAQPage"
    assert len(graph[1]["mainEntity"]) == len(faqs)
    for item in graph[1]["mainEntity"]:
        assert item["@type"] == "Question"
        assert item["acceptedAnswer"]["@type"] == "Answer"
        assert "](" not in item["acceptedAnswer"]["text"]
        assert item["name"] and item["acceptedAnswer"]["text"]
    # Staleness detection: modified output must not match.
    assert rendered != rendered.replace("HealthApplication", "OtherApplication")
    print(f"generate-faq-schema self-test passed ({len(faqs)} FAQs, {len(lics)} licences)")


def main() -> int:
    if "--self-test" in sys.argv:
        self_test()
        return 0
    rendered = build_jsonld(
        FAQ_MD.read_text(encoding="utf-8"),
        LICENCES_MD.read_text(encoding="utf-8"),
    )
    if "--check" in sys.argv:
        if not OUT_PATH.exists() or OUT_PATH.read_text(encoding="utf-8") != rendered:
            print("docs/faq/schema.jsonld is stale: run python3 scripts/generate-faq-schema.py", file=sys.stderr)
            return 1
        print("docs/faq/schema.jsonld is current")
        return 0
    OUT_PATH.write_text(rendered, encoding="utf-8")
    print(f"wrote {OUT_PATH.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
