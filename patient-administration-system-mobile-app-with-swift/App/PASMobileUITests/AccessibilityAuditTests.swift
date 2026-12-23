// The accessibility audit (XCUIApplication.performAccessibilityAudit) on the appointments screen, at the default text size and
// the largest accessibility size (NFR-36). No issue is ignored; if one must be, list it here with its reason.
import XCTest

final class AccessibilityAuditTests: XCTestCase {
    @MainActor private func launch(textSize: String? = nil, language: String? = nil, dark: Bool = false) -> XCUIApplication {
        let app = XCUIApplication()
        if dark { app.launchArguments += ["-AppleInterfaceStyle", "Dark"] }
        if let textSize { app.launchArguments += ["-UIPreferredContentSizeCategoryName", textSize] }
        if let language { app.launchArguments += ["-AppleLanguages", "(\(language))", "-AppleLocale", "\(language)_GB"] }
        app.launch()
        return app
    }

    @MainActor func testAppointmentsScreenPassesTheAuditAtDefaultSize() throws {
        let app = launch()
        XCTAssertTrue(app.staticTexts["Upcoming"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label BEGINSWITH 'These are example appointments'"))
            .firstMatch.exists, "the demo says it is a demo (FR-229)")
        try app.performAccessibilityAudit()
    }

    @MainActor func testAppointmentsScreenPassesTheAuditAtTheLargestTextSize() throws {
        let app = launch(textSize: "UICTContentSizeCategoryAccessibilityXXXL")
        XCTAssertTrue(app.navigationBars.firstMatch.waitForExistence(timeout: 10))
        try app.performAccessibilityAudit()
    }

    @MainActor func testWelshShowsTheWelshCatalogue() throws {
        let app = launch(language: "cy")
        XCTAssertTrue(app.staticTexts["I ddod"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label BEGINSWITH 'Dydd'")).firstMatch.exists,
                      "dates are in Welsh too")
        try app.performAccessibilityAudit()
    }

    /// MOB-4: Arabic shows its own words, laid out right to left, and passes the audit.
    @MainActor func testArabicShowsTheArabicCatalogue() throws {
        let app = launch(language: "ar")
        XCTAssertTrue(app.staticTexts["القادمة"].waitForExistence(timeout: 10))
        try app.performAccessibilityAudit()
    }

    /// FND-112: Arabic and Urdu start at the right edge, and the others at the left.
    @MainActor func testEachLanguageStartsAtItsOwnEdge() throws {
        for (language, heading, fromTheRight) in [("ar", "القادمة", true), ("ur", "آنے والی ملاقاتیں", true), ("cy", "I ddod", false)] {
            let app = launch(language: language)
            let text = app.staticTexts[heading]
            XCTAssertTrue(text.waitForExistence(timeout: 10), language)
            let middle = app.windows.firstMatch.frame.midX
            XCTAssertEqual(text.frame.midX > middle, fromTheRight, "\(language): \(text.frame) in a screen whose middle is \(middle)")
        }
    }

    /// MOB-6: the same audit in dark mode (the contrast check is the point), also at the largest text size.
    @MainActor func testAppointmentsScreenPassesTheAuditInDarkMode() throws {
        let app = launch(dark: true)
        XCTAssertTrue(app.staticTexts["Upcoming"].waitForExistence(timeout: 10))
        try app.performAccessibilityAudit()
        let large = launch(textSize: "UICTContentSizeCategoryAccessibilityXXXL", dark: true)
        XCTAssertTrue(large.navigationBars.firstMatch.waitForExistence(timeout: 10))
        try large.performAccessibilityAudit()
    }
}
