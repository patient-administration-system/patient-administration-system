#!/usr/bin/env python3
"""Static policy checker for spec/containerization-with-podman/index.md (NFR-52).

Verifies:
- No Docker Hub / Google registry references (docker.io, gcr.io, mirror.gcr.io, pkg.dev) in active configs.
- No docker/* GitHub Actions or CONTAINER_CMD: docker or --format docker.
- Every external FROM / image: reference is fully qualified, pinned by @sha256:, and listed in podman/dependencies.json.
- Production Containerfiles end with FROM scratch and explicit numeric USER <uid>:<gid>.
- No privileged: true, docker.sock, podman.sock, or non-loopback compose host port bindings.
- No secret values in Containerfile ENV/ARG defaults.
"""
import json
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FORBIDDEN_ACTIVE = [
    ("docker.io", re.compile(r"docker\.io/")),
    ("gcr.io", re.compile(r"(?:^|[\s'\"/@])(?:mirror\.|[a-z]+\.)?gcr\.io/")),
    ("pkg.dev", re.compile(r"pkg\.dev/")),
    ("docker-action", re.compile(r"uses:\s*docker/")),
    ("format-docker", re.compile(r"--format\s+docker\b")),
    ("container-cmd-docker", re.compile(r"CONTAINER_CMD:\s*docker\b")),
    ("privileged", re.compile(r"privileged:\s*true\b")),
    ("docker-sock", re.compile(r"/var/run/docker\.sock|podman\.sock")),
]

DIGEST_RE = re.compile(r"@sha256:[0-9a-f]{64}")
SECRET_ENV_RE = re.compile(r"^(?:ENV|ARG)\s+.*(?:SECRET|PASSWORD|TOKEN|API_KEY|PRIVATE_KEY)\s*=", re.IGNORECASE)
PORT_RE = re.compile(r'^\s*-\s*"([^"]+)"')
NUMERIC_USER_RE = re.compile(r"^USER\s+\d+:\d+\s*$")


def is_comment(line: str) -> bool:
    return line.lstrip().startswith("#")


def check_text_policy(path_label: str, text: str, known_refs: set[str], is_containerfile: bool = False, is_compose: bool = False, require_scratch: bool = False) -> list[str]:
    issues = []
    stages = []
    last_user = None
    in_ports = False
    for lineno, line in enumerate(text.splitlines(), 1):
        if is_comment(line):
            continue
        for name, pat in FORBIDDEN_ACTIVE:
            if pat.search(line):
                issues.append(f"{path_label}:{lineno}: forbidden {name} reference: {line.strip()}")
        if is_containerfile:
            if line.strip().startswith("FROM "):
                ref = line.strip().split()[1]
                stages.append(ref)
                last_user = None
                if ref != "scratch" and not ref.startswith("${"):
                    if "/" not in ref or not DIGEST_RE.search(ref):
                        issues.append(f"{path_label}:{lineno}: unpinned/unqualified FROM {ref}")
                    elif known_refs and ref not in known_refs:
                        issues.append(f"{path_label}:{lineno}: FROM {ref} not in podman/dependencies.json")
            elif line.strip().startswith("ARG BASE_IMAGE="):
                ref = line.strip().split("=", 1)[1]
                if not DIGEST_RE.search(ref):
                    issues.append(f"{path_label}:{lineno}: unpinned BASE_IMAGE {ref}")
                elif known_refs and ref not in known_refs:
                    issues.append(f"{path_label}:{lineno}: BASE_IMAGE {ref} not in podman/dependencies.json")
            elif line.strip().startswith("USER "):
                last_user = line.strip()
            elif SECRET_ENV_RE.match(line.strip()):
                issues.append(f"{path_label}:{lineno}: secret default in ENV/ARG: {line.strip()}")
        if is_compose:
            stripped = line.strip()
            if stripped.startswith("image:"):
                ref = stripped.split(":", 1)[1].strip().strip("'\"")
                if "/" not in ref or not DIGEST_RE.search(ref):
                    issues.append(f"{path_label}:{lineno}: unpinned/unqualified image {ref}")
                elif known_refs and ref not in known_refs:
                    issues.append(f"{path_label}:{lineno}: image {ref} not in podman/dependencies.json")
            if stripped == "ports:":
                in_ports = True
            elif in_ports and re.match(r"^[a-zA-Z_]+:", stripped):
                in_ports = False
            elif in_ports:
                m = PORT_RE.match(line)
                if m and ":" in m.group(1) and not m.group(1).startswith("127.0.0.1:") and not m.group(1).startswith("[::1]:"):
                    issues.append(f"{path_label}:{lineno}: non-loopback port binding: {m.group(1)}")
    if is_containerfile and require_scratch:
        if not stages or stages[-1] != "scratch":
            issues.append(f"{path_label}: final runtime stage must be FROM scratch (got {stages[-1] if stages else 'none'})")
        if not last_user or not NUMERIC_USER_RE.match(last_user):
            issues.append(f"{path_label}: final runtime stage must declare explicit numeric USER <uid>:<gid> (got {last_user!r})")
    return issues


