//! Quiet hours, which channels they and an opt-out cover, and how an opt-out names its subject (PILOT-7). The
//! server's \`communication::consent\` stores and reads the opt-outs; its header has the rules in words.

use jiff::{Timestamp, civil::Time};
use uuid::Uuid;

use crate::config::env;
use crate::models::communication::{DeliveryChannel, OptOutChannel};
use crate::models::consent::Consent;
use crate::{Error, Result};

/// Environment variable selecting the marketing-consent rule set (QUAL-40 finding 11, NFR-26).
pub const MARKETING_POLICY_ENV: &str = "PAS_MARKETING_POLICY";

/// Jurisdiction-configurable rule for outbound messages declared as marketing (`purpose = "marketing"`).
///
/// Service messages (appointment reminders, changes, replies) are never subject to this policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarketingConsentPolicy {
    /// Every marketing message on every channel requires an active `Marketing` consent (default; FR-121).
    #[default]
    ExplicitOptIn,
    /// All marketing messages are refused on every channel, even if a `Marketing` consent exists.
    Prohibited,
    /// Electronic channels require an active `Marketing` consent; addressed postal `Print` does not, unless the patient
    /// has taken theirs back.
    ElectronicOptInPostalAllowed,
    /// Every marketing message requires an active `Marketing` consent with a non-empty `method`
    /// and a finite `expiry_date`.
    DocumentedTimeBoundedOptIn,
}

impl MarketingConsentPolicy {
    /// Stable configuration identifier for this policy.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitOptIn => "explicit_opt_in",
            Self::Prohibited => "prohibited",
            Self::ElectronicOptInPostalAllowed => "electronic_opt_in_postal_allowed",
            Self::DocumentedTimeBoundedOptIn => "documented_time_bounded_opt_in",
        }
    }

    /// Parse a policy name (case-insensitive, trimmed).
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "explicit_opt_in" => Ok(Self::ExplicitOptIn),
            "prohibited" => Ok(Self::Prohibited),
            "electronic_opt_in_postal_allowed" => Ok(Self::ElectronicOptInPostalAllowed),
            "documented_time_bounded_opt_in" => Ok(Self::DocumentedTimeBoundedOptIn),
            other => Err(Error::validation(format!(
                "{MARKETING_POLICY_ENV} must be one of explicit_opt_in, prohibited, electronic_opt_in_postal_allowed, documented_time_bounded_opt_in; got {other:?}"
            ))),
        }
    }

    /// Read from `PAS_MARKETING_POLICY`; unset or blank defaults to [`Self::ExplicitOptIn`].
    pub fn from_env() -> Result<Self> {
        match env::text(MARKETING_POLICY_ENV) {
            Some(v) => Self::parse(&v),
            None => Ok(Self::ExplicitOptIn),
        }
    }

    /// Check whether a marketing message on `channel` is permitted given the patient's active
    /// `Marketing` consents (already filtered to active, unexpired, unrevoked rows). `withdrawn` says that they gave one and
    /// took it back, which is an objection to marketing by any channel (FND-224).
    pub fn allows_marketing(
        self,
        channel: DeliveryChannel,
        active_marketing_consents: &[&Consent],
        withdrawn: bool,
    ) -> std::result::Result<(), &'static str> {
        match self {
            Self::Prohibited => Err("marketing messages are prohibited by policy"),
            Self::ExplicitOptIn => {
                if active_marketing_consents.is_empty() {
                    Err("the patient has not given an active Marketing consent")
                } else {
                    Ok(())
                }
            }
            Self::ElectronicOptInPostalAllowed => {
                if !active_marketing_consents.is_empty()
                    || (channel == DeliveryChannel::Print && !withdrawn)
                {
                    Ok(())
                } else if withdrawn {
                    Err("the patient has withdrawn their consent to marketing")
                } else {
                    Err("the patient has not given an active Marketing consent")
                }
            }
            Self::DocumentedTimeBoundedOptIn => {
                let valid = active_marketing_consents.iter().any(|c| {
                    c.expiry_date.is_some()
                        && c.method.as_deref().is_some_and(|m| !m.trim().is_empty())
                });
                if valid {
                    Ok(())
                } else {
                    Err(
                        "marketing requires an active Marketing consent with a recorded method and expiry date",
                    )
                }
            }
        }
    }
}

/// The default window: nothing intrusive between 9pm and 8am.
pub const DEFAULT_QUIET_HOURS: &str = "21:00-08:00";

/// A daily window in clinic time. It may cross midnight (`21:00-08:00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    start: Time,
    end: Time,
}

impl QuietHours {
    /// Parse `HH:MM-HH:MM`. Equal ends are refused (they would mean "never" or "always").
    pub fn parse(spec: &str) -> Result<Self> {
        let bad = || {
            Error::validation(format!(
                "PAS_QUIET_HOURS must look like 21:00-08:00, got {spec:?}"
            ))
        };
        let (a, b) = spec.trim().split_once('-').ok_or_else(bad)?;
        let start = a.trim().parse::<jiff::civil::Time>().map_err(|_| bad())?;
        let end = b.trim().parse::<jiff::civil::Time>().map_err(|_| bad())?;
        if start == end {
            return Err(bad());
        }
        Ok(Self { start, end })
    }

