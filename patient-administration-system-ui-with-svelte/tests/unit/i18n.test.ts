// @vitest-environment node
// NFR-5: every locale has every key (no extras), the same placeholders, and is really translated.
import { describe, expect, it } from "vitest";
import { CATALOGUES } from "#lib/messages/index.js";
import { DEFAULT_LOCALE, LOCALES, isRtl, type Locale } from "#lib/locales.js";
import { hasMessage, interpolate, labelFor, toMessageFormat, translate } from "#lib/i18n.svelte.js";
import { ensureAllLocales } from "#lib/i18n.svelte.js";

// Only English is loaded at the start (the browser loads a page's language on demand); these read them all.
await ensureAllLocales();

const en = CATALOGUES[DEFAULT_LOCALE]!;
const placeholders = (s: string) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

// Strings that are legitimately identical to English in a language: product and technical names
// (WhatsApp, Apple Messages, SMS, CSV, Excel) in all of them, plus words that really are the same.
const PROPER = [
  "channel.whatsapp",
  "channel.apple_messages",
  "channel.sms",
  "calendar.exportCsv",
  "calendar.exportExcel",
];
const CY = [
  "condition.dementia",
  "condition.diabetes",
  "subtype.wales-primary-cancer-site.05",
  ...PROPER,
  "calendar.agenda",
  "tol.col.ward",
  "tol.scope.ward",
  "adjustment.braille",
];
// Normal is the Spanish word too.
const ES = [
  "work.priority.2",
  "condition.diabetes",
  "subtype.wales-primary-cancer-site.05",
  ...PROPER,
  "error.title",
  "calendar.agenda",
  "adjustment.braille",
];
const FR = [
  // Action is the French word too.
  "work.col.action",
  "subtype.generic-diabetes-type.type_1",
  "subtype.generic-diabetes-type.type_2",
  "condition.cancer",
  ...PROPER,
  "nav.patients",
  "col.date",
  "waitlist.service",
  "waitlist.patient",
  "patients.title",
  "patients.gridLabel",
  "admin.message",
  "calendar.agenda",
  "noshow.points",
  "waits.col.patient",
  "waits.col.service",
  "tol.col.service",
  "adjustment.braille",
];
// Canadian French says "Courriel" and "Texto".
const FR_CA = FR.filter((k) => k !== "channel.sms");
// Diabetes, Status, Target, Agenda, Normal and Braille are the Indonesian words too.
const ID = [
  "condition.diabetes",
  "col.status",
  "tol.col.status",
  "tol.col.target",
  "suspicions.col.target",
  "calendar.agenda",
  "work.priority.2",
  "adjustment.braille",
  ...PROPER,
];
// Braille is written the same in Swahili.
const SW = [...PROPER, "adjustment.braille"];
// Status, Normal, Diabetes, Cancer, Patient and Period are the Swedish words too.
const SV = [
  ...PROPER,
  "col.status",
  "tol.col.status",
  "work.priority.2",
  "condition.diabetes",
  "condition.cancer",
  "waitlist.patient",
  "waits.col.patient",
  "tol.window",
];
// Privacy, Routine, Week, Bed, Status, Normal, Diabetes, Braille, Agenda and Type 1/2 are the Dutch words too.
const NL = [
  ...PROPER,
  "col.status",
  "tol.col.status",
  "work.priority.2",
  "condition.diabetes",
  "adjustment.braille",
  "calendar.agenda",
  "app.privacy",
  "privacy.title",
  "priority.routine",
  "calendar.week",
  "ward.col.bed",
  "subtype.generic-diabetes-type.type_1",
  "subtype.generic-diabetes-type.type_2",
];
// Sarcoma is written the same in Vietnamese.
const VI = [...PROPER, "subtype.wales-primary-cancer-site.05"];
// Diabetes, Braille, Agenda, Sarcoma and Normal are Portuguese words too.
const PT = [
  ...PROPER,
  "condition.diabetes",
  "adjustment.braille",
  "calendar.agenda",
  "subtype.wales-primary-cancer-site.05",
  "work.priority.2",
];
// Status, Normal, Diabetes, Braille, Patient, Mine, Booking and Type 1/2 are the Danish words too.
const DA = [
  ...PROPER,
  "col.status",
  "tol.col.status",
  "work.priority.2",
  "condition.diabetes",
  "adjustment.braille",
  "waitlist.patient",
  "waits.col.patient",
  "work.view.mine",
  "work.queue.booking",
  "subtype.generic-diabetes-type.type_1",
  "subtype.generic-diabetes-type.type_2",
];
// Privacy, Home, Braille, Sarcoma and Agenda are Italian words too.
const IT = [
  ...PROPER,
  "app.privacy",
  "privacy.title",
  "nav.home",
  "home.title",
  "adjustment.braille",
  "subtype.wales-primary-cancer-site.05",
  "calendar.agenda",
];
const SAME_AS_ENGLISH: Partial<Record<Locale, string[]>> = {
  "bn-001": PROPER,
  "bn-bd": PROPER,
  "bn-in": PROPER,
  "cy-001": CY,
  "cy-ar": CY,
  "cy-gb": CY,
  "da-001": DA,
  "de-001": [
    // Normal is the German word too.
    "work.priority.2",
    "condition.diabetes",
    ...PROPER,
    "col.status",
    "col.name",
    "waitlist.patient",
    "priority.routine",
    "calendar.agenda",
    "waits.col.patient",
    "tol.col.status",
    "adjustment.braille",
  ],
  "de-at": [
    // Normal is the German word too.
    "work.priority.2",
    "condition.diabetes",
    ...PROPER,
    "col.status",
    "col.name",
    "waitlist.patient",
    "priority.routine",
    "calendar.agenda",
    "waits.col.patient",
    "tol.col.status",
    "adjustment.braille",
  ],
  "de-de": [
    // Normal is the German word too.
    "work.priority.2",
    "condition.diabetes",
    ...PROPER,
    "col.status",
    "col.name",
    "waitlist.patient",
    "priority.routine",
    "calendar.agenda",
    "waits.col.patient",
    "tol.col.status",
    "adjustment.braille",
  ],
  "es-001": ES,
  "es-es": ES,
  "es-mx": ES,
  "fr-001": FR,
  "fr-ca": FR_CA,
  "fr-fr": FR,
  "ar-001": PROPER,
  "ar-dz": PROPER,
  "ar-eg": PROPER,
  "hi-001": PROPER,
  "hi-in": PROPER,
  "hi-np": PROPER,
  "id-001": ID,
  "id-id": ID,
  "id-my": ID,
  "it-001": IT,
  "it-it": IT,
  "ja-001": PROPER,
  "ja-jp": PROPER,
  "ko-001": PROPER,
  "ko-kr": PROPER,
  "nl-001": NL,
  "nl-nl": NL,
  "pt-001": PT,
  "pt-br": PT,
  "pt-pt": PT,
  "ru-001": PROPER,
  "ru-by": PROPER,
  "ru-ru": PROPER,
  "sv-001": SV,
  "sv-se": SV,
  "sw-001": SW,
  "sw-tz": SW,
  "ur-001": PROPER,
  "vi-001": VI,
  "vi-vn": VI,
  "zh-001": PROPER,
  "zh-cn": PROPER,
  "zh-tw": PROPER,
};

