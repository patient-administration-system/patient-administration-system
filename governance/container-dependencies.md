# Container dependency inventory and independence notes

This document inventories every external container image, build tool download, package mirror, vulnerability database, signing mechanism, OCI registry, identity provider, and CI service used by the Patient Administration System (PAS). The machine-readable companion is [`podman/dependencies.json`](../podman/dependencies.json), verified automatically by `scripts/check-containers.py` and `tests/nfr52_containers_test.rs`.

## Ownership for security updates

- **Owner:** Repository maintainer ([`MAINTAINERS.md`](../MAINTAINERS.md)).
- **Review cadence:** Weekly automated digest-update proposals and image rescans via [`.github/workflows/container-scan.yml`](../.github/workflows/container-scan.yml) (`just container-rescan`).
- **Exception policy:** Any unfixable high/critical finding kept for a release must be recorded in [`governance/container-vulnerability-exceptions.json`](container-vulnerability-exceptions.json) with `id`, `package`, `reason`, `owner`, `mitigation`, and a future `expires_on` date. Fixable high/critical findings and known exploited vulnerabilities (KEVs) always block releases.

## Container images (fully qualified, digest-pinned)

| ID | Image (digest-pinned) | Human version | Where used | Flagged upstream dependencies / replacement |
|---|---|---|---|---|
| `debian-trixie-slim` | `public.ecr.aws/debian/debian:trixie-slim@sha256:3910dcf0fed8eee3ac04696372a367e9ec6c8e4195e4bb6311fd7e85a6811496` | Debian 13 `trixie-slim` | Builder stages (`pas-server`, `pas-ui`, `Containerfile.test`, `podman/postgres/Containerfile`) | Replace with [`podman/base/build-base.sh`](../podman/base/build-base.sh) (`mmdebstrap` + `buildah` from signed `deb.debian.org` packages). |
| `postgres-19` | `public.ecr.aws/docker/library/postgres:19@sha256:a3b48114862b375a73475637947e96ac529f8833eb805f85e9b3c7257e5f03e8` | PostgreSQL 19 | Local compose, CI DB, container tests, restore drill, TLS check | **FLAGGED:** Public ECR mirror of `docker-library/postgres`. Pulls avoid `docker.io`, but rebuilding the upstream mirror still follows Docker Official Images. **Workable alternative:** [`podman/postgres/Containerfile`](../podman/postgres/Containerfile) built from Debian + signed `apt.postgresql.org` PGDG `postgresql-19` packages. |
| `keycloak` | `quay.io/keycloak/keycloak:26.8.4-2@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165` | Keycloak 26.8.4-2 | Local/E2E OIDC provider, restore drill | Replace with any OIDC 1.0 provider supporting Authorization Code + PKCE via `OIDC_ISSUER`, `OIDC_CLIENT_ID`, and `OIDC_CLIENT_SECRET_FILE`. |
| `valkey` | `ghcr.io/valkey-io/valkey:9-alpine@sha256:63acba13b60aa26caba528dd1db935fc635607daf043cd49f76162187059784c` | Valkey 9-alpine | UI shared session store in `podman/compose.yml` | RESP2 drop-in replacement for Redis. Replace with KeyDB, source-built Valkey, or `OIDC_SESSION_STORE=memory` for single-replica runs. |
| `prometheus` | `quay.io/prometheus/prometheus:v3.16.0@sha256:9332054523223e2ddc18d8101799d54a4a8d823b030c53216f063a6c117773cd` | Prometheus v3.16.0 | `promtool` in `just alert-rules` | Replace with signed Prometheus release tarball or OS package. |
| `zot` | `ghcr.io/project-zot/zot:v2.1.24@sha256:d8e106547699efc16c0267d7ff29efd7b17d93ecfc8c3b4d76437c2a690d9030` | zot v2.1.24 | Self-hosted primary OCI registry ([`podman/zot/`](../podman/zot/compose.registry.yml)) | **FLAGGED:** Upstream single-arch manifest annotations reference `gcr.io/distroless/base-nossl-debian13`. **Workable alternative:** compile zot statically from Go source (`CGO_ENABLED=0`) into `FROM scratch`, or substitute Harbor/Distribution/Forgejo/GitLab registry via `PAS_OCI_REGISTRY`. |