def check_repo(root: Path) -> list[str]:
    deps_path = root / "podman" / "dependencies.json"
    if not deps_path.exists():
        return ["podman/dependencies.json is missing"]
    deps = json.loads(deps_path.read_text(encoding="utf-8"))
    known_refs = {img["reference"] for img in deps.get("images", [])}
    issues = []

    for image in deps["images"]:
        if not image["reference"].endswith("@" + image["digest"]) or not DIGEST_RE.fullmatch("@" + image["digest"]):
            issues.append(f"{image['id']}: digest and image reference must match")
    keycloak = next(img for img in deps["images"] if img["id"] == "keycloak")
    provider = f"Keycloak {keycloak['version']} ({keycloak['registry']}/{keycloak['repository']})"
    if deps["services"]["identity_provider"]["default_dev"] != provider:
        issues.append("development identity provider differs from the Keycloak image")

    containerfiles = [
        (root / "patient-administration-system-with-rust" / "Containerfile", True),
        (root / "patient-administration-system-ui-with-svelte" / "Containerfile", True),
        (root / "patient-administration-system-with-rust" / "Containerfile.test", False),
        (root / "podman" / "postgres" / "Containerfile", False),
    ]
    for path, req_scratch in containerfiles:
        issues.extend(check_text_policy(str(path.relative_to(root)), path.read_text(encoding="utf-8"), known_refs, is_containerfile=True, require_scratch=req_scratch))

    composes = [
        root / "podman" / "compose.yml",
        root / "podman" / "zot" / "compose.registry.yml",
        root / "patient-administration-system-with-rust" / "compose.yml",
        root / "patient-administration-system-with-rust" / "compose.test.yml",
    ]
    for path in composes:
        issues.extend(check_text_policy(str(path.relative_to(root)), path.read_text(encoding="utf-8"), known_refs, is_compose=True))

    others = list((root / ".github" / "workflows").glob("*.yml")) + [
        root / "justfile",
        root / "scripts" / "cache-images.py",
        root / "trivy.yaml",
        root / "scripts" / "podman-stack.sh",
        root / "scripts" / "container-test.sh",
        root / "scripts" / "scan-container.sh",
        root / "scripts" / "run-actionlint.sh",
        root / "scripts" / "ensure-trivy.sh",
        root / "scripts" / "check-pg-tls-groups.sh",
        root / "scripts" / "keycloak-restore-drill.sh",
    ]
    for path in others:
        if path.exists():
            issues.extend(check_text_policy(str(path.relative_to(root)), path.read_text(encoding="utf-8"), known_refs))
    return issues


def self_test() -> None:
    known = {"quay.io/demo/app:1@sha256:" + "a" * 64}
    bad_cf = "FROM docker.io/library/alpine:latest\nENV API_TOKEN=secret\nUSER root\n"
    got = check_text_policy("Containerfile", bad_cf, known, is_containerfile=True, require_scratch=True)
    assert any("docker.io" in x for x in got), got
    assert any("secret default" in x for x in got), got
    assert any("FROM scratch" in x for x in got), got
    assert any("numeric USER" in x for x in got), got

    bad_compose = 'services:\n  a:\n    image: postgres:19\n    privileged: true\n    ports:\n      - "5432:5432"\n'
    cgot = check_text_policy("compose.yml", bad_compose, known, is_compose=True)
    assert any("unpinned" in x for x in cgot), cgot
    assert any("privileged" in x for x in cgot), cgot
    assert any("non-loopback" in x for x in cgot), cgot

    good_cf = "ARG BASE_IMAGE=quay.io/demo/app:1@sha256:" + "a" * 64 + "\nFROM ${BASE_IMAGE} AS b\nFROM scratch AS r\nUSER 10001:10001\n"
    assert check_text_policy("Containerfile", good_cf, known, is_containerfile=True, require_scratch=True) == []
    print("check-containers self-test passed")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    issues = check_repo(ROOT)
    for issue in issues:
        print(issue, file=sys.stderr)
    if issues:
        return 1
    print("check-containers: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
