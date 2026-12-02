import Security
import XCTest

@testable import SwiftDashSDK

/// The presence-flag lifecycle of `WalletStorage` — `storeMnemonic`,
/// `deleteMnemonic` and `walletPresence()` — run against an in-memory
/// keychain and flag instead of the real ones (the same reason
/// `IdentityResolverSignIntegrationTests` uses an in-memory storage: a
/// CI runner's keychain session is an environment, not what is under
/// test). The fake models the *outcome* of each step on a device in a
/// given state — inventory unreadable, readable-empty, readable-with-ids —
/// and records the order of the steps, so the invariant *flag ⇒ a
/// mnemonic is stored* can be checked at every interruption point and
/// across an interleaving between two storage instances.
final class WalletPresenceTests: XCTestCase {
    /// One keychain and flag shared by every `FakeStorage` in a test, the
    /// way the real ones are shared by every `WalletStorage()` in the
    /// process.
    private final class FakeKeychain: @unchecked Sendable {
        private let lock = NSLock()
        private var mnemonics: Set<Data> = []
        private var flagValue = false
        private var log: [String] = []

        /// `nil` means readable; a status means every inventory read
        /// throws `keychainError(status)`, as on a locked device.
        var inventoryFailure: OSStatus?
        var mnemonicAddFailure: OSStatus?
        var mnemonicDeleteFailure: OSStatus?

        func seed(mnemonics: [Data] = [], flag: Bool = false) {
            lock.withLock {
                self.mnemonics = Set(mnemonics)
                flagValue = flag
            }
        }

        var mnemonicIds: Set<Data> { lock.withLock { mnemonics } }
        var flag: Bool { lock.withLock { flagValue } }
        var steps: [String] { lock.withLock { log } }

        private static func tag(_ id: Data) -> String {
            String(format: "%02x", id.first ?? 0)
        }

        func listMnemonics() throws -> [Data] {
            try lock.withLock {
                log.append("inventory")
                if let status = inventoryFailure { throw WalletStorageError.keychainError(status) }
                return Array(mnemonics)
            }
        }

        func addMnemonic(_ id: Data) throws {
            try lock.withLock {
                log.append("addMnemonic:\(Self.tag(id))")
                if let status = mnemonicAddFailure { throw WalletStorageError.keychainError(status) }
                mnemonics.insert(id)
            }
        }

        func deleteMnemonic(_ id: Data) throws {
            try lock.withLock {
                log.append("deleteMnemonic:\(Self.tag(id))")
                if let status = mnemonicDeleteFailure { throw WalletStorageError.keychainError(status) }
                mnemonics.remove(id)
            }
        }

        func readFlag() -> Bool {
            lock.withLock {
                log.append("flag?")
                return flagValue
            }
        }

        func writeFlag(_ value: Bool) {
            lock.withLock {
                log.append(value ? "flag:on" : "flag:off")
                flagValue = value
            }
        }
    }

    /// `WalletStorage` whose keychain and flag steps go to a `FakeKeychain`.
    /// Only the item-level primitives are overridden; the lifecycle logic
    /// under test is the real one.
    private class FakeStorage: WalletStorage, @unchecked Sendable {
        let keychain: FakeKeychain

        init(_ keychain: FakeKeychain) {
            self.keychain = keychain
            super.init()
        }

        override func listWalletIdsWithMnemonic() throws -> [Data] { try keychain.listMnemonics() }
        override func addMnemonicItem(_ data: Data, for walletId: Data) throws {
            try keychain.addMnemonic(walletId)
        }
        override func deleteMnemonicItem(for walletId: Data) throws { try keychain.deleteMnemonic(walletId) }
        override func readPresenceFlag() -> Bool { keychain.readFlag() }
        override func writePresenceFlag(_ present: Bool) { keychain.writeFlag(present) }
    }

    private let walletA = Data(repeating: 0xA1, count: 32)
    private let walletB = Data(repeating: 0xB2, count: 32)
    private let locked: OSStatus = errSecInteractionNotAllowed

    // MARK: - Classification

