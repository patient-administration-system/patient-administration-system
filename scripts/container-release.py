#!/usr/bin/env python3
"""Package, generate SLSA v1.0 provenance, sign with independent Ed25519 SSH keys,
verify offline against a separately trusted allowed_signers file, and publish/restore
portable OCI archives to any replaceable OCI registry.

Subcommands:
  stage   --image REF --out-dir DIR --name NAME --version VER (unsigned; sign it later with `sign`)
  sign    --bundle-dir DIR --arch ARCH --key PRIVKEY --principal EMAIL (checks the image's platform first)
  join    --target REGISTRY/REPO:TAG --source REGISTRY/REPO:TAG-amd64 --source REGISTRY/REPO:TAG-arm64
  prepare --event EVENT --key PRIVKEY --allowed-signers FILE --principal EMAIL
  package --image REF --out-dir DIR --name NAME --version VER --key PRIVKEY --principal EMAIL [--revision SHA] [--source URL]
  verify  --bundle-dir DIR [--expected-prefix PREFIX] --allowed-signers FILE --principal EMAIL
  publish --bundle-dir DIR [--expected-prefix PREFIX] --allowed-signers FILE --principal EMAIL --target REGISTRY/REPO:TAG
  --self-test
"""
import argparse
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from datetime import datetime, timezone
from pathlib import Path

SIGN_NAMESPACE = "pas-container-release"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def extract_manifest_digest(oci_tar: Path) -> str:
    with tarfile.open(oci_tar, "r") as tf:
        idx_member = tf.extractfile("index.json")
        if idx_member is None:
            raise ValueError("OCI archive is missing index.json")
        index = json.loads(idx_member.read().decode("utf-8"))
        manifests = index.get("manifests") or []
        if len(manifests) != 1:
            raise ValueError("expected exactly one image manifest in the OCI archive")
        digest = manifests[0].get("digest", "")
        if not digest.startswith("sha256:"):
            raise ValueError(f"unexpected manifest digest: {digest!r}")
        return digest


def image_platform(oci_tar: Path) -> str:
    """The os/architecture the image inside the archive was built for."""
    digest = extract_manifest_digest(oci_tar)
    with tarfile.open(oci_tar, "r") as tf:
        def blob(name: str) -> dict:
            member = tf.extractfile("blobs/" + name.replace(":", "/"))
            if member is None:
                raise ValueError(f"OCI archive is missing {name}")
            data = member.read()
            if "sha256:" + hashlib.sha256(data).hexdigest() != name:
                raise ValueError(f"OCI blob digest mismatch for {name}")
            return json.loads(data)

        config = blob(blob(digest)["config"]["digest"])
    return f"{config.get('os')}/{config.get('architecture')}"


def extract_embedded_sbom(oci_tar: Path, dest: Path) -> bool:
    with tempfile.TemporaryDirectory() as tmp:
        with tarfile.open(oci_tar, "r") as tf:
            tf.extractall(tmp)
        blobs = Path(tmp) / "blobs" / "sha256"
        if not blobs.is_dir():
            return False
        for blob in sorted(blobs.iterdir()):
            if not blob.is_file():
                continue
            try:
                with tarfile.open(blob, "r:*") as layer:
                    for member in layer.getmembers():
                        if "usr/share/sbom/" in member.name and member.name.endswith(".cdx.json"):
                            src = layer.extractfile(member)
                            if src is not None:
                                dest.write_bytes(src.read())
                                return True
            except tarfile.TarError:
                continue
    return False


def sign_file(path: Path, key_path: Path, principal: str) -> None:
    sig_path = path.with_name(path.name + ".sig")
    if sig_path.exists():
        sig_path.unlink()
    subprocess.run(
        ["ssh-keygen", "-Y", "sign", "-f", str(key_path), "-n", SIGN_NAMESPACE, str(path)],
        check=True,
        capture_output=True,
        text=True,
    )


def verify_file(path: Path, allowed_signers: Path, principal: str) -> None:
    sig_path = path.with_name(path.name + ".sig")
    if not sig_path.exists():
        raise ValueError(f"missing signature: {sig_path}")
    data = path.read_bytes()
    res = subprocess.run(
        [
            "ssh-keygen",
            "-Y",
            "verify",
            "-f",
            str(allowed_signers),
            "-I",
            principal,
            "-n",
            SIGN_NAMESPACE,
            "-s",
            str(sig_path),
        ],
        input=data,
        capture_output=True,
    )
    if res.returncode != 0:
        raise ValueError(f"signature verification failed for {path.name}: {res.stderr.decode(errors='replace').strip()}")


