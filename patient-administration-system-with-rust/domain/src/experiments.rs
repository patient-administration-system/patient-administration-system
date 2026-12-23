//! Wording experiments (CAS-7): what a new one must say, which wording an appointment gets, and the read-out. Storing one
//! needs the database and lives in the server's `experiments` module, which re-exports this one.

use crate::validation::named_person;
use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;
use sha2::{Digest, Sha256};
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

/// The variant for an appointment: the first eight bytes of SHA-256 over the two ids, modulo the number of
/// variants. A function of the ids and nothing else.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "RCA-CONV-1: `variants` is the number of variants of one experiment, a handful, so it fits a u64, and the remainder is below it, so it fits a usize"
)]
pub fn pick(experiment: Uuid, appointment: Uuid, variants: usize) -> usize {
    let mut h = Sha256::new();
    h.update(experiment.as_bytes());
    h.update(appointment.as_bytes());
    let digest: [u8; 32] = h.finalize().into();
    let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = digest;
    let n = u64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7]);
    // RCA-DECL-1: the divisor is at least 1, so the remainder always exists.
    n.checked_rem(variants.max(1) as u64).unwrap_or(0) as usize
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

    #[test]
    fn test_the_variant_is_a_function_of_the_two_ids_only() {
        let (e, a) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(pick(e, a, 2), pick(e, a, 2));
        assert_eq!(pick(e, a, 3), pick(e, a, 3));
        assert!(pick(e, a, 1) == 0);
    }

    #[test]
    fn test_the_split_is_roughly_even() {
        let e = Uuid::new_v4();
        let mut counts = [0usize; 3];
        for _ in 0..3000 {
            counts[pick(e, Uuid::new_v4(), 3)] += 1;
        }
        for c in counts {
            assert!((850..=1150).contains(&c), "{counts:?}");
        }
    }

    #[test]
    fn test_the_same_appointment_can_land_differently_in_another_experiment() {
        let a = Uuid::new_v4();
        let differ = (0..200)
            .filter(|_| pick(Uuid::new_v4(), a, 2) != pick(Uuid::new_v4(), a, 2))
            .count();
        assert!(
            differ > 20,
            "assignment must not be tied to the appointment across experiments: {differ}"
        );
    }

    /// The same wording after an upgrade: an appointment must not change group half way.
    #[test]
    fn the_pick_never_changes() {
        let id = |n: u128| Uuid::from_u128(n);
        let got: Vec<usize> = (0..12).map(|n| pick(id(1), id(n), 5)).collect();
        // Worked out outside this code, from the rule in the comment on `pick`.
        assert_eq!(got, [0, 3, 2, 4, 4, 4, 2, 4, 3, 2, 1, 4]);
    }
}
