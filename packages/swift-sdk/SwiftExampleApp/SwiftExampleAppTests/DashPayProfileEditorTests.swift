import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// Save stays off while a DashPay profile save would send nothing (TEST_PLAN DP-04).
@MainActor
final class DashPayProfileEditorTests: XCTestCase {
    private typealias Editor = DashPayProfileEditorView
    private typealias Row = DashPayPaymentAddressEditorModel.Row

    private let published = DashPayProfile(
        displayName: "Alice", publicMessage: "hello", avatarUrl: "https://x/a.png")

    private func hasChanges(
        _ existing: DashPayProfile?, _ name: String, _ message: String, _ avatar: String, address: Bool = false
    ) -> Bool {
        Editor.saveHasChanges(
            existing: existing, displayName: name, publicMessage: message, avatarUrl: avatar,
            addressesChanged: address)
    }

    func testShouldOfferACreateOnlyOnceAFieldIsFilled() {
        XCTAssertFalse(hasChanges(nil, "", "", ""))
        XCTAssertFalse(hasChanges(nil, " ", "\n", ""), "whitespace is not sent")
        XCTAssertTrue(hasChanges(nil, "a", "", ""))
        XCTAssertTrue(hasChanges(nil, "", "a", ""))
        XCTAssertTrue(hasChanges(nil, "", "", "a"))
        XCTAssertTrue(hasChanges(nil, "", "", "", address: true), "a payment address alone is a profile")
    }

    /// An emptied text is not sent, so emptying alone would pay for a save
    /// that changes nothing.
    func testShouldOfferAnUpdateOnlyWhenItSendsSomething() {
        XCTAssertFalse(hasChanges(published, "Alice", "hello", "https://x/a.png"))
        XCTAssertFalse(hasChanges(published, " Alice ", "hello\n", "https://x/a.png"), "whitespace is not sent")
        XCTAssertFalse(hasChanges(published, "", "", ""), "a published text cannot be emptied")
        XCTAssertTrue(hasChanges(published, "Alicia", "hello", "https://x/a.png"))
        XCTAssertTrue(hasChanges(published, "", "new", ""))
        XCTAssertTrue(hasChanges(published, "Alice", "hello", "https://x/a.png", address: true))
    }

    func testShouldSendOnlyTheTextsAnUpdateChanged() {
        XCTAssertNil(Editor.textUpdate("Alice", existing: published, published: "Alice"))
        XCTAssertNil(Editor.textUpdate("", existing: published, published: "Alice"))
        XCTAssertEqual(Editor.textUpdate(" Alicia ", existing: published, published: "Alice"), "Alicia")
        XCTAssertEqual(Editor.textUpdate("new", existing: published, published: nil), "new")
        XCTAssertEqual(Editor.textUpdate(" Alice ", existing: nil, published: nil), "Alice")
    }

    func testShouldCountAPaymentAddressOnlyWhenItWouldChange() {
        let address = Data([1, 2])
        func changes(_ row: Row, published: Data?) -> Bool {
            DashPayPaymentAddressEditorModel.hasChanges([.core: row, .platform: Row()]) {
                $0 == .core ? published : nil
            }
        }
        var set = Row(mode: .set)
        XCTAssertTrue(changes(set, published: nil))
        set.bytes = address
        XCTAssertTrue(changes(set, published: nil))
        XCTAssertTrue(changes(set, published: Data([3])))
        XCTAssertFalse(changes(set, published: address), "the published address changes nothing")
        XCTAssertTrue(changes(Row(mode: .remove), published: address))
        XCTAssertFalse(changes(Row(), published: address))
    }

    /// A save made for another field must not send the published address again.
    func testShouldSendAPaymentAddressOnlyWhenItWouldChange() throws {
        let address = Data([1, 2])
        func update(_ row: Row, published: Data?) throws -> DashPayPaymentAddressUpdate {
            try DashPayPaymentAddressEditorModel.update(row, kind: .platform, published: published)
        }
        var set = Row(mode: .set)
        XCTAssertThrowsError(try update(set, published: address), "no accepted address yet")
        set.bytes = address
        XCTAssertEqual(try update(set, published: address), .keep)
        XCTAssertEqual(try update(set, published: Data([3])), .set(address))
        XCTAssertEqual(try update(set, published: nil), .set(address))
        XCTAssertEqual(try update(Row(mode: .remove), published: address), .remove)
        XCTAssertEqual(try update(Row(), published: address), .keep)
    }

    /// Set is refused until the wallet's network is known, so the row stays on
    /// Keep and an otherwise empty form still offers no Create.
    func testShouldNotCountAPaymentAddressThatCannotBeSetYet() {
        let model = DashPayPaymentAddressEditorModel(existing: nil)
        model.setMode(.set, for: .core)
        XCTAssertEqual(model.row(.core).mode, .keep)
        XCTAssertFalse(model.hasChanges)
    }
}
