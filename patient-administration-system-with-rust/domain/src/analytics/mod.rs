//! What the analytics feed may show (CAP-11): the dimensions it counts by, the reports and their CSV, the coarse age
//! bands, the shape of a postcode, and which small cells are withheld. The counting needs the database and lives in the
//! server's `analytics` module, which re-exports this one.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

mod suppression;
pub use suppression::{shown_total, suppress, suppress_with_margins};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dim {
    Specialty,
    Language,
    AgeBand,
    DeprivationQuintile,
    TimeOfDay,
    Outcome,
    Notice,
}

impl Dim {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "specialty" => Self::Specialty,
            "language" => Self::Language,
            "age_band" => Self::AgeBand,
            "deprivation_quintile" => Self::DeprivationQuintile,
            "time_of_day" => Self::TimeOfDay,
            "outcome" => Self::Outcome,
            "notice" => Self::Notice,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Specialty => "specialty",
            Self::Language => "language",
            Self::AgeBand => "age_band",
            Self::DeprivationQuintile => "deprivation_quintile",
            Self::TimeOfDay => "time_of_day",
            Self::Outcome => "outcome",
            Self::Notice => "notice",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Cell {
    pub dims: Vec<(String, String)>,
    /// `None` when the cell is suppressed.
    #[schema(required = true)]
    pub count: Option<i64>,
    pub suppressed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = analytics::Report)]
pub struct Report {
    pub group_by: Vec<String>,
    pub k: i64,
    pub from: Timestamp,
    pub to: Timestamp,
    /// Every appointment in the range, counted or not: what the cells reconcile to. `None` when it is itself a
    /// group under `k` (FR-90).
    #[schema(required = true)]
    pub total: Option<i64>,
    pub suppressed_cells: usize,
    pub cells: Vec<Cell>,
}

impl Report {
    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        let mut head: Vec<&str> = self.group_by.iter().map(String::as_str).collect();
        head.push("count");
        out.push_str(&head.join(","));
        out.push('\n');
        for c in &self.cells {
            let mut row: Vec<String> = c.dims.iter().map(|(_, v)| crate::csv::field(v)).collect();
            row.push(c.count.map_or("suppressed".into(), |n| n.to_string()));
            out.push_str(&row.join(","));
            out.push('\n');
        }
        out
    }
}

/// Dimensions for the refill-rate report (PILOT-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefillDim {
    NoticeBand,
    ReleaseClass,
    Specialty,
    Language,
    AgeBand,
    DeprivationQuintile,
}

impl RefillDim {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "notice_band" => Self::NoticeBand,
            "release_class" => Self::ReleaseClass,
            "specialty" => Self::Specialty,
            "language" => Self::Language,
            "age_band" => Self::AgeBand,
            "deprivation_quintile" => Self::DeprivationQuintile,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::NoticeBand => "notice_band",
            Self::ReleaseClass => "release_class",
            Self::Specialty => "specialty",
            Self::Language => "language",
            Self::AgeBand => "age_band",
            Self::DeprivationQuintile => "deprivation_quintile",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RefillCell {
    pub dims: Vec<(String, String)>,
    /// Releases whose outcome is known: refilled, or the slot's time has passed unfilled.
    #[schema(required = true)]
    pub resolved: Option<i64>,
    #[schema(required = true)]
    pub refilled: Option<i64>,
    /// `refilled / resolved`, to three places.
    #[schema(required = true)]
    pub refill_rate: Option<f64>,
    /// The share of those releases that were early (three or more days' notice).
    #[schema(required = true)]
    pub early_release_share: Option<f64>,
    pub suppressed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = analytics::RefillReport)]
pub struct RefillReport {
    pub group_by: Vec<String>,
    pub k: i64,
    pub from: Timestamp,
    pub to: Timestamp,
    /// `None`, with the overall rate, when it is itself a group under `k` (FR-90).
    #[schema(required = true)]
    pub total_resolved: Option<i64>,
    #[schema(required = true)]
    pub overall_refill_rate: Option<f64>,
    pub suppressed_cells: usize,
    pub cells: Vec<RefillCell>,
}

impl RefillReport {
    pub fn to_csv(&self) -> String {
        let mut head: Vec<&str> = self.group_by.iter().map(String::as_str).collect();
        head.extend(["resolved", "refilled", "refill_rate", "early_release_share"]);
        let mut out = head.join(",") + "\n";
        let num = |v: Option<f64>| v.map_or("suppressed".to_string(), |x| format!("{x:.3}"));
        let int = |v: Option<i64>| v.map_or("suppressed".to_string(), |x| x.to_string());
        for c in &self.cells {
            let mut row: Vec<String> = c.dims.iter().map(|(_, v)| crate::csv::field(v)).collect();
            row.extend([
                int(c.resolved),
                int(c.refilled),
                num(c.refill_rate),
                num(c.early_release_share),
            ]);
            out.push_str(&(row.join(",") + "\n"));
        }
        out
    }
}

