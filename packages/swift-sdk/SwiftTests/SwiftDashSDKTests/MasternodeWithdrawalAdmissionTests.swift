import XCTest
import Combine
import DashSDKFFI
@testable import SwiftDashSDK

/// The masternode withdrawals on `PlatformWalletManager` (`masternodeWithdraw`
/// and `trackedMasternodeWithdraw`, and their `...WithWaitResult` forms, which
/// share their bodies) stay admitted as native operations from before their
/// FFI call until their result, the evidence included, is converted. While
/// one is paused inside its native call, `shutdown()` does not destroy the
/// native manager; a withdrawal started once shutdown has begun never reaches
/// native code (issue #7785).
///
/// Every wrapper runs through its real public body. Only the native exports
/// are replaced, through `nativeMasternodeWithdrawalCalls`, so the fake
/// manager handle never reaches Rust. Every wait is bounded, as in
/// `ShieldedSpendAdmissionTests`.
@MainActor
final class MasternodeWithdrawalAdmissionTests: XCTestCase {

    private static let walletId = Data(repeating: 0x5A, count: 32)
    private static let proTxHash = Data(repeating: 0x6B, count: 32)

    /// How long a released withdrawal, or the shutdown queued behind it, may
    /// take to finish before the test fails. Both finish in milliseconds.
    private static let finishTimeout: TimeInterval = 5

    /// Stands in for the withdrawal exports: records which export was entered
    /// with which handle, writes a balance of 7 and holds the call until
    /// `release()`.
    private final class NativeWithdrawalRecorder: @unchecked Sendable {
        private let lock = NSLock()
        private let gate = DispatchSemaphore(value: 0)
        private let onEnter: @Sendable (String) -> Void
        private var released = false
        private var entries: [(name: String, handle: Handle, slotWasNull: Bool)] = []

        init(onEnter: @escaping @Sendable (String) -> Void = { _ in }) {
            self.onEnter = onEnter
        }

        func enter(
            _ name: String, handle: Handle, balance: UnsafeMutablePointer<UInt64>?,
            slot: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
        ) -> PlatformWalletFFIResult {
            lock.withLock { entries.append((name, handle, slot == nil)) }
            onEnter(name)
            XCTAssertEqual(gate.wait(timeout: .now() + 10), .success, "\(name) was never released")
            balance?.pointee = 7
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        /// Lets every paused call return. Idempotent, so tests can also call
        /// it from `defer` to unblock a native call after a failed assertion.
        func release() {
            let first = lock.withLock { () -> Bool in
                defer { released = true }
                return !released
            }
            if first { for _ in 0..<32 { gate.signal() } }
        }

        var isReleased: Bool { lock.withLock { released } }
        var names: [String] { lock.withLock { entries.map(\.name) } }
        var handles: [Handle] { lock.withLock { entries.map(\.handle) } }
        var slotsWereNull: [Bool] { lock.withLock { entries.map(\.slotWasNull) } }
    }

    private final class DestroyCounter: @unchecked Sendable {
        private let lock = NSLock()
        private var count = 0
        private let onDestroy: @Sendable () -> Void
        init(onDestroy: @escaping @Sendable () -> Void = {}) { self.onDestroy = onDestroy }
        func destroy() {
            lock.withLock { count += 1 }
            onDestroy()
        }
        var value: Int { lock.withLock { count } }
    }

    private final class OutcomeBox<T: Sendable>: @unchecked Sendable {
        private let lock = NSLock()
        private var stored: T?
        func set(_ value: T) { lock.withLock { stored = value } }
        var value: T? { lock.withLock { stored } }
    }

    private func waitForOutcome<T: Sendable>(_ box: OutcomeBox<T>, timeout: TimeInterval) async -> T? {
        let deadline = Date().addingTimeInterval(timeout)
        while box.value == nil, Date() < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        return box.value
    }

    private func boundedResult<T: Sendable>(
        of task: Task<T, Error>, _ what: String,
        file: StaticString = #filePath, line: UInt = #line
    ) async -> Result<T, Error>? {
        let box = OutcomeBox<Result<T, Error>>()
        Task { box.set(await task.result) }
        guard let outcome = await waitForOutcome(box, timeout: Self.finishTimeout) else {
            XCTFail("\(what) did not finish within \(Self.finishTimeout) s", file: file, line: line)
            return nil
        }
        return outcome
    }

