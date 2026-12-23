// FND-41: a role taken away at the identity provider is gone at the next refresh, not at the next sign-in. Against the
// real Keycloak: its realm gives access tokens that need renewing at once, and its administration API takes the role.
import { expect, test, type APIRequestContext } from "@playwright/test";
import { keycloakLogin } from "./support/login";

const KEYCLOAK = process.env.KEYCLOAK_URL ?? "http://localhost:8180";

/** Calls to the development Keycloak's administration API (admin / admin, as podman/compose.yml sets). */
async function keycloakAdmin(request: APIRequestContext) {
  const signedIn = await request.post(`${KEYCLOAK}/realms/master/protocol/openid-connect/token`, {
    form: { grant_type: "password", client_id: "admin-cli", username: "admin", password: "admin" },
  });
  const headers = { authorization: `Bearer ${(await signedIn.json()).access_token}` };
  const base = `${KEYCLOAK}/admin/realms/pas`;
  return {
    get: async (path: string) => (await request.get(base + path, { headers })).json(),
    send: async (method: "PUT" | "POST" | "DELETE", path: string, data: unknown) => {
      const res = await request.fetch(base + path, { method, headers, data });
      expect(res.ok(), `${method} ${path}: ${res.status()}`).toBe(true);
    },
  };
}

test("a role taken away stops opening pages at the next refresh", async ({ page, request }) => {
  const admin = await keycloakAdmin(request);
  const { accessTokenLifespan } = await admin.get("");
  const [user] = await admin.get("/users?username=inspector&exact=true");
  const roles = (await admin.get(`/users/${user.id}/role-mappings/realm`)) as { name: string }[];
  const role = roles.filter((r) => r.name === "aggregates-only");
  expect(role).toHaveLength(1);
  try {
    // Shorter than the margin before expiry at which the token is renewed, so that every request renews it.
    await admin.send("PUT", "", { accessTokenLifespan: 20 });
    await keycloakLogin(page, "inspector");
    expect((await page.goto("/en-001/inspector"))?.status()).toBe(200);
    expect((await page.goto("/en-001/inspector"))?.status(), "a refresh that takes nothing away").toBe(200);
    await admin.send("DELETE", `/users/${user.id}/role-mappings/realm`, role);
    expect((await page.goto("/en-001/inspector"))?.status()).toBe(403);
    await admin.send("POST", `/users/${user.id}/role-mappings/realm`, role);
    expect((await page.goto("/en-001/inspector"))?.status(), "and given back").toBe(200);
  } finally {
    await admin.send("PUT", "", { accessTokenLifespan });
    await admin.send("POST", `/users/${user.id}/role-mappings/realm`, role);
  }
});
