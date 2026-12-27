import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// `PlatformWalletManager.deleteWallet` removes the wallet in Rust before it
/// sweeps the wallet's identity keys from the Keychain.
///
/// A new identity's keys reach the Keychain through the persister callback
/// only while Rust holds the wallet: Rust's removal waits for a key-storing
/// loop that already started, and a loop that starts after it stores nothing.
/// So the key the loop stores while the removal waits must be swept with the
/// wallet. Here the removal is a fake that stores that key, as the waited-for
/// loop would before the removal returns, and the sweep runs over a Keychain
/// of the test's own.
@MainActor
final class WalletDeletionKeychainOrderTests: XCTestCase {
    private let walletId = Data(repeating: 0x7D, count: 32)

    /// What the fake removal saw.
    private final class RemovalLog {
        var removedWalletIds: [Data] = []
        var keyStoredBeforeWasStillThere = false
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

    /// The public key of the new identity's key `keyId`, a fake 33-byte
    /// secp256k1 key: the sweep goes by the item's wallet id, not its key.
    private func publicKey(_ keyId: UInt32) -> Data {
        Data([0x02] + [UInt8](repeating: UInt8(0x40 + keyId), count: 32))
    }

    /// Stores key `keyId` of a new identity of this wallet the way the
    /// persister callback does: under the `pending` identity, with the wallet
    /// id in its metadata.
    private nonisolated static func storePendingKey(
        _ keychain: KeychainManager,
        walletId: Data,
        keyId: UInt32,
        publicKey: Data
    ) -> String? {
        let path = "m/9'/1'/5'/0'/0'/0'/\(keyId)'"
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: "pending",
            keyId: keyId,
            walletId: walletId.toHexString(),
            identityIndex: 0,
            keyIndex: keyId,
            derivationPath: path,
            publicKey: publicKey.toHexString(),
            publicKeyHash: String(repeating: "48", count: 20),
            keyType: KeyType.ecdsaSecp256k1.rawValue,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.master.rawValue
        )
        return keychain.storeIdentityPrivateKey(
            Data(repeating: UInt8(0x10 + keyId), count: 32),
            derivationPath: path,
            metadata: metadata
        )
    }

    /// A key stored while Rust's removal waits for the key loop is swept with
    /// the wallet, and the removal runs before the sweep: a key stored before
    /// the deletion is still in the Keychain when the removal runs.
    func testShouldSweepAKeyStoredWhileTheRemovalWaitsForTheKeyLoop() throws {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let walletId = self.walletId
        addTeardownBlock { try? keychain.deleteAllIdentityPrivateKeys(forWalletId: walletId) }
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: try DashModelContainer.createInMemory(),
            network: .testnet
        )
        let manager = PlatformWalletManager.makeForTesting(
            handle: 0x7FFF_FD01,
            calls: Self.okTeardownCalls(),
            persistenceHandler: handler
        )
        manager.walletDeletionKeychain = keychain

        let storedBefore = publicKey(0)
        let storedDuringRemoval = publicKey(1)
        XCTAssertNotNil(Self.storePendingKey(keychain, walletId: walletId, keyId: 0, publicKey: storedBefore))

        let log = RemovalLog()
        manager.nativeRemoveWalletCall = { _, walletIdBytes in
            if let walletIdBytes {
                log.removedWalletIds.append(withUnsafeBytes(of: walletIdBytes.pointee) { Data($0) })
            }
            log.keyStoredBeforeWasStillThere =
                keychain.retrieveIdentityPrivateKey(publicKeyHex: storedBefore.toHexString()) != nil
            // The key-storing loop the removal waited for stores its last key.
            _ = Self.storePendingKey(keychain, walletId: walletId, keyId: 1, publicKey: storedDuringRemoval)
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        try manager.deleteWallet(walletId: walletId)

        XCTAssertEqual(log.removedWalletIds, [walletId])
        XCTAssertTrue(log.keyStoredBeforeWasStillThere, "the removal ran after the Keychain sweep")
        XCTAssertNil(keychain.retrieveIdentityPrivateKey(publicKeyHex: storedBefore.toHexString()))
        XCTAssertNil(
            keychain.retrieveIdentityPrivateKey(publicKeyHex: storedDuringRemoval.toHexString()),
            "a key stored while the removal waited outlived the deletion"
        )
        XCTAssertTrue(keychain.allIdentityPrivateKeyMetadata().isEmpty)
    }

    /// A removal Rust refuses leaves the Keychain as it was: nothing is swept
    /// for a wallet Rust still holds, and the deletion can be run again.
    func testShouldLeaveTheKeychainWhenTheRemovalFails() throws {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let walletId = self.walletId
        addTeardownBlock { try? keychain.deleteAllIdentityPrivateKeys(forWalletId: walletId) }
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: try DashModelContainer.createInMemory(),
            network: .testnet
        )
        let manager = PlatformWalletManager.makeForTesting(
            handle: 0x7FFF_FD02,
            calls: Self.okTeardownCalls(),
            persistenceHandler: handler
        )
        manager.walletDeletionKeychain = keychain
        let stored = publicKey(2)
        XCTAssertNotNil(Self.storePendingKey(keychain, walletId: walletId, keyId: 2, publicKey: stored))
        manager.nativeRemoveWalletCall = { _, _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, message: nil)
        }

        XCTAssertThrowsError(try manager.deleteWallet(walletId: walletId)) { error in
            guard case PlatformWalletError.walletOperation = error else {
                return XCTFail("expected walletOperation, got \(error)")
            }
        }
        XCTAssertNotNil(keychain.retrieveIdentityPrivateKey(publicKeyHex: stored.toHexString()))
    }

    /// A failure after Rust removed the wallet says what is gone and what is
    /// left, and the deletion can be run again.
    func testShouldSayWhatIsLeftWhenTheStoredDataCannotBeDeleted() throws {
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: try DashModelContainer.createInMemory(),
            network: .testnet
        )
        let manager = PlatformWalletManager.makeForTesting(
            handle: 0x7FFF_FD03,
            calls: Self.okTeardownCalls(),
            persistenceHandler: handler
        )
        manager.walletDeletionKeychain = KeychainManager(
            serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        manager.nativeRemoveWalletCall = { _, _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        handler.betweenRoundsTimeout = 0.05
        handler.beginChangeset(walletId: walletId)

        XCTAssertThrowsError(try manager.deleteWallet(walletId: walletId)) { error in
            guard let incomplete = error as? WalletDeletionIncomplete else {
                return XCTFail("expected WalletDeletionIncomplete, got \(error)")
            }
            XCTAssertEqual(incomplete.step, .storedData)
            XCTAssertTrue(
                incomplete.localizedDescription.contains("Delete the wallet again"),
                incomplete.localizedDescription)
        }

        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        try manager.deleteWallet(walletId: walletId)
    }
}
