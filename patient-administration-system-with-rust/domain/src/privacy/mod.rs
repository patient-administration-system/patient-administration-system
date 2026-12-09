//! privacy
//!
//! Data masking helpers. Identity lives in `person-service`, which owns masking and export for people
//! (`/api/persons/{id}/masked` and `/api/persons/{id}/export`); the PAS keeps no patient rows to mask.
//!
//! [`mask_value`] and [`mask_contact_point`] survive — they're generic
//! string helpers used by code that still touches free-form telecom
//! values inside PAS-owned tables.

use crate::models::{ContactPoint, ContactPointSystem};

/// Mask all but the last `keep_tail` characters of `value` with `*`.
///
/// If `keep_tail >= value.chars().count()`, the entire string is masked.
/// Operates on Unicode scalar values, not bytes, so multi-byte characters
/// count as one.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: `chars.len() - keep_tail` runs only after the early return for `chars.len() <= keep_tail`"
)]
pub fn mask_value(value: &str, keep_tail: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= keep_tail {
        return "*".repeat(chars.len());
    }
    let masked_len = chars.len() - keep_tail;
    let mut out: String = std::iter::repeat_n('*', masked_len).collect();
    out.extend(chars.iter().skip(masked_len));
    out
}

/// Mask one [`ContactPoint`] according to its system.
pub fn mask_contact_point(c: &ContactPoint) -> ContactPoint {
    let masked = match c.system {
        ContactPointSystem::Email => {
            if let Some((local, rest)) = c
                .value
                .find('@')
                .and_then(|at| c.value.split_at_checked(at))
            {
                format!("{}{rest}", mask_value(local, 1))
            } else {
                mask_value(&c.value, 0)
            }
        }
        ContactPointSystem::Phone | ContactPointSystem::Sms | ContactPointSystem::Fax => {
            mask_value(&c.value, 4)
        }
        _ => mask_value(&c.value, 0),
    };
    ContactPoint {
        value: masked,
        ..c.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mask_value_keeps_tail() {
        assert_eq!(mask_value("abcdef", 2), "****ef");
    }

    #[test]
    fn test_mask_value_short_string_fully_masked() {
        assert_eq!(mask_value("ab", 4), "**");
    }

    #[test]
    fn test_mask_value_unicode() {
        assert_eq!(mask_value("café", 2), "**fé");
    }

    #[test]
    fn test_mask_contact_point_email() {
        let cp = ContactPoint {
            system: ContactPointSystem::Email,
            value: "alice@example.com".into(),
            use_type: None,
        };
        let m = mask_contact_point(&cp);
        assert_eq!(m.value, "****e@example.com");
    }

    #[test]
    fn test_mask_contact_point_phone_keeps_last_4() {
        let cp = ContactPoint {
            system: ContactPointSystem::Phone,
            value: "5551234567".into(),
            use_type: None,
        };
        let m = mask_contact_point(&cp);
        assert_eq!(m.value, "******4567");
    }

    #[test]
    fn test_mask_contact_point_email_without_at_and_other_system() {
        let bad_email = ContactPoint {
            system: ContactPointSystem::Email,
            value: "not-an-email".into(),
            use_type: None,
        };
        assert_eq!(mask_contact_point(&bad_email).value, "************");
        let url = ContactPoint {
            system: ContactPointSystem::Url,
            value: "https://example.test".into(),
            use_type: None,
        };
        assert_eq!(mask_contact_point(&url).value, "********************");
    }
}
