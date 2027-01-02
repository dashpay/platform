import XCTest
@testable import SwiftExampleApp

/// A view that appears again for the same contract or document type keeps
/// what was picked and typed; another one starts empty.
final class ShownSubjectTests: XCTestCase {
    func testShouldChangeOnlyForAnotherSubject() {
        var shown = ShownSubject<String>()
        XCTAssertTrue(shown.changes(to: "note"), "the first appearance sets the view up")
        XCTAssertFalse(shown.changes(to: "note"), "a list closed, or the row scrolled back")
        XCTAssertTrue(shown.changes(to: "post"))
        XCTAssertFalse(shown.changes(to: "post"))
        XCTAssertTrue(shown.changes(to: "note"))
    }
}
