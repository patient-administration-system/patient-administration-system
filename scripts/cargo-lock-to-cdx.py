#!/usr/bin/env python3
"""Generate a CycloneDX 1.5 JSON SBOM from Cargo.lock using only the Python standard library.

Usage:
  scripts/cargo-lock-to-cdx.py <Cargo.lock> <output.cdx.json> [--name pas-server] [--version 0.0.0]
  scripts/cargo-lock-to-cdx.py --self-test
"""
import argparse
import hashlib
import json
import sys
import tomllib
from pathlib import Path


def generate(lock_path: Path, component_name: str, component_version: str) -> dict:
    data = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    packages = data.get("package", [])
    components = []
    seen = set()
    for pkg in packages:
        name = pkg.get("name")
        version = pkg.get("version")
        if not name or not version:
            continue
        key = (name, version)
        if key in seen:
            continue
        seen.add(key)
        entry = {
            "type": "library",
            "name": name,
            "version": version,
            "purl": f"pkg:cargo/{name}@{version}",
            "bom-ref": f"pkg:cargo/{name}@{version}",
        }
        checksum = pkg.get("checksum")
        if checksum:
            entry["hashes"] = [{"alg": "SHA-256", "content": checksum}]
        components.append(entry)
    components.sort(key=lambda c: (c["name"], c["version"]))
    lock_hash = hashlib.sha256(lock_path.read_bytes()).hexdigest()
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": {
                "type": "application",
                "name": component_name,
                "version": component_version,
            },
            "properties": [
                {"name": "pas:cargo-lock-sha256", "value": lock_hash},
            ],
        },
        "components": components,
    }


def self_test() -> None:
    import tempfile
    sample = (
        'version = 4\n\n'
        '[[package]]\nname = "zeta"\nversion = "1.2.3"\nchecksum = "abcd"\n\n'
        '[[package]]\nname = "alpha"\nversion = "0.1.0"\n'
    )
    with tempfile.TemporaryDirectory() as tmp:
        p = Path(tmp) / "Cargo.lock"
        p.write_text(sample, encoding="utf-8")
        bom = generate(p, "demo", "0.1.0")
        assert bom["bomFormat"] == "CycloneDX"
        assert [c["name"] for c in bom["components"]] == ["alpha", "zeta"]
        assert bom["components"][1]["purl"] == "pkg:cargo/zeta@1.2.3"
        assert bom["components"][1]["hashes"][0]["content"] == "abcd"
    print("cargo-lock-to-cdx self-test passed")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    parser = argparse.ArgumentParser()
    parser.add_argument("lockfile")
    parser.add_argument("output")
    parser.add_argument("--name", default="patient-administration-system")
    parser.add_argument("--version", default="unknown")
    args = parser.parse_args()
    bom = generate(Path(args.lockfile), args.name, args.version)
    out = Path(args.output)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(bom, indent=2) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
