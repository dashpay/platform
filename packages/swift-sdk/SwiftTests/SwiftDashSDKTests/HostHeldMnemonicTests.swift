import Combine
import DashSDKFFI
import Security
import XCTest

@testable import SwiftDashSDK

/// Mnemonics a host wallet holds itself instead of storing them in the
/// Keychain: they live in `WalletStorage`'s process memory, every mnemonic
/// read finds them first without the Keychain, and
/// `PlatformWalletManager.unlockWallet(_:mnemonic:)` holds one only after
/// Rust's seed-binding check returned for it.
///
/// Tests that need real Keychain items (a stored copy beside a held one)
/// skip where the Keychain is not usable; the others never write it.
@MainActor
final class HostHeldMnemonicTests: XCTestCase {

    // Canonical BIP-39 test vectors.
    private let mnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
    private let otherMnemonic =
        "legal winner thank year wave sausage worth useful legal winner thank yellow"
    private let passphrase = "TREZOR"
    private let walletId = Data(repeating: 0x41, count: 32)
    private let otherWalletId = Data(repeating: 0x42, count: 32)

    /// A storage over a Keychain service of this test's own, whose held
    /// phrases and items for both wallet ids are removed afterwards.
    private func makeStorage(
        service: String = "org.dashfoundation.tests.held.\(UUID().uuidString)"
    ) -> WalletStorage {
        let storage = WalletStorage(keychainService: service)
        let ids = [walletId, otherWalletId]
        addTeardownBlock {
            for id in ids {
                try? storage.deletePassphrase(for: id)
                try? storage.deleteMnemonic(for: id)
            }
        }
        return storage
    }

    /// `makeStorage()`, skipped where the Keychain cannot be written.
    private func makeKeychainStorage() throws -> WalletStorage {
        let storage = makeStorage()
        do {
            try storage.storeMnemonic("probe", for: otherWalletId)
        } catch WalletStorageError.keychainError(let status) {
            throw XCTSkip("the Keychain is not available here (OSStatus \(status))")
        }
        try storage.deleteMnemonic(for: otherWalletId)
        return storage
    }

    // MARK: - WalletStorage

