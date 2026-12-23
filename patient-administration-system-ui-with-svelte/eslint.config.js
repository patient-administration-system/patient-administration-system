// Lint rules (QUAL-21), run by `pnpm run lint` in CI after the Prettier check. Formatting is Prettier's job;
// these catch mistakes: the recommended JavaScript, TypeScript and Svelte rules, and, with type information
// for the server code, a promise nobody awaits (`no-floating-promises`): an unawaited PAS call is a request
// that can fail without anyone noticing.
import js from "@eslint/js";
import svelte from "eslint-plugin-svelte";
import globals from "globals";
import ts from "typescript-eslint";

export default ts.config(
  {
    ignores: ["build/", ".svelte-kit/", "node_modules/", "coverage/", "test-results/", "playwright-report/", "static/"],
  },
  js.configs.recommended,
  ...ts.configs.recommended,
  ...svelte.configs.recommended,
  {
    languageOptions: { globals: { ...globals.browser, ...globals.node } },
  },
  {
    files: ["**/*.svelte", "**/*.svelte.ts"],
    languageOptions: { parserOptions: { parser: ts.parser } },
  },
  {
    rules: {
      // A leading underscore marks a parameter a signature needs but the body does not.
      "@typescript-eslint/no-unused-vars": ["error", { argsIgnorePattern: "^_", varsIgnorePattern: "^_" }],
      // Links here are built with `localizePath` (every URL carries its locale), not SvelteKit's `resolve()`;
      // the locale tests and the axe run over every route check them instead.
      "svelte/no-navigation-without-resolve": "off",
    },
  },
  {
    // A time shown without a zone follows the server's clock, and then the browser's; a cut-off timestamp is UTC. Both
    // told people the wrong hour or day (PA-13, UI-5, FND-39). Use `shownIn`, `dayOf` or `timeOf` from `#lib/views.js`.
    files: ["src/**/*.ts", "src/**/*.svelte"],
    rules: {
      "no-restricted-syntax": [
        "error",
        {
          selector:
            "NewExpression[callee.object.name='Intl'][callee.property.name='DateTimeFormat']:not(:has(Property[key.name='timeZone']))",
          message: "Name the time zone, or use shownIn() from #lib/views.js (FND-39).",
        },
        {
          selector: "CallExpression[callee.property.name=/^toLocale(Date|Time)String$/]",
          message: "This follows the server's clock: use shownIn() from #lib/views.js (FND-39).",
        },
        {
          selector:
            "CallExpression[callee.property.name=/^(slice|substring)$/][arguments.0.value=0]:matches([arguments.1.value=10], [arguments.1.value=16])",
          message: "A cut-off timestamp is in UTC: use shownIn() or dayOf() from #lib/views.js (FND-39).",
        },
      ],
    },
  },
  {
    // SvelteKit's own declarations: the empty interfaces are where an app adds its types.
    files: ["src/app.d.ts"],
    rules: { "@typescript-eslint/no-empty-object-type": "off" },
  },
  {
    files: ["src/**/*.ts"],
    ignores: ["src/**/*.svelte.ts"],
    languageOptions: { parserOptions: { projectService: true, tsconfigRootDir: import.meta.dirname } },
    rules: { "@typescript-eslint/no-floating-promises": "error" },
  },
);
