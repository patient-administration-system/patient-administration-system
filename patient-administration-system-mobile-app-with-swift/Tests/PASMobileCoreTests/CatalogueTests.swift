import Foundation
@testable import PASMobileCore
import Testing

/// Every locale has exactly the English keys and every value is filled (the rule the web UI's i18n test keeps).
@Test func everyLocaleHasExactlyTheEnglishKeys() throws {
    let english = try #require(Messages.catalogue("en"))
    #expect(english.count > 20)
    for locale in Messages.locales {
        let catalogue = try #require(Messages.catalogue(locale), "no catalogue for \(locale)")
        #expect(Set(catalogue.keys) == Set(english.keys), "\(locale) differs from English")
        #expect(catalogue.values.allSatisfy { !$0.trimmingCharacters(in: .whitespaces).isEmpty })
    }
}

/// FND-112: the app tells iOS every language it has, or iOS lays the right-to-left ones out the wrong way round.
@Test func theAppDeclaresEveryLanguage() throws {
    let package = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent()
    let data = try Data(contentsOf: package.appending(path: "App/PASMobile-Info.plist"))
    let plist = try #require(try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
    #expect(plist["CFBundleLocalizations"] as? [String] == Messages.locales)
}

/// Every key the code names is in the catalogue.
@Test func everyKeyTheCodeUsesExists() throws {
    let english = try #require(Messages.catalogue("en"))
    let keys = [AppointmentStatus.proposed, .booked, .arrived, .fulfilled, .cancelled, .noShow, .other("x")].map(\.messageKey)
        + [Modality.inPerson, .video, .phone, .other("x")].map(\.messageKey)
        + [LoadProblem.unreachable, .signedOut, .forbidden, .notFound, .unavailable].map(\.messageKey)
        + ["myAppointments.title", "myAppointments.empty", "mobile.upcoming", "mobile.past", "mobile.when", "mobile.how",
           "mobile.status", "mobile.loading", "mobile.retry", "mobile.demoNotice", "mobile.error.title"]
    for key in keys { #expect(english[key] != nil, "missing \(key)") }
}

/// Keys shared with the web UI keep the web UI's English wording, so the two say the same thing.
@Test func sharedKeysMatchTheWebCatalogue() throws {
    let here = URL(fileURLWithPath: #filePath)
    let web = here.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent()
        .appending(path: "patient-administration-system-ui-with-svelte/src/lib/messages")
    for (mine, theirs) in [("en", "en-001"), ("cy", "cy-001"), ("ar", "ar-001"), ("de", "de-001"), ("es", "es-001"),
                          ("fr", "fr-001"), ("hi", "hi-001"), ("zh", "zh-001"),
                           ("ru", "ru-001"), ("bn", "bn-001"), ("id", "id-001"), ("ja", "ja-001"), ("ko", "ko-001"), ("sw", "sw-001"), ("sv", "sv-001"), ("nl", "nl-001"), ("vi", "vi-001"), ("pt", "pt-001"), ("ur", "ur-001"), ("da", "da-001"), ("it", "it-001")] {
        let data = try Data(contentsOf: web.appending(path: "\(theirs).json"))
        let webCatalogue = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        let catalogue = try #require(Messages.catalogue(mine))
        for (key, value) in catalogue where !key.hasPrefix("mobile.") {
            if let webValue = webCatalogue[key] as? String {
                #expect(webValue == value, "\(mine) \(key)")
            }
        }
    }
}

/// The catalogue language follows the person's preferences, and a language with no catalogue falls back to English.
@Test func localeFollowsPreferences() {
    #expect(Messages.locale(for: ["cy-GB", "en-GB"]) == "cy")
    #expect(Messages.locale(for: ["tr-TR", "cy"]) == "cy")
    #expect(Messages.locale(for: ["fr-FR", "cy"]) == "fr")
    #expect(Messages.locale(for: ["de-AT"]) == "de")
    #expect(Messages.locale(for: ["zh-Hans-CN"]) == "zh")
    #expect(Messages.locale(for: ["pt-BR"]) == "pt")
    #expect(Messages.locale(for: ["tr-TR"]) == "en")
    #expect(Messages.locale(for: []) == "en")
}

/// Arabic and Urdu are laid out right to left; the others are left to right (MOB-4).
@Test func onlyArabicIsRightToLeft() {
    for locale in Messages.locales {
        let direction = Locale.Language(identifier: locale).characterDirection
        #expect((direction == .rightToLeft) == (locale == "ar" || locale == "ur"), "\(locale)")
    }
}
