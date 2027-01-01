import Foundation
import DashSDKFFI

/// An asset lock for an identity's registration or top-up that nothing says
/// Platform used up, with what takes it further. Every field is Rust's; Swift
/// derives nothing from them and leaves no row out.
public struct UnfinishedAssetLock: Sendable, Equatable, Identifiable {
    /// What takes the lock further, as Rust decided it.
    public enum Action: Sendable, Equatable {
        /// Resume the registration at `identityIndex` with
        /// `ManagedPlatformWallet.resumeIdentityWithAssetLock`. When the lock
        /// already registered its identity, the resume returns that one and
        /// sends nothing.
        ///
        /// For a lock rebuilt from the chain, whose slot is not known, it is
        /// the lowest slot the wallet has free, the same for several such
        /// locks: read the list again before each resume.
        case registerIdentity(identityIndex: UInt32)
        /// Nothing: another identity is at `identityIndex`, the slot the lock
        /// registers. Do not resume it: Platform would refuse the registration
        /// and charge the lock for it.
        case registrationSlotTaken(identityIndex: UInt32)
        /// Resume the top-up, which pays `identityId` (32 bytes), with
        /// `ManagedPlatformWallet.resumeTopUpToRecordedRecipient`.
        case topUpIdentity(identityId: Data)
        /// Load the identity at `identityIndex` first: the lock tops it up,
        /// and the wallet does not hold it.
        case loadIdentity(identityIndex: UInt32)
        /// Assign the identity the top-up pays first, with
        /// `ManagedPlatformWallet.assignTopUpRecipient`: the lock records none.
        case assignRecipient
    }

    public let outPoint: AssetLockBuiltOutPoint
    public let fundingType: ManagedAssetLockManager.FundingType
    /// With `.recoveredFromChain` Platform may have used the lock, and no read
    /// has proved yet whether it did.
    public let status: ManagedAssetLockManager.AssetLockStatus
    public let amountDuffs: UInt64
    public let action: Action
    /// The user agreed to pay with a new lock although this one is unfinished
    /// (`ManagedPlatformWallet.acknowledgeUnfinishedAssetLock`), so it refuses
    /// no new payment until the wallet is loaded again.
    public let acknowledged: Bool

    public var id: AssetLockBuiltOutPoint { outPoint }

    public init(
        outPoint: AssetLockBuiltOutPoint,
        fundingType: ManagedAssetLockManager.FundingType,
        status: ManagedAssetLockManager.AssetLockStatus,
        amountDuffs: UInt64,
        action: Action,
        acknowledged: Bool = false
    ) {
        self.outPoint = outPoint
        self.fundingType = fundingType
        self.status = status
        self.amountDuffs = amountDuffs
        self.action = action
        self.acknowledged = acknowledged
    }
}

/// Why the wallet's last attempt to finish an asset lock left it without a
/// proof, as Rust decided it. Rust tries again by itself unless a case says
/// otherwise.
public enum AssetLockStuckReason: Sendable, Equatable, CaseIterable {
    /// There is no connection to the Core network yet.
    case notConnected
    /// Another confirmed transaction spends one of the lock's coins, so the
    /// lock may never confirm.
    case inputContested
    /// The transaction spends more inputs than Platform accepts, so it is not
    /// sent.
    case tooManyInputs
    /// The transaction could not be sent again, and whether an earlier send
    /// reached the network is not known.
    case sendUnconfirmed
    /// Platform would not credit what the lock pays, so Rust does not send it
    /// by itself. Only a resume the user asks for can.
    case notCredited
    /// The attempt failed otherwise.
    case other
    /// The lock holds less than a new identity needs now, so Rust does not
    /// send it, and keeps its coins for it. The user can give it up and have
    /// them back (`ManagedPlatformWallet.giveUpUnsentAssetLock`). Only a resume
    /// the user asks for, with keys the lock covers, sends it.
    case belowMinimum
}

