//! Event subscriptions (NEW-4): the topics, what a notification says, how long to wait after a failure, and which addresses
//! nothing may be sent to. Queueing and sending need the database and the network and live in the server's
//! `subscriptions` module, which re-exports this one.

use crate::jsonx::set as json_set;
use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use uuid::Uuid;

/// The topics, with the canonical URL each is known by in a notification.
pub const TOPICS: [(&str, &str); 2] = [
    (
        "appointment",
        "urn:patient-administration-system:subscription-topic:appointment",
    ),
    (
        "waiting-list",
        "urn:patient-administration-system:subscription-topic:waiting-list",
    ),
];

/// The topic an outbox event type belongs to, if any.
pub fn topic_of(event_type: &str) -> Option<&'static str> {
    if event_type.starts_with("Appointment") {
        Some("appointment")
    } else if event_type.starts_with("Waitlist") {
        Some("waiting-list")
    } else {
        None
    }
}

/// The canonical URL of a topic.
pub fn topic_url(topic: &str) -> Option<&'static str> {
    TOPICS.iter().find(|(t, _)| *t == topic).map(|(_, u)| *u)
}

/// Seconds to wait after the `attempts`-th failure.
///
/// The delay is 30 seconds doubled for each failure after the first, and at most an hour (a design choice of
/// the retry, not an input: `attempts` is our own stored count, so a count below 1 is read as the first).
pub fn backoff_seconds(attempts: i32) -> i64 {
    const FIRST: i64 = 30;
    const CAP: i64 = 3_600;
    let doublings = u32::try_from(attempts.checked_sub(1).unwrap_or(0_i32)).unwrap_or(0);
    2_i64
        .checked_pow(doublings)
        .and_then(|factor| FIRST.checked_mul(factor))
        .unwrap_or(CAP) // overflow means "past the cap"
        .min(CAP)
}

fn is_blocked_v4(ip: Ipv4Addr, allow_loopback: bool) -> bool {
    let [o1, o2, ..] = ip.octets();
    let is_cgnat = o1 == 100 && (64..=127).contains(&o2);
    let is_benchmark = o1 == 198 && (o2 == 18 || o2 == 19);
    let is_this_net = o1 == 0;
    // `240.0.0.0/4`, with the broadcast address.
    let is_reserved = o1 >= 240;
    if ip.is_loopback() {
        return !allow_loopback;
    }
    is_this_net
        || ip.is_private()
        || ip.is_link_local()
        || is_reserved
        || ip.is_multicast()
        || ip.is_documentation()
        || is_cgnat
        || is_benchmark
}

/// The IPv4 address an IPv6 one stands for: mapped (`::ffff:0:0/96`), by NAT64 (`64:ff9b::/96`) or by 6to4 (`2002::/16`).
/// A connection to it can arrive at that address, so it is judged as that address (FND-121).
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let [a, b, c, d, e, f, g, h] = ip.segments();
    let (high, low) = match [a, b, c, d, e, f] {
        [0, 0, 0, 0, 0, 0xffff] | [0x64, 0xff9b, 0, 0, 0, 0] => (g, h),
        [0x2002, ..] => (b, c),
        _ => return None,
    };
    let ([o1, o2], [o3, o4]) = (high.to_be_bytes(), low.to_be_bytes());
    Some(Ipv4Addr::new(o1, o2, o3, o4))
}

fn is_blocked_v6(ip: Ipv6Addr, allow_loopback: bool) -> bool {
    if let Some(v4) = embedded_v4(ip) {
        return is_blocked_v4(v4, allow_loopback);
    }
    if ip.is_loopback() {
        return !allow_loopback;
    }
    let [s0, s1, s2, s3, s4, s5, ..] = ip.segments();
    let is_unique_local = (s0 & 0xfe00) == 0xfc00;
    let is_link_local = (s0 & 0xffc0) == 0xfe80;
    let is_site_local = (s0 & 0xffc0) == 0xfec0;
    // The unspecified address and the old IPv4-compatible form (`::/96`), NAT64 inside one network (`64:ff9b:1::/48`),
    // Teredo (`2001::/32`) and documentation (`2001:db8::/32`): none is a public server.
    let is_special = [s0, s1, s2, s3, s4, s5] == [0; 6]
        || [s0, s1, s2] == [0x64, 0xff9b, 1]
        || [s0, s1] == [0x2001, 0]
        || [s0, s1] == [0x2001, 0xdb8];
    is_special || ip.is_multicast() || is_unique_local || is_link_local || is_site_local
}

