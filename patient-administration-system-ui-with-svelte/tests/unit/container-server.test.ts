// @vitest-environment node
import { spawn } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, test } from "vitest";

let dir = "";
afterEach(() => rmSync(dir, { recursive: true, force: true }));

test("asked to stop, the container's server finishes the request under way and ends", async () => {
  dir = mkdtempSync(join(tmpdir(), "pas-ui-"));
  mkdirSync(join(dir, "build"));
  writeFileSync(join(dir, "package.json"), '{"type":"module"}');
  // A page that takes a second.
  writeFileSync(
    join(dir, "build/handler.js"),
    'export const handler = (req, res) => { console.log("asked"); setTimeout(() => res.end("whole"), 1000); };',
  );
  copyFileSync("container-server.mjs", join(dir, "container-server.mjs"));
  const port = 20000 + Math.floor(Math.random() * 20000);
  const server = spawn(process.execPath, ["container-server.mjs"], {
    cwd: dir,
    env: { PATH: process.env.PATH, HOST: "127.0.0.1", PORT: String(port) },
  });
  const ended = once(server, "exit");
  await once(server.stdout, "data");
  const page = fetch(`http://127.0.0.1:${port}/`).then((r) => r.text());
  await once(server.stdout, "data");
  server.kill("SIGTERM");
  expect(await page).toBe("whole");
  expect(await ended).toEqual([0, null]);
}, 15_000);

test("--healthcheck requires the localized sign-in page and rejects redirects and errors", async () => {
  const { createServer } = await import("node:http");
  const server = createServer((req, res) => {
    if (req.url === "/signin") {
      res.writeHead(302, { location: "/en-001/signin" }).end();
      return;
    }
    res.statusCode = req.url === "/bad" ? 500 : req.url === "/missing" ? 404 : 200;
    res.end(req.url === "/en-001/signin" ? '<h1 data-pas-page="signin">Sign in</h1>' : "other");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : 0;
  try {
    const runProbe = async (args: string[], p: number) => {
      const proc = spawn(process.execPath, ["container-server.mjs", "--healthcheck", ...args], {
        env: { PATH: process.env.PATH, PORT: String(p) },
      });
      const [code] = await once(proc, "exit");
      return code;
    };
    expect(await runProbe([], port)).toBe(0);
    expect(await runProbe(["/en-001/signin"], port)).toBe(0);
    expect(await runProbe(["/signin"], port)).toBe(1);
    for (const path of ["/bad", "/missing", "/other"]) {
      expect(await runProbe([path], port)).toBe(1);
    }
    server.close();
    await once(server, "close");
    expect(await runProbe(["/signin"], port)).toBe(1);
  } finally {
    server.close();
  }
}, 15_000);
