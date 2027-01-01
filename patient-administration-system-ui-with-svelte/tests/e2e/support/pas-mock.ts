// A tiny stand-in for the PAS REST API (port MOCK_PORT, default 4181). It records every request path
// at /__requests so a test can prove which patient id the BFF asked for.
import crypto from "node:crypto";
import http from "node:http";
import type { components } from "../../../src/lib/server/api-types.ts";

// Every payload below is typed with the schemas generated from spec/openapi.json, so a field the API adds,
// renames or drops fails `pnpm run check` here instead of passing against a mock that no longer matches.
type S = components["schemas"];

// Another project on the same machine may hold 4181; run with MOCK_PORT=4191 (or any free port).
const MOCK_PORT = Number(process.env.MOCK_PORT ?? 4181);
const PATIENT = "00000000-0000-0000-0000-000000000000";
const requests: string[] = [];
// The `X-Request-Id` each API call carried, with its path (AXA-6 for the UI).
const requestIds: { path: string; id: string | null }[] = [];
// Who each request claimed to act for, and whether its token was genuine (see `verify`).
const actors: { path: string; actor: unknown; role: unknown; sub: unknown; service: boolean }[] = [];
// Reply links (CAP-13): any 64-hex token is a fresh, open link until it is acted on once. `0`s is unknown and
// `e`s is expired. Every action that really changes something is recorded at /__acts.
const links = new Map<string, string | undefined>();
const offers = new Map<string, string | undefined>();
const DEFAULT_TEMPLATE: S["LetterTemplate"] = {
  id: "22222222-2222-2222-2222-222222222222",
  name: "appointment_reminder",
  subject: "Appointment reminder",
  body_tera: "Hello {{ patient.name.given }}",
  required_variables: [],
  channels: ["whatsapp", "sms"],
  active: true,
  locale: "en-001",
  created_at: "2026-10-01T00:00:00Z",
  updated_at: "2026-10-01T00:00:00Z",
};
/** FR-248: whether outgoing messages are paused (null: not paused). */
let messagingPause: { paused: true; paused_at: string; paused_by: string; reason: string } | null = null;
let template: S["LetterTemplate"] = { ...DEFAULT_TEMPLATE };
let proofing = true;
let emptyAppointments = false;
const acts: { token: string; action: string }[] = [];
// The work queue (TSC-1): an overdue call already the signed-in person's, and two open items nobody has. The
// person's subject is Keycloak's, unknown until the first call, so the overdue call is given to the first caller.
const FIRST_CALLER = "first-caller";
type MockWork = Pick<S["WorkItem"], "id" | "kind" | "queue" | "priority" | "due_at" | "status" | "owner">;
// Saved views of the work queue (TSC-7). The one made by "Team lead" is shared with staff. As in the
// API, a person sees a view shared with one of the roles the UI names in `X-On-Behalf-Of-Roles` (FND-185), so they
// can use a view they did not make but not change it.
const workViews: S["WorkView"][] = [
  {
    id: "ffffffff-0000-4000-8000-000000000001",
    name: "Booking team: overdue",
    created_by: "Team lead",
    queue: "booking",
    owner: null,
    priority: null,
    overdue: true,
    kind: null,
    shared_with_role: "staff",
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
  },
];
const work: MockWork[] = [
  {
    id: "eeeeeeee-0000-4000-8000-000000000001",
    kind: "call",
    queue: "booking",
    priority: 2,
    due_at: new Date(Date.now() - 3600_000).toISOString(),
    status: "claimed",
    owner: FIRST_CALLER,
  },
  {
    id: "eeeeeeee-0000-4000-8000-000000000002",
    kind: "follow_up",
    queue: "booking",
    priority: 2,
    due_at: new Date(Date.now() + 86_400_000).toISOString(),
    status: "open",
    owner: null,
  },
  {
    id: "eeeeeeee-0000-4000-8000-000000000003",
    kind: "tolerance_alert",
    queue: "operations",
    priority: 1,
    due_at: new Date(Date.now() + 3 * 86_400_000).toISOString(),
    status: "open",
    owner: null,
  },
];
const acked = new Set<string>();
const ISSUER_URL = process.env.ISSUER_URL ?? null;
const ISSUER = "authentication-service";
const AUDIENCE = "patient-administration-system";

