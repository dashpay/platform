import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// A key disabled on Platform has to come back disabled after a restart.
/// These tests persist keys the way the Rust persist callback does and read
/// the restore rows out of the real buffer `loadWalletList()` hands to Rust.
@MainActor
final class IdentityKeyDisabledRestoreTests: XCTestCase {

    private let walletId = Data(repeating: 0x17, count: 32)
    private let identityId = Data(repeating: 0x45, count: 32)

    /// A wallet the restore path will emit: it needs one account carrying
    /// an xpub, which is what Rust rebuilds the watch-only wallet from.
    private func seedWallet(in container: ModelContainer) throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        account.accountExtendedPubKeyBytes = Data(repeating: 0x30, count: 78)
        context.insert(account)
        let identity = PersistentIdentity(identityId: identityId, network: .testnet)
        identity.wallet = wallet
        context.insert(identity)
        try context.save()
    }

    private func snapshot(
        keyId: UInt32,
        disabledAt: UInt64?
    ) -> PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot {
        .init(
            identityId: identityId,
            keyId: keyId,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.high.rawValue,
            keyType: KeyType.ecdsaSecp256k1.rawValue,
            readOnly: false,
            disabledAt: disabledAt,
            totalBudget: nil,
            expiresAt: nil,
            publicKeyData: Data(repeating: 0x02, count: 33),
            publicKeyHash: Data(repeating: 0x09, count: 20),
            walletId: nil,
            derivationIndices: nil,
            contractBounds: nil)
    }

    func testShouldRestoreADisabledKeyWithItsTimestampAndAnActiveKeyWithout() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet)
        try seedWallet(in: container)

        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(
            try handler.persistIdentityKeys(
                walletId: walletId,
                upserts: [
                    snapshot(keyId: 1, disabledAt: 1_700_000_000_000),
                    snapshot(keyId: 2, disabledAt: nil),
                ],
                removed: []))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored, "the load must not fail")
        let entries = try XCTUnwrap(loaded.entries, "the seeded wallet must be restorable")
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        XCTAssertEqual(loaded.count, 1)
        XCTAssertEqual(entries[0].identities_count, 1)
        let identity = try XCTUnwrap(entries[0].identities)[0]
        XCTAssertEqual(identity.keys_count, 2)
        let keys = try XCTUnwrap(identity.keys)

        XCTAssertEqual(keys[0].key_id, 1)
        XCTAssertTrue(keys[0].disabled_at_is_some)
        XCTAssertEqual(keys[0].disabled_at, 1_700_000_000_000)

        XCTAssertEqual(keys[1].key_id, 2)
        XCTAssertFalse(keys[1].disabled_at_is_some)
        XCTAssertEqual(keys[1].disabled_at, 0)
    }
}
