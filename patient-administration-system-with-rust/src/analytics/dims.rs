//! The SQL of each dimension the feed counts by. The dimensions themselves are rules, in the domain crate.

use super::{Dim, RefillDim};

pub(super) trait Sql {
    /// The expression for this dimension: a fixed string per variant, never built from input. `bands` is how many area
    /// bands there are now ([`super::deprivation_bands`]).
    fn sql(self, bands: i16) -> String;
}

/// The area band of `d`, a row of `person_demographics`, or `unknown` when it is out of another number of bands than
/// `bands`, as after `PAS_DEPRIVATION_BANDS` was changed (FND-234).
pub(crate) fn area_band(bands: i16) -> String {
    format!(
        "COALESCE(CASE WHEN d.deprivation_scale = {bands} THEN d.deprivation_quintile::text END, 'unknown')"
    )
}

impl Sql for Dim {
    fn sql(self, bands: i16) -> String {
        match self {
            Self::DeprivationQuintile => return area_band(bands),
            Self::Specialty => "COALESCE(sc.service_type, 'unknown')",
            Self::Language => "COALESCE(cp.preferred_language, 'unknown')",
            Self::AgeBand => "COALESCE(d.age_band, 'unknown')",
            Self::TimeOfDay => {
                "CASE WHEN extract(hour FROM a.start_datetime AT TIME ZONE $3::text) < 12 THEN 'morning' \
                      WHEN extract(hour FROM a.start_datetime AT TIME ZONE $3::text) < 17 THEN 'afternoon' \
                      ELSE 'evening' END"
            }
            Self::Outcome => "a.status",
            Self::Notice => {
                "CASE WHEN a.status = 'cancelled' THEN CASE WHEN a.notice_days >= 3 THEN 'early_release' ELSE 'late_release' END \
                      WHEN a.status = 'no_show' THEN 'silent_miss' ELSE 'not_released' END"
            }
        }
        .to_string()
    }
}

impl Sql for RefillDim {
    /// `r` is the release, `cp` the communication
    /// profile and `d` the demographic bands of the patient who gave the slot up.
    fn sql(self, bands: i16) -> String {
        match self {
            Self::DeprivationQuintile => return area_band(bands),
            Self::NoticeBand => {
                "CASE WHEN r.notice_days IS NULL THEN 'silent_miss' WHEN r.notice_days = 0 THEN '0_days' \
                      WHEN r.notice_days < 3 THEN '1_2_days' WHEN r.notice_days < 7 THEN '3_6_days' ELSE '7_plus_days' END"
            }
            Self::ReleaseClass => "r.release_class",
            Self::Specialty => "COALESCE(r.service_type, 'unknown')",
            Self::Language => "COALESCE(cp.preferred_language, 'unknown')",
            Self::AgeBand => "COALESCE(d.age_band, 'unknown')",
        }
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_dimension_has_its_sql() {
        for name in [
            "specialty",
            "language",
            "age_band",
            "deprivation_quintile",
            "time_of_day",
            "outcome",
            "notice",
        ] {
            assert!(!Dim::parse(name).unwrap().sql(5).is_empty(), "{name}");
        }
        for name in [
            "notice_band",
            "release_class",
            "specialty",
            "language",
            "age_band",
            "deprivation_quintile",
        ] {
            assert!(!RefillDim::parse(name).unwrap().sql(5).is_empty(), "{name}");
        }
    }
}