/// What a refresh of the unfinished asset locks got no answer about. Both are
/// 0 when Platform answered for every lock.
public struct UnfinishedAssetLocksRefresh: Sendable, Equatable {
    /// Locks whose read failed, for a reason that can pass, such as no
    /// connection.
    public let readFailed: Int
    /// Locks whose state the network does not serve yet: its protocol version
    /// is below 16.
    public let notServed: Int

    public init(readFailed: Int, notServed: Int) {
        self.readFailed = readFailed
        self.notServed = notServed
    }
}

extension UnfinishedAssetLock {
    /// Copies a native row into Swift values. Returns `nil` for a funding
    /// type, a status or an action this build of the Swift layer has no case
    /// for, and for an all-zero outpoint.
    nonisolated static func decode(_ ffi: UnfinishedAssetLockFFI) -> UnfinishedAssetLock? {
        guard let outPoint = AssetLockBuiltOutPoint(reported: ffi.out_point),
              let fundingType = ManagedAssetLockManager.FundingType(rawValue: ffi.funding_type),
              let status = ManagedAssetLockManager.AssetLockStatus(rawValue: ffi.status)
        else { return nil }
        let action: Action
        switch ffi.action {
        case UNFINISHED_ASSET_LOCK_ACTION_FFI_REGISTER_IDENTITY:
            action = .registerIdentity(identityIndex: ffi.identity_index)
        case UNFINISHED_ASSET_LOCK_ACTION_FFI_REGISTRATION_SLOT_TAKEN:
            action = .registrationSlotTaken(identityIndex: ffi.identity_index)
        case UNFINISHED_ASSET_LOCK_ACTION_FFI_TOP_UP_IDENTITY:
            action = .topUpIdentity(identityId: withUnsafeBytes(of: ffi.identity_id) { Data($0) })
        case UNFINISHED_ASSET_LOCK_ACTION_FFI_LOAD_IDENTITY:
            action = .loadIdentity(identityIndex: ffi.identity_index)
        case UNFINISHED_ASSET_LOCK_ACTION_FFI_ASSIGN_RECIPIENT:
            action = .assignRecipient
        default:
            return nil
        }
        return UnfinishedAssetLock(
            outPoint: outPoint,
            fundingType: fundingType,
            status: status,
            amountDuffs: ffi.amount,
            action: action,
            acknowledged: ffi.acknowledged
        )
    }
}

extension AssetLockStuckReason {
    /// The native code as a Swift value, `nil` for "no reason". Throws
    /// `PlatformWalletError.deserialization` for a code this build of the
    /// Swift layer has no case for.
    nonisolated static func decode(_ ffi: AssetLockStuckReasonFFI) throws -> AssetLockStuckReason? {
        switch ffi {
        case ASSET_LOCK_STUCK_REASON_FFI_NONE: return nil
        case ASSET_LOCK_STUCK_REASON_FFI_NOT_CONNECTED: return .notConnected
        case ASSET_LOCK_STUCK_REASON_FFI_INPUT_CONTESTED: return .inputContested
        case ASSET_LOCK_STUCK_REASON_FFI_TOO_MANY_INPUTS: return .tooManyInputs
        case ASSET_LOCK_STUCK_REASON_FFI_SEND_UNCONFIRMED: return .sendUnconfirmed
        case ASSET_LOCK_STUCK_REASON_FFI_NOT_CREDITED: return .notCredited
        case ASSET_LOCK_STUCK_REASON_FFI_OTHER: return .other
        case ASSET_LOCK_STUCK_REASON_FFI_BELOW_MINIMUM: return .belowMinimum
        default: throw PlatformWalletError.deserialization("Unknown asset lock stuck reason")
        }
    }
}

