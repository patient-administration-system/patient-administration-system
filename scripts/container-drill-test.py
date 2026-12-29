#!/usr/bin/env python3
"""Offline contract test of transfer, independent signing, restore and rescan.

Use real archive hashing and OpenSSH. Replace network, build and runtime commands
with local fixtures so these negative paths run in the documentation job.
"""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


def archive(path, label, arch="amd64"):
    def put(tar, name, data):
        info = tarfile.TarInfo(name)
        info.size = len(data)
        tar.addfile(info, io.BytesIO(data))

    data = json.dumps({"os": "linux", "architecture": arch, "label": label}).encode()
    config = hashlib.sha256(data).hexdigest()
    manifest = json.dumps({"config": {"digest": "sha256:" + config}}).encode()
    digest = hashlib.sha256(manifest).hexdigest()
    layer = io.BytesIO()
    with tarfile.open(fileobj=layer, mode="w") as tar:
        put(tar, "usr/share/sbom/demo.cdx.json", b'{"bomFormat":"CycloneDX"}')
    with tarfile.open(path, "w") as tar:
        put(tar, "index.json", json.dumps({"manifests": [{"digest": "sha256:" + digest}]}).encode())
        put(tar, "blobs/sha256/" + digest, manifest)
        put(tar, "blobs/sha256/" + config, data)
        put(tar, "blobs/sha256/layer", layer.getvalue())
    return config


def run(root):
    scripts = root / "scripts"
    scripts.mkdir()
    source = Path(__file__).resolve().parent
    for name in ("test-container-independence.sh", "container-release.py", "rescan-release.sh"):
        shutil.copy(source / name, scripts)
    (root / "patient-administration-system-with-rust").mkdir()
    (root / "patient-administration-system-with-rust/Cargo.toml").write_text('version = "1.2.3"\n')
    (root / "podman").mkdir()
    shutil.copy(source.parent / "podman/dependencies.json", root / "podman")
    env = dict(os.environ, PATH=f"{scripts}:{os.environ['PATH']}", GITHUB_OUTPUT=str(root / "out"))
    ids = {name: archive(root / name, name) for name in ("server", "ui", "postgres")}

    def stub(name, commands):
        path = scripts / name
        path.write_text("#!/usr/bin/env bash\nset -eu\n" + commands + "\n")
        path.chmod(0o755)

    stub("git", 'echo fixture')
    stub("uname", 'echo Linux')
    stub("container-test.sh", 'echo "$*" >> tests')
    stub("scan-container.sh", 'test -f "$1"; echo "$1" >> scans')
    stub("gh", r"""
case "$2" in
view) echo v1.2.3 ;;
download)
  wanted="${5%.\*}"
  mkdir -p "$7"
  for f in assets/"${SUBSTITUTE:-$wanted}".*; do
    cp "$f" "$7/$wanted.${f#*1.2.3.}"
  done
  ;;
*) exit 1 ;;
esac""")
    stub("podman", """
case "$1" in
pull) echo "${BLOCK:-registry is blocked}" >&2; exit 1 ;;
build|load|tag) exit 0 ;;
save) case "$6" in fixture) cp fixture "$5";; *pas-server*) cp server "$5";; *pas-ui*) cp ui "$5";; *pas-drill-postgres*) cp postgres "$5";; *) exit 1 ;; esac ;;
images) echo "${EXISTING:-}" ;;
image) test "$2" = exists ;;
*) exit 1 ;;
esac""")

    def check(stage, expected=True, **overrides):
        args = ["rescan-release.sh"] if stage == "scan" else ["test-container-independence.sh", stage]
        result = subprocess.run(args, cwd=root, env=env | overrides, text=True, capture_output=True)
        if (result.returncode == 0) != expected:
            raise AssertionError(f"{stage} returned {result.returncode}\n{result.stdout}\n{result.stderr}")

    check("build", False, BLOCK="unrelated DNS failure")
    check("build")
    check("sign")
    env["DRILL_SIGNER"] = (root / "out").read_text().strip().split("=", 1)[1]
    check("restore", False, EXISTING="old image")
    check("restore", False, DRILL_SIGNER="untrusted")
    bundle = root / "target/independence/ui/pas-ui-1.2.3.oci.tar"
    bundle.rename(root / "missing")
    check("restore", False)
    (root / "missing").rename(bundle)
    check("restore")
    tests = (root / "tests").read_text()
    for kind in ("server", "ui"):
        assert f"{ids[kind]} --no-pull {kind}" in tests
    # NFR-52: use the real packager for each architecture. A renamed, correctly
    # signed bundle from another platform must fail before the scanner runs.
    principal = "release@example.invalid"
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", "key"], cwd=root, check=True)
    env.update(ALLOWED_SIGNERS=principal + " " + (root / "key.pub").read_text(), SIGNER_PRINCIPAL=principal)

    def package(name, arch):
        archive(root / "fixture", name, arch)
        subprocess.run(["python3", "scripts/container-release.py", "package", "--image", "fixture",
                        "--out-dir", "assets", "--name", name, "--version", "1.2.3",
                        "--key", "key", "--principal", principal], cwd=root, env=env, check=True)

    for kind in ("server", "ui"):
        for arch in ("amd64", "arm64"):
            package(f"pas-{kind}-{arch}", arch)
    check("scan", False, SUBSTITUTE="pas-server-arm64-1.2.3")
    assert not (root / "scans").exists()
    package("pas-server-amd64", "arm64")
    check("scan", False)
    assert not (root / "scans").exists()
    package("pas-server-amd64", "amd64")
    check("scan")
    assert len((root / "scans").read_text().splitlines()) == 4
    print("container transfer and rescan checks passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(tmp))
