//! models

use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub mod admission;
pub mod appointment;
pub mod appointment_series;
pub mod billing;
pub mod communication;
pub mod consent;
pub mod coverage;
pub mod encounter;
pub mod facility;
pub mod rtt;
pub mod schedule;
pub mod states;
pub mod waitlist;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Gender {
    Male,
    Female,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NameUse {
    Usual,
    Official,
    Temp,
    Nickname,
    Anonymous,
    Old,
    Maiden,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AddressUse {
    Home,
    Work,
    Temp,
    Old,
    Billing,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Address {
    pub use_type: Option<AddressUse>,
    pub line1: Option<String>,
    pub line2: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub postal_code: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ContactPointSystem {
    Phone,
    Fax,
    Email,
    Pager,
    Url,
    Sms,
    Other,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ContactPointUse {
    Home,
    Work,
    Temp,
    Old,
    Mobile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactPoint {
    pub system: ContactPointSystem,
    pub value: String,
    pub use_type: Option<ContactPointUse>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct Iso4217(pub String);

impl Iso4217 {
    pub fn new(code: &str) -> Result<Self> {
        if code.len() != 3 {
            return Err(Error::validation(format!(
                "ISO 4217 code must be 3 characters, got {}",
                code.len()
            )));
        }
        if !code.chars().all(|c| c.is_ascii_uppercase()) {
            return Err(Error::validation(format!(
                "ISO 4217 code must be uppercase ASCII letters, got {code:?}"
            )));
        }
        Ok(Self(code.to_string()))
    }

    /// How many decimal places an amount in this currency can have (ISO 4217, minor units): two, but for the ones
    /// listed. A code not in the standard's list gets two, as most have (RCA-MON-3).
    pub fn minor_units(&self) -> u32 {
        match self.0.as_str() {
            "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF"
            | "UGX" | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
            "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
            "CLF" | "UYW" => 4,
            _ => 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Money {
    /// A decimal in a string, so no precision is lost.
    #[schema(value_type = String)]
    pub amount: Decimal,
    pub currency: Iso4217,
}

impl Money {
    pub fn new(amount: Decimal, currency: Iso4217) -> Self {
        Self { amount, currency }
    }

    /// An amount as someone sent it: a plain decimal that is held exactly, with no more places than the currency has
    /// (RCA-MON-3, RCA-IN-2). Ending zeros do not count, so `10.500` pounds is `10.50`. It is refused, never rounded.
    pub fn parse(amount: &str, currency: Iso4217) -> Result<Self> {
        let exact = Decimal::from_str_exact(amount.trim()).map_err(|_| {
            Error::validation("the amount is not a decimal number that can be held")
        })?;
        if exact.normalize().scale() > currency.minor_units() {
            return Err(Error::validation(format!(
                "an amount in {} has at most {} decimal places",
                currency.0,
                currency.minor_units()
            )));
        }
        Ok(Self::new(exact, currency))
    }

    pub fn zero(currency: Iso4217) -> Self {
        Self {
            amount: Decimal::ZERO,
            currency,
        }
    }

    pub fn try_add(self, other: Money) -> Result<Money> {
        if self.currency != other.currency {
            return Err(Error::validation(format!(
                "Cannot add Money with different currencies: {} vs {}",
                self.currency.0, other.currency.0
            )));
        }
        // `Decimal`'s `+` panics on overflow; the checked sum is an error naming the figure (RCA-MON-4).
        let amount = self
            .amount
            .checked_add(other.amount)
            .ok_or_else(|| Error::validation("a money total is too large to hold"))?;
        Ok(Money {
            amount,
            currency: self.currency,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl TimeRange {
    pub fn is_valid(&self) -> bool {
        self.start < self.end
    }

    pub fn overlaps(&self, other: &TimeRange) -> bool {
        self.start < other.end && other.start < self.end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use rust_decimal::Decimal;

    #[test]
    fn a_range_that_ends_when_it_starts_is_not_one() {
        let start = Timestamp::UNIX_EPOCH;
        let lasting = |nanoseconds| TimeRange {
            start,
            end: start + jiff::SignedDuration::from_nanos(nanoseconds),
        };
        assert!(lasting(1).is_valid());
        assert!(!lasting(0).is_valid());
        assert!(!lasting(-1).is_valid());
    }

    #[test]
    fn an_amount_is_held_exactly_or_refused() {
        let parse = |a: &str, c: &str| Money::parse(a, Iso4217::new(c).unwrap());
        for (amount, currency) in [
            ("10.99", "GBP"),
            ("10.500", "GBP"),
            ("1200", "JPY"),
            ("1200.0", "JPY"),
            ("1.234", "KWD"),
            ("0.0001", "CLF"),
            (" -3.10 ", "EUR"),
        ] {
            let m = parse(amount, currency).unwrap();
            assert_eq!(m.amount, amount.trim().parse::<Decimal>().unwrap());
            assert_eq!(m.currency.0, currency);
        }
        for (amount, currency) in [
            ("10.999", "GBP"),
            ("0.5", "JPY"),
            ("1.2345", "KWD"),
            ("0.00001", "CLF"),
            // More digits than a decimal holds: reading it plainly would round it.
            ("0.12345678901234567890123456789", "GBP"),
            ("99999999999999999999999999999999", "GBP"),
            ("ten", "GBP"),
            ("", "GBP"),
            ("1e3", "GBP"),
        ] {
            assert!(parse(amount, currency).is_err(), "{amount} {currency}");
        }
    }

    #[test]
    fn test_iso4217_accepts_usd() {
        let c = Iso4217::new("USD").expect("USD should be valid");
        assert_eq!(c.0, "USD");
    }

    #[test]
    fn test_iso4217_rejects_lowercase() {
        assert!(Iso4217::new("us").is_err());
        assert!(Iso4217::new("usd").is_err());
    }

    #[test]
    fn test_iso4217_rejects_wrong_length() {
        assert!(Iso4217::new("USDD").is_err());
        assert!(Iso4217::new("US").is_err());
        assert!(Iso4217::new("").is_err());
    }

    #[test]
    fn test_money_try_add_same_currency() {
        let usd = Iso4217::new("USD").unwrap();
        let a = Money::new(Decimal::new(100, 0), usd.clone());
        let b = Money::new(Decimal::new(50, 0), usd);
        let sum = a.try_add(b).expect("same currency should add");
        assert_eq!(sum.amount, Decimal::new(150, 0));
        assert_eq!(sum.currency.0, "USD");
    }

    #[test]
    fn test_money_try_add_different_currencies() {
        let usd = Iso4217::new("USD").unwrap();
        let eur = Iso4217::new("EUR").unwrap();
        let a = Money::new(Decimal::new(100, 0), usd);
        let b = Money::new(Decimal::new(50, 0), eur);
        assert!(a.try_add(b).is_err());
    }

    #[test]
    fn test_money_zero() {
        let usd = Iso4217::new("USD").unwrap();
        let z = Money::zero(usd);
        assert_eq!(z.amount, Decimal::ZERO);
    }

    #[test]
    fn test_time_range_overlaps_true() {
        let a = TimeRange {
            start: crate::time::utc(2026, 5, 20, 9, 0, 0),
            end: crate::time::utc(2026, 5, 20, 11, 0, 0),
        };
        let b = TimeRange {
            start: crate::time::utc(2026, 5, 20, 10, 0, 0),
            end: crate::time::utc(2026, 5, 20, 12, 0, 0),
        };
        assert!(a.overlaps(&b));
        assert!(b.overlaps(&a));
    }

    #[test]
    fn test_time_range_overlaps_adjacent_is_false() {
        let a = TimeRange {
            start: crate::time::utc(2026, 5, 20, 9, 0, 0),
            end: crate::time::utc(2026, 5, 20, 10, 0, 0),
        };
        let b = TimeRange {
            start: crate::time::utc(2026, 5, 20, 10, 0, 0),
            end: crate::time::utc(2026, 5, 20, 11, 0, 0),
        };
        assert!(!a.overlaps(&b));
        assert!(!b.overlaps(&a));
    }

    #[test]
    fn test_time_range_overlaps_disjoint() {
        let a = TimeRange {
            start: crate::time::utc(2026, 5, 20, 9, 0, 0),
            end: crate::time::utc(2026, 5, 20, 10, 0, 0),
        };
        let b = TimeRange {
            start: crate::time::utc(2026, 5, 20, 11, 0, 0),
            end: crate::time::utc(2026, 5, 20, 12, 0, 0),
        };
        assert!(!a.overlaps(&b));
        assert!(!b.overlaps(&a));
    }

    #[test]
    fn test_time_range_is_valid() {
        let good = TimeRange {
            start: crate::time::utc(2026, 5, 20, 9, 0, 0),
            end: crate::time::utc(2026, 5, 20, 10, 0, 0),
        };
        assert!(good.is_valid());
        let bad = TimeRange {
            start: crate::time::utc(2026, 5, 20, 10, 0, 0),
            end: crate::time::utc(2026, 5, 20, 9, 0, 0),
        };
        assert!(!bad.is_valid());
    }

    #[test]
    fn test_gender_serde_roundtrip() {
        for g in [Gender::Male, Gender::Female, Gender::Other, Gender::Unknown] {
            let json = serde_json::to_string(&g).expect("serialize");
            let back: Gender = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, g);
        }
        // Verify lowercase rename
        assert_eq!(serde_json::to_string(&Gender::Male).unwrap(), "\"male\"");
        assert_eq!(
            serde_json::to_string(&Gender::Female).unwrap(),
            "\"female\""
        );
    }

    #[test]
    fn money_adds_in_one_currency_and_refuses_a_mismatch_or_an_overflow() {
        let gbp = Iso4217::new("GBP").unwrap();
        let usd = Iso4217::new("USD").unwrap();
        let a = Money::new(Decimal::new(150, 2), gbp.clone());
        let b = Money::new(Decimal::new(275, 2), gbp.clone());
        assert_eq!(a.clone().try_add(b).unwrap().amount, Decimal::new(425, 2));
        let e = a
            .clone()
            .try_add(Money::new(Decimal::new(1, 0), usd))
            .unwrap_err()
            .to_string();
        assert!(e.contains("different currencies"), "{e}");
        let huge = Money::new(Decimal::MAX, gbp);
        let e = huge.clone().try_add(huge).unwrap_err().to_string();
        assert!(e.contains("too large"), "{e}");
    }
}