// Verifies a PASETO v4.public token the way the real API does (Ed25519 over the pre-authentication
// encoding), against the keys the real issuer serves. Returns the claims, or null for any defect.
let keyCache: { at: number; keys: Record<string, string> } = { at: 0, keys: {} };
async function keys() {
  if (Date.now() - keyCache.at < 2000) return keyCache.keys;
  const doc = await (await fetch(`${ISSUER_URL}/keys.json`)).json();
  keyCache = {
    at: Date.now(),
    keys: Object.fromEntries((doc.keys as { kid: string; x: string }[]).map((k) => [k.kid, k.x])),
  };
  return keyCache.keys;
}
const le64 = (n: number) => {
  const b = Buffer.alloc(8);
  b.writeBigUInt64LE(BigInt(n));
  return b;
};
const pae = (...parts: Buffer[]) => Buffer.concat([le64(parts.length), ...parts.flatMap((p) => [le64(p.length), p])]);
async function verify(header: string | undefined) {
  try {
    const token = (header ?? "").replace(/^Bearer /i, "").trim();
    const [version, purpose, body, footer] = token.split(".");
    if (version !== "v4" || purpose !== "public" || !body || !footer) return null;
    const kid = JSON.parse(Buffer.from(footer, "base64url").toString()).kid;
    const x = (await keys())[kid];
    if (!x) return null;
    const raw = Buffer.from(body, "base64url");
    const msg = raw.subarray(0, raw.length - 64);
    const sig = raw.subarray(raw.length - 64);
    const spki = Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(x, "base64url")]);
    const pub = crypto.createPublicKey({ key: spki, format: "der", type: "spki" });
    const ok = crypto.verify(
      null,
      pae(Buffer.from("v4.public."), msg, Buffer.from(footer, "base64url"), Buffer.alloc(0)),
      pub,
      sig,
    );
    if (!ok) return null;
    const claims = JSON.parse(msg.toString());
    if (claims.iss !== ISSUER || claims.aud !== AUDIENCE || claims.exp <= Date.now() / 1000) return null;
    return claims;
  } catch {
    return null;
  }
}
let chaos = "off";
let chaosState = 1;
const envelope = <T>(data: T) => JSON.stringify({ success: true, data });
// What a list says about itself. `/__cut?on=true` makes the paged lists say they were cut (NFR-23), and point
// to a next page with the cursor `page-2`. Asked for with a cursor, a list answers its last page, and records
// the cursor in `/__acts`; the cursor `stale-cursor` is refused with a 422, as the API refuses one it did not sign.
let cut = false;
const pagesSeen: string[] = [];
const paged = <T>(data: T, url?: URL) => {
  const cursor = url?.searchParams.get("cursor") ?? null;
  if (cursor && url) pagesSeen.push(`${url.pathname}?${url.searchParams.toString()}`);
  const truncated = cut && !cursor;
  const next =
    truncated && url
      ? `${url.pathname}?${url.searchParams.toString()}${url.search ? "&" : ""}cursor=page-2`
      : undefined;
  return JSON.stringify({ success: true, data, meta: { limit: 7, returned: 7, truncated, ...(next ? { next } : {}) } });
};
const STAMP = "2026-10-01T00:00:00Z";
const appointment = (
  a: Pick<S["Appointment"], "id" | "start_datetime" | "end_datetime"> & { reason: string | null } & Partial<
      Pick<S["Appointment"], "status">
    >,
): S["Appointment"] => ({ person_id: PATIENT, status: "booked", created_at: STAMP, updated_at: STAMP, ...a });
const linkOutcome = (status: S["LinkStatus"], extra: Partial<S["LinkOutcome"]> = {}): S["LinkOutcome"] => ({
  status,
  language: "en",
  message: "",
  time_zone: "Europe/London",
  ...extra,
});
// The fields of a request body this mock reads: link actions and the template editor's save.
type RequestBody = { confirmed?: boolean; barrier_code?: string; slot_id?: string; reason?: string } & Partial<
  Pick<S["LetterTemplate"], "subject" | "body_tera" | "channels" | "active">
>;
const readBody = (req: http.IncomingMessage) =>
  new Promise<RequestBody>((resolve) => {
    let b = "";
    req.on("data", (c) => (b += c));
    req.on("end", () => resolve(b ? JSON.parse(b) : {}));
  });

