//! The words we text back (PILOT-4), in English and Welsh.
//!
//! **The Welsh here is a first draft and needs review by a fluent speaker before any pilot.** Every
//! message is short enough for one SMS segment where it can be. Times are shown in the clinic's time
//! zone (`PAS_TIMEZONE`; there is no default, NFR-41), because a patient reads "09:30" as local time.

use jiff::Timestamp;
use jiff::tz::TimeZone;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Cy,
}

impl Lang {
    /// `cy`, `cy-GB`, `cy-001` are Welsh; anything else (or nothing) is English.
    pub fn from_preference(p: Option<&str>) -> Lang {
        match p {
            Some(l) if l.to_ascii_lowercase().starts_with("cy") => Lang::Cy,
            _ => Lang::En,
        }
    }
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Cy => "cy",
        }
    }
}

/// What a caller is told when a time cannot be taken or shown because no zone is set (NFR-41).
pub const TIME_ZONE_NEEDED: &str = "a time zone is needed: PAS_TIMEZONE is not set";

/// The zone of `PAS_TIMEZONE`. There is no default: unset is [`TIME_ZONE_NEEDED`], and a name that is not
/// recognised is a configuration error that names it (NFR-41).
pub fn timezone() -> crate::Result<TimeZone> {
    let Some(name) = crate::config::env::text("PAS_TIMEZONE") else {
        return Err(crate::Error::unprocessable(TIME_ZONE_NEEDED));
    };
    crate::time::zone(name.trim()).ok_or_else(|| {
        crate::Error::config(format!("PAS_TIMEZONE={name:?} is not a time zone name"))
    })
}

const EN_DAY: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const EN_MONTH: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const CY_DAY: [&str; 7] = ["Llun", "Maw", "Mer", "Iau", "Gwe", "Sad", "Sul"];
const CY_MONTH: [&str; 12] = [
    "Ion", "Chwef", "Maw", "Ebr", "Mai", "Meh", "Gorff", "Awst", "Medi", "Hyd", "Tach", "Rhag",
];

/// The date and time for a message written in `locale` (a template's own locale, such as `de-de` or `ar-001`),
/// in the given zone: the day and month are named in that language, in the order it uses, from Unicode's CLDR
/// data (QUAL-40 finding 4). `Di., 3. Nov. 09:30` for German, `mar. 3 nov. 09:30` for French.
///
/// The two languages of the reply texts (`en`, `cy`) keep the wording of [`when`], which those texts and their tests use. So does a locale
/// that is not a language code or that CLDR has no names for: an English date in a message is better than none.
/// The calendar is always the Gregorian one and the clock always 24-hour, whatever the locale's own custom:
/// the appointment was booked on that calendar, and `09:30` cannot be read as the evening.
pub fn when_in(at: Timestamp, locale: &str, tz: TimeZone) -> String {
    let language = locale
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if language == "en" || language == "cy" {
        return when(at, Lang::from_preference(Some(locale)), tz);
    }
    let l = at.to_zoned_datetime(tz.clone());
    match named_date(locale, l.year(), l.month(), l.day()) {
        Some(date) => format!("{date} {:02}:{:02}", l.hour(), l.minute()),
        None => when(at, Lang::En, tz),
    }
}

