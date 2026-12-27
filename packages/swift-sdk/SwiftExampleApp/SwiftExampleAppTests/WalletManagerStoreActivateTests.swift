import Combine
import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Pins how `WalletManagerStore.activate` replaces a cached manager that was
/// configured against an SDK the app has since rebuilt:
///
/// - the replaced manager's native teardown finishes before its replacement
///   becomes the active manager. Its sync workers keep writing the network's
///   persisted wallets until that teardown ends, and dropping the manager only
///   schedules the teardown for whenever its last reference goes, so two
///   managers would run against the same wallets;
/// - the replaced manager is shut down before its replacement is configured,
///   because both keep the network's pending operations in the same model
///   container. When the replacement then fails to configure, a manager is
///   put back on the SDK the app keeps, which has had no SPV quorum source
///   since the shutdown. Only when that fails too is the network left with
///   no cached manager, which is thrown and published in
///   `activationFailures`, and the next activation builds one;
/// - an activation for a network whose previous activation is still waiting
///   for the replaced manager's shutdown is refused before it configures
///   anything. Both would otherwise replace the same cached manager, and the
///   later one would publish over the earlier one without shutting it down.
///   The store refuses it itself: `AppState.rebuildSdk` serializes SDK
///   rebuilds (`AppStateSdkRebuildTests`), not every caller of `activate`.
///
/// Real regtest SDKs and native managers: building either needs no network,
/// and nothing here starts a sync.
@MainActor
final class WalletManagerStoreActivateTests: XCTestCase {

    private final class EventLog: @unchecked Sendable {
        private let lock = NSLock()
        private var entries: [String] = []
        func append(_ event: String) { lock.withLock { entries.append(event) } }
        var events: [String] { lock.withLock { entries } }
    }

