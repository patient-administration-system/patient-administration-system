//! Wording experiments (CAS-7): what a new one must say, and the shape of its read-out. Which variant an appointment gets is
//! a hash, and stays with the storage in the server's `experiments` module, which re-exports this one.

use crate::validation::named_person;
use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Experiment {
    pub id: Uuid,
    pub template_name: String,
    pub variants: Vec<(String, String)>,
    pub started_by: String,
    pub started_at: Timestamp,
    #[schema(required = true)]
    pub stopped_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ReadoutCell {
    pub variant: String,
    pub deprivation_quintile: String,
    pub language: String,
    #[schema(required = true)]
    pub assigned: Option<i64>,
    #[schema(required = true)]
    pub confirmed: Option<i64>,
    #[schema(required = true)]
    pub attended: Option<i64>,
    #[schema(required = true)]
    pub did_not_attend: Option<i64>,
    /// attended / (attended + did not attend), to three places, over appointments whose outcome is known.
    #[schema(required = true)]
    pub attendance_rate: Option<f64>,
    pub suppressed: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Readout {
    pub experiment_id: Uuid,
    pub k: i64,
    /// `None` when it is itself a group under `k` (FR-90).
    #[schema(required = true)]
    pub total_assigned: Option<i64>,
    pub suppressed_cells: usize,
    pub cells: Vec<ReadoutCell>,
}

/// A new experiment names its message and who starts it, and compares two to eight variants named by one capital letter
/// each. Returns the two names, trimmed. Whether each variant has its wording is for the caller, who can read the templates.
pub fn check_start<'a>(
    template_name: &'a str,
    variants: &[(String, String)],
    started_by: &'a str,
) -> Result<(&'a str, &'a str)> {
    let template_name = template_name.trim();
    if template_name.is_empty() {
        return Err(Error::validation("template_name is required"));
    }
    let started_by = named_person(started_by, "started_by (a named person) is required")?;
    if !(2..=8).contains(&variants.len()) {
        return Err(Error::validation(
            "an experiment compares two to eight variants",
        ));
    }
    let mut keys: Vec<&str> = variants.iter().map(|(k, _)| k.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    let letter = |k: &str| k.len() == 1 && k.chars().all(|c| c.is_ascii_uppercase());
    if keys.len() != variants.len() || !keys.iter().all(|k| letter(k)) {
        return Err(Error::validation(
            "variants are named A, B, C, ... once each",
        ));
    }
    Ok((template_name, started_by))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_experiment_compares_two_to_eight_lettered_variants() {
        let of = |keys: &[&str]| -> Vec<(String, String)> {
            keys.iter().map(|k| (k.to_string(), "t".into())).collect()
        };
        let eight = ["A", "B", "C", "D", "E", "F", "G", "H"];
        assert_eq!(
            check_start(" reminder ", &of(&["B", "A"]), " Bo ").unwrap(),
            ("reminder", "Bo")
        );
        assert!(check_start("reminder", &of(&eight), "Bo").is_ok());
        let nine = [&eight[..], &["I"]].concat();
        for bad in [
            &["A"][..],
            &nine,
            &["A", "A"],
            &["A", "b"],
            &["A", "BC"],
            &["A", ""],
        ] {
            assert!(check_start("reminder", &of(bad), "Bo").is_err(), "{bad:?}");
        }
        assert!(check_start(" ", &of(&["A", "B"]), "Bo").is_err());
        assert!(check_start("reminder", &of(&["A", "B"]), " ").is_err());
    }
}