    /// From `PAS_QUIET_HOURS`: unset means the default, `off` means none.
    pub fn from_env() -> Result<Option<Self>> {
        match env::text("PAS_QUIET_HOURS") {
            Some(v) if v.trim().eq_ignore_ascii_case("off") => Ok(None),
            Some(v) => Self::parse(&v).map(Some),
            None => Self::parse(DEFAULT_QUIET_HOURS).map(Some),
        }
    }

    /// Is this instant inside the window, as the clinic's clock reads it?
    pub fn contains(&self, at: Timestamp, tz: jiff::tz::TimeZone) -> bool {
        let t = at.to_zoned_datetime(tz.clone()).time();
        if self.start < self.end {
            t >= self.start && t < self.end
        } else {
            t >= self.start || t < self.end
        }
    }
}

/// The text-style channels. A STOP or START covers all of them: "stop texting me" is not
/// specific to the app the word was typed in.
pub const TEXT_CHANNELS: [OptOutChannel; 3] = [
    OptOutChannel::Sms,
    OptOutChannel::WhatsApp,
    OptOutChannel::AppleMessages,
];

/// Channels held back during quiet hours.
pub fn is_intrusive(channel: DeliveryChannel) -> bool {
    matches!(
        channel,
        DeliveryChannel::Sms | DeliveryChannel::WhatsApp | DeliveryChannel::AppleMessages
    )
}

/// The opt-out channel name, or none for channels that cannot be opted out of one by one.
pub fn optout_channel(channel: DeliveryChannel) -> Option<OptOutChannel> {
    match channel {
        DeliveryChannel::Sms => Some(OptOutChannel::Sms),
        DeliveryChannel::WhatsApp => Some(OptOutChannel::WhatsApp),
        DeliveryChannel::AppleMessages => Some(OptOutChannel::AppleMessages),
        DeliveryChannel::Email => Some(OptOutChannel::Email),
        DeliveryChannel::Portal | DeliveryChannel::Print => None,
    }
}

pub fn person_subject(person: Uuid) -> String {
    format!("person:{person}")
}

