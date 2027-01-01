import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The check whether a shielded address is this wallet's (TEST_PLAN SH-38).
final class ShieldedReceiveToolsTests: XCTestCase {
    private let raw43 = Data(repeating: 0x42, count: 43)

    private func check(_ text: String, _ isOwn: Bool?) -> ShieldedAddressOwnership? {
        ShieldedAddressOwnership(text: text, network: .testnet) { asked in
            XCTAssertEqual(asked, self.raw43)
            return isOwn
        }
    }

    func testShouldShowWhatTheWalletSaysOfTheAddress() throws {
        let address = try XCTUnwrap(DashAddress.encodeOrchard(rawBytes: raw43, network: .testnet))
        XCTAssertEqual(check(" \(address)\n", true), .own)
        XCTAssertEqual(check(address, false), .notOwn)
        XCTAssertEqual(check(address, nil), .notKnown, "never shown as somebody else's")
        let failed = ShieldedAddressOwnership(text: address, network: .testnet) { _ in
            throw PlatformWalletError.walletOperation("closing")
        }
        guard case .failed(let reason)? = failed else { return XCTFail("\(String(describing: failed))") }
        XCTAssertTrue(reason.contains("closing"))
    }

    func testShouldAskTheWalletOnlyAboutAShieldedAddressOfThisNetwork() throws {
        let mainnet = try XCTUnwrap(DashAddress.encodeOrchard(rawBytes: raw43, network: .mainnet))
        for text in ["abc", "yX6nLg4fVSdkecziwJmkeLrVLqDUivHmnh", mainnet] {
            XCTAssertEqual(
                ShieldedAddressOwnership(text: text, network: .testnet) { _ in
                    XCTFail("asked about \(text)")
                    return true
                }, .notAnAddress, text)
        }
        XCTAssertNil(check("  ", true))
    }
}
