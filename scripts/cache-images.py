#!/usr/bin/env python3
"""NFR-52 / OPS-11. Load native Podman inputs from verified public OCI blobs."""
import argparse
import hashlib
import http.client
import io
import json
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

INVENTORY = Path(__file__).resolve().parents[1] / "podman/dependencies.json"
INPUTS = ("postgres-19", "debian-trixie-slim")


def download(url, dest, token=None):
    for delay in (2, 5, 15, None):
        request = urllib.request.Request(url, headers={
            "Accept": "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, */*"
        })
        if token:
            # Blob downloads can redirect to another host.
            request.add_unredirected_header("Authorization", "Bearer " + token)
        try:
            with urllib.request.urlopen(request, timeout=90) as response, dest.open("wb") as out:
                shutil.copyfileobj(response, out)
                size = response.headers.get("Content-Length")
                if size and out.tell() != int(size):
                    raise OSError("incomplete OCI download")
            return
        except (OSError, http.client.IncompleteRead) as error:
            if delay is None or (isinstance(error, urllib.error.HTTPError)
                                 and error.code < 500 and error.code != 429):
                raise
            print(f"Retrying public OCI download in {delay}s", file=sys.stderr)
            time.sleep(delay)


def load_image(image, arch, cache, offline):
    """Trust only the inventory. Recreate the local archive from reachable, verified files."""
    if image["registry"] != "public.ecr.aws" or not image["reference"].endswith("@" + image["digest"]):
        raise ValueError("unexpected registry or inconsistent inventory pin")
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache.parent) as tmp:
        work = Path(tmp)
        token = None

        def verified(digest, kind="blobs"):
            nonlocal token
            if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
                raise ValueError("expected a SHA-256 descriptor")
            path = cache / digest[7:]
            source = path
            if not path.exists():
                if offline:
                    raise ValueError(f"missing offline input {digest}")
                if token is None:
                    download("https://public.ecr.aws/token/?service=public.ecr.aws&scope=aws", work / "auth")
                    token = json.loads((work / "auth").read_bytes())["token"]
                url = f"https://public.ecr.aws/v2/{image['repository']}/{kind}/{digest}"
                source = work / "partial"
                download(url, source, token)
            if path.is_symlink() or not source.is_file():
                raise ValueError(f"invalid cache entry for {digest}")
            h = hashlib.sha256()
            with source.open("rb") as f:
                for chunk in iter(lambda: f.read(1024 * 1024), b""):
                    h.update(chunk)
            if h.hexdigest() != path.name:
                raise ValueError(f"wrong digest for {path.name}")
            if source != path:
                source.replace(path)
            return path

        index = json.loads(verified(image["digest"], "manifests").read_bytes())
        native, = (m for m in index["manifests"] if m["platform"]["os"] == "linux"
                   and m["platform"]["architecture"] == arch)
        manifest = verified(native["digest"], "manifests")
        data = json.loads(manifest.read_bytes())
        config = verified(data["config"]["digest"])
        meta = json.loads(config.read_bytes())
        if (meta["os"], meta["architecture"]) != ("linux", arch):
            raise ValueError("image configuration does not match the runner")
        archive = work / "input.oci.tar"
        with tarfile.open(archive, "w") as tar:
            for name, obj in (("oci-layout", {"imageLayoutVersion": "1.0.0"}),
                              ("index.json", {"schemaVersion": 2, "manifests": [native]})):
                content = json.dumps(obj).encode()
                member = tarfile.TarInfo(name)
                member.size = len(content)
                tar.addfile(member, io.BytesIO(content))
            for blob in [manifest, config, *(verified(layer["digest"]) for layer in data["layers"])]:
                tar.add(blob, "blobs/sha256/" + blob.name)
        subprocess.run(["podman", "load", "-i", archive], check=True, stdout=sys.stderr)
        subprocess.run(["podman", "image", "exists", config.name], check=True)
        return config.name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    parser.add_argument("image", choices=INPUTS)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    arch = {"x86_64": "amd64", "aarch64": "arm64", "arm64": "arm64"}[platform.machine()]
    images = json.loads(INVENTORY.read_bytes())["images"]
    image, = (i for i in images if i["id"] == args.image)
    image_id = load_image(image, arch, args.cache / args.image, args.offline)
    print(image_id)


if __name__ == "__main__":
    main()
