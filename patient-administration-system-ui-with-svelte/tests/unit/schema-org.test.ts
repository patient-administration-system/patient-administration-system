// @vitest-environment node
// FR-261: Schema.org JSON-LD entity metadata emitted in every UI page's <head>.
import { describe, expect, it } from "vitest";
import { SPDX_LICENCE_URLS, softwareApplicationJsonLd } from "#lib/server/schema-org.js";

describe("softwareApplicationJsonLd (FR-261)", () => {
  it("emits valid SoftwareApplication JSON-LD with the page locale and all eight SPDX licence URLs", () => {
    const raw = softwareApplicationJsonLd("cy-001", "System Gweinyddu Cleifion");
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    expect(parsed["@context"]).toBe("https://schema.org");
    expect(parsed["@type"]).toBe("SoftwareApplication");
    expect(parsed.name).toBe("System Gweinyddu Cleifion");
    expect(parsed.applicationCategory).toBe("HealthApplication");
    expect(parsed.operatingSystem).toBe("Web, Linux, macOS, iOS, Android");
    expect(parsed.inLanguage).toBe("cy-001");
    expect(parsed.url).toBe("https://patient-administration-system.github.io");
    expect(parsed.codeRepository).toBe(
      "https://github.com/patient-administration-system/patient-administration-system",
    );
    expect(parsed.isAccessibleForFree).toBe(true);
    expect(parsed.license).toEqual(SPDX_LICENCE_URLS);
    expect(SPDX_LICENCE_URLS).toHaveLength(8);
  });

  it("escapes '<' so a name containing </script> cannot close the JSON-LD element", () => {
    const raw = softwareApplicationJsonLd("en-001", "PAS </script><script>alert(1)</script>");
    expect(raw).not.toContain("<");
    expect(raw).toContain("\\u003c/script>");
    const parsed = JSON.parse(raw) as { name: string };
    expect(parsed.name).toBe("PAS </script><script>alert(1)</script>");
  });
});
