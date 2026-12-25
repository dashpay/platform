import XCTest
import Combine
import DashSDKFFI
@testable import SwiftDashSDK

/// Coverage for `PlatformWalletManager.shutdown()` — the explicit, off-main
/// replacement for the old synchronous `deinit` teardown.
///
/// Tests inject the six individual native functions, not the teardown result.
/// The production `performNativeTeardown` orchestration therefore remains
/// under test: order, handle propagation, result mapping, off-main execution,
/// take-once behavior, and idempotency are all exercised without calling FFI.
@MainActor
final class PlatformWalletShutdownTests: XCTestCase {

    private final class TeardownRecorder: @unchecked Sendable {
        private let lock = NSLock()
        private let failingStep: String?
        private let firstCallGate: DispatchSemaphore?
        private var invocations: [(name: String, handle: Handle, ranOnMainThread: Bool)] = []

        init(failingStep: String? = nil, firstCallGate: DispatchSemaphore? = nil) {
            self.failingStep = failingStep
            self.firstCallGate = firstCallGate
        }

        func record(name: String, handle: Handle) -> PlatformWalletFFIResult {
            if name == "shielded_sync_stop" {
                firstCallGate?.wait()
            }
            lock.withLock {
                invocations.append((name, handle, Thread.isMainThread))
            }
            let code = name == failingStep
                ? PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHUTDOWN_INCOMPLETE
                : PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS
            return PlatformWalletFFIResult(code: code, message: nil)
        }

        var names: [String] { lock.withLock { invocations.map(\.name) } }
        var handles: [Handle] { lock.withLock { invocations.map(\.handle) } }
        var mainThreadFlags: [Bool] { lock.withLock { invocations.map(\.ranOnMainThread) } }
        func count(named name: String) -> Int {
            lock.withLock { invocations.count { $0.name == name } }
        }
    }

    private static let expectedOrder = [
        "shielded_sync_stop",
        "spv_stop",
        "platform_address_sync_stop",
        "dashpay_sync_stop",
        "dpns_sync_stop",
        "destroy",
    ]

    private nonisolated static func makeCalls(
        recorder: TeardownRecorder
    ) -> PlatformWalletNativeTeardownCalls {
        PlatformWalletNativeTeardownCalls(
            spvStop: { recorder.record(name: "spv_stop", handle: $0) },
            platformAddressSyncStop: {
                recorder.record(name: "platform_address_sync_stop", handle: $0)
            },
            shieldedSyncStop: { recorder.record(name: "shielded_sync_stop", handle: $0) },
            dashPaySyncStop: { recorder.record(name: "dashpay_sync_stop", handle: $0) },
            dpnsSyncStop: { recorder.record(name: "dpns_sync_stop", handle: $0) },
            destroy: { recorder.record(name: "destroy", handle: $0) }
        )
    }

    private func drainDestroyQueue() {
        PlatformWalletManager.destroyQueue.sync {}
    }

    // MARK: - Idempotency

    func testConcurrentShutdownRunsTeardownExactlyOnce() async {
        let recorder = TeardownRecorder()
        let manager = PlatformWalletManager.makeForTesting(
            handle: 42,
            calls: Self.makeCalls(recorder: recorder)
        )

        async let first = manager.shutdown()
        async let second = manager.shutdown()
        let (m1, m2) = await (first, second)

        XCTAssertEqual(recorder.names, Self.expectedOrder)
        XCTAssertEqual(recorder.handles, Array(repeating: 42, count: 6))
        XCTAssertEqual(recorder.count(named: "destroy"), 1)
        XCTAssertEqual(m1.totalMilliseconds, m2.totalMilliseconds)
        XCTAssertEqual(m1.steps.map(\.name), m2.steps.map(\.name))

        let third = await manager.shutdown()
        XCTAssertEqual(recorder.names, Self.expectedOrder, "a late caller must not start teardown again")
        XCTAssertEqual(third.totalMilliseconds, m1.totalMilliseconds)
    }