describe("catalogues (NFR-5)", () => {
  it("every supported locale has a catalogue", () => {
    for (const l of LOCALES) expect(CATALOGUES[l], `${l} has no catalogue`).toBeDefined();
  });

  for (const locale of LOCALES.filter((l) => l !== DEFAULT_LOCALE)) {
    describe(locale, () => {
      const c = CATALOGUES[locale] ?? {};
      it("has every English key and no extra", () => {
        expect(Object.keys(c).sort()).toEqual(Object.keys(en).sort());
      });
      it("keeps every placeholder", () => {
        for (const k of Object.keys(en))
          expect(placeholders(c[k] ?? ""), `${locale} ${k}`).toEqual(placeholders(en[k]!));
      });
      it("has no empty string", () => {
        for (const k of Object.keys(en)) expect((c[k] ?? "").trim().length, `${locale} ${k}`).toBeGreaterThan(0);
      });
      // en-gb and en-us are regional variants of English: they equal it except for spelling.
      it.skipIf(locale.startsWith("en-"))("is translated: only allow-listed strings equal English", () => {
        const same = Object.keys(en).filter((k) => c[k] === en[k]);
        expect(
          same.filter((k) => !(SAME_AS_ENGLISH[locale] ?? []).includes(k)),
          `${locale} untranslated`,
        ).toEqual([]);
      });
    });
  }
});

