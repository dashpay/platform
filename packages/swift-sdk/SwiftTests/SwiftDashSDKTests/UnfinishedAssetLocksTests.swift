import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// The Swift side of the list of unfinished asset locks: every native row
/// becomes the Swift one it stands for, a row this build cannot read is never
/// passed over, and every call hands an error on. Which locks are listed, which
/// refuse a new payment and why one is stuck is Rust's, and tested there.
final class UnfinishedAssetLocksTests: XCTestCase {
    private let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data(repeating: 1, count: 32))

    private func row(
        action: UnfinishedAssetLockActionFFI = UNFINISHED_ASSET_LOCK_ACTION_FFI_REGISTER_IDENTITY,
        fundingType: UInt32 = 0,
        status: UInt32 = 0,
        identityIndex: UInt32 = 0,
        identityByte: UInt8 = 0
    ) -> UnfinishedAssetLockFFI {
        var row = UnfinishedAssetLockFFI()
        withUnsafeMutableBytes(of: &row.out_point.txid) { txid in
            for index in txid.indices { txid[index] = UInt8(index) }
        }
        row.out_point.vout = 3
        row.funding_type = fundingType
        row.status = status
        row.amount = 1_000_000
        row.action = action
        row.identity_index = identityIndex
        withUnsafeMutableBytes(of: &row.identity_id) { id in
            for index in id.indices { id[index] = identityByte }
        }
        return row
    }

    func testShouldDecodeEachActionWithItsSlotOrIdentity() throws {
        let identityId = Data(repeating: 0x42, count: 32)
        let cases: [(UnfinishedAssetLockActionFFI, UnfinishedAssetLock.Action)] = [
            (UNFINISHED_ASSET_LOCK_ACTION_FFI_REGISTER_IDENTITY, .registerIdentity(identityIndex: 5)),
            (UNFINISHED_ASSET_LOCK_ACTION_FFI_REGISTRATION_SLOT_TAKEN, .registrationSlotTaken(identityIndex: 5)),
            (UNFINISHED_ASSET_LOCK_ACTION_FFI_TOP_UP_IDENTITY, .topUpIdentity(identityId: identityId)),
            (UNFINISHED_ASSET_LOCK_ACTION_FFI_LOAD_IDENTITY, .loadIdentity(identityIndex: 5)),
            (UNFINISHED_ASSET_LOCK_ACTION_FFI_ASSIGN_RECIPIENT, .assignRecipient),
        ]
        for (native, expected) in cases {
            let lock = try XCTUnwrap(
                UnfinishedAssetLock.decode(row(action: native, identityIndex: 5, identityByte: 0x42))
            )
            XCTAssertEqual(lock.action, expected)
        }
    }

    func testShouldDecodeTheOutPointTheAmountAndEveryListedStatus() throws {
        let statuses: [(UInt32, ManagedAssetLockManager.AssetLockStatus)] = [
            (0, .built), (1, .broadcast), (2, .instantSendLocked), (3, .chainLocked), (5, .recoveredFromChain),
        ]
        for (native, expected) in statuses {
            let lock = try XCTUnwrap(UnfinishedAssetLock.decode(row(fundingType: 2, status: native)))
            XCTAssertEqual(lock.status, expected)
            XCTAssertEqual(lock.fundingType, .identityTopUpNotBound)
            XCTAssertEqual(lock.amountDuffs, 1_000_000)
            XCTAssertEqual(lock.outPoint.txid, Data((0..<32).map(UInt8.init)))
            XCTAssertEqual(lock.outPoint.vout, 3)
        }
    }

    func testShouldDecodeWhetherTheUserAcknowledgedTheLock() throws {
        for acknowledged in [false, true] {
            var native = row()
            native.acknowledged = acknowledged
            XCTAssertEqual(try XCTUnwrap(UnfinishedAssetLock.decode(native)).acknowledged, acknowledged)
        }
    }

    /// The refusal names its locks as text, and the acknowledgement takes the
    /// outpoint of a list row, so the two have to be the same outpoint.
    func testShouldReadAnOutPointFromTheTextARefusalNamesItWith() throws {
        let listed = try XCTUnwrap(UnfinishedAssetLock.decode(row())).outPoint
        XCTAssertEqual(AssetLockBuiltOutPoint(outPointHex: listed.outPointHex), listed)
        let txid = String(repeating: "ab", count: 32)
        for text in [
            "", ":", txid, "\(txid):", ":0", "\(txid):-1", "\(txid):4294967296", "\(txid):0:0",
            "\(txid.dropLast(2)):0", "\(txid.dropLast())g:0",
        ] {
            XCTAssertNil(AssetLockBuiltOutPoint(outPointHex: text), text)
        }
    }

    /// `decode` answers `nil`, which the list turns into an error, so that a
    /// lock the app cannot read is not missing without a word.
    func testShouldNotDecodeACodeThisBuildDoesNotKnow() {
        XCTAssertNil(UnfinishedAssetLock.decode(row(action: UnfinishedAssetLockActionFFI(rawValue: 99))))
        XCTAssertNil(UnfinishedAssetLock.decode(row(fundingType: 99)))
        XCTAssertNil(UnfinishedAssetLock.decode(row(status: 99)))
        XCTAssertNil(UnfinishedAssetLock.decode(UnfinishedAssetLockFFI()))
    }

    func testShouldDecodeEachStuckReasonAndRefuseACodeThisBuildDoesNotKnow() throws {
        let cases: [(AssetLockStuckReasonFFI, AssetLockStuckReason?)] = [
            (ASSET_LOCK_STUCK_REASON_FFI_NONE, nil),
            (ASSET_LOCK_STUCK_REASON_FFI_NOT_CONNECTED, .notConnected),
            (ASSET_LOCK_STUCK_REASON_FFI_INPUT_CONTESTED, .inputContested),
            (ASSET_LOCK_STUCK_REASON_FFI_TOO_MANY_INPUTS, .tooManyInputs),
            (ASSET_LOCK_STUCK_REASON_FFI_SEND_UNCONFIRMED, .sendUnconfirmed),
            (ASSET_LOCK_STUCK_REASON_FFI_NOT_CREDITED, .notCredited),
            (ASSET_LOCK_STUCK_REASON_FFI_OTHER, .other),
            (ASSET_LOCK_STUCK_REASON_FFI_BELOW_MINIMUM, .belowMinimum),
        ]
        for (native, expected) in cases {
            XCTAssertEqual(try AssetLockStuckReason.decode(native), expected)
        }
        XCTAssertEqual(cases.compactMap(\.1), AssetLockStuckReason.allCases)
        XCTAssertThrowsError(try AssetLockStuckReason.decode(AssetLockStuckReasonFFI(rawValue: 99)))
    }

    func testShouldPassEveryCallToTheNativeWallet() async throws {
        let outPoint = try XCTUnwrap(AssetLockBuiltOutPoint(rawBytes: Data(repeating: 1, count: 36)))
        for call in [
            { [wallet] in _ = try await wallet.unfinishedAssetLocks() },
            { [wallet] in _ = try await wallet.refreshUnfinishedAssetLocks() },
            { [wallet] in _ = try await wallet.assetLockStuckReason(of: outPoint) },
            { [wallet] in try await wallet.acknowledgeUnfinishedAssetLock(outPoint: outPoint) },
        ] as [@Sendable () async throws -> Void] {
            do {
                try await call()
                XCTFail("expected notFound")
            } catch PlatformWalletError.notFound {
            } catch {
                XCTFail("expected notFound, got \(error)")
            }
        }
    }

    /// The refresh and the giving up of a lock store what they change, so a
    /// manager that shuts down waits for them, and they are refused once that
    /// has begun. The list stores nothing and holds no admission.
    @MainActor
    func testShouldHoldTheManagersAdmissionForTheCallsThatStore() async throws {
        let outPoint = try XCTUnwrap(AssetLockBuiltOutPoint(rawBytes: Data(repeating: 1, count: 36)))
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        let manager = PlatformWalletManager.makeForTesting(
            handle: 0x7FFF_FE01,
            calls: PlatformWalletNativeTeardownCalls(
                spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
                dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok
            )
        )
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let wallet = ManagedPlatformWallet(
            handle: NULL_HANDLE, walletId: Data(repeating: 1, count: 32), manager: manager
        )

        _ = try? await wallet.unfinishedAssetLocks()
        XCTAssertEqual(admitted, [])
        _ = try? await wallet.refreshUnfinishedAssetLocks()
        XCTAssertEqual(admitted, ["refreshUnfinishedAssetLocks"])
        do {
            try await wallet.giveUpUnsentAssetLock(outPoint: outPoint)
            XCTFail("expected notFound")
        } catch PlatformWalletError.notFound {
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
        XCTAssertEqual(admitted, ["refreshUnfinishedAssetLocks", "giveUpUnsentAssetLock"])
        XCTAssertNoThrow(
            try manager.ensureSyncNativeOpAllowed("deleteWallet"), "the admission was not given back")

        await manager.shutdown()
        for call in [
            { _ = try await wallet.refreshUnfinishedAssetLocks() },
            { try await wallet.giveUpUnsentAssetLock(outPoint: outPoint) },
        ] as [@Sendable () async throws -> Void] {
            do {
                try await call()
                XCTFail("a call ran after shutdown")
            } catch PlatformWalletError.invalidHandle {
            } catch {
                XCTFail("expected the shutdown refusal, got \(error)")
            }
        }
        XCTAssertEqual(admitted.count, 2)
    }

    /// Another manager may hold the wallet's rows by then.
    func testShouldGiveUpNoLockOnceTheManagerIsGone() async throws {
        let outPoint = try XCTUnwrap(AssetLockBuiltOutPoint(rawBytes: Data(repeating: 1, count: 36)))
        do {
            try await wallet.giveUpUnsentAssetLock(outPoint: outPoint)
            XCTFail("a lock was given up without a manager")
        } catch PlatformWalletError.invalidHandle {
        } catch {
            XCTFail("expected invalidHandle, got \(error)")
        }
    }
}
