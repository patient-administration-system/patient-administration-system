//! Patient Administration System: domain logic and business rules.
//!
//! The models and their state lists, validation, identifiers, the clock, the settings registry, and the rules
//! that need neither the web nor the database. The server crate (`patient-administration-system`) owns the
//! routes, the storage and the integrations, and re-exports these modules at their old paths, so
//! `crate::models::...` there still works.
//!
//! Nothing here may use a web framework, an HTTP client, a database driver or an async runtime; the server's
//! `tests/domain_boundary_test.rs` checks the manifest.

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
        clippy::as_conversions,
        clippy::cast_lossless,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        // RCA-DIV-3: a division that drops its remainder says so. RCA-ENF-1: a number's type is written, not guessed.
        clippy::integer_division,
        clippy::modulo_arithmetic,
        clippy::default_numeric_fallback,
        // RCA-FLT-1, RCA-FLT-2: floats are for statistics, each with its reason; money is never one.
        clippy::float_arithmetic,
        clippy::float_cmp,
        clippy::lossy_float_literal,
        // RCA-EXC-6: an exception is expected, with its reason, so it is reported when it is no longer needed.
        clippy::allow_attributes
    )
)]

pub mod absences;
pub mod adjustments;
pub mod analytics;
pub mod arith;
pub mod audit_export;
pub mod calendar;
pub mod clinic_templates;
pub mod clock;
pub mod communication;
pub mod config;
pub mod contact;
pub mod csv;
pub mod entry_time;
pub mod error;
pub mod experiments;
pub mod follow_up;
pub mod follow_up_delay;
pub mod identifiers;
pub mod inbound;
pub mod jsonx;
pub mod list_validation;
pub mod models;
pub mod noshow;
pub mod pifu;
pub mod privacy;
pub mod proposals;
pub mod rebooking;
pub mod receipts;
pub mod referrals;
pub mod reports;
pub mod resources;
pub mod retention;
pub mod standby;
pub mod subscriptions;
pub mod support;
pub mod suspicions;
pub mod time;
pub mod tolerance;
pub mod triage;
pub mod validation;
pub mod work_queue;

pub use error::{Error, Result};
