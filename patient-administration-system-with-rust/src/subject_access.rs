//! Everything this service holds about one person, for a subject access request (OEMR-2, FR-238).
//!
//! `person-service` answers for demographics (`GET /api/patients/{id}/export`); this answers for the rows PAS itself
//! holds about the person, as JSON, one array per table. Which tables are read is checked against
//! `governance/personal-data-inventory.csv`: every table there that names a person (a `person_id` column, or a column
//! classed `identifier` or `contact`) is either in [`SOURCES`] or in [`NOT_EXPORTED`] with its reason, and a test
//! fails on a table in neither, so a new table cannot be left out by accident. Some tables that name no person
//! themselves hang off one that does (an admission off an encounter, a charge off an account); those are read
//! through their parent.
//!
//! What a copy given to the patient may withhold (third-party data, staff names) waits on the board's information
//! governance lead (open question 21). Until then the export is for staff answering a request: it is the
//! administrator's, and it is audited as an export with its count.

use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::Result;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Transact};

/// One table read for the export. `rows` picks the person's rows, with `$1` the person's id, and `$2` and `$3` the
/// subjects the messaging tables hold a choice against: the person and each of their addresses, and patterns for a number
/// that cannot be put in one form. `withheld` names columns left out because they are a credential,
/// not a record about the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub table: &'static str,
    pub rows: &'static str,
    pub withheld: &'static [&'static str],
}

const fn by_person(table: &'static str) -> Source {
    Source {
        table,
        rows: "t.person_id = $1",
        withheld: &[],
    }
}

const fn through(table: &'static str, rows: &'static str) -> Source {
    Source {
        table,
        rows,
        withheld: &[],
    }
}

const OF_SUBJECT: &str = "t.subject = ANY($2) OR t.subject LIKE ANY($3)";

/// Sources whose rows have no `id`, so nothing in the audit log is about one: what is done to such a row is audited under
/// the person.
pub const NO_ID: &[&str] = &[
    "person_retired_ids",
    "person_demographics",
    "patient_communication_profiles",
    "whatsapp_optins",
    "message_kind_refusals",
    "noshow_assessments",
    "appointment_placer_ids",
    "message_experiment_assignments",
    "transport_eligibility",
    "transport_consents",
    "print_batch_letters",
    "reply_tokens",
    AUDIT,
];

const AUDIT: &str = "audit_log";

/// The rows of `audit_log` about the person, under any number they have had, or about a record of theirs that is in the
/// export (FND-177).
fn audit_of_person() -> String {
    let records: String = SOURCES
        .iter()
        .filter(|s| !NO_ID.contains(&s.table))
        .map(|s| {
            format!(
                " UNION ALL SELECT t.id FROM {} t WHERE {}",
                table_of(s),
                s.rows
            )
        })
        .collect();
    format!(
        "t.entity_id IN (SELECT $1::uuid UNION ALL SELECT t.retired_id FROM person_retired_ids t WHERE t.person_id = $1{records})"
    )
}