    func testShouldReadAHeldMnemonicWithoutAKeychainItem() throws {
        let storage = makeStorage()

        storage.holdMnemonic(mnemonic, for: walletId)

        XCTAssertTrue(storage.holdsMnemonic(for: walletId))
        XCTAssertTrue(storage.hasMnemonic(for: walletId))
        XCTAssertEqual(storage.mnemonicAvailability(for: walletId), .present)
        XCTAssertEqual(try storage.retrieveMnemonicUTF8Bytes(for: walletId), Data(mnemonic.utf8))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId), "held without a passphrase")
        // Another wallet is not answered with it.
        XCTAssertFalse(storage.holdsMnemonic(for: otherWalletId))
        XCTAssertNotEqual(storage.mnemonicAvailability(for: otherWalletId), .present)
        XCTAssertThrowsError(try storage.retrieveMnemonicUTF8Bytes(for: otherWalletId))
    }

    func testShouldNotListAHeldMnemonicAsStored() throws {
        let storage = try makeKeychainStorage()

        storage.holdMnemonic(mnemonic, for: walletId)

        XCTAssertEqual(try storage.listWalletIdsWithMnemonic(), [])
    }

    func testShouldReadTheHeldMnemonicBeforeAStoredOne() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)

        storage.holdMnemonic(otherMnemonic, for: walletId)

        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), otherMnemonic)
    }

    func testShouldForgetAHeldMnemonicAndKeepTheStoredOne() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        storage.holdMnemonic(otherMnemonic, for: walletId)

        XCTAssertTrue(storage.forgetHeldMnemonic(for: walletId))

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        XCTAssertFalse(storage.forgetHeldMnemonic(for: walletId), "nothing is held any more")
        XCTAssertTrue(storage.hasMnemonic(for: walletId))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
    }

    func testShouldLeaveAWalletWithoutAMnemonicOnceItsHeldOneIsForgotten() {
        let storage = makeStorage()
        storage.holdMnemonic(mnemonic, for: walletId)

        storage.forgetHeldMnemonic(for: walletId)

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        XCTAssertFalse(storage.hasMnemonic(for: walletId))
        XCTAssertThrowsError(try storage.retrieveMnemonicUTF8Bytes(for: walletId))
        XCTAssertNil(storage.mnemonicKeychainStamp(for: walletId))
        XCTAssertNil(storage.seedKeychainStamp(for: walletId))
    }

    func testShouldReplaceAHeldMnemonicOnANewHold() throws {
        let storage = makeStorage()
        storage.holdMnemonic(mnemonic, for: walletId)

        storage.holdMnemonic(otherMnemonic, for: walletId)

        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), otherMnemonic)
    }

    /// The seed-binding cache binds its marker to the stamp, so a marker of
    /// one held phrase must never pass for the next one, even the same text.
    func testShouldDrawANewStampOnEveryHold() throws {
        let storage = makeStorage()
        var stamps = Set<String>()
        for phrase in [mnemonic, otherMnemonic, mnemonic] {
            storage.holdMnemonic(phrase, for: walletId)
            let stamp = try XCTUnwrap(storage.mnemonicKeychainStamp(for: walletId))
            XCTAssertEqual(storage.seedKeychainStamp(for: walletId), stamp, "one stamp covers the held entry")
            stamps.insert(stamp)
        }
        storage.holdMnemonic(mnemonic, passphrase: passphrase, for: walletId)
        stamps.insert(try XCTUnwrap(storage.seedKeychainStamp(for: walletId)))

        XCTAssertEqual(stamps.count, 4)
    }

    func testShouldAnswerThePassphraseFromTheHeldEntry() throws {
        let storage = makeStorage()

        storage.holdMnemonic(mnemonic, passphrase: passphrase, for: walletId)
        XCTAssertEqual(try storage.retrievePassphraseUTF8Bytes(for: walletId), Data(passphrase.utf8))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)

        storage.holdMnemonic(mnemonic, passphrase: "", for: walletId)
        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId), "empty is no passphrase")

        storage.holdMnemonic(mnemonic, passphrase: passphrase, for: walletId)
        storage.holdMnemonic(mnemonic, for: walletId)
        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId), "a new hold replaces both")
    }

    /// A held phrase is never derived with a passphrase stored for another
    /// phrase: that would be the keys of a third wallet.
    func testShouldNeverPairAHeldMnemonicWithAStoredPassphrase() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)

        storage.holdMnemonic(mnemonic, for: walletId)
        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId))

        // Forgotten, the stored pair answers again.
        storage.forgetHeldMnemonic(for: walletId)
        XCTAssertEqual(try storage.retrievePassphraseUTF8Bytes(for: walletId), Data(passphrase.utf8))
    }

    func testShouldDeleteTheHeldAndTheStoredMnemonic() throws {
        let storage = try makeKeychainStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        storage.holdMnemonic(mnemonic, for: walletId)

        try storage.deleteMnemonic(for: walletId)

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        XCTAssertFalse(storage.hasMnemonic(for: walletId))
    }

    func testShouldDropAHeldMnemonicOnDeleteWithoutAKeychainItem() throws {
        let storage = makeStorage()
        storage.holdMnemonic(mnemonic, for: walletId)

        // The Keychain half of the delete may fail where there is no
        // Keychain; the held copy is gone before it runs.
        try? storage.deleteMnemonic(for: walletId)

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    func testShouldKeepHeldMnemonicsOfOneKeychainServiceFromAnother() throws {
        let first = makeStorage()
        let second = makeStorage()

        first.holdMnemonic(mnemonic, for: walletId)

        XCTAssertFalse(second.holdsMnemonic(for: walletId))
        XCTAssertNotEqual(second.mnemonicAvailability(for: walletId), .present)
        XCTAssertFalse(second.forgetHeldMnemonic(for: walletId))
        XCTAssertTrue(first.holdsMnemonic(for: walletId), "the other service's forget did not reach it")
    }

    /// `WalletStorage` instances are made ad hoc (every `MnemonicResolver()`
    /// makes one), so a phrase held through one is read through another of
    /// the same service.
    func testShouldShareHeldMnemonicsBetweenInstancesOfAService() throws {
        let service = "org.dashfoundation.tests.held.\(UUID().uuidString)"
        let holder = WalletStorage(keychainService: service)
        addTeardownBlock { holder.forgetHeldMnemonic(for: Data(repeating: 0x41, count: 32)) }

        holder.holdMnemonic(mnemonic, for: walletId)

        XCTAssertEqual(try WalletStorage(keychainService: service).retrieveMnemonic(for: walletId), mnemonic)
    }

    func testShouldDeriveTheKeysOfTheHeldMnemonicThroughTheResolver() throws {
        let storage = makeStorage()

        storage.holdMnemonic(mnemonic, passphrase: passphrase, for: walletId)
        let resolved = try deriveThroughResolver(storage: storage, walletId: walletId)
        XCTAssertEqual(
            resolved.publicKey,
            try derivePublicKeyDirectly(mnemonic: mnemonic, path: resolved.path, passphrase: passphrase))

        storage.holdMnemonic(mnemonic, for: walletId)
        XCTAssertEqual(
            try deriveThroughResolver(storage: storage, walletId: walletId).publicKey,
            try derivePublicKeyDirectly(mnemonic: mnemonic, path: resolved.path, passphrase: nil))

        storage.forgetHeldMnemonic(for: walletId)
        XCTAssertThrowsError(try deriveThroughResolver(storage: storage, walletId: walletId))
    }

    // MARK: - holdMnemonicOnceVerified

    func testShouldHoldAMnemonicOnlyAfterTheCheckReturned() throws {
        let storage = makeStorage()
        var heldDuringCheck: Bool?
        var shownToCheck: String?
        var candidate: WalletStorage?

        try storage.holdMnemonicOnceVerified(mnemonic, passphrase: nil, for: walletId) { given in
            heldDuringCheck = storage.holdsMnemonic(for: walletId)
            shownToCheck = try given.retrieveMnemonic(for: walletId)
            candidate = given
        }

        // While Rust checks the phrase no other call can read it.
        XCTAssertEqual(heldDuringCheck, false)
        XCTAssertEqual(shownToCheck, mnemonic)
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        // The check's own copy is gone once it returned.
        XCTAssertEqual(candidate?.holdsMnemonic(for: walletId), false)
    }

    func testShouldShowTheCheckThisMnemonicAlone() throws {
        let storage = try makeKeychainStorage()
        // A stored phrase and passphrase of another wallet under the same id
        // must not reach the check.
        try storage.storeMnemonic(otherMnemonic, passphrase: passphrase, for: walletId)
        try storage.storeMnemonic(otherMnemonic, for: otherWalletId)

        try storage.holdMnemonicOnceVerified(mnemonic, passphrase: nil, for: walletId) { given in
            XCTAssertEqual(try given.retrieveMnemonic(for: walletId), mnemonic)
            XCTAssertNil(try given.retrievePassphraseUTF8Bytes(for: walletId))
            XCTAssertThrowsError(try given.retrieveMnemonicUTF8Bytes(for: otherWalletId)) { error in
                guard case WalletStorageError.mnemonicNotFound = error else {
                    return XCTFail("expected mnemonicNotFound, got \(error)")
                }
            }
            XCTAssertEqual(given.mnemonicAvailability(for: otherWalletId), .absent)
            XCTAssertNil(given.seedKeychainStamp(for: otherWalletId))
        }
    }

    func testShouldShowTheCheckThePassphraseHeldWithTheMnemonic() throws {
        let storage = makeStorage()

        try storage.holdMnemonicOnceVerified(mnemonic, passphrase: passphrase, for: walletId) { given in
            XCTAssertEqual(try given.retrievePassphraseUTF8Bytes(for: walletId), Data(passphrase.utf8))
        }

        XCTAssertEqual(try storage.retrievePassphraseUTF8Bytes(for: walletId), Data(passphrase.utf8))
    }

    func testShouldHoldNothingWhenTheCheckRefusesTheMnemonic() {
        let storage = makeStorage()
        let refusal = PlatformWalletError.invalidParameter("seed mismatch")

        XCTAssertThrowsError(
            try storage.holdMnemonicOnceVerified(otherMnemonic, passphrase: nil, for: walletId) { _ in
                throw refusal
            }
        ) { error in
            guard case PlatformWalletError.invalidParameter = error else {
                return XCTFail("expected the check's error, got \(error)")
            }
        }

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    func testShouldKeepTheMnemonicAlreadyHeldWhenTheCheckRefusesAnother() throws {
        let storage = makeStorage()
        storage.holdMnemonic(mnemonic, for: walletId)
        let stamp = storage.mnemonicKeychainStamp(for: walletId)

        XCTAssertThrowsError(
            try storage.holdMnemonicOnceVerified(otherMnemonic, passphrase: nil, for: walletId) { _ in
                throw PlatformWalletError.invalidParameter("seed mismatch")
            })

        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        XCTAssertEqual(storage.mnemonicKeychainStamp(for: walletId), stamp)
    }

    // MARK: - PlatformWalletManager

    /// A manager with no native manager behind it, whose native wallet create
    /// returns `walletId` with a zero handle, and whose held phrases go to a
    /// Keychain service of this test's own.
    ///
    /// `beforeCreateReturns` runs on the create's queue before the native
    /// create returns, so a test can hold an admitted create open.
    /// `persistenceHandler` is for the tests that delete the wallet.
    private func makeManager(
        storage: WalletStorage,
        persistenceHandler: PlatformWalletPersistenceHandler? = nil,
        beforeCreateReturns: (@Sendable () -> Void)? = nil,
        check: @escaping SeedBindingCheckCall
    ) -> PlatformWalletManager {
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
            ),
            persistenceHandler: persistenceHandler
        )
        let walletId = walletId
        manager.nativeCreateCalls = PlatformWalletNativeCreateCalls(
            createFromMnemonic: { _, _ in
                beforeCreateReturns?()
                // A zero handle, so `ManagedPlatformWallet.deinit` can never
                // release a live entry of the process-global Rust registry.
                return (PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil),
                        NULL_HANDLE,
                        walletId)
            }
        )
        manager.nativeSeedBindingCheckCall = check
        manager.heldMnemonicStorage = storage
        manager.walletDeletionStorage = storage
        return manager
    }

    /// A check that must never run: the call is refused before it.
    nonisolated private static func checkNotReached(
        _: Handle, _: UnsafeMutablePointer<MnemonicResolverHandle>?
    ) -> PlatformWalletFFIResult {
        XCTFail("the seed-binding check ran for a refused unlock")
        return result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
    }

    /// Starts `manager.shutdown()` and returns once it has begun (public
    /// access revoked), with the shutdown still waiting for admitted work.
    private func beginShutdown(_ manager: PlatformWalletManager) async -> Task<Void, Never> {
        let begun = expectation(description: "shutdown began")
        let subscription = manager.$isConfigured.dropFirst().sink { configured in
            if !configured { begun.fulfill() }
        }
        let shutdown = Task { _ = await manager.shutdown() }
        await fulfillment(of: [begun], timeout: 5)
        subscription.cancel()
        return shutdown
    }

    nonisolated private static func result(_ code: PlatformWalletFFIResultCode) -> PlatformWalletFFIResult {
        PlatformWalletFFIResult(code: code, message: nil)
    }

    func testShouldRefuseAMnemonicTheCheckRefusesAndHoldNothing() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_PARAMETER)
        }
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: .testnet)
        storage.holdMnemonic(mnemonic, for: walletId)

        XCTAssertThrowsError(try manager.unlockWallet(wallet, mnemonic: otherMnemonic)) { error in
            guard case PlatformWalletError.invalidParameter = error else {
                return XCTFail("expected Rust's seed mismatch, got \(error)")
            }
        }

        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic, "the held one stays")
        // The refused phrase is no mismatch of the wallet's own seed.
        XCTAssertNotEqual(manager.dashPayUnlockStatus[walletId]?.seedMismatch, true)
        await manager.shutdown()
    }

    /// The check runs against a resolver Rust reads the candidate through,
    /// before the shared store holds it. Derives through the very resolver
    /// handle the check is given.
    func testShouldShowRustTheCandidateBeforeHoldingIt() async throws {
        let storage = makeStorage()
        let walletId = walletId
        let mnemonic = mnemonic
        var heldDuringCheck: Bool?
        var derivedDuringCheck: (publicKey: Data, path: String)?
        let manager = makeManager(storage: storage) { _, resolverHandle in
            heldDuringCheck = storage.holdsMnemonic(for: walletId)
            derivedDuringCheck = try? Self.derive(resolverHandle: resolverHandle, walletId: walletId)
            return Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: .testnet)

        // What runs after the hold is `unlockWalletFromKeychain`'s verify on
        // the real native call, which knows no wallet with a zero handle: it
        // throws, and the verified phrase stays held.
        XCTAssertThrowsError(try manager.unlockWallet(wallet, mnemonic: mnemonic)) { error in
            if case PlatformWalletError.invalidParameter = error {
                XCTFail("the phrase passed the check; got \(error)")
            }
        }

        XCTAssertEqual(heldDuringCheck, false)
        let derived = try XCTUnwrap(derivedDuringCheck, "the check's resolver answered")
        XCTAssertEqual(
            derived.publicKey,
            try derivePublicKeyDirectly(mnemonic: mnemonic, path: derived.path, passphrase: nil))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        await manager.shutdown()
    }

    func testShouldWipeOnlyTheHeldMnemonicOnLock() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        storage.holdMnemonic(mnemonic, for: walletId)

        XCTAssertTrue(manager.lockWallet(walletId: walletId))

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        XCTAssertFalse(manager.lockWallet(walletId: walletId), "nothing is held any more")
        await manager.shutdown()
    }

    func testShouldKeepAStoredMnemonicOnLock() async throws {
        let storage = try makeKeychainStorage()
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        try storage.storeMnemonic(mnemonic, for: walletId)
        storage.holdMnemonic(otherMnemonic, for: walletId)

        manager.lockWallet(walletId: walletId)

        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        await manager.shutdown()
    }

    func testShouldForgetTheHeldMnemonicsOfItsWalletsOnShutdown() async throws {
        let storage = makeStorage()
        var manager: PlatformWalletManager? = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        _ = try await XCTUnwrap(manager).createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)
        // Explicit shutdown also forgets a replacement held elsewhere for a loaded wallet.
        storage.holdMnemonic(mnemonic, for: walletId)
        // A wallet this manager has not loaded keeps its held phrase.
        storage.holdMnemonic(otherMnemonic, for: otherWalletId)

        try await XCTUnwrap(manager).shutdown()

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        XCTAssertTrue(storage.holdsMnemonic(for: otherWalletId))

        storage.holdMnemonic(otherMnemonic, for: walletId)
        weak var releasedManager: PlatformWalletManager?
        releasedManager = manager
        manager = nil
        XCTAssertNil(releasedManager)
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), otherMnemonic)
    }

    // MARK: - Held phrases and the manager's lifetime

    func testShouldForgetItsHostHeldMnemonicsOnDeinit() async throws {
        let storage = WalletStorage()
        defer {
            storage.forgetHeldMnemonic(for: walletId)
            storage.forgetHeldMnemonic(for: otherWalletId)
        }
        var manager: PlatformWalletManager? = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        _ = try await XCTUnwrap(manager).createWallet(
            mnemonic: mnemonic, passphrase: passphrase, network: .testnet, holdMnemonic: true)
        let loaded = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: otherWalletId)
        try XCTUnwrap(manager).setWalletForTesting(loaded)
        XCTAssertThrowsError(try XCTUnwrap(manager).unlockWallet(loaded, mnemonic: otherMnemonic))
        XCTAssertTrue(WalletStorage().holdsMnemonic(for: walletId))
        XCTAssertTrue(WalletStorage().holdsMnemonic(for: otherWalletId))

        weak var releasedManager: PlatformWalletManager?
        releasedManager = manager
        manager = nil

        XCTAssertNil(releasedManager)
        XCTAssertFalse(WalletStorage().holdsMnemonic(for: walletId))
        XCTAssertFalse(WalletStorage().holdsMnemonic(for: otherWalletId))
    }

    func testShouldKeepTheSuccessorsHeldMnemonicWhenTheOldManagerDeinitializes() async throws {
        let storage = makeStorage()
        var oldManager: PlatformWalletManager? = makeManager(storage: storage, check: Self.checkNotReached)
        let successor = makeManager(storage: storage, check: Self.checkNotReached)
        _ = try await XCTUnwrap(oldManager).createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)
        _ = try await successor.createWallet(mnemonic: otherMnemonic, network: .testnet, holdMnemonic: true)

        weak var releasedManager: PlatformWalletManager?
        releasedManager = oldManager
        oldManager = nil

        XCTAssertNil(releasedManager)
        XCTAssertTrue(storage.holdsMnemonic(for: walletId))
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), otherMnemonic)
        await successor.shutdown()
    }

    func testShouldKeepAHeldMnemonicOnDeinitWhenTheManagerOnlyLoadedTheWallet() async throws {
        let storage = makeStorage()
        let holder = makeManager(storage: storage, check: Self.checkNotReached)
        _ = try await holder.createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)
        var reader: PlatformWalletManager? = makeManager(storage: storage, check: Self.checkNotReached)
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        try XCTUnwrap(reader).setWalletForTesting(wallet)

        weak var releasedManager: PlatformWalletManager?
        releasedManager = reader
        reader = nil

        XCTAssertNil(releasedManager)
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        await holder.shutdown()
    }

    func testShouldForgetTheLatestHeldMnemonicOnDeinitAfterReunlocking() async throws {
        let storage = makeStorage()
        var manager: PlatformWalletManager? = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        let wallet = try await XCTUnwrap(manager).createWallet(mnemonic: mnemonic, network: .testnet)

        // The stub admits the phrase, then the real unlock reports an error
        // because the stub wallet has no native handle. The verified phrase stays held.
        XCTAssertThrowsError(try XCTUnwrap(manager).unlockWallet(wallet, mnemonic: mnemonic))
        let firstStamp = try XCTUnwrap(storage.mnemonicKeychainStamp(for: walletId))
        XCTAssertTrue(try XCTUnwrap(manager).lockWallet(walletId: walletId))
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))

        XCTAssertThrowsError(try XCTUnwrap(manager).unlockWallet(wallet, mnemonic: mnemonic))
        let secondStamp = try XCTUnwrap(storage.mnemonicKeychainStamp(for: walletId))
        XCTAssertNotEqual(firstStamp, secondStamp)
        XCTAssertThrowsError(try XCTUnwrap(manager).unlockWallet(wallet, mnemonic: mnemonic))
        XCTAssertTrue(storage.holdsMnemonic(for: walletId))
        XCTAssertNotEqual(secondStamp, storage.mnemonicKeychainStamp(for: walletId))

        weak var releasedManager: PlatformWalletManager?
        releasedManager = manager
        manager = nil

        XCTAssertNil(releasedManager)
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    func testShouldHoldTheMnemonicOfAHostHeldCreateUntilShutdown() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }

        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)

        XCTAssertEqual(wallet.walletId, walletId)
        XCTAssertEqual(try storage.retrieveMnemonic(for: walletId), mnemonic)
        XCTAssertNil(try storage.retrievePassphraseUTF8Bytes(for: walletId))
        await manager.shutdown()
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    func testShouldHoldNothingForACreateThatIsNotHostHeld() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }

        _ = try await manager.createWallet(mnemonic: mnemonic, network: .testnet)

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        await manager.shutdown()
    }

    /// Rust checks a handed-over phrase against BIP44 account 0, so a wallet
    /// without it could never be unlocked after a restart.
    func testShouldRefuseAHostHeldCreateWithoutDefaultAccounts() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }

        do {
            _ = try await manager.createWallet(
                mnemonic: mnemonic, network: .testnet, createDefaultAccounts: false, holdMnemonic: true)
            XCTFail("a host-held create without default accounts was accepted")
        } catch PlatformWalletError.invalidParameter {
        }
        // The synchronous overload, which a synchronous closure selects.
        let phrase = mnemonic
        let createSynchronously: () throws -> ManagedPlatformWallet = {
            try manager.createWallet(
                mnemonic: phrase, network: .testnet, createDefaultAccounts: false, holdMnemonic: true)
        }
        XCTAssertThrowsError(try createSynchronously()) { error in
            guard case PlatformWalletError.invalidParameter = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
        }

        XCTAssertNil(manager.wallet(for: walletId), "nothing was created")
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        await manager.shutdown()
    }

    /// A create admitted before `closeManager` that returns once the
    /// shutdown has begun: the wallet is created and returned, and no phrase
    /// is held, during or after the shutdown.
    func testShouldHoldNothingForACreateThatReturnsOnceShutdownBegan() async throws {
        let storage = makeStorage()
        let entered = expectation(description: "native create entered")
        let gate = DispatchSemaphore(value: 0)
        let manager = makeManager(
            storage: storage,
            beforeCreateReturns: {
                entered.fulfill()
                _ = gate.wait(timeout: .now() + 5)
            }
        ) { _, _ in Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS) }
        let mnemonic = mnemonic
        let create = Task {
            try await manager.createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true).walletId
        }
        await fulfillment(of: [entered], timeout: 5)
        // A second admitted operation keeps the drain, and so the sweep, from
        // ending when the create does: what the create held is seen as is.
        let otherEntered = expectation(description: "second admitted operation entered")
        let otherGate = DispatchSemaphore(value: 0)
        let other = Task {
            try await manager.withAdmittedNativeOperation("test hold open") { _ in
                otherEntered.fulfill()
                _ = otherGate.wait(timeout: .now() + 5)
            }
        }
        await fulfillment(of: [otherEntered], timeout: 5)

        let shutdown = await beginShutdown(manager)
        gate.signal()
        let created = try await create.value

        XCTAssertEqual(created, walletId, "the admitted create still returns its wallet")
        XCTAssertNotNil(manager.wallet(for: walletId), "published inside the admission")
        XCTAssertFalse(storage.holdsMnemonic(for: walletId), "held for a manager that is shutting down")
        otherGate.signal()
        try await other.value
        await shutdown.value
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    /// An operation admitted before shutdown reads the phrase only when Rust
    /// asks its resolver; shutdown waits for it, so the phrase must still be
    /// there, and gone once shutdown has finished.
    func testShouldForgetHeldMnemonicsOnlyAfterAdmittedOperationsDrained() async throws {
        let service = "org.dashfoundation.tests.held.\(UUID().uuidString)"
        let storage = makeStorage(service: service)
        let manager = makeManager(storage: storage) { _, _ in
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS)
        }
        _ = try await manager.createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)
        let entered = expectation(description: "admitted operation entered")
        let gate = DispatchSemaphore(value: 0)
        let walletId = walletId
        let operation = Task {
            try await manager.withAdmittedNativeOperation("test resolver read") { _ -> String? in
                entered.fulfill()
                _ = gate.wait(timeout: .now() + 5)
                // What a resolver reads when Rust calls it, after shutdown began.
                return try? WalletStorage(keychainService: service).retrieveMnemonic(for: walletId)
            }
        }
        await fulfillment(of: [entered], timeout: 5)

        let shutdown = await beginShutdown(manager)
        XCTAssertTrue(storage.holdsMnemonic(for: walletId), "forgotten before the drain")
        gate.signal()
        let readDuringShutdown = try await operation.value
        await shutdown.value

        XCTAssertEqual(readDuringShutdown, mnemonic)
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    func testShouldRefuseAnUnlockOnceShutdownBegan() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage, check: Self.checkNotReached)
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: .testnet)
        // Keeps the shutdown in its drain, where it has begun and not swept.
        let entered = expectation(description: "admitted operation entered")
        let gate = DispatchSemaphore(value: 0)
        let operation = Task {
            try await manager.withAdmittedNativeOperation("test hold open") { _ in
                entered.fulfill()
                _ = gate.wait(timeout: .now() + 5)
            }
        }
        await fulfillment(of: [entered], timeout: 5)
        let shutdown = await beginShutdown(manager)

        XCTAssertThrowsError(try manager.unlockWallet(wallet, mnemonic: mnemonic)) { error in
            guard case PlatformWalletError.invalidHandle = error else {
                return XCTFail("expected the shutdown refusal, got \(error)")
            }
        }
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))

        gate.signal()
        try await operation.value
        await shutdown.value
        XCTAssertThrowsError(try manager.unlockWallet(wallet, mnemonic: mnemonic)) { error in
            guard case PlatformWalletError.invalidHandle = error else {
                return XCTFail("expected the shutdown refusal, got \(error)")
            }
        }
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    func testShouldRefuseAnUnlockOfAWalletThisManagerHasNotLoaded() async throws {
        let storage = makeStorage()
        let manager = makeManager(storage: storage, check: Self.checkNotReached)
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: .testnet)
        // What `deleteWallet` leaves: the host's wallet object, unloaded.
        manager.removeAllWalletsForTesting()
        // And a wallet object no manager loaded.
        let stranger = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: otherWalletId)

        for unloaded in [wallet, stranger] {
            XCTAssertThrowsError(try manager.unlockWallet(unloaded, mnemonic: mnemonic)) { error in
                guard case PlatformWalletError.invalidParameter = error else {
                    return XCTFail("expected invalidParameter, got \(error)")
                }
            }
        }

        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        XCTAssertFalse(storage.holdsMnemonic(for: otherWalletId))
        await manager.shutdown()
    }

    /// A removal Rust refuses leaves the wallet loaded: its phrase stays, and
    /// shutdown's sweep, which goes over the loaded wallets, still finds it.
    func testShouldLeaveAFailedRemovalsHeldMnemonicToTheShutdownSweep() async throws {
        let storage = makeStorage()
        let manager = makeManager(
            storage: storage,
            persistenceHandler: PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        ) { _, _ in Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS) }
        manager.walletDeletionKeychain = KeychainManager(
            serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        _ = try await manager.createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)
        manager.nativeRemoveWalletCall = { _, _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, message: nil)
        }

        XCTAssertThrowsError(try manager.deleteWallet(walletId: walletId))

        XCTAssertNotNil(manager.wallet(for: walletId))
        XCTAssertTrue(storage.holdsMnemonic(for: walletId))
        await manager.shutdown()
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
    }

    /// Once Rust has unregistered the wallet its held phrase is gone before
    /// any later step of the deletion can throw, so a deletion that fails
    /// after the removal leaves none for a sweep that no longer sees the
    /// wallet. The later steps may fail here where there is no Keychain;
    /// the outcome checked is the same either way.
    func testShouldForgetTheHeldMnemonicOnceTheRemovalReturned() async throws {
        let storage = makeStorage()
        let manager = makeManager(
            storage: storage,
            persistenceHandler: PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        ) { _, _ in Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS) }
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        manager.walletDeletionKeychain = keychain
        _ = try await manager.createWallet(mnemonic: mnemonic, network: .testnet, holdMnemonic: true)
        var heldDuringRemoval: Bool?
        let walletId = walletId
        manager.nativeRemoveWalletCall = { _, _ in
            heldDuringRemoval = storage.holdsMnemonic(for: walletId)
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        try? manager.deleteWallet(walletId: walletId)

        XCTAssertEqual(heldDuringRemoval, true, "forgotten before Rust removed the wallet")
        XCTAssertNil(manager.wallet(for: walletId))
        XCTAssertFalse(storage.holdsMnemonic(for: walletId))
        await manager.shutdown()
    }

    // MARK: - Derivation helpers

    /// The ECDSA identity authentication key at a fixed slot, as Rust derives
    /// it from what `storage` hands a `MnemonicResolver`.
    private func deriveThroughResolver(
        storage: WalletStorage, walletId: Data
    ) throws -> (publicKey: Data, path: String) {
        let resolver = MnemonicResolver(storage: storage)
        return try withExtendedLifetime(resolver) {
            try Self.derive(resolverHandle: resolver.handle, walletId: walletId)
        }
    }

    nonisolated private static func derive(
        resolverHandle: UnsafeMutablePointer<MnemonicResolverHandle>?, walletId: Data
    ) throws -> (publicKey: Data, path: String) {
        var key = DerivedIdentityKeyFFI()
        defer { dash_sdk_derived_identity_key_free(&key) }
        let result = walletId.withUnsafeBytes { walletBytes -> PlatformWalletFFIResult in
            dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                Network.testnet.ffiValue,
                walletBytes.bindMemory(to: UInt8.self).baseAddress,
                resolverHandle,
                KeyType.ecdsaSecp256k1.rawValue,
                3,
                2,
                nil,
                0,
                &key
            )
        }
        try result.check()
        guard let data = key.public_key_data, let path = key.derivation_path else {
            throw PlatformWalletError.nullPointer("derived key without data")
        }
        return (Data(bytes: data, count: Int(key.public_key_data_len)), String(cString: path))
    }

    /// The compressed public key at `path`, from the FFI that takes the
    /// phrase and the passphrase as arguments: no resolver involved.
    private func derivePublicKeyDirectly(mnemonic: String, path: String, passphrase: String?) throws -> Data {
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
}
