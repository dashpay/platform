import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// The key health sheet's verdict for a key whose slot derivation answers
/// `notFound` (the recovery phrase derives another key of its type there):
/// only a key in a slot this wallet claimed, with no private key stored on
/// the device that Rust accepts for it, is an orphan. Any other such key is
/// external, and external or unchecked keys never make their identity an
/// orphan, so the sheet never offers to delete an identity over them.
@MainActor
final class WalletKeyHealthClassificationTests: XCTestCase {

    private let walletId = Data(repeating: 0x5C, count: 32)
    private let otherWalletId = Data(repeating: 0x6D, count: 32)

    func testAUsableStoredPrivateKeyMakesTheKeyExternalWhateverTheBreadcrumb() {
        for claimed in [true, false] {
            let status = WalletKeyHealthChecker.statusForKeyNotDerivedAtItsSlot(
                hasUsableStoredPrivateKey: true,
                walletClaimedSlot: claimed,
                description: "key"
            )
            guard case .external = status else {
                return XCTFail("claimed \(claimed): expected external, got \(status)")
            }
        }
    }

    func testAClaimedSlotWithNoUsableStoredPrivateKeyIsAnOrphan() {
        let status = WalletKeyHealthChecker.statusForKeyNotDerivedAtItsSlot(
            hasUsableStoredPrivateKey: false,
            walletClaimedSlot: true,
            description: "key"
        )
        guard case .orphan = status else {
            return XCTFail("expected orphan, got \(status)")
        }
    }

    func testAnUnclaimedSlotWithNoUsableStoredPrivateKeyIsExternal() {
        let status = WalletKeyHealthChecker.statusForKeyNotDerivedAtItsSlot(
            hasUsableStoredPrivateKey: false,
            walletClaimedSlot: false,
            description: "key"
        )
        guard case .external = status else {
            return XCTFail("expected external, got \(status)")
        }
    }

    /// The wallet claimed a slot only when the row carries this wallet's id
    /// and a derivation path.
    func testWalletClaimedSlotNeedsThisWalletsIdAndAPath() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        func row(walletId: Data?, path: String?) -> PersistentPublicKey {
            let row = PersistentPublicKey(
                keyId: 0, purpose: .authentication, securityLevel: .high,
                keyType: .mlDsa65, publicKeyData: Data(repeating: 1, count: 1952), identityId: "id")
            row.walletId = walletId
            row.identityDerivationPath = path
            context.insert(row)
            return row
        }
        let path = "m/9'/1'/5'/0'/5'/0'/0'"

        XCTAssertTrue(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: walletId, path: path), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: otherWalletId, path: path), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: nil, path: path), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: walletId, path: nil), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: walletId, path: ""), walletId: walletId))
    }

    /// External, unchecked and unsupported keys leave an identity healthy;
    /// one orphan key makes it an orphan.
    func testOnlyAnOrphanKeyMakesTheIdentityAnOrphan() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let identity = PersistentIdentity(identityId: Data(repeating: 0x7E, count: 32), network: .testnet)
        context.insert(identity)
        let row = PersistentPublicKey(
            keyId: 0, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: Data(repeating: 2, count: 33), identityId: "id")
        context.insert(row)

        func report(_ statuses: [WalletKeyHealth.Status]) -> WalletIdentityKeyHealthReport {
            WalletIdentityKeyHealthReport(
                id: identity.identityId,
                identityIdBase58: "id",
                identityIndex: 0,
                keys: statuses.enumerated().map { index, status in
                    WalletKeyHealth(
                        id: Int32(index),
                        keyId: UInt32(index),
                        purposeRaw: 0,
                        securityLevelRaw: 0,
                        storedPublicKeyHex: "",
                        derivedPublicKeyHex: "",
                        status: status,
                        row: row
                    )
                },
                identityRow: identity
            )
        }

        let nonDestructive: [WalletKeyHealth.Status] = [
            .healthy,
            .external(reason: "imported"),
            .unverified(reason: "no recovery phrase"),
            .notSupported(reason: "ML-KEM"),
        ]
        XCTAssertEqual(report(nonDestructive).severity, .healthy)
        XCTAssertEqual(report(nonDestructive + [.needsRederive(reason: "missing")]).severity, .needsRederive)
        XCTAssertEqual(report(nonDestructive + [.orphan(reason: "claimed slot")]).severity, .orphan)

        let keys = report(nonDestructive).keys
        XCTAssertEqual(keys.filter(\.isExternal).count, 1)
        XCTAssertEqual(keys.filter(\.isUnverified).count, 1)
    }
}
