//! Patient-initiated follow-up (NEW-3): the window, where a request goes, and what an episode must say before it is
//! opened. Storing episodes and requests needs the database and lives in the server's `pifu` module, which re-exports
//! this one.

use crate::analytics::Cell;
use crate::validation::named_person;
use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

crate::string_enum! {
    /// How a request reached the PAS.
    pub enum RequestChannel {
        Staff = "staff",
        Phone = "phone",
        Text = "text",
        ReplyLink = "reply_link",
        Portal = "portal",
    }
}

crate::string_enum! {
    /// Whether an episode is still open.
    pub enum EpisodeStatus {
        Active = "active",
        Closed = "closed",
    }
}

crate::string_enum! {
    /// Where a PIFU request goes for action.
    pub enum RequestRoute {
        Booking = "booking",
        Person = "person",
    }
}

/// The longest window an episode may be opened or extended for.
pub const MAX_WINDOW_DAYS: i64 = 730;

/// Where a request goes: a booking task inside the window, a person's decision after it.
pub fn route_for(now: Timestamp, expires_at: Timestamp) -> RequestRoute {
    if now < expires_at {
        RequestRoute::Booking
    } else {
        RequestRoute::Person
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
#[schema(as = pifu::Episode)]
pub struct Episode {
    pub id: Uuid,
    pub person_id: Uuid,
    pub service_type: String,
    pub conditions: String,
    pub opened_by: String,
    pub opened_at: Timestamp,
    pub expires_at: Timestamp,
    #[schema(required = true)]
    pub urgent_override_by: Option<String>,
    pub extended_count: i32,
    pub status: EpisodeStatus,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
#[schema(as = pifu::Request)]
pub struct Request {
    pub id: Uuid,
    pub episode_id: Uuid,
    pub person_id: Uuid,
    pub service_type: String,
    pub requested_at: Timestamp,
    pub channel: RequestChannel,
    pub route: RequestRoute,
}

/// What a clinician supplies to open an episode.
#[derive(Debug, Clone, Copy)]
pub struct NewEpisode<'a> {
    pub service_type: &'a str,
    pub conditions: &'a str,
    pub expires_at: Timestamp,
    pub opened_by: &'a str,
    /// Required when the service is on the urgent follow-up list.
    pub urgent_override_by: Option<&'a str>,
}

/// What the review decides.
#[derive(Debug, Clone, Copy)]
pub enum Decision {
    Discharge,
    Extend(Timestamp),
}

/// The words of a [`NewEpisode`], trimmed and checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedEpisode<'a> {
    pub opened_by: &'a str,
    pub service_type: &'a str,
    pub conditions: &'a str,
    pub urgent_override_by: Option<&'a str>,
}

impl<'a> NewEpisode<'a> {
    /// A named clinician, a service, conditions a patient can follow, and a window that ends in the future. Whether the
    /// service needs the override is for the caller, who can read the urgent follow-up list.
    pub fn check(&self, now: Timestamp) -> Result<CheckedEpisode<'a>> {
        let opened_by = named_person(
            self.opened_by,
            "opened_by: the clinician opening the episode is required",
        )?;
        let service_type = self.service_type.trim();
        if service_type.is_empty() || service_type.chars().count() > 100 {
            return Err(Error::validation(
                "service_type is required (at most 100 characters)",
            ));
        }
        let conditions = self.conditions.trim();
        if !(10..=1000).contains(&conditions.chars().count())
            || conditions.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(Error::validation(
                "conditions: write the conditions for the patient, 10 to 1000 characters",
            ));
        }
        check_window(now, self.expires_at)?;
        let urgent_override_by = self
            .urgent_override_by
            .map(|o| named_person(o, "urgent_override_by must be a name"))
            .transpose()?;
        Ok(CheckedEpisode {
            opened_by,
            service_type,
            conditions,
            urgent_override_by,
        })
    }
}

/// The uptake report: counts only, no identifiers, small cells withheld.
#[derive(Debug, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct UptakeReport {
    pub k: i64,
    pub cells: Vec<Cell>,
}

/// A window ends after `now` and at most [`MAX_WINDOW_DAYS`] later.
pub fn check_window(now: Timestamp, until: Timestamp) -> Result<()> {
    if until <= now {
        return Err(Error::validation("the window must end in the future"));
    }
    if until > crate::time::plus(now, crate::time::try_days(MAX_WINDOW_DAYS)?)? {
        return Err(Error::validation(format!(
            "the window may be at most {MAX_WINDOW_DAYS} days"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    #[test]
    fn inside_the_window_is_a_booking_and_at_or_after_its_end_is_a_person() {
        let end = Timestamp::now() + crate::time::days(10);
        assert_eq!(
            route_for(end - SignedDuration::from_secs(1), end),
            "booking"
        );
        assert_eq!(route_for(end, end), "person");
        assert_eq!(route_for(end + crate::time::days(1), end), "person");
    }

    #[test]
    fn a_window_must_end_in_the_future_and_within_two_years() {
        let now = Timestamp::now();
        assert!(check_window(now, now - crate::time::days(1)).is_err());
        assert!(
            check_window(
                now,
                now + crate::time::try_days(MAX_WINDOW_DAYS + 1).unwrap()
            )
            .is_err()
        );
        assert!(check_window(now, now + crate::time::days(180)).is_ok());
    }

    #[test]
    fn a_window_may_be_exactly_two_years() {
        let now = Timestamp::UNIX_EPOCH;
        let longest = crate::time::try_days(MAX_WINDOW_DAYS).unwrap();
        assert!(check_window(now, now + longest).is_ok());
        assert!(check_window(now, now).is_err());
    }

    #[test]
    fn an_episode_is_trimmed_and_checked_at_each_limit() {
        let now = Timestamp::UNIX_EPOCH;
        let new = NewEpisode {
            service_type: " dermatology ",
            conditions: " Call us if it\ngets worse. ",
            expires_at: now + crate::time::days(30),
            opened_by: " Dr Evans ",
            urgent_override_by: None,
        };
        let kept = new.check(now).unwrap();
        assert_eq!(kept.opened_by, "Dr Evans");
        assert_eq!(kept.service_type, "dermatology");
        assert_eq!(kept.conditions, "Call us if it\ngets worse.");
        assert_eq!(kept.urgent_override_by, None);

        let named = NewEpisode {
            urgent_override_by: Some(" Dr Rees "),
            ..new
        };
        assert_eq!(
            named.check(now).unwrap().urgent_override_by,
            Some("Dr Rees")
        );
        let (s100, s101) = ("山".repeat(100), "山".repeat(101));
        let (c10, c1000) = ("山".repeat(10), "山".repeat(1000));
        let (c9, c1001) = ("山".repeat(9), "山".repeat(1001));
        for (service_type, conditions, taken) in [
            (s100.as_str(), c10.as_str(), true),
            (s100.as_str(), c1000.as_str(), true),
            (s101.as_str(), c10.as_str(), false),
            ("  ", c10.as_str(), false),
            ("dermatology", c9.as_str(), false),
            ("dermatology", c1001.as_str(), false),
            ("dermatology", "Call us if\tit gets worse", false),
        ] {
            let e = NewEpisode {
                service_type,
                conditions,
                ..new
            };
            assert_eq!(e.check(now).is_ok(), taken, "{service_type} {conditions}");
        }
        for bad in [
            NewEpisode {
                opened_by: " ",
                ..new
            },
            NewEpisode {
                expires_at: now,
                ..new
            },
            NewEpisode {
                urgent_override_by: Some(" "),
                ..new
            },
        ] {
            assert!(bad.check(now).is_err(), "{bad:?}");
        }
    }
}
