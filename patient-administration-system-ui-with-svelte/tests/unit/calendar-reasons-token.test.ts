// @vitest-environment node
import { describe, expect, it } from "vitest";
import { calendarLabels } from "#lib/calendar-labels";
import { isReason, REASONS } from "#lib/reasons";
import { PasError } from "#lib/server/pas";
import { isLinkToken, LINK_PAGE_HEADERS, linkFailureStatus, linkStateFor } from "#lib/server/token-link";

describe("calendarLabels", () => {
  const t = (key: string, params?: Record<string, string | number>) =>
    params ? `${key}:${JSON.stringify(params)}` : key;

  it("formats views, weekdays, and period titles for valid locales", () => {
    const labels = calendarLabels(t, "en-GB");
    expect(labels.dayView).toBe("calendar.day");
    expect(labels.weekView).toBe("calendar.week");
    expect(labels.fourWeekView).toBe("calendar.fourWeeks");
    expect(labels.monthView).toBe("calendar.month");
    expect(labels.agendaView).toBe("calendar.agenda");
    expect(labels.previous("week")).toBe('calendar.previous:{"view":"calendar.week"}');
    expect(labels.next("month")).toBe('calendar.next:{"view":"calendar.month"}');
    expect(labels.weekday(0)).toBe("Sunday");
    expect(labels.weekdayAbbr(1)).toMatch(/Mon/);
    expect(labels.periodTitle("month", "2026-06-01", "2026-06-30", "2026-06-15")).toContain("2026");
    expect(labels.periodTitle("agenda", "2026-06-01", "2026-06-30", "2026-06-15")).toContain("2026");
    expect(labels.periodTitle("day", "2026-06-15", "2026-06-15", "2026-06-15")).toBe("2026-06-15");
    expect(labels.periodTitle("week", "2026-06-01", "2026-06-07", "2026-06-01")).toBe("2026-06-01 – 2026-06-07");
  });

  it("falls back safely when the locale is malformed", () => {
    const labels = calendarLabels(t, "not_a_valid_locale!!!");
    expect(labels.weekday(0)).toBe("Sunday");
    expect(labels.weekdayAbbr(0)).toMatch(/Sun/);
    expect(labels.periodTitle("month", "2026-06-01", "2026-06-30", "2026-06-15")).toBe("2026-06");
  });
});

describe("reasons", () => {
  it("accepts every declared barrier code and rejects non-strings or unknown values", () => {
    for (const r of REASONS) {
      expect(isReason(r)).toBe(true);
    }
    expect(isReason("unknown")).toBe(false);
    expect(isReason(null)).toBe(false);
    expect(isReason(123)).toBe(false);
  });
});

describe("token-link", () => {
  it("validates 64-char lowercase hex tokens only", () => {
    expect(isLinkToken("a".repeat(64))).toBe(true);
    expect(isLinkToken("A".repeat(64))).toBe(false);
    expect(isLinkToken("a".repeat(63))).toBe(false);
    expect(isLinkToken("z".repeat(64))).toBe(false);
  });

  it("maps PasError statuses to link faults and HTTP failure statuses", () => {
    expect(linkStateFor(new PasError(404, "missing"))).toBe("invalid");
    expect(linkStateFor(new PasError(409, "used"))).toBe("used");
    expect(linkStateFor(new PasError(400, "expired"))).toBe("expired");
    expect(linkStateFor(new PasError(500, "boom"))).toBe("unavailable");
    expect(linkStateFor(new Error("network"))).toBe("unavailable");

    expect(linkFailureStatus(new PasError(409, "used"))).toBe(409);
    expect(linkFailureStatus(new PasError(500, "boom"))).toBe(502);
    expect(linkFailureStatus(new Error("network"))).toBe(502);
    expect(LINK_PAGE_HEADERS["referrer-policy"]).toBe("same-origin");
    expect(LINK_PAGE_HEADERS["cache-control"]).toBe("no-store");
  });
});