/// `n` of `of`, to three places; `None` when there is nothing to take a share of.
pub fn rate(n: i64, of: i64) -> Option<f64> {
    crate::arith::ratio(n, of).map(|r| crate::arith::round_to(r, 3))
}

/// Uppercase, no spaces: how postcodes are held in the lookup.
pub fn normalise_postcode(p: &str) -> String {
    p.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_uppercase()
}

/// A bounded lookup key after normalisation, without prescribing a national format.
/// The supplied dataset determines which codes exist. Hyphens and leading zeros count.
pub fn is_postcode(p: &str) -> bool {
    (2..=16).contains(&p.chars().count())
        && p.chars().any(char::is_numeric)
        && p.split('-')
            .all(|part| !part.is_empty() && part.chars().all(char::is_alphanumeric))
}

/// The same key for a lookup row and an address in person-service (FR-145, FR-146).
pub fn postcode_key(raw: &str) -> Option<String> {
    let key = normalise_postcode(raw);
    is_postcode(&key).then_some(key)
}

/// A bounded country/jurisdiction key after normalisation, for scoping overlapping postal code systems (FR-145).
pub fn country_key(raw: &str) -> Option<String> {
    let key = normalise_postcode(raw);
    ((2..=32).contains(&key.chars().count())
        && key
            .split('-')
            .all(|part| !part.is_empty() && part.chars().all(char::is_alphanumeric)))
    .then_some(key)
}

/// The residential area extracted from a person's current addresses (FR-146).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidentialArea {
    pub country: Option<String>,
    pub postcode: String,
}

/// A patient's area is independent of where a letter can be delivered. Prefer
/// current home addresses, otherwise consider only addresses with no stated use.
/// Never choose between conflicting areas or countries by list order or by street completeness.
pub fn residential_area(
    addresses: &serde_json::Value,
    today: jiff::civil::Date,
) -> Option<ResidentialArea> {
    use crate::communication::{contact_points::usable, postal::Postal};

    let list = match addresses {
        serde_json::Value::Array(list) => list.as_slice(),
        one => std::slice::from_ref(one),
    };
    let current = list.iter().filter(|a| usable(a, today));
    let has_home = current
        .clone()
        .any(|a| crate::communication::contact_points::marked(a, "home"));
    let mut areas = current.filter_map(|a| {
        let mut home = false;
        for field in ["use", "use_type"] {
            if let Some(value) = a.get(field).filter(|v| !v.is_null()) {
                let label = value.as_str()?.trim();
                if !label.is_empty() {
                    if !label.eq_ignore_ascii_case("home") {
                        return None;
                    }
                    home = true;
                }
            }
        }
        if home != has_home {
            return None;
        }
        let postal = Postal::read(a);
        let postcode = postcode_key(&postal.postal_code)?;
        let country = country_key(&postal.country);
        Some((country, postcode))
    });
    let (mut country, postcode) = areas.next()?;
    for (other_country, other_postcode) in areas {
        if other_postcode != postcode {
            return None;
        }
        match (&country, other_country) {
            (Some(a), Some(b)) if *a != b => return None,
            (None, Some(b)) => country = Some(b),
            _ => {}
        }
    }
    Some(ResidentialArea { country, postcode })
}

/// The postcode of [`residential_area`].
pub fn residential_postcode(
    addresses: &serde_json::Value,
    today: jiff::civil::Date,
) -> Option<String> {
    residential_area(addresses, today).map(|a| a.postcode)
}

/// The age bands, youngest first, as `person_demographics.age_band` stores them (QUAL-28).
pub const AGE_BANDS: [&str; 8] = [
    "0-15", "16-24", "25-34", "35-44", "45-54", "55-64", "65-74", "75+",
];