def prepare_signer(event: str, key: Path, allowed: Path, principal: str, secret: str, trusted: str) -> None:
    """Check the publication identity before logging in to any registry."""
    if event == "workflow_dispatch":
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)], check=True)
        trusted = f"{principal} {Path(str(key) + '.pub').read_text()}"
    elif event == "push":
        if not secret.strip() or not trusted.strip():
            raise ValueError("publication requires PAS_RELEASE_SIGNING_KEY and PAS_RELEASE_ALLOWED_SIGNERS")
        with key.open("x", encoding="utf-8") as f:
            os.fchmod(f.fileno(), 0o600)
            f.write(secret.rstrip() + "\n")
        public = subprocess.check_output(["ssh-keygen", "-y", "-P", "", "-f", str(key)], text=True)
        if not public.startswith("ssh-ed25519 "):
            raise ValueError("publication requires an Ed25519 key")
    else:
        raise ValueError("unexpected release event")
    allowed.write_text(trusted.rstrip() + "\n", encoding="utf-8")
    probe = key.parent / "signing-check"
    probe.write_bytes(os.urandom(32))
    sign_file(probe, key, principal)
    verify_file(probe, allowed, principal)


def build_provenance(name: str, version: str, manifest_digest: str, archive_sha256: str, revision: str, source: str, deps_sha256: str) -> dict:
    hex_digest = manifest_digest.split(":", 1)[1]
    return {
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [
            {
                "name": name,
                "digest": {"sha256": hex_digest},
            },
            {
                "name": f"{name}-{version}.oci.tar",
                "digest": {"sha256": archive_sha256},
            },
        ],
        "predicateType": "https://slsa.dev/provenance/v1",
        "predicate": {
            "buildDefinition": {
                "buildType": "https://patient-administration-system.invalid/podman-oci/v1",
                "externalParameters": {
                    "version": version,
                    "revision": revision,
                    "source": source,
                },
                "internalParameters": {
                    "dependencies_json_sha256": deps_sha256,
                },
            },
            "runDetails": {
                "builder": {
                    "id": "rootless-podman-containerfile",
                },
                "metadata": {
                    "finishedOn": datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"),
                },
            },
        },
    }


def cmd_package(args: argparse.Namespace) -> None:
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    oci_tar = out_dir / f"{args.name}-{args.version}.oci.tar"
    sbom_file = out_dir / f"{args.name}-{args.version}.cdx.json"
    digest_file = out_dir / f"{args.name}-{args.version}.digest.txt"
    prov_file = out_dir / f"{args.name}-{args.version}.intoto.jsonl"

    subprocess.run(["podman", "save", "--format", "oci-archive", "-o", str(oci_tar), args.image], check=True)
    manifest_digest = extract_manifest_digest(oci_tar)
    archive_sha256 = sha256_file(oci_tar)
    digest_file.write_text(f"{manifest_digest}\n{archive_sha256}  {oci_tar.name}\n", encoding="utf-8")

    if not extract_embedded_sbom(oci_tar, sbom_file):
        raise ValueError(f"image {args.image} contains no embedded /usr/share/sbom/*.cdx.json")

    deps_path = Path(args.deps_file)
    deps_sha = sha256_file(deps_path) if deps_path.exists() else "missing"
    prov = build_provenance(args.name, args.version, manifest_digest, archive_sha256, args.revision, args.source, deps_sha)
    prov_file.write_text(json.dumps(prov, indent=2) + "\n", encoding="utf-8")

    if args.cmd == "stage":
        print(f"staged unsigned drill bundle {args.name} in {out_dir}")
        return
    key_path = Path(args.key)
    for f in (digest_file, sbom_file, prov_file):
        sign_file(f, key_path, args.principal)
    print(f"ok: packaged and signed {args.name} {args.version} ({manifest_digest}) in {out_dir}")


