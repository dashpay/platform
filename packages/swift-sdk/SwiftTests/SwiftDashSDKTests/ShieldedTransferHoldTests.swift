import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// The read of the wallet's own hold after a shielded transfer of unknown
/// outcome, and its two releases: each wrapper marshals and decides nothing.
@MainActor
final class ShieldedTransferHoldTests: XCTestCase {
    private static let walletId = Data(repeating: 7, count: 32)
    private static let activityId = Data(repeating: 8, count: 32)

    // MARK: - The value

    func testShouldCarryEveryFieldOfAnUnresolvedTransfer() {
        var ffi = ShieldedUnresolvedTransferFFI()
        ffi.account_index = .max
        _ = withUnsafeMutableBytes(of: &ffi.activity_id) { $0.initializeMemory(as: UInt8.self, repeating: 7) }
        ffi.has_recipient = true
        _ = withUnsafeMutableBytes(of: &ffi.recipient) { $0.initializeMemory(as: UInt8.self, repeating: 9) }
        ffi.has_amount = true
        ffi.amount = .max
        ffi.has_fee = true
        ffi.fee = 5
        ffi.has_started_at_ms = true
        ffi.started_at_ms = 1_700_000_000_000
        ffi.rebroadcasts = 3

        XCTAssertEqual(
            UnresolvedShieldedTransfer(ffi: ffi),
            UnresolvedShieldedTransfer(
                accountIndex: .max, activityId: Data(repeating: 7, count: 32),
                recipient: Data(repeating: 9, count: 43), amount: .max, fee: 5,
                startedAtMs: 1_700_000_000_000, rebroadcasts: 3))
    }

    /// The payload of an absent value is whatever Rust left there.
    func testShouldReadNoValueWhosePresenceBitIsFalse() {
        var ffi = ShieldedUnresolvedTransferFFI()
        ffi.account_index = 2
        _ = withUnsafeMutableBytes(of: &ffi.recipient) { $0.initializeMemory(as: UInt8.self, repeating: 9) }
        ffi.amount = .max
        ffi.fee = .max
        ffi.started_at_ms = .max

        let transfer = UnresolvedShieldedTransfer(ffi: ffi)
        XCTAssertEqual(transfer.accountIndex, 2)
        XCTAssertEqual(transfer.activityId, Data(repeating: 0, count: 32))
        XCTAssertNil(transfer.recipient)
        XCTAssertNil(transfer.amount)
        XCTAssertNil(transfer.fee)
        XCTAssertNil(transfer.startedAtMs)
        XCTAssertEqual(transfer.rebroadcasts, 0)
    }

    // MARK: - The calls

    /// What the native calls were handed, and how often the list was freed.
    private final class Log: @unchecked Sendable {
        private let lock = NSLock()
        private var items: [String] = []
        func record(_ entry: String) { lock.withLock { items.append(entry) } }
        var entries: [String] { lock.withLock { items } }
    }

    private nonisolated static func result(
        _ code: PlatformWalletFFIResultCode = PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS
    ) -> PlatformWalletFFIResult {
        PlatformWalletFFIResult(code: code, message: nil)
    }

    private nonisolated static func hex(_ pointer: UnsafePointer<UInt8>?) -> String {
        pointer.map { Data(bytes: $0, count: 32).map { String(format: "%02x", $0) }.joined() } ?? "nil"
    }

