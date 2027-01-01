// @vitest-environment node
import { describe, expect, it, vi } from "vitest";
import {
  ON_BEHALF_OF,
  ON_BEHALF_OF_ROLE,
  ON_BEHALF_OF_ROLES,
  actingAs,
  actingInRole,
  actingWithRoles,
  sanitizeActor,
} from "#lib/acting-as.js";

describe("sanitizeActor", () => {
  it("keeps a normal subject and drops what could break a header or an audit line", () => {
    expect(sanitizeActor("3f2c1a9e-0000-4000-8000-000000000001")).toBe("3f2c1a9e-0000-4000-8000-000000000001");
    expect(sanitizeActor("ada\r\nX-Evil: 1")).toBe("adaX-Evil: 1");
    expect(sanitizeActor("  padded  ")).toBe("padded");
    expect(sanitizeActor("日本語")).toBeUndefined();
    expect(sanitizeActor("")).toBeUndefined();
    expect(sanitizeActor(null)).toBeUndefined();
    expect(sanitizeActor(undefined)).toBeUndefined();
  });
  it("caps the length", () => {
    expect(sanitizeActor("x".repeat(500))?.length).toBe(200);
  });
});

describe("actingAs", () => {
  const spy = () => vi.fn(async (_i: RequestInfo | URL, _init?: RequestInit) => new Response("{}"));

  it("adds X-On-Behalf-Of and keeps the caller's other headers and options", async () => {
    const f = spy();
    await actingAs(f as unknown as typeof fetch, "nurse-7")("http://api/x", {
      method: "POST",
      headers: { authorization: "Bearer t", "content-type": "application/json" },
      body: "{}",
    });
    const init = f.mock.calls[0]![1]!;
    const h = new Headers(init.headers);
    expect(h.get(ON_BEHALF_OF)).toBe("nurse-7");
    expect(h.get("authorization")).toBe("Bearer t");
    expect(h.get("content-type")).toBe("application/json");
    expect(init.method).toBe("POST");
    expect(init.body).toBe("{}");
  });

  it("overrides an actor already on the request instead of trusting it", async () => {
    const f = spy();
    await actingAs(f as unknown as typeof fetch, "real-user")("http://api/x", {
      headers: { [ON_BEHALF_OF]: "someone-else" },
    });
    expect(new Headers(f.mock.calls[0]![1]!.headers).get(ON_BEHALF_OF)).toBe("real-user");
  });

  it("returns the original fetch when there is no actor", () => {
    const f = spy() as unknown as typeof fetch;
    expect(actingAs(f, undefined)).toBe(f);
    expect(actingAs(f, "")).toBe(f);
  });
});

describe("actingWithRoles (FND-185)", () => {
  it("names every role, whatever is in its name, and keeps the caller's other headers", async () => {
    const f = vi.fn(async (_i: RequestInfo | URL, _init?: RequestInit) => new Response("{}"));
    const roles = ["staff", "ward 4, night", "gwên&role=admin"];
    await actingWithRoles(actingAs(f as unknown as typeof fetch, "kc-9"), roles)("http://api/x", {
      headers: { authorization: "Bearer t", [ON_BEHALF_OF_ROLES]: "role=admin" },
    });
    const h = new Headers(f.mock.calls[0]![1]!.headers);
    expect(new URLSearchParams(h.get(ON_BEHALF_OF_ROLES)!).getAll("role")).toEqual(roles);
    expect(h.get(ON_BEHALF_OF)).toBe("kc-9");
    expect(h.get("authorization")).toBe("Bearer t");
  });

  it("says nothing for a person with no role", () => {
    const f = vi.fn() as unknown as typeof fetch;
    expect(actingWithRoles(f, [])).toBe(f);
  });
});

describe("actingInRole (FR-244)", () => {
  it("names the role and keeps the caller's other headers, the acting person included", async () => {
    const f = vi.fn(async (_i: RequestInfo | URL, _init?: RequestInit) => new Response("{}"));
    await actingInRole(actingAs(f as unknown as typeof fetch, "kc-9"), "aggregates-only")("http://api/x", {
      headers: { authorization: "Bearer t" },
    });
    const h = new Headers(f.mock.calls[0]![1]!.headers);
    expect(h.get(ON_BEHALF_OF_ROLE)).toBe("aggregates-only");
    expect(h.get(ON_BEHALF_OF)).toBe("kc-9");
    expect(h.get("authorization")).toBe("Bearer t");
  });
});
