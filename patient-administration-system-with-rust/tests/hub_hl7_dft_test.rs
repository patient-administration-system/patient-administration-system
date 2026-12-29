//! HL7 v2 DFT^P03 (charges): each FT1 becomes a charge on the patient's open account, which is opened when
//! there is none; a message the PAS cannot post is answered `AE` and posts nothing. Needs PostgreSQL:
//! `cargo test -- --ignored`.
use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::hl7v2::{SegmentRead, parse_message};
use patient_administration_system::upstream::StubPersonClient;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

struct World {
    s: AppState,
    people: Arc<StubPersonClient>,
    sender: String,
    mrn: String,
}

async fn world() -> World {
    let people = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    World {
        s,
        people,
        sender: format!("BILL-{tag}"),
        mrn: format!("MRN-{tag}"),
    }
}

fn dft(w: &World, ft1: &[&str]) -> String {
    let mut m = format!(
        "MSH|^~\\&|{}|FAC|PAS|FAC|20261116120000||DFT^P03|{}|P|2.5\rEVN|P03|20261116120000\rPID|1||{}^^^FAC^MR||Doe^Jane||19900115|F\r",
        w.sender,
        Uuid::new_v4().simple(),
        w.mrn
    );
    for f in ft1 {
        m += f;
        m += "\r";
    }
    m
}

