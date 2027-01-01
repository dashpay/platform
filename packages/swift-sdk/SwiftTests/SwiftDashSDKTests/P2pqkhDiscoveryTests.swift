import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// `PlatformWalletManager.discoverP2pqkhAddresses` over the native search, on
/// wallets with a mock SDK: no network. When the search derives, syncs and
/// ends is tested in Rust (`scan_model_tests/discovery.rs`); here it is that
/// Swift hands the values over as they are, that a stop reaches the search,
/// and that the manager's shutdown ends one and waits for it.
@MainActor
final class P2pqkhDiscoveryTests: XCTestCase {
    /// A key type P2PQKH addresses may use that a new wallet derives none of.
    private let otherKeyType = KeyType.mlDsa65EcdsaP384.rawValue

    /// Answers with one mnemonic and counts how often it is asked.
    private final class CountingWalletStorage: WalletStorage, @unchecked Sendable {
        private let mnemonic: String
        private let lock = NSLock()
        private var count = 0

        var requests: Int { lock.withLock { count } }

        init(mnemonic: String) {
            self.mnemonic = mnemonic
            super.init()
        }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            lock.withLock { count += 1 }
            return Data(mnemonic.utf8)
        }

        // The base read would go to the Keychain.
        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? { nil }
    }

    /// Holds the native call back until `release()`, then runs it.
    private final class HeldSearch: @unchecked Sendable {
        private let gate = DispatchSemaphore(value: 0)
        private let lock = NSLock()
        private var count = 0

        var begun: Int { lock.withLock { count } }

        func release() { gate.signal() }

        var call: PlatformWalletManager.DiscoverP2pqkhCall {
            { [self] handle, walletId, keyType, resolver, stop, discovery in
                lock.withLock { count += 1 }
                XCTAssertEqual(gate.wait(timeout: .now() + 10), .success, "never released")
                return platform_wallet_manager_discover_p2pqkh_addresses(
                    handle, walletId, keyType, resolver, stop, discovery)
            }
        }
    }

    private struct Fixture {
        let manager: PlatformWalletManager
        let wallet: ManagedPlatformWallet
        let storage: CountingWalletStorage
        let container: ModelContainer
        let sdk: SDK
    }

    /// A native wallet on a mock network shown to have the address type, so a
    /// search gets as far as its first balance pass, which the mock fails.
    private func makeFixture(stores: Bool = true) async throws -> Fixture {
        let sdk = try SDK(mockVectorsDirectory: nil)
        XCTAssertTrue(dash_sdk_mock_verify_latest_protocol_version(sdk.handle))
        let container = try DashModelContainer.createInMemory()
        let mnemonic = try Mnemonic.generate(wordCount: 12)
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container, storesP2pqkhAddresses: stores)
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: sdk.network)
        return Fixture(
            manager: manager, wallet: wallet, storage: CountingWalletStorage(mnemonic: mnemonic),
            container: container, sdk: sdk)
    }

    private func assertThrows<T: Sendable>(
        _ call: () async throws -> T,
        _ expected: (PlatformWalletError) -> Bool,
        line: UInt = #line
    ) async {
        do {
            _ = try await call()
            XCTFail("expected an error", line: line)
        } catch let error as PlatformWalletError {
            XCTAssertTrue(expected(error), "\(error)", line: line)
        } catch {
            XCTFail("expected a PlatformWalletError, got \(error)", line: line)
        }
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async {
        let deadline = Date().addingTimeInterval(5)
        while !condition(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(condition(), "\(what) did not happen")
    }

    // MARK: - Values

    func testShouldReadOnlyCompleteAsComplete() {
        let ends: [(UInt32, P2pqkhDiscoveryEnd)] = [
            (0, .notEnded), (1, .complete), (2, .networkWithoutAddressType), (3, .unresolved),
            (4, .passLimit), (5, .stopped), (6, .syncClosed),
            // Ends this SDK does not know.
            (7, .notEnded), (255, .notEnded), (.max, .notEnded),
        ]
        XCTAssertEqual(Set(ends.map(\.1)), Set(P2pqkhDiscoveryEnd.allCases))
        for (raw, end) in ends {
            for shows in [true, false] {
                let discovery = P2pqkhDiscovery(
                    ffi: P2pqkhDiscoveryFFI(
                        derived: 40, passes: 3, end: P2pqkhDiscoveryEndFFI(rawValue: raw),
                        shows_every_credit: shows))
                // Rust's answer, except beside an end this SDK cannot read.
                XCTAssertEqual(
                    discovery,
                    P2pqkhDiscovery(
                        end: end, derived: 40, passes: 3,
                        showsEveryCredit: shows && end != .notEnded),
                    "\(raw)")
                XCTAssertEqual(discovery.isComplete, raw == 1, "\(raw)")
            }
        }
        // A struct the call did not fill in.
        let unfilled = P2pqkhDiscovery(ffi: P2pqkhDiscoveryFFI())
        XCTAssertFalse(unfilled.isComplete)
        XCTAssertFalse(unfilled.showsEveryCredit)
    }

    func testShouldFreeTheStopWithItsOwner() {
        var stop: P2pqkhDiscoveryStop? = P2pqkhDiscoveryStop()
        let handle = stop!.handle
        XCTAssertNotEqual(handle, NULL_HANDLE)
        XCTAssertNotEqual(P2pqkhDiscoveryStop().handle, handle)
        stop?.stop()
        stop?.stop()
        XCTAssertNoThrow(try platform_wallet_p2pqkh_discovery_stop(handle).check())
        stop = nil
        XCTAssertThrowsError(try platform_wallet_p2pqkh_discovery_stop(handle).check()) {
            guard case .notFound = $0 as? PlatformWalletError else { return XCTFail("\($0)") }
        }
    }

    // MARK: - The search

    func testShouldHandTheCallItsArgumentsAndReturnWhatItReports() async throws {
        let fixture = try await makeFixture()
        let walletId = fixture.wallet.walletId
        let stop = P2pqkhDiscoveryStop()
        let stopHandle = stop.handle
        fixture.manager.nativeDiscoverP2pqkhCall = { _, id, keyType, resolver, stop, discovery in
            XCTAssertEqual(id.map { Data(bytes: $0, count: 32) }, walletId)
            XCTAssertEqual(keyType, ManagedPlatformAddressWallet.defaultP2pqkhKeyType)
            XCTAssertNotNil(resolver)
            XCTAssertEqual(stop, stopHandle)
            discovery?.pointee = P2pqkhDiscoveryFFI(
                derived: 20, passes: 2, end: P2PQKH_DISCOVERY_END_FFI_COMPLETE,
                shows_every_credit: true)
            return PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        let found = try await fixture.manager.discoverP2pqkhAddresses(
            walletId: walletId, storage: fixture.storage, stop: stop)
        XCTAssertEqual(found, P2pqkhDiscovery(
            end: .complete, derived: 20, passes: 2, showsEveryCredit: true))
        await fixture.manager.shutdown()
    }

    /// The wallet holds the addresses of the default key type, so the native
    /// search reads the mnemonic only to look at the other key types, in a
    /// balance pass the mock cannot answer. The next search has the addresses
    /// to look at and reads none.
    func testShouldReadTheMnemonicOnceToLookAtTheOtherKeyTypes() async throws {
        let fixture = try await makeFixture()
        let addresses = try fixture.wallet.platformAddressWallet()
        let held = try addresses.p2pqkhAddresses()
        XCTAssertFalse(held.isEmpty)
        for _ in 0..<2 {
            await assertThrows(
                {
                    try await fixture.manager.discoverP2pqkhAddresses(
                        walletId: fixture.wallet.walletId, storage: fixture.storage)
                }, { _ in true })
            XCTAssertEqual(fixture.storage.requests, 1)
        }
        XCTAssertEqual(try addresses.p2pqkhAddresses(), held)
        XCTAssertFalse(fixture.manager.hasAdmittedNativeOp)
        await fixture.manager.shutdown()
    }

    /// A search that failed after it derived keeps the addresses, also over a
    /// restart: the next one derives no other. It reads the mnemonic again, as
    /// no balance pass has answered its look at the third key type.
    func testShouldGoOnAfterARestartFromWhatAFailedSearchDerived() async throws {
        let fixture = try await makeFixture()
        let walletId = fixture.wallet.walletId
        let keyType = otherKeyType
        let search: (PlatformWalletManager) async throws -> P2pqkhDiscovery = {
            try await $0.discoverP2pqkhAddresses(
                walletId: walletId, keyType: keyType, storage: fixture.storage)
        }
        await assertThrows({ try await search(fixture.manager) }, { _ in true })
        XCTAssertEqual(fixture.storage.requests, 1)
        let derived = try fixture.wallet.platformAddressWallet().p2pqkhAddresses()
        XCTAssertTrue(derived.contains { $0.keyType == keyType })
        await fixture.manager.shutdown()

        let second = PlatformWalletManager()
        try second.configure(
            sdk: fixture.sdk, modelContainer: fixture.container, storesP2pqkhAddresses: true)
        let loaded: [ManagedPlatformWallet] = try await second.loadFromPersistor()
        let restored = try XCTUnwrap(loaded.first).platformAddressWallet().p2pqkhAddresses()
        XCTAssertEqual(Set(restored.map(\.address)), Set(derived.map(\.address)))
        await assertThrows({ try await search(second) }, { _ in true })
        XCTAssertEqual(fixture.storage.requests, 2)
        let after = try XCTUnwrap(loaded.first).platformAddressWallet().p2pqkhAddresses()
        XCTAssertEqual(
            Set(after.map(\.address)), Set(derived.map(\.address)), "nothing was left to derive")
        await second.shutdown()
    }

    func testShouldRefuseAWalletItCannotSearch() async throws {
        let fixture = try await makeFixture()
        let manager = fixture.manager
        await assertThrows(
            {
                try await manager.discoverP2pqkhAddresses(
                    walletId: Data(repeating: 9, count: 32), storage: fixture.storage)
            },
            {
                if case .notFound = $0 { return true }
                return $0.errorDescription?.localizedCaseInsensitiveContains("not found") == true
            })
        await assertThrows(
            {
                try await manager.discoverP2pqkhAddresses(
                    walletId: Data(repeating: 9, count: 31), storage: fixture.storage)
            },
            {
                if case .invalidParameter = $0 { return true }
                return false
            })
        await manager.shutdown()

        let plain = try await makeFixture(stores: false)
        await assertThrows(
            {
                try await plain.manager.discoverP2pqkhAddresses(
                    walletId: plain.wallet.walletId, storage: plain.storage)
            },
            {
                if case .p2pqkhAddressStorageUnsupported = $0 { return true }
                return false
            })
        await plain.manager.shutdown()
        XCTAssertEqual(fixture.storage.requests + plain.storage.requests, 0)

        await assertThrows(
            {
                try await PlatformWalletManager().discoverP2pqkhAddresses(
                    walletId: Data(repeating: 9, count: 32), storage: fixture.storage)
            },
            {
                if case .invalidHandle = $0 { return true }
                return false
            })
    }

    // MARK: - Stopping

    func testShouldEndASearchStoppedBeforeItBegan() async throws {
        let fixture = try await makeFixture()
        let stop = P2pqkhDiscoveryStop()
        stop.stop()
        let found = try await fixture.manager.discoverP2pqkhAddresses(
            walletId: fixture.wallet.walletId, keyType: otherKeyType, storage: fixture.storage,
            stop: stop)
        XCTAssertEqual(found, P2pqkhDiscovery(
            end: .stopped, derived: 0, passes: 0, showsEveryCredit: false))
        XCTAssertEqual(fixture.storage.requests, 0)
        await fixture.manager.shutdown()
    }

    func testShouldEndTheSearchWhenItsTaskIsCancelled() async throws {
        let fixture = try await makeFixture()
        let held = HeldSearch()
        fixture.manager.nativeDiscoverP2pqkhCall = held.call
        let keyType = otherKeyType
        let search = Task {
            try await fixture.manager.discoverP2pqkhAddresses(
                walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
        }
        await waitUntil("the search") { held.begun == 1 }
        search.cancel()
        // The cancelled call still waits for the native one.
        XCTAssertTrue(fixture.manager.hasAdmittedNativeOp)
        held.release()
        let found = try await search.value
        XCTAssertEqual(found.end, .stopped)
        XCTAssertEqual(fixture.storage.requests, 0)
        await fixture.manager.shutdown()
    }

    func testShouldEndTheSearchAndWaitForItOnShutdown() async throws {
        let fixture = try await makeFixture()
        let manager = fixture.manager
        let held = HeldSearch()
        manager.nativeDiscoverP2pqkhCall = held.call
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let keyType = otherKeyType
        let search = Task {
            try await manager.discoverP2pqkhAddresses(
                walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
        }
        await waitUntil("the search") { held.begun == 1 }
        XCTAssertEqual(admitted, ["discoverP2pqkhAddresses"])
        XCTAssertThrowsError(try manager.deleteWallet(walletId: fixture.wallet.walletId))

        var isShutDown = false
        let shutdown = Task {
            await manager.shutdown()
            isShutDown = true
        }
        await waitUntil("the shutdown") { manager.shutdownRequested }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertFalse(isShutDown, "shutdown must wait for the search")
        held.release()
        let found = try await search.value
        XCTAssertEqual(found.end, .stopped)
        await shutdown.value
        XCTAssertTrue(manager.runningP2pqkhDiscoveryStops.isEmpty)

        await assertThrows(
            {
                try await manager.discoverP2pqkhAddresses(
                    walletId: fixture.wallet.walletId, storage: fixture.storage)
            },
            {
                guard case .invalidHandle(let message, _) = $0 else { return false }
                return message.contains("shutdown is in progress; discoverP2pqkhAddresses rejected")
            })
    }

    /// A search that was called but waits for its thread is not in Rust yet,
    /// so the reset there cannot see it. It must write nothing after the
    /// reset all the same.
    func testShouldEndASearchThatHadNotReachedRustWhenTheSyncStateWasReset() async throws {
        let fixture = try await makeFixture()
        let manager = fixture.manager
        let held = HeldSearch()
        manager.nativeDiscoverP2pqkhCall = held.call
        let keyType = otherKeyType
        let search = Task {
            try await manager.discoverP2pqkhAddresses(
                walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
        }
        await waitUntil("the search") { held.begun == 1 }

        try await manager.resetPlatformAddressSyncState()
        held.release()
        let found = try await search.value
        XCTAssertEqual(found, P2pqkhDiscovery(
            end: .stopped, derived: 0, passes: 0, showsEveryCredit: false))
        XCTAssertEqual(fixture.storage.requests, 0)
        XCTAssertFalse(
            try fixture.wallet.platformAddressWallet().p2pqkhAddresses().contains { $0.keyType == keyType },
            "nothing was derived after the reset")

        // One called while a reset runs ends as well, and one after it runs.
        XCTAssertEqual(manager.platformAddressResetsUnderWay, 0)
        manager.nativeDiscoverP2pqkhCall = platform_wallet_manager_discover_p2pqkh_addresses
        manager.platformAddressResetsUnderWay = 1
        let meanwhile = try await manager.discoverP2pqkhAddresses(
            walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
        XCTAssertEqual(meanwhile.end, .stopped)
        manager.platformAddressResetsUnderWay = 0
        await assertThrows(
            {
                try await manager.discoverP2pqkhAddresses(
                    walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
            }, { _ in true })
        XCTAssertEqual(fixture.storage.requests, 1, "it got as far as deriving")
        await manager.shutdown()
    }

    /// A locked wallet must not leave a search behind that holds its seed.
    func testShouldEndTheSearchesOfAWalletThatIsLocked() async throws {
        let fixture = try await makeFixture()
        let manager = fixture.manager
        let held = HeldSearch()
        manager.nativeDiscoverP2pqkhCall = held.call
        let keyType = otherKeyType
        let search = Task {
            try await manager.discoverP2pqkhAddresses(
                walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
        }
        await waitUntil("the search") { held.begun == 1 }
        manager.lockWallet(walletId: fixture.wallet.walletId)
        held.release()
        let found = try await search.value
        XCTAssertEqual(found.end, .stopped)
        XCTAssertEqual(fixture.storage.requests, 0)

        // Another wallet's lock is not this one's.
        let other = Task {
            try await manager.discoverP2pqkhAddresses(
                walletId: fixture.wallet.walletId, keyType: keyType, storage: fixture.storage)
        }
        await waitUntil("the second search") { held.begun == 2 }
        manager.lockWallet(walletId: Data(repeating: 9, count: 32))
        held.release()
        await assertThrows({ try await other.value }, { _ in true })
        XCTAssertEqual(fixture.storage.requests, 1, "it got as far as deriving")
        await manager.shutdown()
    }
}
