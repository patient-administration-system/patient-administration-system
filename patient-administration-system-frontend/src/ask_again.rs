//! When the PAS did not say whether it did what a form asked (FND-96).
//!
//! After a timeout the admission may have been made or not. The page says so, and offers to send the same request again with
//! the same key, which the PAS does once however often it is asked.

use serde::Serialize;
use uuid::Uuid;

/// The same request, ready to be sent again: a form with nothing in it to choose.
#[derive(Debug, Serialize)]
pub struct AskAgain {
    pub action: &'static str,
    pub form_key: Uuid,
    pub fields: Vec<(&'static str, String)>,
}