    func testFlaggedWalletIsPresentWhileTheInventoryIsUnreadable() {
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA], flag: true)
        keychain.inventoryFailure = locked

        XCTAssertEqual(FakeStorage(keychain).walletPresence(), .present)
        XCTAssertEqual(keychain.steps, ["inventory", "flag?"], "no writes while locked")
    }

    func testMissingFlagWithUnreadableInventoryIsUnknownNotAbsent() {
        // A locked device holding a wallet stored before the flag existed,
        // or before the first unlock, when `UserDefaults` reads empty.
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA])
        keychain.inventoryFailure = locked

        XCTAssertEqual(FakeStorage(keychain).walletPresence(), .unknown(locked))
        XCTAssertFalse(keychain.flag)
        XCTAssertEqual(keychain.steps, ["inventory", "flag?"], "no writes while locked")
    }

    func testReadableEmptyInventoryIsAbsentAndClearsAStaleFlag() {
        let keychain = FakeKeychain()
        keychain.seed(flag: true)

        XCTAssertEqual(FakeStorage(keychain).walletPresence(), .absent)
        XCTAssertFalse(keychain.flag)
    }

    func testUnflaggedWalletIsBackfilledFromTheInventory() {
        // A wallet stored before the flag existed, or a reinstall: the
        // keychain survived, `UserDefaults` did not.
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA, walletB])

        XCTAssertEqual(FakeStorage(keychain).walletPresence(), .present)
        XCTAssertTrue(keychain.flag)
    }

    // MARK: - Ordering inside storeMnemonic / deleteMnemonic

    func testStoreSetsTheFlagOnlyAfterTheMnemonic() throws {
        let keychain = FakeKeychain()

        try FakeStorage(keychain).storeMnemonic("abandon", for: walletA)

        XCTAssertEqual(
            keychain.steps,
            ["flag:off", "deleteMnemonic:a1", "addMnemonic:a1", "flag:on"]
        )
        XCTAssertEqual(keychain.mnemonicIds, [walletA])
        XCTAssertTrue(keychain.flag)
    }

    func testFailedMnemonicWriteLeavesNoFlag() {
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA], flag: true)
        keychain.mnemonicAddFailure = errSecWrPerm

        // A rewrite whose add fails: the old mnemonic is gone, so the flag
        // must not survive the gap between delete and add.
        XCTAssertThrowsError(try FakeStorage(keychain).storeMnemonic("abandon", for: walletA))
        XCTAssertTrue(keychain.mnemonicIds.isEmpty)
        XCTAssertFalse(keychain.flag)
        XCTAssertFalse(keychain.steps.contains("flag:on"))
    }

    func testDeletingTheLastWalletClearsTheFlag() throws {
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA], flag: true)

        try FakeStorage(keychain).deleteMnemonic(for: walletA)

        XCTAssertEqual(keychain.steps, ["flag:off", "deleteMnemonic:a1", "inventory"])
        XCTAssertTrue(keychain.mnemonicIds.isEmpty)
        XCTAssertFalse(keychain.flag)
    }

    func testDeletingOneOfTwoWalletsKeepsTheFlag() throws {
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA, walletB], flag: true)

        try FakeStorage(keychain).deleteMnemonic(for: walletA)

        XCTAssertEqual(keychain.mnemonicIds, [walletB])
        XCTAssertTrue(keychain.flag)
    }

    func testFailedMnemonicDeleteLeavesAnUnflaggedMnemonicNotAPhantom() {
        // The flag is already off, the mnemonic is still there. A locked
        // read then says unknown rather than present-for-a-wallet-that-is-
        // gone, and an unlocked read re-flags the surviving mnemonic.
        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA], flag: true)
        keychain.mnemonicDeleteFailure = errSecWrPerm

        XCTAssertThrowsError(try FakeStorage(keychain).deleteMnemonic(for: walletA))
        XCTAssertEqual(keychain.mnemonicIds, [walletA])
        XCTAssertFalse(keychain.flag, "the safe direction of drift")

        keychain.inventoryFailure = locked
        XCTAssertEqual(FakeStorage(keychain).walletPresence(), .unknown(locked))

        keychain.inventoryFailure = nil
        XCTAssertEqual(FakeStorage(keychain).walletPresence(), .present)
        XCTAssertTrue(keychain.flag, "and the next unlocked read repairs it")
    }

    // MARK: - Interleaving across storage instances

    func testPresenceReadCannotSetTheFlagDuringADeletion() throws {
        // `deleteMnemonic` on one instance is paused at its first step
        // (clearing the flag); `walletPresence()` on a second instance
        // (the inventory still lists the wallet) must wait for the deletion
        // instead of setting a flag the deletion would then leave behind.
        final class PausingStorage: FakeStorage, @unchecked Sendable {
            let entered = DispatchSemaphore(value: 0)
            let release = DispatchSemaphore(value: 0)
            override func writePresenceFlag(_ present: Bool) {
                if !present {
                    entered.signal()
                    release.wait()
                }
                super.writePresenceFlag(present)
            }
        }

        let keychain = FakeKeychain()
        keychain.seed(mnemonics: [walletA], flag: true)
        let deleting = PausingStorage(keychain)
        let reading = FakeStorage(keychain)

        let walletA = walletA
        let deleteDone = expectation(description: "delete finished")
        Thread.detachNewThread {
            try? deleting.deleteMnemonic(for: walletA)
            deleteDone.fulfill()
        }
        XCTAssertEqual(deleting.entered.wait(timeout: .now() + 5), .success)

        let presenceDone = expectation(description: "presence finished")
        let verdict = LockedBox<WalletStorage.WalletPresence?>(nil)
        Thread.detachNewThread {
            verdict.value = reading.walletPresence()
            presenceDone.fulfill()
        }
        // The read is blocked behind the paused deletion: it has not
        // touched the keychain yet.
        Thread.sleep(forTimeInterval: 0.2)
        XCTAssertNil(verdict.value)
        XCTAssertFalse(keychain.steps.contains("inventory"))

        deleting.release.signal()
        wait(for: [deleteDone, presenceDone], timeout: 5)

        XCTAssertEqual(verdict.value, .absent)
        XCTAssertTrue(keychain.mnemonicIds.isEmpty)
        XCTAssertFalse(keychain.flag, "no flag survives the deletion")
    }

    private final class LockedBox<T>: @unchecked Sendable {
        private let lock = NSLock()
        private var stored: T
        init(_ value: T) { stored = value }
        var value: T {
            get { lock.withLock { stored } }
            set { lock.withLock { stored = newValue } }
        }
    }

    // MARK: - The real flag

    func testFlagRoundTripsThroughUserDefaults() {
        let key = WalletStorage.presenceDefaultsKey
        let saved = UserDefaults.standard.object(forKey: key)
        defer { UserDefaults.standard.set(saved, forKey: key) }

        let storage = WalletStorage()
        storage.writePresenceFlag(true)
        XCTAssertTrue(storage.readPresenceFlag())
        storage.writePresenceFlag(false)
        XCTAssertFalse(storage.readPresenceFlag())
        XCTAssertNil(UserDefaults.standard.object(forKey: key), "cleared, not stored as false")
    }

    func testFlagKeyFollowsTheKeychainService() {
        XCTAssertEqual(
            WalletStorage.presenceDefaultsKey,
            "\(WalletStorage.keychainService).walletPresent"
        )
    }
}