/// True when `ip` is a private, link-local, cloud-metadata, multicast, unspecified, or disallowed loopback address.
pub fn is_blocked_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4, allow_loopback),
        IpAddr::V6(v6) => is_blocked_v6(v6, allow_loopback),
    }
}

/// Whether a URL names this machine itself, in one of the three ways a subscription may.
pub fn is_explicit_loopback_host(host: Option<&str>) -> bool {
    matches!(host, Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// The name of the environment variable that holds a subscription's signing secret.
pub fn check_secret_env(name: &str) -> Result<()> {
    let ok = name.starts_with("PAS_SUB_SECRET_")
        && name.len() > "PAS_SUB_SECRET_".len()
        && name.len() <= 80
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(Error::validation(
            "secret_env must be an environment variable name like PAS_SUB_SECRET_PARTNER",
        ))
    }
}

crate::string_enum! {
    /// What a subscription follows, as `subscriptions.topic` stores it (QUAL-28).
    pub enum SubscriptionTopic {
        Appointment = "appointment",
        WaitingList = "waiting-list",
    }
}

crate::string_enum! {
    /// Where a subscription delivery stands, as `subscription_deliveries.status` stores it (QUAL-28).
    pub enum DeliveryStatus {
        Pending = "pending",
        Delivered = "delivered",
        Failed = "failed",
    }
}

crate::string_enum! {
    /// Whether a subscription still delivers.
    pub enum SubscriptionState {
        Active = "active",
        Off = "off",
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Subscription {
    pub id: Uuid,
    pub topic: String,
    pub endpoint: String,
    #[schema(required = true)]
    pub secret_env: Option<String>,
    pub status: SubscriptionState,
    pub created_by: String,
    pub created_at: Timestamp,
    #[schema(required = true)]
    pub ended_at: Option<Timestamp>,
    pub pending: i64,
    pub delivered: i64,
    pub failed: i64,
}

/// The notification Bundle for one event. `number` is how many events this subscription has had so far,
/// this one included.
pub fn notification(
    subscription: Uuid,
    topic: &str,
    event_type: &str,
    payload: &Value,
    event_at: Timestamp,
    number: i64,
) -> Value {
    let focus = payload["appointment_id"]
        .as_str()
        .filter(|id| Uuid::parse_str(id).is_ok())
        .map(|id| format!("Appointment/{id}"));
    let mut event = json!({ "eventNumber": number.to_string(), "timestamp": event_at });
    if let Some(f) = &focus {
        json_set(&mut event, "focus", json!({ "reference": f }));
    }
    let status = json!({
        "resourceType": "SubscriptionStatus",
        "status": "active",
        "type": "event-notification",
        "eventsSinceSubscriptionStart": number.to_string(),
        "notificationEvent": [event],
        "subscription": { "reference": format!("Subscription/{subscription}") },
        "topic": topic_url(topic),
    });
    let mut entries =
        vec![json!({ "fullUrl": format!("urn:uuid:{}", Uuid::new_v4()), "resource": status })];
    if let Some(f) = focus {
        entries.push(json!({
            "fullUrl": f,
            "request": { "method": "PUT", "url": f },
            "response": { "status": "200" },
        }));
    }
    json!({
        "resourceType": "Bundle",
        "type": "subscription-notification",
        "timestamp": event_at,
        "meta": { "tag": [{ "code": event_type }] },
        "entry": entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_belong_to_a_topic_or_none() {
        assert_eq!(topic_of("AppointmentBooked"), Some("appointment"));
        assert_eq!(topic_of("AppointmentNoShow"), Some("appointment"));
        assert_eq!(topic_of("WaitlistAdded"), Some("waiting-list"));
        assert_eq!(topic_of("ChargePosted"), None);
        assert_eq!(topic_of("EncounterAdmitted"), None);
    }

    #[test]
    fn the_retry_delay_doubles_to_an_hour() {
        let got: Vec<_> = [1, 2, 3, 4, 5, 7, 8, 30].map(backoff_seconds).to_vec();
        assert_eq!(got, vec![30, 60, 120, 240, 480, 1920, 3600, 3600]);
        assert_eq!(backoff_seconds(0), 30);
        // A count below one is read as the first failure, and a huge one is the cap, not an overflow.
        assert_eq!(backoff_seconds(i32::MIN), 30);
        assert_eq!(backoff_seconds(-5), 30);
        assert_eq!(backoff_seconds(i32::MAX), 3600);
    }

    #[test]
    fn a_secret_is_named_by_an_environment_variable_in_one_prefix() {
        assert!(check_secret_env("PAS_SUB_SECRET_PARTNER").is_ok());
        for bad in [
            "PAS_SUB_SECRET_",
            "API_TOKEN",
            "PAS_SUB_SECRET_x",
            "pas_sub_secret_a",
            "PAS_SUB_SECRET_A B",
        ] {
            assert!(check_secret_env(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_notification_carries_the_status_and_only_the_appointments_reference() {
        let sub = Uuid::new_v4();
        let appt = Uuid::new_v4();
        let at = crate::time::utc(2026, 10, 23, 12, 0, 0);
        let n = notification(
            sub,
            "appointment",
            "AppointmentBooked",
            &json!({"appointment_id": appt, "person_id": Uuid::new_v4()}),
            at,
            3,
        );
        assert_eq!(n["type"], "subscription-notification");
        let status = &n["entry"][0]["resource"];
        assert_eq!(status["resourceType"], "SubscriptionStatus");
        assert_eq!(status["type"], "event-notification");
        assert_eq!(status["eventsSinceSubscriptionStart"], "3");
        assert_eq!(
            status["subscription"]["reference"],
            format!("Subscription/{sub}")
        );
        assert_eq!(
            status["notificationEvent"][0]["focus"]["reference"],
            format!("Appointment/{appt}")
        );
        assert!(
            !n.to_string().contains("person_id"),
            "no patient data in the message"
        );
        // A waiting-list event has no resource to point at.
        let w = notification(
            sub,
            "waiting-list",
            "WaitlistAdded",
            &json!({"entry_id": "x"}),
            at,
            1,
        );
        assert!(w["entry"][0]["resource"]["notificationEvent"][0]["focus"].is_null());
        assert_eq!(w["entry"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_secret_name_may_be_eighty_characters() {
        let name = |n: usize| format!("PAS_SUB_SECRET_{}", "A".repeat(n - 15));
        assert!(check_secret_env(&name(80)).is_ok());
        assert!(check_secret_env(&name(81)).is_err());
        assert!(check_secret_env("PAS_SUB_SECRET_2").is_ok());
    }

    #[test]
    fn every_topic_has_its_url() {
        for t in SubscriptionTopic::NAMES {
            assert!(topic_url(t).is_some_and(|u| u.ends_with(t)), "{t}");
        }
        assert_eq!(topic_url("referral"), None);
    }

    #[test]
    fn only_three_names_are_this_machine() {
        for ok in ["localhost", "127.0.0.1", "[::1]"] {
            assert!(is_explicit_loopback_host(Some(ok)), "{ok}");
        }
        assert!(!is_explicit_loopback_host(Some("localhost.")));
        assert!(!is_explicit_loopback_host(None));
    }

    /// Each range on its own, at its edges.
    #[test]
    fn a_public_address_is_allowed_and_every_other_kind_is_not() {
        let blocked = |s: &str| is_blocked_ip(s.parse().unwrap(), false);
        for ok in [
            "93.184.216.34",
            "1.0.0.1",
            "100.63.255.255",
            "100.128.0.0",
            "101.64.0.1",
            "198.17.0.1",
            "198.20.0.1",
            "197.18.0.1",
            "223.255.255.255",
            "2606:2800:220:1::1",
            "2001:1::1",
            "2003::1",
            // Public addresses inside IPv6 ones.
            "::ffff:93.184.216.34",
            "64:ff9b::93.184.216.34",
            "2002:5db8:d822::1",
        ] {
            assert!(!blocked(ok), "{ok}");
        }
        for bad in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.0",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::10.0.0.1",
            "fc00::1",
            "fdff::1",
            "fe80::1",
            "febf::1",
            "fec0::1",
            "ff02::1",
            "2001::1",
            "2001:db8::1",
            "64:ff9b:1::a00:1",
            // Private addresses inside IPv6 ones (FND-121).
            // This machine, when the endpoint did not name it: a name that was pointed at it later.
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::169.254.169.254",
            "64:ff9b::10.0.0.1",
            "2002:a00:1::1",
            "2002:c0a8:101::1",
        ] {
            assert!(blocked(bad), "{bad}");
        }
        for own in ["127.0.0.1", "::1"] {
            assert!(!is_blocked_ip(own.parse().unwrap(), true), "{own}");
        }
        assert!(is_blocked_ip("10.0.0.1".parse().unwrap(), true));
    }
}