export const mockApi = http
  .createServer(async (req, res) => {
    const url = new URL(req.url ?? "/", "http://x");
    res.setHeader("content-type", "application/json");
    if (url.pathname === "/__health") return res.end("{}");
    if (url.pathname === "/__requests") return res.end(JSON.stringify(requests));
    if (url.pathname === "/__request-ids") return res.end(JSON.stringify(requestIds.slice(-50)));
    if (url.pathname === "/__actors") return res.end(JSON.stringify(actors));
    if (url.pathname === "/__templates/reset") {
      // `?channels=print,sms` stores the template with those channels, in that order.
      const channels = url.searchParams.get("channels")?.split(",") as S["LetterTemplate"]["channels"] | undefined;
      template = { ...DEFAULT_TEMPLATE, ...(channels ? { channels } : {}) };
      return res.end("{}");
    }
    if (url.pathname === "/__proofing") {
      proofing = url.searchParams.get("on") !== "false";
      return res.end(JSON.stringify({ proofing }));
    }
    if (url.pathname === "/__acts") return res.end(JSON.stringify(acts));
    if (url.pathname === "/__cut") {
      cut = url.searchParams.get("on") === "true";
      if (!cut) pagesSeen.length = 0;
      return res.end(JSON.stringify({ cut }));
    }
    if (url.pathname === "/__empty-appointments") {
      emptyAppointments = url.searchParams.get("on") === "true";
      return res.end(JSON.stringify({ emptyAppointments }));
    }
    if (url.pathname === "/__pages") return res.end(JSON.stringify(pagesSeen));
    if (url.searchParams.get("cursor") === "stale-cursor") {
      res.statusCode = 422;
      res.setHeader("content-type", "application/problem+json");
      return res.end(
        JSON.stringify({
          type: "about:blank",
          status: 422,
          code: "unprocessable_entity",
          detail: "cursor is not valid for this list",
        }),
      );
    }
    // Chaos: make the API misbehave on purpose (see tests/e2e/chaos.spec.ts). `random` picks a fault per request
    // from a seeded generator, so a failing run can be repeated with the same seed.
    if (url.pathname === "/__chaos") {
      chaos = url.searchParams.get("mode") ?? "off";
      chaosState = Number(url.searchParams.get("seed") ?? 1) || 1;
      return res.end(JSON.stringify({ chaos }));
    }
    requests.push(url.pathname + url.search);
    const rid = req.headers["x-request-id"];
    requestIds.push({ path: url.pathname, id: typeof rid === "string" ? rid : null });
    if (chaos !== "off" && url.pathname.startsWith("/api/")) {
      const modes = ["500", "garbage", "html", "empty", "wrongshape", "null", "off"];
      let mode = chaos;
      if (chaos === "random") {
        chaosState ^= chaosState << 13;
        chaosState ^= chaosState >>> 17;
        chaosState ^= chaosState << 5;
        mode = modes[Math.abs(chaosState) % modes.length] ?? "off";
      }
      const leak = "panicked at src/db/repositories/appointment.rs:212 password=hunter2 SqlxError(PgDatabaseError)";
      if (mode === "500") {
        res.statusCode = 500;
        return res.end(JSON.stringify({ type: "about:blank", code: "internal", detail: leak }));
      }
      if (mode === "garbage") return res.end("not json {{ " + leak);
      if (mode === "html") {
        res.setHeader("content-type", "text/html");
        return res.end("<html><body>502 Bad Gateway " + leak + "</body></html>");
      }
      if (mode === "empty") return res.end("");
      if (mode === "wrongshape") return res.end(JSON.stringify({ success: true, data: "surprise", leak }));
      if (mode === "null") return res.end(JSON.stringify({ success: true, data: null }));
    }
    if (ISSUER_URL) {
      const claims = await verify(req.headers.authorization);
      const isService = claims?.attrs?.svc?.includes("true") ?? false;
      actors.push({
        path: url.pathname,
        actor: req.headers["x-on-behalf-of"] ?? null,
        role: req.headers["x-on-behalf-of-role"] ?? null,
        sub: claims?.sub ?? null,
        service: isService,
      });
      if (!claims) {
        res.statusCode = 401;
        return res.end(
          JSON.stringify({ type: "about:blank", code: "unauthorized", detail: "invalid or expired token" }),
        );
      }
    }
    // PILOT-8: backfill offers. A token starting "eeee" is expired, "9999" lost the slot when accepted.
    const offer = /^\/api\/offer-links\/([^/]+)(?:\/([a-z]+))?$/.exec(url.pathname);
    if (offer) {
      const [, token = "", action] = offer;
      if (!/^[0-9a-f]{64}$/.test(token) || /^0+$/.test(token)) {
        res.statusCode = 404;
        return res.end(JSON.stringify({ type: "about:blank", code: "not_found", detail: "this link is not valid" }));
      }
      const state: S["OfferState"] = offers.get(token) ? "used" : token.startsWith("eeee") ? "expired" : "open";
      if (req.method === "GET") {
        return res.end(
          envelope<S["OfferInfo"]>({
            state,
            starts_at: state === "open" ? "2026-11-05T14:00:00Z" : null,
            time_zone: "Europe/London",
            expires_at: null,
            actions: state === "open" ? ["accept", "decline"] : [],
          }),
        );
      }
      if (state === "used") {
        res.statusCode = 409;
        return res.end(
          JSON.stringify({
            type: "about:blank",
            code: "conflict",
            detail: "this offer has already been answered",
          }),
        );
      }
      if (state === "expired") {
        res.statusCode = 400;
        return res.end(JSON.stringify({ type: "about:blank", code: "validation", detail: "this offer has expired" }));
      }
      offers.set(token, action);
      acts.push({ token, action: `offer-${action}` });
      if (action === "accept" && token.startsWith("9999"))
        return res.end(envelope<S["OfferOutcome"]>({ status: "gone", starts_at: null, time_zone: "Europe/London" }));
      return res.end(
        envelope<S["OfferOutcome"]>(
          action === "accept"
            ? { status: "accepted", starts_at: "2026-11-05T14:00:00Z", time_zone: "Europe/London" }
            : { status: "declined", starts_at: null, time_zone: "Europe/London" },
        ),
      );
    }
    // DTAC-9: has staff proofed this account as this patient? On unless a test turns it off.
    const proof = /^\/api\/identity-proofings\/([^/]+)\/check$/.exec(url.pathname);
    if (proof) return res.end(envelope<S["Proofed"]>({ proofed: proofing }));
    const link = /^\/api\/reply-links\/([^/]+)(?:\/([a-z]+))?$/.exec(url.pathname);
    if (link) {
      const [, token = "", action = ""] = link;
      const unknown = !/^[0-9a-f]{64}$/.test(token) || /^0+$/.test(token);
      if (unknown) {
        res.statusCode = 404;
        return res.end(JSON.stringify({ type: "about:blank", code: "not_found", detail: "this link is not valid" }));
      }
      const expired = /^e+$/.test(token);
      const state: S["LinkState"] = links.get(token) ? "used" : expired ? "expired" : "open";
      const startsAt = "2026-11-03T09:30:00Z";
      if (req.method === "GET") {
        return res.end(
          envelope<S["LinkInfo"]>({
            state,
            language: "en",
            when: "Tue 3 Nov 09:30",
            starts_at: startsAt,
            time_zone: "Europe/London",
            actions: state === "open" ? ["confirm", "cancel", "reschedule", "help"] : [],
          }),
        );
      }
      const body = await readBody(req);
      const send = (code: number, error: string, message: string) => {
        res.statusCode = code;
        return res.end(JSON.stringify({ type: "about:blank", status: code, code: error, detail: message }));
      };
      if (state === "used") return send(409, "conflict", "this link has already been used");
      if (state === "expired") return send(400, "validation", "this link has expired");
      if (action === "help") return res.end(envelope(linkOutcome("help")));
      if (action === "cancel" && !body.confirmed) return res.end(envelope(linkOutcome("needs_confirmation")));
      // CAP-5: a token starting "aaaa" has two real times to offer; Reschedule only lists them, and the
      // link is used up by choosing one. A token starting "bbbb" lets the choice fail as if the slot had just gone.
      const offered = token.startsWith("aaaa") || token.startsWith("bbbb");
      if (action === "reschedule" && offered) {
        acts.push({ token, action: "reschedule-offered" });
        return res.end(
          envelope(
            linkOutcome("rebook_options", {
              options: [
                {
                  slot_id: "11111111-1111-4111-8111-111111111111",
                  starts_at: "2026-11-10T14:00:00Z",
                  when: "Tue 10 Nov 14:00",
                },
                {
                  slot_id: "22222222-2222-4222-8222-222222222222",
                  starts_at: "2026-11-11T09:00:00Z",
                  when: "Wed 11 Nov 09:00",
                },
              ],
            }),
          ),
        );
      }
      if (action === "rebook") {
        if (token.startsWith("bbbb")) return send(409, "conflict", "slot 1 is no longer free");
        links.set(token, "rebook");
        acts.push({ token, action: `rebook:${body.slot_id}` });
        return res.end(envelope(linkOutcome("rebooked", { starts_at: "2026-11-10T14:00:00Z" })));
      }
      // CAP-7: a token starting "dddd" is on an urgent pathway, so a confirmed cancel is held for a phone call.
      if (action === "cancel" && body.confirmed && token.startsWith("dddd")) {
        links.set(token, action);
        acts.push({ token, action: "cancel-held" });
        return res.end(envelope(linkOutcome("held_for_call")));
      }
      links.set(token, action);
      acts.push({ token, action: action === "cancel" && body.barrier_code ? `cancel:${body.barrier_code}` : action });
      const status = ({ confirm: "confirmed", cancel: "cancelled", reschedule: "reschedule_requested" } as const)[
        action as "confirm" | "cancel" | "reschedule"
      ];
      // CAS-2: a reason given when cancelling is answered with help that fits it.
      const signpost =
        action === "cancel" && body.barrier_code
          ? `Help for ${body.barrier_code}. Cancelling will not affect your care.`
          : undefined;
      return res.end(envelope(linkOutcome(status, signpost ? { signpost } : {})));
    }
    if (url.pathname === `/api/patients/${PATIENT}/appointments`) {
      // PA-14: the visits to come on their own; the history a page at a time, with a second, older page.
      if (url.searchParams.get("when") === "upcoming") {
        return res.end(
          envelope([
            appointment({
              id: "11111111-1111-1111-1111-111111111115",
              start_datetime: "2030-01-15T10:00:00Z",
              end_datetime: "2030-01-15T10:30:00Z",
              reason: "Eye clinic",
            }),
          ]),
        );
      }
      if (url.searchParams.get("cursor") === "older-1") {
        return res.end(
          JSON.stringify({
            success: true,
            data: [
              appointment({
                id: "11111111-1111-1111-1111-111111111116",
                start_datetime: "2026-09-01T09:00:00Z",
                end_datetime: "2026-09-01T09:30:00Z",
                reason: "Hip review",
              }),
            ],
            meta: { limit: 1, returned: 1, truncated: false },
          }),
        );
      }
      return res.end(
        JSON.stringify({
          success: true,
          data: [
            appointment({
              id: "11111111-1111-1111-1111-111111111111",
              start_datetime: "2026-11-03T09:30:00Z",
              end_datetime: "2026-11-03T10:00:00Z",
              reason: "Knee review",
            }),
          ],
          meta: {
            limit: 1,
            returned: 1,
            truncated: true,
            next: `/api/patients/${PATIENT}/appointments?when=past&cursor=older-1`,
          },
        }),
      );
    }
    if (url.pathname === `/api/patients/${PATIENT}/letters`) {
      return res.end(
        envelope<S["GeneratedLetter"][]>(
          url.searchParams.get("channel") === "portal"
            ? [
                {
                  id: "33333333-3333-3333-3333-333333333333",
                  template_id: DEFAULT_TEMPLATE.id,
                  person_id: PATIENT,
                  channel: "portal",
                  status: "sent",
                  rendered_subject: "Your appointment letter",
                  rendered_body: "Dewch â'ch rhestr o feddyginiaethau.\n\nDiolch.",
                  locale: "cy",
                  // Half past midnight on the 16th by the clinic's clock (FND-39).
                  created_at: "2026-07-15T23:30:00Z",
                  updated_at: "2026-07-15T23:30:00Z",
                },
              ]
            : [],
        ),
      );
    }
    // CAP-12: the no-show support flag, for the first appointment only. `?off` is not needed: the mock is "on".
    if (url.pathname === "/api/noshow/for-appointments") {
      const wanted = (url.searchParams.get("ids") ?? "").split(",");
      const items: S["Shown"][] = wanted.includes("44444444-4444-4444-4444-444444444444")
        ? [
            {
              appointment_id: "44444444-4444-4444-4444-444444444444",
              band: "high",
              sample_size: 4,
              model_version: "mock",
              computed_at: STAMP,
              factors: [{ name: "past_visits" }, { name: "lead_time" }],
            },
          ]
        : [];
      return res.end(envelope<S["ShownAssessments"]>({ active: true, items }));
    }
    // NEW-6: reasonable adjustments, for the first appointment's patient only.
    if (url.pathname === "/api/reasonable-adjustments/for-appointments") {
      const wanted = (url.searchParams.get("ids") ?? "").split(",");
      return res.end(
        envelope<S["AppointmentAdjustments"][]>(
          wanted.includes("44444444-4444-4444-4444-444444444444")
            ? [
                {
                  appointment_id: "44444444-4444-4444-4444-444444444444",
                  adjustments: [
                    { code: "large_print", category: "communication", display: "Large print" },
                    { code: "step_free", category: "physical_access", display: "Step-free access" },
                  ],
                },
              ]
            : [],
        ),
      );
    }
    if (url.pathname === "/api/appointments") {
      if (emptyAppointments) return res.end(envelope([]));
      // Appointments in the coming days, so the calendar and the schedule chart have content: two booked, and one
      // cancelled and one missed, which the pages must say in words (FND-36).
      const at = (days: number, hour: number) => {
        const d = new Date(Date.now() + days * 86_400_000);
        d.setUTCHours(hour, 0, 0, 0);
        return d.toISOString();
      };
      return res.end(
        envelope([
          appointment({
            id: "44444444-4444-4444-4444-444444444444",
            start_datetime: at(1, 9),
            end_datetime: at(1, 10),
            reason: "Knee review",
          }),
          appointment({
            id: "55555555-5555-5555-5555-555555555555",
            start_datetime: at(3, 14),
            end_datetime: at(3, 15),
            reason: null,
          }),
          appointment({
            id: "66666666-6666-4666-8666-666666666601",
            start_datetime: at(3, 16),
            end_datetime: at(3, 17),
            reason: "Hip review",
            status: "cancelled",
          }),
          appointment({
            id: "66666666-6666-4666-8666-666666666602",
            start_datetime: at(3, 17),
            end_datetime: at(3, 18),
            reason: "Eye test",
            status: "no_show",
          }),
        ]),
      );
    }
    // CAP-6 and CAP-8 staff views.
    const at = (days: number, hour: number) => {
      const d = new Date(Date.now() + days * 86_400_000);
      d.setUTCHours(hour, 0, 0, 0);
      return d.toISOString();
    };
    if (url.pathname === `/api/appointments/44444444-4444-4444-4444-444444444444/history`) {
      return res.end(
        envelope<S["HistoryRow"][]>([
          { at: at(-2, 9), kind: "audit", action: "book", by: "clerk", reason_code: null, context: null },
          {
            at: at(-1, 9),
            kind: "message",
            action: "message_sent",
            by: null,
            reason_code: "reminder_ladder:second",
            context: null,
          },
          {
            at: at(-1, 10),
            kind: "reply",
            action: "reply_cancel_rejected",
            by: null,
            reason_code: "held_for_staff",
            context: null,
          },
        ]),
      );
    }
    if (url.pathname === `/api/patients/${PATIENT}/contact-log`) {
      return res.end(
        paged<S["HistoryRow"][]>(
          [
            {
              at: at(-1, 9),
              kind: "text",
              action: "text_needs_staff",
              by: null,
              reason_code: "reschedule",
              context: null,
            },
            {
              at: at(-2, 9),
              kind: "message",
              action: "message_sent",
              by: null,
              reason_code: "reminder",
              context: null,
            },
          ],
          url,
        ),
      );
    }
    // The privacy-safe analytics feed (CAP-11), as the aggregates-only page reads it (FR-244): one group shown and
    // the others withheld, for whatever splits were asked.
    if (url.pathname === "/api/analytics/appointment-outcomes" || url.pathname === "/api/analytics/refill-rates") {
      const by = (url.searchParams.get("group_by") ?? "").split(",").filter(Boolean);
      const SAMPLE: Record<string, string[]> = {
        // The groups `src/analytics/dims.rs` makes.
        outcome: ["fulfilled", "no_show", "cancelled"],
        notice: ["early_release", "late_release", "silent_miss"],
        notice_band: ["0_days", "3_6_days", "7_plus_days"],
        release_class: ["early_release", "late_release", "silent_miss"],
        time_of_day: ["morning", "afternoon", "evening"],
        language: ["en", "cy", "unknown"],
        age_band: ["16-24", "65-74", "unknown"],
        deprivation_quintile: ["1", "5", "unknown"],
        specialty: ["cardiology", "dermatology", "oncology"],
      };
      const dims = (i: number): [string, string][] => by.map((d) => [d, SAMPLE[d]?.[i] ?? `${d}_${i + 1}`]);
      const from = url.searchParams.get("from") ?? "2026-11-10T00:00:00Z";
      const to = url.searchParams.get("to") ?? "2026-12-10T00:00:00Z";
      if (url.pathname.endsWith("appointment-outcomes")) {
        // A short window holds one small group and nothing else: its total is withheld with it (FR-90).
        const small = Date.parse(to) - Date.parse(from) <= 7 * 86_400_000;
        const report: S["ApiResponse_analytics.Report"] = {
          success: true,
          data: {
            group_by: by,
            from,
            to,
            k: 10,
            total: small ? null : 1234,
            suppressed_cells: small ? 1 : 2,
            cells: small
              ? [{ dims: dims(0), count: null, suppressed: true }]
              : [
                  { dims: dims(0), count: 1100, suppressed: false },
                  { dims: dims(1), count: null, suppressed: true },
                  { dims: dims(2), count: null, suppressed: true },
                ],
          },
        };
        return res.end(JSON.stringify(report));
      }
      const report: S["ApiResponse_analytics.RefillReport"] = {
        success: true,
        data: {
          group_by: by,
          from,
          to,
          k: 10,
          total_resolved: 300,
          overall_refill_rate: 0.6,
          suppressed_cells: 2,
          cells: [
            {
              dims: dims(0),
              resolved: 200,
              refilled: 150,
              refill_rate: 0.75,
              early_release_share: 0.25,
              suppressed: false,
            },
            {
              dims: dims(1),
              resolved: null,
              refilled: null,
              refill_rate: null,
              early_release_share: null,
              suppressed: true,
            },
            {
              dims: dims(2),
              resolved: null,
              refilled: null,
              refill_rate: null,
              early_release_share: null,
              suppressed: true,
            },
          ],
        },
      };
      return res.end(JSON.stringify(report));
    }
    if (url.pathname === "/api/tolerances/status") {
      const reading = (
        metric: string,
        kind: string,
        unit: string,
        direction: S["Direction"],
        target: number,
        tolerance: number,
        escalate_beyond: number,
        value: number | null,
        rag: S["Rag"],
        sample: number,
      ): S["Reading"] => ({
        scope_kind: "all",
        scope_key: "",
        metric,
        kind,
        label: metric,
        unit,
        direction,
        target,
        tolerance,
        escalate_beyond,
        value,
        adverse_drift: value === null ? null : Math.abs(value - target),
        rag,
        sample,
        customised: false,
      });
      return res.end(
        paged<S["ToleranceStatus"]>({
          from: new Date(Date.now() - 30 * 864e5).toISOString(),
          to: new Date().toISOString(),
          overall: "red",
          readings: [
            reading("wait_p90_weeks", "time", "weeks", "higher_is_worse", 18, 2, 8, 19, "amber", 120),
            reading("lead_time_median_days", "time", "days", "higher_is_worse", 14, 7, 21, 9, "green", 300),
            reading("did_not_attend_rate", "resources", "share", "higher_is_worse", 0.08, 0.02, 0.06, 0.19, "red", 410),
            reading("slot_utilisation", "resources", "share", "lower_is_worse", 0.85, 0.05, 0.15, 0.83, "green", 900),
            reading("bed_occupancy", "resources", "share", "either", 0.85, 0.05, 0.1, null, "no_data", 0),
            reading("invoice_collection_rate", "money", "share", "lower_is_worse", 0.95, 0.03, 0.1, 0.9, "amber", 52),
          ],
          by_service: [
            {
              ...reading(
                "did_not_attend_rate",
                "resources",
                "share",
                "higher_is_worse",
                0.08,
                0.02,
                0.06,
                0.21,
                "red",
                80,
              ),
              scope_kind: "service",
              scope_key: "cardiology",
              customised: true,
            },
            {
              ...reading(
                "slot_utilisation",
                "resources",
                "share",
                "lower_is_worse",
                0.85,
                0.05,
                0.15,
                0.9,
                "green",
                60,
              ),
              scope_kind: "service",
              scope_key: "cardiology",
            },
          ],
          by_ward: [
            {
              ...reading("bed_occupancy", "resources", "share", "either", 1, 0, 0.1, 1, "green", 28),
              scope_kind: "ward",
              scope_key: "W7",
              customised: true,
            },
          ],
        }),
      );
    }
    // The staff work queue (TSC-1). The person is the one the UI acts for (`X-On-Behalf-Of`), as the PAS sees it.
    if (url.pathname.startsWith("/api/work-")) {
      const me = String(req.headers["x-on-behalf-of"] ?? "");
      for (const w of work) if (w.owner === FIRST_CALLER && me) w.owner = me;
      const roles = new URLSearchParams(String(req.headers["x-on-behalf-of-roles"] ?? "")).getAll("role");
      const sees = (v: S["WorkView"]) =>
        v.created_by === me || (!!v.shared_with_role && roles.includes(v.shared_with_role));
      const problem = (status: number, code: string, detail: string) => {
        res.statusCode = status;
        return res.end(JSON.stringify({ type: "about:blank", code, detail }));
      };
      const view = (w: MockWork): S["WorkItem"] => ({
        ...w,
        source_id: w.id,
        person_id: null,
        subject_kind: null,
        subject_id: null,
        title: w.kind,
        overdue: w.status !== "closed" && Date.parse(w.due_at) < Date.now(),
        opened_at: new Date().toISOString(),
        claimed_at: w.owner ? new Date().toISOString() : null,
        closed_at: null,
      });
      const listOf = (owner: string | null, queue: string | null, overdue: boolean) =>
        work
          .filter((w) => w.status !== "closed")
          .filter((w) => !queue || w.queue === queue)
          .filter((w) => owner !== "me" || w.owner === me)
          .filter((w) => owner !== "none" || w.owner === null)
          .map(view)
          .filter((w) => !overdue || w.overdue);
      if (url.pathname === "/api/work-views") {
        if (req.method === "POST") {
          const b = (await readBody(req)) as unknown as Partial<S["NewView"]>;
          const name = String(b.name ?? "").trim();
          if (!name || workViews.some((v) => v.created_by === me && v.name === name)) {
            return problem(409, "conflict", "you already have a view with that name");
          }
          const now = new Date().toISOString();
          const v: S["WorkView"] = {
            id: crypto.randomUUID(),
            name,
            created_by: me,
            queue: b.queue ?? null,
            owner: b.owner ?? null,
            priority: b.priority ?? null,
            overdue: !!b.overdue,
            kind: b.kind ?? null,
            shared_with_role: null,
            created_at: now,
            updated_at: now,
          };
          workViews.push(v);
          acts.push({ token: v.id, action: `work-view-save:${me}:${name}` });
          return res.end(envelope(v));
        }
        return res.end(envelope(workViews.filter(sees)));
      }
      const wv = /^\/api\/work-views\/([0-9a-f-]+)(\/items|\/share)?$/.exec(url.pathname);
      if (wv) {
        const v = workViews.find((x) => x.id === wv[1] && sees(x));
        if (!v) return problem(404, "not_found", "no such view");
        if (wv[2] === "/items") {
          const owner = v.owner === "me" || v.owner === "none" ? v.owner : null;
          return res.end(paged<S["WorkItem"][]>(listOf(owner, v.queue ?? null, v.overdue), url));
        }
        if (v.created_by !== me) return problem(409, "conflict", "only the person who saved a view may change it");
        if (wv[2] === "/share" && req.method === "PUT") {
          const b = (await readBody(req)) as unknown as { role?: string | null };
          v.shared_with_role = b.role ?? null;
          acts.push({ token: v.id, action: `work-view-share:${v.shared_with_role ?? ""}` });
          return res.end(envelope(v));
        }
        if (!wv[2] && req.method === "DELETE") {
          workViews.splice(workViews.indexOf(v), 1);
          acts.push({ token: v.id, action: "work-view-delete" });
          return res.end(envelope({ deleted: true }));
        }
      }
      if (url.pathname === "/api/work-items/reminders") {
        const mine = work.filter((w) => w.owner === me && w.status === "claimed").map(view);
        const by = new Date(Date.now() + 8 * 3600_000).toISOString();
        return res.end(
          envelope<S["Reminders"]>({
            overdue: mine.filter((w) => w.overdue),
            due_today: mine.filter((w) => !w.overdue && w.due_at <= by),
            due_by: by,
          }),
        );
      }
      if (url.pathname === "/api/work-items") {
        const rows = listOf(
          url.searchParams.get("owner"),
          url.searchParams.get("queue"),
          url.searchParams.get("overdue") === "true",
        );
        return res.end(paged<S["WorkItem"][]>(rows, url));
      }
      const m = /^\/api\/work-items\/([0-9a-f-]+)\/(claim|release)$/.exec(url.pathname);
      if (m && req.method === "POST") {
        const w = work.find((x) => x.id === m[1]);
        if (!w) return problem(404, "not_found", "no such work item");
        if (m[2] === "claim") {
          if (w.status !== "open") return problem(409, "conflict", "someone else has this item");
          Object.assign(w, { status: "claimed", owner: me });
        } else {
          if (w.owner !== me) return problem(409, "conflict", "only the person who has it can release it");
          Object.assign(w, { status: "open", owner: null });
        }
        acts.push({ token: w.id, action: `work-${m[2]}:${me}` });
        return res.end(envelope(view(w)));
      }
      const n = /^\/api\/work-queues\/([a-z]+)\/next$/.exec(url.pathname);
      if (n && req.method === "POST") {
        const w = work
          .filter((x) => x.queue === n[1] && x.status === "open")
          .sort((a, b) => a.priority - b.priority)[0];
        if (!w) return problem(404, "not_found", "nothing open in that queue");
        Object.assign(w, { status: "claimed", owner: me });
        acts.push({ token: w.id, action: `work-next:${me}` });
        return res.end(envelope(view(w)));
      }
    }
    if (url.pathname === "/api/tolerance-alerts") {
      return res.end(
        paged<S["Alert"][]>(
          [
            {
              id: "aaaaaaaa-0000-4000-8000-00000000000a",
              label: "did_not_attend_rate",
              last_seen_at: new Date().toISOString(),
              cleared_at: null,
              note: "",
              metric: "did_not_attend_rate",
              scope_kind: "service",
              scope_key: "cardiology",
              value: 0.21,
              target: 0.08,
              tolerance: 0.02,
              escalate_beyond: 0.06,
              unit: "share",
              raised_at: new Date().toISOString(),
              acknowledged_by: acked.has("aaaaaaaa-0000-4000-8000-00000000000a") ? "Admin User" : null,
              acknowledged_at: null,
            },
          ],
          url,
        ),
      );
    }
    if (/^\/api\/tolerance-alerts\/[0-9a-f-]+\/acknowledge$/.test(url.pathname) && req.method === "POST") {
      acked.add(url.pathname.split("/")[3] ?? "");
      acts.push({ token: url.pathname.split("/")[3] ?? "", action: "tolerance-alert-acknowledged" });
      return res.end(envelope(null));
    }
    if (url.pathname === "/api/pathways/due-check") {
      return res.end(
        paged<S["DueCheck"][]>(
          [
            {
              pathway_id: "88888888-8888-8888-8888-888888888888",
              person_id: PATIENT,
              target_service: "orthopaedics",
              weeks_waited: 31,
              last_check_at: null,
            },
          ],
          url,
        ),
      );
    }
    if (/^\/api\/pathways\/[0-9a-f-]+\/still-needed-checks$/.test(url.pathname) && req.method === "POST") {
      acts.push({ token: url.pathname.split("/")[3] ?? "", action: "still-needed-asked" });
      return res.end(envelope<S["Asked"]>({ id: "99999999-9999-9999-9999-999999999999" }));
    }
    // WPAS-1, WPAS-3, WPAS-4: suspected conditions, patient enquiry and the ward overview.
    if (url.pathname === "/api/suspicion-profile") {
      return res.end(
        envelope<S["ActiveProfile"]>({
          time_zone: "Europe/London",
          name: "wales",
          title: "Wales: the Suspected Cancer Pathway",
          notes: null,
          conditions: [
            {
              code: "cancer",
              name: "Cancer",
              subtypes: null,
              target: { days: 62, standard: null, source: "test" },
              hold_patient_cancel: true,
              booking_priority: "urgent",
            },
            {
              code: "obstructive_sleep_apnoea",
              name: "Obstructive sleep apnoea",
              subtypes: null,
              target: null,
              hold_patient_cancel: false,
              booking_priority: null,
            },
            {
              code: "dementia",
              name: "Dementia",
              subtypes: null,
              target: null,
              hold_patient_cancel: false,
              booking_priority: null,
            },
          ],
        }),
      );
    }
    if (url.pathname === "/api/transport/not-booked") {
      // PA-01: one ride nobody booked, because no transport provider is set up.
      const rides: S["NotBooked"][] = [
        {
          booking_id: "56565656-5656-4565-8565-565656565656",
          appointment_id: "57575757-5757-4575-8575-575757575757",
          person_id: PATIENT,
          // In summer, so that a time in UTC shows as an hour early (FND-39).
          appointment_start: "2027-07-14T08:30:00Z",
          status: "no_provider",
        },
        {
          // FND-85: a confirmed appointment for which no ride was ever asked.
          booking_id: null,
          appointment_id: "58585858-5858-4585-8585-585858585858",
          person_id: PATIENT,
          appointment_start: "2026-12-02T09:30:00Z",
          status: "not_asked",
        },
      ];
      return res.end(paged<S["NotBooked"][]>(rides, url));
    }
    if (url.pathname === "/api/suspicions") {
      const all: S["Suspicion"][] = [
        {
          id: "51515151-5151-4515-8515-515151515151",
          referral_id: "52525252-5252-4525-8525-525252525252",
          person_id: PATIENT,
          profile: "wales",
          condition: "cancer",
          condition_name: "Cancer",
          subtype: "04",
          subtype_scheme: "wales-primary-cancer-site",
          subtype_name: "Lung",
          unique_pathway_identifier: null,
          suspected_on: "2026-01-02",
          suspected_by: "Dr Rhian Evans",
          recorded_by: "Gareth Jones",
          recorded_at: STAMP,
          stop_reason: null,
          stopped_on: null,
          stopped_by: null,
          days_waited: 70,
          target_days: 62,
          target_status: "past",
          hold_patient_cancel: true,
          booking_priority: "urgent",
          updated_at: STAMP,
        },
        {
          id: "53535353-5353-4535-8535-535353535353",
          referral_id: "54545454-5454-4545-8545-545454545454",
          person_id: PATIENT,
          profile: "wales",
          condition: "obstructive_sleep_apnoea",
          condition_name: "Obstructive sleep apnoea",
          subtype: null,
          subtype_scheme: null,
          subtype_name: null,
          unique_pathway_identifier: null,
          suspected_on: "2026-02-01",
          suspected_by: "Dr Rhian Evans",
          recorded_by: "Gareth Jones",
          recorded_at: STAMP,
          stop_reason: null,
          stopped_on: null,
          stopped_by: null,
          days_waited: 40,
          target_days: null,
          target_status: "no_target",
          hold_patient_cancel: false,
          booking_priority: null,
          updated_at: STAMP,
        },
      ];
      const c = url.searchParams.get("condition");
      return res.end(paged<S["Suspicion"][]>(c ? all.filter((x) => x.condition === c) : all, url));
    }
    if (/^\/api\/patients\/[0-9a-f-]+\/enquiry$/.test(url.pathname)) {
      return res.end(
        envelope<S["Enquiry"]>({
          person_id: url.pathname.split("/")[3] ?? PATIENT,
          // One of each, in states whose codes are not words (FND-56).
          appointments: [
            {
              ...appointment({
                id: "44444444-4444-4444-4444-444444444444",
                start_datetime: STAMP,
                end_datetime: STAMP,
                reason: null,
                status: "no_show",
              }),
            },
          ],
          waitlist_entries: [
            {
              id: "66666666-6666-6666-6666-666666666666",
              person_id: PATIENT,
              target_service: "general",
              priority: "urgent",
              status: "treated",
              created_at: STAMP,
              updated_at: STAMP,
            },
          ],
          rtt_pathways: [
            {
              id: "67676767-6767-4676-8676-676767676767",
              person_id: PATIENT,
              target_service: "general",
              breach_weeks: 18,
              status: "paused",
              started_at: STAMP,
              created_at: STAMP,
              updated_at: STAMP,
            },
          ],
          referrals: [
            {
              id: "68686868-6868-4686-8686-686868686868",
              person_id: PATIENT,
              referring_worker_id: null,
              target_service: "general",
              reason: null,
              source: "gp",
              external_ref: null,
              status: "returned_with_advice",
              appointment_id: null,
              triaged_by: "a-consultant",
              triaged_at: STAMP,
              redirected_to_service: null,
              redirected_referral_id: null,
              received_at: STAMP,
              created_at: STAMP,
              updated_at: STAMP,
            } as S["Referral"],
          ],
          suspected_conditions: [],
          admissions: [],
          letters: [],
        }),
      );
    }
    if (url.pathname === "/api/facilities") {
      return res.end(
        envelope([
          { id: "66666666-6666-6666-6666-666666666666", name: "General Hospital", code: "GH", active: true },
        ] as unknown as S["Facility"][]),
      );
    }
    if (url.pathname === "/api/facilities/66666666-6666-6666-6666-666666666666/wards") {
      return res.end(
        envelope([
          { id: "77777777-7777-7777-7777-777777777777", name: "Ward 7", code: "W7", capacity: 2, active: true },
          { id: "88888888-8888-8888-8888-888888888888", name: "Closed ward", code: "W8", capacity: 0, active: false },
        ] as unknown as S["Ward"][]),
      );
    }
    if (/^\/api\/wards\/[0-9a-f-]+\/overview$/.test(url.pathname)) {
      const ward = url.pathname.split("/")[3] ?? "";
      return res.end(
        envelope<S["WardOverview"]>({
          ward_id: ward,
          occupancy: {
            ward_id: ward,
            total_beds: 2,
            available: 1,
            occupied: 1,
            cleaning: 0,
            reserved: 0,
            out_of_service: 0,
          },
          beds: [
            {
              bed_id: "55555555-5555-4555-8555-555555555555",
              bed: "B1",
              room: "R1",
              status: "occupied",
              person_id: PATIENT,
              encounter_id: "56565656-5656-4565-8565-565656565656",
              admission_id: "57575757-5757-4575-8575-575757575757",
              in_bed_since: STAMP,
              admitted_at: STAMP,
              days_in_hospital: 3,
            },
            {
              bed_id: "58585858-5858-4585-8585-585858585858",
              bed: "B2",
              room: "R1",
              status: "available",
              person_id: null,
              encounter_id: null,
              admission_id: null,
              in_bed_since: null,
              admitted_at: null,
              days_in_hospital: null,
            },
          ],
        }),
      );
    }
    if (url.pathname === "/api/waitlist") {
      return res.end(
        envelope<S["WaitlistEntry"][]>([
          {
            id: "66666666-6666-6666-6666-666666666666",
            person_id: PATIENT,
            target_service: "general",
            priority: "urgent",
            status: "waiting",
            created_at: STAMP,
            updated_at: STAMP,
          },
          {
            id: "77777777-7777-7777-7777-777777777777",
            person_id: PATIENT,
            target_service: "general",
            priority: "routine",
            status: "booked",
            created_at: STAMP,
            updated_at: STAMP,
          },
        ]),
      );
    }
    if (url.pathname === "/api/patients") {
      return res.end(paged([{ id: PATIENT, name: { given: ["Ada"], family: "Lovelace" }, birth_date: "1815-12-10" }]));
    }
    // FR-248: the messaging pause, one row, as the API keeps it. A reason of 1 to 500 characters is required.
    if (url.pathname === "/api/admin/messaging/pause") {
      if (req.method === "PUT") {
        const body = await readBody(req);
        const reason = String(body.reason ?? "").trim();
        if (!reason || [...reason].length > 500) {
          res.statusCode = 400;
          return res.end(JSON.stringify({ type: "about:blank", code: "bad_request", detail: "a reason is required" }));
        }
        messagingPause ??= {
          paused: true,
          paused_at: new Date().toISOString(),
          paused_by: `svc:pas-ui for ${String(req.headers["x-on-behalf-of"] ?? "someone")}`,
          reason,
        };
        return res.end(envelope(messagingPause));
      }
      if (req.method === "DELETE") {
        messagingPause = null;
        return res.end(envelope({ paused: false }));
      }
      return res.end(envelope(messagingPause ?? { paused: false }));
    }
    // REM-5: the template editor saves, so the mock keeps the one template it serves and applies a PUT to it.
    if (url.pathname === "/api/letter-templates") return res.end(envelope([template]));
    const tpl = /^\/api\/letter-templates\/([0-9a-f-]{36})$/.exec(url.pathname);
    if (tpl && req.method === "PUT") {
      const ifMatch = req.headers["if-match"];
      if (!ifMatch) {
        res.statusCode = 428;
        return res.end(
          JSON.stringify({ type: "about:blank", code: "precondition_required", detail: "If-Match is required" }),
        );
      }
      const expected = String(ifMatch)
        .replace(/^W\/|"$/g, "")
        .replace(/^"/, "");
      if (expected !== "*" && expected !== template.updated_at) {
        res.statusCode = 412;
        return res.end(
          JSON.stringify({ type: "about:blank", code: "precondition_failed", detail: "template changed" }),
        );
      }
      const body = await readBody(req);
      if (tpl[1] !== template.id) {
        res.statusCode = 404;
        return res.end(JSON.stringify({ type: "about:blank", code: "not_found", detail: "no such template" }));
      }
      template.subject = body.subject ?? template.subject;
      template.body_tera = body.body_tera ?? template.body_tera;
      template.channels = body.channels ?? template.channels;
      template.active = body.active ?? template.active;
      template.updated_at = new Date().toISOString();
      return res.end(envelope(template));
    }
    res.statusCode = 404;
    res.end(JSON.stringify({ type: "about:blank", code: "not_found", detail: "not found" }));
  })
  .listen(MOCK_PORT, "127.0.0.1", () => console.log(`pas-mock on ${MOCK_PORT}`));