    /// A hold of `count` transfers, the n-th of account n, in a list the fake
    /// free releases as Rust's does.
    private nonisolated static func calls(
        _ log: Log, transfers count: Int = 0, unreadable: Bool = false,
        code: PlatformWalletFFIResultCode = PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS
    ) -> PlatformWalletNativeShieldedTransferHoldCalls {
        PlatformWalletNativeShieldedTransferHoldCalls(
            hold: { handle, walletId, outTransfers, outCount, outUnreadable in
                log.record("hold \(handle) \(hex(walletId))")
                guard code == PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS else { return result(code) }
                outUnreadable?.pointee = unreadable
                if count > 0 {
                    let list = UnsafeMutablePointer<ShieldedUnresolvedTransferFFI>.allocate(capacity: count)
                    for index in 0..<count {
                        var entry = ShieldedUnresolvedTransferFFI()
                        entry.account_index = UInt32(index)
                        entry.has_amount = true
                        entry.amount = UInt64(index) + 100
                        list.advanced(by: index).initialize(to: entry)
                    }
                    outTransfers?.pointee = list
                    outCount?.pointee = UInt(count)
                }
                return result()
            },
            holdFree: { transfers, count in
                log.record("free \(transfers == nil ? "nil" : "list") \(count)")
                transfers?.deinitialize(count: Int(count))
                transfers?.deallocate()
            },
            release: { handle, walletId, account, activityId, acknowledged in
                log.record("release \(handle) \(hex(walletId)) \(account) \(hex(activityId)) \(acknowledged)")
                return result(code)
            },
            releaseUnreadable: { handle, walletId, acknowledged in
                log.record("releaseUnreadable \(handle) \(hex(walletId)) \(acknowledged)")
                return result(code)
            })
    }

