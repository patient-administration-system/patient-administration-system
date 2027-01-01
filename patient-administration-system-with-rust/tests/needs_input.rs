//! The tests that need something an ordinary run cannot give them (FND-242). Each fails without its input, so this target
//! has `test = false`: `cargo test` leaves it out unless it is named.
//!
//! `PERSON_SERVICE_LIVE_URL=http://localhost:5180 cargo test --test needs_input person_service_live -- --ignored`
//! `PAS_DUMP_DIR=/some/dir DATABASE_URL=… cargo test --test needs_input fhir_samples_dump -- --ignored`

mod common;
mod fhir_samples_dump_test;
mod person_service_live_test;