async fn post(w: &World, body: &str) -> String {
    let resp = patient_administration_system::api::rest::router(w.s.clone())
        .oneshot(
            Request::post("/api/hl7/v2/dft")
                .header("content-type", "application/hl7-v2")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

fn code(text: &str) -> String {
    let line = text
        .split('\r')
        .find(|l| l.starts_with("MSA|"))
        .unwrap_or(text);
    parse_message(&format!("MSH|^~\\&|X\r{line}\r"))
        .ok()
        .and_then(|m| m.segment("MSA").map(|s| s.raw(1)))
        .unwrap_or_else(|| text.to_string())
}

async fn charges_for(w: &World, code: &str) -> i64 {
    w.s.db
        .count(Stmt::new(
            "SELECT count(*) AS n FROM charges WHERE code = $1",
            [code.to_string().into()],
        ))
        .await
        .unwrap() as i64
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn charges_are_posted_to_one_account_that_is_opened_once() {
    let w = world().await;
    let c1 = format!("C1-{}", w.mrn);
    let c2 = format!("C2-{}", w.mrn);
    let one = post(
        &w,
        &dft(
            &w,
            &[&format!(
                "FT1|1|||20261116100000||CG|{c1}^Consult|Outpatient consultation|||25.00^GBP"
            )],
        ),
    )
    .await;
    assert_eq!(code(&one), "AA", "{one:?}");
    assert!(one.contains("charge posted account="), "{one:?}");
    let account = one.split("account=").nth(1).unwrap()[..36].to_string();

    // Two more on the same account: the open account is reused, not opened again.
    let two = post(
        &w,
        &dft(
            &w,
            &[
                &format!("FT1|1|||||CG|{c1}^Consult|Follow-up|||10.50^GBP"),
                &format!("FT1|2|||20261116110000||CG|{c2}^Dressing|Dressing change|||4.00&GBP^UP"),
            ],
        ),
    )
    .await;
    assert_eq!(code(&two), "AA", "{two:?}");
    assert!(two.contains("charges_posted=2"), "{two:?}");
    assert!(two.contains(&account), "the same account: {two:?}");
    assert_eq!(charges_for(&w, &c1).await, 2);
    assert_eq!(charges_for(&w, &c2).await, 1);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_that_cannot_be_posted_is_refused_and_posts_nothing() {
    let w = world().await;
    let good = "FT1|1|||||CG|OK1^Consult|Consultation|||5.00^GBP";
    let cases: [(&str, Vec<String>); 9] = [
        ("no FT1 at all", vec![]),
        (
            "a reversal, not a charge",
            vec!["FT1|1|||||CD|OK1^Consult|Consultation|||5.00^GBP".into()],
        ),
        (
            "two currencies",
            vec![
                good.into(),
                "FT1|2|||||CG|OK2^Consult|Other|||5.00^USD".into(),
            ],
        ),
        (
            "an amount that is not a number",
            vec!["FT1|1|||||CG|OK1^Consult|Consultation|||lots^GBP".into()],
        ),
        (
            "more decimal places than the currency has",
            vec!["FT1|1|||||CG|OK1^Consult|Consultation|||5.001^GBP".into()],
        ),
        (
            "a currency that is not ISO 4217",
            vec!["FT1|1|||||CG|OK1^Consult|Consultation|||5.00^pounds".into()],
        ),
        (
            "no code",
            vec!["FT1|1|||||CG||Consultation|||5.00^GBP".into()],
        ),
        (
            "no description",
            vec!["FT1|1|||||CG|OK1^Consult||||5.00^GBP".into()],
        ),
        (
            "no amount",
            vec!["FT1|1|||||CG|OK1^Consult|Consultation|||^GBP".into()],
        ),
    ];
    for (what, ft1) in cases {
        let refs: Vec<&str> = ft1.iter().map(String::as_str).collect();
        let ack = post(&w, &dft(&w, &refs)).await;
        assert_eq!(code(&ack), "AE", "{what}: {ack:?}");
        assert!(w.people.is_empty(), "{what} created a person");
    }
    assert_eq!(charges_for(&w, "OK1").await, 0);
    // A message with no PID is answered too.
    let no_pid = format!(
        "MSH|^~\\&|{}|FAC|PAS|FAC|20261116120000||DFT^P03|{}|P|2.5\r{good}\r",
        w.sender,
        Uuid::new_v4().simple()
    );
    assert_eq!(code(&post(&w, &no_pid).await), "AE");
}

/// FND-58: the checks a charge by REST has. FND-57: two invoices at once cannot take the same charge.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_charge_the_account_cannot_take_is_refused_and_two_invoices_do_not_share_one() {
    use patient_administration_system::db::repositories::audit::UserContext;
    let w = world().await;
    let code_of = format!("C3-{}", w.mrn);
    let charge = |amount: &str| format!("FT1|1|||||CG|{code_of}^Consult|Consultation|||{amount}");
    // Negative on a patient with no account yet: the account is not opened either.
    let no = post(&w, &dft(&w, &[&charge("-5.00^GBP")])).await;
    assert_eq!(code(&no), "AE", "{no:?}");
    assert!(w.people.is_empty(), "a negative charge created a person");
    let ok = post(&w, &dft(&w, &[&charge("5.00^GBP")])).await;
    assert_eq!(code(&ok), "AA", "{ok:?}");
    for amount in ["5.00^EUR", "-5.00^GBP"] {
        let no = post(
            &w,
            &dft(&w, &[&charge("1.00^GBP").replace("1.00^GBP", amount)]),
        )
        .await;
        assert_eq!(code(&no), "AE", "{amount}: {no:?}");
    }
    assert_eq!(charges_for(&w, &code_of).await, 1);

    let account = Uuid::parse_str(&ok.split("account=").nth(1).unwrap()[..36]).unwrap();
    let id =
        w.s.db
            .one(Stmt::new(
                "SELECT id FROM charges WHERE code = $1",
                [code_of.clone().into()],
            ))
            .await
            .unwrap()
            .unwrap();
    let id: Uuid = patient_administration_system::db::row::RowExt::col(&id, "id").unwrap();
    let ctx = UserContext::system();
    let (a, b) = tokio::join!(
        w.s.billing.finalize_invoice(account, vec![id], &ctx),
        w.s.billing.finalize_invoice(account, vec![id], &ctx),
    );
    assert!(a.is_ok() != b.is_ok(), "one invoice: {a:?} {b:?}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_amount_is_checked_before_creating_a_person_and_keeps_its_currency_precision() {
    use patient_administration_system::db::row::RowExt;
    for (currency, exact, excess) in [
        ("JPY", "12", "12.1"),
        ("KWD", "1.234", "1.2345"),
        ("CLF", "1.2345", "1.23456"),
    ] {
        let w = world().await;
        let item = format!("Q-{}", w.mrn);
        let first = format!(
            "FT1|1|||20270102123000.1234-0330||CG|{item}|Consultation|||{exact}&{currency}^UP"
        );
        let second = format!("FT1|2|||||CG|SECOND|Follow-up|||{excess}^{currency}");
        let refused = post(&w, &dft(&w, &[&first, &second])).await;
        assert_eq!(code(&refused), "AE", "{refused}");
        assert!(
            refused.contains("FT1[2]-11.1") && !refused.contains(excess),
            "{refused}"
        );
        assert_eq!(charges_for(&w, &item).await, 0);
        assert!(
            w.people.is_empty(),
            "invalid second charge created a person"
        );
        let accepted = post(&w, &dft(&w, &[&first])).await;
        assert_eq!(code(&accepted), "AA", "{accepted}");
        assert_eq!(w.people.len(), 1);
        let row =
            w.s.db
                .one(Stmt::new(
                    "SELECT amount_value, amount_currency, posted_at FROM charges WHERE code = $1",
                    [item.into()],
                ))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(row.col::<String>("amount_value").unwrap(), exact);
        assert_eq!(row.col::<String>("amount_currency").unwrap(), currency);
        assert_eq!(
            row.col::<jiff::Timestamp>("posted_at").unwrap(),
            "2027-01-02T16:00:00.1234Z"
                .parse::<jiff::Timestamp>()
                .unwrap()
        );
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_bad_posting_time_is_refused_instead_of_becoming_the_current_time() {
    let w = world().await;
    for date in ["202702301200", "202701021230++330", "202703280130"] {
        // The last local time falls in the missing hour in the test zone (Europe/London).
        let ft1 = format!("FT1|1|||{date}||CG|BADTIME|Consultation|||1^JPY");
        let ack = post(&w, &dft(&w, &[&ft1])).await;
        assert_eq!(code(&ack), "AE", "{ack}");
        assert!(ack.contains("FT1[1]-4") && !ack.contains(date), "{ack}");
        assert!(w.people.is_empty());
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_currency_refusal_names_the_field_without_repeating_the_value() {
    let w = world().await;
    let charge = |currency: &str| format!("FT1|1|||||CG|X1|Consultation|||10^{currency}");
    let invalid = post(&w, &dft(&w, &[&charge("x9y")])).await;
    assert_eq!(code(&invalid), "AE");
    assert!(
        invalid.contains("FT1[1]-11.2") && !invalid.contains("x9y"),
        "{invalid}"
    );
    let accepted = post(&w, &dft(&w, &[&charge("JPY")])).await;
    assert_eq!(code(&accepted), "AA", "{accepted}");
    let mismatch = post(&w, &dft(&w, &[&charge("KWD")])).await;
    assert_eq!(code(&mismatch), "AE");
    assert!(
        mismatch.contains("FT1[1]-11.2") && !mismatch.contains("JPY") && !mismatch.contains("KWD"),
        "{mismatch}"
    );
}
