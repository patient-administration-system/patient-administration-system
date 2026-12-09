# Cryptography inventory

Every use of cryptography in the project, for [post-quantum planning](../spec/post-quantum-cryptography/index.md) (NFR-39). Taken from the working tree on 2026-12-04. **No cryptographer or security officer has reviewed it.** It makes no claim that the system is quantum-safe: parts of it are not, and parts have not been measured.

`scripts/check-crypto-inventory.py` (`just crypto`, part of `just rust`) fails when a cryptographic dependency appears that this page does not name.

**Owners are not yet named** (PQC-1). "Project" below means a change to this repository; "deployer" means the deploying organisation.

## Uses

"At risk" is risk from a quantum computer only. "Now" means recorded traffic or stored data could be read later; "later" means a signature could be forged once such a computer exists.

| Use | Algorithm and library | At risk | State | Owner of the other end |
|---|---|---|---|---|
| HL7 v2 over MLLP, inbound | TLS 1.2 or 1.3, `rustls` with `aws-lc-rs` | Now | **Hybrid when the sender offers it**, measured in `pqc_tls_test.rs`; counted in `pas_hl7_tls_handshakes_total`. A TLS 1.2 or older sender gets a classical group | Each sending system |
| API and front-end to upstreams, webhooks, FHIR subscriptions, telemetry, token key fetch | TLS, `reqwest` on `rustls` with `aws-lc-rs` | Now | **Hybrid offered first**, measured for the client the server builds. What a real peer picks is not recorded | person-service, worker-service, subscribers, collector |
| API, front-end and migrations to PostgreSQL | TLS, `sqlx` on `aws-lc-rs` | Now | **Hybrid offered first**, measured for the migrator against a server that takes nothing else (`scripts/check-pg-tls-groups.sh`, 2026-12-06). Only with TLS asked for in the URL, and only if the server offers it | Database operator |
| PostgreSQL server | The server's OpenSSL | Now | Offers the hybrid only when `ssl_groups` is set ([deployment](../operations/deployment.md#tls)); without it the row above is classical | Deployer |
| Browser to the UI, and to the front-end and API | TLS ended by the deployer's proxy | **Now** | Not measured; no proxy ships with the project | Deployer |
| Proxy to the UI, API and front-end | Plain HTTP or the proxy's TLS | Now | Deployer's choice; each hop is separate | Deployer |
| UI server to the identity provider, PAS API and Redis (`rediss://`) | TLS, Node 26 defaults | Now | **Hybrid preferred by the runtime**, measured in `tls-groups.test.ts`. What each real peer picks is not measured | Identity provider, Redis operator |
| Keycloak to PostgreSQL, Redis to its clients | Their own | Now | Not measured | Deployer |
| Mobile apps to the API | The platform's TLS (`URLSession`, `HttpURLConnection`) | Now | Not measured. The apps show demo data only (NFR-35) | Deployer, device platform |
| SSH, VPN, remote administration, git transport | Theirs | Now | Not the project's. Not checked | Deployer, maintainers |
| Database backups (`scripts/backup.sh`) | None: the dump is not encrypted by the project | Now, if the deployer wraps keys with RSA or elliptic curves | Deployer chooses the encryption (PQC-3) | Deployer |
| Disks, database at rest, key management | Deployer's | As above | PQC-3 | Deployer |
| API sign-in tokens | PASETO v4.public (Ed25519): `rusty_paseto`, `ed25519-dalek`, `authentication-verifier` | Later | No post-quantum PASETO exists. Tokens are short-lived; the verifier fixes the algorithm. Wait (PQC-4) | Token issuer |
| OIDC ID tokens | RS256, `src/lib/server/oidc.ts` with `node:crypto` | Later | Verifier accepts RS256 only. Moves with the identity provider (PQC-4) | Identity provider |
| TLS certificates | RSA or ECDSA | Later | Deployer's | Deployer |
| Images, releases, commits, tags | Sigstore and git signatures | Later | Platform's choice (PQC-4) | GitHub, maintainers |
| Webhooks and carrier receipts | HMAC-SHA-256 (`hmac`, `sha2`) | No | | Peers hold the shared secret |
| Bulk export files at rest (OEMR-7) | AES-256-GCM, `aws-lc-rs`; the file key and the pseudonym key derived from `PAS_EXPORT_KEY` with HMAC-SHA-256 | No: a 256-bit symmetric key | A random 96-bit nonce per file; the job and file are the associated data. Files are deleted on expiry | Deployer holds the key |
| Patient pseudonyms in bulk exports (OEMR-7) | HMAC-SHA-256 of the person id | No | Stable under one key; not reversible without it | Deployer holds the key |
| Reply, offer and cursor links; session and CSRF values; idempotency and de-duplication digests; Redis sessions | SHA-256, HMAC, random bytes | No | | |
| Passwords | Held by the identity provider; the database login uses SCRAM-SHA-256 | No | | |

## How long data must stay secret

Health records: a lifetime. Traffic that carries them is the priority, which makes the PostgreSQL row the largest gap in the project's own code. The retention periods are in the [retention schedule](retention-schedule.md).

## Rust crates

Every cryptographic crate in `Cargo.lock`, including those that are in the lock and not built on every platform.

- TLS: `rustls`, `tokio-rustls`, `hyper-rustls`, `rustls-pki-types`, `rustls-webpki`, `rustls-native-certs`, `rustls-platform-verifier`, `rustls-platform-verifier-android`, `webpki-roots`, `webpki-root-certs`, `openssl-probe` (finds certificate files; it is not OpenSSL).
- Providers: `aws-lc-rs` and `aws-lc-sys` (the project's choice), `ring` (still built, named only by `rusty_paseto` for PASETO; no TLS stack selects it since `authentication-verifier` 0.10.0 moved to `aws-lc-rs`, 2026-12-09, PQC-6; no post-quantum algorithm; no connection of this project uses it).
- Signatures and curves: `ed25519`, `ed25519-dalek`, `curve25519-dalek`, `curve25519-dalek-derive`, `fiat-crypto`, `signature`, `pkcs8`, `spki`, `rusty_paseto`.
- Hashes, MACs, derivation and ciphers: `sha1`, `sha1_smol`, `sha2`, `md-5`, `hmac`, `hkdf`, `chacha20`, `rand_chacha`, `crypto-common`, `stringprep`.
- Token verification: `authentication-verifier`.

`md-5` and `sha1` come with the database driver and other libraries; they are not used by the project to protect anything.

## UI

No cryptographic package. The server code uses Node's own: `src/lib/server/oidc.ts`, `src/lib/server/resp.ts`.

## Review

Yearly, and when a standard, a runtime, a contract or one of the crates above changes. Next: December 2027.
