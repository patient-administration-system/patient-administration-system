//! The PAS against a running person-service (WPAS-26, NAME-2, FND-144). Every other test uses a stand-in, which said
//! nothing when the real service's answers changed.
//!
//! `PERSON_SERVICE_LIVE_URL=http://localhost:5180 cargo test --test main person_service_live -- --ignored`. It makes and
//! merges two people there, so give it a service made for testing. Without the variable it checks nothing and says so.

use std::time::Duration;

use patient_administration_system::hl7v2::{
    Message, parse_message, person_update, pid_translation::pid_to_person_create,
};
use patient_administration_system::upstream::{HttpPersonClient, PersonClient, UserContext};
use serde_json::{Value, json};
use uuid::Uuid;

/// A PID with a hospital number, names (PID-5) and a mobile number.
fn message(number: &str, names: &str, born: &str) -> Message {
    parse_message(&format!(
        "MSH|^~\\&|EPR|HOSP|PAS|PAS|20261225||ADT^A28|1|P|2.5\r\
         PID|1||{number}^^^HOSP^MR||{names}||{born}||||||07700900001^PRN^CP\r"
    ))
    .unwrap()
}

/// Letters no other run has, so that the service does not take one run's people for another's.
fn word() -> String {
    Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(12)
        .map(|c| match c.to_digit(10) {
            Some(d) => char::from(b'g' + u8::try_from(d).unwrap()),
            None => c,
        })
        .collect()
}

#[tokio::test]
#[ignore = "needs a running person-service"]
async fn a_person_is_made_found_by_their_middle_name_changed_and_merged() {
    let Ok(url) = std::env::var("PERSON_SERVICE_LIVE_URL") else {
        eprintln!("NOT CHECKED: PERSON_SERVICE_LIVE_URL is not set");
        return;
    };
    let client = HttpPersonClient::new(url, Duration::from_secs(10), None).unwrap();
    let ctx = UserContext::default();
    let (family, first, middle) = (word(), word(), word());
    let number = word();
    let usual = json!([{ "use_type": "usual", "family": family, "given": [middle], "prefix": [], "suffix": [] }]);

    // Made, with the name they go by.
    let names = format!("{family}^{first}^{middle}^^^^L~{family}^{middle}^^^^^D");
    let m = message(&number, &names, "19700304");
    let made = client
        .create(pid_to_person_create(m.segment("PID").unwrap()), &ctx)
        .await
        .unwrap();
    assert_eq!(made.data["additional_names"], usual);
    assert_eq!(made.data["gender"], "unknown", "the message does not say");

    // Found by number, first name and the name they go by, and read with what the PAS reads.
    for query in [&number, &first, &middle, &format!("{family} {middle}")] {
        let found = client.search(query, 5, &ctx).await.unwrap();
        assert!(found.iter().any(|p| p.id == made.id), "{query}");
    }
    let id = &made.data["identifiers"][0];
    assert_eq!(
        (&id["type"], &id["assigner"]),
        (&json!("MRN"), &json!("HOSP"))
    );
    assert_eq!(made.data["telecom"][0]["use_type"], "mobile");

    // A message with the first name and an initial takes nothing away.
    let m = message(
        &number,
        &format!("{family}^{first}^{}", &middle[..1]),
        "19700304",
    );
    let body = person_update::over(made.data.clone(), m.segment("PID").unwrap());
    let changed = client.update(made.id, body, &ctx).await.unwrap();
    assert_eq!(changed.data["name"]["given"], json!([first, middle]));
    assert_eq!(changed.data["additional_names"], usual);
    assert!(!client.audit(made.id, 5, &ctx).await.unwrap().is_empty());

    // Another record, and the two made one.
    let m = message(&word(), &format!("{}^{}", word(), word()), "19221111");
    let other = client
        .create(pid_to_person_create(m.segment("PID").unwrap()), &ctx)
        .await
        .unwrap();
    client.merge(other.id, made.id, &ctx).await.unwrap();
    let numbers: Vec<Value> = client.get(made.id, &ctx).await.unwrap().data["identifiers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["value"].clone())
        .collect();
    assert_eq!(
        numbers.len(),
        2,
        "both numbers find the record that stays: {numbers:?}"
    );
    assert!(client.get(other.id, &ctx).await.is_err());
}