## Reusing pinned inputs (OPS-11)

The CI jobs save public PostgreSQL and Debian OCI blobs in GitHub Actions cache, keyed by image, runner architecture and the SHA-256 of the inventory. Release builds, benchmarks and mutation tests only restore from that cache. Another CI provider can persist the same directory. [The loader](../scripts/cache-images.py) checks every digest from the pinned index down to the selected Linux layers before Podman loads the image. Builds and tests use the resulting image ID with pulls disabled. Temporary files, including the anonymous registry token, stay outside the cached image directory.

## Tool downloads (SHA-256 verified)

Every downloaded archive is pinned by exact version and SHA-256 checksum in [`podman/dependencies.json`](../podman/dependencies.json) and inside the `Containerfile` / helper script that consumes it:

- **Rust toolchain `1.100.1`** (`x86_64` and `aarch64` GNU host + MUSL stdlib) from `static.rust-lang.org`.
- **Node.js `26.15.1`** (`x64` and `arm64`) from `nodejs.org/dist`.
- **pnpm `12.10.1`** from `registry.npmjs.org`.
- **actionlint `1.7.12`** from GitHub releases (`scripts/run-actionlint.sh`).
- **Trivy `0.77.0`** from GitHub releases (`scripts/ensure-trivy.sh`).

## Services and replacements

| Category | Current source | How to replace |
|---|---|---|
| Package mirrors | `deb.debian.org`, `apt.postgresql.org`, `index.crates.io`, `registry.npmjs.org` | Local APT mirror, `cargo vendor` / private sparse registry, local pnpm store / Verdaccio. |
| Vulnerability DB | `ghcr.io/aquasecurity/{trivy-db:2,trivy-java-db:1,trivy-checks:2}` | Configured in [`trivy.yaml`](../trivy.yaml) and `scripts/scan-container.sh` to **override Trivy's default `mirror.gcr.io` Google registry**. Mirror into self-hosted zot or pass `PAS_SCAN_OFFLINE=1` with a synced cache. |
| Signing & provenance | `ssh-keygen -Y` Ed25519 + SLSA v1.0 in-toto JSON (`scripts/container-release.py`) | No Google/Sigstore/Fulcio dependency. Public keys are distributed separately in `allowed_signers`. Replaceable with any offline Ed25519/hardware-key/minisign/GPG workflow. |
| OCI registry | Self-hosted zot (`podman/zot/`) or `PAS_OCI_REGISTRY` (secondary: `ghcr.io`) | Any OCI Distribution Spec v2 registry. Portable `.oci.tar` archives + signatures + SBOM + provenance are attached to each release so any host can verify and restore with `--pull=never`. |
| CI provider | GitHub Actions calling `just` recipes | Every build, test, scan, and release step lives in `justfile` and `scripts/`, so Forgejo Actions, GitLab CI, Woodpecker, or a bare Linux runner with rootless Podman can execute the exact same pipeline. |
| Credentials | Public builds/tests require **no** registry credentials | Publishing is restricted to authorized maintainers or release jobs. |

## Runtime privilege model and exceptions

- `pas-server` and `pas-ui` run from `FROM scratch` as explicit non-root numeric `10001:10001`, with no shell, package manager, compiler, or `curl`. Health checks use built-in executable flags (`pas --healthcheck` and `node /app/container-server.mjs --healthcheck`).
- Runtime flags: `--read-only`, `--cap-drop=ALL`, `--security-opt=no-new-privileges`, `--pids-limit=256`, `--memory=512m`, `--cpus=1`, and `--tmpfs=/tmp:rw,noexec,nosuid,size=64m`.
- **Documented exception — PostgreSQL 19 container:** The standard `postgres:19` entrypoint drops privileges from root to `postgres` via `gosu`, which requires `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `SETGID`, and `SETUID` capabilities when initializing a fresh data volume. It still runs with `no-new-privileges:true`, all other capabilities dropped, loopback-only host port binding, resource limits, and a persistent volume.
- **Documented exception — `podman/postgres/Containerfile` alternative:** Starts directly as `postgres` (or uses the same minimal capability set only on first initialization of an empty volume).
