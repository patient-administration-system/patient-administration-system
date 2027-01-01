//! OEMR-2 (FR-238): a subject access export of everything PAS holds about one person. Another person's rows never
//! appear, a credential column is left out, a person named as someone else's proxy sees that row, and the export is
//! audited with its count. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::router;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use tower::ServiceExt;
use uuid::Uuid;

/// A few rows about `person`, across tables reached directly, by subject and by credential.
async fn rows_about(db: &Pool, person: Uuid) {
    for stmt in [
        Stmt::new(
            "INSERT INTO support_flags (id, person_id, kind, created_by) VALUES ($1, $2, 'needs_support_call', 'test')",
            [Uuid::new_v4().into(), person.into()],
        ),
        Stmt::new(
            "INSERT INTO message_optouts (id, subject, channel, source) VALUES ($1, $2, 'sms', 'staff')",
            [Uuid::new_v4().into(), format!("person:{person}").into()],
        ),
        Stmt::new(
            "INSERT INTO transport_eligibility (person_id, eligible_by, basis) VALUES ($1, 'test', 'mobility')",
            [person.into()],
        ),
        Stmt::new(
            "INSERT INTO reply_tokens (token_hash, appointment_id, person_id, expires_at) \
             VALUES ($1, $2, $3, now() + interval '1 day')",
            [
                format!("{}{}", person.simple(), Uuid::new_v4().simple()).into(),
                Uuid::new_v4().into(),
                person.into(),
            ],
        ),
    ] {
        db.run(stmt).await.expect("insert");
    }
}

