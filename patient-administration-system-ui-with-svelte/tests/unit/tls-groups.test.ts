// @vitest-environment node
// NFR-39: the UI server's outbound TLS (the identity provider, the PAS API, Redis over `rediss://`) takes
// Node's default groups, and on the pinned runtime those prefer the hybrid X25519MLKEM768. A runtime with an
// older OpenSSL, or a pinned curve list, would still connect, so it is measured here.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import tls from "node:tls";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

let dir: string;
let key: Buffer;
let cert: Buffer;

beforeAll(() => {
  dir = mkdtempSync(join(tmpdir(), "pas-tls-"));
  execFileSync(
    "openssl",
    [
      ...["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1"],
      ...["-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"],
      ...["-keyout", join(dir, "key.pem"), "-out", join(dir, "cert.pem")],
    ],
    { stdio: "ignore" },
  );
  key = readFileSync(join(dir, "key.pem"));
  cert = readFileSync(join(dir, "cert.pem"));
});

afterAll(() => rmSync(dir, { recursive: true, force: true }));

/** The key exchange a client with default groups gets from a server with these. */
async function negotiated(server: tls.TlsOptions): Promise<string | undefined> {
  const listener = tls.createServer({ key, cert, ...server }, (s) => s.end());
  await new Promise<void>((resolve) => listener.listen(0, "127.0.0.1", resolve));
  const { port } = listener.address() as AddressInfo;
  try {
    return await new Promise((resolve, reject) => {
      const socket = tls.connect({ host: "127.0.0.1", port, servername: "localhost", ca: cert }, () => {
        const info = socket.getEphemeralKeyInfo() as { name?: string } | null;
        resolve(info?.name);
        socket.end();
      });
      socket.on("error", reject);
    });
  } finally {
    listener.close();
  }
}

describe("TLS key exchange of the UI server's runtime", () => {
  it("prefers the hybrid with default settings", async () => {
    expect(await negotiated({})).toBe("X25519MLKEM768");
  });

  it("still connects to a peer that has only a classical group", async () => {
    expect(await negotiated({ ecdhCurve: "X25519" })).toBe("X25519");
  });
});
