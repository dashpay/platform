import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// `IdentityKeyAddition.heldBefore`: whether the Keychain already held a
/// private key at a wallet and path, so a failed attempt removes only what
/// it stored itself.
final class IdentityKeyAdditionStoredKeyTests: XCTestCase {
    private let walletIdHex = String(repeating: "ab", count: 32)
    private let path = "m/9'/1'/5'/0'/0'/0'/3'"

    private func metadata(walletId: String, derivationPath: String) -> IdentityPrivateKeyMetadata {
        IdentityPrivateKeyMetadata(
            identityId: "identity",
            keyId: 3,
            walletId: walletId,
            identityIndex: 0,
            keyIndex: 3,
            derivationPath: derivationPath,
            publicKey: "02",
            publicKeyHash: "",
            keyType: 0,
            purpose: 0,
            securityLevel: 2
        )
    }

    func testShouldNotBeHeldBeforeWhenTheKeychainHoldsNothing() {
        XCTAssertFalse(IdentityKeyAddition.heldBefore(walletIdHex: walletIdHex, derivationPath: path, in: []))
    }

    func testShouldBeHeldBeforeWhenAnItemOfTheWalletIsAtThePath() {
        let existing = [metadata(walletId: walletIdHex, derivationPath: path)]
        XCTAssertTrue(IdentityKeyAddition.heldBefore(walletIdHex: walletIdHex, derivationPath: path, in: existing))
    }

    func testShouldMatchTheWalletIdWhateverItsHexCase() {
        let existing = [metadata(walletId: walletIdHex.uppercased(), derivationPath: path)]
        XCTAssertTrue(IdentityKeyAddition.heldBefore(walletIdHex: walletIdHex, derivationPath: path, in: existing))
    }

    func testShouldNotBeHeldBeforeWhenOnlyAnotherWalletHoldsThePath() {
        let existing = [metadata(walletId: String(repeating: "cd", count: 32), derivationPath: path)]
        XCTAssertFalse(IdentityKeyAddition.heldBefore(walletIdHex: walletIdHex, derivationPath: path, in: existing))
    }

    func testShouldNotBeHeldBeforeWhenTheWalletHoldsOnlyAnotherPath() {
        let existing = [metadata(walletId: walletIdHex, derivationPath: "m/9'/1'/5'/0'/0'/0'/2'")]
        XCTAssertFalse(IdentityKeyAddition.heldBefore(walletIdHex: walletIdHex, derivationPath: path, in: existing))
    }

    func testShouldOfferEachKeyTypeOnceAndNoneTheWalletDoesNotDerive() {
        let offered = IdentityKeyAddition.offeredKeyTypes
        XCTAssertEqual(Set(offered).count, offered.count)
        XCTAssertFalse(offered.contains(.bls12_381))
        XCTAssertFalse(offered.contains(.bip13ScriptHash))
    }
}