    private func manager(_ calls: PlatformWalletNativeShieldedTransferHoldCalls) -> PlatformWalletManager {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in Self.result() }
        let manager = PlatformWalletManager.makeForTesting(
            handle: 73,
            calls: PlatformWalletNativeTeardownCalls(
                spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok, dashPaySyncStop: ok,
                dpnsSyncStop: ok, destroy: ok))
        manager.nativeShieldedTransferHoldCalls = calls
        return manager
    }

    private static let walletHex = String(repeating: "07", count: 32)
    private static let activityHex = String(repeating: "08", count: 32)

    func testShouldListWhatTheWalletReportsAndFreeItOnce() async throws {
        let log = Log()
        let manager = manager(Self.calls(log, transfers: 2, unreadable: true))
        let hold = try await manager.shieldedTransferHold(walletId: Self.walletId)
        XCTAssertEqual(hold.transfers.map(\.accountIndex), [0, 1])
        XCTAssertEqual(hold.transfers.map(\.amount), [100, 101])
        XCTAssertTrue(hold.unreadable)
        XCTAssertEqual(log.entries, ["hold 73 \(Self.walletHex)", "free list 2"])
        await manager.shutdown()
    }

    func testShouldReportAWalletThatNothingHolds() async throws {
        let log = Log()
        let manager = manager(Self.calls(log))
        let hold = try await manager.shieldedTransferHold(walletId: Self.walletId)
        XCTAssertEqual(hold, ShieldedTransferHold(transfers: [], unreadable: false))
        XCTAssertEqual(log.entries, ["hold 73 \(Self.walletHex)", "free nil 0"])
        await manager.shutdown()
    }

    /// A failed read is an error, never "nothing holds the wallet".
    func testShouldThrowWhenTheWalletCannotSay() async {
        let log = Log()
        let manager = manager(Self.calls(log, code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION))
        do {
            _ = try await manager.shieldedTransferHold(walletId: Self.walletId)
            XCTFail("a failed read gave a hold")
        } catch {
            guard case PlatformWalletError.walletOperation = error else {
                return XCTFail("unexpected error: \(error)")
            }
        }
        XCTAssertEqual(log.entries, ["hold 73 \(Self.walletHex)", "free nil 0"])
        await manager.shutdown()
    }

    /// The acknowledgement goes to Rust as given: Rust refuses `false`.
    func testShouldPassAReleaseOnAsItWasAsked() async throws {
        for acknowledged in [true, false] {
            let log = Log()
            let manager = manager(Self.calls(log))
            try await manager.releaseShieldedTransferHold(
                walletId: Self.walletId, accountIndex: 0x4000_0002, activityId: Self.activityId,
                acknowledgePossibleExecution: acknowledged)
            try await manager.releaseUnreadableShieldedTransferHold(
                walletId: Self.walletId, acknowledgePossibleExecution: acknowledged)
            XCTAssertEqual(log.entries, [
                "release 73 \(Self.walletHex) \(0x4000_0002) \(Self.activityHex) \(acknowledged)",
                "releaseUnreadable 73 \(Self.walletHex) \(acknowledged)",
            ])
            await manager.shutdown()
        }
    }

    func testShouldReportARefusedRelease() async {
        let log = Log()
        let manager = manager(Self.calls(log, code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_PARAMETER))
        let releases: [() async throws -> Void] = [
            { try await manager.releaseShieldedTransferHold(
                walletId: Self.walletId, accountIndex: 0, activityId: Self.activityId,
                acknowledgePossibleExecution: false) },
            { try await manager.releaseUnreadableShieldedTransferHold(
                walletId: Self.walletId, acknowledgePossibleExecution: false) },
        ]
        for release in releases {
            do {
                try await release()
                XCTFail("a refused release returned")
            } catch {
                guard case PlatformWalletError.invalidParameter = error else {
                    return XCTFail("unexpected error: \(error)")
                }
            }
        }
        XCTAssertEqual(log.entries.count, 2)
        await manager.shutdown()
    }

    func testShouldCallNothingForAnIdOfTheWrongLength() async {
        let log = Log()
        let manager = manager(Self.calls(log))
        let short = Data(repeating: 7, count: 31)
        let calls: [() async throws -> Void] = [
            { _ = try await manager.shieldedTransferHold(walletId: short) },
            { try await manager.releaseShieldedTransferHold(
                walletId: short, accountIndex: 0, activityId: Self.activityId,
                acknowledgePossibleExecution: true) },
            { try await manager.releaseShieldedTransferHold(
                walletId: Self.walletId, accountIndex: 0, activityId: short,
                acknowledgePossibleExecution: true) },
            { try await manager.releaseUnreadableShieldedTransferHold(
                walletId: short, acknowledgePossibleExecution: true) },
        ]
        for call in calls {
            do {
                try await call()
                XCTFail("an id of 31 bytes was taken")
            } catch {
                guard case PlatformWalletError.invalidParameter = error else {
                    return XCTFail("unexpected error: \(error)")
                }
            }
        }
        XCTAssertEqual(log.entries, [])
        await manager.shutdown()
    }

    func testShouldAdmitEachCallAsANativeOperation() async throws {
        let manager = manager(Self.calls(Log()))
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        _ = try await manager.shieldedTransferHold(walletId: Self.walletId)
        try await manager.releaseShieldedTransferHold(
            walletId: Self.walletId, accountIndex: 0, activityId: Self.activityId,
            acknowledgePossibleExecution: true)
        try await manager.releaseUnreadableShieldedTransferHold(
            walletId: Self.walletId, acknowledgePossibleExecution: true)
        XCTAssertEqual(
            admitted,
            ["shieldedTransferHold", "releaseShieldedTransferHold", "releaseUnreadableShieldedTransferHold"])
        XCTAssertNoThrow(try manager.ensureSyncNativeOpAllowed("probe"), "an admission was left held")
        await manager.shutdown()
    }

    func testShouldRefuseAManagerThatIsNotConfiguredBeforeAnyNativeCall() async {
        let manager = PlatformWalletManager()
        let calls: [() async throws -> Void] = [
            { _ = try await manager.shieldedTransferHold(walletId: Self.walletId) },
            { try await manager.releaseShieldedTransferHold(
                walletId: Self.walletId, accountIndex: 0, activityId: Self.activityId,
                acknowledgePossibleExecution: true) },
            { try await manager.releaseUnreadableShieldedTransferHold(
                walletId: Self.walletId, acknowledgePossibleExecution: true) },
        ]
        for call in calls {
            do {
                try await call()
                XCTFail("an unconfigured manager answered")
            } catch {
                guard case PlatformWalletError.invalidHandle = error else {
                    return XCTFail("unexpected error: \(error)")
                }
            }
        }
    }
}
