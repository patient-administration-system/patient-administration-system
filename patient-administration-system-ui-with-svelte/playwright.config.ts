import { defineConfig, devices } from "@playwright/test";

// The browser suite runs the production build against a real Keycloak (started with
// `podman compose -f ../podman/compose.yml up -d`; set KEYCLOAK_URL if it is not on 8180)
// and a mock PAS API. No Rust service is needed.
const PORT = Number(process.env.PW_PORT ?? 4173);
const KEYCLOAK = process.env.KEYCLOAK_URL ?? "http://localhost:8180";
const MOCK_PORT = Number(process.env.MOCK_PORT ?? 4181);
// The real token issuer (a Rust binary): see tests/e2e/support/issuer.mjs.
const ISSUER_PORT = Number(process.env.ISSUER_PORT ?? 4195);
const ISSUER_DIR = `${process.cwd()}/test-results/issuer`;

export default defineConfig({
  testDir: "tests/e2e",
  timeout: 30_000,
  fullyParallel: false,
  // A real Keycloak login occasionally stalls; one retry keeps CI honest without hiding a real break.
  retries: process.env.CI ? 1 : 0,
  // One worker: the specs share one Keycloak and one mock API whose request log a test reads, so
  // they cannot run side by side.
  workers: 1,
  use: { baseURL: `http://localhost:${PORT}`, trace: "on-first-retry" },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] }, testIgnore: /mobile\.spec\.ts/ },
    // A phone-width audit (390x844, about an iPhone 12 mini), run in isolation with
    // `pnpm exec playwright test --project=mobile`.
    {
      name: "mobile",
      testMatch: /mobile\.spec\.ts/,
      use: { ...devices["Desktop Chrome"], viewport: { width: 390, height: 844 } },
    },
  ],
  webServer: [
    {
      command: "node tests/e2e/support/issuer.mjs",
      url: `http://127.0.0.1:${ISSUER_PORT}/keys.json`,
      env: { ISSUER_PORT: String(ISSUER_PORT), ISSUER_DIR },
      reuseExistingServer: !process.env.CI,
      timeout: 240_000,
    },
    {
      command: "node tests/e2e/support/pas-mock.ts",
      url: `http://127.0.0.1:${MOCK_PORT}/__health`,
      env: { MOCK_PORT: String(MOCK_PORT), ISSUER_URL: `http://127.0.0.1:${ISSUER_PORT}` },
      reuseExistingServer: !process.env.CI,
    },
    {
      command:
        process.env.PAS_UI_PREBUILT === "1"
          ? "node container-server.mjs"
          : "pnpm run build && node container-server.mjs",
      url: `http://localhost:${PORT}/signin`,
      reuseExistingServer: !process.env.CI,
      timeout: 120_000,
      // Asked to stop, not killed: with E2E_COVERAGE=1 Node writes what the server ran as it ends (FND-69).
      gracefulShutdown: { signal: "SIGTERM", timeout: 10_000 },
      env: {
        ...(process.env.E2E_COVERAGE === "1" ? { NODE_V8_COVERAGE: "test-results/coverage/server" } : {}),
        PORT: String(PORT),
        HOST: "127.0.0.1",
        PROTOCOL_HEADER: "x-forwarded-proto",
        // The server's own clock is not the clinic's: a page that follows it shows the wrong hour (FND-39).
        TZ: "UTC",
        PAS_TIMEZONE: "Europe/London",
        PAS_API_URL: `http://127.0.0.1:${MOCK_PORT}`,
        PAS_API_TOKEN_FILE: `${ISSUER_DIR}/service.token`,
        OIDC_ISSUER: `${KEYCLOAK}/realms/pas`,
        OIDC_CLIENT_ID: "pas-frontend",
        OIDC_CLIENT_SECRET: "pas_dev_client_secret",
        OIDC_END_SESSION: "true",
      },
    },
  ],
});