/// Every table the export reads, in the order the answer lists them.
pub const SOURCES: &[Source] = &[
    by_person("person_retired_ids"),
    by_person("person_demographics"),
    by_person("patient_communication_profiles"),
    by_person("consents"),
    by_person("proxy_authorities"),
    through("proxy_authorities_as_proxy", "t.proxy_person_id = $1"),
    by_person("reasonable_adjustments"),
    by_person("support_flags"),
    by_person("interpreter_cancellations"),
    by_person("interpreter_requests"),
    by_person("identity_proofings"),
    by_person("whatsapp_optins"),
    through("message_optouts", OF_SUBJECT),
    through("message_kind_refusals", OF_SUBJECT),
    by_person("referrals"),
    by_person("suspected_conditions"),
    by_person("rtt_pathways"),
    through(
        "rtt_clock_events",
        "t.pathway_id IN (SELECT p.id FROM rtt_pathways p WHERE p.person_id = $1)",
    ),
    by_person("waitlist_entries"),
    by_person("still_needed_checks"),
    by_person("validation_items"),
    by_person("standby_entries"),
    Source {
        table: "slot_offers",
        rows: "t.person_id = $1",
        withheld: &["token_hash"],
    },
    Source {
        table: "slot_releases",
        rows: "t.appointment_id IN (SELECT a.id FROM appointments a WHERE a.person_id = $1)",
        // Another patient's appointment.
        withheld: &["refilled_by_appointment_id"],
    },
    by_person("slot_proposals"),
    by_person("appointment_series"),
    by_person("appointments"),
    through(
        "noshow_assessments",
        "t.appointment_id IN (SELECT a.id FROM appointments a WHERE a.person_id = $1)",
    ),
    through(
        "appointment_placer_ids",
        "t.appointment_id IN (SELECT a.id FROM appointments a WHERE a.person_id = $1)",
    ),
    through(
        "reminder_steps",
        "t.appointment_id IN (SELECT a.id FROM appointments a WHERE a.person_id = $1)",
    ),
    through(
        "absence_appointments",
        "t.appointment_id IN (SELECT a.id FROM appointments a WHERE a.person_id = $1)",
    ),
    through(
        "message_experiment_assignments",
        "t.appointment_id IN (SELECT a.id FROM appointments a WHERE a.person_id = $1)",
    ),
    by_person("rebook_offers"),
    by_person("follow_up_tasks"),
    by_person("staff_call_tasks"),
    by_person("contact_problem_resolutions"),
    by_person("pifu_episodes"),
    by_person("pifu_requests"),
    by_person("transport_eligibility"),
    by_person("transport_consents"),
    by_person("transport_bookings"),
    by_person("encounters"),
    through(
        "triage_assessments",
        "t.encounter_id IN (SELECT e.id FROM encounters e WHERE e.person_id = $1)",
    ),
    through(
        "admissions",
        "t.encounter_id IN (SELECT e.id FROM encounters e WHERE e.person_id = $1)",
    ),
    through(
        "transfers",
        "t.admission_id IN (SELECT a.id FROM admissions a WHERE a.encounter_id IN (SELECT e.id FROM encounters e WHERE e.person_id = $1))",
    ),
    through(
        "discharges",
        "t.admission_id IN (SELECT a.id FROM admissions a WHERE a.encounter_id IN (SELECT e.id FROM encounters e WHERE e.person_id = $1))",
    ),
    through(
        "bed_assignments",
        "t.encounter_id IN (SELECT e.id FROM encounters e WHERE e.person_id = $1)",
    ),
    by_person("bed_reservations"),
    by_person("bed_occupancy_events"),
    by_person("accounts"),
    by_person("coverages"),
    through(
        "charges",
        "t.account_id IN (SELECT c.id FROM accounts c WHERE c.person_id = $1)",
    ),
    through(
        "invoices",
        "t.account_id IN (SELECT c.id FROM accounts c WHERE c.person_id = $1)",
    ),
    through(
        "payments",
        "t.invoice_id IN (SELECT i.id FROM invoices i WHERE i.account_id IN (SELECT c.id FROM accounts c WHERE c.person_id = $1))",
    ),
    by_person("generated_letters"),
    through(
        "message_receipts",
        "t.letter_id IN (SELECT g.id FROM generated_letters g WHERE g.person_id = $1)",
    ),
    through(
        "print_batch_letters",
        "t.letter_id IN (SELECT g.id FROM generated_letters g WHERE g.person_id = $1)",
    ),
    by_person("inbound_texts"),
    by_person("inbound_replies"),
    Source {
        table: "reply_tokens",
        rows: "t.person_id = $1",
        withheld: &["token_hash"],
    },
    by_person("work_items"),
    by_person("record_holds"),
    by_person("retention_dispositions"),
    // Which rows: [`audit_of_person`].
    through(AUDIT, ""),
];

