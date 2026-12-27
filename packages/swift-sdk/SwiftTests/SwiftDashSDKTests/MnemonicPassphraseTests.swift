import DashSDKFFI
import Security
import XCTest

@testable import SwiftDashSDK

/// The optional BIP-39 passphrase (the "25th word") on the Swift side: the
/// wallet id of a phrase and its passphrase, the passphrase reaching Rust
/// through `MnemonicResolver`'s second callback, wallet creation carrying it
/// to the native call, and `WalletStorage` keeping it in the Keychain.
///
/// The rule Swift must not get wrong is the fail-closed one: a wallet whose
/// passphrase cannot be read derives nothing, never the keys of the wallet
/// without it. Which passphrases are valid is Rust's rule; these tests only
/// pin that Swift hands the bytes over and reports Rust's answer.
@MainActor
final class MnemonicPassphraseTests: XCTestCase {

    // Canonical BIP-39 test vector (all-zero entropy) and the reference
    // vectors' passphrase.
    private let mnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
    private let passphrase = "TREZOR"
    private let walletId = Data(repeating: 0x25, count: 32)

    // MARK: - Mnemonic.walletId(for:passphrase:network:)

    func testWalletIdWithoutAPassphraseIsTheIdOfThePhraseAlone() throws {
        let plain = try Mnemonic.walletId(for: mnemonic, network: .testnet)

        XCTAssertEqual(try Mnemonic.walletId(for: mnemonic, passphrase: nil, network: .testnet), plain)
        XCTAssertEqual(try Mnemonic.walletId(for: mnemonic, passphrase: "", network: .testnet), plain)
    }

    func testWalletIdWithAPassphraseIsAnotherWalletsId() throws {
        let plain = try Mnemonic.walletId(for: mnemonic, network: .testnet)
        let withPassphrase = try Mnemonic.walletId(
            for: mnemonic, passphrase: passphrase, network: .testnet)

        XCTAssertEqual(withPassphrase.count, 32)
        XCTAssertNotEqual(withPassphrase, plain)
        XCTAssertEqual(
            try Mnemonic.walletId(for: mnemonic, passphrase: passphrase, network: .testnet),
            withPassphrase,
            "the id is a function of the phrase, the passphrase and the network")
        XCTAssertNotEqual(
            try Mnemonic.walletId(for: mnemonic, passphrase: passphrase, network: .mainnet),
            withPassphrase)
        XCTAssertNotEqual(
            try Mnemonic.walletId(for: mnemonic, passphrase: "trezor", network: .testnet),
            withPassphrase,
            "the passphrase is taken as typed")
    }

    func testWalletIdRefusesAPassphraseWithANULBeforeTheCStringCutsIt() {
        XCTAssertThrowsError(
            try Mnemonic.walletId(for: mnemonic, passphrase: "TRE\0ZOR", network: .testnet)
        ) { error in
            guard case PlatformWalletError.invalidParameter(let message, _) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertEqual(message, "Passphrase must not contain NUL")
        }
    }

    func testRustRefusesAPassphraseNoResolverCouldReturnAndAcceptsTheLongestOne() throws {
        let plain = try Mnemonic.walletId(for: mnemonic, network: .testnet)
        let longest = String(repeating: "a", count: 1023)

        XCTAssertNotEqual(
            try Mnemonic.walletId(for: mnemonic, passphrase: longest, network: .testnet), plain)
        XCTAssertThrowsError(
            try Mnemonic.walletId(for: mnemonic, passphrase: longest + "a", network: .testnet)
        ) { error in
            guard case PlatformWalletError.invalidParameter = error else {
                return XCTFail("expected Rust's invalidParameter, got \(error)")
            }
        }
    }

    // MARK: - MnemonicResolver end to end through the FFI

    /// What the storage answers when the resolver asks for the passphrase.
    private enum StoredPassphrase {
        /// The wallet has none: an unflagged mnemonic and no passphrase item.
        case none
        case bytes(Data)
        /// The mnemonic is flagged and the passphrase item is gone.
        case flaggedButMissing
        /// The Keychain read failed (a locked device, for one).
        case unreadable
    }

    /// In-memory `WalletStorage`, so the resolver path under test never
    /// touches the Keychain. The lock is there because the trampolines may
    /// read from a Rust thread.
    private final class InMemorySeedStorage: WalletStorage {
        private let mnemonicUTF8Bytes: Data
        private let storedPassphrase: StoredPassphrase
        private let lock = NSLock()
        private var passphraseReads = 0

