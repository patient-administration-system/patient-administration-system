//! FHIR `OperationOutcome` error envelope.
//!
//! Used by FHIR handlers to report errors in a way clinical clients expect: one issue with a severity, a
//! code and a free-text `diagnostics`. It is built as JSON and only ever written out, so it cannot fail to
//! build (the `fhir` crate's typed resource could, and had no value to fall back to).

use patient_administration_system_domain::jsonx::set as json_set;
use serde::Serialize;
use serde_json::json;

/// What a handler returns for an error: an `OperationOutcome` resource.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct OperationOutcome(serde_json::Value);

/// Build an error-severity `OperationOutcome` with one issue.
pub fn error(code: &str, diagnostics: impl Into<String>) -> OperationOutcome {
    outcome(code, Some(diagnostics.into()))
}

/// Convenience for `code = "not-found"` errors.
pub fn not_found(diagnostics: impl Into<String>) -> OperationOutcome {
    error("not-found", diagnostics)
}

/// Convenience for `code = "exception"` errors.
pub fn exception(diagnostics: impl Into<String>) -> OperationOutcome {
    error("exception", diagnostics)
}

fn outcome(code: &str, diagnostics: Option<String>) -> OperationOutcome {
    let mut issue = json!({ "severity": "error", "code": code });
    if let Some(d) = diagnostics {
        json_set(&mut issue, "diagnostics", json!(d));
    }
    OperationOutcome(json!({ "resourceType": "OperationOutcome", "issue": [issue] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_operation_outcome_error_shape() {
        let v = serde_json::to_value(error("invalid", "bad UUID")).expect("serialize");
        assert_eq!(v["resourceType"], "OperationOutcome");
        assert_eq!(v["issue"].as_array().map(Vec::len), Some(1));
        assert_eq!(v["issue"][0]["severity"], "error");
        assert_eq!(v["issue"][0]["code"], "invalid");
        assert_eq!(v["issue"][0]["diagnostics"], "bad UUID");
    }

    #[test]
    fn test_operation_outcome_serializes_resource_type() {
        let json = serde_json::to_string(&not_found("patient missing")).expect("serialize");
        assert!(json.contains("\"resourceType\":\"OperationOutcome\""));
        assert!(json.contains("\"code\":\"not-found\""));
        assert!(json.contains("\"diagnostics\":\"patient missing\""));
    }

    #[test]
    fn test_a_code_outside_the_value_set_is_kept() {
        let v = serde_json::to_value(error("made-up", "x")).expect("serialize");
        assert_eq!(v["issue"][0]["code"], "made-up");
    }

    #[test]
    fn test_operation_outcome_exception_and_no_diagnostics() {
        let ex = serde_json::to_value(exception("boom")).expect("serialize");
        assert_eq!(ex["issue"][0]["code"], "exception");
        assert_eq!(ex["issue"][0]["diagnostics"], "boom");

        let bare = serde_json::to_value(outcome("processing", None)).expect("serialize");
        assert_eq!(bare["issue"][0]["code"], "processing");
        assert!(bare["issue"][0].get("diagnostics").is_none());
    }
}
