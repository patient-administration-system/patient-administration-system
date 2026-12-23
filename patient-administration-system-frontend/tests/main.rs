//! Integration tests, folded into one test binary.

#[path = "main/dashboard_smoke.rs"]
mod dashboard_smoke;
#[path = "main/forms.rs"]
mod forms;
#[path = "main/program.rs"]
mod program;
#[path = "main/reads.rs"]
mod reads;
#[path = "main/request_id.rs"]
mod request_id;
