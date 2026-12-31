import DashSDKFFI
import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// `PlatformWalletManager.deleteWallet` refuses, before anything is deleted, a
/// stored wallet whose row names another network or records none, any stored
/// wallet on a manager configured without a network, and any deletion while
/// an async create runs on another manager. It deletes a wallet of its own
/// network, and still succeeds for a wallet with no stored row, as the retry
/// of an interrupted deletion needs.
///
/// The manager is a testnet one over an in-memory store unless a test says
/// otherwise. The native removal is a fake that records its calls, and the
/// identity key and the mnemonic live under Keychain services of the test's
/// own. Kotlin counterpart: `WalletRemovalTest.kt`.
@MainActor
final class WalletDeletionNetworkTests: XCTestCase {
    private let walletId = Data(repeating: 0x5A, count: 32)
    private let publicKey = Data([0x02] + [UInt8](repeating: 0x7C, count: 32))
    private let mnemonic = "a fixture phrase for the wallet deletion tests"

    /// The wallet ids the fake native removal was asked to remove.
    private final class RemovalLog {
        var removedWalletIds: [Data] = []
    }

    private struct Fixture {
        let container: ModelContainer
        let keychain: KeychainManager
        let storage: WalletStorage
        let wrappingKeys: KeychainKeyExchangeWrappingKeyStorage
        let manager: PlatformWalletManager
        let log: RemovalLog
    }