def cmd_verify(args: argparse.Namespace) -> dict:
    bundle = Path(args.bundle_dir)
    allowed = Path(args.allowed_signers)
    digest_files = sorted(bundle.glob("*.digest.txt"))
    if len(digest_files) != 1:
        raise ValueError(f"expected exactly 1 *.digest.txt in {bundle}, found {len(digest_files)}")
    digest_file = digest_files[0]
    prefix = digest_file.name.removesuffix(".digest.txt")
    expected = getattr(args, "expected_prefix", None)
    if expected and prefix != expected:
        raise ValueError(f"expected bundle {expected}, got {prefix}")
    oci_tar = bundle / f"{prefix}.oci.tar"
    sbom_file = bundle / f"{prefix}.cdx.json"
    prov_file = bundle / f"{prefix}.intoto.jsonl"

    for f in (digest_file, sbom_file, prov_file):
        if not f.exists():
            raise ValueError(f"missing bundle file: {f}")
        verify_file(f, allowed, args.principal)

    lines = digest_file.read_text(encoding="utf-8").splitlines()
    if len(lines) != 2 or lines[1].partition("  ")[2] != oci_tar.name:
        raise ValueError("signed digest does not name the requested archive")
    signed_manifest_digest = lines[0].strip()
    signed_archive_sha = lines[1].partition("  ")[0]
    actual_manifest_digest = extract_manifest_digest(oci_tar)
    actual_archive_sha = sha256_file(oci_tar)
    if signed_manifest_digest != actual_manifest_digest:
        raise ValueError(f"manifest digest mismatch: signed={signed_manifest_digest} actual={actual_manifest_digest}")
    if signed_archive_sha != actual_archive_sha:
        raise ValueError(f"archive sha256 mismatch: signed={signed_archive_sha} actual={actual_archive_sha}")

    prov = json.loads(prov_file.read_text(encoding="utf-8"))
    subjects = {s["name"]: s["digest"]["sha256"] for s in prov.get("subject", [])}
    hex_digest = actual_manifest_digest.split(":", 1)[1]
    version = prov["predicate"]["buildDefinition"]["externalParameters"]["version"]
    name = prefix.removesuffix(f"-{version}")
    if name == prefix or subjects != {name: hex_digest, oci_tar.name: actual_archive_sha}:
        raise ValueError("provenance subjects do not match the named image and archive")
    release = re.fullmatch(r"pas-(?:server|ui)-(amd64|arm64)-(.+)", prefix)
    if release and (release[2] != version or image_platform(oci_tar) != f"linux/{release[1]}"):
        raise ValueError(f"image platform does not match {name}")
    json.loads(sbom_file.read_text(encoding="utf-8"))
    print(f"ok: verified {oci_tar.name} ({actual_manifest_digest}) signed by {args.principal}")
    return {"oci_tar": str(oci_tar), "manifest_digest": actual_manifest_digest, "archive_sha256": actual_archive_sha}


def cmd_sign(args: argparse.Namespace) -> None:
    """Sign a staged bundle, after checking that it holds the platform it is named for."""
    bundle = Path(args.bundle_dir)
    digest_files = sorted(bundle.glob("*.digest.txt"))
    if len(digest_files) != 1:
        raise ValueError(f"expected exactly 1 *.digest.txt in {bundle}, found {len(digest_files)}")
    prefix = digest_files[0].name.removesuffix(".digest.txt")
    built = image_platform(bundle / f"{prefix}.oci.tar")
    if built != f"linux/{args.arch}":
        raise ValueError(f"{prefix} holds a {built} image, not linux/{args.arch}")
    for name in (f"{prefix}.digest.txt", f"{prefix}.cdx.json", f"{prefix}.intoto.jsonl"):
        sign_file(bundle / name, Path(args.key), args.principal)
    print(f"ok: signed {prefix} ({built})")


def joined_platforms(listing: dict) -> list[str]:
    return sorted(f"{m.get('platform', {}).get('os')}/{m.get('platform', {}).get('architecture')}"
                  for m in listing.get("manifests", []))


