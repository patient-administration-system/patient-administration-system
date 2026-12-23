// FND-52: a session that ended because it was idle sends the next page to sign-in, but never a page that needs no
// sign-in: a patient who follows a reply link on a shared computer must land on the link's page.
import { describe, expect, it, vi } from "vitest";

vi.mock("#lib/server/session-store-instance.js", () => ({
  sessions: () => ({ setIdleSeconds: () => {}, get: async () => null, endedIdle: async () => true }),
}));

const { handle } = await import("../../src/hooks.server");

/** Where opening `path` with the cookie of an idle session leads: a redirect's address, or "opened". */
async function open(path: string): Promise<string> {
  const event = {
    url: new URL(path, "https://pas.example"),
    request: new Request(new URL(path, "https://pas.example"), { headers: { "sec-fetch-dest": "document" } }),
    cookies: { get: () => "an-ended-session", set: () => {}, delete: () => {} },
    locals: {},
    fetch,
  };
  try {
    await handle({
      event: event as never,
      resolve: async () => new Response("", { headers: { "x-page": "opened" } }),
    });
    return "opened";
  } catch (e) {
    return (e as { location: string }).location;
  }
}

describe("the cookie of a session that was idle", () => {
  it("sends a page for signed-in people to sign-in, and says why", async () => {
    expect(await open("/en-001/my/appointments")).toBe("/en-001/signin?error=idle");
  });

  it("does not stop a page that needs no sign-in", async () => {
    const token = "a".repeat(64);
    for (const path of [`/en-001/r/${token}`, `/cy-001/o/${token}`, "/en-001/privacy", "/en-001/signin"]) {
      expect(await open(path), path).toBe("opened");
    }
    // Without a language in the address, only the language is added.
    expect(await open(`/r/${token}`)).toBe(`/en-001/r/${token}`);
  });
});
