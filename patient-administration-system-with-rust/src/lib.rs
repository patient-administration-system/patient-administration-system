//! Patient Administration System (PAS)
//!
//! A hospital Patient Administration System built with Rust.
//!
//! This library provides the administrative system of record for healthcare
//! workflow — identity, ADT (admission/discharge/transfer), scheduling,
//! waitlists, resources (wards/beds), communications, and billing. It is
//! deliberately non-clinical: diagnoses, prescriptions, vitals and lab
//! results are out of scope.
//!
//! Capabilities:
//! - ADT state machine with transactional bed allocation
//! - Slot-based scheduling with overlap detection
//! - Waitlist + RTT (Referral-To-Treatment) clock arithmetic
//! - Ward/Room/Bed resource model with status transitions
//! - Tera-rendered patient correspondence
//! - Episode-of-care billing (accounts, charges, invoices, payments)
//! - RESTful API via Axum + OpenAPI via Utoipa
//! - HL7 FHIR R5 surface for interoperability
//! - PostgreSQL persistence through `db::sql`
//! - Transactional outbox for domain events
//! - Distributed tracing and observability via OpenTelemetry

#![cfg_attr(not(test), forbid(unsafe_code))]
// Production code handles every failure; tests may unwrap (QUAL-12).
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::indexing_slicing,
        clippy::string_slice,
        clippy::panic_in_result_fn,
        clippy::unwrap_in_result,
        // RCA-ENF-3: an arithmetic operation that can overflow is checked, or carries a written proof (RCA-EXC-2).
        clippy::arithmetic_side_effects,
        // RCA-CONV-1, RCA-CONV-2: a numeric conversion is lossless (`From`), checked (`TryFrom`), or carries a written proof.
        clippy::as_conversions
    )
)]
// Module declarations
pub mod absences;
pub mod adjustments;
pub mod adt;
pub mod analytics;
pub mod api;
pub mod audit_export;
pub mod backfill;
pub mod billing;
pub mod clinic_templates;
pub mod clinical_priority;
pub mod communication;
pub mod config;
pub mod contact;
pub mod db;
pub mod disclosures;
pub mod enquiry;
pub mod error;
pub mod experiments;
pub mod exports;
pub mod follow_up;
pub mod follow_up_delay;
pub mod group_sessions;
pub mod history;
pub mod hl7v2;
pub mod identity;
pub mod inbound;
pub mod interpreter;
pub mod ivr;
pub mod jobs;
pub mod link_token;
pub mod list_validation;
pub mod metrics;
pub mod needs_review;
pub mod noshow;
pub mod observability;
pub mod paging;
pub mod pifu;
pub mod printing;
pub mod privacy;
pub mod proxy;
pub mod rebooking;
pub mod receipts;
pub mod referrals;
pub mod reply_links;
pub mod reports;
pub mod resources;
pub mod retention;
pub mod scheduling;
pub mod seed;
pub mod standby;
pub mod streaming;
pub mod subject_access;
pub mod subscriptions;
pub mod support;
pub mod suspicions;
pub mod tls;
pub mod token_issuer;
pub mod tolerance;
pub mod transport;
pub mod triage;
pub mod upstream;
pub mod virtual_visits;
pub mod waitlist;
pub mod waits;
pub mod work_queue;
pub mod writeback;

// Re-exports
pub use error::{Error, Result};

// Domain logic and business rules: the models, the state lists, validation, identifiers and the clock, in
// their own crate so that an edit to a route or a query does not rebuild them, and they cannot reach the web or
// the database. Re-exported at their old paths, so `crate::models::...` still works.
pub use patient_administration_system_domain::{
    arith, calendar, clock, entry_time, identifiers, models, string_enum, time, validation,
};

#[cfg(test)]
mod tests {
    #[test]
    fn test_module_imports() {
        // Verify key types are accessible
        let _: fn() -> crate::Result<()> = || Ok(());
    }
}
