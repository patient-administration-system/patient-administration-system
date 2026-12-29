//! A ratchet on national and regional names in the server source (QUAL-40, NFR-26).
//!
//! `governance/national-assumptions-baseline.csv` records, per Rust source and SQL migration, how many times a token that
//! names one country's or region's scheme appears (`NHS`, `Wales`, `WIMD`, `SNOMED`, `HIPAA`, `Europe/London` and
//! the like). A file that gains one, or a new file that has one, fails here: a national form belongs in a
//! profile or adapter, and the baseline is changed on purpose, with the register
//! (`governance/national-assumptions.md`) updated in the same change. A file that loses one is welcome; lower
//! its number. This counts text, so it does not show a national form is absent, only that none was added.

use std::collections::BTreeMap;
use std::path::Path;

const TOKENS: [&str; 21] = [
    "NHS",
    "Wales",
    "Welsh",
    "WIMD",
    "SNOMED",
    "UK GDPR",
    "HIPAA",
    "Medicare",
    "Medicaid",
    "DTAC",
    "DCB01",
    "US Core",
    "UK Core",
    "Europe/London",
    "british_sign_language",
    "British Sign Language",
    "BSL",
    "Bsl",
    "bsl",
    "nhs_login",
    "'wales'",
];

fn count(dir: &Path, root: &Path, out: &mut BTreeMap<String, usize>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            count(&path, root, out);
        } else if path.extension().is_some_and(|e| e == "rs" || e == "sql") {
            let text = std::fs::read_to_string(&path).unwrap();
            let n: usize = TOKENS
                .iter()
                .fold(0, |total, t| total + text.matches(t).count());
            if n > 0 {
                let rel = path.strip_prefix(root).unwrap();
                out.insert(rel.to_string_lossy().replace('\\', "/"), n);
            }
        }
    }
}

#[test]
fn no_file_gains_a_national_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut now = BTreeMap::new();
    count(&root.join("src"), root, &mut now);
    count(&root.join("domain/src"), root, &mut now);
    count(&root.join("hl7v2/src"), root, &mut now);
    count(&root.join("migrations/sql"), root, &mut now);
    let baseline: BTreeMap<String, usize> =
        std::fs::read_to_string(root.join("../governance/national-assumptions-baseline.csv"))
            .unwrap()
            .lines()
            .skip(1)
            .filter_map(|l| {
                let (file, n) = l.rsplit_once(',')?;
                Some((file.to_string(), n.parse().ok()?))
            })
            .collect();
    let grew: Vec<String> = now
        .iter()
        .filter(|(file, n)| **n > baseline.get(*file).copied().unwrap_or(0))
        .map(|(file, n)| {
            format!(
                "{file}: {n} now, {} allowed",
                baseline.get(file).copied().unwrap_or(0)
            )
        })
        .collect();
    assert!(
        grew.is_empty(),
        "a national or regional name entered the core (NFR-26); make it a profile, or raise the baseline in \
         governance/national-assumptions-baseline.csv and update governance/national-assumptions.md:\n{}",
        grew.join("\n")
    );
    for (file, n) in baseline {
        assert_eq!(
            now.get(&file),
            Some(&n),
            "lower or remove the stale count for {file} in governance/national-assumptions-baseline.csv"
        );
    }
}

/// QUAL-40 class 1 (identifiers): unlisted national schemes pass through; declared schemes validate by system URI.
#[test]
fn class_identifiers_unknown_national_schemes_pass_and_declared_schemes_validate() {
    use patient_administration_system_domain::identifiers;
    // Unlisted national schemes (e.g. French NIR, Japanese My Number, German KVNR) are not matched by UK rules.
    for foreign in [
        "urn:oid:1.2.250.1.213.1.4.8",
        "urn:oid:1.2.392.100495.20.3.51",
        "http://fhir.de/sid/gkv/kvid-10",
    ] {
        assert!(identifiers::by_system(foreign).is_none(), "{foreign}");
    }
    // A declared scheme validates only when explicitly named by its URI.
    assert!(identifiers::check("https://fhir.nhs.uk/Id/nhs-number", "9434765919").is_ok());
    assert!(identifiers::check("https://fhir.nhs.uk/Id/nhs-number", "9434765918").is_err());
}

/// QUAL-40 class 2 (names): mononyms, multiple middle names, usual names and non-Latin scripts survive.
#[test]
fn class_names_mononyms_middle_names_usual_names_and_scripts_survive() {
    use patient_administration_system_domain::communication::names;
    use serde_json::json;
    let today = jiff::civil::date(2026, 12, 29);

    let mononym = json!({ "name": { "text": "Suharto" } });
    let n = names::read(mononym.as_object().unwrap(), today);
    assert_eq!(n.family, "");
    assert_eq!(n.text, "Suharto");
    assert_eq!(n.called(), "Suharto");

    let arabic = json!({
        "name": { "family": "الحسن", "given": ["أحمد", "محمد"] },
        "additional_names": [{ "use_type": "usual", "given": ["محمد"] }]
    });
    let a = names::read(arabic.as_object().unwrap(), today);
    assert_eq!(a.family, "الحسن");
    assert_eq!(a.given, "أحمد");
    assert_eq!(a.middle, "محمد");
    assert_eq!(a.called(), "محمد");
}