/// Tables that name a person but are not in the export, and why. A table goes here only by decision.
pub const NOT_EXPORTED: &[(&str, &str)] = &[
    (
        "idempotency_keys",
        "a replay cache of requests, kept for a day; its caller column names the member of staff or service that sent one",
    ),
    (
        "outbox_events",
        "copies of changes already exported from their own tables, queued for delivery; what was sent where is the disclosure log (OEMR-3)",
    ),
    (
        "person_merges_under_way",
        "the ids of two records while they are being made one; the row goes when the merge is finished (FND-117)",
    ),
    (
        "outbox_dead_letters",
        "deliveries that failed, holding copies of changes already exported from their own tables (OEMR-3)",
    ),
];

/// The table a source reads, which differs from its name only where one table is read twice.
pub fn table_of(source: &Source) -> &'static str {
    match source.table {
        "proxy_authorities_as_proxy" => "proxy_authorities",
        t => t,
    }
}

/// The statement that reads one source: its rows as one JSON array, oldest first.
pub fn statement(source: &Source, person: Uuid, addresses: &[String]) -> Stmt {
    let mut subjects = Vec::new();
    let mut endings = Vec::new();
    let whole = std::iter::once(None).chain(addresses.iter().map(|a| Some(a.as_str())));
    for address in whole {
        let (exact, ending) = crate::communication::consent::subjects(person, address);
        subjects.extend(exact);
        endings.extend(ending);
    }
    let row = source
        .withheld
        .iter()
        .fold("to_jsonb(t)".to_string(), |acc, c| {
            format!("({acc} - '{c}')")
        });
    Stmt::new(
        format!(
            "SELECT coalesce(jsonb_agg({row} ORDER BY to_jsonb(t)->>'created_at', to_jsonb(t)->>'id'), '[]'::jsonb) AS rows \
             FROM {table} t WHERE {rows}",
            table = table_of(source),
            rows = if source.table == AUDIT {
                audit_of_person()
            } else {
                source.rows.to_string()
            },
        ),
        [person.into(), subjects.into(), endings.into()],
    )
}

/// The person's numbers and email addresses that this service holds: the mobile in their profile, and those they have
/// texted from.
async fn own_addresses<C: Conn>(conn: &C, person: Uuid) -> Result<Vec<String>> {
    conn.all(Stmt::new(
        "SELECT mobile_e164 AS a FROM patient_communication_profiles WHERE person_id = $1 AND mobile_e164 IS NOT NULL \
         UNION SELECT from_e164 FROM inbound_texts WHERE person_id = $1",
        [person.into()],
    ))
    .await?
    .iter()
    .map(|r| r.col("a"))
    .collect()
}