/// The coarse band for a date of birth on a given day (`0-15` ... `75+`).
pub fn age_band(born: jiff::civil::Date, today: jiff::civil::Date) -> &'static str {
    // `years_since` is `None` for a birth after `today`, which counts as 0.
    match crate::time::years_between(born, today).unwrap_or(0) {
        0..=15 => "0-15",
        16..=24 => "16-24",
        25..=34 => "25-34",
        35..=44 => "35-44",
        45..=54 => "45-54",
        55..=64 => "55-64",
        65..=74 => "65-74",
        _ => "75+",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_dimension_round_trips_through_its_name_and_an_unknown_name_is_none() {
        for d in [
            Dim::Specialty,
            Dim::Language,
            Dim::AgeBand,
            Dim::DeprivationQuintile,
            Dim::TimeOfDay,
            Dim::Outcome,
            Dim::Notice,
        ] {
            assert_eq!(Dim::parse(d.name()), Some(d));
        }
        for d in [
            RefillDim::NoticeBand,
            RefillDim::ReleaseClass,
            RefillDim::Specialty,
            RefillDim::Language,
            RefillDim::AgeBand,
            RefillDim::DeprivationQuintile,
        ] {
            assert_eq!(RefillDim::parse(d.name()), Some(d));
        }
        assert_eq!(Dim::parse("shoe_size"), None);
        assert_eq!(RefillDim::parse("shoe_size"), None);
    }

    /// `age_band` gives exactly the bands of `AGE_BANDS`, in order, so the database drift test of that list
    /// (QUAL-28) covers what is stored.
    #[test]
    fn age_band_gives_exactly_the_listed_bands() {
        let today = jiff::civil::date(2026, 12, 12);
        let mut seen: Vec<&str> = Vec::new();
        for years in 0..=120 {
            let band = age_band(jiff::civil::date(2026 - years, 1, 1), today);
            if seen.last() != Some(&band) {
                seen.push(band);
            }
        }
        assert_eq!(seen, AGE_BANDS);
    }

    fn rows(counts: &[i64]) -> Vec<(Vec<(String, String)>, i64)> {
        counts
            .iter()
            .enumerate()
            .map(|(i, n)| (vec![("d".to_string(), format!("v{i}"))], *n))
            .collect()
    }

    #[test]
    fn test_a_cell_under_k_is_hidden_not_zero() {
        let c = suppress(rows(&[50, 3, 40, 2, 30]), 10);
        assert_eq!(c[1].count, None);
        assert!(c[1].suppressed);
        assert_eq!(c[3].count, None);
        assert_eq!(c[0].count, Some(50));
    }

    #[test]
    fn test_a_single_hidden_cell_takes_the_smallest_visible_one_with_it() {
        let c = suppress(rows(&[50, 3, 40, 12]), 10);
        assert!(c[1].suppressed, "the small one");
        assert!(
            c[3].suppressed,
            "and the smallest visible, so the pair cannot be separated"
        );
        assert_eq!(c[0].count, Some(50));
        assert_eq!(c[2].count, Some(40));
    }

    #[test]
    fn test_nothing_hidden_when_nothing_is_small() {
        let c = suppress(rows(&[50, 40, 12]), 10);
        assert!(c.iter().all(|c| !c.suppressed));
    }

    #[test]
    fn test_csv_marks_suppressed_cells_and_defuses_formulas() {
        let r = Report {
            group_by: vec!["specialty".into()],
            k: 10,
            from: Timestamp::now(),
            to: Timestamp::now(),
            total: Some(0),
            suppressed_cells: 1,
            cells: vec![
                Cell {
                    dims: vec![("specialty".into(), "=cmd".into())],
                    count: Some(12),
                    suppressed: false,
                },
                Cell {
                    dims: vec![("specialty".into(), "a,b".into())],
                    count: None,
                    suppressed: true,
                },
            ],
        };
        let csv = r.to_csv();
        assert!(csv.contains("'=cmd,12"), "{csv}");
        assert!(csv.contains("\"a,b\",suppressed"), "{csv}");
    }

    #[test]
    fn test_age_bands_follow_the_birthday_not_the_year() {
        let d = |y, m, dd| jiff::civil::date(y, m, dd);
        let today = d(2026, 10, 19);
        assert_eq!(age_band(d(2010, 10, 19), today), "16-24", "16 today");
        assert_eq!(
            age_band(d(2010, 10, 20), today),
            "0-15",
            "15 until tomorrow"
        );
        assert_eq!(age_band(d(1951, 10, 20), today), "65-74");
        assert_eq!(age_band(d(1951, 10, 19), today), "75+");
        assert_eq!(
            age_band(d(2030, 1, 1), today),
            "0-15",
            "a future date is not a crash"
        );
    }

    /// Every band at both of its edges (QUAL-18: deleting any arm, or moving an edge, fails this).
    #[test]
    fn test_each_band_starts_and_ends_on_its_birthdays() {
        let d = |y, m, dd| jiff::civil::date(y, m, dd);
        let today = d(2026, 10, 19);
        let aged = |years: i16| d(2026 - years, 10, 19);
        let just_under = |years: i16| d(2026 - years, 10, 20);
        assert_eq!(age_band(today, today), "0-15", "born today");
        for (lowest, band) in [
            (16, "16-24"),
            (25, "25-34"),
            (35, "35-44"),
            (45, "45-54"),
            (55, "55-64"),
            (65, "65-74"),
            (75, "75+"),
        ] {
            assert_eq!(age_band(aged(lowest), today), band, "{lowest} today");
            assert_ne!(
                age_band(just_under(lowest), today),
                band,
                "{lowest} tomorrow is the band below"
            );
        }
        for (highest, band) in [
            (15, "0-15"),
            (24, "16-24"),
            (34, "25-34"),
            (44, "35-44"),
            (54, "45-54"),
            (64, "55-64"),
            (74, "65-74"),
        ] {
            assert_eq!(
                age_band(just_under(highest + 1), today),
                band,
                "{highest}, a day before {}",
                highest + 1
            );
        }
        assert_eq!(age_band(d(1900, 1, 1), today), "75+");
    }

    #[test]
    fn test_postcodes_are_normalised_and_checked_for_shape() {
        assert_eq!(normalise_postcode(" cf10 1ab "), "CF101AB");
        for code in [
            "CF101AB", "M11AE", "SA612AB", "0123", "١٢٣٤", "K1A0B1", "123-4567", "東12",
        ] {
            assert!(is_postcode(code), "{code}");
        }
        for bad in [
            "", "1", "HELLO", "123-", "-123", "1--2", "1/2", "A\0B1", "12,3",
        ] {
            assert!(!is_postcode(bad), "{bad:?}");
        }
        assert_eq!(postcode_key(" k1a\u{a0}0b1 ").as_deref(), Some("K1A0B1"));
        assert!(is_postcode(&"١".repeat(16)));
        assert!(!is_postcode(&"١".repeat(17)));
    }

    #[test]
    fn only_one_current_residential_postcode_can_supply_the_band() {
        use serde_json::json;
        let code = |addresses| residential_postcode(&addresses, jiff::civil::date(2026, 12, 29));
        let home = json!({"use":"home", "postal_code":"ab 123"});
        let plain = json!({"postalCode":"1234"});
        assert_eq!(
            code(json!([home, {"use_type":"HOME", "zip":"AB123"}])).as_deref(),
            Some("AB123")
        );
        assert_eq!(code(json!([plain, home])).as_deref(), Some("AB123"));
        assert_eq!(code(json!([plain, {"zip":"0123"}])), None);
        assert_eq!(
            code(json!([plain, {"use":"home","line":["No code"]}])),
            None
        );
        for label in ["work", "billing", "old", "temp", "unknown"] {
            assert_eq!(code(json!({"use_type":label, "zip":"1234"})), None);
        }
        assert_eq!(
            code(json!({"use":"home","use_type":"work","zip":"1234"})),
            None
        );
        assert_eq!(code(json!({"use":true,"zip":"1234"})), None);
        assert_eq!(code(json!({"zip":"1234", "period":{"start":"2027"}})), None);
        assert_eq!(code(json!({"zip":"1234", "period":"invalid"})), None);
        assert_eq!(code(json!({"zip":"a\0b1"})), None);
        // Overlapping postal codes across different countries conflict and yield None.
        assert_eq!(
            code(json!([
                {"use":"home","postal_code":"1000","country":"BE"},
                {"use":"home","postal_code":"1000","country":"CH"}
            ])),
            None
        );
        assert_eq!(
            residential_area(
                &json!([
                    {"use":"home","postal_code":"1000"},
                    {"use":"home","postal_code":"1000","country":"be"}
                ]),
                jiff::civil::date(2026, 12, 29),
            ),
            Some(ResidentialArea {
                country: Some("BE".into()),
                postcode: "1000".into(),
            })
        );
        assert_eq!(country_key(" be ").as_deref(), Some("BE"));
        assert_eq!(country_key(""), None);
        assert_eq!(country_key("A"), None);
        assert_eq!(country_key("BE,CH"), None);
    }

    /// The rates are shares to three places, and a withheld cell says so in each of its columns.
    #[test]
    fn a_refill_report_as_csv_has_its_rates_and_says_what_is_withheld() {
        assert_eq!(rate(1, 3), Some(0.333));
        assert_eq!(rate(2, 3), Some(0.667));
        assert_eq!(rate(0, 0), None);
        let cell = |band: &str, shown: Option<i64>| RefillCell {
            dims: vec![("notice_band".into(), band.into())],
            resolved: shown,
            refilled: shown.map(|_| 10),
            refill_rate: shown.and_then(|n| rate(10, n)),
            early_release_share: shown.map(|_| 1.0),
            suppressed: shown.is_none(),
        };
        let report = RefillReport {
            group_by: vec!["notice_band".into()],
            k: 10,
            from: Timestamp::UNIX_EPOCH,
            to: Timestamp::UNIX_EPOCH,
            total_resolved: Some(40),
            overall_refill_rate: None,
            suppressed_cells: 1,
            cells: vec![cell("0_days", Some(30)), cell("1_2_days", None)],
        };
        assert_eq!(
            report.to_csv(),
            "notice_band,resolved,refilled,refill_rate,early_release_share\n\
             0_days,30,10,0.333,1.000\n\
             1_2_days,suppressed,suppressed,suppressed,suppressed\n"
        );
    }
}