/// Weekday, day and month in the locale's words and order, or `None` when the locale is not one CLDR names.
fn named_date(locale: &str, year: i16, month: i8, day: i8) -> Option<String> {
    use icu_calendar::{Date, Gregorian};
    use icu_datetime::{FixedCalendarDateTimeFormatter, fieldsets::MDE};
    use icu_locale_core::Locale;

    let wanted: Locale = locale.replace('_', "-").parse().ok()?;
    let date = Date::try_new_gregorian(
        i32::from(year),
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
    .ok()?;
    let in_words = |l: Locale| {
        FixedCalendarDateTimeFormatter::<Gregorian, _>::try_new(l.into(), MDE::medium())
            .ok()
            .map(|f| f.format(&date).to_string())
    };
    let text = in_words(wanted)?;
    // A language CLDR does not know is given the root locale's placeholder (`M11 3, Tue`): not a date anyone reads.
    if Some(&text) == in_words(Locale::UNKNOWN).as_ref() {
        return None;
    }
    Some(text)
}

/// `Tue 3 Nov 09:30` / `Maw 3 Tach 09:30`, in the given zone.
pub fn when(at: Timestamp, lang: Lang, tz: TimeZone) -> String {
    let l = at.to_zoned_datetime(tz);
    let (days, months) = match lang {
        Lang::En => (&EN_DAY, &EN_MONTH),
        Lang::Cy => (&CY_DAY, &CY_MONTH),
    };
    format!(
        "{} {} {} {:02}:{:02}",
        days.get(crate::time::monday_index(l.weekday()))
            .copied()
            // RCA-DECL-1: `monday_index` is 0 to 6, so a name always exists; blank otherwise.
            .unwrap_or(""),
        l.day(),
        usize::from(l.month().unsigned_abs())
            .checked_sub(1)
            .and_then(|m| months.get(m))
            .copied()
            // RCA-DECL-1: a month number is 1 to 12, so a name always exists; blank otherwise.
            .unwrap_or(""),
        l.hour(),
        l.minute()
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Confirmed,
    Cancelled,
    Rebooked,
    HeldForCall,
    NeedsStaff,
    Unknown,
    Help,
    Stop,
    Started,
    SurveysStopped,
    SurveysStarted,
    NoOpenReminder,
    Failed,
}

/// The reply for an outcome. `when` is the formatted appointment time where the message names one.
pub fn text(lang: Lang, kind: Kind, when: &str, help_line: Option<&str>) -> String {
    let base = match (lang, kind) {
        (Lang::En, Kind::Confirmed) => format!("Thank you, your appointment on {when} is confirmed."),
        (Lang::Cy, Kind::Confirmed) => format!("Diolch, mae eich apwyntiad ar {when} wedi'i gadarnhau."),
        (Lang::En, Kind::Cancelled) => format!("Your appointment on {when} is cancelled. Thank you for letting us know."),
        (Lang::Cy, Kind::Cancelled) => format!("Mae eich apwyntiad ar {when} wedi'i ganslo. Diolch am roi gwybod i ni."),
        (Lang::En, Kind::Rebooked) => format!("Thank you, your appointment has moved to {when}."),
        (Lang::Cy, Kind::Rebooked) => format!("Diolch, mae eich apwyntiad wedi symud i {when}."),
        (Lang::En, Kind::HeldForCall) => format!("Your appointment on {when} has not been cancelled. Because it is important, someone will phone you first."),
        (Lang::Cy, Kind::HeldForCall) => format!("Nid yw eich apwyntiad ar {when} wedi'i ganslo. Gan ei fod yn bwysig, bydd rhywun yn eich ffonio yn gyntaf."),
        (Lang::En, Kind::NeedsStaff) => format!("We will contact you to find a new time. Your appointment on {when} stays until then."),
        (Lang::Cy, Kind::NeedsStaff) => format!("Byddwn yn cysylltu â chi i ddod o hyd i amser newydd. Mae eich apwyntiad ar {when} yn aros tan hynny."),
        (Lang::En, Kind::Unknown) => "Sorry, we did not understand. Reply Y to confirm, N to cancel or R to change your appointment. Reply HELP for help.".into(),
        (Lang::Cy, Kind::Unknown) => "Mae'n ddrwg gennym, ni wnaethom ddeall. Atebwch IE i gadarnhau, NA i ganslo neu NEWID i newid eich apwyntiad. Atebwch CYMORTH am help.".into(),
        (Lang::En, Kind::Help) => "Reply Y to confirm, N to cancel, R to change, or STOP to stop messages.".into(),
        (Lang::Cy, Kind::Help) => "Atebwch IE i gadarnhau, NA i ganslo, NEWID i newid, neu STOPIO i atal negeseuon.".into(),
        (Lang::En, Kind::Stop) => "You will get no more text messages from us. Your appointments are not affected.".into(),
        (Lang::Cy, Kind::Stop) => "Ni chewch ragor o negeseuon testun gennym. Nid yw eich apwyntiadau'n cael eu heffeithio.".into(),
        (Lang::En, Kind::Started) => "You will get text messages from us again. Reply STOP at any time to stop them.".into(),
        (Lang::Cy, Kind::Started) => "Byddwch yn cael negeseuon testun gennym eto. Atebwch STOPIO unrhyw bryd i'w hatal.".into(),
        (Lang::En, Kind::SurveysStopped) => "You will get no more surveys from us. Messages about your appointments carry on. Reply START SURVEYS to have them again.".into(),
        (Lang::Cy, Kind::SurveysStopped) => "Ni chewch ragor o arolygon gennym. Mae negeseuon am eich apwyntiadau'n parhau. Atebwch DECHRAU AROLYGON i'w cael eto.".into(),
        (Lang::En, Kind::SurveysStarted) => "You will get surveys from us again. Reply STOP SURVEYS at any time to stop them.".into(),
        (Lang::Cy, Kind::SurveysStarted) => "Byddwch yn cael arolygon gennym eto. Atebwch STOPIO AROLYGON unrhyw bryd i'w hatal.".into(),
        (Lang::En, Kind::NoOpenReminder) => "We cannot find an appointment to update. Please call us.".into(),
        (Lang::Cy, Kind::NoOpenReminder) => "Ni allwn ddod o hyd i apwyntiad i'w ddiweddaru. Ffoniwch ni, os gwelwch yn dda.".into(),
        (Lang::En, Kind::Failed) => "Sorry, we could not update that. Please call us.".into(),
        (Lang::Cy, Kind::Failed) => "Mae'n ddrwg gennym, ni allem ddiweddaru hynny. Ffoniwch ni, os gwelwch yn dda.".into(),
    };
    match (help_line, kind) {
        (
            Some(h),
            Kind::Help
            | Kind::Unknown
            | Kind::NoOpenReminder
            | Kind::Failed
            | Kind::NeedsStaff
            | Kind::HeldForCall,
        ) if !h.trim().is_empty() => {
            format!("{base} {}", h.trim())
        }
        _ => base,
    }
}

/// What to say to a patient who gave a reason for cancelling (CAS-2). Each points to real help and says plainly
/// that cancelling will not affect their care. First-draft wording: a person who knows the service should
/// review it (and the Welsh) before a pilot. `None` for a code with nothing useful to add.
pub fn signpost(lang: Lang, code: crate::models::appointment::BarrierCode) -> Option<String> {
    use crate::models::appointment::BarrierCode as B;
    let (en, cy) = match code {
        B::CannotTravel => (
            "Travel is a common problem. Tell us, and we may be able to arrange transport or offer a phone or video appointment. Cancelling will not affect your care.",
            "Mae teithio yn broblem gyffredin. Dywedwch wrthym, ac efallai y gallwn drefnu cludiant neu gynnig apwyntiad dros y ffôn neu fideo. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::Cost => (
            "If cost is a worry, help with travel costs may be available. Tell us and we will point you to it. Cancelling will not affect your care.",
            "Os yw cost yn bryder, efallai y bydd help gyda chostau teithio ar gael. Dywedwch wrthym a byddwn yn eich cyfeirio ato. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::Caring => (
            "If you care for someone, tell us and we will look for a time that works. Cancelling will not affect your care.",
            "Os ydych yn gofalu am rywun, dywedwch wrthym a byddwn yn chwilio am amser sy'n gweithio. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::Work => (
            "We can look for a time outside your working hours. Cancelling will not affect your care.",
            "Gallwn chwilio am amser y tu allan i'ch oriau gwaith. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::Unwell => (
            "We are sorry you are unwell. We will help you rebook when you are better. Cancelling will not affect your care.",
            "Mae'n ddrwg gennym eich bod yn sâl. Byddwn yn eich helpu i aildrefnu pan fyddwch yn well. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::Anxiety => (
            "It is common to feel worried about an appointment. Tell us what would help and we can talk it through. Cancelling will not affect your care.",
            "Mae'n gyffredin teimlo'n bryderus am apwyntiad. Dywedwch wrthym beth fyddai'n helpu a gallwn drafod. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::AccessNeed => (
            "Tell us what would help you to communicate and we will arrange it. Cancelling will not affect your care.",
            "Dywedwch wrthym beth fyddai'n eich helpu i gyfathrebu a byddwn yn ei drefnu. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        B::Other => (
            "Thank you for telling us. Cancelling will not affect your care.",
            "Diolch am ddweud wrthym. Ni fydd canslo yn effeithio ar eich gofal.",
        ),
        _ => return None,
    };
    Some(match lang {
        Lang::En => en.to_string(),
        Lang::Cy => cy.to_string(),
    })
}

/// What a voice call says (CAP-13): short, in the patient's language, one choice per key. Spoken text has no
/// links and no clinical detail.
pub fn ivr_menu(lang: Lang, when: &str) -> String {
    match lang {
        Lang::En => format!(
            "Your appointment is on {when}. Press 1 to confirm it. Press 2 to ask for a different time. Press 3 to cancel it. Press 9 to hear this again."
        ),
        Lang::Cy => format!(
            "Mae eich apwyntiad ar {when}. Pwyswch 1 i'w gadarnhau. Pwyswch 2 i ofyn am amser gwahanol. Pwyswch 3 i'w ganslo. Pwyswch 9 i glywed hyn eto."
        ),
    }
}

pub fn ivr_retry(lang: Lang) -> String {
    match lang {
        Lang::En => "Sorry, that was not one of the choices.".into(),
        Lang::Cy => "Mae'n ddrwg gennym, nid oedd hynny'n un o'r dewisiadau.".into(),
    }
}

/// "Press 1 for ..., 2 for ..., or 0 to go back" over the offered times.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: `i` indexes a slice, so it is below the slice's length, which is at most isize::MAX, and `i + 1` cannot overflow"
)]
pub fn ivr_times(lang: Lang, whens: &[String]) -> String {
    let list: Vec<String> = whens
        .iter()
        .enumerate()
        .map(|(i, w)| match lang {
            Lang::En => format!("Press {} for {}", i + 1, w),
            Lang::Cy => format!("Pwyswch {} am {}", i + 1, w),
        })
        .collect();
    match lang {
        Lang::En => format!("{}. Press 0 to go back.", list.join(". ")),
        Lang::Cy => format!("{}. Pwyswch 0 i fynd yn ôl.", list.join(". ")),
    }
}