/// QUAL-40 class 3 (addresses): postal-code-free addresses, non-Latin scripts and country-scoped areas work.
#[test]
fn class_addresses_postal_code_optional_scripts_and_country_scoped_areas() {
    use patient_administration_system_domain::analytics::{ResidentialArea, residential_area};
    use patient_administration_system_domain::communication::postal;
    use serde_json::json;
    let today = jiff::civil::date(2026, 12, 29);

    // Address with no postal code (valid in countries/regions without postal codes).
    let no_zip =
        json!([{ "use": "home", "line": ["12 Al Wasl Rd"], "city": "Dubai", "country": "AE" }]);
    let chosen = postal::choose(&no_zip, today).expect("postal-code-free address is usable");
    assert_eq!(chosen.one_line(), "12 Al Wasl Rd, Dubai, AE");

    // Overlapping postal codes across countries stay distinct and conflict when both are home addresses.
    let be = json!([{ "use": "home", "postal_code": "1000", "country": "BE" }]);
    assert_eq!(
        residential_area(&be, today),
        Some(ResidentialArea {
            country: Some("BE".into()),
            postcode: "1000".into()
        })
    );
    let conflict = json!([
        { "use": "home", "postal_code": "1000", "country": "BE" },
        { "use": "home", "postal_code": "1000", "country": "CH" }
    ]);
    assert_eq!(residential_area(&conflict, today), None);
}

/// QUAL-40 class 4 (dates and calendars): non-UK locales and time zones format on the clinic's clock.
#[test]
fn class_dates_and_calendars_non_uk_locales_and_timezones_format_locally() {
    use patient_administration_system_domain::inbound::messages::when_in;
    let instant: jiff::Timestamp = "2026-11-03T04:15:00Z".parse().unwrap();
    let kathmandu = jiff::tz::TimeZone::get("Asia/Kathmandu").unwrap(); // UTC+05:45
    let de = when_in(instant, "de-de", kathmandu.clone());
    assert!(de.contains("10:00"), "Kathmandu UTC+05:45: {de}");
    let ja = when_in(instant, "ja-jp", kathmandu);
    assert!(ja.contains("10:00"), "Japanese locale in Kathmandu: {ja}");
    assert_ne!(de, ja);
}

/// QUAL-40 class 5 (currency): 0-, 2-, 3- and 4-decimal ISO 4217 currencies keep their exact precision.
#[test]
fn class_currency_zero_two_three_and_four_decimal_iso4217_currencies() {
    use patient_administration_system_domain::models::Iso4217;
    for (code, decimals) in [
        ("JPY", 0u32),
        ("EUR", 2),
        ("GBP", 2),
        ("KWD", 3),
        ("CLF", 4),
    ] {
        let c = Iso4217::new(code).unwrap();
        assert_eq!(c.minor_units(), decimals, "{code}");
    }
}

/// QUAL-40 class 6 (code systems and profiles): FHIR R4 profiles, suspicion profiles and named sign languages.
#[test]
fn class_code_systems_and_profiles_support_neutral_and_regional_entries() {
    use patient_administration_system::api::fhir::r4;
    use patient_administration_system::interpreter::InterpreterKind;
    use patient_administration_system::suspicions::Profile;

    assert!(r4::profile_by_id("base").is_some());
    assert!(r4::profile_by_id("wales").is_some());
    assert!(r4::profile_by_id("uk-core").is_some());
    assert!(r4::profile_by_id("us-core").is_some());
    assert!(Profile::load("generic").is_ok());
    assert!(InterpreterKind::NAMES.contains(&"sign"));
}

/// QUAL-40 class 7 (waiting-time rules): pathways honour their configured target weeks rather than a fixed 18.
#[test]
fn class_waiting_time_rules_honour_configured_target_weeks() {
    use patient_administration_system_domain::models::rtt::{
        RTTClockEvent, RTTEventKind, RTTPathway,
    };
    let start: jiff::Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let after_13_weeks = start + jiff::SignedDuration::from_hours(13 * 7 * 24 + 1);
    let mut short_target = RTTPathway::new(uuid::Uuid::new_v4(), "cardiology", 12);
    short_target.started_at = start;
    let mut long_target = RTTPathway::new(uuid::Uuid::new_v4(), "cardiology", 26);
    long_target.started_at = start;
    let events = |id| {
        vec![RTTClockEvent {
            id: uuid::Uuid::new_v4(),
            pathway_id: id,
            kind: RTTEventKind::Started,
            event_at: start,
            reason: None,
            created_at: start,
        }]
    };
    assert!(short_target.is_breaching(&events(short_target.id), after_13_weeks));
    assert!(!long_target.is_breaching(&events(long_target.id), after_13_weeks));
}

/// QUAL-40 class 8 (locales): shipped languages are not limited to UK or US English.
#[test]
fn class_locales_default_templates_cover_shipped_languages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let locales_doc = std::fs::read_to_string(root.join("../spec/locales.md")).unwrap();
    for code in [
        "ar-001", "cy-001", "de-de", "fr-fr", "hi-in", "ja-jp", "zh-cn",
    ] {
        assert!(
            locales_doc.contains(code),
            "spec/locales.md should list {code}"
        );
    }
}

/// QUAL-40 class 9 (regulatory text): compliance regime map covers major international frameworks.
#[test]
fn class_regulatory_regime_map_covers_international_regimes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let map = std::fs::read_to_string(root.join("../governance/regulatory-regime-map.md")).unwrap();
    for regime in [
        "GDPR", "UK GDPR", "HIPAA", "PIPEDA", "LGPD", "POPIA", "PDPA", "APPI",
    ] {
        assert!(
            map.contains(regime),
            "governance/regulatory-regime-map.md must map {regime}"
        );
    }
}
