#!/usr/bin/env python3
"""Generate llms.txt and llms.json (the llmstxt.org convention) from one list.

    python3 scripts/generate-llms.py            # rewrite both files
    python3 scripts/generate-llms.py --check    # exit 1 if they are stale, or a linked file is missing

Edit SECTIONS below, never the generated files. Every path must exist (so an index cannot point a
reader at a file that is gone), and the two outputs are produced together (so they cannot disagree).
Standard library only.
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

NAME = "Patient Administration System"
SUMMARY = (
    "Hospital patient administration: admissions, appointments, waiting lists, referrals, reminders and "
    "patient notifications, with a patient portal and staff tools. Rust server (Axum, PostgreSQL), SvelteKit "
    "UI (Keycloak sign-in), Podman development stack. Pre-1.0, unaudited and not yet in use with real patients (governance/path-to-production.md); it does "
    "not pass its own NHS DTAC self-assessment."
)
DETAILS = (
    "Behaviour is defined by the specification in spec/, and a change is spec + code + test together. Each "
    "requirement names the test that verifies it, or says \"not yet tested\". The REST API describes itself: "
    "a running server serves OpenAPI at /api-docs/openapi.json and Swagger UI at /swagger-ui/. "
    "Everything under governance/ is an unreviewed draft."
)

# (section title, [(link title, path, description)]). The last section is "Optional" by convention:
# context a reader can skip when short of space.
SECTIONS = [
    ("Start here", [
        ("README", "README.md", "Overview, repository layout, quick start"),
        ("Install", "INSTALL.md", "Run the stack locally with Podman, then the server and the UI"),
        ("First appointment", "docs/tutorials/first-appointment.md", "Tutorial: book one appointment and see it as the patient and as staff"),
        ("Message templates", "docs/tutorials/message-templates.md", "Guide: what a message to patients can say, what it costs as a text, and how to change one"),
        ("FAQ", "docs/faq/index.md", "Patient, carer, staff and organisation FAQ"),
        ("FAQ Schema.org JSON-LD", "docs/faq/schema.jsonld", "Generated Schema.org @graph (SoftwareApplication + FAQPage) for the FAQ"),
        ("Documentation map", "docs/index.md", "Where to read, by what you came to do"),
        ("Duties and rights", "docs/duties-and-rights/index.md", "Who may write, share, see and remove a health record, patient or provider, in 71 countries and territories, with sources by region; not legal advice, unreviewed."),
        ("Decision records", "docs/decisions/index.md", "Why it is built this way: seven short records"),
        ("Tasks", "tasks.md", "The live work queue: what is not done"),
        ("Finished tasks", "tasks-done.md", "What is done, with the check that showed it"),
        ("Plan", "plan.md", "Research and reasoning behind the tasks"),
    ]),
    ("Specification", [
        ("Specification index", "spec/index.md", "Source of truth for the cross-subproject contract and the ground rules"),
        ("Domain model", "spec/05-domain-model.md", "Entities, appointment statuses, delivery channels, template variables"),
        ("Functional requirements", "spec/06-functional-requirements.md", "FR-n, each with the test that verifies it"),
        ("Non-functional requirements", "spec/07-non-functional-requirements.md", "NFR-n, each with the test that verifies it"),
        ("Architecture", "spec/08-architecture.md", "Components, the backend-for-frontend, the transactional outbox"),
        ("API surface", "spec/09-api-surface.md", "The endpoints the recent work depends on"),
        ("Persistence", "spec/10-persistence.md", "PostgreSQL, migrations and their rules"),
        ("Testing strategy", "spec/11-testing-strategy.md", "Which tests run where, and the rules about skipping"),
        ("Test and local CI optimizations", "spec/tests/optimizations/index.md", "Normative rules for smoke/changed tiers, cache preservation, Vitest node opt-in, and 4-mirror hook deduplication (TO-*)"),
        ("Compliance", "spec/12-compliance.md", "Honest status against GDPR, clinical safety, DTAC, WCAG"),
        ("Implementation status", "spec/14-implementation-status.md", "Generated counts of tests, routes, migrations, tasks"),
        ("Locales", "spec/locales.md", "Locale codes, locale-prefixed URLs, catalogues, and what is tested"),
        ("Mobile apps", "spec/mobile-apps/index.md", "iOS and Android patient apps (SwiftUI, Compose, Lily), demo data until NFR-35 holds"),
        ("Post-quantum cryptography", "spec/post-quantum-cryptography/index.md", "Rules, standards, inventory and migration order (NFR-39)"),
        ("Rust checked arithmetic", "spec/rust-checked-arithmetic/index.md", "Checked arithmetic rules and enforcement (RCA-*)"),
        ("Spec-driven development", "agents/spec-driven-development.md", "Spec, code and test change together"),
    ]),
    ("Subprojects", [
        ("Server (Rust)", "patient-administration-system-with-rust/README.md", "Axum API: ADT, scheduling, waiting list, letters, reminders, write-back, standby, contact profiles"),
        ("Server specification", "patient-administration-system-with-rust/spec.md", "Crate-level specification; wins over the root spec on crate internals"),
        ("Server agent notes", "patient-administration-system-with-rust/AGENTS.md", "Conventions and layout for working in the server crate"),
        ("Operator pages", "patient-administration-system-frontend/README.md", "Server-rendered operator pages over the shared database"),
        ("UI (SvelteKit)", "patient-administration-system-ui-with-svelte/README.md", "Patient and staff UI: Keycloak sign-in, 52 locales, Lily components"),
        ("UI specification", "patient-administration-system-ui-with-svelte/spec/index.md", "Routes, roles, components, security, tests"),
        ("iOS app (Swift)", "patient-administration-system-mobile-app-with-swift/README.md", "Swift 6 / SwiftUI patient app (demo data until NFR-35 holds)"),
        ("Android app (Kotlin)", "patient-administration-system-mobile-app-with-kotlin/README.md", "Kotlin / Compose patient app (demo data until NFR-35 holds)"),
        ("Development stack", "podman/compose.yml", "PostgreSQL 19 and Keycloak 26 under Podman"),
        ("Keycloak realm", "podman/keycloak/pas-realm.json", "Development realm: roles patient, staff, admin; development users only"),
    ]),
    ("Governance (drafts, unreviewed)", [
        ("Governance index", "governance/README.md", "What each draft feeds and its status"),
        ("NHS DTAC v2.0 self-assessment", "docs/united-kingdom/national-health-service/digital-technology-assessment-criteria/2.0/index.md", "Question-by-question answers; concludes the product would not pass today"),
        ("DPIA", "governance/dpia.md", "Data protection impact assessment draft"),
        ("Clinical safety hazard log", "governance/clinical-safety.md", "Hazards found in the design, for a Clinical Safety Officer to score"),
        ("ISO 14971 mapping", "governance/risk-management-iso-14971.md", "How the hazard log lines up with ISO 14971, and what is missing"),
        ("Personal-data inventory", "governance/personal-data-inventory.csv", "Every database column classified; a test fails if one is missing"),
        ("Retention schedule", "governance/retention-schedule.md", "Placeholders; no retention job exists yet"),
        ("Translation review", "governance/translation-review.md", "Non-English catalogues are AI drafts awaiting first-language review"),
        ("Path to production", "governance/path-to-production.md", "What production means, and an estimate for each item still needed"),
        ("Incident response", "operations/incident-response.md", "Draft procedure for a security or personal-data incident: clocks, evidence, containment, gaps"),
        ("European Union", "governance/european-union.md", "Draft map of the rules a deployer in the European Union meets, what exists and what is missing"),
        ("Security policy", "SECURITY.md", "Reporting a vulnerability, and the known limits"),
        ("AI statement", "AI_STATEMENT.md", "How AI was used to build this"),
    ]),
    ("Operations", [
        ("Deployment", "operations/deployment.md", "What to run, configuration that matters, TLS"),
        ("Runbook", "operations/runbook.md", "Symptoms and actions"),
        ("Backup and restore", "operations/backup-and-restore.md", "Backups and the restore drill (scripts/restore-test.sh)"),
    ]),
    ("Optional", [
        ("Changelog", "CHANGELOG.md", "Workspace release history"),
        ("Contributing", "CONTRIBUTING.md", "Checks to run, and the rules that are tests"),
        ("Governance of the project", "GOVERNANCE.md", "Single-maintainer decision making"),
        ("Maintainers", "MAINTAINERS.md", "Who maintains this"),
        ("Licence", "LICENSE.md", "Choice of MIT, Apache-2.0, BSD-3-Clause, GPL-2.0-only, GPL-3.0-only, OGL-UK-3.0, CC-BY-SA-4.0 or CECILL-B"),
        ("Citation", "CITATION.cff", "How to cite"),
        ("Dependency policy", "deny.toml", "cargo-deny: licences, advisories (each ignore justified), sources"),
        ("CI", ".github/workflows/ci.yml", "One required check, ci-ok, over eleven jobs"),
    ]),
]


def missing():
    return [p for _, items in SECTIONS for _, p, _ in items if not (ROOT / p).exists()]


def render_txt():
    out = [f"# {NAME}", "", f"> {SUMMARY}", "", DETAILS, ""]
    for title, items in SECTIONS:
        out += [f"## {title}", ""]
        out += [f"- [{t}]({p}): {d}" for t, p, d in items]
        out.append("")
    return "\n".join(out).rstrip("\n") + "\n"


def render_json():
    doc = {
        "name": NAME,
        "summary": SUMMARY,
        "details": DETAILS,
        "sections": [
            {
                "title": title,
                "optional": title == "Optional",
                "links": [{"title": t, "path": p, "description": d} for t, p, d in items],
            }
            for title, items in SECTIONS
        ],
    }
    return json.dumps(doc, indent=2, ensure_ascii=False) + "\n"


def main() -> int:
    gone = missing()
    if gone:
        print("llms: linked files do not exist:", *gone, sep="\n  ", file=sys.stderr)
        return 1
    outputs = {"llms.txt": render_txt(), "llms.json": render_json()}
    if "--check" in sys.argv:
        stale = [n for n, text in outputs.items() if not (ROOT / n).exists() or (ROOT / n).read_text(encoding="utf-8") != text]
        if stale:
            print(f"{', '.join(stale)} stale: run python3 scripts/generate-llms.py", file=sys.stderr)
            return 1
        print("llms.txt and llms.json are current")
        return 0
    for n, text in outputs.items():
        (ROOT / n).write_text(text, encoding="utf-8")
    print("wrote llms.txt and llms.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
