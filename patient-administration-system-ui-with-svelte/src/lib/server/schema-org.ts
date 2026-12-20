// Schema.org JSON-LD entity metadata for every HTML page served by the SvelteKit UI (FR-261).
//
// Pure module with no cross-directory file reads so `scripts/ci-changes-test.sh`'s external-read
// census stays unchanged. Keep SPDX_LICENCE_URLS aligned with `spec/licenses/index.md`.
import type { Locale } from "#lib/locales.js";

/** SPDX licence URLs matching the eight licences declared in `spec/licenses/index.md`. */
export const SPDX_LICENCE_URLS: readonly string[] = [
  "https://spdx.org/licenses/MIT.html",
  "https://spdx.org/licenses/Apache-2.0.html",
  "https://spdx.org/licenses/BSD-3-Clause.html",
  "https://spdx.org/licenses/GPL-2.0-only.html",
  "https://spdx.org/licenses/GPL-3.0-only.html",
  "https://spdx.org/licenses/OGL-UK-3.0.html",
  "https://spdx.org/licenses/CC-BY-SA-4.0.html",
  "https://spdx.org/licenses/CECILL-B.html",
];

/** Serialise a Schema.org `SoftwareApplication` JSON-LD payload safe for `<script type="application/ld+json">`. */
export function softwareApplicationJsonLd(locale: Locale, name: string): string {
  const payload = {
    "@context": "https://schema.org",
    "@type": "SoftwareApplication",
    name,
    applicationCategory: "HealthApplication",
    operatingSystem: "Web, Linux, macOS, iOS, Android",
    inLanguage: locale,
    url: "https://patient-administration-system.github.io",
    codeRepository: "https://github.com/patient-administration-system/patient-administration-system",
    isAccessibleForFree: true,
    license: [...SPDX_LICENCE_URLS],
  };
  return JSON.stringify(payload).replace(/</g, "\\u003c");
}
