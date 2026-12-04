import XCTest
import SwiftUI
import SwiftDashSDK
@testable import SwiftExampleApp

/// SwiftUI re-creates a destination's struct every time the screen that
/// links to it re-evaluates, and takes a struct that differs from the last
/// one for a changed destination. A `@State` default that differs between
/// two creations (a tier row id minted with `UUID()` did) made the
/// navigation update and the linking screen's re-evaluation feed each other
/// without end: opening the Set Price form froze the app.
@MainActor
final class TokenSetPriceActionViewTests: XCTestCase {

    func testShouldCreateTheFormWithTheSameInitialStateEveryTime() {
        let token = PersistentToken(
            contractId: Data(repeating: 0x11, count: 32),
            position: 0,
            name: "Test Token",
            baseSupply: "1000"
        )
        let identity = PersistentIdentity(
            identityId: Data(repeating: 0x01, count: 32),
            network: .testnet
        )

        let first = initialState(of: TokenSetPriceActionView(token: token, identity: identity))
        let second = initialState(of: TokenSetPriceActionView(token: token, identity: identity))

        XCTAssertFalse(first.isEmpty, "found no @State property to compare")
        XCTAssertEqual(first, second)
    }

    /// Each `@State` property's default value, as text.
    private func initialState(of view: TokenSetPriceActionView) -> [String] {
        Mirror(reflecting: view).children.compactMap { child in
            let text = String(reflecting: child.value)
            guard text.hasPrefix("SwiftUI.State<") else { return nil }
            return "\(child.label ?? "?"): \(text)"
        }
    }
}