async fn proxy(db: &Pool, patient: Uuid, proxy: Uuid) {
    db.run(Stmt::new(
        "INSERT INTO proxy_authorities (id, person_id, proxy_person_id, relationship, basis, scopes, recorded_by, \
         recorded_at, expires_at) VALUES ($1, $2, $3, 'carer', 'patient_consent', ARRAY['receive'], 'test', now(), \
         now() + interval '1 day')",
        [Uuid::new_v4().into(), patient.into(), proxy.into()],
    ))
    .await
    .expect("proxy");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_export_holds_the_persons_rows_and_never_anyone_elses() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let (me, other, cared_for, carer) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    rows_about(&state.db, me).await;
    rows_about(&state.db, other).await;
    // I act for one person and a different person acts for me.
    let my_carer = Uuid::new_v4();
    proxy(&state.db, cared_for, me).await;
    proxy(&state.db, me, my_carer).await;
    proxy(&state.db, other, carer).await;

    let res = app
        .clone()
        .oneshot(
            Request::get(format!("/api/patients/{me}/subject-access"))
                .header("x-user-id", "ig-officer")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = to_bytes(res.into_body(), 64 << 20).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    let data = &body["data"];

    assert_eq!(data["person_id"], me.to_string());
    for table in [
        "support_flags",
        "message_optouts",
        "transport_eligibility",
        "reply_tokens",
        "proxy_authorities_as_proxy",
    ] {
        assert_eq!(
            data["counts"][table], 1,
            "{table}: {}",
            data["tables"][table]
        );
    }
    assert_eq!(data["counts"]["proxy_authorities"], 1);
    assert_eq!(
        data["tables"]["proxy_authorities"][0]["proxy_person_id"],
        my_carer.to_string()
    );
    assert_eq!(
        data["tables"]["proxy_authorities_as_proxy"][0]["proxy_person_id"],
        me.to_string()
    );
    assert_eq!(
        data["tables"]["proxy_authorities_as_proxy"][0]["person_id"],
        cared_for.to_string()
    );
    // The credential is not a record about the person.
    assert!(
        data["tables"]["reply_tokens"][0]
            .get("token_hash")
            .is_none()
    );
    assert!(
        !text.contains(&me.simple().to_string()),
        "a token hash leaked"
    );
    assert_eq!(data["withheld_columns"]["reply_tokens"][0], "token_hash");
    // Every table the export reads answers, empty or not.
    assert_eq!(
        data["tables"].as_object().unwrap().len(),
        patient_administration_system::subject_access::SOURCES.len()
    );
    assert!(
        data["not_exported"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["reason"].as_str().is_some_and(|r| !r.is_empty()))
    );

    // Nobody else's rows, by id or by subject.
    for stranger in [other, carer] {
        assert!(
            !text.contains(&stranger.to_string()),
            "{stranger} appears in the export"
        );
    }

    // Audited as an export, with its count.
    let row = state
        .db
        .one(Stmt::new(
            "SELECT user_id, context FROM audit_log WHERE entity_type = 'patient' AND entity_id = $1 AND action = 'export'",
            [me.into()],
        ))
        .await
        .unwrap()
        .expect("an export row");
    assert_eq!(
        row.col::<Option<String>>("user_id").unwrap().as_deref(),
        Some("ig-officer")
    );
    let context: serde_json::Value = row.col("context").unwrap();
    assert_eq!(context["total"], data["total"]);
    assert_eq!(context["counts"]["support_flags"], 1);
    assert!(
        context["counts"].get("appointments").is_none(),
        "only tables that held something"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_person_with_nothing_held_gets_every_table_empty() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let nobody = Uuid::new_v4();
    let export =
        patient_administration_system::subject_access::export(&state.db, nobody, Vec::new())
            .await
            .expect("every source statement runs against the schema");
    assert_eq!(export["total"], 0);
    for (table, rows) in export["tables"].as_object().unwrap() {
        assert_eq!(rows.as_array().map(Vec::len), Some(0), "{table}");
    }
}

/// FND-29: an offer's token hash was in the export, and a STOP held against a number alone, the audit of the profile and
/// of the person's own records, and some tables that hang off an appointment or a letter were not.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn what_is_held_by_number_by_appointment_and_by_letter_is_in_the_export() {
    use patient_administration_system::upstream::{Person, StubPersonClient};
    let me = Uuid::new_v4();
    let digits = Uuid::new_v4().as_u128() % 1_000_000_000;
    let (listed, texted) = (format!("+447{digits:09}"), format!("+446{digits:09}"));
    let stub = std::sync::Arc::new(StubPersonClient::new());
    let mut data = serde_json::Map::new();
    data.insert(
        "telecom".into(),
        serde_json::json!([{ "system": "phone", "value": listed }]),
    );
    stub.insert(Person { id: me, data });
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub);
    let db = &state.db;
    let (appointment, letter) = (Uuid::new_v4(), Uuid::new_v4());
    let run = async |sql: &str, values: Vec<patient_administration_system::db::sql::Param>| {
        db.run(Stmt::new(sql, values)).await.expect("insert");
    };
    run(
        "INSERT INTO appointments (id, person_id, status, start_datetime, end_datetime, created_at, updated_at) \
         VALUES ($1, $2, 'cancelled', now(), now() + interval '1 hour', now(), now())",
        vec![appointment.into(), me.into()],
    )
    .await;
    run(
        "INSERT INTO reminder_steps (id, appointment_id, step, planned_for, outcome) VALUES ($1, $2, 'main', now(), 'sent')",
        vec![Uuid::new_v4().into(), appointment.into()],
    )
    .await;
    run(
        "INSERT INTO generated_letters (id, template_id, person_id, rendered_subject, rendered_body, channel, created_at, updated_at) \
         VALUES ($1, $1, $2, 's', 'b', 'print', now(), now())",
        vec![letter.into(), me.into()],
    )
    .await;
    run(
        "INSERT INTO inbound_texts (id, message_id, from_e164, person_id, body, intent, outcome, received_at) VALUES (gen_random_uuid(), $1, $2, $3, 'STOP', 'stop', 'stop', now())",
        vec![Uuid::new_v4().to_string().into(), texted.clone().into(), me.into()],
    )
    .await;
    for number in [&listed, &texted] {
        run(
            "INSERT INTO message_optouts (id, subject, channel, source) VALUES ($1, $2, 'sms', 'reply_stop')",
            vec![Uuid::new_v4().into(), format!("address:{number}").into()],
        )
        .await;
    }
    for (kind, id) in [("communication_profile", me), ("appointment", appointment)] {
        run(
            "INSERT INTO audit_log (id, at, entity_type, entity_id, action) VALUES ($1, now(), $2, $3, 'test')",
            vec![Uuid::new_v4().into(), kind.into(), id.into()],
        )
        .await;
    }
    let export =
        patient_administration_system::subject_access::export(db, me, vec![listed.clone()])
            .await
            .unwrap();
    for (table, n) in [
        ("message_optouts", 2),
        ("reminder_steps", 1),
        ("audit_log", 2),
        ("inbound_texts", 1),
        ("generated_letters", 1),
    ] {
        assert_eq!(
            export["counts"][table], n,
            "{table}: {}",
            export["tables"][table]
        );
    }
    assert_eq!(export["withheld_columns"]["slot_offers"][0], "token_hash");
    // The route asks person-service for the number itself.
    let res = router(state.clone())
        .oneshot(
            Request::get(format!("/api/patients/{me}/subject-access"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = to_bytes(res.into_body(), 64 << 20).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["data"]["counts"]["message_optouts"], 2);
}

/// FND-177: what was done to an admission, a proxy, a hold, an adjustment and an episode of patient-initiated follow-up
/// is audited under that record, not under the person, and was missing from the export.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_export_holds_the_audit_of_each_of_the_persons_records() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = &state.db;
    let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
    let mut mine = Vec::new();
    for person in [me, other] {
        let encounter = Uuid::new_v4();
        for (kind, sql, second) in [
            (
                "encounter",
                "INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) \
                 VALUES ($1, $2, 'inpatient', 'in_progress', now(), now(), now())",
                person,
            ),
            (
                "admission",
                "INSERT INTO admissions (id, encounter_id, bed_id, admitted_at, created_at, updated_at) \
                 SELECT $1, $2, id, now(), now(), now() FROM beds LIMIT 1",
                encounter,
            ),
            (
                "proxy_authority",
                "INSERT INTO proxy_authorities (id, person_id, proxy_person_id, relationship, basis, scopes, recorded_by, \
                 recorded_at, expires_at) VALUES ($1, $2, gen_random_uuid(), 'carer', 'patient_consent', \
                 ARRAY['receive'], 'test', now(), now() + interval '1 day')",
                person,
            ),
            (
                "record_hold",
                "INSERT INTO record_holds (id, person_id, reason, placed_by, placed_at) \
                 VALUES ($1, $2, 'a claim', 'test', now())",
                person,
            ),
            (
                "reasonable_adjustment",
                "INSERT INTO reasonable_adjustments (id, person_id, category, code, recorded_by, recorded_at) \
                 VALUES ($1, $2, 'physical_access', 'step_free', 'test', now())",
                person,
            ),
            (
                "pifu_episode",
                "INSERT INTO pifu_episodes (id, person_id, service_type, conditions, opened_by, opened_at, expires_at) \
                 VALUES ($1, $2, 'eye', 'pain that does not settle', 'test', now(), now() + interval '1 day')",
                person,
            ),
        ] {
            let id = if kind == "encounter" {
                encounter
            } else {
                Uuid::new_v4()
            };
            let made = db.run(Stmt::new(sql, [id.into(), second.into()])).await;
            assert_eq!(made.expect(kind).rows_affected(), 1, "{kind}");
            db.run(Stmt::new(
                "INSERT INTO audit_log (id, at, entity_type, entity_id, action) VALUES (gen_random_uuid(), now(), $1, $2, 'test')",
                [kind.into(), id.into()],
            ))
            .await
            .expect("audit");
            if person == me {
                mine.push(id.to_string());
            }
        }
    }
    let export = patient_administration_system::subject_access::export(db, me, Vec::new())
        .await
        .unwrap();
    let mut audited: Vec<String> = export["tables"]["audit_log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["entity_id"].as_str().unwrap().to_string())
        .collect();
    audited.sort();
    mine.sort();
    assert_eq!(audited, mine);
}

/// A table that has an `id` can have audit rows about its rows, so it may not be listed as having none (FND-177).
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_table_listed_as_having_no_id_has_none() {
    use patient_administration_system::subject_access::NO_ID;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let with_id = state.db.all(Stmt::new(
        "SELECT table_name::text AS t FROM information_schema.columns WHERE table_schema = 'public' AND column_name = 'id'",
        [],
    ));
    let with_id = with_id.await.unwrap();
    for row in with_id {
        let table: String = row.col("t").unwrap();
        // The log itself: a row about a row of the log would be about nothing of the person's.
        assert!(
            table == "audit_log" || !NO_ID.contains(&table.as_str()),
            "{table} has an id: what is done to its rows must be in the export"
        );
    }
}
