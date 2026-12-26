# Minimal Shared Debian Base (`mmdebstrap` + `buildah`)

Version-controlled recipe for building a minimal Debian 13 (`trixie`) base image directly from signed `deb.debian.org` packages using `mmdebstrap` and `buildah` — with no Docker or Google dependencies.

## Security update responsibility

- **Owner:** Repository maintainer (`MAINTAINERS.md`).
- **Cadence:** Rebuild weekly alongside `.github/workflows/container-scan.yml` and whenever Debian Security announces an update for a package listed in [`packages.txt`](packages.txt).

## Rebuild and test

```sh
podman/base/build-base.sh localhost/pas-debian-trixie-base:13
```

The script:
1. Bootstraps a minimal `trixie` rootfs from `https://deb.debian.org/debian` using `mmdebstrap` and the explicit package list in `packages.txt` (verified with Debian's archive GPG keyring).
2. Imports the rootfs into an OCI image using `buildah from scratch` + `buildah add`.
3. Runs a smoke test verifying `/etc/os-release`, CA bundle presence, and `dpkg-query` metadata for scanner coverage.

Use the resulting image with either `Containerfile` by passing `--build-arg BASE_IMAGE=localhost/pas-debian-trixie-base:13`.