    func testShouldHoldDrainAdmissionThroughDetachedResultConversion() async throws {
        let recorder = TeardownRecorder()
        let manager = PlatformWalletManager.makeForTesting(handle: 84, calls: Self.makeCalls(recorder: recorder))
        let entered = expectation(description: "Drain result conversion entered")
        let stopEntered = expectation(description: "Early shutdown stop entered")
        let gate = DispatchSemaphore(value: 0)
        let call = Task {
            try await manager.withAdmittedNativeOperation("test drain") { handle in
                XCTAssertEqual(handle, 84)
                entered.fulfill()
                XCTAssertEqual(gate.wait(timeout: .now() + 5), .success)
                var ffi = WalletDrainPreviewFFI()
                ffi.status = 0
                return try WalletDrainPreview(ffi: ffi)
            }
        }
        await fulfillment(of: [entered], timeout: 1)
        let shutdown = Task {
            await manager.shutdown()
        }
        // Observe public handle revocation, which happens synchronously before
        // shutdown waits for the admitted operation. No guessed sleep interval.
        let subscription = manager.$isConfigured.dropFirst().sink { configured in
            if !configured { stopEntered.fulfill() }
        }
        defer { gate.signal(); subscription.cancel() }
        await fulfillment(of: [stopEntered], timeout: 1)
        XCTAssertEqual(recorder.count(named: "destroy"), 0)
        call.cancel()
        XCTAssertEqual(recorder.count(named: "destroy"), 0)
        do {
            _ = try await manager.withAdmittedNativeOperation("late drain") { _ in 0 }
            XCTFail("Shutdown must reject new drain operations")
        } catch {}
        gate.signal()
        _ = try await call.value
        _ = await shutdown.value
        XCTAssertEqual(recorder.count(named: "destroy"), 1)
    }

    /// `shieldedResumeFundFromAssetLock` runs through this helper, so while
    /// a resume is in its native call a wallet cannot be deleted under it.
    func testShouldRefuseDeleteWalletWhileAnAdmittedOperationIsInFlight() async throws {
        let manager = PlatformWalletManager.makeForTesting(
            handle: 86, calls: Self.makeCalls(recorder: TeardownRecorder()))
        let walletId = Data(repeating: 0x86, count: 32)
        let entered = expectation(description: "Admitted operation entered")
        let gate = DispatchSemaphore(value: 0)
        let call = Task {
            try await manager.withAdmittedNativeOperation("test resume") { _ in
                entered.fulfill()
                XCTAssertEqual(gate.wait(timeout: .now() + 5), .success)
            }
        }
        defer { gate.signal() }
        await fulfillment(of: [entered], timeout: 1)

        XCTAssertThrowsError(try manager.deleteWallet(walletId: walletId)) { error in
            guard case .invalidHandle(let message, _) = error as? PlatformWalletError else {
                return XCTFail("Expected an in-flight rejection, got \(error)")
            }
            XCTAssertTrue(message.contains("async native operation is in flight"), message)
        }

        gate.signal()
        try await call.value
        // Admission is released: deleteWallet now passes the in-flight check
        // and stops at the persistence handler this manager does not have.
        XCTAssertThrowsError(try manager.deleteWallet(walletId: walletId)) { error in
            guard case .invalidHandle(let message, _) = error as? PlatformWalletError else {
                return XCTFail("Expected the persistence-handler refusal, got \(error)")
            }
            XCTAssertTrue(message.contains("persistence handler"), message)
        }
    }

    // MARK: - Take-once handle

    func testShutdownConsumesHandleExactlyOnce() async {
        let recorder = TeardownRecorder()
        let manager = PlatformWalletManager.makeForTesting(
            handle: 7,
            calls: Self.makeCalls(recorder: recorder)
        )
        XCTAssertEqual(manager.handle, 7)
        XCTAssertTrue(manager.isConfigured)

        await manager.shutdown()

        XCTAssertEqual(manager.handle, NULL_HANDLE)
        XCTAssertFalse(manager.isConfigured)
        XCTAssertThrowsError(try manager.ensureConfigured())
        XCTAssertEqual(recorder.count(named: "destroy"), 1)
    }