def cmd_join(args: argparse.Namespace) -> None:
    """Publish one tag that serves every released platform."""
    tls = ["--tls-verify=false"] if args.tls_verify == "false" else []
    name = "localhost/pas-release-list:" + args.target.rsplit(":", 1)[1]
    subprocess.run(["podman", "manifest", "rm", name], check=False, capture_output=True)
    subprocess.run(["podman", "manifest", "create", name], check=True, capture_output=True)
    try:
        for source in args.source:
            subprocess.run(["podman", "manifest", "add", *tls, name, f"docker://{source}"], check=True)
        listing = json.loads(subprocess.check_output(["podman", "manifest", "inspect", name], text=True))
        found = joined_platforms(listing)
        if found != ["linux/amd64", "linux/arm64"]:
            raise ValueError(f"the joined image must hold linux/amd64 and linux/arm64, not {found}")
        subprocess.run(["podman", "manifest", "push", "--all", *tls, name, f"docker://{args.target}"], check=True)
    finally:
        subprocess.run(["podman", "manifest", "rm", name], check=False, capture_output=True)
    print(f"ok: published {args.target} for linux/amd64 and linux/arm64")


def cmd_publish(args: argparse.Namespace) -> None:
    info = cmd_verify(args)
    loaded = subprocess.run(["podman", "load", "-i", info["oci_tar"]], check=True, capture_output=True, text=True)
    # Extract loaded image reference/id from podman load output.
    ref = ""
    for line in loaded.stdout.splitlines():
        if "Loaded image:" in line:
            ref = line.split("Loaded image:", 1)[1].strip()
        elif "Loaded image(" in line:
            ref = line.split(":", 1)[1].strip()
    if not ref:
        raise ValueError(f"could not determine loaded image id from podman load output: {loaded.stdout!r}")
    subprocess.run(["podman", "tag", ref, args.target], check=True)
    push_cmd = ["podman", "push", "--format", "oci"]
    if args.tls_verify == "false":
        push_cmd.append("--tls-verify=false")
    push_cmd.append(args.target)
    subprocess.run(push_cmd, check=True)
    print(f"ok: published verified image to {args.target}")