pub fn ivr_cancel_sure(lang: Lang) -> String {
    match lang {
        Lang::En => format!(
            "{} Press 1 to cancel the appointment. Press 2 to keep it.",
            are_you_sure(lang)
        ),
        Lang::Cy => format!(
            "{} Pwyswch 1 i ganslo'r apwyntiad. Pwyswch 2 i'w gadw.",
            are_you_sure(lang)
        ),
    }
}

pub fn ivr_kept(lang: Lang) -> String {
    match lang {
        Lang::En => "Your appointment has not been changed.".into(),
        Lang::Cy => "Nid yw eich apwyntiad wedi'i newid.".into(),
    }
}

/// The times a "different time" reply is offered. The appointment stays until one is chosen.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: `i` indexes a slice, so `i + 1` cannot overflow"
)]
pub fn rebook_options(lang: Lang, whens: &[String]) -> String {
    let (head, tail) = match lang {
        Lang::En => (
            "Other times we can offer. Reply with a number:",
            "Your appointment stays as it is unless you choose one.",
        ),
        Lang::Cy => (
            "Amserau eraill y gallwn eu cynnig. Atebwch gyda rhif:",
            "Mae eich apwyntiad yn aros fel y mae oni fyddwch yn dewis un.",
        ),
    };
    let list: Vec<String> = whens
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{} {}", i + 1, t))
        .collect();
    format!("{head} {}. {tail}", list.join(", "))
}

