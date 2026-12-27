#!/usr/bin/env python3
"""Provider-independent OCI v2 digest checker/updater for podman/dependencies.json.

Queries upstream OCI Distribution Spec registries directly over HTTPS (no Docker or Google tools).

Usage:
  scripts/update-container-digests.py --check
  scripts/update-container-digests.py --apply
  scripts/update-container-digests.py --self-test
"""
import argparse
import json
import sys
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEPS = ROOT / "podman" / "dependencies.json"
ACCEPT = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json"


def split_ref(ref: str) -> tuple[str, str, str, str]:
    no_digest, digest = ref.split("@", 1) if "@" in ref else (ref, "")
    registry, rest = no_digest.split("/", 1)
    repo, tag = rest.rsplit(":", 1)
    return registry, repo, tag, digest


def fetch_token(challenge: str) -> str | None:
    if not challenge.lower().startswith("bearer "):
        return None
    params = {}
    for part in challenge[7:].split(","):
        if "=" in part:
            k, v = part.strip().split("=", 1)
            params[k] = v.strip('"')
    realm = params.get("realm")
    if not realm:
        return None
    query = urllib.parse.urlencode({k: v for k, v in params.items() if k != "realm"})
    url = f"{realm}?{query}" if query else realm
    with urllib.request.urlopen(url, timeout=15) as resp:
        data = json.loads(resp.read().decode("utf-8"))
        return data.get("token") or data.get("access_token")


def resolve_digest(registry: str, repo: str, tag: str) -> str:
    url = f"https://{registry}/v2/{repo}/manifests/{tag}"
    headers = {"Accept": ACCEPT}
    req = urllib.request.Request(url, headers=headers, method="HEAD")
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            return resp.headers["Docker-Content-Digest"]
    except urllib.error.HTTPError as e:
        if e.code != 401:
            raise
        auth = e.headers.get("WWW-Authenticate", "")
        token = fetch_token(auth)
        if not token:
            raise
        req2 = urllib.request.Request(url, headers={**headers, "Authorization": f"Bearer {token}"}, method="HEAD")
        with urllib.request.urlopen(req2, timeout=15) as resp:
            return resp.headers["Docker-Content-Digest"]


def self_test() -> None:
    reg, repo, tag, dig = split_ref("quay.io/keycloak/keycloak:26.8.3@sha256:abc123")
    assert (reg, repo, tag, dig) == ("quay.io", "keycloak/keycloak", "26.8.3", "sha256:abc123")
    from unittest.mock import patch
    with patch.object(sys, "argv", ["check", "--check"]), patch.object(sys.modules[__name__], "resolve_digest", side_effect=OSError("offline")):
        assert main() == 2
    print("update-container-digests self-test passed")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    data = json.loads(DEPS.read_text(encoding="utf-8"))
    failures = 0
    updates = []
    for img in data.get("images", []):
        reg, repo, tag, current = split_ref(img["reference"])
        try:
            latest = resolve_digest(reg, repo, tag)
        except Exception as exc:
            failures += 1
            print(f"ERROR: could not query {reg}/{repo}:{tag}: {exc}", file=sys.stderr)
            continue
        if latest != current:
            print(f"UPDATE: {img['id']} ({reg}/{repo}:{tag}): {current} -> {latest}")
            updates.append((img, f"{reg}/{repo}:{tag}@{latest}", latest))
        else:
            print(f"OK: {img['id']} ({reg}/{repo}:{tag}) is current")
    if failures:
        return 2
    if args.apply and updates:
        for img, new_ref, new_dig in updates:
            old_ref = img["reference"]
            img["reference"] = new_ref
            img["digest"] = new_dig
            for rel in (
                "patient-administration-system-with-rust/Containerfile",
                "patient-administration-system-with-rust/Containerfile.test",
                "patient-administration-system-ui-with-svelte/Containerfile",
                "podman/compose.yml",
                "podman/zot/compose.registry.yml",
                "podman/postgres/Containerfile",
                "patient-administration-system-with-rust/compose.yml",
                "patient-administration-system-with-rust/compose.test.yml",
                "scripts/podman-stack.sh",
                "scripts/container-test.sh",
                "scripts/check-pg-tls-groups.sh",
                "scripts/keycloak-restore-drill.sh",
                "justfile",
                "governance/container-dependencies.md",
                "operations/deployment.md",
                "operations/alerts/pas.rules.test.yml",
            ):
                p = ROOT / rel
                if p.exists():
                    txt = p.read_text(encoding="utf-8")
                    if old_ref in txt:
                        p.write_text(txt.replace(old_ref, new_ref), encoding="utf-8")
        DEPS.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        print(f"applied {len(updates)} digest update(s)")
    elif args.check and updates:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
