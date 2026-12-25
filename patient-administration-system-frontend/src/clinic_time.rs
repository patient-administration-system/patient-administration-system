//! Times on the clinic's clock (`PAS_TIMEZONE`, the setting the PAS reads), and the name of that clock (FND-92).
//!
//! A person reads "09:30" as the time on the wall. So a page shows a time in the clinic's zone and names the zone.
//! There is no default zone (NFR-41): with the setting unset a page shows UTC, and says "UTC".

use jiff::{Timestamp, civil::DateTime, tz::TimeZone};

/// The setting that names the clinic's IANA time zone.
pub const SETTING: &str = "PAS_TIMEZONE";

/// The clinic's clock: its zone, and what to call it on a page.
#[derive(Debug, Clone)]
pub struct Clock {
    zone: TimeZone,
    pub name: String,
    /// Whether the setting names it. While it does not, times are shown in UTC and none may be entered (NFR-41).
    pub is_set: bool,
}

impl Clock {
    /// The clock of `name`, or UTC when it is unset or blank.
    ///
    /// # Errors
    ///
    /// Fails, naming the setting, when `name` is not a time zone.
    pub fn named(name: Option<&str>) -> Result<Self, String> {
        let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
            return Ok(Self::utc());
        };
        let zone = TimeZone::get(name)
            .map_err(|e| format!("{SETTING}={name:?} is not a time zone name: {e}"))?;
        Ok(Self {
            zone,
            name: name.to_string(),
            is_set: true,
        })
    }

    fn utc() -> Self {
        Self {
            zone: TimeZone::UTC,
            name: "UTC".to_string(),
            is_set: false,
        }
    }

    /// The clinic's clock. The service does not start with a name that is not a zone, so UTC, which the page then
    /// names, is only for a setting that is not there.
    pub fn of_the_clinic() -> Self {
        let name = std::env::var(SETTING).ok();
        match Self::named(name.as_deref()) {
            Ok(clock) => clock,
            Err(e) => {
                tracing::warn!(error = %e, "times are shown in UTC");
                Self::utc()
            }
        }
    }

    /// `Wed 2027-07-14 09:30 → 10:00`.
    pub fn span(&self, start: Timestamp, end: Timestamp) -> String {
        format!(
            "{} → {}",
            start
                .to_zoned_datetime(self.zone.clone())
                .strftime("%a %Y-%m-%d %H:%M"),
            end.to_zoned_datetime(self.zone.clone()).strftime("%H:%M"),
        )
    }

    /// The instant a person means by a date and a time on the clinic's clock, as a `datetime-local` field sends it. `None`
    /// when it is not one, or is in the hour that is skipped when the clocks go forward, or when no zone is set. In the hour
    /// that comes twice when they go back it is the first.
    pub fn instant(&self, entered: &str) -> Option<Timestamp> {
        if !self.is_set {
            return None;
        }
        let on_the_wall: DateTime = entered.trim().parse().ok()?;
        let zoned = on_the_wall.to_zoned_datetime(self.zone.clone()).ok()?;
        (zoned.datetime() == on_the_wall).then(|| zoned.timestamp())
    }

    /// `2027-07-14 09:30:05`.
    pub fn to_the_second(&self, at: Timestamp) -> String {
        at.to_zoned_datetime(self.zone.clone())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summer_slot_shows_the_hour_on_the_clinics_wall() {
        let (start, end) = (
            "2027-07-14T08:30:00Z".parse().unwrap(),
            "2027-07-14T09:00:00Z".parse().unwrap(),
        );
        let clinic = Clock::named(Some("Europe/London")).unwrap();
        assert_eq!(clinic.span(start, end), "Wed 2027-07-14 09:30 → 10:00");
        assert_eq!(clinic.to_the_second(start), "2027-07-14 09:30:00");
        assert_eq!(clinic.name, "Europe/London");
        // The day is the clinic's too.
        let late = "2027-07-14T23:30:00Z".parse().unwrap();
        assert!(clinic.to_the_second(late).starts_with("2027-07-15"));
    }

    #[test]
    fn a_time_entered_is_on_the_clinics_clock() {
        let clinic = Clock::named(Some("Europe/London")).unwrap();
        let is = |entered: &str, at: &str| {
            assert_eq!(clinic.instant(entered), Some(at.parse().unwrap()));
        };
        is("2027-07-14T09:30", "2027-07-14T08:30:00Z");
        is(" 2027-01-14T09:30:05 ", "2027-01-14T09:30:05Z");
        // The hour that comes twice, and the one that never comes.
        is("2027-10-31T01:30", "2027-10-31T00:30:00Z");
        for no in ["2027-03-28T01:30", "", "yesterday", "14/07/2027 09:30"] {
            assert_eq!(clinic.instant(no), None, "{no}");
        }
        // UTC is a zone when somebody chose it, and not when nobody did (NFR-41).
        let utc = Clock::named(Some("UTC")).unwrap();
        assert!(utc.instant("2027-07-14T09:30").is_some());
        let unset = Clock::named(None).unwrap();
        assert_eq!(unset.instant("2027-07-14T09:30"), None);
    }

    #[test]
    fn with_no_zone_set_the_page_says_utc_and_a_wrong_name_is_refused() {
        for unset in [None, Some("  ")] {
            assert_eq!(Clock::named(unset).unwrap().name, "UTC");
        }
        let refusal = Clock::named(Some("Mars/Olympus")).unwrap_err();
        assert!(
            refusal.contains(SETTING) && refusal.contains("Mars/Olympus"),
            "{refusal}"
        );
    }

    /// The service refuses to start with such a name; if it changes later, a page shows UTC and says so.
    #[test]
    fn a_name_that_is_no_longer_a_zone_shows_utc_by_name() {
        let was = std::env::var_os(SETTING);
        // SAFETY: no other unit test of this crate reads or sets this variable.
        unsafe { std::env::set_var(SETTING, "Mars/Olympus") };
        let clock = Clock::of_the_clinic();
        // SAFETY: as above.
        unsafe {
            match was {
                Some(v) => std::env::set_var(SETTING, v),
                None => std::env::remove_var(SETTING),
            }
        }
        assert_eq!(clock.name, "UTC");
    }
}
