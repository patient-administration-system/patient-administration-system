#!/usr/bin/env python3
"""The cryptography inventory cannot go stale (NFR-39, spec/post-quantum-cryptography rule 11).

It fails when:

1. `Cargo.lock` has a cryptographic crate, or the UI `package.json` a cryptographic package, that
   `governance/cryptography-inventory.md` does not name;
2. a UI server file uses `node:crypto` or `node:tls` and the inventory does not name the file;
3. a crate other than those listed below selects the `ring` provider, which has no post-quantum key
   exchange; or a listed one no longer does (so the list cannot go stale either);
4. a source file uses ring itself, or pins a list of TLS groups or curves.

Names are matched by pattern, so a cryptographic package with an unrelated name is not caught: review the
inventory yearly as well. `--self-test` checks the checker.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INVENTORY = ROOT / "governance" / "cryptography-inventory.md"
UI = ROOT / "patient-administration-system-ui-with-svelte"

CRATE = re.compile(
    r"^(ring|aws-lc.*|.*rustls.*|.*openssl.*|native-tls|.*(sha-?[0-9]|sha1|md-?5|hmac|aes|gcm|chacha|poly1305|"
    r"ed25519|x25519|curve25519|dalek|ecdsa|rsa|p256|p384|paseto|jsonwebtoken|jose|argon2|bcrypt|scrypt|pbkdf|"
    r"hkdf|ml-kem|ml-dsa|slh-dsa|libcrux|oqs|blake|sodium|sequoia|pgp|webpki|pkcs|spki|signature|fiat-crypto|"
    r"crypto).*)$"
)
# Names the pattern catches that do no cryptography.
NOT_CRYPTO = {"sharded-slab", "wasm-bindgen-shared", "windows-strings"}
PACKAGE = re.compile(r"(jose|jwt|paseto|openid|oauth|crypto|tls|noble|hpke|bcrypt|argon|sodium|forge)")

# Third-party crates that select ring today. Each is a gap (PQC-2): remove it when its release no longer does.
SELECT_RING = {"authentication-verifier", "axa", "axa-postgres-sqlx"}

PINNED = re.compile(
    r"ecdhCurve|set_ecdh_curve|setNamedGroups|jdk\.tls\.namedGroups|CurvePreferences|kx_groups|crypto::ring\b"
)
# The one place that chooses the provider, and the test of it, which restricts groups on purpose.
MAY_NAME_GROUPS = {
    "patient-administration-system-with-rust/src/tls.rs",
    "patient-administration-system-with-rust/tests/pqc_tls_test.rs",
}


def unnamed(names, inventory):
    return sorted(n for n in names if f"`{n}`" not in inventory)


def crates(lock_text):
    names = re.findall(r'^name = "([^"]+)"', lock_text, re.M)
    return {n for n in names if CRATE.match(n) and n not in NOT_CRYPTO}


def packages(package_json):
    data = json.loads(package_json)
    names = [*data.get("dependencies", {}), *data.get("devDependencies", {})]
    return {n for n in names if PACKAGE.search(n)}


def ring_selectors(metadata):
    """Packages, other than the TLS libraries themselves, with a normal or build dependency, in use, that turns
    on a ring feature of a TLS crate."""
    names = {p["id"]: p["name"] for p in metadata["packages"]}
    # What each package really depends on in this build: an optional dependency counts only when switched on.
    used = {n["id"]: {names[d["pkg"]] for d in n["deps"]} for n in metadata["resolve"]["nodes"]}
    out = set()
    for package in metadata["packages"]:
        name = package["name"]
        if name in {"rustls", "tokio-rustls", "hyper-rustls", "sqlx", "sqlx-core", "sqlx-macros", "sqlx-macros-core", "reqwest", "rustls-webpki", "rustls-platform-verifier"}:
            continue
        for dep in package["dependencies"]:
            if dep.get("kind") == "dev" or dep["name"] not in used.get(package["id"], set()):
                continue
            if dep["name"] in {"rustls", "tokio-rustls", "hyper-rustls", "sqlx", "reqwest"} and any(
                "ring" in f.split("-") for f in dep["features"]
            ):
                out.add(name)
    return out


def pinned(files):
    return sorted(
        path
        for path, text in files.items()
        if path not in MAY_NAME_GROUPS and PINNED.search(text)
    )


def sources():
    listed = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout.splitlines()
    return {
        p: (ROOT / p).read_text(encoding="utf-8", errors="replace")
        for p in listed
        if p.endswith((".rs", ".ts", ".js", ".mjs", ".swift", ".kt"))
        and not p.startswith("spec/")
        and "tests/unit/tls-groups" not in p
        and (ROOT / p).is_file()
    }


def problems():
    inventory = INVENTORY.read_text(encoding="utf-8")
    out = [f"crate `{n}` is in Cargo.lock and not in the inventory" for n in unnamed(crates((ROOT / "Cargo.lock").read_text()), inventory)]
    out += [f"package `{n}` is in the UI and not in the inventory" for n in unnamed(packages((UI / "package.json").read_text()), inventory)]
    files = sources()
    node = {
        p for p, text in files.items()
        if p.startswith(f"{UI.name}/src/") and re.search(r"""from ["']node:(crypto|tls|https)["']""", text)
    }
    out += [f"`{p}` uses node:crypto or node:tls and is not in the inventory" for p in unnamed({p.removeprefix(UI.name + "/") for p in node}, inventory)]
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout)
    found = ring_selectors(metadata)
    out += [f"`{n}` selects ring, which has no post-quantum key exchange" for n in sorted(found - SELECT_RING)]
    out += [f"`{n}` no longer selects ring: remove it from SELECT_RING and update the inventory" for n in sorted(SELECT_RING - found)]
    out += [f"`{p}` uses ring or pins TLS groups" for p in pinned(files)]
    return out


def self_test():
    lock = 'name = "ml-kem"\n\n[[package]]\nname = "serde"\n\n[[package]]\nname = "sharded-slab"\n'
    assert crates(lock) == {"ml-kem"}
    assert unnamed({"ml-kem"}, "nothing") == ["ml-kem"]
    assert unnamed({"ml-kem"}, "| `ml-kem` |") == []
    assert packages('{"dependencies": {"jose": "1", "svelte": "5"}}') == {"jose"}
    def dep(name, feature, kind=None):
        return {"name": name, "features": [feature], "kind": kind}

    declared = {
        "a": [dep("sqlx", "tls-rustls-ring-webpki")],
        "b": [dep("rustls", "ring", "dev")],
        "c": [dep("rustls", "aws_lc_rs")],
        # Declares ring on an optional dependency that is not switched on.
        "d": [dep("rustls", "ring")],
    }
    meta = {
        "packages": [{"id": n, "name": n, "dependencies": d} for n, d in declared.items()]
        + [{"id": n, "name": n, "dependencies": []} for n in ("sqlx", "rustls")],
        "resolve": {"nodes": [
            {"id": "a", "deps": [{"pkg": "sqlx"}]},
            {"id": "b", "deps": [{"pkg": "rustls"}]},
            {"id": "c", "deps": [{"pkg": "rustls"}]},
            {"id": "d", "deps": []},
        ]},
    }
    assert ring_selectors(meta) == {"a"}
    assert pinned({"x.ts": "tls.connect({ ecdhCurve: 'X25519' })", "y.rs": "ok"}) == ["x.ts"]
    assert pinned({"patient-administration-system-with-rust/src/tls.rs": "kx_groups"}) == []
    print("crypto inventory check: self-test passed")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    found = problems()
    for line in found:
        print(line)
    print(f"crypto inventory check: {len(found)} problem(s)")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
