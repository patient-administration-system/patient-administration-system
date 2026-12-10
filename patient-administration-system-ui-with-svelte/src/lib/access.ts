// Who may see what. Pure, so it is unit-tested; the server guards and the
// navigation both read it. Roles come from the Keycloak realm (pas-realm.json).

export type Role = "patient" | "staff" | "admin" | "aggregates-only";

/**
 * The aggregates-only role (FR-244): for auditing, reporting, regulatory and government compliance, and
 * jurisdictional legal requirements. It sees the anonymous, suppressed figures and nothing else, and it
 * outranks every other role the same account holds, as it does in the API.
 */
export const AGGREGATES_ONLY = "aggregates-only";

export interface Principal {
  roles: string[];
  personId?: string;
}

export const isAggregatesOnly = (p: Principal | null | undefined): boolean => !!p && p.roles.includes(AGGREGATES_ONLY);

export const isStaff = (p: Principal | null | undefined): boolean =>
  !!p && !isAggregatesOnly(p) && (p.roles.includes("staff") || p.roles.includes("admin"));

export const isAdmin = (p: Principal | null | undefined): boolean =>
  !!p && !isAggregatesOnly(p) && p.roles.includes("admin");

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const isUuid = (s: string | undefined | null): s is string => !!s && UUID.test(s);

/**
 * The person id a patient may read. A patient reads only their own record, and
 * only when the identity provider asserted a well-formed `person_id`. Staff are
 * not "a patient" here: they use the staff routes instead.
 */
export function patientScope(p: Principal | null | undefined): string | null {
  if (!p || isAggregatesOnly(p) || !p.roles.includes("patient")) return null;
  return isUuid(p.personId) ? p.personId : null;
}

export interface NavItem {
  href: string;
  /** Catalogue key of the link text (translated where it is shown). */
  key: string;
}

/** Navigation for a principal. A presentation choice; every route also enforces its own guard. */
export function navFor(p: Principal | null | undefined): NavItem[] {
  if (isAggregatesOnly(p)) return [{ href: "/inspector", key: "nav.inspector" }];
  if (isStaff(p)) {
    const items: NavItem[] = [
      { href: "/home", key: "nav.home" },
      { href: "/work", key: "nav.work" },
      { href: "/appointments", key: "nav.appointments" },
      { href: "/waitlist", key: "nav.waitlist" },
      { href: "/schedule", key: "nav.schedule" },
      { href: "/patients", key: "nav.patients" },
      { href: "/history", key: "nav.history" },
      { href: "/waits", key: "nav.waits" },
      { href: "/tolerances", key: "nav.tolerances" },
      { href: "/suspicions", key: "nav.suspicions" },
      { href: "/wards", key: "nav.wards" },
    ];
    if (isAdmin(p)) items.push({ href: "/admin/reminders", key: "nav.reminders" });
    return items;
  }
  if (p && p.roles.includes("patient"))
    return [
      { href: "/my/appointments", key: "nav.myAppointments" },
      { href: "/my/messages", key: "nav.myMessages" },
    ];
  return [];
}
