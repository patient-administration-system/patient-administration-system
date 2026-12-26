//! `pas-seed`: creates the demo reference data (one facility, ward, room and three beds) if it is missing.
//! Safe to run twice. It seeds no people: they live in `person-service` and `worker-service` (see
//! [`patient_administration_system::seed`]). Needs `DATABASE_URL` and a migrated database.
//!
//! It runs only in development or test, as axa's `Task::development_only` does, so that a made-up ward cannot
//! land among real ones. The environment is `APP_ENV`; with none set, a debug build is development and a
//! release build is production.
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
#![cfg_attr(not(test), forbid(unsafe_code))]

use axa_environment::Environment;
use patient_administration_system::config::env;

#[tokio::main]
async fn main() {
    let environment = Environment::from_env();
    if environment.is_production_like() {
        eprintln!(
            "pas-seed: refused: it runs only in development or test, and this is {environment} (set APP_ENV)"
        );
        std::process::exit(2);
    }
    let url = match env::secret("DATABASE_URL") {
        Ok(Some(url)) => url,
        Ok(None) => {
            eprintln!("pas-seed: DATABASE_URL is required");
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("pas-seed: {e}");
            std::process::exit(2);
        }
    };
    let db = match patient_administration_system::db::connect(&url).await {
        Ok(db) => db,
        Err(e) => {
            eprintln!("pas-seed: cannot connect to the database: {e}");
            std::process::exit(1);
        }
    };
    match patient_administration_system::seed::run(&db).await {
        Ok(s) => {
            println!(
                "pas-seed: {} record(s) created; ward_id={} bed_ids={}",
                s.created,
                s.ward_id,
                s.bed_ids
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            );
            println!(
                "pas-seed: people and staff are not seeded; create them in person-service and worker-service"
            );
        }
        Err(e) => {
            eprintln!("pas-seed: failed: {e}");
            std::process::exit(1);
        }
    }
}
