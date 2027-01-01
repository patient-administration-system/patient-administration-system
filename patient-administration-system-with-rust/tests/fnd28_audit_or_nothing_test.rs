//! FND-28, NFR-25: no change is kept without its audit row. Every state-changing route of the API document is called with
//! a request that works, once while the audit log refuses every row and once while it does not. The first call must fail
//! and leave no row changed in any table; the second must succeed, which shows that the first was refused for the audit row
//! alone. A route that is not called is in [`NOT_CALLED`] with the reason, so a new route cannot be left out by accident.
//!
//! FR-278: the same calls are made again for patients who have refused every kind of consent, disclosure among them, and
//! each must still work: a refusal to share the record does not stop staff writing in it.
//!
//! It runs in a database of its own, where a trigger on every table notes each change.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use hmac::{Hmac, KeyInit, Mac};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::connect;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Param, Pool, Stmt};
use patient_administration_system::upstream::{Person, StubPersonClient, StubWorkerClient};
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// Tables whose rows are not a change to a record: a claim that stops one request from being applied twice, given back when
/// it fails, the times shown to a patient, of which only the one they take is a change, and the note that lets a merge be
/// finished when the message is sent again.
const NOT_RECORDS: &[&str] = &[
    "reply_tokens",
    "hl7_inbound_messages",
    "rebook_offers",
    "person_merges_under_way",
];

/// The routes this test does not call.
const NOT_CALLED: &[(&str, &str)] = &[
    // Kept, changed and audited by person-service or worker-service; nothing is written here.
    ("POST /api/patients", UPSTREAM),
    ("PUT /api/patients/{id}", UPSTREAM),
    ("DELETE /api/patients/{id}", UPSTREAM),
    ("POST /api/patients/import", UPSTREAM),
    ("POST /api/practitioners", UPSTREAM),
    ("PUT /api/practitioners/{id}", UPSTREAM),
    ("DELETE /api/practitioners/{id}", UPSTREAM),
    ("POST /fhir/Patient", UPSTREAM),
    ("PUT /fhir/Patient/{id}", UPSTREAM),
    ("DELETE /fhir/Patient/{id}", UPSTREAM),
    ("POST /fhir/Practitioner", UPSTREAM),
    ("PUT /fhir/Practitioner/{id}", UPSTREAM),
    ("DELETE /fhir/Practitioner/{id}", UPSTREAM),
    ("POST /api/hl7/v2/delete-patient", UPSTREAM),
    ("POST /api/hl7/v2/mfn-staff", UPSTREAM),
    // Answers and writes nothing.
    ("POST /api/hl7/v2/parse", READS),
    ("POST /api/letter-templates/check-sms", READS),
    ("POST /api/letters/preview", READS),
    ("POST /api/validate/identifier", READS),
];
/// Called, and rightly changing nothing.
const CHANGE_NOTHING: &[&str] = &[
    // The person is in person-service.
    "POST /api/hl7/v2/patient",
    "POST /api/hl7/v2/update",
    "POST /api/hl7/v2/update-person",
    // Reads the menu out.
    "POST /api/write-back/ivr/menu",
];
const SECRET: &[u8] = b"fnd28";
const UPSTREAM: &str = "the record is another service's, which audits it";
const READS: &str = "writes nothing";

const TRIGGERS: &str = "\
CREATE TABLE test_changes (tbl text NOT NULL);
CREATE TABLE test_audit_off (off boolean NOT NULL);
INSERT INTO test_audit_off VALUES (false);
CREATE FUNCTION test_note() RETURNS trigger AS $$ BEGIN
  INSERT INTO test_changes VALUES (TG_TABLE_NAME || ' ' || TG_OP); RETURN NULL; END $$ LANGUAGE plpgsql;
CREATE FUNCTION test_refuse() RETURNS trigger AS $$ BEGIN
  IF (SELECT off FROM test_audit_off) THEN RAISE EXCEPTION 'audit insert refused (test)'; END IF; RETURN NEW; END $$ LANGUAGE plpgsql;
DO $$ DECLARE t text; BEGIN
  FOR t IN SELECT tablename FROM pg_tables WHERE schemaname = 'public'
    AND tablename NOT IN ('test_changes', 'test_audit_off', '_sqlx_migrations') LOOP
    EXECUTE format('CREATE TRIGGER test_note AFTER INSERT OR UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION test_note()', t);
  END LOOP; END $$;
CREATE TRIGGER test_refuse BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION test_refuse();
CREATE FUNCTION test_all_refuse(named uuid[]) RETURNS void AS $$ DECLARE t text; everyone uuid[] := named; more uuid[]; BEGIN
  FOR t IN SELECT c.table_name FROM information_schema.columns c JOIN pg_tables p ON p.tablename = c.table_name
    WHERE c.table_schema = 'public' AND p.schemaname = 'public' AND c.column_name = 'person_id' AND c.udt_name = 'uuid' LOOP
    EXECUTE format('SELECT array_agg(DISTINCT person_id) FROM %I WHERE person_id IS NOT NULL', t) INTO more;
    everyone := everyone || more;
  END LOOP;
  INSERT INTO consents (id, person_id, consent_type, status, granted_date, revoked_date, created_at, updated_at)
    SELECT gen_random_uuid(), p, k, 'revoked', current_date - 1, current_date, now(), now()
    FROM (SELECT DISTINCT unnest(everyone) AS p) people,
      unnest(ARRAY['data_processing', 'data_sharing', 'marketing', 'research', 'emergency_access']) k
    WHERE NOT EXISTS (SELECT 1 FROM consents c WHERE c.person_id = p AND c.consent_type = k AND c.status = 'revoked');
  UPDATE consents SET status = 'revoked', revoked_date = current_date WHERE status = 'active'; END $$ LANGUAGE plpgsql;";

/// Every identifier in a request, any of which may be a patient's.
fn ids_in(text: &str) -> Vec<Uuid> {
    text.split(|c: char| !c.is_ascii_hexdigit() && c != '-')
        .filter_map(|w| Uuid::parse_str(w).ok())
        .collect()
}

fn at(hours: i64) -> Timestamp {
    Timestamp::now() + SignedDuration::from_hours(hours)
}

fn day(days: i64) -> String {
    at(24 * days).to_string()[..10].to_string()
}

/// As person-service and worker-service sign a webhook.
fn sign(body: &str) -> String {
    let mut mac = <Hmac<Sha256>>::new_from_slice(SECRET).unwrap();
    mac.update(body.as_bytes());
    let hex: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256={hex}")
}

fn id_of(v: &Value) -> String {
    let inner = ["admission", "referral", "series", "absence"]
        .iter()
        .find_map(|k| v[k]["id"].as_str());
    v["id"]
        .as_str()
        .or(inner)
        .unwrap_or("no-id-in-the-answer")
        .to_string()
}

struct Run {
    state: AppState,
    app: Router,
    db: Pool,
    /// Every state-changing route of the API document, as `POST /path/{id}`.
    routes: BTreeSet<String>,
    called: BTreeSet<String>,
    /// Those that changed a record in the second call.
    changed: BTreeSet<String>,
    problems: std::sync::Mutex<Vec<String>>,
    /// Slots made so far: each starts after the last, so that no two overlap for a patient.
    slots: std::sync::atomic::AtomicI64,
    /// Every patient has refused every consent before each call (FR-278).
    all_refuse: bool,
}

impl Run {
    fn problem(&self, text: String) {
        self.problems.lock().unwrap().push(text);
    }

    /// What was changed since this was last asked, as `table OPERATION`.
    async fn changes(&self) -> Vec<String> {
        let rows = self
            .db
            .all(Stmt::text(
                "SELECT DISTINCT tbl FROM test_changes ORDER BY tbl",
            ))
            .await
            .unwrap();
        self.sql("DELETE FROM test_changes", vec![]).await;
        rows.iter()
            .map(|r| r.col::<String>("tbl").unwrap())
            .filter(|t| !NOT_RECORDS.iter().any(|n| t.starts_with(n)))
            .collect()
    }