def self_test() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        bundle = d / "bundle"
        bundle.mkdir()
        key = d / "signer"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)], check=True)
        pub = (d / "signer.pub").read_text(encoding="utf-8").strip()
        allowed = d / "allowed_signers"
        principal = "release@pas.example"
        allowed.write_text(f"{principal} {pub}\n", encoding="utf-8")

        pinned = allowed.read_text()
        secret = key.read_text()
        rehearsal = d / "rehearsal"
        prepare_signer("workflow_dispatch", rehearsal, allowed, principal, "", "")
        for i, (candidate, trust) in enumerate([("", pinned), (secret, ""), (rehearsal.read_text(), pinned)]):
            try:
                prepare_signer("push", d / f"bad-{i}", allowed, principal, candidate, trust)
            except ValueError:
                continue
            raise AssertionError("publication accepted missing or mismatched credentials")
        prepare_signer("push", d / "matched", allowed, principal, secret, pinned)
        assert allowed.read_text() == pinned

        oci_tar = bundle / "demo-1.0.0.oci.tar"
        manifest_digest = "sha256:" + "a" * 64
        with tarfile.open(oci_tar, "w") as tf:
            idx = json.dumps({"schemaVersion": 2, "manifests": [{"digest": manifest_digest}]}).encode("utf-8")
            ti = tarfile.TarInfo("index.json")
            ti.size = len(idx)
            tf.addfile(ti, io.BytesIO(idx))
        archive_sha = sha256_file(oci_tar)
        digest_file = bundle / "demo-1.0.0.digest.txt"
        sbom_file = bundle / "demo-1.0.0.cdx.json"
        prov_file = bundle / "demo-1.0.0.intoto.jsonl"
        digest_file.write_text(f"{manifest_digest}\n{archive_sha}  {oci_tar.name}\n", encoding="utf-8")
        sbom_file.write_text(json.dumps({"bomFormat": "CycloneDX", "components": []}), encoding="utf-8")
        prov_file.write_text(json.dumps(build_provenance("demo", "1.0.0", manifest_digest, archive_sha, "abc", "src", "def")), encoding="utf-8")
        for f in (digest_file, sbom_file, prov_file):
            sign_file(f, key, principal)

        ns = argparse.Namespace(bundle_dir=str(bundle), allowed_signers=str(allowed), principal=principal)
        cmd_verify(ns)

        # A staged bundle is signed only when its image is the platform it is named for.
        staged = d / "staged"
        staged.mkdir()
        config = json.dumps({"os": "linux", "architecture": "arm64"}).encode()
        manifest = json.dumps({"config": {"digest": "sha256:" + hashlib.sha256(config).hexdigest()}}).encode()
        index = json.dumps({"manifests": [{"digest": "sha256:" + hashlib.sha256(manifest).hexdigest()}]}).encode()
        with tarfile.open(staged / "demo-arm64-1.0.0.oci.tar", "w") as tf:
            for member, data in [("index.json", index),
                                 ("blobs/sha256/" + hashlib.sha256(manifest).hexdigest(), manifest),
                                 ("blobs/sha256/" + hashlib.sha256(config).hexdigest(), config)]:
                info = tarfile.TarInfo(member)
                info.size = len(data)
                tf.addfile(info, io.BytesIO(data))
        for suffix in ("digest.txt", "cdx.json", "intoto.jsonl"):
            (staged / f"demo-arm64-1.0.0.{suffix}").write_text("x", encoding="utf-8")
        signing = argparse.Namespace(bundle_dir=str(staged), arch="amd64", key=str(key), principal=principal)
        try:
            cmd_sign(signing)
        except ValueError:
            assert not list(staged.glob("*.sig"))
        else:
            raise AssertionError("an arm64 image was signed as amd64")
        signing.arch = "arm64"
        cmd_sign(signing)
        for suffix in ("digest.txt", "cdx.json", "intoto.jsonl"):
            verify_file(staged / f"demo-arm64-1.0.0.{suffix}", allowed, principal)
        both = {"manifests": [{"platform": {"os": "linux", "architecture": a}} for a in ("arm64", "amd64")]}
        assert joined_platforms(both) == ["linux/amd64", "linux/arm64"]

        # Tamper must fail verification.
        prov_file.write_text(prov_file.read_text(encoding="utf-8") + " ", encoding="utf-8")
        try:
            cmd_verify(ns)
        except ValueError:
            print("container-release self-test passed")
            return
        raise AssertionError("tampered provenance unexpectedly passed verification")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)

    prepare = sub.add_parser("prepare")
    prepare.add_argument("--event", required=True)
    prepare.add_argument("--key", required=True)
    prepare.add_argument("--principal", required=True)
    prepare.add_argument("--allowed-signers", required=True)

    p = sub.add_parser("package", aliases=["stage"])
    p.add_argument("--image", required=True)
    p.add_argument("--out-dir", required=True)
    p.add_argument("--name", required=True)
    p.add_argument("--version", required=True)
    p.add_argument("--key")
    p.add_argument("--principal")
    p.add_argument("--revision", default="unknown")
    p.add_argument("--source", default="unknown")
    p.add_argument("--deps-file", default="podman/dependencies.json")

    s = sub.add_parser("sign")
    s.add_argument("--bundle-dir", required=True)
    s.add_argument("--arch", required=True, choices=("amd64", "arm64"))
    s.add_argument("--key", required=True)
    s.add_argument("--principal", required=True)

    j = sub.add_parser("join")
    j.add_argument("--target", required=True)
    j.add_argument("--source", required=True, action="append")
    j.add_argument("--tls-verify", default="true", choices=("true", "false"))

    v = sub.add_parser("verify")
    v.add_argument("--bundle-dir", required=True)
    v.add_argument("--expected-prefix")
    v.add_argument("--allowed-signers", required=True)
    v.add_argument("--principal", required=True)

    pub = sub.add_parser("publish")
    pub.add_argument("--bundle-dir", required=True)
    pub.add_argument("--expected-prefix")
    pub.add_argument("--allowed-signers", required=True)
    pub.add_argument("--principal", required=True)
    pub.add_argument("--target", required=True)
    pub.add_argument("--tls-verify", default="true", choices=("true", "false"))

    args = parser.parse_args()
    if args.cmd == "prepare":
        prepare_signer(args.event, Path(args.key), Path(args.allowed_signers), args.principal,
                       os.environ.pop("SIGNING_KEY", ""), os.environ.get("ALLOWED_SIGNERS", ""))
    elif args.cmd in ("package", "stage"):
        if args.cmd == "package" and not (args.key and args.principal):
            parser.error("package requires --key and --principal")
        cmd_package(args)
    elif args.cmd == "sign":
        cmd_sign(args)
    elif args.cmd == "join":
        cmd_join(args)
    elif args.cmd == "verify":
        cmd_verify(args)
    elif args.cmd == "publish":
        cmd_publish(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
