import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

final class KeyDisableGateTests: XCTestCase {
    func testShouldAllowAKeyOnlyWhenTheWalletNamesNoRefusal() async {
        let allowed = await KeyDisableGate.ask { nil }
        XCTAssertEqual(allowed, .allowed)

        let refused = await KeyDisableGate.ask { "last key" }
        XCTAssertEqual(refused, .refused(reason: "last key"))

        let failed = await KeyDisableGate.ask { throw PlatformWalletError.invalidParameter("unknown wallet") }
        guard case .refused = failed else {
            return XCTFail("a failed check must not allow the key")
        }
    }

    func testShouldRefuseAKeyWithoutALoadedWallet() async {
        let gate = await KeyDisableGate.ask(nil, identityId: Data(count: 32), keyId: 1)
        guard case .refused = gate else {
            return XCTFail("a wallet that is not loaded must not allow the key")
        }
    }
}
