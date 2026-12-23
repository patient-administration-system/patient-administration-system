//! Which language variant of a message template is used, and which a group must have (CAP-9, PILOT-5).

use crate::config::env;
use crate::models::communication::LetterTemplate;
use crate::{Error, Result};

pub const DEFAULT_REQUIRED_LOCALES: &str = "en-001,cy-001";

/// The locales every active template group must have.
pub fn required_locales() -> Vec<String> {
    // Unset (or blank) is the declared default (RCA-IN-3).
    let raw = env::text("PAS_REQUIRED_LOCALES");
    let list: Vec<String> = raw
        .as_deref()
        .unwrap_or(DEFAULT_REQUIRED_LOCALES)
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    list
}

/// A locale code such as `en-001`, `cy-001`, `cy`, `ar-EG`.
pub fn validate_locale(l: &str) -> Result<()> {
    let ok = !l.is_empty()
        && l.len() <= 16
        && l.split('-').enumerate().all(|(i, part)| {
            !part.is_empty()
                && part.chars().all(|c| c.is_ascii_alphanumeric())
                && (i > 0
                    || part.chars().all(|c| c.is_ascii_lowercase())
                        && (2..=3).contains(&part.len()))
        });
    if ok {
        Ok(())
    } else {
        Err(Error::validation(format!(
            "locale {l:?} is not a language code like en-001 or cy-001"
        )))
    }
}

/// The language part, lower case: `cy-GB` and `CY` are both `cy`.
pub fn primary(locale: &str) -> String {
    locale
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Required locales not present among `present` (compared by exact code).
pub fn missing(required: &[String], present: &[String]) -> Vec<String> {
    required
        .iter()
        .filter(|r| !present.iter().any(|p| p == *r))
        .cloned()
        .collect()
}

/// How a link in a message names the message's language, so that the page opens in it: `cy-001` is `cy`, `zh-TW` stays.
pub fn link_language(locale: &str) -> &str {
    locale.strip_suffix("-001").unwrap_or(locale)
}

/// The variant for a patient: their language and region if the group has it, else their language, else the first
/// required locale's variant, else the first variant at all.
pub fn choose<'a>(
    variants: &'a [LetterTemplate],
    preferred: Option<&str>,
    required: &[String],
) -> Option<&'a LetterTemplate> {
    let same = |a: &str, b: &str| {
        a.replace('_', "-")
            .eq_ignore_ascii_case(&b.replace('_', "-"))
    };
    if let Some(p) = preferred
        && let Some(v) = variants.iter().find(|v| same(&v.locale, p))
    {
        return Some(v);
    }
    if let Some(p) = preferred.map(primary).filter(|p| !p.is_empty())
        && let Some(v) = variants.iter().find(|v| primary(&v.locale) == p)
    {
        return Some(v);
    }
    required
        .first()
        .and_then(|d| variants.iter().find(|v| primary(&v.locale) == primary(d)))
        .or_else(|| variants.first())
}

/// A group is acceptable when it has no active variants at all, or every required locale is covered.
pub fn check_complete(name: &str, active_locales: &[String], required: &[String]) -> Result<()> {
    if active_locales.is_empty() {
        return Ok(());
    }
    let gaps = missing(required, active_locales);
    if gaps.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(format!(
            "template {name:?} would be active without a {} version; every active template needs {} \
             (create them together with POST /api/letter-template-groups, or keep it inactive until the set is complete)",
            gaps.join(" and "),
            required.join(" and ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(locale: &str) -> LetterTemplate {
        let mut t = LetterTemplate::new("n".into(), "s".into(), "b".into());
        t.locale = locale.into();
        t
    }
    fn req() -> Vec<String> {
        vec!["en-001".into(), "cy-001".into()]
    }

    #[test]
    fn test_locale_codes() {
        for ok in ["en", "en-001", "cy-001", "cy", "ar-EG", "fil", "zh-Hans-CN"] {
            assert!(validate_locale(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "EN",
            "english",
            "en_001",
            "en-",
            "-en",
            "e",
            "en-0 1",
            "en-001-aaaaaaaaaaaaaaaa",
        ] {
            assert!(validate_locale(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn test_the_variant_follows_the_patients_language_with_english_as_the_fallback() {
        let v = vec![t("en-001"), t("cy-001")];
        assert_eq!(choose(&v, Some("cy-001"), &req()).unwrap().locale, "cy-001");
        assert_eq!(choose(&v, Some("cy"), &req()).unwrap().locale, "cy-001");
        assert_eq!(choose(&v, Some("CY-GB"), &req()).unwrap().locale, "cy-001");
        assert_eq!(choose(&v, Some("en-001"), &req()).unwrap().locale, "en-001");
        assert_eq!(
            choose(&v, Some("ar"), &req()).unwrap().locale,
            "en-001",
            "a language we do not offer"
        );
        assert_eq!(choose(&v, None, &req()).unwrap().locale, "en-001");
        assert_eq!(choose(&v, Some(""), &req()).unwrap().locale, "en-001");
        assert!(choose(&[], Some("cy"), &req()).is_none());
        let only_cy = vec![t("cy-001")];
        assert_eq!(
            choose(&only_cy, Some("en"), &req()).unwrap().locale,
            "cy-001",
            "something rather than nothing"
        );
    }

    #[test]
    fn test_a_group_is_complete_when_every_required_locale_is_active() {
        let r = req();
        assert!(
            check_complete("n", &[], &r).is_ok(),
            "an inactive group is fine"
        );
        assert!(check_complete("n", &["en-001".into(), "cy-001".into()], &r).is_ok());
        let e = check_complete("n", &["en-001".into()], &r)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("cy-001") && e.contains("letter-template-groups"),
            "{e}"
        );
        assert!(check_complete("n", &["cy-001".into()], &r).is_err());
        assert_eq!(missing(&r, &["en-001".into()]), vec!["cy-001".to_string()]);
    }

    #[test]
    fn test_required_locales_default_to_english_and_welsh() {
        // (The environment is not set in unit tests.)
        if std::env::var("PAS_REQUIRED_LOCALES").is_err() {
            assert_eq!(required_locales(), req());
        }
    }

    /// FND-113: only the language was compared, so the first of two regions in the alphabet always won.
    #[test]
    fn a_patient_gets_the_version_of_their_own_region() {
        let both = [t("zh-CN"), t("zh-TW"), t("en-001")];
        for (wanted, given) in [
            ("zh-TW", "zh-TW"),
            ("zh_tw", "zh-TW"),
            ("zh-CN", "zh-CN"),
            ("zh-HK", "zh-CN"),
            ("fr", "en-001"),
        ] {
            assert_eq!(choose(&both, Some(wanted), &req()).unwrap().locale, given);
        }
        assert_eq!(
            (link_language("cy-001"), link_language("zh-TW")),
            ("cy", "zh-TW")
        );
    }
}