    private func boundedShutdown(
        _ task: Task<PlatformWalletShutdownMetrics, Never>, _ what: String,
        file: StaticString = #filePath, line: UInt = #line
    ) async -> PlatformWalletShutdownMetrics? {
        let box = OutcomeBox<PlatformWalletShutdownMetrics>()
        Task { box.set(await task.value) }
        guard let metrics = await waitForOutcome(box, timeout: Self.finishTimeout) else {
            XCTFail("\(what): shutdown did not finish within \(Self.finishTimeout) s", file: file, line: line)
            return nil
        }
        return metrics
    }

    private nonisolated static func makeTeardownCalls(
        _ counter: DestroyCounter
    ) -> PlatformWalletNativeTeardownCalls {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok,
            destroy: { _ in
                counter.destroy()
                return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
            })
    }

    private nonisolated static func makeWithdrawalCalls(
        _ r: NativeWithdrawalRecorder
    ) -> PlatformWalletNativeMasternodeWithdrawalCalls {
        PlatformWalletNativeMasternodeWithdrawalCalls(
            withdraw: { h, _, _, _, _, _, _, _, _, balance, slot in
                r.enter("withdraw", handle: h, balance: balance, slot: slot)
            },
            trackedWithdraw: { h, _, _, _, _, _, balance, slot in
                r.enter("trackedWithdraw", handle: h, balance: balance, slot: slot)
            }
        )
    }

    private func makeManager(
        handle: Handle, recorder: NativeWithdrawalRecorder, destroys: DestroyCounter
    ) -> PlatformWalletManager {
        let manager = PlatformWalletManager.makeForTesting(
            handle: handle, calls: Self.makeTeardownCalls(destroys))
        manager.nativeMasternodeWithdrawalCalls = Self.makeWithdrawalCalls(recorder)
        return manager
    }

    /// One public withdrawal, called with valid arguments, the native export
    /// it must reach, and whether it asks for the evidence.
    private struct Withdrawal {
        let wrapper: String
        let native: String
        let asksForEvidence: Bool
        let run: @MainActor @Sendable (PlatformWalletManager) async throws -> UInt64
    }

    private func allWithdrawals() -> [Withdrawal] {
        let wid = Self.walletId
        let pro = Self.proTxHash
        return [
            Withdrawal(wrapper: "masternodeWithdraw", native: "withdraw", asksForEvidence: false) { m in
                try await m.masternodeWithdraw(
                    walletId: wid, proTxHash: pro, amountCredits: 1_000, signingKey: .owner)
            },
            Withdrawal(wrapper: "masternodeWithdrawWithWaitResult", native: "withdraw", asksForEvidence: true) { m in
                let written = try await m.masternodeWithdrawWithWaitResult(
                    walletId: wid, proTxHash: pro, amountCredits: 1_000, signingKey: .owner)
                // The fake writes no evidence: the value comes back without it.
                XCTAssertEqual(written.evidence, .failure(.notWritten))
                return written.value
            },
            Withdrawal(wrapper: "trackedMasternodeWithdraw", native: "trackedWithdraw", asksForEvidence: false) { m in
                try await m.trackedMasternodeWithdraw(
                    proTxHash: pro, amountCredits: 1_000, role: .owner, key: "key text")
            },
            Withdrawal(
                wrapper: "trackedMasternodeWithdrawWithWaitResult", native: "trackedWithdraw",
                asksForEvidence: true
            ) { m in
                let written = try await m.trackedMasternodeWithdrawWithWaitResult(
                    proTxHash: pro, amountCredits: 1_000, role: .owner, key: "key text")
                XCTAssertEqual(written.evidence, .failure(.notWritten))
                return written.value
            },
        ]
    }

    // MARK: - Held by shutdown