    func testShieldedLifecycleCannotRestartDuringShutdownDrain() async throws {
        let recorder = TeardownRecorder()
        let manager = PlatformWalletManager.makeForTesting(
            handle: 7, calls: Self.makeCalls(recorder: recorder))
        try manager.admitNativeOp("test")
        let shutdown = Task { await manager.shutdown() }
        for _ in 0..<200 {
            if recorder.count(named: "shielded_sync_stop") == 1 { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(recorder.names, ["shielded_sync_stop"])
        XCTAssertEqual(manager.handle, NULL_HANDLE, "Admitted work owns its captured handle privately")

        func assertShutdownError(_ error: Error, operation: String) {
            guard case .invalidHandle(let message, _) = error as? PlatformWalletError else {
                return XCTFail("Expected shutdown rejection, got \(error)")
            }
            XCTAssertEqual(message, "PlatformWalletManager not configured", operation)
        }
        let syncOperations: [(String, () throws -> Void)] = [
            ("configureShielded", { try manager.configureShielded(dbPath: "unused.sqlite") }),
            ("startShieldedSync", { try manager.startShieldedSync() }),
            ("stopShieldedSync", { try manager.stopShieldedSync() }),
            ("setShieldedSyncInterval", { try manager.setShieldedSyncInterval(seconds: 1) }),
        ]
        for (name, operation) in syncOperations {
            XCTAssertThrowsError(try operation()) { assertShutdownError($0, operation: name) }
        }
        do {
            try await manager.syncShieldedNow()
            XCTFail("Forced sync was allowed after the early stop")
        } catch {
            assertShutdownError(error, operation: "syncShieldedNow")
        }
        do {
            try await manager.syncShieldedWalletNow(walletId: Data(repeating: 7, count: 32))
            XCTFail("Wallet sync was allowed after the early stop")
        } catch {
            assertShutdownError(error, operation: "syncShieldedWalletNow")
        }
        do {
            try await manager.resyncWallet(walletId: Data(repeating: 7, count: 32))
            XCTFail("Resync was allowed after the early stop")
        } catch {
            guard case .invalidHandle = error as? PlatformWalletError else {
                return XCTFail("Expected shutdown rejection, got \(error)")
            }
        }

        manager.finishNativeOp()
        let metrics = await shutdown.value
        XCTAssertEqual(metrics.steps.map(\.name), Self.expectedOrder)
        XCTAssertEqual(recorder.names, Self.expectedOrder)
    }

    func testShouldRejectAddressAndDpnsCallbacksDuringEarlyShieldedStop() async throws {
        let gate = DispatchSemaphore(value: 0)
        let entered = expectation(description: "Shielded stop entered")
        let base = Self.makeCalls(recorder: TeardownRecorder())
        let calls = PlatformWalletNativeTeardownCalls(
            spvStop: base.spvStop,
            platformAddressSyncStop: base.platformAddressSyncStop,
            shieldedSyncStop: { handle in
                entered.fulfill()
                XCTAssertEqual(gate.wait(timeout: .now() + 5), .success)
                return base.shieldedSyncStop(handle)
            },
            dashPaySyncStop: base.dashPaySyncStop,
            dpnsSyncStop: base.dpnsSyncStop,
            destroy: base.destroy)
        let manager = PlatformWalletManager.makeForTesting(handle: 73, calls: calls)
        let addressGeneration = manager.platformAddressSyncGeneration.current()
        let dpnsGeneration = manager.dpnsSyncGeneration.current()
        manager.handlePlatformAddressSyncCompleted(
            PlatformAddressSyncEvent(syncUnixSeconds: 100, passId: 1, walletResults: []), generation: addressGeneration)
        manager.handleDpnsSyncCompleted(
            DpnsSyncEvent(syncUnixSeconds: 100, walletResults: []), generation: dpnsGeneration)
        let shutdown = Task { await manager.shutdown() }
        defer { gate.signal() }
        await fulfillment(of: [entered], timeout: 1)
        XCTAssertFalse(manager.isConfigured)
        XCTAssertEqual(manager.handle, NULL_HANDLE)
        XCTAssertEqual(manager.platformAddressSyncGeneration.current(), addressGeneration)
        XCTAssertEqual(manager.dpnsSyncGeneration.current(), dpnsGeneration)
        manager.handlePlatformAddressSyncCompleted(
            PlatformAddressSyncEvent(syncUnixSeconds: 200, passId: 2, walletResults: []), generation: addressGeneration)
        manager.handleDpnsSyncCompleted(
            DpnsSyncEvent(syncUnixSeconds: 200, walletResults: []), generation: dpnsGeneration)
        XCTAssertEqual(manager.lastPlatformAddressSyncEvent?.syncUnixSeconds, 100)
        XCTAssertEqual(manager.lastDpnsSyncEvent?.syncUnixSeconds, 100)
        gate.signal()
        _ = await shutdown.value
        manager.handlePlatformAddressSyncCompleted(
            PlatformAddressSyncEvent(syncUnixSeconds: 300, passId: 3, walletResults: []),
            generation: manager.platformAddressSyncGeneration.current())
        manager.handleDpnsSyncCompleted(
            DpnsSyncEvent(syncUnixSeconds: 300, walletResults: []), generation: manager.dpnsSyncGeneration.current())
        XCTAssertEqual(manager.lastPlatformAddressSyncEvent?.syncUnixSeconds, 100)
        XCTAssertEqual(manager.lastDpnsSyncEvent?.syncUnixSeconds, 100)
    }

    func testShouldRejectReconfigurationFromShutdownPublication() async {
        let recorder = TeardownRecorder()
        let manager = PlatformWalletManager.makeForTesting(handle: 81, calls: Self.makeCalls(recorder: recorder))
        var attempts = 0
        let subscription = manager.$isConfigured.dropFirst().sink { configured in
            guard !configured else { return }
            attempts += 1
            XCTAssertEqual(manager.handle, NULL_HANDLE)
            do {
                try manager.configure(sdkPointer: UnsafeRawPointer(bitPattern: 1)!)
                XCTFail("Reconfiguration passed shutdown admission")
            } catch {
                guard case PlatformWalletError.invalidHandle = error else {
                    return XCTFail("Reconfiguration was not rejected before native setup: \(error)")
                }
            }
        }
        await manager.shutdown()
        XCTAssertEqual(attempts, 1)
        XCTAssertEqual(recorder.handles, Array(repeating: 81, count: 6))
        subscription.cancel()
    }

    func testShouldRejectPublicOperationsBeforeEarlyShieldedStopFinishes() async throws {
        let gate = DispatchSemaphore(value: 0)
        let entered = expectation(description: "Early shielded stop entered")
        let recorder = TeardownRecorder()
        let base = Self.makeCalls(recorder: recorder)
        let calls = PlatformWalletNativeTeardownCalls(
            spvStop: base.spvStop,
            platformAddressSyncStop: base.platformAddressSyncStop,
            shieldedSyncStop: { handle in
                entered.fulfill()
                XCTAssertEqual(gate.wait(timeout: .now() + 5), .success)
                return base.shieldedSyncStop(handle)
            },
            dashPaySyncStop: base.dashPaySyncStop,
            dpnsSyncStop: base.dpnsSyncStop,
            destroy: base.destroy)
        let manager = PlatformWalletManager.makeForTesting(handle: 79, calls: calls)
        let resolver = MnemonicResolver()
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let malformedWallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
        // Malformed IDs ensure the baseline fails on parameter validation
        // instead of entering native spending code with this test's fake handle.
        let operations: [(String, () async throws -> Void)] = [
            ("transfer", { try await manager.shieldedTransfer(
                walletId: Data(), resolver: resolver, recipientRaw43: Data(), amount: 1) }),
            ("shield", { try await manager.shieldedShield(
                walletId: Data(), amount: 1, addressSigner: signer) }),
            ("shield from identity", { _ = try await manager.shieldedShieldFromIdentity(
                walletId: Data(), identityId: Data(), amount: 1, identitySigner: signer) }),
            ("shield to recipient", { try await manager.shieldedShieldToRecipient(
                walletId: Data(), recipientRaw43: Data(), amount: 1, addressSigner: signer) }),
            ("unshield", { try await manager.shieldedUnshield(
                walletId: Data(), resolver: resolver, toPlatformAddress: "", amount: 1) }),
            ("withdraw", { try await manager.shieldedWithdraw(
                walletId: Data(), resolver: resolver, toCoreAddress: "", amount: 1) }),
            ("create identity", { _ = try await manager.shieldedIdentityCreateFromPool(
                walletId: Data(), resolver: resolver, identityIndex: 0, identityPubkeys: [],
                denomination: 1, sendToAddressOnCreationFailure: Data(), identitySigner: signer) }),
            ("fund asset lock", { try await manager.shieldedFundFromAssetLock(
                walletId: Data(), fundingAccountIndex: 0, amountDuffs: 1, recipients: []) }),
            ("fund CoinJoin drain", { try await manager.shieldedFundFromCoinJoinDrain(
                walletId: Data(), recipients: []) }),
            ("resume funding", { try await manager.shieldedResumeFundFromAssetLock(
                walletId: Data(), outPointTxid: Data(repeating: 0, count: 32),
                outPointVout: 0, recipients: []) }),
            ("seed pool", { try await manager.seedShieldedPoolNotes(walletId: Data()) }),
            ("abandon debit", { try await manager.abandonShieldedIdentityDebit(
                walletId: Data(), accountIndex: 0, activityId: Data(), acknowledgePossibleExecution: true) }),
            ("start subsystems", { _ = try await manager.startWalletSubsystems(wallet: malformedWallet) }),
            ("unlock", { _ = try manager.unlockWalletFromKeychain(malformedWallet) }),
            ("verify seed", { _ = try manager.verifySeedBinding(malformedWallet) })
        ]
        let shutdown = Task { await manager.shutdown() }
        defer { gate.signal() }
        await fulfillment(of: [entered], timeout: 1)
        XCTAssertEqual(manager.handle, NULL_HANDLE)
        XCTAssertFalse(manager.isConfigured)
        for (name, operation) in operations {
            do {
                try await operation()
                XCTFail("\(name) passed shutdown admission")
            } catch let error as PlatformWalletError {
                guard case .invalidHandle = error else {
                    XCTFail("\(name) reached argument/native work after shutdown: \(error)")
                    continue
                }
            } catch {
                XCTFail("\(name) returned an unexpected error: \(error)")
            }
        }
        gate.signal()
        _ = await shutdown.value
        XCTAssertEqual(recorder.handles, Array(repeating: 79, count: 6))
    }

    func testShutdownWithoutHandleIsANoOp() async {
        let manager = PlatformWalletManager()
        let metrics = await manager.shutdown()
        XCTAssertTrue(metrics.steps.isEmpty)
        let again = await manager.shutdown()
        XCTAssertTrue(again.steps.isEmpty)
    }

    func testShutdownBeforeConfigurationDoesNotSuppressLaterTeardown() async throws {
        let recorder = TeardownRecorder()
        let manager = PlatformWalletManager()

        let noOp = await manager.shutdown()
        XCTAssertTrue(noOp.steps.isEmpty)

        try manager.configureForTesting(
            handle: 17,
            calls: Self.makeCalls(recorder: recorder)
        )

        let metrics = await manager.shutdown()
        XCTAssertEqual(recorder.names, Self.expectedOrder)
        XCTAssertEqual(recorder.handles, Array(repeating: 17, count: 6))
        XCTAssertEqual(metrics.steps.map(\.name), Self.expectedOrder)
    }

    /// A completed real shutdown makes this manager terminal. Reconfiguration
    /// must fail before another native handle or callback context is installed.
    func testConfigurationAfterRealShutdownIsRejected() async {
        let recorder = TeardownRecorder()
        let calls = Self.makeCalls(recorder: recorder)
        let manager = PlatformWalletManager.makeForTesting(handle: 17, calls: calls)

        let first = await manager.shutdown()
        XCTAssertEqual(first.steps.map(\.name), Self.expectedOrder)

        XCTAssertThrowsError(try manager.configureForTesting(handle: 18, calls: calls)) { error in
            guard let walletError = error as? PlatformWalletError else {
                return XCTFail("unexpected error: \(error)")
            }
            guard case .invalidHandle(let message, _) = walletError else {
                return XCTFail("expected invalidHandle, got \(walletError)")
            }
            XCTAssertTrue(message.contains("cannot be configured after shutdown"))
        }

        XCTAssertEqual(manager.handle, NULL_HANDLE)
        XCTAssertFalse(manager.isConfigured)
        let repeated = await manager.shutdown()
        XCTAssertEqual(repeated.steps.map(\.name), Self.expectedOrder)
        XCTAssertEqual(recorder.names, Self.expectedOrder, "rejected configuration must not add teardown calls")
    }

    // MARK: - Caller cancellation

    func testCallerCancellationDoesNotInterruptTeardown() async {
        let gate = DispatchSemaphore(value: 0)
        let recorder = TeardownRecorder(firstCallGate: gate)
        let manager = PlatformWalletManager.makeForTesting(
            handle: 9,
            calls: Self.makeCalls(recorder: recorder)
        )

        let caller = Task { await manager.shutdown() }
        caller.cancel()
        gate.signal()

        let metrics = await caller.value
        XCTAssertEqual(recorder.names, Self.expectedOrder)
        XCTAssertEqual(recorder.count(named: "destroy"), 1)
        XCTAssertEqual(metrics.steps.map(\.name), Self.expectedOrder)
    }

    // MARK: - Deinit interplay

    func testDeinitAfterShutdownRunsNoSecondTeardown() async {
        let recorder = TeardownRecorder()
        var manager: PlatformWalletManager? = PlatformWalletManager.makeForTesting(
            handle: 11,
            calls: Self.makeCalls(recorder: recorder)
        )
        weak var retainedManager: PlatformWalletManager?
        retainedManager = manager

        await manager?.shutdown()
        XCTAssertEqual(recorder.names, Self.expectedOrder)

        manager = nil
        drainDestroyQueue()
        XCTAssertNil(retainedManager, "The completed shutdown task must release its manager")
        XCTAssertEqual(recorder.names, Self.expectedOrder)
        XCTAssertEqual(recorder.count(named: "destroy"), 1)
    }

    func testDeinitFallbackRunsTeardownOffMainExactlyOnce() {
        let recorder = TeardownRecorder()
        var manager: PlatformWalletManager? = PlatformWalletManager.makeForTesting(
            handle: 13,
            calls: Self.makeCalls(recorder: recorder)
        )
        withExtendedLifetime(manager) {}

        manager = nil
        drainDestroyQueue()

        XCTAssertEqual(recorder.names, [
            "spv_stop", "platform_address_sync_stop", "shielded_sync_stop",
            "dashpay_sync_stop", "dpns_sync_stop", "destroy",
        ])
        XCTAssertEqual(recorder.mainThreadFlags, Array(repeating: false, count: 6))
        XCTAssertEqual(recorder.handles, Array(repeating: 13, count: 6))
        XCTAssertEqual(recorder.count(named: "destroy"), 1)
    }

    // MARK: - Production orchestration

    /// The injected calls still run through `performNativeTeardown`, proving
    /// its exact order and association of each native result with its metric.
    func testNativeTeardownOrderAndResultMapping() async {
        let recorder = TeardownRecorder(failingStep: "shielded_sync_stop")
        let manager = PlatformWalletManager.makeForTesting(
            handle: 21,
            calls: Self.makeCalls(recorder: recorder)
        )

        let metrics = await manager.shutdown()

        XCTAssertEqual(recorder.names, Self.expectedOrder)
        XCTAssertEqual(recorder.handles, Array(repeating: 21, count: 6))
        XCTAssertEqual(metrics.steps.map(\.name), Self.expectedOrder)
        XCTAssertEqual(
            metrics.steps.map(\.ffiCode),
            [PlatformWalletResultCode.errorShutdownIncomplete.rawValue, 0, 0, 0, 0, 0]
        )
        XCTAssertTrue(metrics.ranOffMainThread)
    }
}