extension ManagedPlatformWallet {
    /// Why the asset lock at `outPoint` still has no proof. Wraps
    /// `platform_wallet_asset_lock_stuck_reason`, which reads only what the
    /// wallet holds.
    ///
    /// Rust finishes a lock of any type that an earlier run of the app left
    /// `.built` or `.broadcast` by itself, from the moment the wallet is
    /// loaded: it sends the transaction and waits for the proof. `nil` when it
    /// knows of nothing wrong with the lock, so also for one it has not tried
    /// yet, one that waits for its proof, and one built since the wallet was
    /// loaded. The reason is not stored, and nothing announces a change: read
    /// it again while it is shown.
    public func assetLockStuckReason(
        of outPoint: AssetLockBuiltOutPoint
    ) async throws -> AssetLockStuckReason? {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> AssetLockStuckReason? in
            var native = OutPointFFI()
            withUnsafeMutableBytes(of: &native.txid) { _ = outPoint.txid.copyBytes(to: $0) }
            native.vout = outPoint.vout
            var reason = ASSET_LOCK_STUCK_REASON_FFI_NONE
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try platform_wallet_asset_lock_stuck_reason(handle, &native, &reason).check()
            }
            return try AssetLockStuckReason.decode(reason)
        }.value
    }

    /// The wallet's unfinished asset locks for an identity's registration or
    /// top-up, in the order of their outpoints, each with what takes it
    /// further. Wraps `platform_wallet_unfinished_asset_locks`: Rust decides
    /// which locks are listed, and it reads only what the wallet holds. Call
    /// `refreshUnfinishedAssetLocks` first to leave out the ones Platform has
    /// used.
    ///
    /// A lock that a registration or top-up running in this process is paying
    /// with is listed too, so an app leaves out the ones it is running.
    /// Throws `PlatformWalletError.deserialization` for a row this build
    /// cannot read, rather than leaving a lock out silently.
    public func unfinishedAssetLocks() async throws -> [UnfinishedAssetLock] {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> [UnfinishedAssetLock] in
            var rows: UnsafeMutablePointer<UnfinishedAssetLockFFI>?
            var count: UInt = 0
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try platform_wallet_unfinished_asset_locks(handle, &rows, &count).check()
            }
            defer { platform_wallet_unfinished_asset_locks_free(rows, count) }
            guard let rows, count > 0 else { return [] }
            return try UnsafeBufferPointer(start: rows, count: Int(count)).map { row in
                guard let lock = UnfinishedAssetLock.decode(row) else {
                    throw PlatformWalletError.deserialization(
                        "Unknown unfinished asset lock funding type, status or action"
                    )
                }
                return lock
            }
        }.value
    }

    /// Asks Platform about every unfinished asset lock of the wallet and
    /// stores what it proves: a used one leaves the list, and a
    /// `.recoveredFromChain` one that still holds value becomes
    /// `.chainLocked`. Wraps
    /// `platform_wallet_refresh_unfinished_asset_locks`, which sends no
    /// transition and needs no signer, so a used registration lock whose
    /// identity the wallet does not hold stays listed: its resume takes the
    /// identity in.
    ///
    /// It waits for the network, for as long as the SDK's timeouts when
    /// Platform does not answer. Success with a count in the result means that
    /// Platform gave no answer for that many locks, which stay as they were.
    ///
    /// It stores what it reads, so the call holds its manager's
    /// native-operation admission until Rust returned: the manager's
    /// `shutdown()` waits for it, `deleteWallet` refuses meanwhile, and once a
    /// shutdown has begun it throws `.invalidHandle`.
    public func refreshUnfinishedAssetLocks() async throws -> UnfinishedAssetLocksRefresh {
        let handle = self.handle
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("refreshUnfinishedAssetLocks")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) {
            [self] () -> UnfinishedAssetLocksRefresh in
            var refresh = UnfinishedAssetLocksRefreshFFI()
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try platform_wallet_refresh_unfinished_asset_locks(handle, &refresh).check()
            }
            return UnfinishedAssetLocksRefresh(
                readFailed: Int(refresh.read_failed),
                notServed: Int(refresh.not_served)
            )
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// Records that the user agreed to pay with a new asset lock although the
    /// one at `outPoint` is unfinished: a new registration or top-up is then
    /// no longer refused for this lock
    /// (`PlatformWalletError.unfinishedAssetLocks`). Wraps
    /// `platform_wallet_acknowledge_unfinished_asset_lock`.
    ///
    /// When the lock executes after all, both pay, so call this only after a
    /// warning that names it. The lock stays listed, with `acknowledged` set,
    /// and can still be resumed. It holds for this lock only, until the wallet
    /// is loaded again; nothing is stored or sent.
    ///
    /// Throws, with nothing recorded. The first two need opposite answers from
    /// the app:
    /// - `assetLockNotTracked`: pass over this lock and go on. The wallet does
    ///   not track it, or no refusal has named it since it was built or the
    ///   wallet was loaded: the warning was about an earlier lock at this
    ///   outpoint. The new payment is refused again when this one stands
    ///   against it.
    /// - `assetLockAlreadyConsumed`: stop, do not pay. The lock was used
    ///   meanwhile, so its payment may have gone through, and the wallet no
    ///   longer refuses a new one beside it. Tell the user, and pay only when
    ///   they confirm again. The lock keeps throwing this, so pass over it
    ///   then.
    /// - `invalidParameter`: the lock funds no registration or top-up of an
    ///   identity.
    public func acknowledgeUnfinishedAssetLock(outPoint: AssetLockBuiltOutPoint) async throws {
        let handle = self.handle
        try await Task.detached(priority: .userInitiated) { [self] in
            var native = Self.outPointFFI(txid: outPoint.txid, vout: outPoint.vout)
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try platform_wallet_acknowledge_unfinished_asset_lock(handle, &native).check()
            }
        }.value
    }

    /// Gives up the registration lock at `outPoint`, which Rust does not send
    /// because it is too small (`AssetLockStuckReason.belowMinimum`). It leaves
    /// the list, which is stored before this returns, and holds its coins no
    /// longer. One that is locked for another reason as well stays locked.
    /// Wraps `platform_wallet_give_up_unsent_asset_lock`.
    ///
    /// Call it only after the user confirmed it for this lock: nothing proves
    /// that it was never sent. If it was, the network refuses a payment made
    /// with the same coins, and the lock is listed again once Rust sees it.
    ///
    /// It stores what it changes, so the call holds its manager's
    /// native-operation admission until Rust returned, as
    /// `refreshUnfinishedAssetLocks` does. Once a shutdown has begun, and once
    /// the manager is gone, it throws `.invalidHandle`: another manager may
    /// hold the wallet's rows by then.
    ///
    /// Throws. The wallet still tracks the lock, if it did, and keeps its coins:
    /// - `assetLockNotTracked`: the wallet does not track the lock.
    /// - `invalidParameter`: Rust does not leave it unsent. It may still pay,
    ///   or has paid. Read the list and the reason again.
    /// - The store's error when it did not take the removal. When the store could
    ///   not settle it, a restart may find the lock gone all the same. Call this
    ///   again to settle it.
    public func giveUpUnsentAssetLock(outPoint: AssetLockBuiltOutPoint) async throws {
        let handle = self.handle
        // Held strongly for the call, so the manager outlives the finish.
        guard let manager else {
            throw PlatformWalletError.invalidHandle(
                "the manager of this wallet is gone; giveUpUnsentAssetLock rejected")
        }
        try await manager.admitNativeOp("giveUpUnsentAssetLock")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) { [self] in
            var native = Self.outPointFFI(txid: outPoint.txid, vout: outPoint.vout)
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try platform_wallet_give_up_unsent_asset_lock(handle, &native).check()
            }
        }.result
        await manager.finishNativeOp()
        try outcome.get()
    }
}