/// The subject for an address exactly as given; email addresses ignore case. A number is stored in E.164, so one that
/// may be in another form goes through the server's `communication::consent` first (FR-49).
pub fn address_subject(address: &str) -> String {
    format!("address:{}", address.trim().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(h: i8, m: i8) -> Timestamp {
        crate::time::utc(2026, 11, 3, h, m, 0) // November: London is GMT, same as UTC
    }
    fn london() -> jiff::tz::TimeZone {
        crate::time::zone(crate::config::env::EXAMPLE_TIME_ZONE).unwrap()
    }

    #[test]
    fn test_a_window_that_crosses_midnight() {
        let q = QuietHours::parse("21:00-08:00").unwrap();
        for (h, m, inside) in [
            (20, 59, false),
            (21, 0, true),
            (23, 59, true),
            (0, 0, true),
            (7, 59, true),
            (8, 0, false),
            (12, 0, false),
        ] {
            assert_eq!(q.contains(utc(h, m), london()), inside, "{h}:{m:02}");
        }
    }

    #[test]
    fn test_a_window_inside_one_day() {
        let q = QuietHours::parse("13:00-14:00").unwrap();
        assert!(q.contains(utc(13, 30), london()));
        assert!(!q.contains(utc(14, 0), london()));
        assert!(!q.contains(utc(12, 59), london()));
    }

    #[test]
    fn test_the_clinic_clock_not_utc_decides() {
        // In July London is UTC+1: 20:30 UTC is 21:30 there, so quiet; 06:59 UTC is 07:59, still quiet.
        let q = QuietHours::parse("21:00-08:00").unwrap();
        let july = |h, m| crate::time::utc(2026, 7, 7, h, m, 0);
        assert!(q.contains(july(20, 30), london()));
        assert!(!q.contains(july(20, 30), jiff::tz::TimeZone::UTC));
        assert!(q.contains(july(6, 59), london()));
        assert!(!q.contains(july(7, 0), london()));
    }

    #[test]
    fn test_bad_windows_are_refused() {
        for bad in [
            "",
            "21:00",
            "21:00-21:00",
            "25:00-08:00",
            "21:00-8",
            "a-b",
            "21:00 to 08:00",
        ] {
            assert!(QuietHours::parse(bad).is_err(), "{bad:?}");
        }
        assert!(QuietHours::parse(" 21:00 - 08:00 ").is_ok());
    }

    #[test]
    fn test_only_text_style_channels_are_intrusive_and_only_some_can_be_opted_out() {
        use DeliveryChannel::*;
        assert!(is_intrusive(Sms) && is_intrusive(WhatsApp) && is_intrusive(AppleMessages));
        assert!(!is_intrusive(Email) && !is_intrusive(Portal) && !is_intrusive(Print));
        assert_eq!(optout_channel(Sms), Some(OptOutChannel::Sms));
        assert_eq!(optout_channel(Portal), None);
    }

    #[test]
    fn test_subjects_are_stable() {
        assert_eq!(address_subject(" A@B.Com "), "address:a@b.com");
        assert_eq!(address_subject("+447700900123"), "address:+447700900123");
        // Stored with every opt-out: the same text for two people would make one person's STOP the other's.
        let id = Uuid::from_u128(7);
        assert_eq!(
            person_subject(id),
            "person:00000000-0000-0000-0000-000000000007"
        );
    }

    // QUAL-18: the two gaps mutation testing found, the ends of the window and how the setting is read.

    fn winter(h: i8, m: i8) -> jiff::Timestamp {
        // A winter date, so London is UTC and the hours read plainly.
        jiff::civil::date(2030, 1, 15)
            .at(h, m, 0, 0)
            .to_zoned_datetime(london())
            .unwrap()
            .timestamp()
    }

    #[test]
    fn the_window_starts_on_its_first_minute_and_ends_before_its_last() {
        let q = QuietHours::parse("21:00-08:00").unwrap();
        assert!(!q.contains(winter(20, 59), london()));
        assert!(
            q.contains(winter(21, 0), london()),
            "21:00 is already quiet"
        );
        assert!(q.contains(winter(0, 0), london()));
        assert!(q.contains(winter(7, 59), london()));
        assert!(
            !q.contains(winter(8, 0), london()),
            "08:00 is no longer quiet"
        );

        let day = QuietHours::parse("13:00-14:00").unwrap();
        assert!(day.contains(winter(13, 0), london()));
        assert!(
            !day.contains(winter(14, 0), london()),
            "14:00 is no longer quiet"
        );
        assert!(!day.contains(winter(12, 59), london()));
    }

    #[test]
    fn the_setting_is_read_as_written_off_or_the_default() {
        let read = |v: Option<&str>| {
            // SAFETY: test-only, and no other test in this crate reads or sets this variable.
            unsafe {
                match v {
                    Some(v) => std::env::set_var("PAS_QUIET_HOURS", v),
                    None => std::env::remove_var("PAS_QUIET_HOURS"),
                }
            }
            QuietHours::from_env()
        };
        let default = QuietHours::parse(DEFAULT_QUIET_HOURS).unwrap();
        assert_eq!(
            read(None).unwrap(),
            Some(default),
            "unset means the default"
        );
        assert_eq!(read(Some("off")).unwrap(), None);
        assert_eq!(read(Some(" OFF ")).unwrap(), None);
        assert_eq!(
            read(Some("22:30-07:00")).unwrap(),
            Some(QuietHours::parse("22:30-07:00").unwrap())
        );
        assert!(
            read(Some("nonsense")).is_err(),
            "a set but unreadable value is refused"
        );
        let _ = read(None);
    }

    #[test]
    fn marketing_consent_policies_enforce_each_regime_rule() {
        use crate::models::consent::ConsentType;

        for p in [
            MarketingConsentPolicy::ExplicitOptIn,
            MarketingConsentPolicy::Prohibited,
            MarketingConsentPolicy::ElectronicOptInPostalAllowed,
            MarketingConsentPolicy::DocumentedTimeBoundedOptIn,
        ] {
            assert_eq!(MarketingConsentPolicy::parse(p.as_str()).unwrap(), p);
        }
        assert!(MarketingConsentPolicy::parse("unknown").is_err());

        let today = jiff::civil::date(2026, 12, 29);
        let pid = Uuid::new_v4();
        let bare = Consent::new(pid, ConsentType::Marketing, today);
        let mut method_only = bare.clone();
        method_only.method = Some("written".into());
        let mut documented = method_only.clone();
        documented.expiry_date = Some(jiff::civil::date(2027, 12, 29));

        // ExplicitOptIn (default): needs any active marketing consent on every channel.
        let p = MarketingConsentPolicy::ExplicitOptIn;
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Sms, &[], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[&bare], false)
                .is_ok()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Sms, &[&bare], false)
                .is_ok()
        );

        // Prohibited: refuses marketing even with documented consent.
        let p = MarketingConsentPolicy::Prohibited;
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[&documented], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Sms, &[&documented], false)
                .is_err()
        );

        // ElectronicOptInPostalAllowed: allows Print without consent, requires consent on electronic channels.
        let p = MarketingConsentPolicy::ElectronicOptInPostalAllowed;
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[], false)
                .is_ok()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Sms, &[], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Email, &[], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Sms, &[&bare], false)
                .is_ok()
        );

        // One who has said no to marketing is not sent it by post either (FND-224).
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[], true)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[&bare], false)
                .is_ok()
        );

        // DocumentedTimeBoundedOptIn: requires both non-empty method and finite expiry_date.
        let p = MarketingConsentPolicy::DocumentedTimeBoundedOptIn;
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[&bare], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[&method_only], false)
                .is_err()
        );
        assert!(
            p.allows_marketing(DeliveryChannel::Print, &[&documented], false)
                .is_ok()
        );
    }
}