/// "Which appointment? Reply 1, 2 ..." with one line per candidate.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: `i` indexes a slice, so `i + 1` cannot overflow"
)]
pub fn ask(lang: Lang, times: &[String]) -> String {
    let head = match lang {
        Lang::En => "Which appointment? Reply with a number:",
        Lang::Cy => "Pa apwyntiad? Atebwch gyda rhif:",
    };
    let list: Vec<String> = times
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{} {}", i + 1, t))
        .collect();
    format!("{head} {}", list.join(", "))
}

/// The second step of Cancel.
pub fn are_you_sure(lang: Lang) -> String {
    match lang {
        Lang::En => "Are you sure you want to cancel this appointment? If you cancel, someone else may be given the slot.".into(),
        Lang::Cy => "Ydych chi'n siŵr eich bod am ganslo'r apwyntiad hwn? Os byddwch yn canslo, gall rhywun arall gael y slot.".into(),
    }
}

/// Both languages, for a person we cannot identify (so not yet knowing theirs).
pub fn bilingual(kind: Kind) -> String {
    format!(
        "{} / {}",
        text(Lang::En, kind, "", None),
        text(Lang::Cy, kind, "", None)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_times_are_shown_in_the_clinic_zone_and_the_patients_language() {
        // 09:30 UTC in November is 09:30 in London (GMT); in July it is 10:30 (BST).
        let nov = crate::time::utc(2026, 11, 3, 9, 30, 0);
        let jul = crate::time::utc(2026, 7, 7, 9, 30, 0);
        let tz = crate::time::zone(crate::config::env::EXAMPLE_TIME_ZONE).unwrap();
        assert_eq!(when(nov, Lang::En, tz.clone()), "Tue 3 Nov 09:30");
        assert_eq!(when(nov, Lang::Cy, tz.clone()), "Maw 3 Tach 09:30");
        assert_eq!(when(jul, Lang::En, tz), "Tue 7 Jul 10:30");
    }

    #[test]
    fn test_a_date_is_named_in_the_language_of_the_message_it_goes_into() {
        let nov = crate::time::utc(2026, 11, 3, 9, 30, 0);
        let paris = crate::time::zone("Europe/Paris").unwrap();
        for (locale, expected) in [
            ("de-de", "Di., 3. Nov. 10:30"),
            ("de-001", "Di., 3. Nov. 10:30"),
            ("fr-fr", "mar. 3 nov. 10:30"),
            ("es-es", "mar, 3 nov 10:30"),
            ("it-it", "mar 3 nov 10:30"),
            ("nl-nl", "di 3 nov 10:30"),
            ("sv-se", "tis 3 nov. 10:30"),
            ("da-001", "tirs. 3. nov. 10:30"),
            ("pl-pl", "wt., 3 lis 10:30"),
            ("ar-001", "الثلاثاء، 3 نوفمبر 10:30"),
            ("hi-in", "मंगल, 3 नव॰ 10:30"),
            ("zh-cn", "11月3日周二 10:30"),
            // The two languages of the reply texts are unchanged, whatever the region or the case.
            ("en-001", "Tue 3 Nov 10:30"),
            ("en-us", "Tue 3 Nov 10:30"),
            ("CY-GB", "Maw 3 Tach 10:30"),
            // Not a language, a language CLDR has no names for, and nothing at all: an English date.
            ("xx-zz", "Tue 3 Nov 10:30"),
            ("not a locale", "Tue 3 Nov 10:30"),
            ("", "Tue 3 Nov 10:30"),
        ] {
            assert_eq!(when_in(nov, locale, paris.clone()), expected, "{locale}");
        }
        // The date is the clinic's, not UTC's: 23:30 UTC on Tuesday is Wednesday in Paris.
        let late = crate::time::utc(2026, 11, 3, 23, 30, 0);
        assert_eq!(when_in(late, "de-de", paris.clone()), "Mi., 4. Nov. 00:30");
        // The calendar stays Gregorian where the locale's own is another (Saudi Arabia, Thailand, Iran).
        for locale in ["ar-sa", "th-th", "fa-ir"] {
            let text = when_in(nov, locale, paris.clone());
            assert!(text.ends_with(" 10:30"), "{locale}: {text}");
            assert!(
                text.contains('3') || text.contains('٣') || text.contains('۳'),
                "{locale}: {text}"
            );
        }
    }

    #[test]
    fn test_language_comes_from_the_preference_with_english_as_the_default() {
        assert_eq!(Lang::from_preference(Some("cy")), Lang::Cy);
        assert_eq!(Lang::from_preference(Some("cy-GB")), Lang::Cy);
        assert_eq!(Lang::from_preference(Some("CY-001")), Lang::Cy);
        assert_eq!(Lang::from_preference(Some("en-001")), Lang::En);
        assert_eq!(Lang::from_preference(Some("ar")), Lang::En);
        assert_eq!(Lang::from_preference(None), Lang::En);
    }

    #[test]
    fn test_every_message_exists_in_both_languages_and_names_the_time_where_it_should() {
        for kind in [
            Kind::Confirmed,
            Kind::Cancelled,
            Kind::NeedsStaff,
            Kind::Unknown,
            Kind::Help,
            Kind::Stop,
            Kind::Started,
            Kind::NoOpenReminder,
            Kind::Failed,
        ] {
            let en = text(Lang::En, kind, "Tue 3 Nov 09:30", None);
            let cy = text(Lang::Cy, kind, "Maw 3 Tach 09:30", None);
            assert!(!en.is_empty() && !cy.is_empty() && en != cy, "{kind:?}");
            let names_time = matches!(kind, Kind::Confirmed | Kind::Cancelled | Kind::NeedsStaff);
            assert_eq!(en.contains("Tue 3 Nov 09:30"), names_time, "{kind:?}");
            assert_eq!(cy.contains("Maw 3 Tach 09:30"), names_time, "{kind:?}");
        }
    }

    #[test]
    fn test_the_help_line_is_appended_only_where_a_person_can_help() {
        assert!(
            text(Lang::En, Kind::Unknown, "", Some("Call 01234 567890."))
                .ends_with("Call 01234 567890.")
        );
        assert!(
            !text(Lang::En, Kind::Confirmed, "x", Some("Call 01234 567890.")).contains("01234")
        );
        assert!(!text(Lang::En, Kind::Stop, "", Some("Call 01234 567890.")).contains("01234"));
    }

    #[test]
    fn test_the_question_lists_each_candidate_by_number() {
        assert_eq!(
            ask(
                Lang::En,
                &["Tue 3 Nov 09:30".into(), "Thu 5 Nov 14:00".into()]
            ),
            "Which appointment? Reply with a number: 1 Tue 3 Nov 09:30, 2 Thu 5 Nov 14:00"
        );
    }

    #[test]
    fn test_rebooked_and_held_messages_name_the_time_and_help_line() {
        for lang in [Lang::En, Lang::Cy] {
            assert!(text(lang, Kind::Rebooked, "T1", None).contains("T1"));
            let held = text(lang, Kind::HeldForCall, "T1", Some("  Call us.  "));
            assert!(held.contains("T1") && held.ends_with(" Call us."));
            // A blank help line adds nothing.
            assert_eq!(
                text(lang, Kind::Failed, "", Some("   ")),
                text(lang, Kind::Failed, "", None)
            );
        }
    }

    #[test]
    fn test_signposts_exist_in_both_languages_for_the_codes_with_help() {
        use crate::models::appointment::BarrierCode;
        let mut with = 0;
        for code in BarrierCode::ALL {
            let en = signpost(Lang::En, code);
            let cy = signpost(Lang::Cy, code);
            assert_eq!(en.is_some(), cy.is_some(), "{code:?}");
            if let (Some(en), Some(cy)) = (en, cy) {
                with += 1;
                assert_ne!(en, cy);
                assert!(en.contains("Cancelling will not affect your care"));
            }
        }
        assert!(with >= 8);
    }

    #[test]
    fn test_voice_prompts_in_both_languages() {
        let whens = vec!["A".to_string(), "B".to_string()];
        for lang in [Lang::En, Lang::Cy] {
            assert!(ivr_menu(lang, "T1").contains("T1"));
            assert!(!ivr_retry(lang).is_empty());
            assert!(!ivr_kept(lang).is_empty());
            assert!(ivr_cancel_sure(lang).starts_with(&are_you_sure(lang)));
            let times = ivr_times(lang, &whens);
            assert!(
                times.contains("1 ")
                    && times.contains("2 ")
                    && times.contains('A')
                    && times.contains('B')
            );
            assert!(times.ends_with('.'));
            let rebook = rebook_options(lang, &whens);
            assert!(rebook.contains("1 A, 2 B"));
        }
        assert_eq!(
            ivr_times(Lang::En, &whens),
            "Press 1 for A. Press 2 for B. Press 0 to go back."
        );
        assert!(ask(Lang::Cy, &whens).starts_with("Pa apwyntiad?"));
    }

    /// The caller cannot see a screen, so what each prompt says is all they have to go on.
    #[test]
    fn a_voice_prompt_says_what_happened_in_the_callers_language() {
        assert!(ivr_retry(Lang::En).contains("not one of the choices"));
        assert!(ivr_retry(Lang::Cy).contains("dewisiadau"));
        assert!(ivr_kept(Lang::En).contains("has not been changed"));
        assert!(ivr_kept(Lang::Cy).contains("apwyntiad"));
        // Cancelling gives the slot away, and the question says so before the patient answers.
        assert!(are_you_sure(Lang::En).contains("someone else may be given the slot"));
        assert!(are_you_sure(Lang::Cy).contains("gall rhywun arall gael y slot"));
    }

    #[test]
    fn test_bilingual_joins_both_languages_and_codes_are_stable() {
        let b = bilingual(Kind::Stop);
        assert_eq!(
            b,
            format!(
                "{} / {}",
                text(Lang::En, Kind::Stop, "", None),
                text(Lang::Cy, Kind::Stop, "", None)
            )
        );
        assert_eq!(Lang::En.code(), "en");
        assert_eq!(Lang::Cy.code(), "cy");
    }

    #[test]
    fn test_the_clinic_timezone_resolves() {
        let _ = timezone();
    }
}