    private nonisolated static func okTeardownCalls() -> PlatformWalletNativeTeardownCalls {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok
        )
    }

    /// A manager of `network` (testnet by default; `nil` for one configured
    /// without a network) over an in-memory store, with a Keychain and a
    /// mnemonic storage of the test's own and a fake native removal.
    private func makeFixture(handle: Handle, network: Network? = .testnet) throws -> Fixture {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let storage = WalletStorage(keychainService: "org.dashfoundation.tests.\(UUID().uuidString)")
        let wrappingKeys = KeychainKeyExchangeWrappingKeyStorage(
            keychainService: "org.dashfoundation.tests.\(UUID().uuidString)")
        let walletId = self.walletId
        addTeardownBlock {
            try? wrappingKeys.deleteWrappingKey(walletId: walletId)
            try? keychain.deleteAllIdentityPrivateKeys(forWalletId: walletId)
            try? storage.deleteMnemonic(for: walletId)
        }
        let manager = PlatformWalletManager.makeForTesting(
            handle: handle,
            calls: Self.okTeardownCalls(),
            persistenceHandler: PlatformWalletPersistenceHandler(modelContainer: container, network: network)
        )
        manager.walletDeletionKeychain = keychain
        manager.walletDeletionStorage = storage
        manager.walletDeletionWrappingKeyStorage = wrappingKeys
        let log = RemovalLog()
        manager.nativeRemoveWalletCall = { _, walletIdBytes in
            if let walletIdBytes {
                log.removedWalletIds.append(withUnsafeBytes(of: walletIdBytes.pointee) { Data($0) })
            }
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return Fixture(
            container: container, keychain: keychain, storage: storage, wrappingKeys: wrappingKeys,
            manager: manager, log: log)
    }

    /// A stored wallet of `network` (`nil`: its row records no network): its
    /// row, one row of a table keyed by the wallet id alone, an identity key
    /// in the Keychain, and the mnemonic.
    private func storeWallet(network: Network?, in fixture: Fixture) throws {
        let context = ModelContext(fixture.container)
        context.insert(PersistentWallet(walletId: walletId, network: network))
        context.insert(
            PersistentAssetLock(
                outPointHex: String(repeating: "ab", count: 32) + ":0",
                walletId: walletId,
                transactionBytes: Data([0x01]),
                fundingTypeRaw: 0,
                identityIndexRaw: 0,
                amountDuffs: 100_000,
                statusRaw: 0
            )
        )
        try context.save()
        XCTAssertNotNil(storeIdentityKey(fixture.keychain))
        try fixture.storage.storeMnemonic(mnemonic, for: walletId)
    }

    /// Stores an identity key of this wallet the way the persister callback
    /// does: with the wallet id in its metadata.
    private func storeIdentityKey(_ keychain: KeychainManager) -> String? {
        let path = "m/9'/1'/5'/0'/0'/0'/0'"
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: "pending",
            keyId: 0,
            walletId: walletId.toHexString(),
            identityIndex: 0,
            keyIndex: 0,
            derivationPath: path,
            publicKey: publicKey.toHexString(),
            publicKeyHash: String(repeating: "48", count: 20),
            keyType: KeyType.ecdsaSecp256k1.rawValue,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.master.rawValue
        )
        return keychain.storeIdentityPrivateKey(
            Data(repeating: 0x10, count: 32),
            derivationPath: path,
            metadata: metadata
        )
    }

    private func walletRowCount(_ fixture: Fixture) throws -> Int {
        try ModelContext(fixture.container).fetchCount(
            FetchDescriptor<PersistentWallet>(predicate: PersistentWallet.predicate(walletId: walletId))
        )
    }

    private func assetLockCount(_ fixture: Fixture) throws -> Int {
        let walletId = self.walletId
        return try ModelContext(fixture.container).fetchCount(
            FetchDescriptor<PersistentAssetLock>(predicate: #Predicate { $0.walletId == walletId })
        )
    }

    private func identityKeyIsStored(_ fixture: Fixture) -> Bool {
        fixture.keychain.retrieveIdentityPrivateKey(publicKeyHex: publicKey.toHexString()) != nil
    }

    /// The wallet `storeWallet` stored is all still there, and Rust was not
    /// asked to remove it.
    private func assertNothingDeleted(_ fixture: Fixture, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(
            fixture.log.removedWalletIds, [], "the native manager was asked to remove the wallet",
            file: file, line: line)
        XCTAssertEqual(try walletRowCount(fixture), 1, file: file, line: line)
        XCTAssertEqual(try assetLockCount(fixture), 1, file: file, line: line)
        XCTAssertTrue(identityKeyIsStored(fixture), file: file, line: line)
        XCTAssertTrue(fixture.storage.hasMnemonic(for: walletId), file: file, line: line)
    }

    func testShouldRefuseAWalletAnotherNetworkStoresAndDeleteNothing() throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD11)
        try storeWallet(network: .mainnet, in: fixture)

        XCTAssertThrowsError(try fixture.manager.deleteWallet(walletId: walletId)) { error in
            guard case PlatformWalletError.invalidParameter(let message, _) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertTrue(message.contains("mainnet"), message)
        }

        assertNothingDeleted(fixture)
    }

    func testShouldRefuseAStoredWalletWhoseNetworkIsNotRecordedAndDeleteNothing() throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD14)
        try storeWallet(network: nil, in: fixture)

        XCTAssertThrowsError(try fixture.manager.deleteWallet(walletId: walletId)) { error in
            guard case PlatformWalletError.invalidParameter(let message, _) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertTrue(message.contains("not recorded"), message)
        }

        assertNothingDeleted(fixture)
    }

    func testShouldRefuseAStoredWalletOnAManagerWithoutANetworkButDeleteAMissingOne() throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD15, network: nil)
        try storeWallet(network: .mainnet, in: fixture)

        XCTAssertThrowsError(try fixture.manager.deleteWallet(walletId: walletId)) { error in
            guard case PlatformWalletError.invalidHandle = error else {
                return XCTFail("expected invalidHandle, got \(error)")
            }
        }
        assertNothingDeleted(fixture)

        // A wallet with no stored row is still deleted: there is nothing to tell.
        let missingWalletId = Data(repeating: 0x5B, count: 32)
        try fixture.manager.deleteWallet(walletId: missingWalletId)
        XCTAssertEqual(fixture.log.removedWalletIds, [missingWalletId])
    }

    /// A create on another manager writes its wallet's rows off the main
    /// actor; a deletion meanwhile is refused and deletes nothing, and runs
    /// once the create has finished, whether it succeeded or not.
    func testShouldRefuseADeletionWhileAnotherManagerCreatesAWallet() async throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD16)
        try storeWallet(network: .testnet, in: fixture)

        let creating = PlatformWalletManager.makeForTesting(handle: 0x7FFF_FD17, calls: Self.okTeardownCalls())
        let entered = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        creating.nativeCreateCalls = PlatformWalletNativeCreateCalls(createFromMnemonic: { _, _ in
            entered.signal()
            release.wait()
            return (
                PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, message: nil),
                NULL_HANDLE,
                Data(count: 32)
            )
        })
        let create = Task { try await creating.createWallet(mnemonic: mnemonic, network: .mainnet) }
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.global().async {
                entered.wait()
                continuation.resume()
            }
        }

        XCTAssertThrowsError(try fixture.manager.deleteWallet(walletId: walletId)) { error in
            guard case PlatformWalletError.invalidHandle = error else {
                return XCTFail("expected invalidHandle, got \(error)")
            }
        }
        assertNothingDeleted(fixture)

        release.signal()
        _ = try? await create.value
        try fixture.manager.deleteWallet(walletId: walletId)
        XCTAssertEqual(fixture.log.removedWalletIds, [walletId])
        XCTAssertEqual(try walletRowCount(fixture), 0)
    }

    func testShouldDeleteAWalletOfTheManagersNetwork() throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD12)
        try storeWallet(network: .testnet, in: fixture)

        try fixture.manager.deleteWallet(walletId: walletId)

        XCTAssertEqual(fixture.log.removedWalletIds, [walletId])
        XCTAssertEqual(try walletRowCount(fixture), 0)
        XCTAssertEqual(try assetLockCount(fixture), 0)
        XCTAssertFalse(identityKeyIsStored(fixture))
        XCTAssertFalse(fixture.storage.hasMnemonic(for: walletId))
    }

    /// The key exchange wrapping key is part of the wallet's Keychain
    /// footprint: a deleted wallet leaves none behind.
    func testShouldDeleteTheWalletsKeyExchangeWrappingKey() throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD3E)
        try storeWallet(network: .testnet, in: fixture)
        let key = Data(repeating: 0x5A, count: 32)
        guard fixture.wrappingKeys.storeWrappingKey(key, walletId: walletId) == .stored else {
            throw XCTSkip("the Keychain is not available here")
        }

        try fixture.manager.deleteWallet(walletId: walletId)

        XCTAssertEqual(fixture.wrappingKeys.readWrappingKey(walletId: walletId), .notFound)
    }

    func testShouldDeleteAWalletWithNoStoredRowAgainAndAgain() throws {
        let fixture = try makeFixture(handle: 0x7FFF_FD13)
        // What a deletion that stopped before its last step leaves: no rows,
        // the mnemonic still stored.
        try fixture.storage.storeMnemonic(mnemonic, for: walletId)

        try fixture.manager.deleteWallet(walletId: walletId)
        XCTAssertFalse(fixture.storage.hasMnemonic(for: walletId))

        try fixture.manager.deleteWallet(walletId: walletId)
        XCTAssertEqual(fixture.log.removedWalletIds, [walletId, walletId])
        XCTAssertEqual(try walletRowCount(fixture), 0)
    }
}