/// What this service holds about `person`, read in one snapshot so the tables agree with each other. `addresses` are the
/// numbers and email addresses person-service has for them: a STOP can be held against one of those alone.
pub async fn export(
    db: &crate::db::sql::Pool,
    person: Uuid,
    mut addresses: Vec<String>,
) -> Result<Value> {
    db.in_txn(|txn| {
        Box::pin(async move {
            txn.run(Stmt::text(
                "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY",
            ))
            .await?;
            addresses.extend(own_addresses(txn, person).await?);
            let mut tables = Map::new();
            let mut counts = Map::new();
            let mut total: usize = 0;
            for source in SOURCES {
                let row = txn.one(statement(source, person, &addresses)).await?;
                let rows: Value = match row {
                    Some(r) => r.col("rows")?,
                    None => Value::Array(Vec::new()),
                };
                let n = rows.as_array().map_or(0, Vec::len);
                // A sum past usize::MAX cannot come from rows held in memory; if it did, the largest is honest.
                total = total.checked_add(n).unwrap_or(usize::MAX);
                counts.insert(source.table.to_string(), json!(n));
                tables.insert(source.table.to_string(), rows);
            }
            let withheld: Map<String, Value> = SOURCES
                .iter()
                .filter(|s| !s.withheld.is_empty())
                .map(|s| (s.table.to_string(), json!(s.withheld)))
                .collect();
            let not_exported: Vec<Value> = NOT_EXPORTED
                .iter()
                .map(|(table, reason)| json!({ "table": table, "reason": reason }))
                .collect();
            Ok(json!({
                "person_id": person,
                "demographics": "held by person-service: GET /api/patients/{id}/export",
                "total": total,
                "counts": counts,
                "tables": tables,
                "withheld_columns": withheld,
                "not_exported": not_exported,
            }))
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// The inventory's columns, by table, with their category.
    fn inventory() -> BTreeMap<String, Vec<(String, String)>> {
        let text = include_str!("../../governance/personal-data-inventory.csv");
        let mut tables: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for line in text.lines().skip(1) {
            let mut f = line.splitn(4, ',');
            let (Some(t), Some(c), Some(cat)) = (f.next(), f.next(), f.next()) else {
                panic!("malformed inventory row: {line}");
            };
            tables
                .entry(t.to_string())
                .or_default()
                .push((c.to_string(), cat.to_string()));
        }
        tables
    }

    /// A table names a person when it has a `person_id` column or a column classed `identifier` or `contact`.
    fn names_a_person(columns: &[(String, String)]) -> bool {
        columns
            .iter()
            .any(|(c, cat)| c == "person_id" || cat == "identifier" || cat == "contact")
    }

    #[test]
    fn every_table_that_names_a_person_is_exported_or_has_a_reason() {
        let inventory = inventory();
        let exported: BTreeSet<&str> = SOURCES.iter().map(table_of).collect();
        let excused: BTreeSet<&str> = NOT_EXPORTED.iter().map(|(t, _)| *t).collect();
        let undecided: Vec<&String> = inventory
            .iter()
            .filter(|(_, cols)| names_a_person(cols))
            .map(|(t, _)| t)
            .filter(|t| !exported.contains(t.as_str()) && !excused.contains(t.as_str()))
            .collect();
        assert!(
            undecided.is_empty(),
            "tables that name a person but are neither exported nor excused in subject_access: {undecided:?}"
        );
        let both: Vec<_> = exported.intersection(&excused).collect();
        assert!(both.is_empty(), "both exported and excused: {both:?}");
    }

    #[test]
    fn every_source_and_withheld_column_is_in_the_inventory() {
        let inventory = inventory();
        for s in SOURCES {
            let cols = inventory
                .get(table_of(s))
                .unwrap_or_else(|| panic!("{} is not in the inventory", s.table));
            for w in s.withheld {
                assert!(
                    cols.iter().any(|(c, _)| c == w),
                    "{}.{w} is not in the inventory",
                    s.table
                );
            }
        }
        for (t, reason) in NOT_EXPORTED {
            assert!(inventory.contains_key(*t), "{t} is not in the inventory");
            assert!(!reason.is_empty(), "{t} has no reason");
        }
    }

    #[test]
    fn a_column_that_holds_a_secret_is_withheld() {
        let inventory = inventory();
        for s in SOURCES {
            for (c, _) in &inventory[table_of(s)] {
                let secret = ["hash", "token", "secret"].iter().any(|w| c.contains(w));
                assert!(
                    !secret || s.withheld.contains(&c.as_str()),
                    "{}.{c} looks like a credential and is exported",
                    s.table
                );
            }
        }
    }

    #[test]
    fn the_two_roles_in_a_proxy_authority_have_distinct_queries() {
        let patient = by_person("proxy_authorities");
        let proxy = through("proxy_authorities_as_proxy", "t.proxy_person_id = $1");
        for (source, column) in [(patient, "person_id"), (proxy, "proxy_person_id")] {
            assert!(SOURCES.contains(&source));
            let sql = format!("{:?}", statement(&source, Uuid::nil(), &[]));
            assert!(
                sql.contains(&format!("FROM proxy_authorities t WHERE t.{column} = $1")),
                "{sql}"
            );
        }
    }

    #[test]
    fn each_source_is_named_once() {
        let mut seen = BTreeSet::new();
        for s in SOURCES {
            assert!(seen.insert(s.table), "{} is listed twice", s.table);
        }
    }

    #[test]
    fn a_withheld_column_is_taken_out_of_the_row() {
        let s = SOURCES.iter().find(|s| s.table == "reply_tokens").unwrap();
        let sql = format!("{:?}", statement(s, Uuid::nil(), &[]));
        assert!(sql.contains("(to_jsonb(t) - 'token_hash')"), "{sql}");
    }
}
