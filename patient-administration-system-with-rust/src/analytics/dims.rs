//! The SQL of each dimension the feed counts by. The dimensions themselves are rules, in the domain crate.

use super::{Dim, RefillDim};

pub(super) trait Sql {
    /// The expression for this dimension: a fixed string per variant, never built from input.
    fn sql(self) -> &'static str;
}

impl Sql for Dim {
    fn sql(self) -> &'static str {
        match self {
            Self::Specialty => "COALESCE(sc.service_type, 'unknown')",
            Self::Language => "COALESCE(cp.preferred_language, 'unknown')",
            Self::AgeBand => "COALESCE(d.age_band, 'unknown')",
            Self::DeprivationQuintile => "COALESCE(d.deprivation_quintile::text, 'unknown')",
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
    }
}

impl Sql for RefillDim {
    /// `r` is the release, `cp` the communication
    /// profile and `d` the demographic bands of the patient who gave the slot up.
    fn sql(self) -> &'static str {
        match self {
            Self::NoticeBand => {
                "CASE WHEN r.notice_days IS NULL THEN 'silent_miss' WHEN r.notice_days = 0 THEN '0_days' \
                      WHEN r.notice_days < 3 THEN '1_2_days' WHEN r.notice_days < 7 THEN '3_6_days' ELSE '7_plus_days' END"
            }
            Self::ReleaseClass => "r.release_class",
            Self::Specialty => "COALESCE(r.service_type, 'unknown')",
            Self::Language => "COALESCE(cp.preferred_language, 'unknown')",
            Self::AgeBand => "COALESCE(d.age_band, 'unknown')",
            Self::DeprivationQuintile => "COALESCE(d.deprivation_quintile::text, 'unknown')",
        }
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
            assert!(!Dim::parse(name).unwrap().sql().is_empty(), "{name}");
        }
        for name in [
            "notice_band",
            "release_class",
            "specialty",
            "language",
            "age_band",
            "deprivation_quintile",
        ] {
            assert!(!RefillDim::parse(name).unwrap().sql().is_empty(), "{name}");
        }
    }
}