    /// Before a call: everybody the PAS or person-service knows, or the call names, has refused every consent.
    async fn patients_refuse(&self, uri: &str, body: &str) {
        if !self.all_refuse {
            return;
        }
        let ctx = patient_administration_system::upstream::UserContext::default();
        let known = self
            .state
            .person_client
            .as_ref()
            .unwrap()
            .search("", 1000, &ctx)
            .await;
        let mut people = ids_in(uri);
        people.extend(ids_in(body));
        people.extend(known.unwrap().iter().map(|p| p.id));
        let list: Vec<String> = people.iter().map(Uuid::to_string).collect();
        self.sql(
            "SELECT test_all_refuse($1::text::uuid[])",
            vec![format!("{{{}}}", list.join(",")).into()],
        )
        .await;
    }

    async fn sql(&self, sql: &str, values: Vec<Param>) {
        if let Err(e) = self.db.run(Stmt::new(sql, values)).await {
            self.problem(format!("fixture {sql}: {e}"));
        }
    }

    async fn send(&self, method: &str, uri: &str, kind: &str, body: &str) -> (u16, String) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("if-match", "*")
            .header("x-user-id", "Nurse Test")
            .header("x-upstream-signature", sign(body));
        if !body.is_empty() {
            b = b.header("content-type", kind);
        }
        let res = self
            .app
            .clone()
            .oneshot(b.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status().as_u16();
        let bytes = to_bytes(res.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The route of the API document this request is for.
    fn route(&self, method: &str, uri: &str) -> String {
        let path = uri.split('?').next().unwrap();
        let fits = |r: &&String| {
            let (m, p) = r.split_once(' ').unwrap();
            let (a, b): (Vec<_>, Vec<_>) = (p.split('/').collect(), path.split('/').collect());
            m == method
                && a.len() == b.len()
                && a.iter().zip(&b).all(|(a, b)| a.starts_with('{') || a == b)
        };
        let mut found: Vec<&String> = self.routes.iter().filter(fits).collect();
        found.sort_by_key(|r| r.matches('{').count());
        found
            .first()
            .unwrap_or_else(|| panic!("no route for {method} {uri}"))
            .to_string()
    }

    /// Call it while the audit log refuses rows, then while it does not. The `data` of the second answer.
    async fn step(&mut self, method: &str, uri: &str, body: Value) -> Value {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        self.raw(method, uri, "application/json", &body, |s, _| s < 300)
            .await
    }

    async fn raw(
        &mut self,
        method: &str,
        uri: &str,
        kind: &str,
        body: &str,
        worked: fn(u16, &str) -> bool,
    ) -> Value {
        let accepted = self.refused(method, uri, kind, body, worked).await;
        self.control(method, uri, kind, body, worked, accepted)
            .await
    }

    /// The call while the audit log refuses rows: nothing may be kept. Was it accepted all the same?
    async fn refused(
        &mut self,
        method: &str,
        uri: &str,
        kind: &str,
        body: &str,
        worked: fn(u16, &str) -> bool,
    ) -> bool {
        let route = self.route(method, uri);
        self.called.insert(route.clone());
        self.patients_refuse(uri, body).await;
        self.sql("DELETE FROM test_changes", vec![]).await;
        self.sql("UPDATE test_audit_off SET off = true", vec![])
            .await;
        let (status, text) = self.send(method, uri, kind, body).await;
        self.sql("UPDATE test_audit_off SET off = false", vec![])
            .await;
        let kept = self.changes().await;
        if !kept.is_empty() {
            self.problem(format!("{route}: kept {}", kept.join(", ")));
        }
        worked(status, &text)
    }

    /// The same call while it does not: it must work, and what it changes must be audited.
    async fn control(
        &mut self,
        method: &str,
        uri: &str,
        kind: &str,
        body: &str,
        worked: fn(u16, &str) -> bool,
        accepted: bool,
    ) -> Value {
        let route = self.route(method, uri);
        self.patients_refuse(uri, body).await;
        self.sql("DELETE FROM test_changes", vec![]).await;
        let (status, text) = self.send(method, uri, kind, body).await;
        if !worked(status, &text) {
            self.problem(format!(
                "{route}: the control answered {status}: {text:.300}"
            ));
        }
        let changed = self.changes().await;
        if accepted && !changed.is_empty() {
            self.problem(format!("{route}: answered {status} with no audit row"));
        }
        if worked(status, &text) && !changed.is_empty() {
            self.changed.insert(route.clone());
        }
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        v.get("data").cloned().unwrap_or(v)
    }

    async fn slot(&self, service: &str, hours: i64) -> Uuid {
        let n = self.slots.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let hours = if hours < 100 { hours } else { hours + 2 * n };
        let schedule = common::new_schedule_for(&self.db, service).await.id;
        common::free_slot_in_hours(&self.db, schedule, hours)
            .await
            .id
    }

    async fn booked(&self, person: Uuid, service: &str, hours: i64) -> Uuid {
        let slot = self.slot(service, hours).await;
        self.state
            .scheduling
            .book_slot(
                slot,
                person,
                &patient_administration_system::db::repositories::audit::UserContext::system(),
            )
            .await
            .unwrap()
            .id
    }
}

impl Run {
    async fn places_and_admissions(&mut self, person: Uuid) {
        let now = at(0);
        let (f, w, r) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        self.step("POST", "/api/facilities", json!({"id": f, "name": "F", "code": "F1", "active": true,
            "address": {"line1": "1 Road", "city": "Town", "postal_code": "AB1 2CD", "country": "XX"}, "created_at": now, "updated_at": now})).await;
        self.step("POST", "/api/wards", json!({"id": w, "facility_id": f, "name": "W", "code": "W1", "capacity": 9, "active": true, "created_at": now, "updated_at": now})).await;
        self.step("POST", "/api/rooms", json!({"id": r, "ward_id": w, "name": "R", "code": "R1", "active": true, "created_at": now, "updated_at": now})).await;
        let mut beds = vec![];
        for n in 0..4 {
            let b = Uuid::new_v4();
            let bed = json!({"id": b, "room_id": r, "name": "B", "code": format!("B{n}"), "status": "available",
                "closure_pending": false, "created_at": now, "updated_at": now});
            self.step("POST", "/api/beds", bed).await;
            beds.push(b);
        }
        self.step(
            "PUT",
            &format!("/api/beds/{}/status", beds[3]),
            json!({"status": "out_of_service"}),
        )
        .await;
        let hold = json!({"person_id": person, "bed_id": beds[0]});
        self.step("POST", "/api/admissions/pre-admit", hold.clone())
            .await;
        self.step("POST", "/api/admissions/cancel-pre-admit", hold.clone())
            .await;
        let a = id_of(&self.step("POST", "/api/admissions", hold).await);
        let of = |what: &str| format!("/api/admissions/{a}/{what}");
        self.step("POST", &of("transfer"), json!({"new_bed_id": beds[1]}))
            .await;
        self.step("POST", &of("cancel-transfer"), Value::Null).await;
        self.step("POST", &of("leave-start"), Value::Null).await;
        self.step("POST", &of("leave-end"), Value::Null).await;
        self.step("POST", &of("discharge"), Value::Null).await;
        self.sql(
            "UPDATE beds SET status = 'available' WHERE status = 'cleaning'",
            vec![],
        )
        .await;
        self.step("POST", &of("cancel-discharge"), Value::Null)
            .await;
        self.step("POST", &of("cancel-admit"), Value::Null).await;
        self.sql("UPDATE beds SET status = 'available'", vec![])
            .await;
        let other = Uuid::new_v4();
        self.sql("INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) VALUES ($1, $2, 'outpatient', 'in_progress', now(), now(), now())",
            vec![Uuid::new_v4().into(), other.into()]).await;
        let a = id_of(
            &self
                .step(
                    "POST",
                    "/api/admissions/change-to-inpatient",
                    json!({"person_id": other, "bed_id": beds[2]}),
                )
                .await,
        );
        self.step(
            "POST",
            &format!("/api/admissions/{a}/change-to-outpatient"),
            Value::Null,
        )
        .await;
    }

    async fn encounters_and_money(&mut self, person: Uuid) {
        let encounter = |status: &'static str, class: &'static str| (Uuid::new_v4(), status, class);
        let (a, b) = (
            encounter("planned", "outpatient"),
            encounter("in_progress", "emergency"),
        );
        // A minute ago: the database's clock may be a little ahead of this one's, and nobody is seen before they arrive.
        for (id, status, class) in [a, b] {
            self.sql("INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) VALUES ($1, $2, $3, $4, now() - interval '1 minute', now(), now())",
                vec![id.into(), person.into(), class.into(), status.into()]).await;
        }
        self.step(
            "POST",
            &format!("/api/encounters/{}/triage", b.0),
            json!({"triage_system": "mts", "category": "urgent", "assessed_by": "Nurse A"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/encounters/{}/first-contact", b.0),
            json!({"seen_by": "Dr A"}),
        )
        .await;
        self.step(
            "PUT",
            &format!("/api/encounters/{}/status", a.0),
            json!({"status": "arrived"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/encounters/{}/cancel", a.0),
            Value::Null,
        )
        .await;

        let account = id_of(
            &self
                .step(
                    "POST",
                    "/api/accounts",
                    json!({"person_id": person, "currency": "GBP"}),
                )
                .await,
        );
        let charge = id_of(&self.step("POST", "/api/charges",
            json!({"account_id": account, "code": "C1", "description": "Visit", "amount_value": "50.00", "amount_currency": "GBP"})).await);
        let invoice = id_of(
            &self
                .step(
                    "POST",
                    "/api/invoices",
                    json!({"account_id": account, "charge_ids": [charge]}),
                )
                .await,
        );
        self.step(
            "POST",
            "/api/payments",
            json!({"invoice_id": invoice, "amount_value": "50.00", "amount_currency": "GBP", "method": "card"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/accounts/{account}/close"),
            Value::Null,
        )
        .await;
        let coverage = Uuid::new_v4();
        let body = json!({"id": coverage, "person_id": person, "account_id": null, "status": "active", "kind": "self_pay", "subscriber_id": null,
            "payor_name": "P", "payor_identifier": null, "policy_number": "N1", "group_number": null, "relationship": "self",
            "start_date": day(-9), "end_date": null, "created_at": at(0), "updated_at": at(0)});
        self.step("POST", "/api/coverages", body.clone()).await;
        self.step("PUT", &format!("/api/coverages/{coverage}"), body)
            .await;
        self.step("DELETE", &format!("/api/coverages/{coverage}"), Value::Null)
            .await;
    }

    async fn the_patients_choices(&mut self, person: Uuid, proxy: Uuid) {
        let p = |what: &str| format!("/api/patients/{person}/{what}");
        let consent = Uuid::new_v4();
        self.step("POST", &p("consents"), json!({"id": consent, "person_id": person, "consent_type": "data_processing", "status": "active",
            "granted_date": day(-1), "expiry_date": null, "revoked_date": null, "purpose": null, "method": null, "created_at": at(0), "updated_at": at(0)})).await;
        self.step(
            "POST",
            &format!("/api/consents/{consent}/revoke"),
            Value::Null,
        )
        .await;
        self.step(
            "PUT",
            &p("communication-profile"),
            json!({"mobile": "+447700900123", "preferred_channel": "sms"}),
        )
        .await;
        self.step(
            "POST",
            &p("communication-profile/verify-mobile"),
            json!({"method": "staff"}),
        )
        .await;
        self.sql("UPDATE patient_communication_profiles SET needs_reviewed_at = NULL, accessibility_needs = ARRAY['large_print'], merge_differences = ARRAY['x'] WHERE person_id = $1", vec![person.into()]).await;
        self.step(
            "POST",
            &p("communication-needs/review"),
            json!({"reviewed_by": "Nurse A"}),
        )
        .await;
        self.step("POST", &p("channel-optouts"), json!({"channel": "email"}))
            .await;
        self.step("DELETE", &p("channel-optouts/email"), Value::Null)
            .await;
        self.step(
            "POST",
            &p("message-kind-refusals"),
            json!({"kind": "survey"}),
        )
        .await;
        self.step("DELETE", &p("message-kind-refusals/survey"), Value::Null)
            .await;
        self.step(
            "PUT",
            &p("interpreter-need"),
            json!({"kind": "bsl", "recorded_by": "Nurse A"}),
        )
        .await;
        self.step(
            "PUT",
            &p("whatsapp-optin"),
            json!({"source": "portal", "recorded_by": "Nurse A"}),
        )
        .await;
        self.step("DELETE", &p("whatsapp-optin"), Value::Null).await;
        self.step(
            "PUT",
            &p("transport-consent"),
            json!({"recorded_by": "Nurse A", "basis": "asked"}),
        )
        .await;
        self.step("DELETE", &p("transport-consent"), Value::Null)
            .await;
        self.step(
            "PUT",
            &p("transport-eligibility"),
            json!({"eligible_by": "Dr A", "basis": "mobility"}),
        )
        .await;
        self.step("DELETE", &p("transport-eligibility"), Value::Null)
            .await;
        self.step(
            "PUT",
            &format!("/api/analytics/demographics/{person}"),
            json!({"source": "test", "age_band": "25-34"}),
        )
        .await;
        let adjustment = id_of(
            &self
                .step(
                    "POST",
                    &p("reasonable-adjustments"),
                    json!({"code": "large_print", "recorded_by": "Nurse A"}),
                )
                .await,
        );
        self.step(
            "POST",
            &format!("/api/reasonable-adjustments/{adjustment}/end"),
            json!({"ended_by": "Nurse A"}),
        )
        .await;
        let grant = json!({"proxy_person_id": proxy, "relationship": "carer", "basis": "patient_consent", "scopes": ["receive", "cancel", "rebook"],
            "expires_at": at(999), "recorded_by": "Nurse A"});
        let authority = id_of(&self.step("POST", &p("proxies"), grant).await);
        let a = self.booked(person, "proxy-svc", 300).await;
        let to = self.slot("proxy-svc", 320).await;
        self.sql("UPDATE slots SET schedule_id = (SELECT s.schedule_id FROM slots s JOIN appointments a ON a.slot_id = s.id WHERE a.id = $1) WHERE id = $2", vec![a.into(), to.into()]).await;
        self.step(
            "POST",
            &format!("/api/proxy/appointments/{a}/rebook"),
            json!({"proxy_person_id": proxy, "slot_id": to}),
        )
        .await;
        let b = self.booked(person, "proxy-svc", 340).await;
        self.step(
            "POST",
            &format!("/api/proxy/appointments/{b}/cancel"),
            json!({"proxy_person_id": proxy}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/proxies/{authority}/revoke"),
            json!({"revoked_by": "Nurse A"}),
        )
        .await;
        self.step(
            "PUT",
            "/api/identity-proofings/user-1",
            json!({"person_id": person, "method": "in_person", "proofed_by": "Nurse A"}),
        )
        .await;
        self.step(
            "DELETE",
            "/api/identity-proofings/user-1?revoked_by=Nurse",
            Value::Null,
        )
        .await;
        let hold = id_of(
            &self
                .step("POST", &p("record-holds"), json!({"reason": "a claim"}))
                .await,
        );
        self.step(
            "POST",
            &format!("/api/record-holds/{hold}/release"),
            json!({"reason": "settled"}),
        )
        .await;
        self.step("POST", &p("retention-dispositions"), json!({"record_class": "message", "decision": "keep", "cutoff": day(-1), "reason": "review"})).await;
        let flag = id_of(&self.step("POST", "/api/support-flags", json!({"person_id": person, "kind": "needs_support_call", "created_by": "Nurse A"})).await);
        self.step(
            "POST",
            &format!("/api/support-flags/{flag}/resolve"),
            json!({"outcome": "helped", "resolved_by": "Nurse A"}),
        )
        .await;
    }

    async fn appointments(&mut self, person: Uuid) {
        let slot = self.slot("clinic", 200).await;
        self.step(
            "PUT",
            &format!("/api/slots/{slot}/capacity"),
            json!({"capacity": 3, "set_by": "Nurse A"}),
        )
        .await;
        self.step(
            "PUT",
            &format!("/api/slots/{slot}/ring-fence"),
            json!({"ring_fenced": true, "set_by": "Nurse A"}),
        )
        .await;
        self.step(
            "PUT",
            &format!("/api/slots/{slot}/ring-fence"),
            json!({"ring_fenced": false, "set_by": "Nurse A"}),
        )
        .await;
        let a = id_of(
            &self
                .step(
                    "POST",
                    &format!("/api/slots/{slot}/book"),
                    json!({"person_id": person}),
                )
                .await,
        );
        self.step(
            "POST",
            &format!("/api/appointments/{a}/cancel"),
            json!({"barrier_code": "work"}),
        )
        .await;
        let seen = self.booked(person, "clinic", 1).await;
        self.step(
            "POST",
            &format!("/api/appointments/{seen}/check-in"),
            Value::Null,
        )
        .await;
        self.step(
            "PUT",
            &format!("/api/appointments/{seen}/location"),
            json!({"room": "3"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/appointments/{seen}/complete"),
            Value::Null,
        )
        .await;
        let missed = self.booked(person, "clinic", 3).await;
        self.sql("UPDATE appointments SET start_datetime = now() - interval '3 hours', end_datetime = now() - interval '2 hours' WHERE id = $1", vec![missed.into()]).await;
        self.step(
            "PUT",
            "/api/follow-up-policies/clinic",
            json!({"approved_by": "Dr A"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/appointments/{missed}/no-show"),
            Value::Null,
        )
        .await;
        self.step(
            "PUT",
            &format!("/api/appointments/{missed}/barrier"),
            json!({"barrier_code": "forgot"}),
        )
        .await;
        let task = self.one("SELECT id FROM follow_up_tasks").await;
        self.step(
            "POST",
            &format!("/api/follow-up-tasks/{task}/outcome"),
            json!({"outcome": "no_answer", "closed_by": "Nurse A"}),
        )
        .await;
        let series = json!({"person_id": person, "service_type": "clinic", "start_datetime": at(500), "duration_minutes": 30,
            "rule": {"frequency": "weekly", "interval": 1, "end": {"kind": "count", "count": 2}}});
        let series = id_of(&self.step("POST", "/api/appointment-series", series).await);
        self.step(
            "POST",
            &format!("/api/appointment-series/{series}/cancel"),
            Value::Null,
        )
        .await;
    }

    async fn clinics(&mut self, person: Uuid) {
        self.step(
            "PUT",
            "/api/virtual-ok-services/clinic",
            json!({"approved_by": "Dr A"}),
        )
        .await;
        for decision in ["confirm", "veto"] {
            let a = self.booked(person, "clinic", 220).await;
            self.sql(
                "UPDATE appointments SET service_type = 'clinic' WHERE id = $1",
                vec![a.into()],
            )
            .await;
            let reply = json!({"message_id": Uuid::new_v4(), "action": "convert", "modality": "video", "appointment_id": a, "person_id": person});
            self.step("POST", "/api/write-back/replies", reply).await;
            self.step(
                "POST",
                &format!("/api/appointments/{a}/conversion/{decision}"),
                Value::Null,
            )
            .await;
            if decision == "confirm" {
                self.step(
                    "POST",
                    &format!("/api/appointments/{a}/video-failed"),
                    Value::Null,
                )
                .await;
            }
        }
        self.step("DELETE", "/api/virtual-ok-services/clinic", Value::Null)
            .await;

        let owner = Uuid::new_v4();
        let absence = id_of(&self.step("POST", "/api/absences", json!({"owner_kind": "practitioner", "owner_id": owner, "starts_at": at(24), "ends_at": at(48)})).await);
        self.step(
            "POST",
            &format!("/api/absences/{absence}/withdraw"),
            Value::Null,
        )
        .await;

        let schedule = common::new_schedule_for(&self.db, "session").await.id;
        let template = id_of(
            &self
                .step(
                    "POST",
                    "/api/session-templates",
                    json!({"schedule_id": schedule, "name": "Clinic", "created_by": "Clerk A"}),
                )
                .await,
        );
        let version = json!({"weekday": 1, "start_time": "09:00", "slot_minutes": 20, "effective_from": day(2), "proposed_by": "Clerk A",
            "lines": [{"slot_type": "new", "slots": 2}]});
        self.step(
            "POST",
            &format!("/api/session-templates/{template}/versions"),
            version,
        )
        .await;
        self.step(
            "POST",
            &format!("/api/session-templates/{template}/versions/1/approve"),
            json!({"approved_by": "Dr B"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/session-templates/{template}/generate"),
            json!({"from": day(3), "to": day(16), "generated_by": "Clerk A"}),
        )
        .await;
    }

    async fn one(&self, sql: &str) -> Uuid {
        match self.db.one(Stmt::text(format!("{sql} LIMIT 1"))).await {
            Ok(Some(r)) => r.col("id").unwrap(),
            other => {
                self.problem(format!("fixture {sql}: {:?}", other.map(|_| "no row")));
                Uuid::nil()
            }
        }
    }

    async fn referrals_and_waits(&mut self, person: Uuid) {
        let refer = async |run: &mut Run| {
            id_of(
                &run.step(
                    "POST",
                    "/api/referrals",
                    json!({"person_id": person, "source": "gp", "target_service": "wait-svc"}),
                )
                .await,
            )
        };
        let r = refer(self).await;
        let suspicion = json!({"condition": "diabetes", "suspected_on": day(-3), "suspected_by": "Dr A", "recorded_by": "Clerk A"});
        let s = id_of(
            &self
                .step("POST", &format!("/api/referrals/{r}/suspicions"), suspicion)
                .await,
        );
        self.step(
            "POST",
            &format!("/api/suspicions/{s}/amend"),
            json!({"reason": "typing error", "amended_by": "Clerk A", "suspected_by": "Dr B"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/suspicions/{s}/stop"),
            json!({"reason": "downgraded", "stopped_on": day(-1), "stopped_by": "Dr A"}),
        )
        .await;
        self.step("POST", &format!("/api/referrals/{r}/waitlist"), json!({}))
            .await;
        let entry = self.one("SELECT id FROM waitlist_entries").await;
        self.step(
            "PUT",
            &format!("/api/waitlist/{entry}/clinical-priority"),
            json!({"clinical_priority": "P3", "review_by": day(30), "set_by": "Dr A"}),
        )
        .await;
        self.step(
            "PUT",
            &format!("/api/waitlist/{entry}/follow-up-target"),
            json!({"target_date": day(30), "set_by": "Dr A"}),
        )
        .await;
        let slot = self.slot("wait-svc", 400).await;
        self.step(
            "POST",
            &format!("/api/waitlist/{entry}/book"),
            json!({"slot_id": slot}),
        )
        .await;
        let r = refer(self).await;
        self.step(
            "POST",
            &format!("/api/referrals/{r}/triage"),
            json!({"outcome": "returned_with_advice", "triaged_by": "Dr A"}),
        )
        .await;
        let r = refer(self).await;
        self.step(
            "POST",
            &format!("/api/referrals/{r}/close"),
            json!({"reason": "duplicate"}),
        )
        .await;
        let r = refer(self).await;
        self.slot("wait-svc", 420).await;
        self.step(
            "POST",
            &format!("/api/referrals/{r}/book-first-available"),
            Value::Null,
        )
        .await;
        let entry = id_of(&self.step("POST", "/api/waitlist", json!({"person_id": person, "target_service": "other-svc", "priority": "routine"})).await);
        self.step("DELETE", &format!("/api/waitlist/{entry}"), Value::Null)
            .await;

        let path = id_of(
            &self
                .step(
                    "POST",
                    "/api/rtt/start",
                    json!({"person_id": person, "target_service": "rtt-svc"}),
                )
                .await,
        );
        let check = self
            .step(
                "POST",
                &format!("/api/pathways/{path}/still-needed-checks"),
                json!({"asked_by": "Nurse A"}),
            )
            .await;
        let check = check["check_id"]
            .as_str()
            .map_or_else(|| id_of(&check), str::to_string);
        self.step(
            "POST",
            &format!("/api/still-needed-checks/{check}/answer"),
            json!({"answer": "still_needed", "recorded_by": "Nurse A"}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/rtt/{path}/pause"),
            json!({"reason": "patient_choice"}),
        )
        .await;
        self.step("POST", &format!("/api/rtt/{path}/resume"), Value::Null)
            .await;
        self.step(
            "POST",
            &format!("/api/rtt/{path}/stop"),
            json!({"reason": "treatment_started"}),
        )
        .await;
    }

    async fn standby_and_open_doors(&mut self, person: Uuid) {
        let slot = self.slot("standby-svc", 60).await;
        let standby =
            json!({"person_id": person, "service_type": "standby-svc", "short_notice_ok": true});
        let s = id_of(&self.step("POST", "/api/standby", standby.clone()).await);
        self.step(
            "POST",
            &format!("/api/standby/{s}/book"),
            json!({"slot_id": slot}),
        )
        .await;
        let s = id_of(&self.step("POST", "/api/standby", standby).await);
        self.step("DELETE", &format!("/api/standby/{s}"), Value::Null)
            .await;

        let pifu = json!({"service_type": "pifu-svc", "conditions": "Ring us if it gets worse.", "expires_at": at(2000), "opened_by": "Dr A"});
        let p = id_of(
            &self
                .step("POST", &format!("/api/patients/{person}/pifu"), pifu)
                .await,
        );
        let q = id_of(
            &self
                .step(
                    "POST",
                    &format!("/api/pifu/{p}/request"),
                    json!({"channel": "phone"}),
                )
                .await,
        );
        self.step(
            "POST",
            &format!("/api/pifu/requests/{q}/handle"),
            json!({"handled_by": "Clerk A"}),
        )
        .await;
        self.sql(
            "UPDATE pifu_episodes SET opened_at = now() - interval '9 days', expires_at = now() - interval '1 day'",
            vec![],
        )
        .await;
        self.step(
            "POST",
            &format!("/api/pifu/{p}/review"),
            json!({"decision": "discharge", "reviewed_by": "Dr A"}),
        )
        .await;
    }

    async fn settings(&mut self, person: Uuid) {
        self.step(
            "PUT",
            "/api/admin/messaging/pause",
            json!({"reason": "test"}),
        )
        .await;
        self.step("DELETE", "/api/admin/messaging/pause", Value::Null)
            .await;
        let hook = json!({"topic": "appointment", "endpoint": "http://localhost:9/hook", "created_by": "Admin A"});
        let s = id_of(&self.step("POST", "/api/admin/subscriptions", hook).await);
        self.step(
            "DELETE",
            &format!("/api/admin/subscriptions/{s}"),
            Value::Null,
        )
        .await;
        for what in ["replay", "skip"] {
            let id = Uuid::new_v4();
            self.sql("INSERT INTO outbox_dead_letters (id, original_id, event_type, payload, created_at, retry_count, last_error) VALUES ($1, $1, 'X', '{}'::jsonb, now(), 3, 'x')", vec![id.into()]).await;
            self.step(
                "POST",
                &format!("/api/admin/outbox/dead-letters/{id}/{what}"),
                json!({}),
            )
            .await;
        }
        let limits =
            json!({"target": 0.8, "tolerance": 0.9, "escalate_beyond": 0.95, "set_by": "Admin A"});
        self.step("PUT", "/api/tolerances/bed_occupancy", limits)
            .await;
        self.step("DELETE", "/api/tolerances/bed_occupancy", Value::Null)
            .await;
        let alert = Uuid::new_v4();
        self.sql("INSERT INTO tolerance_alerts (id, metric, scope_kind, scope_key, value, target, tolerance, escalate_beyond) VALUES ($1, 'bed_occupancy', 'all', '', 1, 0.8, 0.9, 0.95)", vec![alert.into()]).await;
        self.step(
            "POST",
            &format!("/api/tolerance-alerts/{alert}/acknowledge"),
            json!({"acknowledged_by": "Nurse A"}),
        )
        .await;
        self.step(
            "PUT",
            "/api/noshow/rollout/clinic",
            json!({"stage": "shadow", "changed_by": "Dr A", "note": "start"}),
        )
        .await;
        for kind in ["fairness", "clinical_safety"] {
            let review = json!({"kind": kind, "outcome": "approved", "reviewer": "Dr A", "notes": "Looked at the misses for each group and found no difference."});
            self.step("POST", "/api/noshow/reviews", review).await;
        }
        let csv = "postcode,quintile\nAB1 2CD,3\n";
        self.raw(
            "PUT",
            "/api/analytics/deprivation-lookup?dataset=d&loaded_by=Clerk",
            "text/csv",
            csv,
            |s, _| s < 300,
        )
        .await;
        let view = id_of(
            &self
                .step("POST", "/api/work-views", json!({"name": "Mine"}))
                .await,
        );
        self.step(
            "PUT",
            &format!("/api/work-views/{view}/share"),
            json!({"role": "clerk"}),
        )
        .await;
        self.step("DELETE", &format!("/api/work-views/{view}"), Value::Null)
            .await;
        self.step("POST", "/api/tolerances/evaluate", Value::Null)
            .await;
        self.step(
            "POST",
            "/api/audit/reads",
            json!({ "page": "/rtt", "returned": 3 }),
        )
        .await;
        let _ = person;
    }
}

/// An HL7 v2 message for a patient known by `mrn` in the sending hospital.
fn hl7(event: &str, mrn: &str, rest: &str) -> String {
    format!(
        "MSH|^~\\&|EMR|WARDS|PAS|HOSP|20261117120000||{event}|{}|P|2.5\r{}{rest}",
        Uuid::new_v4().simple(),
        if mrn.is_empty() {
            String::new()
        } else {
            format!("PID|1||{mrn}^^^HOSP^MR||Lovelace^Ada||19900115|F\r")
        },
    )
}

impl Run {
    async fn hl7(&mut self, route: &str, event: &str, mrn: &str, rest: &str) {
        let uri = format!("/api/hl7/v2/{route}");
        let body = hl7(event, mrn, rest);
        self.raw("POST", &uri, "application/hl7-v2", &body, |s, t| {
            s < 300 && t.contains("MSA|AA")
        })
        .await;
    }

    async fn messages(&mut self, person: Uuid) {
        let now = at(0);
        let variant = |locale: &str| json!({"locale": locale, "subject": "s", "body_tera": "Hi"});
        for name in ["wording_a", "wording_b"] {
            let group = json!({"name": name, "variants": [variant("en-001"), variant("cy-001")], "channels": ["sms", "print", "whatsapp"], "required_variables": []});
            self.step("POST", "/api/letter-template-groups", group)
                .await;
        }
        let mut template = json!({"id": Uuid::new_v4(), "name": "T", "subject": "s", "body_tera": "Hello", "required_variables": [],
            "channels": ["print", "sms", "portal", "whatsapp"], "active": false, "locale": "en-001", "created_at": now, "updated_at": now});
        self.step("POST", "/api/letter-templates", template.clone())
            .await;
        let t = template["id"].as_str().unwrap().to_string();
        template["subject"] = "changed".into();
        self.step("PUT", &format!("/api/letter-templates/{t}"), template)
            .await;
        self.step(
            "PUT",
            "/api/letter-templates/kinds/wording_a",
            json!({"kind": "survey"}),
        )
        .await;
        self.step(
            "PUT",
            "/api/letter-templates/kinds/wording_a",
            json!({"kind": null}),
        )
        .await;
        let approval = json!({"provider_template_id": "p1", "approved_by": "Dr A"});
        self.step(
            "PUT",
            &format!("/api/letter-templates/{t}/whatsapp-approval"),
            approval,
        )
        .await;
        self.step(
            "DELETE",
            &format!("/api/letter-templates/{t}/whatsapp-approval"),
            Value::Null,
        )
        .await;
        let trial = json!({"template_name": "wording_a", "variants": {"A": "wording_a", "B": "wording_b"}, "started_by": "Dr A"});
        let e = id_of(&self.step("POST", "/api/experiments", trial).await);
        self.step(
            "POST",
            &format!("/api/experiments/{e}/stop"),
            json!({"stopped_by": "Dr A"}),
        )
        .await;

        let t = self
            .one("SELECT id FROM letter_templates WHERE name = 'wording_a' AND locale = 'en-001'")
            .await
            .to_string();
        let letter = json!({"template_id": t, "person_id": person, "channel": "print"});
        for what in ["sent", "failed", "returned"] {
            let l = id_of(
                &self
                    .step("POST", "/api/letters/generate", letter.clone())
                    .await,
            );
            if what == "returned" {
                self.step(
                    "POST",
                    "/api/print-batches",
                    json!({"created_by": "Clerk A"}),
                )
                .await;
                let batch = self.one("SELECT id FROM print_batches").await;
                self.step(
                    "POST",
                    &format!("/api/print-batches/{batch}/sent"),
                    json!({"sent_by": "Clerk A"}),
                )
                .await;
            }
            self.step(
                "POST",
                &format!("/api/letters/{l}/{what}"),
                if what == "returned" {
                    json!({"reason": "gone_away"})
                } else {
                    Value::Null
                },
            )
            .await;
        }
        let l = Uuid::new_v4();
        self.sql("INSERT INTO generated_letters (id, template_id, person_id, rendered_subject, rendered_body, channel, status, sent_at, created_at, updated_at) \
                  VALUES ($1, $2::uuid, $3, 's', 'b', 'sms', 'sent', now(), now(), now())", vec![l.into(), t.into(), person.into()]).await;
        let receipt =
            json!({"carrier": "c", "receipt_id": "r1", "letter_id": l, "event": "bounced"});
        self.step("POST", "/api/write-back/receipts", receipt).await;
        self.step(
            "POST",
            &format!("/api/contact-problems/{person}/resolve"),
            json!({"resolved_by": "Clerk A"}),
        )
        .await;
        self.step(
            "POST",
            "/api/write-back/texts",
            json!({"message_id": "t1", "from": "+447700900999", "body": "who is this"}),
        )
        .await;
        let text = self.one("SELECT id FROM inbound_texts").await;
        self.step(
            "POST",
            &format!("/api/inbound-texts/{text}/handled"),
            Value::Null,
        )
        .await;
        self.step(
            "POST",
            "/api/write-back/texts",
            json!({"message_id": "t2", "from": "+447700900999", "body": "STOP"}),
        )
        .await;
        let a = self.booked(person, "msg-svc", 240).await;
        let reply = json!({"message_id": "m1", "action": "confirm", "appointment_id": a, "person_id": person});
        self.raw(
            "POST",
            "/api/write-back/batch",
            "application/json",
            &json!([reply]).to_string(),
            |s, t| s == 200 && t.contains("\"error\":null"),
        )
        .await;
        self.sql("INSERT INTO staff_call_tasks (id, appointment_id, person_id, reason, due_at) VALUES ($1, $2, $3, 'high_risk', now())",
            vec![Uuid::new_v4().into(), a.into(), person.into()]).await;
        let task = self
            .one("SELECT id FROM staff_call_tasks WHERE reason = 'high_risk'")
            .await;
        self.step(
            "POST",
            &format!("/api/staff-call-tasks/{task}/outcome"),
            json!({"outcome": "reached"}),
        )
        .await;
        self.interpreter(person, a).await;
    }

    async fn interpreter(&mut self, person: Uuid, a: Uuid) {
        self.sql("INSERT INTO interpreter_requests (id, appointment_id, person_id, kind) VALUES ($1, $2, $3, 'bsl') ON CONFLICT DO NOTHING",
            vec![Uuid::new_v4().into(), a.into(), person.into()]).await;
        let i = self
            .one("SELECT id FROM interpreter_requests WHERE status = 'requested'")
            .await;
        self.step(
            "POST",
            &format!("/api/interpreter-requests/{i}/confirm"),
            json!({"confirmed_by": "Clerk A"}),
        )
        .await;
        let c = Uuid::new_v4();
        self.sql("INSERT INTO interpreter_cancellations (id, appointment_id, person_id, kind, booked_by, starts_at) VALUES ($1, $2, $3, 'bsl', 'Clerk A', now() + interval '1 day')",
            vec![c.into(), a.into(), person.into()]).await;
        self.step(
            "POST",
            &format!("/api/interpreter-requests/to-cancel/{c}/done"),
            json!({"done_by": "Clerk A"}),
        )
        .await;
    }

    async fn links_and_offers(&mut self, person: Uuid) {
        let mut tokens = vec![];
        for _ in 0..3 {
            let a = self.booked(person, "link-svc", 340).await;
            let token =
                patient_administration_system::reply_links::mint(&self.db, a, person, at(300))
                    .await
                    .unwrap();
            let free = self.slot("link-svc", 350).await;
            self.sql("UPDATE slots SET schedule_id = (SELECT s.schedule_id FROM slots s JOIN appointments a ON a.slot_id = s.id WHERE a.id = $1) WHERE id = $2",
                vec![a.into(), free.into()]).await;
            tokens.push((a, token, free));
        }
        self.step(
            "POST",
            &format!("/api/reply-links/{}/confirm", tokens[0].1),
            json!({}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/reply-links/{}/reschedule", tokens[1].1),
            json!({}),
        )
        .await;
        self.step(
            "POST",
            &format!("/api/reply-links/{}/rebook", tokens[1].1),
            json!({"slot_id": tokens[1].2}),
        )
        .await;
        self.step(
            "POST",
            "/api/write-back/ivr/menu",
            json!({"token": tokens[2].1}),
        )
        .await;
        self.step(
            "POST",
            "/api/write-back/ivr/press",
            json!({"token": tokens[2].1, "state": "menu", "digit": "1"}),
        )
        .await;
        let (a, _, free) = tokens[2].clone();
        let offer = Uuid::new_v4();
        self.sql("INSERT INTO rebook_offers (id, appointment_id, person_id, slot_ids, expires_at) VALUES ($1, $2, $3, jsonb_build_array($4::text), now() + interval '1 day')",
            vec![offer.into(), a.into(), person.into(), free.to_string().into()]).await;
        self.step(
            "POST",
            &format!("/api/appointments/{a}/rebook"),
            json!({"offer_id": offer, "slot_id": free}),
        )
        .await;

        for action in ["decline", "accept"] {
            let (first, waiting) = (Uuid::new_v4(), Uuid::new_v4());
            let service = format!("offer-{action}");
            let a = self.booked(first, &service, 100).await;
            let entry =
                json!({"person_id": waiting, "service_type": service, "short_notice_ok": true});
            self.step("POST", "/api/standby", entry).await;
            self.step("POST", &format!("/api/appointments/{a}/cancel"), json!({}))
                .await;
            let release = self
                .one("SELECT id FROM slot_releases WHERE status = 'open' ORDER BY created_at DESC")
                .await;
            if action == "decline" {
                self.step(
                    "POST",
                    &format!("/api/slot-releases/{release}/offer"),
                    Value::Null,
                )
                .await;
                self.sql("UPDATE slot_offers SET status = 'expired'", vec![])
                    .await;
                self.sql("DELETE FROM slot_offers", vec![]).await;
            }
            let (_, token) = self
                .state
                .backfill
                .offer_next(release)
                .await
                .unwrap()
                .expect("an offer");
            self.step(
                "POST",
                &format!("/api/offer-links/{token}/{action}"),
                Value::Null,
            )
            .await;
        }
    }

    async fn validation_and_work(&mut self) {
        let mut items = vec![];
        for n in 0..3 {
            self.sql("INSERT INTO rtt_pathways (id, person_id, target_service, started_at, created_at, updated_at) \
                      VALUES ($1, $2, 'val-svc', now() - interval '300 days', now(), now())", vec![Uuid::new_v4().into(), Uuid::new_v4().into()]).await;
            self.sql("INSERT INTO rtt_clock_events (id, pathway_id, kind, event_at, created_at) \
                      SELECT gen_random_uuid(), id, 'started', started_at, now() FROM rtt_pathways p \
                      WHERE NOT EXISTS (SELECT 1 FROM rtt_clock_events e WHERE e.pathway_id = p.id)", vec![]).await;
            let start = json!({"name": format!("c{n}"), "started_by": "Clerk A", "service_type": "val-svc", "min_weeks": 1});
            let c = id_of(&self.step("POST", "/api/validation-campaigns", start).await);
            let item = self
                .one(&format!(
                    "SELECT id FROM validation_items WHERE campaign_id::text = '{c}'"
                ))
                .await;
            items.push(format!("/api/validation-campaigns/{c}/items/{item}"));
            self.step(
                "POST",
                &format!("{}/asked", items[n]),
                json!({"asked_by": "Clerk A", "channel": "phone"}),
            )
            .await;
        }
        self.step(
            "POST",
            &format!("{}/answer", items[0]),
            json!({"answer": "no_longer_needed", "recorded_by": "Clerk A"}),
        )
        .await;
        self.step(
            "POST",
            &format!("{}/decision", items[0]),
            json!({"decision": "remove", "decided_by": "Dr A"}),
        )
        .await;
        self.step(
            "POST",
            &format!("{}/reinstate", items[0]),
            json!({"reinstated_by": "Dr A"}),
        )
        .await;
        self.sql(
            "UPDATE validation_campaigns SET reply_by = current_date - 1",
            vec![],
        )
        .await;
        self.step(
            "POST",
            &format!("{}/letter-sent", items[1]),
            json!({"sent_by": "Clerk A"}),
        )
        .await;

        self.sql(
            "UPDATE work_items SET status = 'closed', closed_at = now()",
            vec![],
        )
        .await;
        let person = Uuid::new_v4();
        let a = self.booked(person, "work-svc", 100).await;
        let call = "INSERT INTO staff_call_tasks (id, appointment_id, person_id, reason, due_at) VALUES ($1, $2, $3, 'high_risk', now())";
        self.sql(call, vec![Uuid::new_v4().into(), a.into(), person.into()])
            .await;
        patient_administration_system::work_queue::WorkQueueService::new(self.db.clone())
            .sync(Timestamp::now())
            .await
            .unwrap();
        let w = self
            .one("SELECT id FROM work_items WHERE status = 'open'")
            .await;
        self.step("POST", &format!("/api/work-items/{w}/claim"), Value::Null)
            .await;
        self.step("POST", &format!("/api/work-items/{w}/release"), Value::Null)
            .await;
        self.step(
            "POST",
            &format!("/api/work-items/{w}/assign"),
            json!({"to": "Nurse Test"}),
        )
        .await;
        self.step("POST", &format!("/api/work-items/{w}/release"), Value::Null)
            .await;
        self.step("POST", "/api/work-queues/booking/next", Value::Null)
            .await;
        self.sql(
            "UPDATE staff_call_tasks SET call_outcome = 'no_answer', handled_at = now() WHERE appointment_id = $1",
            vec![a.into()],
        )
        .await;
        patient_administration_system::work_queue::WorkQueueService::new(self.db.clone())
            .sync(Timestamp::now())
            .await
            .unwrap();
        let w = self
            .one("SELECT id FROM work_items WHERE status = 'open' AND kind = 'unreached'")
            .await;
        self.step(
            "POST",
            &format!("/api/work-items/{w}/phone-outcome"),
            json!({"outcome": "reached"}),
        )
        .await;
    }

    async fn hl7_messages(&mut self) {
        self.hl7(
            "mfn-location",
            "MFN^M05",
            "",
            "MFI|LOC|||UPD|AL\rMFE|MAD||20261116|W1\rLOC|^R1^MF1|Bed name\r",
        )
        .await;
        for (n, bed) in ["10", "11", "12"].into_iter().enumerate() {
            let now = at(0);
            let (f, w, r) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
            let named = |id: Uuid, code: String| json!({"id": id, "name": code, "code": code, "active": true, "created_at": now, "updated_at": now});
            let mut v = named(f, format!("HF{n}"));
            v["address"] = json!({"line1": "1 Road", "city": "Town", "postal_code": "AB1 2CD", "country": "XX"});
            self.step("POST", "/api/facilities", v).await;
            let mut v = named(w, format!("HW{n}"));
            v["facility_id"] = json!(f);
            v["capacity"] = 1.into();
            self.step("POST", "/api/wards", v).await;
            let mut v = named(r, format!("HR{n}"));
            v["ward_id"] = json!(w);
            self.step("POST", "/api/rooms", v).await;
            self.step("POST", "/api/beds", json!({"id": Uuid::new_v4(), "room_id": r, "name": bed, "code": bed, "status": "available",
                "closure_pending": false, "created_at": now, "updated_at": now})).await;
        }
        let (one, two) = ("PV1|1|I|HW0^HR0^10\r", "PV1|1|I|HW1^HR1^11|||HW0^HR0^10\r");
        self.hl7("register", "ADT^A04", "H1", "PV1|1|O\r").await;
        self.hl7("update", "ADT^A08", "H1", "PV1|1|O\r").await;
        self.hl7("pre-admit", "ADT^A05", "H2", one).await;
        self.hl7("cancel-pre-admit", "ADT^A38", "H2", one).await;
        self.hl7("admit", "ADT^A01", "H2", one).await;
        self.hl7("transfer", "ADT^A02", "H2", two).await;
        self.hl7("cancel-transfer", "ADT^A12", "H2", one).await;
        self.hl7("leave-start", "ADT^A21", "H2", one).await;
        self.hl7("leave-end", "ADT^A22", "H2", one).await;
        self.hl7("discharge", "ADT^A03", "H2", one).await;
        self.sql(
            "UPDATE beds SET status = 'available' WHERE status = 'cleaning'",
            vec![],
        )
        .await;
        self.hl7("cancel-discharge", "ADT^A13", "H2", one).await;
        self.hl7("change-to-outpatient", "ADT^A07", "H2", "PV1|1|O\r")
            .await;
        self.sql(
            "UPDATE beds SET status = 'available' WHERE status = 'cleaning'",
            vec![],
        )
        .await;
        self.hl7("change-to-inpatient", "ADT^A06", "H2", one).await;
        self.hl7("cancel-admit", "ADT^A11", "H2", one).await;
        self.hl7("patient", "ADT^A28", "H3", "").await;
        self.hl7("update-person", "ADT^A31", "H3", "").await;
        self.hl7(
            "dft",
            "DFT^P03",
            "H3",
            "FT1|1|||20261116100000||CG|C1^Consult|Consultation|||25.00^GBP\r",
        )
        .await;
        let (one_day, next_day) = (day(90).replace('-', ""), day(91).replace('-', ""));
        let sch = |start: &str| {
            format!("SCH|HA1|HA1|||||visit||30|min|^^^{start}00^{one_day}093000\rAIS|1||hl7-svc\r")
        };
        self.hl7(
            "schedule-book",
            "SIU^S12",
            "H3",
            &sch(&format!("{one_day}0900")),
        )
        .await;
        self.hl7(
            "schedule-reschedule",
            "SIU^S13",
            "H3",
            &sch(&format!("{one_day}0910")),
        )
        .await;
        self.hl7(
            "schedule-modify",
            "SIU^S14",
            "H3",
            &sch(&format!("{one_day}0910")),
        )
        .await;
        self.hl7(
            "schedule-cancel",
            "SIU^S15",
            "H3",
            &sch(&format!("{one_day}0910")),
        )
        .await;
        self.hl7(
            "schedule-book",
            "SIU^S12",
            "H3",
            &sch(&format!("{next_day}0900")),
        )
        .await;
        self.hl7(
            "schedule-delete",
            "SIU^S17",
            "H3",
            &sch(&format!("{next_day}0900")),
        )
        .await;
        let batch = format!(
            "BHS|^~\\&|EMR|WARDS|PAS|HOSP|20261117120000\r{}BTS|1\r",
            hl7("SIU^S12", "H3", &sch(&format!("{next_day}0900")))
        );
        self.raw(
            "POST",
            "/api/hl7/v2/batch",
            "application/hl7-v2",
            &batch,
            |s, t| s < 300 && t.contains("MSA|AA"),
        )
        .await;
        self.hl7(
            "schedule-no-show",
            "SIU^S26",
            "H3",
            &sch(&format!("{next_day}0900")),
        )
        .await;
        // FND-117: person-service has merged them by the time our part fails, and the same message again finishes it.
        let ok = |s: u16, t: &str| s < 300 && t.contains("MSA|AA");
        let mut accepted = false;
        for (from, first) in [("H1", true), ("H1", false)] {
            let body = hl7("ADT^A40", "H3", &format!("MRG|{from}^^^HOSP^MR\r"));
            let (uri, kind) = ("/api/hl7/v2/merge", "application/hl7-v2");
            if first {
                accepted = self.refused("POST", uri, kind, &body, ok).await;
            } else {
                self.control("POST", uri, kind, &body, ok, accepted).await;
            }
        }
    }

    async fn fhir(&mut self, person: Uuid) {
        let doctor = Uuid::new_v4();
        let schedule = json!({"resourceType": "Schedule", "actor": [{"reference": format!("Practitioner/{doctor}")}]});
        let s = id_of(&self.step("POST", "/fhir/Schedule", schedule.clone()).await);
        let slot = |start: Timestamp| {
            json!({"resourceType": "Slot", "schedule": {"reference": format!("Schedule/{s}")}, "status": "free",
            "start": start, "end": start + SignedDuration::from_mins(30)})
        };
        let l = id_of(&self.step("POST", "/fhir/Slot", slot(at(700))).await);
        self.step("PUT", &format!("/fhir/Slot/{l}"), slot(at(710)))
            .await;
        self.step("DELETE", &format!("/fhir/Slot/{l}"), Value::Null)
            .await;
        self.step("PUT", &format!("/fhir/Schedule/{s}"), schedule.clone())
            .await;
        self.step("POST", "/fhir/Slot", slot(at(720))).await;
        let find = json!({"resourceType": "Parameters", "parameter": [
            {"name": "start", "valueDateTime": at(715)}, {"name": "end", "valueDateTime": at(730)},
            {"name": "practitioner", "valueReference": {"reference": format!("Practitioner/{doctor}")}},
            {"name": "patient-reference", "valueReference": {"reference": format!("Patient/{person}")}}]});
        let found = self.step("POST", "/fhir/r4/Appointment/$find", find).await;
        let proposed = found["entry"][0]["resource"]["id"]
            .as_str()
            .unwrap_or("none")
            .to_string();
        let reference = json!({"resourceType": "Parameters", "parameter": [
            {"name": "appointment-reference", "valueReference": {"reference": format!("Appointment/{proposed}")}}]});
        self.step("POST", "/fhir/r4/Appointment/$hold", reference.clone())
            .await;
        self.step("POST", "/fhir/r4/Appointment/$book", reference)
            .await;
        let empty = id_of(&self.step("POST", "/fhir/Schedule", schedule.clone()).await);
        self.step("DELETE", &format!("/fhir/Schedule/{empty}"), Value::Null)
            .await;
        let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
            {"resource": schedule, "request": {"method": "POST", "url": "Schedule"}}]});
        self.step("POST", "/fhir", bundle).await;
    }
}

impl Run {
    /// That the walk was about patients who had refused, and was not passed by a refusal that never took hold.
    async fn the_refusals_held(&self, person: Uuid) {
        use patient_administration_system::models::consent::ConsentType;
        use patient_administration_system::privacy::consent::has_consent;
        for kind in [ConsentType::DataSharing, ConsentType::DataProcessing] {
            if has_consent(&self.db, person, kind).await.unwrap() {
                self.problem(format!("{person} still has a {kind:?} consent"));
            }
        }
        let without = self
            .db
            .count(Stmt::text(
                "SELECT count(DISTINCT person_id) AS n FROM appointments a WHERE NOT EXISTS \
                 (SELECT 1 FROM consents c WHERE c.person_id = a.person_id AND c.consent_type = 'data_sharing' AND c.status = 'revoked')",
            ))
            .await
            .unwrap();
        if without > 0 {
            self.problem(format!(
                "{without} patients with a visit had refused nothing"
            ));
        }
    }

    async fn merges_and_jobs(&mut self, person: Uuid) {
        self.step("POST", "/api/noshow/recalculate", Value::Null)
            .await;
        // The person every other step was about, and a worker with a clinic: there is something to move.
        let worker = self
            .one("SELECT owner_id AS id FROM schedules WHERE owner_kind = 'practitioner'")
            .await;
        for (kind, source) in [("person", person), ("worker", worker)] {
            let merge = json!({"source_id": source, "target_id": Uuid::new_v4(), "event_id": Uuid::new_v4()});
            self.step("POST", &format!("/api/upstream/{kind}-merged"), merge)
                .await;
        }
        let job = Uuid::new_v4();
        self.sql("INSERT INTO export_jobs (id, kind, requested_by, request, params, status, transaction_time) \
                  VALUES ($1, 'fhir_bulk', 'Nurse Test', '/fhir/$export', '{}', 'queued', now())", vec![job.into()]).await;
        self.step(
            "DELETE",
            &format!("/fhir/$export-status/{job}"),
            Value::Null,
        )
        .await;
        self.step("POST", "/api/analytics/demographics/refresh", Value::Null)
            .await;
    }
}

async fn run(url: &str, all_refuse: bool) -> Vec<String> {
    let db = connect(url).await.unwrap();
    migration::up(&db).await.unwrap();
    let (person, proxy) = (Uuid::new_v4(), Uuid::new_v4());
    let stub = Arc::new(StubPersonClient::new());
    for id in [person, proxy] {
        let data = json!({"birth_date": "1980-01-02", "name": {"given": "Ada", "family": "Lovelace"}, "telecom": [{"system": "phone", "value": "+447700900123"}],
            "addresses": [{"line": ["1 Road"], "city": "Town", "postal_code": "AB1 2CD"}]});
        stub.insert(Person {
            id,
            data: data.as_object().unwrap().clone(),
        });
    }
    let state = common::build_state(url)
        .await
        .with_person_client(stub)
        .with_worker_client(Arc::new(StubWorkerClient::new()))
        .with_sms_provider(Arc::new(
            patient_administration_system::communication::LogSmsProvider,
        ));
    db.batch(TRIGGERS).await.unwrap();
    let doc = serde_json::to_value(
        <patient_administration_system::api::openapi::ApiDoc as utoipa::OpenApi>::openapi(),
    )
    .unwrap();
    let mut routes = BTreeSet::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in ["post", "put", "patch", "delete"] {
            if item.get(method).is_some() {
                routes.insert(format!("{} {path}", method.to_uppercase()));
            }
        }
    }
    let app = patient_administration_system::api::rest::router(state.clone()).merge(
        patient_administration_system::api::fhir::fhir_router(state.clone()),
    );
    let mut r = Run {
        state,
        app,
        db,
        routes,
        called: BTreeSet::new(),
        changed: BTreeSet::new(),
        problems: std::sync::Mutex::default(),
        slots: 0.into(),
        all_refuse,
    };
    r.places_and_admissions(person).await;
    r.encounters_and_money(person).await;
    r.the_patients_choices(person, proxy).await;
    r.appointments(person).await;
    r.clinics(person).await;
    r.referrals_and_waits(person).await;
    r.standby_and_open_doors(person).await;
    r.settings(person).await;
    r.messages(person).await;
    r.links_and_offers(person).await;
    r.validation_and_work().await;
    r.hl7_messages().await;
    r.fhir(person).await;
    r.merges_and_jobs(person).await;
    if all_refuse {
        r.the_refusals_held(person).await;
    }
    let skipped: BTreeSet<String> = NOT_CALLED
        .iter()
        .map(|(route, _)| route.to_string())
        .collect();
    let mut problems = r.problems.lock().unwrap().clone();
    for route in r
        .routes
        .iter()
        .filter(|x| !r.called.contains(*x) && !skipped.contains(*x))
    {
        problems.push(format!(
            "{route}: not called, and no reason given in NOT_CALLED"
        ));
    }
    for route in r.called.difference(&r.changed) {
        if !CHANGE_NOTHING.contains(&route.as_str()) {
            problems.push(format!("{route}: the control changed nothing"));
        }
    }
    for route in skipped
        .iter()
        .filter(|x| r.called.contains(*x) || !r.routes.contains(*x))
    {
        problems.push(format!(
            "{route}: in NOT_CALLED, but it is called or is no route"
        ));
    }
    r.db.close().await;
    r.state.db.close().await;
    problems
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn no_route_keeps_a_change_whose_audit_row_is_refused() {
    walk(false).await;
}

/// FR-278. A patient's refusal to have the record disclosed, or of any other consent, stops no write by staff.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_write_works_for_a_patient_who_has_refused_disclosure() {
    walk(true).await;
}

/// Call every route in a database of its own, and fail with whatever was wrong.
async fn walk(all_refuse: bool) {
    let secret = std::str::from_utf8(SECRET).unwrap();
    let _env = [
        ("PERSON_SERVICE_WEBHOOK_SECRET", secret),
        ("WORKER_SERVICE_WEBHOOK_SECRET", secret),
        ("PAS_NOSHOW_SCORE", "true"),
        // Without these, and a carrier, no offer of a freed slot is made (FR-298), whatever the hour.
        ("PAS_LINK_BASE_URL", "https://pas.test"),
        ("PAS_QUIET_HOURS", "off"),
    ]
    .map(|(name, value)| {
        let was = common::RestoreEnv::new(name);
        // SAFETY: the tests that change the environment run one at a time (`--test-threads=1` or a process each).
        unsafe { std::env::set_var(name, value) };
        was
    });
    let url = common::database_url().unwrap();
    let admin = connect(&url).await.unwrap();
    let name = format!("pas_fnd28_{}", Uuid::new_v4().simple());
    admin
        .batch(&format!("CREATE DATABASE {name}"))
        .await
        .unwrap();
    let own = common::with_database(&url, &name);
    let problems = tokio::spawn(async move { run(&own, all_refuse).await }).await;
    admin
        .batch(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .await
        .unwrap();
    let problems = problems.unwrap();
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