    func testShouldFinishShuttingDownTheReplacedManagerBeforeItsReplacementTakesOver() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))
        let replaced = store.activeManager
        XCTAssertTrue(replaced.isConfigured)

        // Record when the replaced manager's native destroy returns, and when
        // the store swaps its active manager.
        let log = EventLog()
        let calls = replaced.nativeTeardownCalls
        replaced.nativeTeardownCalls = PlatformWalletNativeTeardownCalls(
            spvStop: calls.spvStop,
            platformAddressSyncStop: calls.platformAddressSyncStop,
            shieldedSyncStop: calls.shieldedSyncStop,
            dashPaySyncStop: calls.dashPaySyncStop,
            dpnsSyncStop: calls.dpnsSyncStop,
            destroy: { handle in
                let result = calls.destroy(handle)
                log.append("destroy")
                return result
            },
            spvStart: calls.spvStart)
        let swaps = store.$activeManager.dropFirst().sink { _ in log.append("swap") }
        defer { swaps.cancel() }

        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))

        XCTAssertNotIdentical(store.activeManager, replaced)
        XCTAssertIdentical(store.manager(for: .regtest), store.activeManager)
        XCTAssertFalse(replaced.isConfigured)
        XCTAssertEqual(
            log.events, ["destroy", "swap"],
            "the replaced manager must be torn down before its replacement becomes active"
        )
        await store.activeManager.shutdown()
    }

    func testShouldPutAManagerBackOnTheKeptSdkWhenTheReplacementFails() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        let kept = try SDK(network: .regtest, contextProvider: .spv)
        try await store.activate(network: .regtest, sdk: kept)
        let replaced = store.activeManager

        // Only one manager can hold an SDK's SPV quorum source slot, so a
        // rebuilt SDK whose slot is already held makes the replacement's
        // `configure` throw.
        let rebuilt = try SDK(network: .regtest, contextProvider: .spv)
        let slotHolder = try PlatformWalletManager(sdk: rebuilt)
        do {
            try await store.activate(network: .regtest, sdk: rebuilt)
            XCTFail("a second manager on one SDK must fail to configure")
        } catch {
            XCTAssertTrue(
                error.localizedDescription.contains("already serves this SDK's quorum keys"),
                error.localizedDescription)
        }

        // The replaced manager was shut down first, because it used this
        // network's pending operations. A manager is back on the SDK the
        // app keeps and is the active one; nothing is reported as lost.
        XCTAssertFalse(replaced.isConfigured)
        XCTAssertNotIdentical(store.activeManager, replaced)
        XCTAssertTrue(store.activeManager.isConfigured)
        XCTAssertIdentical(store.manager(for: .regtest), store.activeManager)
        XCTAssertNil(store.activationFailures[.regtest])
        // The app is told to bind its wallet-scoped services again: the
        // caller only got an error, and the wallet IDs did not change.
        XCTAssertEqual(store.restoredManagerTick, 1)
        // It serves the kept SDK's SPV quorum source again: in strict SPV
        // mode that SDK could verify nothing while the slot stood empty.
        XCTAssertThrowsError(try PlatformWalletManager(sdk: kept)) { error in
            XCTAssertTrue(
                error.localizedDescription.contains("already serves this SDK's quorum keys"),
                error.localizedDescription)
        }

        // Once the rebuilt SDK's slot is free, the move to it succeeds.
        await slotHolder.shutdown()
        let restored = store.activeManager
        try await store.activate(network: .regtest, sdk: rebuilt)
        XCTAssertNotIdentical(store.activeManager, restored)
        XCTAssertTrue(store.activeManager.isConfigured)
        await store.activeManager.shutdown()
    }

    /// Fail every `configure` of `store` from now on.
    private func failEveryConfigure(of store: WalletManagerStore) {
        store.configureManager = { _, _, _ in
            throw PlatformWalletError.invalidParameter("configure refused by the test")
        }
    }

    /// When the manager meant for the kept SDK cannot be configured either,
    /// the network has no manager: that is thrown and published, not
    /// hidden, and the next activation builds one.
    func testShouldReportALostManagerWhenTheKeptSdkCannotBeServedEither() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))
        let replaced = store.activeManager
        let configure = store.configureManager
        failEveryConfigure(of: store)

        let rebuilt = try SDK(network: .regtest, contextProvider: .spv)
        do {
            try await store.activate(network: .regtest, sdk: rebuilt)
            XCTFail("both configures were made to fail")
        } catch let error as WalletManagerStore.ManagerLost {
            XCTAssertNotNil(error.restore)
            XCTAssertTrue(
                error.localizedDescription.contains("has no working wallet manager"),
                error.localizedDescription)
        } catch {
            XCTFail("expected ManagerLost, got \(error)")
        }
        XCTAssertFalse(replaced.isConfigured)
        XCTAssertNil(store.manager(for: .regtest))
        XCTAssertEqual(
            store.activationFailures[.regtest]?.contains("has no working wallet manager"), true)

        // The next activation builds a manager and clears the report.
        store.configureManager = configure
        try await store.activate(network: .regtest, sdk: rebuilt)
        XCTAssertTrue(store.activeManager.isConfigured)
        XCTAssertNil(store.activationFailures[.regtest])
        await store.activeManager.shutdown()
    }

    /// A manager built in the background after the active one was lost does
    /// not take the active place and does not clear the report: it runs on
    /// an SDK of its own, and the SDK the app publishes still has no SPV
    /// quorum source. An activation that asks to be active mends both.
    func testShouldKeepReportingALostActiveManagerPastABackgroundManager() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))
        let replaced = store.activeManager
        let configure = store.configureManager
        failEveryConfigure(of: store)
        let rebuilt = try SDK(network: .regtest, contextProvider: .spv)
        do {
            try await store.activate(network: .regtest, sdk: rebuilt)
            XCTFail("both configures were made to fail")
        } catch {}
        store.configureManager = configure

        let background = try SDK(network: .regtest, contextProvider: .spv)
        try await store.activate(network: .regtest, sdk: background, makeActive: false)

        XCTAssertIdentical(store.activeManager, replaced)
        XCTAssertNotNil(store.manager(for: .regtest))
        XCTAssertEqual(
            store.activationFailures[.regtest]?.contains("has no working wallet manager"), true)

        try await store.activate(network: .regtest, sdk: rebuilt)

        XCTAssertNotIdentical(store.activeManager, replaced)
        XCTAssertTrue(store.activeManager.isConfigured)
        XCTAssertNil(store.activationFailures[.regtest])
        await store.activeManager.shutdown()
    }

    /// Another network activated while the replaced manager's shutdown was
    /// awaited keeps the active place: the failed replacement is owed
    /// nothing, and a later background manager for it does not take over.
    func testShouldLeaveTheActivePlaceToANetworkActivatedDuringAFailedReplacement() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))
        let replaced = store.activeManager

        // Hold the replaced manager's shutdown open at its first native step.
        let gate = DispatchSemaphore(value: 0)
        let log = EventLog()
        let calls = replaced.nativeTeardownCalls
        replaced.nativeTeardownCalls = PlatformWalletNativeTeardownCalls(
            spvStop: calls.spvStop,
            platformAddressSyncStop: calls.platformAddressSyncStop,
            shieldedSyncStop: { handle in
                log.append("shutdown_held")
                _ = gate.wait(timeout: .now() + 10)
                return calls.shieldedSyncStop(handle)
            },
            dashPaySyncStop: calls.dashPaySyncStop,
            dpnsSyncStop: calls.dpnsSyncStop,
            destroy: calls.destroy,
            spvStart: calls.spvStart)

        // The replacement will fail to configure: its SDK's slot is held.
        // Nobody asks for it to be active; it would be only because it
        // replaces the active manager.
        let rebuilt = try SDK(network: .regtest, contextProvider: .spv)
        let slotHolder = try PlatformWalletManager(sdk: rebuilt)
        let replacement = Task {
            try await store.activate(network: .regtest, sdk: rebuilt, makeActive: false)
        }
        let deadline = ContinuousClock.now + .seconds(5)
        while !log.events.contains("shutdown_held") {
            guard ContinuousClock.now < deadline else {
                gate.signal()
                return XCTFail("the replacement never reached the replaced manager's shutdown")
            }
            try await Task.sleep(for: .milliseconds(5))
        }

        // Meanwhile the user switches to another network.
        try await store.activate(
            network: .testnet, sdk: try SDK(network: .testnet, contextProvider: .spv))
        let other = store.activeManager
        XCTAssertNotIdentical(other, replaced)

        gate.signal()
        do {
            try await replacement.value
            XCTFail("a second manager on one SDK must fail to configure")
        } catch {}
        XCTAssertIdentical(store.activeManager, other)

        await slotHolder.shutdown()
        try await store.activate(network: .regtest, sdk: rebuilt, makeActive: false)

        XCTAssertIdentical(store.activeManager, other)
        XCTAssertNotIdentical(store.manager(for: .regtest), other)
        await store.manager(for: .regtest)?.shutdown()
        await other.shutdown()
    }

    /// A switch to another network that fails to configure leaves the
    /// active manager working, so a manager built for that network later in
    /// the background does not take the active place.
    func testShouldKeepTheActiveManagerAfterAFailedSwitchAndABackgroundRetry() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))
        let active = store.activeManager

        let other = try SDK(network: .testnet, contextProvider: .spv)
        let slotHolder = try PlatformWalletManager(sdk: other)
        do {
            try await store.activate(network: .testnet, sdk: other)
            XCTFail("a second manager on one SDK must fail to configure")
        } catch {}
        XCTAssertIdentical(store.activeManager, active)
        XCTAssertTrue(active.isConfigured)
        await slotHolder.shutdown()

        try await store.activate(network: .testnet, sdk: other, makeActive: false)

        XCTAssertIdentical(store.activeManager, active)
        XCTAssertNotNil(store.manager(for: .testnet))
        await store.manager(for: .testnet)?.shutdown()
        await active.shutdown()
    }

    /// The store has the manager keep pending operations in its model
    /// container, where a restart finds them.
    func testShouldKeepPendingOperationsInTheModelContainer() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))

        XCTAssertEqual(try store.activeManager.pendingOperationStoreStatus(), .modelContainer)
        // Read through Rust from the container: a wallet with none has none.
        XCTAssertEqual(
            try store.activeManager.pendingOperations(walletId: Data(repeating: 1, count: 32)), [])
        await store.activeManager.shutdown()
    }

    func testShouldRefuseASecondActivationWhileTheFirstAwaitsTheReplacedManagersShutdown() async throws {
        let store = WalletManagerStore(
            modelContainer: try DashModelContainer.createInMemory(), makeSdk: strictSpvSdk)
        try await store.activate(
            network: .regtest, sdk: try SDK(network: .regtest, contextProvider: .spv))
        let replaced = store.activeManager

        // Hold the replaced manager's shutdown open at its first native step.
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal() }
        let log = EventLog()
        let calls = replaced.nativeTeardownCalls
        replaced.nativeTeardownCalls = PlatformWalletNativeTeardownCalls(
            spvStop: calls.spvStop,
            platformAddressSyncStop: calls.platformAddressSyncStop,
            shieldedSyncStop: { handle in
                log.append("shutdown_held")
                _ = gate.wait(timeout: .now() + 10)
                return calls.shieldedSyncStop(handle)
            },
            dashPaySyncStop: calls.dashPaySyncStop,
            dpnsSyncStop: calls.dpnsSyncStop,
            destroy: calls.destroy,
            spvStart: calls.spvStart)

        // Two callers activate the same network.
        let firstSdk = try SDK(network: .regtest, contextProvider: .spv)
        let first = Task { try await store.activate(network: .regtest, sdk: firstSdk) }
        let deadline = ContinuousClock.now + .seconds(5)
        while !log.events.contains("shutdown_held") {
            guard ContinuousClock.now < deadline else {
                return XCTFail("the first activation never reached the replaced manager's shutdown")
            }
            try await Task.sleep(for: .milliseconds(5))
        }

        // Refused for as long as the first is in flight, not only once.
        let secondSdk = try SDK(network: .regtest, contextProvider: .spv)
        for _ in 0..<2 {
            do {
                try await store.activate(network: .regtest, sdk: secondSdk)
                XCTFail("an activation must be refused while one for the same network is in flight")
            } catch let error as WalletManagerStore.ActivationInProgress {
                XCTAssertEqual(error.network, .regtest)
            } catch {
                XCTFail("expected ActivationInProgress, got \(error)")
            }
        }
        XCTAssertIdentical(store.activeManager, replaced)
        XCTAssertIdentical(store.manager(for: .regtest), replaced)
        // The refused call configured no manager on its SDK, so the SDK's SPV
        // quorum source slot is still free.
        let slotHolder = try PlatformWalletManager(sdk: secondSdk)
        await slotHolder.shutdown()

        gate.signal()
        try await first.value
        let published = store.activeManager
        XCTAssertNotIdentical(published, replaced)
        XCTAssertIdentical(store.manager(for: .regtest), published)
        XCTAssertFalse(replaced.isConfigured)
        // The cache holds the first activation's SDK: activating with it again
        // keeps the published manager instead of replacing it.
        try await store.activate(network: .regtest, sdk: firstSdk)
        XCTAssertIdentical(store.activeManager, published)
        await published.shutdown()
    }
}
