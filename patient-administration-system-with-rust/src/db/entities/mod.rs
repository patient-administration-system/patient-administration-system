//! One module per table. Each holds `Model`, the row, which reads itself with `FromRow` and writes itself with
//! `Table` (see `db::sql`).
//!
//! The v0.44.0 Option C delegation removed `patient`, `practitioner`,
//! `practitioner_role`, and `department` entities — those rows live in
//! `person-service` / `worker-service` and are reached via
//! `crate::upstream` HTTP clients. Dependent tables (encounters,
//! appointments, etc.) reference identity via opaque `person_id` and
//! `worker_id` UUID columns with no DB-level foreign key.

pub mod account;
pub mod admission;
pub mod appointment;
pub mod appointment_series;
pub mod audit_log;
pub mod bed;
pub mod bed_assignment;
pub mod charge;
pub mod consent;
pub mod coverage;
pub mod discharge;
pub mod encounter;
pub mod facility;
pub mod generated_letter;
pub mod invoice;
pub mod letter_template;
pub mod outbox_dead_letter;
pub mod outbox_event;
pub mod payment;
pub mod referral;
pub mod room;
pub mod rtt_clock_event;
pub mod rtt_pathway;
pub mod schedule;
pub mod slot;
pub mod transfer;
pub mod waitlist_entry;
pub mod ward;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sql::Table;
    use jiff::Timestamp;
    use uuid::Uuid;

    fn assert_table_invariants<T: Table>(row: &T, expected_id: Uuid) {
        assert_eq!(row.id(), expected_id);
        assert_eq!(row.values().len(), T::COLUMNS.len());
    }

    #[test]
    fn entity_models_expose_matching_ids_and_column_counts() {
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let now = Timestamp::now();

        assert_table_invariants(
            &admission::Model {
                id,
                encounter_id: other,
                bed_id: other,
                admitting_worker_id: None,
                admitted_at: now,
                reason: None,
                created_at: now,
                updated_at: now,
            },
            id,
        );
        assert_table_invariants(
            &audit_log::Model {
                id,
                entity_type: "bed".into(),
                entity_id: other,
                action: "create".into(),
                old_value: None,
                new_value: None,
                user_id: None,
                user_ip: None,
                user_agent: None,
                reason_code: None,
                context: None,
                at: now,
            },
            id,
        );
        assert_table_invariants(
            &charge::Model {
                id,
                account_id: other,
                encounter_id: None,
                appointment_id: None,
                code: "C1".into(),
                description: "consult".into(),
                amount_value: "10.00".into(),
                amount_currency: "GBP".into(),
                posted_at: now,
                created_at: now,
            },
            id,
        );
        assert_table_invariants(
            &discharge::Model {
                id,
                admission_id: other,
                discharging_worker_id: None,
                discharged_at: now,
                disposition: None,
                notes: None,
                created_at: now,
            },
            id,
        );
        assert_table_invariants(
            &facility::Model {
                id,
                name: "Hospital".into(),
                code: "H1".into(),
                address: serde_json::json!({}),
                active: true,
                created_at: now,
                updated_at: now,
            },
            id,
        );
        assert_table_invariants(
            &payment::Model {
                id,
                invoice_id: other,
                amount_value: "10.00".into(),
                amount_currency: "GBP".into(),
                method: "card".into(),
                reference: None,
                posted_at: now,
                created_at: now,
            },
            id,
        );
        assert_table_invariants(
            &room::Model {
                id,
                ward_id: other,
                name: "Room 1".into(),
                code: "R1".into(),
                active: true,
                created_at: now,
                updated_at: now,
            },
            id,
        );
        assert_table_invariants(
            &rtt_clock_event::Model {
                id,
                pathway_id: other,
                kind: "started".into(),
                reason: None,
                event_at: now,
                created_at: now,
            },
            id,
        );
        assert_table_invariants(
            &transfer::Model {
                id,
                admission_id: other,
                from_bed_id: other,
                to_bed_id: other,
                reason: None,
                transferred_at: now,
                created_at: now,
            },
            id,
        );
        assert_table_invariants(
            &ward::Model {
                id,
                facility_id: other,
                name: "Ward A".into(),
                code: "WA".into(),
                capacity: 12,
                active: true,
                created_at: now,
                updated_at: now,
            },
            id,
        );
    }
}