        init(mnemonic: String, passphrase: StoredPassphrase) {
            self.mnemonicUTF8Bytes = Data(mnemonic.utf8)
            self.storedPassphrase = passphrase
            super.init()
        }

        var passphraseReadCount: Int { lock.withLock { passphraseReads } }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            mnemonicUTF8Bytes
        }

        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? {
            lock.withLock { passphraseReads += 1 }
            switch storedPassphrase {
            case .none:
                return nil
            case .bytes(let bytes):
                return bytes
            case .flaggedButMissing:
                throw WalletStorageError.keychainError(errSecItemNotFound)
            case .unreadable:
                throw WalletStorageError.keychainError(errSecInteractionNotAllowed)
            }
        }
    }

    func testResolverDerivesTheKeyOfTheWalletWithItsPassphrase() throws {
        let storage = InMemorySeedStorage(
            mnemonic: mnemonic, passphrase: .bytes(Data(passphrase.utf8)))

        let resolved = try deriveThroughResolver(storage: storage)

        XCTAssertEqual(resolved.publicKey.count, 33, "compressed secp256k1 pubkey")
        XCTAssertEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: passphrase),
            "the resolver's key is the key of the phrase and its passphrase")
        XCTAssertNotEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: nil),
            "and not the key of the phrase alone")
        XCTAssertEqual(storage.passphraseReadCount, 1)
    }

    func testResolverDerivesTheKeyOfThePhraseAloneForAWalletWithoutAPassphrase() throws {
        let storage = InMemorySeedStorage(mnemonic: mnemonic, passphrase: .none)

        let resolved = try deriveThroughResolver(storage: storage)

        XCTAssertEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: nil))
        XCTAssertNotEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: passphrase))
        XCTAssertEqual(storage.passphraseReadCount, 1, "the passphrase is asked for on every derive")
    }

    func testResolverHandsOverTheLongestPassphraseTheBufferHolds() throws {
        let longest = String(repeating: "a", count: 1023)
        let storage = InMemorySeedStorage(mnemonic: mnemonic, passphrase: .bytes(Data(longest.utf8)))

        let resolved = try deriveThroughResolver(storage: storage)

        XCTAssertEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: longest))
    }

    func testResolverDerivesNothingWhenThePassphraseCannotBeHandedOver() {
        let cases: [(String, StoredPassphrase)] = [
            ("flagged mnemonic, passphrase item missing", .flaggedButMissing),
            ("Keychain read failed", .unreadable),
            ("too long for Rust's buffer", .bytes(Data(repeating: UInt8(ascii: "a"), count: 1024))),
            ("an empty item", .bytes(Data())),
            // The next two reach Rust's buffer as stored: Rust refuses them.
            ("a NUL byte", .bytes(Data("TRE\0ZOR".utf8))),
            ("not UTF-8", .bytes(Data([0xFF, 0xFE]))),
        ]
        for (name, stored) in cases {
            let storage = InMemorySeedStorage(mnemonic: mnemonic, passphrase: stored)
            XCTAssertThrowsError(try deriveThroughResolver(storage: storage), name) { error in
                // Rust's refusal names the passphrase and nothing of it.
                XCTAssertTrue(error is PlatformWalletError, "\(name): \(error)")
                XCTAssertTrue(
                    String(describing: error).contains("passphrase"), "\(name): \(error)")
            }
            XCTAssertEqual(storage.passphraseReadCount, 1, name)
        }
    }

    /// The ECDSA identity authentication key at a fixed slot, as Rust derives
    /// it from what `storage` hands a `MnemonicResolver`.
    private func deriveThroughResolver(
        storage: WalletStorage
    ) throws -> (publicKey: Data, path: String) {
        let resolver = MnemonicResolver(storage: storage)
        var key = DerivedIdentityKeyFFI()
        defer { dash_sdk_derived_identity_key_free(&key) }
        let result = withExtendedLifetime(resolver) {
            walletId.withUnsafeBytes { walletBytes -> PlatformWalletFFIResult in
                dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                    Network.testnet.ffiValue,
                    walletBytes.bindMemory(to: UInt8.self).baseAddress,
                    resolver.handle,
                    KeyType.ecdsaSecp256k1.rawValue,
                    3,
                    2,
                    nil,
                    0,
                    &key
                )
            }
        }
        try result.check()
        let data = try XCTUnwrap(key.public_key_data)
        let path = try XCTUnwrap(key.derivation_path)
        return (Data(bytes: data, count: Int(key.public_key_data_len)), String(cString: path))
    }

    /// The compressed public key at `path`, from the FFI that takes the
    /// phrase and the passphrase as arguments: no resolver involved.
    private func derivePublicKeyDirectly(path: String, passphrase: String?) throws -> Data {
        var secretKey = [UInt8](repeating: 0, count: 32)
        var chainCode = [UInt8](repeating: 0, count: 32)
        var publicKey = [UInt8](repeating: 0, count: 33)
        let result = mnemonic.withCString { mnemonicPtr -> PlatformWalletFFIResult in
            KeyDerivation.withOptionalCString(passphrase) { passphrasePtr in
                path.withCString { pathPtr in
                    platform_wallet_derive_ext_priv_key_from_mnemonic(
                        mnemonicPtr, passphrasePtr, Network.testnet.ffiValue, pathPtr,
                        &secretKey, &chainCode, &publicKey)
                }
            }
        }
        try result.check()
        return Data(publicKey)
    }

    // MARK: - createWallet(mnemonic:passphrase:...)

    /// Records what reaches the native create call.
    private final class CreateRecorder: @unchecked Sendable {
        private let lock = NSLock()
        private var recorded: [PlatformWalletCreateParams] = []

        func record(_ params: PlatformWalletCreateParams) {
            lock.withLock { recorded.append(params) }
        }

        var params: [PlatformWalletCreateParams] { lock.withLock { recorded } }
    }

    private func makeManager(recorder: CreateRecorder) -> PlatformWalletManager {
        let step: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        let manager = PlatformWalletManager.makeForTesting(
            handle: 42,
            calls: PlatformWalletNativeTeardownCalls(
                spvStop: step,
                platformAddressSyncStop: step,
                shieldedSyncStop: step,
                dashPaySyncStop: step,
                dpnsSyncStop: step,
                destroy: step
            )
        )
        manager.nativeCreateCalls = PlatformWalletNativeCreateCalls(
            createFromMnemonic: { _, params in
                recorder.record(params)
                // A zero handle, so `ManagedPlatformWallet.deinit` can never
                // release a live entry of the process-global Rust registry.
                return (
                    PlatformWalletFFIResult(
                        code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil),
                    NULL_HANDLE,
                    Data(repeating: 1, count: 32)
                )
            }
        )
        return manager
    }

    func testCreateWalletCarriesThePassphraseToTheNativeCall() async throws {
        let recorder = CreateRecorder()
        let manager = makeManager(recorder: recorder)

        _ = try await manager.createWallet(
            mnemonic: mnemonic, passphrase: passphrase, network: .testnet)

        XCTAssertEqual(recorder.params.map(\.mnemonic), [mnemonic])
        XCTAssertEqual(recorder.params.map(\.passphrase), [passphrase])
        await manager.shutdown()
    }

    func testCreateWalletWithoutAPassphrasePassesNone() async throws {
        let recorder = CreateRecorder()
        let manager = makeManager(recorder: recorder)

        _ = try await manager.createWallet(mnemonic: mnemonic, network: .testnet)

        XCTAssertEqual(recorder.params.map(\.passphrase), [nil])
        await manager.shutdown()
    }

    func testCreateWalletRefusesAPassphraseWithANULBeforeAnyNativeWork() async {
        let recorder = CreateRecorder()
        let manager = makeManager(recorder: recorder)

        do {
            _ = try await manager.createWallet(
                mnemonic: mnemonic, passphrase: "TRE\0ZOR", network: .testnet)
            XCTFail("expected invalidParameter")
        } catch PlatformWalletError.invalidParameter(let message, _) {
            XCTAssertEqual(message, "Passphrase must not contain NUL")
        } catch {
            XCTFail("unexpected error: \(error)")
        }

        // The explicit synchronous function type keeps overload resolution
        // off the async variant. The throw comes before the FFI call, which
        // the fake manager handle must never reach.
        let createSynchronously: () throws -> ManagedPlatformWallet = {
            try manager.createWallet(
                mnemonic: self.mnemonic, passphrase: "TRE\0ZOR", network: .testnet)
        }
        XCTAssertThrowsError(try createSynchronously()) { error in
            guard case PlatformWalletError.invalidParameter(let message, _) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertEqual(message, "Passphrase must not contain NUL")
        }

        XCTAssertTrue(recorder.params.isEmpty)
        XCTAssertTrue(manager.wallets.isEmpty)
        await manager.shutdown()
    }

    func testAFailedCreateRedactsThePassphraseWithTheMnemonic() {
        let withPassphrase = PlatformWalletCreateParams(
            mnemonic: mnemonic, network: .testnet, accountOptions: 1, birthHeight: nil,
            passphrase: passphrase)
        let without = PlatformWalletCreateParams(
            mnemonic: mnemonic, network: .testnet, accountOptions: 1, birthHeight: nil)

        XCTAssertEqual(withPassphrase.secrets, [mnemonic, passphrase])
        XCTAssertEqual(without.secrets, [mnemonic])
        XCTAssertNil(without.passphrase)
    }

    // MARK: - WalletStorage on the real Keychain

    /// The service of the storage `makeKeychainStorage()` last made.
    private var keychainService = ""

    /// A `WalletStorage` over a Keychain service of this test's own, with
    /// `walletId`'s items removed afterwards. Skips where the Keychain is
    /// not usable (a headless runner without an unlocked keychain).
    private func makeKeychainStorage() throws -> WalletStorage {
        keychainService = "org.dashfoundation.tests.passphrase.\(UUID().uuidString)"
        let storage = WalletStorage(keychainService: keychainService)
        let walletId = walletId
        addTeardownBlock {
            try? storage.deletePassphrase(for: walletId)
            try? storage.deleteMnemonic(for: walletId)
        }
        // Only a failed write of a plain mnemonic counts as "no Keychain":
        // the passphrase calls are what the tests check, so a failure in
        // one of them must fail the test instead of skipping it.
        do {
            try storage.storeMnemonic("probe", for: walletId)
        } catch WalletStorageError.keychainError(let status) {
            throw XCTSkip("the Keychain is not available here (OSStatus \(status))")
        }
        try storage.deleteMnemonic(for: walletId)
        return storage
    }

    func testStorageRoundTripsThePassphraseBesideTheMnemonic() throws {
        let storage = try makeKeychainStorage()

        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)

        XCTAssertEqual(try storage.retrievePassphraseUTF8Bytes(for: walletId), Data(passphrase.utf8))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        XCTAssertTrue(storage.hasMnemonic(for: walletId))
    }

    func testStorageKnowsAWalletStoredWithoutAPassphraseHasNone() throws {
        let storage = try makeKeychainStorage()

        // What every wallet stored before passphrases existed looks like.
        try storage.storeMnemonic(mnemonic, for: walletId)

        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId))
    }

    func testStorageFailsClosedWhenAFlaggedWalletsPassphraseIsMissing() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)

        try storage.deletePassphrase(for: walletId)
        try storage.deletePassphrase(for: walletId)  // idempotent

        XCTAssertThrowsError(try storage.retrievePassphraseUTF8Bytes(for: walletId)) { error in
            guard case WalletStorageError.keychainError(let status) = error else {
                return XCTFail("expected keychainError, got \(error)")
            }
            XCTAssertEqual(status, errSecItemNotFound)
        }
        // The mnemonic is still there: only the pair is unusable.
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
    }

    func testStorageDoesNotAnswerNoPassphraseForAWalletItDoesNotHold() throws {
        let storage = try makeKeychainStorage()

        XCTAssertThrowsError(try storage.retrievePassphraseUTF8Bytes(for: walletId)) { error in
            guard case WalletStorageError.mnemonicNotFound = error else {
                return XCTFail("expected mnemonicNotFound, got \(error)")
            }
        }
    }

    func testStoringAnEmptyPassphraseRemovesTheStoredOne() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)

        try storage.storeMnemonic(mnemonic, passphrase: "", for: walletId)

        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
    }

    func testSeedStampIsTheMnemonicStampUntilThereIsAPassphrase() throws {
        let storage = try makeKeychainStorage()
        XCTAssertNil(storage.seedKeychainStamp(for: walletId), "no mnemonic, no stamp")

        try storage.storeMnemonic(mnemonic, for: walletId)
        let plainStamp = try XCTUnwrap(storage.seedKeychainStamp(for: walletId))
        XCTAssertEqual(
            plainStamp, storage.mnemonicKeychainStamp(for: walletId),
            "markers cached before passphrases existed stay valid")

        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)
        let withPassphrase = try XCTUnwrap(storage.seedKeychainStamp(for: walletId))
        let mnemonicStamp = try XCTUnwrap(storage.mnemonicKeychainStamp(for: walletId))
        XCTAssertNotEqual(withPassphrase, plainStamp)
        XCTAssertNotEqual(withPassphrase, mnemonicStamp, "the stamp covers both items")
        XCTAssertTrue(withPassphrase.hasPrefix(mnemonicStamp), withPassphrase)

        // A flagged mnemonic without its passphrase is no state to cache a
        // verification for.
        try storage.deletePassphrase(for: walletId)
        XCTAssertNil(storage.seedKeychainStamp(for: walletId))

        try storage.storeMnemonic(mnemonic, for: walletId)
        XCTAssertEqual(
            storage.seedKeychainStamp(for: walletId), storage.mnemonicKeychainStamp(for: walletId))
    }

    /// Keychain dates can be whole seconds (the macOS file keychain's are),
    /// so two writes in the same second must still give two stamps.
    func testSeedStampChangesWhenThePassphraseIsRewrittenAtOnce() throws {
        let storage = try makeKeychainStorage()
        var stamps = Set<String>()
        for candidate in [passphrase, "another passphrase", passphrase] {
            try storage.storeMnemonic(mnemonic, passphrase: candidate, for: walletId)
            stamps.insert(try XCTUnwrap(storage.seedKeychainStamp(for: walletId)))
        }
        XCTAssertEqual(stamps.count, 3)
    }

    func testStoringWithoutAPassphraseRemovesTheStoredOne() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)

        try storage.storeMnemonic(mnemonic, for: walletId)

        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId))
        let resolved = try deriveThroughResolver(storage: storage)
        XCTAssertEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: nil))
    }

    /// The state a passphrase store leaves when its mnemonic write fails over
    /// an older mnemonic stored without the flag.
    func testStorageFailsClosedForAPassphraseBesideAnUnflaggedMnemonic() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        let add: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: "wallet.passphrase.\(walletId.toHexString())",
            kSecValueData as String: Data(passphrase.utf8)
        ]
        XCTAssertEqual(SecItemAdd(add as CFDictionary, nil), errSecSuccess)

        XCTAssertThrowsError(try storage.retrievePassphraseUTF8Bytes(for: walletId)) { error in
            guard case WalletStorageError.keychainError(let status) = error else {
                return XCTFail("expected keychainError, got \(error)")
            }
            XCTAssertEqual(status, errSecDecode)
        }
        XCTAssertNil(storage.seedKeychainStamp(for: walletId))
        XCTAssertThrowsError(try deriveThroughResolver(storage: storage))
    }

    /// The state a passphrase store leaves when its mnemonic write fails over
    /// the mnemonic of an earlier passphrase store: the old mnemonic names
    /// the old passphrase, not the one now beside it.
    func testStorageFailsClosedForAPassphraseTheMnemonicDoesNotName() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)
        let account = "wallet.passphrase.\(walletId.toHexString())"
        let item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account
        ]
        XCTAssertEqual(SecItemDelete(item as CFDictionary), errSecSuccess)
        var add = item
        add[kSecValueData as String] = Data("another passphrase".utf8)
        add[kSecAttrGeneric as String] = Data("bip39-passphrase:another-store".utf8)
        XCTAssertEqual(SecItemAdd(add as CFDictionary, nil), errSecSuccess)

        XCTAssertThrowsError(try storage.retrievePassphraseUTF8Bytes(for: walletId)) { error in
            guard case WalletStorageError.keychainError(let status) = error else {
                return XCTFail("expected keychainError, got \(error)")
            }
            XCTAssertEqual(status, errSecDecode)
        }
        XCTAssertNil(storage.seedKeychainStamp(for: walletId))
        XCTAssertThrowsError(try deriveThroughResolver(storage: storage))
    }

    func testResolverOverTheKeychainDerivesTheKeyOfTheStoredPassphrase() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)

        let resolved = try deriveThroughResolver(storage: storage)
        XCTAssertEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: passphrase))

        // Lose the passphrase item: the same wallet now derives nothing.
        try storage.deletePassphrase(for: walletId)
        XCTAssertThrowsError(try deriveThroughResolver(storage: storage))

        // Stored again without one, it is the wallet of the phrase alone.
        try storage.storeMnemonic(mnemonic, for: walletId)
        XCTAssertEqual(
            try deriveThroughResolver(storage: storage).publicKey,
            try derivePublicKeyDirectly(path: resolved.path, passphrase: nil))
    }
}
