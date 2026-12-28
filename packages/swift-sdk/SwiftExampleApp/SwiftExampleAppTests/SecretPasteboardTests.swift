import UIKit
import XCTest
@testable import SwiftExampleApp

/// What `UIPasteboard.setSecret` puts on a pasteboard. The tests use their
/// own pasteboard, never the general one.
final class SecretPasteboardTests: XCTestCase {
    func testShouldKeepASecretOnThisDeviceAndExpireItAfterAMinute() {
        let copiedAt = Date(timeIntervalSince1970: 1_000)
        let options = UIPasteboard.secretOptions(copiedAt: copiedAt)

        XCTAssertEqual(options[.localOnly] as? Bool, true)
        XCTAssertEqual(options[.expirationDate] as? Date, Date(timeIntervalSince1970: 1_060))
    }

    func testShouldExpireASecretThatEndsByItselfWhenItDoes() {
        let expiry = Date(timeIntervalSince1970: 3_600)
        let options = UIPasteboard.secretOptions(until: expiry)

        XCTAssertEqual(options[.localOnly] as? Bool, true)
        XCTAssertEqual(options[.expirationDate] as? Date, expiry)
    }

    func testShouldPasteTheCopiedSecretUnchanged() {
        let pasteboard = UIPasteboard.withUniqueName()
        defer { UIPasteboard.remove(withName: pasteboard.name) }

        pasteboard.setSecret("alpha bravo charlie")

        XCTAssertEqual(pasteboard.string, "alpha bravo charlie")
        XCTAssertEqual(pasteboard.numberOfItems, 1)
    }
}