    /// For each withdrawal, paused in its native call: `shutdown()` revokes
    /// the public handle but neither completes nor runs the native destroy
    /// until the withdrawal is released, and after release the withdrawal
    /// returns its balance and shutdown completes.
    func testShouldHoldShutdownUntilAPausedWithdrawalReturns() async throws {
        for (index, withdrawal) in allWithdrawals().enumerated() {
            let handle = Handle(0x7C00 + index)
            let entered = expectation(description: "\(withdrawal.wrapper) entered its native call")
            let recorder = NativeWithdrawalRecorder(onEnter: { _ in entered.fulfill() })
            defer { recorder.release() }
            let destroyedEarly = expectation(description: "\(withdrawal.wrapper): destroy ran under the withdrawal")
            destroyedEarly.isInverted = true
            let destroys = DestroyCounter(onDestroy: {
                if !recorder.isReleased { destroyedEarly.fulfill() }
            })
            let manager = makeManager(handle: handle, recorder: recorder, destroys: destroys)

            let run = withdrawal.run
            let call = Task { try await run(manager) }
            await fulfillment(of: [entered], timeout: 5)

            let revoked = expectation(description: "\(withdrawal.wrapper): shutdown revoked the public handle")
            let subscription = manager.$isConfigured.dropFirst().sink { if !$0 { revoked.fulfill() } }
            defer { subscription.cancel() }
            let shutdown = Task { await manager.shutdown() }
            await fulfillment(of: [revoked], timeout: 5)
            await fulfillment(of: [destroyedEarly], timeout: 0.2)
            XCTAssertEqual(destroys.value, 0, "\(withdrawal.wrapper): destroy ran while the withdrawal was admitted")

            recorder.release()
            switch await boundedResult(of: call, withdrawal.wrapper) {
            case .success(let balance)?:
                XCTAssertEqual(balance, 7, "\(withdrawal.wrapper): the balance must come back")
            case .failure(let error)?:
                XCTFail("\(withdrawal.wrapper) threw \(error)")
                continue
            case nil:
                continue
            }
            guard let metrics = await boundedShutdown(shutdown, withdrawal.wrapper) else { continue }
            XCTAssertEqual(destroys.value, 1, "\(withdrawal.wrapper): shutdown must destroy once after it")
            XCTAssertEqual(metrics.steps.last?.name, "destroy")
            XCTAssertEqual(recorder.names, [withdrawal.native], "\(withdrawal.wrapper) reached the wrong export")
            XCTAssertEqual(recorder.handles, [handle])
            XCTAssertEqual(
                recorder.slotsWereNull, [!withdrawal.asksForEvidence],
                "\(withdrawal.wrapper): the plain form passes no slot, the twin one")
        }
    }

    // MARK: - Refused once shutdown has begun

    /// With shutdown draining behind a paused withdrawal, every withdrawal
    /// throws and none reaches its native export: the manager is no longer
    /// configured, which their guard refuses as `invalidParameter`.
    func testShouldRefuseWithdrawalsStartedAfterShutdownBeganWithoutNativeWork() async throws {
        let entered = expectation(description: "first withdrawal entered its native call")
        let recorder = NativeWithdrawalRecorder(onEnter: { _ in entered.fulfill() })
        defer { recorder.release() }
        let destroys = DestroyCounter()
        let manager = makeManager(handle: 0x7C10, recorder: recorder, destroys: destroys)
        let withdrawals = allWithdrawals()

        let first = withdrawals[0].run
        let inFlight = Task { try await first(manager) }
        await fulfillment(of: [entered], timeout: 5)

        let revoked = expectation(description: "shutdown revoked the public handle")
        let subscription = manager.$isConfigured.dropFirst().sink { if !$0 { revoked.fulfill() } }
        defer { subscription.cancel() }
        let shutdown = Task { await manager.shutdown() }
        await fulfillment(of: [revoked], timeout: 5)
        XCTAssertTrue(manager.shutdownRequested)

        for withdrawal in withdrawals {
            let late = Task { try await withdrawal.run(manager) }
            switch await boundedResult(of: late, "late \(withdrawal.wrapper)") {
            case .success?:
                XCTFail("\(withdrawal.wrapper) must be refused once shutdown has begun")
            case .failure(let error)?:
                guard case .invalidParameter = error as? PlatformWalletError else {
                    XCTFail("\(withdrawal.wrapper): expected invalidParameter, got \(error)")
                    break
                }
            case nil:
                break
            }
        }
        XCTAssertEqual(recorder.names, ["withdraw"], "a refused withdrawal reached native code")

        recorder.release()
        if case .failure(let error)? = await boundedResult(of: inFlight, "in-flight masternodeWithdraw") {
            XCTFail("the in-flight withdrawal threw \(error)")
        }
        guard await boundedShutdown(shutdown, "in-flight masternodeWithdraw") != nil else { return }
        XCTAssertEqual(destroys.value, 1)
    }
}