describe("translate", () => {
  // MessageFormat 2 wraps an inserted value in Unicode bidi isolates, so a service name written in
  // one direction cannot scramble a sentence written in the other (important for Arabic).
  const plain = (s: string) => s.replace(/[\u2066-\u2069]/g, "");
  it("formats placeholders with MessageFormat 2", () => {
    expect(plain(translate("waitlist.nobody", "en-001", { service: "ENT" }))).toBe("Nobody is waiting for ENT.");
    expect(plain(translate("waitlist.nobody", "cy-001", { service: "ENT" }))).toBe("Does neb yn aros am ENT.");
  });
  it("isolates inserted values for bidirectional safety", () => {
    expect(translate("waitlist.nobody", "ar-001", { service: "ENT" })).toContain("\u2068ENT\u2069");
  });
  it("falls back to English for a key the locale lacks, then to the key", () => {
    expect(translate("no.such.key", "cy-001")).toBe("no.such.key");
  });
  it("keeps braces and backslashes in catalogue text literal", () => {
    expect(toMessageFormat("a {b} c")).toBe("{{a {$b} c}}");
    expect(toMessageFormat("{{ x }} \\")).toBe("{{\\{\\{ x \\}\\} \\\\}}");
  });
  it("interpolates plainly, leaving an unknown placeholder as written", () => {
    expect(interpolate("hi {name} {other}", { name: "Ada" })).toBe("hi Ada {other}");
  });
});

describe("labels for configured codes (WPAS-8)", () => {
  it("uses the catalogue when it has the code, then the configured name, then the code", () => {
    expect(hasMessage("condition.cancer")).toBe(true);
    expect(labelFor("condition.cancer", "Ignored", "cancer")).toBe("Cancer");
    expect(hasMessage("condition.gout")).toBe(false);
    expect(labelFor("condition.gout", "Gout", "gout")).toBe("Gout");
    expect(labelFor("condition.gout", null, "gout")).toBe("gout");
  });
  it("names every subtype of the built-in profiles' lists", () => {
    for (const code of ["01", "04", "14", "98"])
      expect(hasMessage(`subtype.wales-primary-cancer-site.${code}`)).toBe(true);
    for (const code of ["type_1", "gestational"])
      expect(hasMessage(`subtype.generic-diabetes-type.${code}`)).toBe(true);
    for (const code of ["alzheimers", "lewy_bodies"])
      expect(hasMessage(`subtype.generic-dementia-type.${code}`)).toBe(true);
  });
});

describe("direction", () => {
  it("Arabic and Urdu are right-to-left and nothing else is", () => {
    expect(isRtl("ar-001")).toBe(true);
    expect(isRtl("cy-001")).toBe(false);
    expect(LOCALES.filter(isRtl)).toEqual(["ar-001", "ar-dz", "ar-eg", "ur-001"]);
  });
});

/** The other form of address of each language, which its catalogue does not use (governance/translation-review.md). */
const OTHER_FORM: Record<string, RegExp> = {
  // "dem" and "deres" are "them" and "their"; with a capital they are the formal "you".
  da: /(^|[^\p{L}])(Dem|Deres)(?!\p{L})/u,
  de: word("du|dein|deine|dir|dich"),
  es: word("tú|tu|tus|ti"),
  fr: word("tu|ton|tes|toi"),
  id: word("kamu|kau"),
  it: word("tu|tuo|tua|tuoi|tue"),
  nl: word("je|jij|jouw"),
  pt: word("você|vocês"),
  ru: word("ты|тебя|тебе|твой|твоя|твои"),
  sv: word("ni|er|ert|era"),
  vi: word("bạn"),
  zh: /你/u,
};
function word(forms: string): RegExp {
  return new RegExp(`(^|[^\\p{L}])(${forms})(?!\\p{L})`, "iu");
}

it("speaks to people in one form in each language (FND-114)", () => {
  const mixed: string[] = [];
  for (const locale of LOCALES) {
    const other = OTHER_FORM[locale.split("-")[0]!];
    if (!other) continue;
    for (const [key, text] of Object.entries(CATALOGUES[locale]!)) {
      if (other.test(text)) mixed.push(`${locale} ${key}: ${text}`);
    }
  }
  expect(mixed).toEqual([]);
});
