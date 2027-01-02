import Foundation
import DashSDKFFI

/// Thrown by `shieldedIdentityCreateFromPool` when the Type-20
/// transition may have reached a node (a broadcast a node accepted, a
/// send attempt that may have delivered it, a node's refusal or verdict),
/// its result is not proved, and a direct fetch of the derived id also
/// came back empty (the Rust side already retried).
///
/// This is NOT a registration failure: the identity may already exist
/// on chain or may still be created (its result is not proved, e.g. after
/// a transient DAPI/proof error or a node's refusal). The caller MUST hold
/// the slot against re-submission and surface the pending identity
/// rather than treating it as unregistered — re-registering the same
/// keys while the identity is live would fail the registered-key-hash
/// stateful check and burn the funds. The note reservations were
/// intentionally left in place wallet-side; a sync that does not show
/// the spend yet does not prove it failed.
///
/// `identityId` is the 32-byte derived id the FFI filled into
/// `outIdentityId` on this specific result code (valid, deterministic
/// in the spent notes). `message` is the Rust-supplied diagnostic.
/// `payment` is Rust's class of the failure, read from the result like
/// `PlatformWalletError.payment` (`.maybeSent` for this outcome); `nil` when
/// the result carried none.
/// `consensusError` is set when the only node the create was sent to refused
/// it: the reason to show, and that node's word rather than a proof.
public struct ShieldedIdentityCreateUnconfirmedError: LocalizedError {
    public let identityId: Data
    public let message: String
    public var consensusError: PlatformConsensusError? = nil
    public let payment: PlatformPaymentClass?
    public var errorDescription: String? { message }

    /// Whether the identity create may have left the wallet, as Rust
    /// classified it; see `payment`.
    public var delivery: PlatformPaymentDelivery? { payment?.delivery }

    /// Whether the wallet allows running the create again, as Rust decided
    /// it; `false` when unclassified.
    public var isRetryable: Bool { payment?.isRetryable ?? false }
}

/// Per-wallet outcome from a completed shielded sync pass.
///
/// Mirrors the Rust-side
/// [`ShieldedSyncWalletResultFFI`](https://github.com/dashpay/platform/blob/v4.0-dev/packages/rs-platform-wallet-ffi/src/shielded_types.rs)
/// with three states:
///
/// - `success == true`: sync succeeded; the numeric counters are
///   meaningful and `errorMessage` is `nil`.
/// - `skipped == true`: the wallet has no bound shielded sub-wallet
///   so the pass passed it over; both `success` and `errorMessage`
///   are vacuous.
/// - both flags `false` and `errorMessage != nil`: the sync itself
///   failed.
public struct ShieldedWalletSyncResult: Sendable {
    public let walletId: Data
    public let success: Bool
    public let skipped: Bool
    /// `true` when `success` is true but the Rust pass was
    /// short-circuited by the caught-up cooldown — no SDK fetch
    /// / trial-decrypt / nullifier scan / balance read ran.
    /// When this flag is set, every numeric field on this
    /// struct (`newNotes`, `totalScanned`, `newlySpent`,
    /// `balance`) is zero — hosts should preserve their cached
    /// balance and counters rather than apply the payload.
    /// `false` for any pass that actually walked Platform.
    public let cooldownSkip: Bool
    public let newNotes: UInt32
    public let totalScanned: UInt64
    public let newlySpent: UInt32
    public let balance: UInt64
    public let errorMessage: String?

    init(ffi: ShieldedSyncWalletResultFFI) {
        var walletId = ffi.wallet_id
        self.walletId = withUnsafeBytes(of: &walletId) { Data($0) }
        self.success = ffi.success
        self.skipped = ffi.skipped
        self.cooldownSkip = ffi.cooldown_skip
        self.newNotes = ffi.new_notes
        self.totalScanned = ffi.total_scanned
        self.newlySpent = ffi.newly_spent
        self.balance = ffi.balance
        self.errorMessage = ffi.error_message.map { String(cString: $0) }
    }
}

/// One shielded sync pass dispatched from the Rust coordinator.
public struct ShieldedSyncEvent: Sendable {
    public let syncUnixSeconds: UInt64
    public let walletResults: [ShieldedWalletSyncResult]

    public func result(for walletId: Data) -> ShieldedWalletSyncResult? {
        walletResults.first { $0.walletId == walletId }
    }
}

/// The shielded spend a `ShieldedSpendPlan` plans, numbered as the FFI's
/// `kind` byte numbers it (`3`, the shield from an identity, spends no notes).
public enum ShieldedSpendKind: UInt8, Sendable {
    case transfer = 0
    case unshield = 1
    case withdrawal = 2
    case identityTopUp = 4
}

/// What a planned shielded spend sends: an exact amount with the fee on top,
/// or the most the largest notes can send after their fee: largest first, at
/// most as many notes as one transition spends, a note joining only when it
/// adds more than the fee it costs (a withdrawal sweep is also capped at the
/// maximum withdrawal); notes left out stay unspent.
public enum ShieldedSpendAmount: Sendable, Equatable {
    case exact(UInt64)
    case sweepAll
}

/// A shielded spend planned before it is confirmed
/// (`PlatformWalletManager.shieldedPlanSpend`): the notes Rust would select
/// now, by count, digest and nullifiers, and their exact fee. All amounts are credits.
/// Pass it as `plan:` to the spend to run exactly this plan; the spend throws
/// `PlatformWalletError.shieldedPlanChanged` when the notes moved since.
public struct ShieldedSpendPlan: Sendable, Equatable {
    public let kind: ShieldedSpendKind
    /// The Core fee rate (duffs/byte) a withdrawal plan was made at, `0` for
    /// the other kinds. Pass it as `coreFeePerByte` to the withdrawal's
    /// `plan:` overload: another rate throws `shieldedPlanChanged`.
    public let coreFeePerByte: UInt32
    /// What the spend reserves for the recipient: the amount sent, or for a
    /// withdrawal the reserve for Core, of which the Core fee is taken.
    public let amount: UInt64
    /// What the recipient receives: `amount`, except for a withdrawal, where
    /// it is a quote at the plan's protocol version of the output the protocol
    /// pays: `amount` truncated to whole duffs at versions 12 and 13, minus the
    /// Core fee as well from 14. The spend checks `amount` and `fee`, not this:
    /// a withdrawal still queued when a later version pools it is paid at that
    /// version.
    public let recipientAmount: UInt64
    /// The exact fee for the selected notes.
    public let fee: UInt64
    /// The sum of the selected notes.
    public let totalInput: UInt64
    /// What leaves the pool: `amount + fee` (any rest returns as change).
    public let totalDebited: UInt64
    public let noteCount: UInt32
    /// 32 bytes naming the selection; opaque to the host.
    public let digest: Data
    /// The nullifiers of the selected notes, 32 bytes each, sorted and without
    /// repeats. A spend run with this plan that records a History row records it
    /// with this set, in any order. The set does not identify that row: a spend
    /// refused before its transition is built records none, any other spend can
    /// select the same notes, and a row a sync derives from the chain lists only
    /// the inputs it can link, together with those of other spends in its batch,
    /// and can be a spend made elsewhere with the same seed.
    public let nullifiers: [Data]
}

extension ShieldedSpendPlan {
    init(ffi: ShieldedSpendPlanFFI) throws {
        guard let kind = ShieldedSpendKind(rawValue: ffi.kind) else {
            throw PlatformWalletError.deserialization(
                "unknown shielded spend plan kind \(ffi.kind)"
            )
        }
        let noteCount = Int(ffi.note_count)
        let nullifiers: [Data] = try withUnsafeBytes(of: ffi.nullifiers) { raw in
            guard noteCount <= raw.count / 32 else {
                throw PlatformWalletError.deserialization(
                    "shielded spend plan names \(noteCount) notes, more than it carries"
                )
            }
            return (0..<noteCount).map { Data(raw[($0 * 32)..<(($0 + 1) * 32)]) }
        }
        self.init(
            kind: kind,
            coreFeePerByte: ffi.core_fee_per_byte,
            amount: ffi.amount,
            recipientAmount: ffi.recipient_amount,
            fee: ffi.fee,
            totalInput: ffi.total_input,
            totalDebited: ffi.total_debited,
            noteCount: ffi.note_count,
            digest: withUnsafeBytes(of: ffi.digest) { Data($0) },
            nullifiers: nullifiers
        )
    }
}

/// Run `body` with a pointer to `plan`'s 32-byte digest, or `nil` with no
/// plan; a digest of any other length throws before any FFI call.
func withPlanDigest<R>(
    _ plan: ShieldedSpendPlan?,
    _ body: (UnsafePointer<UInt8>?) throws -> R
) throws -> R {
    guard let plan else { return try body(nil) }
    guard plan.digest.count == 32 else {
        throw PlatformWalletError.invalidParameter(
            "plan digest must be exactly 32 bytes"
        )
    }
    return try plan.digest.withUnsafeBytes { raw in
        guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
            throw PlatformWalletError.invalidParameter("plan digest baseAddress is nil")
        }
        return try body(ptr)
    }
}

/// The native shield-from-identity-to-recipient call, its
/// `_with_wait_result` form, whose last argument is the evidence slot (null
/// for the plain wrapper); injectable through
/// `PlatformWalletManager.nativeShieldFromIdentityToRecipientCall`.
typealias ShieldFromIdentityToRecipientCall = @Sendable (
    Handle, UnsafePointer<UInt8>, UInt32, UnsafePointer<UInt8>, UnsafePointer<UInt8>,
    UInt64, UnsafePointer<CChar>?, OpaquePointer, UnsafeMutablePointer<UInt64>,
    UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> PlatformWalletFFIResult

/// Which token pool spend a `shieldedTokenSpendPreview` asks about. Mirrors
/// the Rust `TokenPoolSpendKind`; the raw value is the FFI `kind` byte.
public enum ShieldedTokenPoolSpendKind: UInt8, Sendable {
    /// `shieldedTokenTransfer` (type 26): the tokens move within the pool.
    case shieldedTransfer = 0
    /// `shieldedTokenUnshield` (type 27): the tokens leave the pool into an
    /// identity's token balance.
    case unshield = 1
}

/// What a token pool spend would take from an account's notes, as Rust
/// chooses them (`shieldedTokenSpendPreview`). Mirrors the Rust
/// `ShieldedTokenSpendPreview`; every value is Rust's.
public struct ShieldedTokenSpendPreview: Sendable, Hashable {
    /// The token notes the spend would spend.
    public let tokenNotes: UInt32
    /// The credit pool notes that would pay its fee.
    public let feeNotes: UInt32
    /// The fee, in credits, paid from the credit pool.
    public let fee: UInt64

    public init(tokenNotes: UInt32, feeNotes: UInt32, fee: UInt64) {
        self.tokenNotes = tokenNotes
        self.feeNotes = feeNotes
        self.fee = fee
    }
}

/// One account's tokens in one token shielded pool a wallet watches, as the
/// local scan knows them. Mirrors the Rust `ShieldedTokenPoolBalance`
/// (`ShieldedTokenPoolBalanceFFI` across the FFI); every value is Rust's,
/// copied as is. `shieldedTokenPoolBalances(walletId:)` lists them, one per
/// watched pool and bound account.
public struct ShieldedTokenPoolBalance: Sendable, Hashable {
    /// The watched token's 32-byte id.
    public let tokenId: Data
    /// The 32-byte id of the contract that defines the token.
    public let dataContractId: Data
    /// The token's position in its contract.
    public let tokenContractPosition: UInt16
    /// The Orchard account the notes belong to.
    public let accountIndex: UInt32
    /// The value of the account's unspent notes in the pool that no spend in
    /// flight holds, in the token's smallest unit: what a token pool spend
    /// can use now. Covers exactly the `scannedNoteCount` notes checked.
    public let balance: UInt64
    /// How many notes make up `balance`.
    public let unspentNoteCount: UInt32
    /// The value of the account's unspent notes a spend in flight holds (a
    /// submitted `shieldedTokenTransfer`), in the token's smallest unit. They
    /// leave when a shielded sync sees them spent, or return to `balance` if
    /// the spend can no longer execute. Not part of `balance`.
    public let reservedBalance: UInt64
    /// How many of the pool's notes, from the first without a gap, were
    /// checked for this account; `nil` before the first scan reached it.
    public let scannedNoteCount: UInt64?
    /// The highest note count a page of the pool's scans has proved; `nil`
    /// before any. A scan answered by a lagging node never lowers it, and it
    /// does not mean the scan covered it: `scannedNoteCount` is what was
    /// checked.
    public let poolNoteCount: UInt64?
    /// The highest height a page of the pool's scans was proven at; `nil`
    /// before any. It does not by itself certify that a scan reached the
    /// pool's end.
    public let scannedHeight: UInt64?
    /// Why the last scan of the pool stopped early, if it did. The next
    /// chunk read clears it.
    public let lastError: String?

    public init(
        tokenId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        accountIndex: UInt32,
        balance: UInt64,
        unspentNoteCount: UInt32,
        reservedBalance: UInt64 = 0,
        scannedNoteCount: UInt64?,
        poolNoteCount: UInt64?,
        scannedHeight: UInt64?,
        lastError: String?
    ) {
        self.tokenId = tokenId
        self.dataContractId = dataContractId
        self.tokenContractPosition = tokenContractPosition
        self.accountIndex = accountIndex
        self.balance = balance
        self.unspentNoteCount = unspentNoteCount
        self.reservedBalance = reservedBalance
        self.scannedNoteCount = scannedNoteCount
        self.poolNoteCount = poolNoteCount
        self.scannedHeight = scannedHeight
        self.lastError = lastError
    }

    /// Copy a Rust-owned row. Each `has_*` flag gates its value: a `false`
    /// flag becomes `nil`, never the zero the C struct holds. Must run while
    /// the Rust allocation is alive: the error string is copied, not kept.
    init(ffi: ShieldedTokenPoolBalanceFFI) {
        var tokenId = ffi.token_id
        var contractId = ffi.data_contract_id
        self.init(
            tokenId: withUnsafeBytes(of: &tokenId) { Data($0) },
            dataContractId: withUnsafeBytes(of: &contractId) { Data($0) },
            tokenContractPosition: ffi.token_contract_position,
            accountIndex: ffi.account_index,
            balance: ffi.balance,
            unspentNoteCount: ffi.unspent_note_count,
            reservedBalance: ffi.reserved_balance,
            scannedNoteCount: ffi.has_scanned_note_count ? ffi.scanned_note_count : nil,
            poolNoteCount: ffi.has_pool_note_count ? ffi.pool_note_count : nil,
            scannedHeight: ffi.has_scanned_height ? ffi.scanned_height : nil,
            lastError: ffi.last_error.map { String(cString: $0) }
        )
    }
}

extension PlatformWalletManager {
    /// Shutdown leaves the handle live for admitted operations after its
    /// early shielded stop. Do not restart or mutate that lifecycle while
    /// the main actor is reentrant during the drain.
    private func ensureShieldedLifecycleAllowed(_ name: String) throws {
        try ensureConfigured()
        guard !shutdownRequested else {
            throw PlatformWalletError.invalidHandle(
                "manager shutdown is in progress; \(name) rejected")
        }
    }

    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight. The main actor is free during that stop, so a shielded call
    /// issued meanwhile would otherwise restart the loop the stop is
    /// cancelling, start a pass that outlives it, or block the main thread on
    /// the same drain.
    func ensureNoShieldedStopInFlight(before operation: String) throws {
        guard shieldedStopsInFlight == 0 else {
            throw PlatformWalletError.walletOperation(
                "Shielded sync stop in progress; await stopShieldedSync() before \(operation)")
        }
    }

    func handleShieldedSyncCompleted(_ event: ShieldedSyncEvent, generation: UInt64) {
        // Drop a trailing event that the Rust drain already dispatched but
        // the main actor only delivers after the stop returned. The FFI
        // callback snapshots `shieldedSyncGeneration` at enqueue time; a
        // stop bumps the counter, so a stale event's snapshot no
        // longer matches and is dropped — even if a restart happened in the
        // same actor turn (the restart does not reset the counter). Shutdown
        // suppresses callbacks immediately, while leaving the generation
        // valid until admitted local reads finish their MainActor delivery.
        guard !shutdownRequested, generation == shieldedSyncGeneration.current() else { return }
        // The main actor is free while an async stop drains, so a completion
        // of the pass being stopped arrives with a current generation. Hold
        // it for the stop to settle (`shieldedCompletionHeldByStop`): dropped
        // if the stop drains that pass, published if the stop times out and
        // the pass keeps running.
        if shieldedStopsInFlight > 0 {
            shieldedCompletionHeldByStop = (event, generation)
            return
        }
        lastShieldedSyncEvent = event
        // A completed pass means the per-chunk progress counter for
        // this pass is no longer meaningful — clear so the next pass
        // starts from nil. Also matches the false→true edge UI gating
        // in ShieldedService's currentSyncElapsed timer.
        resetCurrentShieldedProgress()
    }

    /// Clear the four per-pass live-progress mirrors so the next pass
    /// starts from nil. Routed through by every path that ends a pass:
    /// the normal completion (`handleShieldedSyncCompleted`) plus the
    /// `stopShieldedSync()` path that suppresses the trailing completion
    /// event — without this, a pass stopped mid-flight would leave the
    /// last published `currentShielded*` values visible (stale UI)
    /// between passes. Main-actor-isolated like every other member of this `@MainActor` class.
    private func resetCurrentShieldedProgress() {
        currentShieldedSyncScanned = nil
        currentShieldedSyncBlockHeight = nil
        currentShieldedTreeCommitted = nil
        currentShieldedTreeTotal = nil
    }

    /// Per-chunk progress callback. Fires once per ~2048 notes
    /// processed during a cold sync; bridged here from the C
    /// trampoline `shieldedSyncProgressCallback`. Cheap publish; UI
    /// gets it through ShieldedService.
    ///
    /// Generation-guarded like `handleShieldedSyncCompleted`: a stale
    /// progress hop delivered after a stop bumped the generation
    /// must be dropped so it can't re-publish phantom progress over the
    /// `resetCurrentShieldedProgress()` mirrors the stop just reset.
    /// Dropped outright while an async stop is in flight, for the same
    /// reason.
    func handleShieldedSyncProgress(
        cumulativeScanned: UInt64,
        blockHeight: UInt64,
        generation: UInt64
    ) {
        guard !shutdownRequested, shieldedStopsInFlight == 0,
              generation == shieldedSyncGeneration.current() else { return }
        currentShieldedSyncScanned = cumulativeScanned
        currentShieldedSyncBlockHeight = blockHeight
    }

    /// Per-batch tree-progress callback — the "checked /
    /// committed-to-tree" signal. Fires once per committed batch as
    /// commitments are appended to the local Orchard tree; bridged
    /// here from the C trampoline `shieldedTreeProgressCallback`.
    /// `total == 0` means the on-chain total is indeterminate. Cheap
    /// publish; UI gets it through ShieldedService.
    ///
    /// Generation-guarded like `handleShieldedSyncCompleted`: a stale
    /// tree-progress hop delivered after a stop bumped the
    /// generation must be dropped so it can't re-publish phantom progress
    /// over the `resetCurrentShieldedProgress()` mirrors the stop
    /// just reset. Dropped outright while an async stop is in flight, for
    /// the same reason.
    func handleShieldedTreeProgress(
        committed: UInt64,
        total: UInt64,
        generation: UInt64
    ) {
        guard !shutdownRequested, shieldedStopsInFlight == 0,
              generation == shieldedSyncGeneration.current() else { return }
        currentShieldedTreeCommitted = committed
        currentShieldedTreeTotal = total
    }

    /// Bind `walletId`'s multi-account shielded sub-wallet to the
    /// `PlatformWallet` — from viewing keys the persister already
    /// holds when possible, deriving from the mnemonic only when it
    /// doesn't.
    ///
    /// `accounts` is the list of ZIP-32 account indices to bind.
    /// Pass `[0]` for the single-account default; pass
    /// `[0, 1, …]` to bind multiple accounts up front. Each entry
    /// produces an independent FVK / IVK / OVK / default address;
    /// notes are scoped per-`(walletId, accountIndex)` inside the
    /// store. Must be non-empty and at most 64 entries.
    ///
    /// The resolver does NOT fire on the common path: when every
    /// requested account has a persisted viewing key (written by the
    /// first seed-backed bind into `PersistentShieldedViewingKey`
    /// rows), Rust rebinds from those rows and the mnemonic is never
    /// read. Only when a row is missing (first bind after create /
    /// import) does the resolver fire — exactly once, with the
    /// mnemonic and derived seed in zeroized Rust-side buffers,
    /// scrubbed before this call returns.
    ///
    /// Idempotent: calling again replaces the previously-bound
    /// shielded wallet.
    ///
    /// **Prerequisite**: [`configureShielded(dbPath:)`] must have
    /// been called on this manager first — the per-network
    /// SQLite handle is opened there. `bindShielded` reuses it
    /// across every wallet.
    ///
    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight: a first registration or a changed account set takes the
    /// shielded store lock, and would wait on the calling thread for the
    /// pass that stop is draining.
    public func bindShielded(
        walletId: Data,
        resolver: MnemonicResolver,
        accounts: [UInt32] = [0]
    ) throws {
        try ensureShieldedLifecycleAllowed("bindShielded")
        try ensureNoShieldedStopInFlight(before: "binding a shielded wallet")
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard !accounts.isEmpty else {
            throw PlatformWalletError.invalidParameter(
                "accounts must be non-empty"
            )
        }
        guard accounts.count <= 64 else {
            throw PlatformWalletError.invalidParameter(
                "accounts must contain at most 64 entries"
            )
        }
        guard let resolverHandle = resolver.handle else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        try withShieldedLocalBalanceBind {
            try walletId.withUnsafeBytes { walletIdRaw in
                guard let walletIdPtr = walletIdRaw.baseAddress?
                    .assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                try accounts.withUnsafeBufferPointer { accountsBuf in
                    guard let accountsPtr = accountsBuf.baseAddress else {
                        throw PlatformWalletError.invalidParameter(
                            "accounts baseAddress is nil"
                        )
                    }
                    try platform_wallet_manager_bind_shielded(
                        handle,
                        walletIdPtr,
                        resolverHandle,
                        accountsPtr,
                        UInt(accountsBuf.count)
                    ).check()
                }
            }
        }
    }

    /// Prepare the dedicated shielded account of the wallet-owned identity
    /// `identityId` on `walletId` and return the account's default 43-byte
    /// raw Orchard address. Publishes nothing and moves no funds.
    ///
    /// Rust proves the identity's slot with the seed `resolver` supplies,
    /// binds the identity's account next to the wallet's bound accounts,
    /// persists its viewing key and records the preparation for this
    /// session. A contact request sent afterwards carries the sender's
    /// per-contact shielded address only once this preparation stands.
    /// Repeated calls are idempotent.
    ///
    /// **Prerequisite**: [`bindShielded(walletId:resolver:accounts:)`] on
    /// this manager. The resolver fires on every call; the mnemonic and
    /// derived seed live in zeroized Rust-side buffers and are scrubbed
    /// before the native call returns.
    ///
    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight, as `bindShielded` does: the preparation is a bind. From the
    /// native call it throws `identityNotFound` when the wallet holds no
    /// identity `identityId`, `shieldedRecoveryCorrupted` or
    /// `shieldedRecoveryKeysRequired` when the bind meets unusable persisted
    /// shielded state, and `walletOperation` for every other failure (an
    /// unbound wallet, a seed that does not derive the identity's key), with
    /// the wallet's reason in the message.
    public func prepareShieldedIdentityAddress(
        walletId: Data,
        identityId: Data,
        resolver: MnemonicResolver
    ) async throws -> Data {
        try ensureShieldedLifecycleAllowed("prepareShieldedIdentityAddress")
        try ensureNoShieldedStopInFlight(before: "preparing an identity shielded account")
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard let resolverHandle = resolver.handle else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }
        // Counted as the other native manager operations are, so a teardown
        // waits for this call to return before it frees the manager.
        try admitNativeOp("prepareShieldedIdentityAddress")
        defer { finishNativeOp() }
        let handle = self.handle
        do {
            let address = try await Task.detached(priority: .userInitiated) { () -> Data in
                // Guaranteed keepalive of the resolver across the FFI call,
                // whose vtable callback fires during it: same rationale as
                // `shieldedTransfer`.
                try withExtendedLifetime(resolver) {
                    var bytes = [UInt8](repeating: 0, count: 43)
                    try walletId.withUnsafeBytes { widRaw in
                        guard let widPtr = widRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "walletId baseAddress is nil"
                            )
                        }
                        try identityId.withUnsafeBytes { idRaw in
                            guard let idPtr = idRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "identityId baseAddress is nil"
                                )
                            }
                            try bytes.withUnsafeMutableBufferPointer { outBuf in
                                guard let outPtr = outBuf.baseAddress else {
                                    throw PlatformWalletError.invalidParameter(
                                        "prepareShieldedIdentityAddress out buffer baseAddress is nil"
                                    )
                                }
                                try platform_wallet_manager_prepare_shielded_identity_address(
                                    handle,
                                    widPtr,
                                    resolverHandle,
                                    idPtr,
                                    outPtr
                                ).check()
                            }
                        }
                    }
                    return Data(bytes)
                }
            }.value
            // The preparation can add an account to the bound set, so a local
            // balance snapshot read across it is obsolete, as after a bind.
            shieldedLocalBalanceBindGeneration.bump()
            return address
        } catch {
            shieldedLocalBalanceGeneration.bump()
            throw error
        }
    }

    /// Configure the network-scoped shielded coordinator. Opens
    /// the per-network commitment-tree SQLite file at `dbPath`
    /// and installs a single shared handle every subsequent
    /// [`bindShielded`] call reuses.
    ///
    /// Must be called once before any `bindShielded` on this
    /// manager. Idempotent: a second call with the same `dbPath`
    /// is a no-op; a second call with a different `dbPath`
    /// throws — the SQLite handle is opened once per manager and
    /// can't be repointed mid-flight.
    ///
    /// The same file keeps the atomic batches the manager's wallets
    /// sign. From this call on `executeBatch`, `listPendingBatches`,
    /// `retryPendingBatch` and `resolvePendingBatch` work for every
    /// wallet of the manager, the ones created or loaded later
    /// included, with no `bindShielded` and no seed. Before it they
    /// throw `.pendingBatchStoreUnavailable` (code 110).
    public func configureShielded(dbPath: String) throws {
        try ensureShieldedLifecycleAllowed("configureShielded")
        try dbPath.withCString { dbPathPtr in
            try platform_wallet_manager_configure_shielded(handle, dbPathPtr).check()
        }
    }

    /// Start the shielded sync coordinator's background loop.
    ///
    /// Wallets that have not yet been bound via [`bindShielded`] are
    /// emitted as `skipped` results on every pass — the host can
    /// call `bindShielded` later and the loop will pick the binding
    /// up on its next tick.
    ///
    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight, instead of restarting the loop that stop is cancelling.
    public func startShieldedSync(intervalSeconds: UInt64? = nil) throws {
        try ensureShieldedLifecycleAllowed("startShieldedSync")
        try ensureNoShieldedStopInFlight(before: "starting shielded sync")

        if let intervalSeconds {
            try setShieldedSyncInterval(seconds: intervalSeconds)
        }
        // No generation reset needed: events emitted by this new run
        // snapshot the current generation, so they pass the guard. A
        // trailing event from a prior, stopped run still carries the older
        // generation and is dropped.
        try platform_wallet_manager_shielded_sync_start(handle).check()
    }

    /// Stop the shielded sync loop, waiting on the calling thread.
    ///
    /// The native stop cancels the loop and the pass in flight, then waits
    /// up to 10 s (the Rust coordinator's drain budget) for that pass to
    /// stop at its next checkpoint; a scan cut short publishes nothing and
    /// the next pass re-walks from the last completed watermark. On the
    /// main actor the wait freezes the UI for as long; the async overload
    /// runs the same stop off the main thread. If the pass does not drain
    /// in time (it is wedged in a host persister, or in a broadcast the
    /// SDK is still retrying) this throws `shutdownIncomplete`, before
    /// bumping the generation.
    ///
    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight: this stop would wait on the same drain on the calling thread.
    public func stopShieldedSync() throws {
        try ensureShieldedLifecycleAllowed("stopShieldedSync")
        try ensureNoShieldedStopInFlight(before: "a blocking stopShieldedSync()")
        try platform_wallet_manager_shielded_sync_stop(handle).check()
        // The Rust drain returned; bump the generation so any trailing
        // completion event the main actor delivers after this point is
        // dropped (its snapshot predates this bump).
        shieldedSyncGeneration.bump()
        // The dropped completion would normally clear the per-pass
        // progress mirrors; do it here so a pass stopped mid-flight
        // doesn't leave stale `currentShielded*` values on the UI.
        resetCurrentShieldedProgress()
    }

    /// Off-main variant of [`stopShieldedSync()`]: the same native stop, run
    /// on [`shieldedStopQueue`] instead of the calling thread. In an `async`
    /// context overload resolution prefers this variant; sync contexts keep
    /// the blocking one.
    ///
    /// The native stop cancels the loop at once, so no new pass starts, and
    /// cancels the pass in flight, which stops at its next checkpoint and
    /// publishes nothing; the stop waits up to 10 s for it to do so. If it
    /// does not drain in time (wedged in a host persister, or in a broadcast
    /// the SDK is still retrying) this throws `shutdownIncomplete`, and the
    /// pass keeps running: it can still persist what it finds and deliver
    /// its events after this returns.
    ///
    /// Events: while the stop is in flight, progress events that reach the
    /// main actor are dropped, and a completion is held
    /// ([`shieldedCompletionHeldByStop`]). A stop that drains the pass bumps
    /// the generation and clears the progress mirrors, which drops the held
    /// completion and the events that pass dispatched but the main actor only
    /// delivers afterwards. A stop that times out leaves the generation and
    /// the mirrors alone, like the blocking overload, and publishes the held
    /// completion: the pass keeps running, and its events are real data. A
    /// stop that finishes while [`shutdown()`] is draining admitted
    /// operations also leaves the generation alone: the bump would cancel the
    /// local balance reads that drain waits for, and shutdown bumps the
    /// generation itself afterwards.
    ///
    /// Cancelling the calling task does not abort the stop. The native call
    /// cannot be interrupted, so the caller keeps waiting for its result, and
    /// the steps after it still run.
    ///
    /// Admitted like the other async native entry points: `shutdown()` waits
    /// for an in-flight stop before destroying the handle, and a stop
    /// requested once a shutdown has begun throws `invalidHandle` before any
    /// native work. While the stop is in flight:
    /// - [`startShieldedSync(intervalSeconds:)`], [`syncShieldedNow()`],
    ///   [`syncShieldedWalletNow(walletId:)`], the blocking stop and
    ///   [`bindShielded(walletId:resolver:accounts:)`] throw
    ///   `walletOperation`;
    /// - the synchronous native operations that refuse to run beside an
    ///   admitted async operation (wallet create, load and delete) throw
    ///   `invalidHandle`;
    /// - the native call holds the FFI handle registry's read guard for the
    ///   whole drain, as the native SPV stop does.
    public func stopShieldedSync() async throws {
        try ensureShieldedLifecycleAllowed("stopShieldedSync")
        // Admission and the in-flight count change on the main actor with no
        // suspension in between, so neither `shutdown()`'s drain nor the
        // event handlers can miss this stop.
        try admitNativeOp("stopShieldedSync")
        defer { finishNativeOp() }
        shieldedStopsInFlight += 1
        defer { shieldedStopsInFlight -= 1 }

        let h = handle
        let stop = nativeTeardownCalls.shieldedSyncStop
        // Map the result on the queue: the raw result's Rust-owned message
        // never crosses the continuation.
        let (failure, milliseconds): (PlatformWalletError?, Int) = await withCheckedContinuation { continuation in
            shieldedStopQueue.async {
                let started = CFAbsoluteTimeGetCurrent()
                let result = PlatformWalletResult(stop(h))
                let milliseconds = Int((CFAbsoluteTimeGetCurrent() - started) * 1000)
                continuation.resume(
                    returning: (result.isSuccess ? nil : PlatformWalletError(result: result), milliseconds))
            }
        }
        SDKLogger.event(
            "shielded_sync_stop_completed",
            category: .lifecycle,
            severity: failure == nil ? .info : .warning,
            fields: ["duration_ms": .integer(Int64(milliseconds))],
            error: failure
        )
        // Same main-actor turn as the deferred in-flight release, so no
        // event of the drained pass can land between the two.
        if failure == nil, !shutdownRequested {
            shieldedSyncGeneration.bump()
            resetCurrentShieldedProgress()
        }
        // The last stop in flight settles the held completion: stale after
        // the bump above, still current after a timeout.
        if shieldedStopsInFlight == 1, let held = shieldedCompletionHeldByStop {
            shieldedCompletionHeldByStop = nil
            if !shutdownRequested, held.generation == shieldedSyncGeneration.current() {
                lastShieldedSyncEvent = held.event
                resetCurrentShieldedProgress()
            }
        }
        if let failure {
            throw failure
        }
    }

    public func isShieldedSyncRunning() throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        var running = false
        try platform_wallet_manager_shielded_sync_is_running(handle, &running).check()
        return running
    }

    public func isShieldedSyncing() throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        return try Self.readIsShieldedSyncing(handle)
    }

    /// The native read behind [`isShieldedSyncing()`] (an atomic load,
    /// never parks); also what the progress poller runs.
    nonisolated static func readIsShieldedSyncing(_ handle: Handle) throws -> Bool {
        var syncing = false
        try platform_wallet_manager_shielded_sync_is_syncing(handle, &syncing).check()
        return syncing
    }

    public func lastShieldedSyncUnixSeconds() throws -> UInt64 {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        var lastSync: UInt64 = 0
        try platform_wallet_manager_shielded_sync_last_sync_unix_seconds(handle, &lastSync).check()
        return lastSync
    }

    public func setShieldedSyncInterval(seconds: UInt64) throws {
        try ensureShieldedLifecycleAllowed("setShieldedSyncInterval")
        try platform_wallet_manager_shielded_sync_set_interval(handle, seconds).check()
    }

    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight: once the stop's drain succeeds the native gate reopens, so a
    /// pass requested meanwhile could start and outlive that stop.
    public func syncShieldedNow() async throws {
        try ensureShieldedLifecycleAllowed("syncShieldedNow")
        try ensureNoShieldedStopInFlight(before: "a manual shielded sync")
        // Not admitted (`admitNativeOp`): a sync pass, not a payment, so it
        // is left outside the admission rule. `shutdown()` stops it through
        // the native `shielded_sync_stop`, which cancels the pass and waits
        // for it to drain; the race of a manual pass with a wallet deletion
        // is tracked separately.
        // No generation reset needed: this run's completion event snapshots
        // the current generation and passes the guard, while a trailing
        // event from a prior stopped run still carries the older generation.
        let handle = self.handle
        try await Task.detached(priority: .userInitiated) {
            try platform_wallet_manager_shielded_sync_sync_now(handle).check()
        }.value
    }

    /// Read the default Orchard payment address for `account` on
    /// `walletId` as the 43 raw bytes. Returns `nil` when the
    /// wallet exists on the manager but has no bound shielded
    /// sub-wallet, or `account` isn't bound on it. Throws when
    /// the wallet id isn't known to the manager.
    ///
    /// The host is responsible for bech32m-encoding the result
    /// for display (HRP `dash` / `tdash` + `0x10` type byte).
    public func shieldedDefaultAddress(
        walletId: Data,
        account: UInt32 = 0
    ) throws -> Data? {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        var bytes = [UInt8](repeating: 0, count: 43)
        var present = false
        try walletId.withUnsafeBytes { raw in
            guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
            }
            try bytes.withUnsafeMutableBufferPointer { outBuf in
                guard let outPtr = outBuf.baseAddress else {
                    throw PlatformWalletError.invalidParameter(
                        "shieldedDefaultAddress out buffer baseAddress is nil"
                    )
                }
                try platform_wallet_manager_shielded_default_address(
                    handle,
                    ptr,
                    account,
                    outPtr,
                    &present
                ).check()
            }
        }
        return present ? Data(bytes) : nil
    }

    /// Draw a fresh Orchard payment address for `account` on `walletId`,
    /// as the 43 raw bytes. Every call draws a new, uniformly random
    /// 88-bit diversifier index from the OS CSPRNG; index 0 (the
    /// default shielded address) is never returned. Nothing is stored:
    /// the incoming viewing key finds notes sent to any address this
    /// returns, now and after a restore.
    ///
    /// Returns `nil` when the wallet is known but has no bound shielded
    /// sub-wallet, or `account` isn't bound on it. Throws when the
    /// manager is not configured, `walletId` is not 32 bytes, the wallet
    /// id isn't known to the manager, or the CSPRNG fails.
    ///
    /// The host bech32m-encodes the result for display, as for
    /// `shieldedDefaultAddress`. Synchronous and blocking on the main
    /// actor, like every member of this class: the FFI call drives the Rust
    /// runtime with `block_on` and returns once the address is derived.
    public func shieldedFreshAddress(
        walletId: Data,
        account: UInt32 = 0
    ) throws -> Data? {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        var bytes = [UInt8](repeating: 0, count: 43)
        var present = false
        try walletId.withUnsafeBytes { raw in
            guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
            }
            try bytes.withUnsafeMutableBufferPointer { outBuf in
                guard let outPtr = outBuf.baseAddress else {
                    throw PlatformWalletError.invalidParameter(
                        "shieldedFreshAddress out buffer baseAddress is nil"
                    )
                }
                try platform_wallet_manager_shielded_fresh_address(
                    handle,
                    ptr,
                    account,
                    outPtr,
                    &present
                ).check()
            }
        }
        return present ? Data(bytes) : nil
    }

    /// Whether the 43-byte raw Orchard address `raw43` is one of the
    /// payment addresses of `account` on `walletId` — the default one
    /// or any diversified (fresh) one. Tests the address against the
    /// account's incoming viewing key (`diversifier_index`), the same
    /// test the shielded scan uses for self-change; nothing is looked up
    /// in storage.
    ///
    /// Returns `nil` when the wallet is known but has no bound shielded
    /// sub-wallet, or `account` isn't bound on it — ownership is unknown,
    /// not `false`. Returns `false` for a `raw43` that is not 43 bytes or
    /// is not a valid Orchard address, so a corrupt recipient never masks
    /// a real send. Throws when the manager is not configured, `walletId`
    /// is not 32 bytes, or the wallet id isn't known to the manager.
    /// Synchronous and blocking on the main actor, like every member of this
    /// class: the FFI call drives the Rust runtime with `block_on`.
    public func isOwnShieldedAddress(
        walletId: Data,
        account: UInt32 = 0,
        raw43: Data
    ) throws -> Bool? {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        // An empty `Data` has no base address; the FFI needs a non-null
        // pointer even for a zero length, so back it with one byte.
        let address = raw43.isEmpty ? [UInt8(0)] : [UInt8](raw43)
        var isOwn = false
        var present = false
        try walletId.withUnsafeBytes { raw in
            guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
            }
            try address.withUnsafeBufferPointer { addressBuf in
                guard let addressPtr = addressBuf.baseAddress else {
                    throw PlatformWalletError.invalidParameter(
                        "isOwnShieldedAddress address baseAddress is nil"
                    )
                }
                try platform_wallet_manager_is_own_shielded_address(
                    handle,
                    ptr,
                    account,
                    addressPtr,
                    UInt(raw43.count),
                    &isOwn,
                    &present
                ).check()
            }
        }
        return present ? isOwn : nil
    }

    /// Build the Halo 2 proving key in the background so the
    /// first shielded send doesn't pay the ~30 s build cost
    /// inline, and return once it is built. Safe to call from any
    /// thread; a call made during the build waits for it, and later
    /// calls return immediately. Independent of any wallet — the
    /// cache is process-global on the Rust side.
    ///
    /// There is no failure to handle: the build reads no input, and a panic
    /// in it ends the process, as any Rust panic does in the iOS builds.
    public static func warmUpShieldedProver() async {
        // The C call blocks for the whole build, so it parks a GCD
        // thread and not one of Swift's cooperative pool.
        await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .utility).async {
                platform_wallet_shielded_warm_up_prover()
                continuation.resume()
            }
        }
    }

    /// Whether the Halo 2 proving key has been built yet. Useful
    /// for a "preparing prover…" UI affordance — `false` doesn't
    /// mean shielded sends will fail, just that the next one
    /// pays the build cost.
    public static var isShieldedProverReady: Bool {
        platform_wallet_shielded_prover_is_ready()
    }

    /// Which consensus fee formula a pool-paid shielded transition is
    /// charged under. Mirrors the `kind` byte the Rust FFI
    /// `platform_wallet_shielded_estimate_fee` dispatches on.
    public enum ShieldedFeeKind: UInt8 {
        /// ShieldedTransfer / Shield base (`compute_minimum_shielded_fee`).
        case transfer = 0
        /// Unshield (`compute_shielded_unshield_fee`).
        case unshield = 1
        /// ShieldedWithdrawal (`compute_shielded_withdrawal_fee`).
        case withdrawal = 2
        /// ShieldFromIdentity (`compute_shielded_identity_balance_write_fee`):
        /// the conservative complete-fee floor (compute + note storage
        /// allowance + identity write allowance) consensus requires the
        /// identity to hold on top of the amount; the exact fee is metered
        /// at execution.
        case shieldFromIdentity = 3
        /// IdentityTopUpFromShieldedPool
        /// (`compute_shielded_identity_top_up_fee`): the base flat fee plus
        /// the flat identity-balance write cost, carved from the value
        /// balance so the pool pays it.
        case identityTopUpFromPool = 4
        /// TokenPurchaseFromShieldedPool
        /// (`compute_token_purchase_from_pool_fee`): the fee paid on top of
        /// the price, for the token bundle's two actions and `numActions`
        /// actions in the credit pool fee bundle.
        case tokenPurchaseFromPool = 5
    }

    /// Consensus-pinned flat shielded fee (in credits) for a pool-paid
    /// shielded transition with `numActions` Orchard actions, computed at
    /// this manager's network-tracked platform version (`sdk.version()`) —
    /// the same version the shielded builders carve fees with — so the
    /// estimate can't drift from the carved fee even when the connected
    /// network hasn't activated the client's latest protocol version yet.
    /// No network round-trip; just the handle → version lookup and a pure
    /// computation. `configureShielded` learns the network's version in the
    /// background; an estimate read before that, or offline, is priced at the
    /// version the SDK starts from and can be lower. A single-note spend with change is `numActions: 2`.
    public func estimateShieldedFee(
        kind: ShieldedFeeKind,
        numActions: Int = 2
    ) throws -> UInt64 {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        // `num_actions` is `usize` on the Rust side → imported as `UInt`,
        // whose checked initializer traps on a negative Int.
        guard numActions >= 0 else {
            throw PlatformWalletError.invalidParameter(
                "numActions must be non-negative, got \(numActions)"
            )
        }
        var fee: UInt64 = 0
        try platform_wallet_shielded_estimate_fee(
            handle,
            kind.rawValue,
            UInt(numActions),
            &fee
        ).check()
        return fee
    }

    /// Plan a shielded spend from `account`'s notes before it is confirmed:
    /// the notes Rust would select now and their exact fee, which grows with
    /// the number of notes. Nothing is reserved or broadcast. Pass the plan
    /// as `plan:` to the matching spend to run exactly it.
    ///
    /// `coreFeePerByte` is the Core fee rate of a `.withdrawal`, required for
    /// it and ignored for the other kinds. A withdrawal's amount is the
    /// reserve for Core, which the spend checks with the fee. The plan's
    /// `recipientAmount` is a quote at the plan's protocol version of what
    /// reaches the Core address: the reserve's whole duffs at versions 12 and
    /// 13, minus the Core fee as well from 14; a withdrawal still queued when a
    /// later version pools it is paid at that version. The withdrawal must run
    /// with the same rate (another rate throws `shieldedPlanChanged`). A withdrawal sweep is
    /// capped at the protocol's largest withdrawal.
    ///
    /// Throws `invalidParameter` for a kind or amount Rust refuses (or a
    /// withdrawal without `coreFeePerByte`), `shieldedWithdrawalAmountOutOfRange`
    /// for a withdrawal amount outside the protocol bounds for its rate, and
    /// `walletOperation` when the notes cannot pay the amount and its fee
    /// (or the amount is zero), `shieldedSpendTooManyNotes` when only more
    /// notes than one transition spends would cover the amount, and
    /// `networkProtocolVersionUnsupported` when the network runs a protocol
    /// version this SDK has no tables for, as the spends do.
    ///
    /// Withdrawal estimates assume P2PKH. Use `shieldedPlanWithdrawal` to
    /// confirm a withdrawal to a destination with another script length.
    public func shieldedPlanSpend(
        walletId: Data,
        account: UInt32 = 0,
        kind: ShieldedSpendKind,
        amount: ShieldedSpendAmount,
        coreFeePerByte: UInt32? = nil
    ) async throws -> ShieldedSpendPlan {
        try await planShieldedSpend(
            walletId: walletId, account: account, kind: kind, amount: amount,
            coreFeePerByte: coreFeePerByte, toCoreAddress: nil)
    }

    /// Plan an exact or sweep withdrawal using the destination's Core script.
    /// Use the same destination and fee rate when submitting the plan.
    public func shieldedPlanWithdrawal(
        walletId: Data,
        account: UInt32 = 0,
        toCoreAddress: String,
        amount: ShieldedSpendAmount,
        coreFeePerByte: UInt32
    ) async throws -> ShieldedSpendPlan {
        try await planShieldedSpend(
            walletId: walletId, account: account, kind: .withdrawal, amount: amount,
            coreFeePerByte: coreFeePerByte, toCoreAddress: toCoreAddress)
    }

    private func planShieldedSpend(
        walletId: Data, account: UInt32, kind: ShieldedSpendKind,
        amount: ShieldedSpendAmount, coreFeePerByte: UInt32?, toCoreAddress: String?
    ) async throws -> ShieldedSpendPlan {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        if kind == .withdrawal && coreFeePerByte == nil {
            throw PlatformWalletError.invalidParameter(
                "a withdrawal plan needs coreFeePerByte"
            )
        }
        let (credits, sweepAll): (UInt64, Bool)
        switch amount {
        case .exact(let value): (credits, sweepAll) = (value, false)
        case .sweepAll: (credits, sweepAll) = (0, true)
        }

        // Admitted through the call and the delivery of the plan, as in
        // `shieldedTransfer`. The plan reads the shielded store under its
        // lock: off the caller's actor.
        let calls = nativeShieldedSpendCalls
        let operation = toCoreAddress == nil ? "shieldedPlanSpend" : "shieldedPlanWithdrawal"
        return try await withAdmittedNativeOperation(operation) {
            handle -> ShieldedSpendPlan in
            try walletId.withUnsafeBytes { widRaw in
                guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                // A plain value struct: nothing in it is allocated by Rust.
                var out = ShieldedSpendPlanFFI()
                if let toCoreAddress {
                    try toCoreAddress.withCString { address in
                        try calls.planWithdrawal(
                            handle, widPtr, account, address, credits, sweepAll,
                            coreFeePerByte ?? 0, &out
                        ).check()
                    }
                } else {
                    try calls.planSpend(
                        handle, widPtr, account, kind.rawValue, credits, sweepAll,
                        coreFeePerByte ?? 0, &out
                    ).check()
                }
                return try ShieldedSpendPlan(ffi: out)
            }
        }
    }

    /// Shielded → Shielded transfer. Spends notes from `account`
    /// on `walletId` and creates a new note for `recipientRaw43`
    /// (the recipient's raw 43-byte Orchard payment address).
    /// Amount is in credits (1 DASH = 1e11). Heavy CPU work runs
    /// on a detached task so the caller's actor isn't blocked
    /// through the proof build.
    ///
    /// `memo` is an optional UTF-8 text note attached to the
    /// recipient's note. `nil` (or an empty string) means no memo;
    /// a non-empty memo's UTF-8 byte length must be at most 32 or
    /// Rust rejects it. The 36-byte on-chain encoding is done on the
    /// Rust side.
    ///
    /// `resolver` supplies the Orchard spend authority for this one
    /// operation: Rust resolves the mnemonic, derives the spend key,
    /// signs, and scrubs everything before returning — no spend key
    /// stays resident between spends (the launch-time bind is
    /// viewing-grade only).
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// spend may have reached a node and its result is not proved (a
    /// failed result wait, a node's refusal or consensus verdict
    /// included): it may already be on chain or may still execute, so the
    /// caller must NOT retry (the spent notes stay reserved Rust-side
    /// until a later shielded sync resolves them).
    ///
    /// Admitted as an async native operation until its result is delivered:
    /// `shutdown()` waits for it, `deleteWallet` throws `invalidHandle` while
    /// it runs, and a call made once a shutdown has begun throws
    /// `invalidHandle` before any native work.
    public func shieldedTransfer(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil
    ) async throws {
        try await spendShieldedTransfer(
            walletId: walletId,
            resolver: resolver,
            account: account,
            recipientRaw43: recipientRaw43,
            amount: amount,
            memo: memo,
            plan: nil,
            waitEvidence: .discard
        )
    }

    /// ``shieldedTransfer(walletId:resolver:account:recipientRaw43:amount:memo:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the transfer succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/shieldedTransfer``, always holds what
    /// the wait established: a transfer succeeds only once its wait
    /// returned, so this write gives no absent reason.
    public func shieldedTransferWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedTransfer(
            walletId: walletId,
            resolver: resolver,
            account: account,
            recipientRaw43: recipientRaw43,
            amount: amount,
            memo: memo,
            plan: nil,
            waitEvidence: .keepWalletWrite
        )
    }

    /// `shieldedTransfer` against a plan from `shieldedPlanSpend`: the spend runs
    /// exactly that plan or throws `PlatformWalletError.shieldedPlanChanged`,
    /// with nothing reserved or sent, when the wallet's notes no longer
    /// select it.
    public func shieldedTransfer(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        plan: ShieldedSpendPlan
    ) async throws {
        try await spendShieldedTransfer(
            walletId: walletId,
            resolver: resolver,
            account: account,
            recipientRaw43: recipientRaw43,
            amount: amount,
            memo: memo,
            plan: plan,
            waitEvidence: .discard
        )
    }

    /// ``shieldedTransfer(walletId:resolver:account:recipientRaw43:amount:memo:plan:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the transfer succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/shieldedTransfer``, always holds what
    /// the wait established: a transfer succeeds only once its wait
    /// returned, so this write gives no absent reason.
    public func shieldedTransferWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        plan: ShieldedSpendPlan
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedTransfer(
            walletId: walletId,
            resolver: resolver,
            account: account,
            recipientRaw43: recipientRaw43,
            amount: amount,
            memo: memo,
            plan: plan,
            waitEvidence: .keepWalletWrite
        )
    }

    /// The body of both `shieldedTransfer` overloads and their
    /// `...WithWaitResult` forms: the export with the plan's digest when there
    /// is a plan, the transfer's own export otherwise, each its
    /// `_with_wait_result` form.
    private func spendShieldedTransfer<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String?,
        plan: ShieldedSpendPlan?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard recipientRaw43.count == 43 else {
            throw PlatformWalletError.invalidParameter(
                "recipient must be exactly 43 raw Orchard bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted through the detached call and the result delivery, so
        // `shutdown()` cannot destroy the handle under the spend. Cancelling
        // the caller does not release it early: the helper waits for the task.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedTransfer") { handle -> Evidence in
            // MnemonicResolver is passed to Rust via `passUnretained`,
            // so the Rust ctx pointer dangles unless the Swift owner
            // stays alive across the whole FFI call. A bare
            // `_ = resolver` is folklore the optimizer may elide in -O
            // builds; `withExtendedLifetime` is the guaranteed
            // keepalive (same as the identity-create sibling). The
            // handle is read here, inside the admitted body, because the
            // raw pointer is not `Sendable` (the resolver is).
            try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                        guard let recipientPtr = recipientRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "recipient baseAddress is nil"
                            )
                        }
                        // `nil` / empty → null pointer (no memo); otherwise
                        // pass the text as a C string. Rust validates the
                        // 32-byte limit and does the 36-byte encoding.
                        let send: (UnsafePointer<CChar>?) throws -> Evidence = { memoCStr in
                            try withPlanDigest(plan) { digest in
                                try waitEvidence.walletCall({ waitResultOut in
                                    digest.map {
                                        calls.transferWithPlan(
                                            handle, widPtr, resolverHandle, account, recipientPtr, amount,
                                            memoCStr, $0, waitResultOut)
                                    } ?? calls.transfer(
                                        handle, widPtr, resolverHandle, account, recipientPtr, amount,
                                        memoCStr, waitResultOut)
                                }, value: {}).evidence
                            }
                        }
                        if let memo, !memo.isEmpty {
                            return try memo.withCString { try send($0) }
                        }
                        return try send(nil)
                    }
                }
            }
        }
    }

    /// Cached Platform-to-shielded capacity for one payment account.
    ///
    /// All values come from the same Rust planner used by `shieldedShield`.
    /// `reason` is non-nil only for a normal zero-capacity result; bad handles,
    /// wallet IDs, and missing payment accounts throw instead.
    public struct ShieldedShieldPreflight: Sendable {
        public let canShield: Bool
        public let accountBalanceCredits: UInt64
        public let usableBalanceCredits: UInt64
        public let feeReserveCredits: UInt64
        public let maxShieldableCredits: UInt64
        public let reason: String?
    }

    /// Return the cached amount a Platform Payment account can currently
    /// shield without signing, proving, broadcasting, or asking for balances.
    /// One proved read learns the network's protocol version first when it is
    /// not known yet.
    ///
    /// Rust sorts funded addresses lexicographically, excludes the leading
    /// prefix before the first address that can retain the fee reserve, omits
    /// later addresses below the protocol version's minimum input amount, and
    /// truncates the lexicographically earliest usable set to the versioned
    /// maximum input count. The result is executable under that deterministic
    /// wallet policy rather than globally optimized over later balances. A
    /// fragmented/no-capacity account returns `canShield == false` with
    /// meaningful numeric fields and a reason; it is not thrown as an error.
    ///
    /// From protocol version 16 the transition's bytes are paid for, and
    /// `feeReserveCredits` includes their archive fee.
    /// [`shieldedShieldPreflightWithP2pqkh`] also counts the wallet's own
    /// P2PQKH addresses.
    public func shieldedShieldPreflight(
        walletId: Data,
        paymentAccount: UInt32 = 0
    ) async throws -> ShieldedShieldPreflight {
        try await shieldPreflight(
            "shieldedShieldPreflight", walletId: walletId, paymentAccount: paymentAccount,
            export: platform_wallet_manager_shielded_shield_preflight)
    }

    /// A shield preflight export: both have this shape.
    typealias ShieldPreflightExport = @Sendable (
        Handle, UnsafePointer<UInt8>?, UInt32, UnsafeMutablePointer<ShieldedShieldPreflightFFI>?
    ) -> PlatformWalletFFIResult

    /// Body of both shield preflights: run `export` admitted as `operation`
    /// and convert what it wrote.
    func shieldPreflight(
        _ operation: String,
        walletId: Data,
        paymentAccount: UInt32,
        export: @escaping ShieldPreflightExport
    ) async throws -> ShieldedShieldPreflight {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        // Admitted through the detached call and the result delivery, like
        // `shieldedShieldFromIdentityToRecipient`.
        try admitNativeOp(operation)
        defer { finishNativeOp() }
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) {
            () -> ShieldedShieldPreflight in
            var out = ShieldedShieldPreflightFFI(
                can_shield: false,
                account_balance_credits: 0,
                usable_balance_credits: 0,
                fee_reserve_credits: 0,
                max_shieldable_credits: 0
            )
            let result = try walletId.withUnsafeBytes { walletIdRaw in
                guard let walletIdPointer = walletIdRaw.baseAddress?
                    .assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter(
                        "walletId baseAddress is nil"
                    )
                }
                return PlatformWalletResult(
                    export(handle, walletIdPointer, paymentAccount, &out)
                )
            }
            try result.throwIfError()
            let reason = out.can_shield ? nil : result.message
            return ShieldedShieldPreflight(
                canShield: out.can_shield,
                accountBalanceCredits: out.account_balance_credits,
                usableBalanceCredits: out.usable_balance_credits,
                feeReserveCredits: out.fee_reserve_credits,
                maxShieldableCredits: out.max_shieldable_credits,
                reason: reason
            )
        }.value
    }

    /// Platform → Shielded. Spends credits from a Platform Payment
    /// account on `walletId` into the bound shielded sub-wallet's
    /// pool. Inputs are auto-selected from the account's addresses
    /// in lexicographic Platform-address order until they cover `amount` plus
    /// the fee reserve [`shieldedShieldPreflight`] reports; the actual fee is
    /// deducted from input 0 by the network via the shield
    /// transition's fee strategy.
    ///
    /// `addressSigner` is the host-side `KeychainSigner` whose
    /// `.handle` produces ECDSA signatures over each input's
    /// pubkey-hash binding to the Orchard bundle. Borrowed for the
    /// duration of the call.
    ///
    /// Heavy CPU work (Halo 2 proof + per-input signing) runs on a
    /// detached task so the caller's actor isn't blocked.
    ///
    /// Returns once the shield is proved to have executed. The wallet writes
    /// the balances of the addresses it spent from itself, by then or, when
    /// they could not be read or stored yet, later. The shield's note and the
    /// status of its activity row come from the shielded sync.
    ///
    /// The shield is one of the wallet's pending operations
    /// (`pendingOperations(walletId:)`), as a transfer from Platform addresses
    /// is: it settles by itself, also after a restart.
    /// `PlatformWalletError.shieldedSpendUnconfirmed` means it may have
    /// reached a node and its result is not proved (a node's refusal
    /// included): the caller must NOT shield again on its own. Until the
    /// operation is resolved, a second shield from the same payment account,
    /// whoever it pays, and any other spend from its addresses throw
    /// `.pendingOperationInProgress` and nothing is signed; so does this
    /// shield while another operation holds an address of the account.
    /// `.earlierOperationExecuted` means an earlier shield from this account
    /// turned out to have executed; calling again shields again.
    /// `.earlierOperationUnattributed` means that nothing shows whether it did:
    /// the user checks the balance before calling again.
    ///
    /// Admitted until its result is delivered, as [`shieldedTransfer`] is.
    /// It queues behind a Core asset-lock funding in flight on the same
    /// wallet, which can wait for a ChainLock with no deadline, so
    /// `shutdown()` then waits as long and `deleteWallet` stays refused; do
    /// not stop SPV while a funding is in flight (#6003).
    ///
    /// `maxFeeCredits`, when given, is the most the shield may keep for its
    /// fee: the `feeReserveCredits` [`shieldedShieldPreflight`] showed. Rust
    /// plans the inputs again when the shield runs, and one that would keep
    /// more throws `.addressFeeAboveLimit(feeCredits:maxFeeCredits:payment:)`
    /// before anything is signed, proved or sent (`payment` is not sent).
    /// Show `feeCredits` and shield again with it as the limit once the user
    /// accepts it. `nil` sets no limit.
    public func shieldedShield(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        amount: UInt64,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner
    ) async throws {
        try await shieldedShield(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            amount: amount, maxFeeCredits: maxFeeCredits, addressSigner: addressSigner,
            waitEvidence: .discard)
    }

    /// ``shieldedShield(walletId:shieldedAccount:paymentAccount:amount:maxFeeCredits:addressSigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the shield succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, pending operation and `.shieldedSpendUnconfirmed`
    /// included, after which it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shield``, holds what the wait
    /// established. Where the wait returned no verified result and proved
    /// reads then showed the shield executed, the step carries no wait and
    /// one of two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonces it
    /// signed are used and the pool records the nullifiers of its bundle as
    /// spent. The second does not tell this call's shield from another that
    /// leaves the same nullifiers.
    public func shieldedShieldWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        amount: UInt64,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedShield(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            amount: amount, maxFeeCredits: maxFeeCredits, addressSigner: addressSigner,
            waitEvidence: .keepWalletWrite)
    }

    private func shieldedShield<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        paymentAccount: UInt32,
        amount: UInt64,
        maxFeeCredits: UInt64?,
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        // Admitted through the call and the result delivery, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedShield") { handle -> Evidence in
            // KeychainSigner is passed to Rust via `passUnretained`, so
            // the Rust ctx pointer dangles unless the Swift owner stays
            // alive across the whole FFI call — Rust re-materializes it
            // inside the proof worker and signs through it. A bare
            // `_ = addressSigner` is folklore the optimizer may elide in
            // -O builds; `withExtendedLifetime` is the guaranteed
            // keepalive (same as `shieldedTransfer`). The signer handle is
            // read inside the admitted body because the raw pointer is not
            // `Sendable` (the signer is).
            try withExtendedLifetime(addressSigner) { () -> Evidence in
                let signerHandle = addressSigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try waitEvidence.walletCall({ waitResultOut in
                        if let maxFeeCredits {
                            return calls.shieldWithinFeeLimit(
                                handle, widPtr, shieldedAccount, paymentAccount, amount,
                                maxFeeCredits, signerHandle, waitResultOut)
                        }
                        return calls.shield(
                            handle, widPtr, shieldedAccount, paymentAccount, amount, signerHandle,
                            waitResultOut)
                    }, value: {}).evidence
                }
            }
        }
    }

    /// Identity → Shielded. The Type 21 `ShieldFromIdentity` transition:
    /// credits leave `identityId`'s Platform identity balance and enter the
    /// bound shielded sub-wallet's pool directly: no transparent Platform
    /// address and no payment account in between. The new note lands on
    /// `shieldedAccount`'s default Orchard address.
    ///
    /// `identityId` is a 32-byte identity id managed by `walletId`'s wallet.
    /// `identitySigner` is the host-side `KeychainSigner` whose `.handle`
    /// signs the transition with the identity's TRANSFER key: the same
    /// signer the identity credit-transfer path uses. Borrowed for the
    /// duration of the call.
    ///
    /// The identity is debited `amount` plus the metered fee plus the
    /// shielded compute fee (`estimateShieldedFee(kind: .shieldFromIdentity)`).
    /// Returns once the shield is proved to have executed, with the identity's
    /// proven balance after the debit. That balance can still be the one from
    /// before the debit when it could not be read or stored yet; the wallet
    /// stores it later.
    ///
    /// Heavy CPU work (Halo 2 proof + the identity signature) runs on a
    /// detached task so the caller's actor isn't blocked.
    ///
    /// The shield is one of the wallet's pending operations
    /// (`pendingOperations(walletId:)`), as a credit transfer is
    /// (`ManagedPlatformWallet.transferCredits`): it settles by itself, also
    /// after a restart. `PlatformWalletError.shieldedSpendUnconfirmed` means it
    /// may have reached a node and its result is not proved (a node's refusal
    /// included): the caller must NOT shield again on its own. Until the
    /// operation is resolved, a second shield from the same identity, whoever
    /// it pays, throws `.pendingOperationInProgress` and nothing is signed.
    /// `.earlierOperationExecuted` means an earlier shield from this identity
    /// turned out to have executed; calling again shields again.
    /// `.earlierOperationUnattributed` means that nothing shows whether it did:
    /// the user checks the balance before calling again.
    ///
    /// `.shieldedIdentityDebitPending` means a shield an older build of the app
    /// sent is not settled. Inspect those with
    /// `shieldedIdentityDebitRecoveryRecords(walletId:)`; giving one up
    /// requires acknowledging that another payment may be an additional debit.
    ///
    /// Admitted until its balance is returned, as [`shieldedTransfer`] is.
    /// It queues behind an asset-lock funding on the same wallet, with the
    /// shutdown caveat of [`shieldedShield`] (#6003).
    @discardableResult
    public func shieldedShieldFromIdentity(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> UInt64 {
        try await shieldedShieldFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            amount: amount, identitySigner: identitySigner, waitEvidence: .discard
        ).value
    }

    /// ``shieldedShieldFromIdentity(walletId:shieldedAccount:identityId:amount:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// identity's proven balance. Refuses, fails and succeeds exactly as the
    /// plain call does, pending operation and `.shieldedSpendUnconfirmed`
    /// included, after which it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shieldFromIdentity``, holds what the
    /// wait established. Where the wait returned no verified result and
    /// proved reads then showed that the shield executed, it carries no wait
    /// and one of two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonce it
    /// signed is used and the pool records the nullifiers of its bundle as
    /// spent. The second does not tell this call's shield from another that
    /// leaves the same nullifiers.
    public func shieldedShieldFromIdentityWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await shieldedShieldFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            amount: amount, identitySigner: identitySigner, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func shieldedShieldFromIdentity<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        identityId: Data,
        amount: UInt64,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }

        // Admitted through the call and the delivery of the balance, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedShieldFromIdentity") {
            handle -> (value: UInt64, evidence: Evidence) in
            // Rust writes the proven post-debit identity balance here on
            // success; it leaves the slot untouched on every error path, so
            // the initializer is the value a failed call keeps (and a call
            // that throws never returns it).
            var newBalance: UInt64 = 0
            // Guaranteed signer keepalive across the whole FFI call :
            // same rationale as `shieldedShield`, which also explains why
            // the signer handle is read in here.
            return try withExtendedLifetime(identitySigner) { () -> (value: UInt64, evidence: Evidence) in
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> (value: UInt64, evidence: Evidence) in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> (value: UInt64, evidence: Evidence) in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try waitEvidence.walletCall({ waitResultOut in
                            calls.shieldFromIdentity(
                                handle, widPtr, shieldedAccount, idPtr, amount,
                                signerHandle, &newBalance, waitResultOut)
                        }, value: { newBalance })
                    }
                }
            }
        }
    }

    /// Identity → EXTERNAL Shielded. The Type 21 `ShieldFromIdentity` transition
    /// with the note assigned to `recipientRaw43` (a third-party raw 43-byte
    /// Orchard payment address) instead of the wallet's own default address.
    /// Same signer, confirmation and no-retry rules as
    /// [`shieldedShieldFromIdentity`].
    ///
    /// The identity is debited `amount` plus the metered fee plus the shielded
    /// compute fee (`estimateShieldedFee(kind: .shieldFromIdentity)`).
    /// Returns the identity's proven balance as `shieldedShieldFromIdentity`
    /// does, and throws what it throws.
    ///
    /// `memo` follows [`shieldedShieldToRecipient`]'s rules: `nil` / empty
    /// means no memo; a non-empty memo's UTF-8 byte length must be at most 32
    /// or the call throws `invalidParameter` (Rust owns the limit).
    ///
    /// Admitted as an async native operation until the result is delivered:
    /// `shutdown()` waits for it, a call made once a shutdown has begun throws
    /// `invalidHandle` before any native work, and the synchronous wallet
    /// create, load and delete throw `invalidHandle` while it is in flight.
    @discardableResult
    public func shieldedShieldFromIdentityToRecipient(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        identitySigner: KeychainSigner
    ) async throws -> UInt64 {
        try await shieldedShieldFromIdentityToRecipient(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            recipientRaw43: recipientRaw43, amount: amount, memo: memo,
            identitySigner: identitySigner, waitEvidence: .discard
        ).value
    }

    /// ``shieldedShieldFromIdentityToRecipient(walletId:shieldedAccount:identityId:recipientRaw43:amount:memo:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// identity's proven balance. Refuses, fails and succeeds exactly as the
    /// plain call does, pending operation and `.shieldedSpendUnconfirmed`
    /// included, after which it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shieldFromIdentity``, holds what the
    /// wait established. Where the wait returned no verified result and
    /// proved reads then showed that the shield executed, it carries no wait
    /// and one of two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonce it
    /// signed is used and the pool records the nullifiers of its bundle as
    /// spent. The second does not tell this call's shield from another that
    /// leaves the same nullifiers.
    public func shieldedShieldFromIdentityToRecipientWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        identitySigner: KeychainSigner
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await shieldedShieldFromIdentityToRecipient(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            recipientRaw43: recipientRaw43, amount: amount, memo: memo,
            identitySigner: identitySigner, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func shieldedShieldFromIdentityToRecipient<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        identityId: Data,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String?,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard recipientRaw43.count == 43 else {
            throw PlatformWalletError.invalidParameter(
                "recipientRaw43 must be exactly 43 bytes"
            )
        }
        // The memo crosses the FFI as a C string, which ends at the first
        // NUL: a memo holding one would be sent cut short.
        guard memo?.utf8.contains(0) != true else {
            throw PlatformWalletError.invalidParameter(
                "memo must not contain NUL characters"
            )
        }

        // Admitted through the detached call and the result delivery, like
        // `withWalletDrainNativeOperation`: `shutdown()` waits for the spend
        // before destroying the handle, and `deleteWallet` is rejected while
        // it runs. Cancelling the caller does not release it early.
        try admitNativeOp("shieldedShieldFromIdentityToRecipient")
        defer { finishNativeOp() }
        let handle = self.handle
        let signerHandle = identitySigner.handle
        let shield = nativeShieldFromIdentityToRecipientCall

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            typealias ShieldWritten = (value: UInt64, evidence: Evidence)
            var newBalance: UInt64 = 0
            return try withExtendedLifetime(identitySigner) { () -> ShieldWritten in
                try walletId.withUnsafeBytes { widRaw -> ShieldWritten in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> ShieldWritten in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try recipientRaw43.withUnsafeBytes { rcpRaw -> ShieldWritten in
                            guard let rcpPtr = rcpRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "recipientRaw43 baseAddress is nil"
                                )
                            }
                            // `nil` / empty → null pointer (no memo); otherwise
                            // pass the text as a C string — Rust validates the
                            // 32-byte limit and does the 36-byte encoding.
                            let send: (UnsafePointer<CChar>?) throws -> ShieldWritten = { memoCStr in
                                try waitEvidence.walletCall({ waitResultOut in
                                    shield(
                                        handle, widPtr, shieldedAccount, idPtr, rcpPtr, amount,
                                        memoCStr, signerHandle, &newBalance, waitResultOut)
                                }, value: { newBalance })
                            }
                            if let memo, !memo.isEmpty {
                                return try memo.withCString { try send($0) }
                            }
                            return try send(nil)
                        }
                    }
                }
            }
        }.value
    }

    /// Platform → EXTERNAL Shielded. The Type 15 shield with the note
    /// assigned to `recipientRaw43` (a third-party raw 43-byte Orchard
    /// payment address — same shape [`shieldedTransfer`] takes) instead
    /// of the wallet's own default address. Input selection, fees, and
    /// error shapes are identical to [`shieldedShield`]; the wallet
    /// still needs a bound shielded sub-wallet at `shieldedAccount`
    /// because the send is OVK-encrypted to (and its activity recorded
    /// under) that account — that is how the wallet's own scan later
    /// shows it as sent history.
    ///
    /// The recipient must actually be a third party: an address the
    /// account's own keys recognize (default or diversified) is
    /// rejected by Rust — self-shields go through [`shieldedShield`].
    ///
    /// `memo` follows [`shieldedTransfer`]'s rules: `nil` / empty means
    /// no memo; a non-empty memo's UTF-8 byte length must be at most 32
    /// or Rust rejects it. The 36-byte on-chain encoding is done on the
    /// Rust side.
    ///
    /// Returns, throws and settles as [`shieldedShield`] does: it is a pending
    /// operation of the same payment account, so either of the two is refused
    /// while the other is open.
    ///
    /// Admitted until its result is delivered, as [`shieldedTransfer`] is.
    /// It queues behind an asset-lock funding on the same wallet, with the
    /// shutdown caveat of [`shieldedShield`] (#6003).
    ///
    /// `maxFeeCredits` holds the shield to a fee as in [`shieldedShield`].
    public func shieldedShieldToRecipient(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner
    ) async throws {
        try await shieldedShieldToRecipient(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            recipientRaw43: recipientRaw43, amount: amount, memo: memo,
            maxFeeCredits: maxFeeCredits, addressSigner: addressSigner, waitEvidence: .discard)
    }

    /// ``shieldedShieldToRecipient(walletId:shieldedAccount:paymentAccount:recipientRaw43:amount:memo:maxFeeCredits:addressSigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the shield succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, pending operation and `.shieldedSpendUnconfirmed`
    /// included, after which it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shield``, holds what the wait
    /// established. Where the wait returned no verified result and proved
    /// reads then showed the shield executed, the step carries no wait and
    /// one of two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonces it
    /// signed are used and the pool records the nullifiers of its bundle as
    /// spent. The second does not tell this call's shield from another that
    /// leaves the same nullifiers.
    public func shieldedShieldToRecipientWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedShieldToRecipient(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            recipientRaw43: recipientRaw43, amount: amount, memo: memo,
            maxFeeCredits: maxFeeCredits, addressSigner: addressSigner,
            waitEvidence: .keepWalletWrite)
    }

    private func shieldedShieldToRecipient<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        paymentAccount: UInt32,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String?,
        maxFeeCredits: UInt64?,
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard recipientRaw43.count == 43 else {
            throw PlatformWalletError.invalidParameter(
                "recipient must be exactly 43 raw Orchard bytes"
            )
        }

        // Admitted through the call and the result delivery, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedShieldToRecipient") {
            handle -> Evidence in
            // Guaranteed signer keepalive across the whole FFI call :
            // same rationale as `shieldedShield`, which also explains why
            // the signer handle is read in here.
            try withExtendedLifetime(addressSigner) { () -> Evidence in
                let signerHandle = addressSigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                        guard let recipientPtr = recipientRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "recipient baseAddress is nil"
                            )
                        }
                        // `nil` / empty → null pointer (no memo); otherwise
                        // pass the text as a C string — Rust validates the
                        // 32-byte limit and does the 36-byte encoding.
                        let send: (UnsafePointer<CChar>?) throws -> Evidence = { memoCStr in
                            try waitEvidence.walletCall({ waitResultOut in
                                if let maxFeeCredits {
                                    return calls.shieldToRecipientWithinFeeLimit(
                                        handle, widPtr, shieldedAccount, paymentAccount,
                                        recipientPtr, amount, memoCStr, maxFeeCredits, signerHandle,
                                        waitResultOut)
                                }
                                return calls.shieldToRecipient(
                                    handle, widPtr, shieldedAccount, paymentAccount,
                                    recipientPtr, amount, memoCStr, signerHandle, waitResultOut)
                            }, value: {}).evidence
                        }
                        if let memo, !memo.isEmpty {
                            return try memo.withCString { try send($0) }
                        }
                        return try send(nil)
                    }
                }
            }
        }
    }

    /// Shielded → Platform unshield. Spends notes from `walletId`'s
    /// shielded balance and credits `toPlatformAddress`, a bech32m
    /// string (`"dash1…"` on mainnet, `"tdash1…"` on testnet). Rust
    /// parses and network-checks the address; hosts don't have to
    /// hand-roll the bincode storage variant tag.
    ///
    /// `resolver` supplies the per-operation Orchard spend authority
    /// (see [`shieldedTransfer`]).
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// spend may have reached a node and its result is not proved (a
    /// failed result wait, a node's refusal or consensus verdict
    /// included): it may already be on chain or may still execute, so the
    /// caller must NOT retry (the spent notes stay reserved Rust-side
    /// until a later shielded sync resolves them).
    ///
    /// Admitted until its result is delivered, as [`shieldedTransfer`] is.
    public func shieldedUnshield(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toPlatformAddress: String,
        amount: UInt64
    ) async throws {
        try await spendShieldedUnshield(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toPlatformAddress: toPlatformAddress,
            amount: amount,
            plan: nil,
            waitEvidence: .discard
        )
    }

    /// ``shieldedUnshield(walletId:resolver:account:toPlatformAddress:amount:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the unshield succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/unshield``, always holds what the
    /// wait established: a unshield succeeds only once its wait returned, so
    /// this write gives no absent reason.
    public func shieldedUnshieldWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toPlatformAddress: String,
        amount: UInt64
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedUnshield(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toPlatformAddress: toPlatformAddress,
            amount: amount,
            plan: nil,
            waitEvidence: .keepWalletWrite
        )
    }

    /// `shieldedUnshield` against a plan from `shieldedPlanSpend`: the spend runs
    /// exactly that plan or throws `PlatformWalletError.shieldedPlanChanged`,
    /// with nothing reserved or sent, when the wallet's notes no longer
    /// select it.
    public func shieldedUnshield(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toPlatformAddress: String,
        amount: UInt64,
        plan: ShieldedSpendPlan
    ) async throws {
        try await spendShieldedUnshield(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toPlatformAddress: toPlatformAddress,
            amount: amount,
            plan: plan,
            waitEvidence: .discard
        )
    }

    /// ``shieldedUnshield(walletId:resolver:account:toPlatformAddress:amount:plan:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the unshield succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/unshield``, always holds what the
    /// wait established: a unshield succeeds only once its wait returned, so
    /// this write gives no absent reason.
    public func shieldedUnshieldWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toPlatformAddress: String,
        amount: UInt64,
        plan: ShieldedSpendPlan
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedUnshield(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toPlatformAddress: toPlatformAddress,
            amount: amount,
            plan: plan,
            waitEvidence: .keepWalletWrite
        )
    }

    /// The body of both `shieldedUnshield` overloads and their `...WithWaitResult`
    /// forms: the export with the plan's digest when there is a plan, the
    /// spend's own export otherwise, each its `_with_wait_result` form.
    private func spendShieldedUnshield<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        toPlatformAddress: String,
        amount: UInt64,
        plan: ShieldedSpendPlan?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard !toPlatformAddress.isEmpty else {
            throw PlatformWalletError.invalidParameter(
                "toPlatformAddress is empty"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted through the call and the result delivery, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedUnshield") { handle -> Evidence in
            // Guaranteed resolver keepalive across the FFI call :
            // same rationale as `shieldedTransfer`.
            try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try toPlatformAddress.withCString { addrCStr in
                        try withPlanDigest(plan) { digest in
                            try waitEvidence.walletCall({ waitResultOut in
                                digest.map {
                                    calls.unshieldWithPlan(
                                        handle, widPtr, resolverHandle, account, addrCStr, amount, $0,
                                        waitResultOut)
                                } ?? calls.unshield(
                                    handle, widPtr, resolverHandle, account, addrCStr, amount,
                                    waitResultOut)
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// Shielded → an EXISTING identity's balance. The Type 22
    /// `IdentityTopUpFromShieldedPool` transition: notes from
    /// `walletId`'s shielded balance on `account` are spent so that
    /// `identityId` receives `amount` credits. The flat pool-paid fee
    /// (`estimateShieldedFee(kind: .identityTopUpFromPool)`) is spent
    /// from the notes on top of `amount`.
    ///
    /// The identity only has to exist on Platform; it does NOT have to
    /// be managed by this wallet, and no identity-side signer is
    /// involved: the only spend authority is the Orchard one `resolver`
    /// supplies per operation (see [`shieldedTransfer`]), exactly as for
    /// [`shieldedUnshield`].
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// spend may have reached a node and its result is not proved (a
    /// failed result wait, a node's refusal or consensus verdict
    /// included): it may already be on chain or may still execute, so the
    /// caller must NOT retry (the spent notes stay reserved Rust-side
    /// until a later shielded sync resolves them).
    ///
    /// Admitted until its result is delivered, as [`shieldedTransfer`] is.
    /// It queues behind an asset-lock funding on the same wallet, with the
    /// shutdown caveat of [`shieldedShield`] (#6003).
    public func shieldedIdentityTopUpFromPool(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        amount: UInt64
    ) async throws {
        try await spendShieldedIdentityTopUpFromPool(
            walletId: walletId,
            resolver: resolver,
            account: account,
            identityId: identityId,
            amount: amount,
            plan: nil,
            waitEvidence: .discard
        )
    }

    /// ``shieldedIdentityTopUpFromPool(walletId:resolver:account:identityId:amount:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the top-up succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/identityTopUpFromShieldedPool``,
    /// always holds what the wait established: a top-up succeeds only once
    /// its wait returned, so this write gives no absent reason.
    public func shieldedIdentityTopUpFromPoolWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        amount: UInt64
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedIdentityTopUpFromPool(
            walletId: walletId,
            resolver: resolver,
            account: account,
            identityId: identityId,
            amount: amount,
            plan: nil,
            waitEvidence: .keepWalletWrite
        )
    }

    /// `shieldedIdentityTopUpFromPool` against a plan from `shieldedPlanSpend`: the spend runs
    /// exactly that plan or throws `PlatformWalletError.shieldedPlanChanged`,
    /// with nothing reserved or sent, when the wallet's notes no longer
    /// select it.
    public func shieldedIdentityTopUpFromPool(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        amount: UInt64,
        plan: ShieldedSpendPlan
    ) async throws {
        try await spendShieldedIdentityTopUpFromPool(
            walletId: walletId,
            resolver: resolver,
            account: account,
            identityId: identityId,
            amount: amount,
            plan: plan,
            waitEvidence: .discard
        )
    }

    /// ``shieldedIdentityTopUpFromPool(walletId:resolver:account:identityId:amount:plan:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the top-up succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/identityTopUpFromShieldedPool``,
    /// always holds what the wait established: a top-up succeeds only once
    /// its wait returned, so this write gives no absent reason.
    public func shieldedIdentityTopUpFromPoolWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        amount: UInt64,
        plan: ShieldedSpendPlan
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedIdentityTopUpFromPool(
            walletId: walletId,
            resolver: resolver,
            account: account,
            identityId: identityId,
            amount: amount,
            plan: plan,
            waitEvidence: .keepWalletWrite
        )
    }

    /// The body of both `shieldedIdentityTopUpFromPool` overloads and their `...WithWaitResult`
    /// forms: the export with the plan's digest when there is a plan, the
    /// spend's own export otherwise, each its `_with_wait_result` form.
    private func spendShieldedIdentityTopUpFromPool<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        identityId: Data,
        amount: UInt64,
        plan: ShieldedSpendPlan?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted through the call and the result delivery, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedIdentityTopUpFromPool") { handle -> Evidence in
            // Guaranteed resolver keepalive across the FFI call :
            // same rationale as `shieldedTransfer`.
            try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Evidence in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try withPlanDigest(plan) { digest in
                            try waitEvidence.walletCall({ waitResultOut in
                                digest.map {
                                    calls.identityTopUpFromPoolWithPlan(
                                        handle, widPtr, resolverHandle, account, idPtr, amount, $0,
                                        waitResultOut)
                                } ?? calls.identityTopUpFromPool(
                                    handle, widPtr, resolverHandle, account, idPtr, amount,
                                    waitResultOut)
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// Shielded → a token's shielded pool. The Type 28
    /// `TokenPurchaseFromShieldedPool` transition: notes from `walletId`'s
    /// shielded balance on `account` pay `totalAgreedPrice` credits plus the
    /// pool-paid fee (`estimateShieldedFee(kind: .tokenPurchaseFromPool)`),
    /// and `tokenCount` tokens of the token at `tokenPosition` of
    /// `contractId` are minted as a note to the wallet's own address in the
    /// token's shielded pool. Rust checks the token, the network and the
    /// notes, builds, broadcasts, records the activity and requests a
    /// shielded sync to look for the purchase.
    ///
    /// Returning means submitted, not confirmed: Platform accepted the
    /// purchase. The proof in its answer shows the state the purchase
    /// affects, which alone does not show that it executed (a verified
    /// receipt of its success does, when the node sent one: see the evidence
    /// of `shieldedTokenPurchaseFromPoolWithWaitResult`). Either way its
    /// activity row stays pending (and its notes reserved) until a shielded
    /// sync confirms it once it lands. Do not retry it.
    ///
    /// `totalAgreedPrice` is the price the buyer agreed to; Drive refuses
    /// the purchase unless it covers the token's configured price for
    /// `tokenCount`. Rust watches the token's pool for the wallet, so the
    /// shielded sync that confirms the purchase also finds the bought tokens
    /// (`shieldedTokenPoolBalances(walletId:)`).
    ///
    /// `resolver` supplies the per-operation Orchard spend authority (see
    /// [`shieldedTransfer`]). No identity is involved.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// spend may have reached a node and its result is not proved (a
    /// failed result wait, a node's refusal or consensus verdict
    /// included): it may already be on chain or may still execute, so the
    /// caller must NOT retry (the spent notes stay reserved Rust-side
    /// until a shielded sync sees the purchase land).
    ///
    /// Admitted until its result is delivered, as [`shieldedTransfer`] is.
    public func shieldedTokenPurchaseFromPool(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        contractId: Data,
        tokenPosition: UInt16,
        tokenCount: UInt64,
        totalAgreedPrice: UInt64
    ) async throws {
        try await shieldedTokenPurchaseFromPool(
            walletId: walletId, resolver: resolver, account: account, contractId: contractId,
            tokenPosition: tokenPosition, tokenCount: tokenCount,
            totalAgreedPrice: totalAgreedPrice, waitEvidence: .discard
        )
    }

    /// ``shieldedTokenPurchaseFromPool(walletId:resolver:account:contractId:tokenPosition:tokenCount:totalAgreedPrice:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the notes it spent stay reserved and it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/tokenPurchaseFromShieldedPool``,
    /// carries the wait as it came. The proof in that wait shows the state
    /// the transition affects, which alone does not prove that this
    /// transition executed. A verified receipt of its success, when the node
    /// sent one, does: the step's ``WaitEvidence/executionProved`` says
    /// which. The wallet keeps the write pending until a shielded sync
    /// confirms it either way, as the plain call's success says.
    public func shieldedTokenPurchaseFromPoolWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        contractId: Data,
        tokenPosition: UInt16,
        tokenCount: UInt64,
        totalAgreedPrice: UInt64
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenPurchaseFromPool(
            walletId: walletId, resolver: resolver, account: account, contractId: contractId,
            tokenPosition: tokenPosition, tokenCount: tokenCount,
            totalAgreedPrice: totalAgreedPrice, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenPurchaseFromPool<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        contractId: Data,
        tokenPosition: UInt16,
        tokenCount: UInt64,
        totalAgreedPrice: UInt64,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard contractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "contractId must be exactly 32 bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted through the call and the result delivery, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedTokenPurchaseFromPool") {
            handle -> Evidence in
            // Guaranteed resolver keepalive across the FFI call:
            // same rationale as `shieldedTransfer`.
            return try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try contractId.withUnsafeBytes { cidRaw -> Evidence in
                        guard let cidPtr = cidRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "contractId baseAddress is nil"
                            )
                        }
                        return try waitEvidence.walletCall({ waitResultOut in
                            calls.tokenPurchaseFromPool(
                                handle,
                                widPtr,
                                resolverHandle,
                                account,
                                cidPtr,
                                tokenPosition,
                                tokenCount,
                                totalAgreedPrice,
                                waitResultOut
                            )
                        }, value: {}).evidence
                    }
                }
            }
        }
    }

    /// A token's shielded pool → an Orchard address in the same pool. The
    /// Type 26 `TokenShieldedTransferWithShieldedFee` transition: `amount`
    /// of the token at `tokenContractPosition` of `dataContractId`, in the
    /// token's smallest unit, leaves `walletId`'s notes on `account` in the
    /// token's shielded pool for `recipientRaw43` (the same raw 43-byte
    /// Orchard address `shieldedTransfer` takes), the change goes back to
    /// the account, and the fee is paid from the account's notes in the
    /// credit pool. Rust checks the token, the network and both note sets,
    /// builds, broadcasts, records the activity (kind tag 11) and requests a
    /// shielded sync when the transfer may be on the network.
    ///
    /// Returning means submitted, not confirmed: Platform accepted the
    /// transfer. The proof in its answer shows the state the transfer
    /// affects, which alone does not show that it executed (a verified
    /// receipt of its success does, when the node sent one: see the evidence
    /// of `shieldedTokenTransferWithWaitResult`). Either way its activity row
    /// stays pending (and its notes in both pools reserved,
    /// `ShieldedTokenPoolBalance.reservedBalance`) until a shielded sync
    /// confirms it once it lands. Do not retry it.
    ///
    /// `resolver` supplies the per-operation Orchard spend authority (see
    /// [`shieldedTransfer`]). No identity is involved.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// spend may have reached a node and its result is not proved: it may
    /// already be on chain or may still execute, so the caller must NOT
    /// retry. Other refusals (not enough tokens or fee notes, too many
    /// notes, no recorded anchor yet, a token without a shielded pool)
    /// carry Rust's reason in the thrown error.
    public func shieldedTokenTransfer(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientRaw43: Data,
        amount: UInt64
    ) async throws {
        try await shieldedTokenTransfer(
            walletId: walletId, resolver: resolver, account: account,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientRaw43: recipientRaw43, amount: amount, waitEvidence: .discard
        )
    }

    /// ``shieldedTokenTransfer(walletId:resolver:account:dataContractId:tokenContractPosition:recipientRaw43:amount:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the notes it spent stay reserved and it must not be sent again.
    ///
    /// Its one step,
    /// ``WalletWriteStep/tokenShieldedTransferWithShieldedFee``, carries the
    /// wait as it came. The proof in that wait shows the state the
    /// transition affects, which alone does not prove that this transition
    /// executed. A verified receipt of its success, when the node sent one,
    /// does: the step's ``WaitEvidence/executionProved`` says which. The
    /// wallet keeps the write pending until a shielded sync confirms it
    /// either way, as the plain call's success says.
    public func shieldedTokenTransferWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientRaw43: Data,
        amount: UInt64
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenTransfer(
            walletId: walletId, resolver: resolver, account: account,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientRaw43: recipientRaw43, amount: amount, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenTransfer<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientRaw43: Data,
        amount: UInt64,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }
        guard recipientRaw43.count == 43 else {
            throw PlatformWalletError.invalidParameter(
                "recipient must be exactly 43 raw Orchard bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted from before the FFI call until its result is converted, so
        // `shutdown()` waits for a transfer already past this point instead
        // of destroying the handle under it.
        return try await withAdmittedNativeOperation("shieldedTokenTransfer") {
            handle -> Evidence in
            // Guaranteed resolver keepalive across the FFI call:
            // same rationale as `shieldedTransfer`. The handle is read here,
            // inside the admitted body, because the raw pointer is not
            // `Sendable` (the resolver is).
            return try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                        guard let cidPtr = cidRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "dataContractId baseAddress is nil"
                            )
                        }
                        return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                            guard let recipientPtr = recipientRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "recipient baseAddress is nil"
                                )
                            }
                            return try waitEvidence.walletCall({ waitResultOut in
                                platform_wallet_manager_shielded_token_transfer_with_wait_result(
                                    handle,
                                    widPtr,
                                    resolverHandle,
                                    account,
                                    cidPtr,
                                    tokenContractPosition,
                                    recipientPtr,
                                    amount,
                                    waitResultOut
                                )
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// An identity's token balance → the token's shielded pool. A batch
    /// carrying `TokenTransition::Shield`: `amount` of the token at
    /// `tokenContractPosition` of `dataContractId`, in the token's smallest
    /// unit, leaves `identityId`'s token balance and becomes one note
    /// addressed to `shieldedAccount`'s default Orchard address. Rust checks
    /// that the network serves it and that the token has a pool, watches the
    /// pool, picks the signing key, checks the identity's credits for the
    /// fee, builds, broadcasts and requests a shielded sync.
    ///
    /// `identitySigner` signs with the identity's AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do; the identity pays
    /// the fee in credits. No mnemonic resolver is involved. Borrowed for the
    /// duration of the call.
    ///
    /// Returns the identity's balance of the token that the result proof
    /// shows. The note appears in `shieldedTokenPoolBalances(walletId:)`
    /// once a shielded sync finds it.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the shield
    /// may have reached a node and its result is not proved. Don't repeat
    /// the call on that error: wait for a shielded sync and read the
    /// balances first. Rust keeps a record of the shield, and while its
    /// outcome is still unknown it builds a further shield of this token
    /// from this identity so that at most one of the two lands, or refuses
    /// it with `.shieldedIdentityDebitPending` until a shielded sync has
    /// looked for the first. Once a sync has found the first shield's note,
    /// a further call is a new shield that moves `amount` again. Other
    /// refusals (a token without a shielded pool, not
    /// enough credits, a missing signing key) carry Rust's reason in the
    /// thrown error.
    ///
    /// Admitted until its balance is returned, as [`shieldedTransfer`] is.
    /// It queues behind an asset-lock funding on the same wallet, as
    /// [`shieldedShieldFromIdentity`] does.
    @discardableResult
    public func shieldedTokenShieldFromIdentity(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> UInt64 {
        try await shieldedTokenShieldFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            amount: amount, identitySigner: identitySigner, waitEvidence: .discard
        ).value
    }

    /// ``shieldedTokenShieldFromIdentity(walletId:shieldedAccount:identityId:dataContractId:tokenContractPosition:amount:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// identity's balance of the token. Refuses, fails and succeeds exactly
    /// as the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which it must not be sent again. It spends no notes: the identity
    /// pays.
    ///
    /// Its one step, ``WalletWriteStep/tokenShield``, carries the wait as it
    /// came. The proof in that wait shows the state the transition affects,
    /// which alone does not prove that this transition executed. A verified
    /// receipt of its success, when the node sent one, does: the step's
    /// ``WaitEvidence/executionProved`` says which. The wallet keeps the
    /// write pending until a shielded sync confirms it either way, as the
    /// plain call's success says.
    public func shieldedTokenShieldFromIdentityWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await shieldedTokenShieldFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            amount: amount, identitySigner: identitySigner, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func shieldedTokenShieldFromIdentity<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }

        // Admitted through the call and the delivery of the balance, as in
        // `shieldedTransfer`.
        typealias Written = (value: UInt64, evidence: Evidence)
        return try await withAdmittedNativeOperation("shieldedTokenShieldFromIdentity") {
            handle -> Written in
            // Rust writes the proven token balance here on success and leaves
            // the slot untouched on every error path, which throws.
            var newTokenBalance: UInt64 = 0
            // Guaranteed signer keepalive across the whole FFI call: same
            // rationale as `shieldedShield`, which also explains why the
            // signer handle is read in here.
            return try withExtendedLifetime(identitySigner) { () -> Written in
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Written in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Written in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try dataContractId.withUnsafeBytes { cidRaw -> Written in
                            guard let cidPtr = cidRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "dataContractId baseAddress is nil"
                                )
                            }
                            return try waitEvidence.walletCall({ waitResultOut in
                                platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result(
                                    handle,
                                    widPtr,
                                    shieldedAccount,
                                    idPtr,
                                    cidPtr,
                                    tokenContractPosition,
                                    amount,
                                    signerHandle,
                                    &newTokenBalance,
                                    waitResultOut
                                )
                            }, value: { newTokenBalance })
                        }
                    }
                }
            }
        }
    }

    /// An identity's credits → tokens in the token's shielded pool. A batch
    /// carrying `TokenTransition::DirectPurchaseToPool`: `identityId` buys
    /// `tokenCount` of the token at `tokenContractPosition` of
    /// `dataContractId`, in the token's smallest unit, at its direct purchase
    /// price, and the tokens become one note addressed to `shieldedAccount`'s
    /// default Orchard address. The identity's token balance does not change.
    /// Rust checks that the network serves it and that the token has a pool,
    /// watches the pool, picks the signing key, checks the identity's
    /// credits, builds, broadcasts and requests a shielded sync.
    ///
    /// `totalAgreedPrice` is the most the buyer agrees to pay for the whole
    /// count, in credits, passed to Rust as given. Platform resolves the
    /// price from the token's schedule, charges it when it is no more than
    /// the agreed one and refuses the purchase otherwise.
    ///
    /// `identitySigner` signs with the identity's AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do; the identity pays
    /// the price and the fee in credits. No mnemonic resolver is involved.
    /// Borrowed for the duration of the call.
    ///
    /// Returning means the result proof showed the token's pool, not that
    /// the note is there yet: it appears in
    /// `shieldedTokenPoolBalances(walletId:)` once a shielded sync finds it.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// purchase may have reached a node and its result is not proved; a
    /// refusal by Platform after the broadcast, a price above the agreed one
    /// included, reads the same. Don't repeat the call on that error: wait
    /// for a shielded sync, then read the price and the balances first. Rust
    /// keeps a record of the purchase, shared with
    /// [`shieldedTokenShieldFromIdentity`], and while its outcome is still
    /// unknown it builds a further deposit of this token from this identity
    /// so that at most one of the two lands, or refuses it with
    /// `.shieldedIdentityDebitPending` until a shielded sync has looked for
    /// the first. Once a sync has found the note, a further call is a new
    /// purchase that pays again. Other refusals (a token without a shielded
    /// pool, not enough credits for the agreed price and the fee, a missing
    /// signing key) carry Rust's reason in the thrown error.
    ///
    /// Admitted until it returns, as [`shieldedTokenShieldFromIdentity`] is.
    public func shieldedTokenPurchaseToPoolFromIdentity(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        tokenCount: UInt64,
        totalAgreedPrice: UInt64,
        identitySigner: KeychainSigner
    ) async throws {
        try await shieldedTokenPurchaseToPoolFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            tokenCount: tokenCount, totalAgreedPrice: totalAgreedPrice,
            identitySigner: identitySigner, waitEvidence: .discard
        )
    }

    /// ``shieldedTokenPurchaseToPoolFromIdentity(walletId:shieldedAccount:identityId:dataContractId:tokenContractPosition:tokenCount:totalAgreedPrice:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which it
    /// must not be sent again. It spends no notes: the identity pays.
    ///
    /// Its one step, ``WalletWriteStep/tokenDirectPurchaseToPool``, carries
    /// the wait as it came. The proof in that wait shows the state the
    /// transition affects, which alone does not prove that this transition
    /// executed. A verified receipt of its success, when the node sent one,
    /// does: the step's ``WaitEvidence/executionProved`` says which. The
    /// wallet keeps the write pending until a shielded sync confirms it
    /// either way, as the plain call's success says.
    public func shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        tokenCount: UInt64,
        totalAgreedPrice: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenPurchaseToPoolFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            tokenCount: tokenCount, totalAgreedPrice: totalAgreedPrice,
            identitySigner: identitySigner, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenPurchaseToPoolFromIdentity<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        tokenCount: UInt64,
        totalAgreedPrice: UInt64,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }

        return try await withAdmittedNativeOperation("shieldedTokenPurchaseToPoolFromIdentity") {
            handle -> Evidence in
            // Guaranteed signer keepalive across the whole FFI call: same
            // rationale as `shieldedShield`, which also explains why the
            // signer handle is read in here.
            return try withExtendedLifetime(identitySigner) { () -> Evidence in
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Evidence in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                            guard let cidPtr = cidRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "dataContractId baseAddress is nil"
                                )
                            }
                            return try waitEvidence.walletCall({ waitResultOut in
                                platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result(
                                    handle,
                                    widPtr,
                                    shieldedAccount,
                                    idPtr,
                                    cidPtr,
                                    tokenContractPosition,
                                    tokenCount,
                                    totalAgreedPrice,
                                    signerHandle,
                                    waitResultOut
                                )
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// New tokens → the token's shielded pool. A batch carrying
    /// `TokenTransition::MintToPool`: `amount` of the token at
    /// `tokenContractPosition` of `dataContractId`, in the token's smallest
    /// unit, is created as one note addressed to `shieldedAccount`'s default
    /// Orchard address. The tokens are new supply: no balance of
    /// `identityId` changes. Rust checks that the network serves it, that the
    /// token has a pool and that the identity may mint into it by itself,
    /// watches the pool, picks the signing key, checks the identity's
    /// credits for the fee, builds, broadcasts and requests a shielded sync.
    ///
    /// The identity mints alone: no group action is proposed or co-signed
    /// here. `publicNote` is the mint's optional public note, passed to Rust
    /// as given; `nil` or an empty string means none. A note holding a NUL
    /// character is refused here, since it cannot cross as a C string whole.
    ///
    /// `identitySigner` signs with the identity's AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do; the identity pays
    /// the fee in credits. No mnemonic resolver is involved. Borrowed for the
    /// duration of the call.
    ///
    /// Returning means the result proof showed the token's pool, not that
    /// the note is there yet: it appears in
    /// `shieldedTokenPoolBalances(walletId:)` once a shielded sync finds it.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the mint
    /// may have reached a node and its result is not proved; a refusal by
    /// Platform after the broadcast (the token's maximum supply, a paused
    /// token) reads the same. Don't repeat the call on that error: wait for a
    /// shielded sync and read the balances first. Rust keeps a record of the
    /// mint, shared with [`shieldedTokenShieldFromIdentity`], and while its
    /// outcome is still unknown it builds a further deposit of this token
    /// from this identity so that at most one of the two lands, or refuses
    /// it with `.shieldedIdentityDebitPending` until a shielded sync has
    /// looked for the first. Once a sync has found the note, a further call
    /// is a new mint of `amount`. Other refusals (a token without a shielded
    /// pool, a token whose configuration does not let this identity mint into
    /// the pool by itself, not enough credits for the fee, a missing signing
    /// key) carry Rust's reason in the thrown error; nothing was sent.
    ///
    /// Admitted until it returns, as [`shieldedTokenShieldFromIdentity`] is.
    public func shieldedTokenMintToPoolFromIdentity(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        publicNote: String?,
        identitySigner: KeychainSigner
    ) async throws {
        try await shieldedTokenMintToPoolFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            amount: amount, publicNote: publicNote, identitySigner: identitySigner,
            waitEvidence: .discard
        )
    }

    /// ``shieldedTokenMintToPoolFromIdentity(walletId:shieldedAccount:identityId:dataContractId:tokenContractPosition:amount:publicNote:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which it
    /// must not be sent again. It spends no notes: the identity pays.
    ///
    /// Its one step, ``WalletWriteStep/tokenMintToPool``, carries the wait
    /// as it came. The proof in that wait shows the state the transition
    /// affects, which alone does not prove that this transition executed. A
    /// verified receipt of its success, when the node sent one, does: the
    /// step's ``WaitEvidence/executionProved`` says which. The wallet keeps
    /// the write pending until a shielded sync confirms it either way, as
    /// the plain call's success says.
    public func shieldedTokenMintToPoolFromIdentityWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        publicNote: String?,
        identitySigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenMintToPoolFromIdentity(
            walletId: walletId, shieldedAccount: shieldedAccount, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            amount: amount, publicNote: publicNote, identitySigner: identitySigner,
            waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenMintToPoolFromIdentity<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        publicNote: String?,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }
        // The note crosses as a C string, which ends at its first zero byte:
        // a note holding one would be signed cut short.
        if let publicNote, publicNote.utf8.contains(0) {
            throw PlatformWalletError.invalidParameter(
                "publicNote must not contain a NUL character"
            )
        }

        return try await withAdmittedNativeOperation("shieldedTokenMintToPoolFromIdentity") {
            handle -> Evidence in
            // Guaranteed signer keepalive across the whole FFI call: same
            // rationale as `shieldedShield`, which also explains why the
            // signer handle is read in here.
            return try withExtendedLifetime(identitySigner) { () -> Evidence in
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Evidence in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                            guard let cidPtr = cidRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "dataContractId baseAddress is nil"
                                )
                            }
                            // NULL for no note. Rust copies the note before
                            // its worker runs, so the C string only has to
                            // live through the call.
                            let mint: (UnsafePointer<CChar>?) throws -> Evidence = { notePtr in
                                return try waitEvidence.walletCall({ waitResultOut in
                                    platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result(
                                        handle,
                                        widPtr,
                                        shieldedAccount,
                                        idPtr,
                                        cidPtr,
                                        tokenContractPosition,
                                        amount,
                                        notePtr,
                                        signerHandle,
                                        waitResultOut
                                    )
                                }, value: {}).evidence
                            }
                            if let publicNote {
                                return try publicNote.withCString { try mint($0) }
                            }
                            return try mint(nil)
                        }
                    }
                }
            }
        }
    }

    /// A token's shielded pool → another Orchard address in that pool, with
    /// the fee paid by an identity. A batch carrying
    /// `TokenTransition::ShieldedTransfer`: `amount` of the token at
    /// `tokenContractPosition` of `dataContractId`, in the token's smallest
    /// unit, leaves `walletId`'s notes on `account` in the token's shielded
    /// pool for `recipientRaw43`, and the change goes back to the account.
    /// Unlike [`shieldedTokenTransfer`], no note of the credit pool is spent:
    /// `identityId` signs the batch and pays the fee in credits. Its token
    /// balance does not change.
    ///
    /// Rust checks that the network serves it and that the token has a pool,
    /// selects and reserves the notes, checks the identity's credits for the
    /// fee, picks the signing key, builds, broadcasts and requests a shielded
    /// sync. There is no fee quote for this kind: Platform meters the fee.
    ///
    /// `resolver` supplies the per-operation Orchard spend authority, as for
    /// [`shieldedTokenTransfer`]. `identitySigner` signs with the identity's
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions
    /// do. Both are borrowed for the duration of the call.
    ///
    /// Returning means the nullifiers of the spent token notes were proved
    /// spent. That does not prove this transfer paid `recipientRaw43`:
    /// another spend of the same notes leaves the same evidence. The notes
    /// stay reserved, and `shieldedTokenPoolBalances(walletId:)` shows them
    /// as pending, until a shielded sync has seen them spent. No shielded
    /// activity entry is written.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// transfer may have reached a node and its result is not proved; a
    /// refusal by Platform after the broadcast (a paused token, a root the
    /// pool forgot meanwhile) reads the same. Its notes stay reserved until
    /// a shielded sync has seen them spent or has shown that the transfer
    /// can no longer execute, so don't repeat the call before the pending
    /// amount has settled. Every other error was raised before anything was
    /// sent, holds no note and carries Rust's reason: a token without a
    /// shielded pool, an amount the free notes do not cover or cover only
    /// with more notes than one batch carries, not enough credits for the
    /// fee, notes whose root the pool does not record (sync first), a missing
    /// signing key.
    ///
    /// Admitted until it returns, as [`shieldedTokenTransfer`] is.
    public func shieldedTokenTransferFromIdentity(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientRaw43: Data,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws {
        try await shieldedTokenTransferFromIdentity(
            walletId: walletId, resolver: resolver, account: account, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientRaw43: recipientRaw43, amount: amount, identitySigner: identitySigner,
            waitEvidence: .discard
        )
    }

    /// ``shieldedTokenTransferFromIdentity(walletId:resolver:account:identityId:dataContractId:tokenContractPosition:recipientRaw43:amount:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the token notes it spent stay reserved and it must not be sent again
    /// before the pending amount has settled. Only its fee comes from the
    /// identity.
    ///
    /// Its one step, ``WalletWriteStep/tokenShieldedTransfer``, carries the
    /// wait as it came. The proof in that wait shows the state the
    /// transition affects, which alone does not prove that this transition
    /// executed. A verified receipt of its success, when the node sent one,
    /// does: the step's ``WaitEvidence/executionProved`` says which. The
    /// wallet keeps the write pending until a shielded sync confirms it
    /// either way, as the plain call's success says.
    public func shieldedTokenTransferFromIdentityWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientRaw43: Data,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenTransferFromIdentity(
            walletId: walletId, resolver: resolver, account: account, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientRaw43: recipientRaw43, amount: amount, identitySigner: identitySigner,
            waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenTransferFromIdentity<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientRaw43: Data,
        amount: UInt64,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }
        guard recipientRaw43.count == 43 else {
            throw PlatformWalletError.invalidParameter(
                "recipient must be exactly 43 raw Orchard bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        return try await withAdmittedNativeOperation("shieldedTokenTransferFromIdentity") {
            handle -> Evidence in
            // Guaranteed keepalive of the resolver and the signer across the
            // FFI call, whose vtable callbacks fire during it.
            return try withExtendedLifetime((resolver, identitySigner)) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Evidence in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                            guard let cidPtr = cidRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "dataContractId baseAddress is nil"
                                )
                            }
                            return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                                guard let recipientPtr = recipientRaw.baseAddress?
                                    .assumingMemoryBound(to: UInt8.self)
                                else {
                                    throw PlatformWalletError.invalidParameter(
                                        "recipient baseAddress is nil"
                                    )
                                }
                                return try waitEvidence.walletCall({ waitResultOut in
                                    platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result(
                                        handle,
                                        widPtr,
                                        resolverHandle,
                                        account,
                                        idPtr,
                                        cidPtr,
                                        tokenContractPosition,
                                        recipientPtr,
                                        amount,
                                        signerHandle,
                                        waitResultOut
                                    )
                                }, value: {}).evidence
                            }
                        }
                    }
                }
            }
        }
    }

    /// A token's shielded pool → an existing identity's token balance, with
    /// the fee paid by an identity. A batch carrying
    /// `TokenTransition::Unshield`: `amount` of the token at
    /// `tokenContractPosition` of `dataContractId`, in the token's smallest
    /// unit, leaves `walletId`'s notes on `account` in the token's shielded
    /// pool for `recipientIdentityId`'s token balance, and the change goes
    /// back to the account. Unlike [`shieldedTokenUnshield`], no note of the
    /// credit pool is spent: `identityId` signs the batch and pays the fee in
    /// credits. The recipient is any identity, `identityId` or another.
    ///
    /// Rust checks that the network serves it and that the token has a pool,
    /// bounds the amount, selects and reserves the notes, checks the
    /// identity's credits for the fee, picks the signing key, builds,
    /// broadcasts and requests a shielded sync. There is no fee quote for
    /// this kind: Platform meters the fee.
    ///
    /// `resolver` supplies the per-operation Orchard spend authority, as for
    /// [`shieldedTokenUnshield`]. `identitySigner` signs with the identity's
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions
    /// do. Both are borrowed for the duration of the call.
    ///
    /// Returning means the proof the unshield came back with shows the
    /// recipient's token balance. That does not prove this unshield changed
    /// it. The notes stay reserved, and
    /// `shieldedTokenPoolBalances(walletId:)` shows them as pending, until a
    /// shielded sync has seen them spent. No shielded activity entry is
    /// written.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// unshield may have reached a node and its result is not proved; a
    /// refusal by Platform after the broadcast (a recipient that does not
    /// exist, a paused token, a root the pool forgot meanwhile) reads the
    /// same. Its notes stay reserved until a shielded sync has seen them
    /// spent or has shown that the unshield can no longer execute, so don't
    /// repeat the call before the pending amount has settled. Every other
    /// error was raised before anything was sent, holds no note and carries
    /// Rust's reason.
    ///
    /// Admitted until it returns, as [`shieldedTokenUnshield`] is.
    public func shieldedTokenUnshieldFromIdentity(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientIdentityId: Data,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws {
        try await shieldedTokenUnshieldFromIdentity(
            walletId: walletId, resolver: resolver, account: account, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientIdentityId: recipientIdentityId, amount: amount,
            identitySigner: identitySigner, waitEvidence: .discard
        )
    }

    /// ``shieldedTokenUnshieldFromIdentity(walletId:resolver:account:identityId:dataContractId:tokenContractPosition:recipientIdentityId:amount:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the token notes it spent stay reserved and it must not be sent again
    /// before the pending amount has settled. Only its fee comes from the
    /// identity.
    ///
    /// Its one step, ``WalletWriteStep/tokenUnshield``, carries the wait as
    /// it came. The proof in that wait shows the state the transition
    /// affects, which alone does not prove that this transition executed. A
    /// verified receipt of its success, when the node sent one, does: the
    /// step's ``WaitEvidence/executionProved`` says which. The wallet keeps
    /// the write pending until a shielded sync confirms it either way, as
    /// the plain call's success says.
    public func shieldedTokenUnshieldFromIdentityWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientIdentityId: Data,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenUnshieldFromIdentity(
            walletId: walletId, resolver: resolver, account: account, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientIdentityId: recipientIdentityId, amount: amount,
            identitySigner: identitySigner, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenUnshieldFromIdentity<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientIdentityId: Data,
        amount: UInt64,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }
        guard recipientIdentityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "recipientIdentityId must be exactly 32 bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        return try await withAdmittedNativeOperation("shieldedTokenUnshieldFromIdentity") {
            handle -> Evidence in
            // Guaranteed keepalive of the resolver and the signer across the
            // FFI call, whose vtable callbacks fire during it.
            return try withExtendedLifetime((resolver, identitySigner)) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Evidence in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                            guard let cidPtr = cidRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "dataContractId baseAddress is nil"
                                )
                            }
                            return try recipientIdentityId.withUnsafeBytes { recipientRaw -> Evidence in
                                guard let recipientPtr = recipientRaw.baseAddress?
                                    .assumingMemoryBound(to: UInt8.self)
                                else {
                                    throw PlatformWalletError.invalidParameter(
                                        "recipientIdentityId baseAddress is nil"
                                    )
                                }
                                return try waitEvidence.walletCall({ waitResultOut in
                                    platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result(
                                        handle,
                                        widPtr,
                                        resolverHandle,
                                        account,
                                        idPtr,
                                        cidPtr,
                                        tokenContractPosition,
                                        recipientPtr,
                                        amount,
                                        signerHandle,
                                        waitResultOut
                                    )
                                }, value: {}).evidence
                            }
                        }
                    }
                }
            }
        }
    }

    /// Destroy tokens held in a token's shielded pool, with the fee paid by
    /// the identity that burns. A batch carrying
    /// `TokenTransition::BurnFromPool`: `amount` of the token at
    /// `tokenContractPosition` of `dataContractId`, in the token's smallest
    /// unit, leaves `walletId`'s notes on `account` in the token's shielded
    /// pool and exists no more, and the change goes back to the account. The
    /// pool and the token's total supply both fall by `amount`; no identity's
    /// balance changes, and a burn cannot be undone. No note of the credit
    /// pool is spent: `identityId` signs the batch and pays the fee in
    /// credits.
    ///
    /// Rust checks that the network serves it, that the token has a pool and
    /// that the token's manual burning rule lets `identityId` burn by itself
    /// (no group takes part and no public note is sent), bounds the amount,
    /// selects and reserves the notes, checks the identity's credits for the
    /// fee, picks the signing key, builds, broadcasts and requests a shielded
    /// sync. There is no fee quote for this kind: Platform meters the fee.
    ///
    /// `resolver` supplies the per-operation Orchard spend authority, as for
    /// [`shieldedTokenUnshield`]. `identitySigner` signs with the identity's
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions
    /// do. Both are borrowed for the duration of the call.
    ///
    /// Returning means the nullifiers of the spent notes were proved spent.
    /// That does not prove this burn spent them. The notes stay reserved, and
    /// `shieldedTokenPoolBalances(walletId:)` shows them as pending, until a
    /// shielded sync has seen them spent. No shielded activity entry is
    /// written.
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the burn
    /// may have reached a node and its result is not proved; a refusal by
    /// Platform after the broadcast (a paused token, a pool holding fewer
    /// notes than the token asks for, a root the pool forgot meanwhile) reads
    /// the same. Its notes stay reserved until a shielded sync has seen them
    /// spent or has shown that the burn can no longer execute, so don't
    /// repeat the call before the pending amount has settled. Every other
    /// error was raised before anything was sent, holds no note and carries
    /// Rust's reason.
    ///
    /// Admitted until it returns, as [`shieldedTokenUnshield`] is.
    public func shieldedTokenBurnFromPoolFromIdentity(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws {
        try await shieldedTokenBurnFromPoolFromIdentity(
            walletId: walletId, resolver: resolver, account: account, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            amount: amount, identitySigner: identitySigner, waitEvidence: .discard
        )
    }

    /// ``shieldedTokenBurnFromPoolFromIdentity(walletId:resolver:account:identityId:dataContractId:tokenContractPosition:amount:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the token notes it spent stay reserved and it must not be sent again
    /// before the pending amount has settled. Only its fee comes from the
    /// identity.
    ///
    /// Its one step, ``WalletWriteStep/tokenBurnFromPool``, carries the wait
    /// as it came. The proof in that wait shows the state the transition
    /// affects, which alone does not prove that this transition executed. A
    /// verified receipt of its success, when the node sent one, does: the
    /// step's ``WaitEvidence/executionProved`` says which. The wallet keeps
    /// the write pending until a shielded sync confirms it either way, as
    /// the plain call's success says.
    public func shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        identitySigner: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenBurnFromPoolFromIdentity(
            walletId: walletId, resolver: resolver, account: account, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            amount: amount, identitySigner: identitySigner, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenBurnFromPoolFromIdentity<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        identityId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        amount: UInt64,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        return try await withAdmittedNativeOperation("shieldedTokenBurnFromPoolFromIdentity") {
            handle -> Evidence in
            // Guaranteed keepalive of the resolver and the signer across the
            // FFI call, whose vtable callbacks fire during it.
            return try withExtendedLifetime((resolver, identitySigner)) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                let signerHandle = identitySigner.handle
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try identityId.withUnsafeBytes { idRaw -> Evidence in
                        guard let idPtr = idRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "identityId baseAddress is nil"
                            )
                        }
                        return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                            guard let cidPtr = cidRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "dataContractId baseAddress is nil"
                                )
                            }
                            return try waitEvidence.walletCall({ waitResultOut in
                                platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result(
                                    handle,
                                    widPtr,
                                    resolverHandle,
                                    account,
                                    idPtr,
                                    cidPtr,
                                    tokenContractPosition,
                                    amount,
                                    signerHandle,
                                    waitResultOut
                                )
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// A token's shielded pool → an existing identity's token balance. The
    /// Type 27 `TokenUnshieldWithShieldedFee` transition: `amount` of the
    /// token at `tokenContractPosition` of `dataContractId`, in the token's
    /// smallest unit, leaves `walletId`'s notes on `account` in the token's
    /// shielded pool for the token balance of `recipientIdentityId` (32
    /// bytes), the change goes back to the account, and the fee is paid from
    /// the account's notes in the credit pool. Rust checks, selects, builds,
    /// broadcasts, records the activity (kind tag 12) and requests a shielded
    /// sync when the unshield may be on the network.
    ///
    /// Returning means submitted, not confirmed, as for
    /// `shieldedTokenTransfer`: the activity row stays pending (and the notes
    /// in both pools reserved) until a shielded sync confirms it. Do not
    /// retry it. `resolver` supplies the per-operation Orchard spend
    /// authority (see [`shieldedTransfer`]).
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the spend
    /// may have reached a node and its result is not proved: the caller must
    /// NOT retry. Other refusals carry Rust's reason in the thrown error.
    public func shieldedTokenUnshield(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientIdentityId: Data,
        amount: UInt64
    ) async throws {
        try await shieldedTokenUnshield(
            walletId: walletId, resolver: resolver, account: account,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientIdentityId: recipientIdentityId, amount: amount, waitEvidence: .discard
        )
    }

    /// ``shieldedTokenUnshield(walletId:resolver:account:dataContractId:tokenContractPosition:recipientIdentityId:amount:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the write succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the notes it spent stay reserved and it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/tokenUnshieldWithShieldedFee``,
    /// carries the wait as it came. The proof in that wait shows the state
    /// the transition affects, which alone does not prove that this
    /// transition executed. A verified receipt of its success, when the node
    /// sent one, does: the step's ``WaitEvidence/executionProved`` says
    /// which. The wallet keeps the write pending until a shielded sync
    /// confirms it either way, as the plain call's success says.
    public func shieldedTokenUnshieldWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientIdentityId: Data,
        amount: UInt64
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedTokenUnshield(
            walletId: walletId, resolver: resolver, account: account,
            dataContractId: dataContractId, tokenContractPosition: tokenContractPosition,
            recipientIdentityId: recipientIdentityId, amount: amount, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedTokenUnshield<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        recipientIdentityId: Data,
        amount: UInt64,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }
        guard recipientIdentityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "recipientIdentityId must be exactly 32 bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted from before the FFI call until its result is converted, so
        // `shutdown()` waits for an unshield already past this point instead
        // of destroying the handle under it.
        return try await withAdmittedNativeOperation("shieldedTokenUnshield") {
            handle -> Evidence in
            // Guaranteed resolver keepalive across the FFI call:
            // same rationale as `shieldedTransfer`. The handle is read here,
            // inside the admitted body, because the raw pointer is not
            // `Sendable` (the resolver is).
            return try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try dataContractId.withUnsafeBytes { cidRaw -> Evidence in
                        guard let cidPtr = cidRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "dataContractId baseAddress is nil"
                            )
                        }
                        return try recipientIdentityId.withUnsafeBytes { ridRaw -> Evidence in
                            guard let ridPtr = ridRaw.baseAddress?
                                .assumingMemoryBound(to: UInt8.self)
                            else {
                                throw PlatformWalletError.invalidParameter(
                                    "recipientIdentityId baseAddress is nil"
                                )
                            }
                            return try waitEvidence.walletCall({ waitResultOut in
                                platform_wallet_manager_shielded_token_unshield_with_wait_result(
                                    handle,
                                    widPtr,
                                    resolverHandle,
                                    account,
                                    cidPtr,
                                    tokenContractPosition,
                                    ridPtr,
                                    amount,
                                    waitResultOut
                                )
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// What a token pool spend of `kind` moving `amount` (the token's
    /// smallest unit) of the token at `tokenContractPosition` of
    /// `dataContractId` would take from `walletId`'s notes on `account`, as
    /// Rust chooses them: its fee in credits and the token and credit pool
    /// note counts. Local notes, priced at the network's protocol version,
    /// which one proved read learns first when it is not known yet. Nothing
    /// reserved, no mnemonic. Throws Rust's refusal (a zero amount, too few tokens, too few
    /// credits for the fee, too many notes) exactly as the spend would refuse
    /// on these notes. Async because it waits for a shielded sync pass that
    /// holds the store.
    public func shieldedTokenSpendPreview(
        walletId: Data,
        account: UInt32 = 0,
        dataContractId: Data,
        tokenContractPosition: UInt16,
        kind: ShieldedTokenPoolSpendKind,
        amount: UInt64
    ) async throws -> ShieldedTokenSpendPreview {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }

        let kindByte = kind.rawValue
        // Admitted through the FFI call and the result conversion, as the
        // spends are, so `shutdown()` waits for a preview in flight.
        return try await withAdmittedNativeOperation("shieldedTokenSpendPreview") {
            handle -> ShieldedTokenSpendPreview in
            var fee: UInt64 = 0
            var tokenNotes: UInt32 = 0
            var feeNotes: UInt32 = 0
            try walletId.withUnsafeBytes { widRaw in
                guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                try dataContractId.withUnsafeBytes { cidRaw in
                    guard let cidPtr = cidRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter(
                            "dataContractId baseAddress is nil"
                        )
                    }
                    try platform_wallet_manager_shielded_token_spend_preview(
                        handle,
                        widPtr,
                        account,
                        cidPtr,
                        tokenContractPosition,
                        kindByte,
                        amount,
                        &fee,
                        &tokenNotes,
                        &feeNotes
                    ).check()
                }
            }
            return ShieldedTokenSpendPreview(tokenNotes: tokenNotes, feeNotes: feeNotes, fee: fee)
        }
    }

    /// Whether a token's direct purchase can be paid from the shielded pool,
    /// as Rust reads the token's verified configuration
    /// (`platform_wallet_manager_shielded_token_purchase_availability`).
    public enum ShieldedTokenPurchaseAvailability: UInt8 {
        /// The token has a shielded pool to mint the bought tokens into.
        case available = 0
        /// The token's configuration has no shielded pool.
        case noShieldedPool = 1
        /// The token's configuration could not be read; asking again may
        /// succeed.
        case configurationUnreadable = 2
    }

    /// Whether the token at `tokenPosition` of `contractId` can be bought
    /// with `shieldedTokenPurchaseFromPool`, from the same verified read of
    /// its configuration that purchase refuses on.
    public func shieldedTokenPurchaseAvailability(
        contractId: Data,
        tokenPosition: UInt16
    ) async throws -> ShieldedTokenPurchaseAvailability {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard contractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "contractId must be exactly 32 bytes"
            )
        }

        let handle = self.handle
        let code = try await Task.detached(priority: .userInitiated) { () -> UInt8 in
            var out: UInt8 = 0
            try contractId.withUnsafeBytes { cidRaw in
                guard let cidPtr = cidRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter("contractId baseAddress is nil")
                }
                try platform_wallet_manager_shielded_token_purchase_availability(
                    handle,
                    cidPtr,
                    tokenPosition,
                    &out
                ).check()
            }
            return out
        }.value
        guard let availability = ShieldedTokenPurchaseAvailability(rawValue: code) else {
            throw PlatformWalletError.invalidParameter(
                "unknown token purchase availability \(code)"
            )
        }
        return availability
    }

    /// Watch the shielded pool of the token at `tokenContractPosition` of
    /// `dataContractId` for `walletId`, so every later shielded sync scans it
    /// for the wallet's notes. Rust reads the token's configuration with
    /// proofs first and refuses a token without a shielded pool, or one whose
    /// configuration cannot be read (asking again may succeed); the thrown
    /// error carries Rust's reason. Watching a watched pool again changes
    /// nothing. Returns the token's 32-byte id.
    ///
    /// The new pool is scanned by the next shielded sync
    /// (`syncShieldedNow()` or the background loop).
    public func shieldedTokenPoolWatch(
        walletId: Data,
        dataContractId: Data,
        tokenContractPosition: UInt16
    ) async throws -> Data {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard dataContractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "dataContractId must be exactly 32 bytes"
            )
        }

        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> Data in
            var outTokenId = [UInt8](repeating: 0, count: 32)
            try walletId.withUnsafeBytes { widRaw in
                guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                try dataContractId.withUnsafeBytes { cidRaw in
                    guard let cidPtr = cidRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter(
                            "dataContractId baseAddress is nil"
                        )
                    }
                    try outTokenId.withUnsafeMutableBufferPointer { outBp in
                        try platform_wallet_manager_shielded_token_pool_watch(
                            handle,
                            widPtr,
                            cidPtr,
                            tokenContractPosition,
                            outBp.baseAddress!
                        ).check()
                    }
                }
            }
            return Data(outTokenId)
        }.value
    }

    /// Stop watching `tokenId`'s shielded pool for `walletId`; Rust forgets
    /// the wallet's notes and scan state there. Unwatching a pool not watched
    /// changes nothing. Async because it waits for a shielded sync pass that
    /// holds the store.
    public func shieldedTokenPoolUnwatch(walletId: Data, tokenId: Data) async throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32, tokenId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId and tokenId must be exactly 32 bytes"
            )
        }

        let handle = self.handle
        try await Task.detached(priority: .userInitiated) {
            try walletId.withUnsafeBytes { widRaw in
                guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                try tokenId.withUnsafeBytes { tidRaw in
                    guard let tidPtr = tidRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("tokenId baseAddress is nil")
                    }
                    try platform_wallet_manager_shielded_token_pool_unwatch(
                        handle,
                        widPtr,
                        tidPtr
                    ).check()
                }
            }
        }.value
    }

    /// `walletId`'s tokens in every shielded pool it watches, one entry per
    /// watched pool and bound account, in Rust's order, from the local scan
    /// alone (no network read). Refresh them with a shielded sync
    /// (`syncShieldedNow()`), which scans the watched pools. Async because it
    /// waits for a shielded sync pass that holds the store.
    public func shieldedTokenPoolBalances(
        walletId: Data
    ) async throws -> [ShieldedTokenPoolBalance] {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) {
            try walletId.withUnsafeBytes { raw in
                guard let widPtr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                var rows: UnsafeMutablePointer<ShieldedTokenPoolBalanceFFI>?
                var count: UInt = 0
                let result = platform_wallet_manager_shielded_token_pool_balances(
                    handle,
                    widPtr,
                    &rows,
                    &count
                )
                // The free function accepts null and 0, and Rust resets both
                // before any fallible work, so this is safe on every path.
                defer { platform_wallet_manager_shielded_token_pool_balances_free(rows, count) }
                try result.check()
                guard let rows else { return [ShieldedTokenPoolBalance]() }
                return UnsafeBufferPointer(start: rows, count: Int(count)).map {
                    ShieldedTokenPoolBalance(ffi: $0)
                }
            }
        }.value
    }

    /// Shielded → Core L1 withdraw. Spends notes from `walletId`'s
    /// shielded balance and creates an L1 withdrawal to
    /// `toCoreAddress` (Base58Check string). `coreFeePerByte` is
    /// the L1 fee rate in duffs/byte, a non-zero Fibonacci number; it
    /// defaults to `WithdrawalFees.defaultCoreFeePerByte`.
    ///
    /// `resolver` supplies the per-operation Orchard spend authority
    /// (see [`shieldedTransfer`]).
    ///
    /// Throws `PlatformWalletError.shieldedSpendUnconfirmed` once the
    /// spend may have reached a node and its result is not proved (a
    /// failed result wait, a node's refusal or consensus verdict
    /// included): it may already be on chain or may still execute, so the
    /// caller must NOT retry (the spent notes stay reserved Rust-side
    /// until a later shielded sync resolves them).
    ///
    /// Admitted until its result is delivered, as [`shieldedTransfer`] is.
    public func shieldedWithdraw(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toCoreAddress: String,
        amount: UInt64,
        coreFeePerByte: UInt32 = WithdrawalFees.defaultCoreFeePerByte
    ) async throws {
        try await spendShieldedWithdraw(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toCoreAddress: toCoreAddress,
            amount: amount,
            coreFeePerByte: coreFeePerByte,
            plan: nil,
            waitEvidence: .discard
        )
    }

    /// ``shieldedWithdraw(walletId:resolver:account:toCoreAddress:amount:coreFeePerByte:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the withdrawal succeeded. Refuses, fails and succeeds exactly
    /// as the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/shieldedWithdrawal``, always holds
    /// what the wait established: a withdrawal succeeds only once its wait
    /// returned, so this write gives no absent reason.
    public func shieldedWithdrawWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toCoreAddress: String,
        amount: UInt64,
        coreFeePerByte: UInt32 = WithdrawalFees.defaultCoreFeePerByte
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedWithdraw(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toCoreAddress: toCoreAddress,
            amount: amount,
            coreFeePerByte: coreFeePerByte,
            plan: nil,
            waitEvidence: .keepWalletWrite
        )
    }

    /// `shieldedWithdraw` against a plan from `shieldedPlanWithdrawal` runs
    /// exactly that plan or throws `PlatformWalletError.shieldedPlanChanged`,
    /// with nothing reserved or sent, when the wallet's notes no longer
    /// select it. `coreFeePerByte` has no default here: pass the rate the
    /// plan was made at (`plan.coreFeePerByte`); another rate also throws
    /// `shieldedPlanChanged`.
    public func shieldedWithdraw(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toCoreAddress: String,
        amount: UInt64,
        coreFeePerByte: UInt32,
        plan: ShieldedSpendPlan
    ) async throws {
        try await spendShieldedWithdraw(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toCoreAddress: toCoreAddress,
            amount: amount,
            coreFeePerByte: coreFeePerByte,
            plan: plan,
            waitEvidence: .discard
        )
    }

    /// ``shieldedWithdraw(walletId:resolver:account:toCoreAddress:amount:coreFeePerByte:plan:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the withdrawal succeeded. Refuses, fails and succeeds exactly
    /// as the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which the spent notes stay reserved and the write must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/shieldedWithdrawal``, always holds
    /// what the wait established: a withdrawal succeeds only once its wait
    /// returned, so this write gives no absent reason.
    public func shieldedWithdrawWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        toCoreAddress: String,
        amount: UInt64,
        coreFeePerByte: UInt32,
        plan: ShieldedSpendPlan
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await spendShieldedWithdraw(
            walletId: walletId,
            resolver: resolver,
            account: account,
            toCoreAddress: toCoreAddress,
            amount: amount,
            coreFeePerByte: coreFeePerByte,
            plan: plan,
            waitEvidence: .keepWalletWrite
        )
    }

    /// The body of both `shieldedWithdraw` overloads and their `...WithWaitResult`
    /// forms: the export with the plan's digest when there is a plan, the
    /// spend's own export otherwise, each its `_with_wait_result` form.
    private func spendShieldedWithdraw<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        toCoreAddress: String,
        amount: UInt64,
        coreFeePerByte: UInt32,
        plan: ShieldedSpendPlan?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted through the call and the result delivery, as in
        // `shieldedTransfer`.
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedWithdraw") { handle -> Evidence in
            // Guaranteed resolver keepalive across the FFI call :
            // same rationale as `shieldedTransfer`.
            try withExtendedLifetime(resolver) { () -> Evidence in
                guard let resolverHandle = resolver.handle else {
                    throw PlatformWalletError.invalidParameter(
                        "MnemonicResolver has no handle"
                    )
                }
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try toCoreAddress.withCString { addrCStr in
                        try withPlanDigest(plan) { digest in
                            try waitEvidence.walletCall({ waitResultOut in
                                digest.map {
                                    calls.withdrawWithPlan(
                                        handle, widPtr, resolverHandle, account, addrCStr, amount,
                                        coreFeePerByte, $0, waitResultOut)
                                } ?? calls.withdraw(
                                    handle, widPtr, resolverHandle, account, addrCStr, amount,
                                    coreFeePerByte, waitResultOut)
                            }, value: {}).evidence
                        }
                    }
                }
            }
        }
    }

    /// Shielded → new identity (Type 20). Spends notes from
    /// `walletId`'s shielded balance to fund a brand-new Platform
    /// identity. The whole `denomination` (a member of the versioned
    /// exit-denomination set, in credits) leaves the pool and the
    /// metered fee is taken from it, so the new identity is created
    /// holding `denomination - totalFee`; any excess re-enters the
    /// pool as a change note.
    ///
    /// `identityPubkeys` is the new identity's key set (the first row
    /// should be the MASTER key). `identitySigner` is the host-side
    /// `KeychainSigner` whose `.handle` produces each key's
    /// proof-of-possession signature; the Orchard spend authority is
    /// re-derived per operation via `resolver` (see
    /// [`shieldedTransfer`]). Returns the 32-byte new identity id
    /// (`double_sha256(sorted nullifiers)`).
    ///
    /// `identityIndex` is the DIP-9 identity-registration slot the new
    /// identity occupies. On a successful broadcast the Rust wallet
    /// registers the proof-verified identity at this slot in its local
    /// `IdentityManager` (mirroring address-funded registration), which
    /// drives the persister callbacks that create the app's identity
    /// row. This wrapper only marshals it across the FFI.
    ///
    /// `sendToAddressOnCreationFailure` is the REQUIRED fallback
    /// platform address as raw `PlatformAddress` storage bytes (the
    /// variant tag and the hash, as `PlatformAddress.toBytes()` writes
    /// them: 21 bytes for a P2PKH or P2SH address, 33 for a P2PQKH or
    /// P2PQSH one; see `PlatformAddressDestination`). They go to Rust with
    /// their length, which decodes them and refuses a malformed address;
    /// from protocol version 16 the protocol refuses a P2PKH or P2SH
    /// fallback. If creation fails a
    /// stateful check (a public-key hash already registered to another
    /// identity) the spend is still finalized and the value is credited
    /// to this address minus a penalty. It is bound into the transition
    /// sighash, so it cannot be redirected after signing.
    ///
    /// Heavy CPU work (Halo 2 proof + per-key signing) runs on a
    /// detached task so the caller's actor isn't blocked.
    ///
    /// Admitted until the identity id or its error is delivered, as
    /// [`shieldedTransfer`] is.
    public func shieldedIdentityCreateFromPool(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        denomination: UInt64,
        sendToAddressOnCreationFailure: Data,
        identitySigner: KeychainSigner
    ) async throws -> Data {
        try await shieldedIdentityCreateFromPool(
            walletId: walletId, resolver: resolver, account: account, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, denomination: denomination,
            sendToAddressOnCreationFailure: sendToAddressOnCreationFailure,
            identitySigner: identitySigner, waitEvidence: .discard
        ).value
    }

    /// ``shieldedIdentityCreateFromPool(walletId:resolver:account:identityIndex:identityPubkeys:denomination:sendToAddressOnCreationFailure:identitySigner:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// new identity's id. Refuses, fails and succeeds exactly as the plain
    /// call does, `ShieldedIdentityCreateUnconfirmedError` included, after
    /// which the identity's slot is held and the create must not be sent
    /// again.
    ///
    /// Its one step, ``WalletWriteStep/identityCreateFromShieldedPool``,
    /// holds what the wait established, or
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` when the wait
    /// returned nothing and proved reads then found an identity at the id
    /// the spent notes derive, holding every submitted key. That read does
    /// not show which transition created the identity: another device
    /// spending the same notes for the same keys leaves the same identity.
    /// The step never carries ``WalletWriteAbsentWait/provedByLaterRead``.
    public func shieldedIdentityCreateFromPoolWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32 = 0,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        denomination: UInt64,
        sendToAddressOnCreationFailure: Data,
        identitySigner: KeychainSigner
    ) async throws -> WalletWriteResult<Data> {
        let (value, evidence) = try await shieldedIdentityCreateFromPool(
            walletId: walletId, resolver: resolver, account: account, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, denomination: denomination,
            sendToAddressOnCreationFailure: sendToAddressOnCreationFailure,
            identitySigner: identitySigner, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func shieldedIdentityCreateFromPool<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        account: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        denomination: UInt64,
        sendToAddressOnCreationFailure: Data,
        identitySigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: Data, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter(
                "identityPubkeys is empty"
            )
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter(
                "MnemonicResolver has no handle"
            )
        }

        // Admitted through the call and the delivery of the identity id or
        // its typed error, as in `shieldedTransfer`.
        let fallbackAddressBytes = sendToAddressOnCreationFailure
        let calls = nativeShieldedSpendCalls

        return try await withAdmittedNativeOperation("shieldedIdentityCreateFromPool") {
            handle -> (value: Data, evidence: Evidence) in
            var outIdentityId: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0
            )

            // Pin every pubkey buffer simultaneously (and the
            // wallet-id bytes), then hand the pinned
            // `[IdentityPubkeyFFI]` rows + signer handle to the FFI.
            // Reuses the same marshalling helper the address-funded
            // registration path uses so the two can't drift.
            let pubkeyBuffers: [Data] = identityPubkeys.map { $0.pubkeyBytes }
            // KeychainSigner and MnemonicResolver are passed to Rust via `passUnretained`, so the
            // Rust ctx pointers dangle unless the Swift owners are kept alive across the FFI call.
            // `_ = identitySigner` is folklore that the optimizer may elide in -O builds;
            // `withExtendedLifetime` is the guaranteed keepalive (matches this module's
            // signer-lifetime guidance). Both raw handles are read in here
            // because the pointers are not `Sendable` (their owners are).
            //
            // The evidence slot, as `WaitEvidenceRequest.walletCall` hands it
            // out: null for the plain form; Rust writes it on success only,
            // and the string is freed once on every path. This body reads the
            // result code itself, for the unconfirmed case below, so it does
            // not go through `walletCall`.
            var waitResultJSON: UnsafeMutablePointer<CChar>?
            defer { platform_wallet_string_free(waitResultJSON) }
            let result = try waitEvidence.passing(&waitResultJSON) { waitResultOut in
                try withExtendedLifetime((identitySigner, resolver)) {
                    guard let resolverHandle = resolver.handle else {
                        throw PlatformWalletError.invalidParameter(
                            "MnemonicResolver has no handle"
                        )
                    }
                    let identitySignerHandle = identitySigner.handle
                    return try walletId.withUnsafeBytes { widRaw -> PlatformWalletFFIResult in
                        guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                        }
                        // Pin the fallback `PlatformAddress` storage bytes for the whole FFI call so
                        // the pointer handed to Rust stays valid; Rust reads them with their length.
                        return try PlatformAddressDestinationMarshalling.withBytes(
                            PlatformAddressDestination(storageBytes: fallbackAddressBytes)
                        ) { fallbackPtr, fallbackLen -> PlatformWalletFFIResult in
                            return try ManagedPlatformWallet.withPubkeyFFIArray(
                                identityPubkeys,
                                buffers: pubkeyBuffers
                            ) { ffiRowsPtr, ffiRowsCount in
                                calls.identityCreateFromPool(
                                    handle,
                                    widPtr,
                                    resolverHandle,
                                    account,
                                    identityIndex,
                                    ffiRowsPtr,
                                    UInt(ffiRowsCount),
                                    denomination,
                                    fallbackPtr,
                                    fallbackLen,
                                    identitySignerHandle,
                                    &outIdentityId,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }

            // Wrap the FFI result EXACTLY ONCE so its Rust-owned message is
            // freed once in `deinit` (don't also call `result.check()`, which
            // would construct a second wrapper over the same struct and
            // double-free). Inspect the typed code directly:
            //   - success: return the derived id, with the evidence read only
            //     here, after the code said success.
            //   - unconfirmed: the transition may have reached a node and its
            //     result is not proved; Rust filled `outIdentityId` with the
            //     derived id on THIS code (and only this code). Throw the typed
            //     `ShieldedIdentityCreateUnconfirmedError` so the caller holds
            //     the slot instead of treating it as failed.
            //   - any other non-success: throw the regular typed error.
            let wrapped = PlatformWalletResult(result)
            switch wrapped.code {
            case .success:
                return (
                    withUnsafeBytes(of: outIdentityId) { Data($0) },
                    waitEvidence.read(waitResultJSON)
                )
            case .errorShieldedBroadcastUnconfirmed:
                let identityId = withUnsafeBytes(of: outIdentityId) { Data($0) }
                throw ShieldedIdentityCreateUnconfirmedError(
                    identityId: identityId,
                    message: wrapped.message ?? "shielded identity-create broadcast unconfirmed",
                    consensusError: wrapped.consensusError,
                    payment: wrapped.paymentClass
                )
            default:
                throw PlatformWalletError(result: wrapped)
            }
        }
    }

    /// Throws `walletOperation` while an async [`stopShieldedSync()`] is in
    /// flight, like [`syncShieldedNow()`].
    public func syncShieldedWalletNow(walletId: Data) async throws {
        try ensureShieldedLifecycleAllowed("syncShieldedWalletNow")
        try ensureNoShieldedStopInFlight(before: "a manual shielded sync")
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }

        // Not admitted (`admitNativeOp`): a sync pass, not a payment, so it
        // is left outside the admission rule. `shutdown()` stops it through
        // the native `shielded_sync_stop`, which cancels the pass and waits
        // for it to drain; the race of a manual pass with a wallet deletion
        // is tracked separately.
        let handle = self.handle
        let walletIdCopy = walletId
        try await Task.detached(priority: .userInitiated) {
            try walletIdCopy.withUnsafeBytes { raw in
                guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                    throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                }
                try platform_wallet_manager_shielded_sync_wallet(handle, ptr).check()
            }
        }.value
    }
}

/// C trampoline matching `EventHandlerCallbacks.on_shielded_sync_completed_fn`.
func shieldedSyncCompletedCallback(
    context: UnsafeMutableRawPointer?,
    resultsPtr: UnsafePointer<ShieldedSyncWalletResultFFI>?,
    count: UInt,
    syncUnixSeconds: UInt64
) {
    guard let context else { return }

    let handler = Unmanaged<PlatformWalletEventHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    var results: [ShieldedWalletSyncResult] = []
    if let resultsPtr, count > 0 {
        results.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            results.append(ShieldedWalletSyncResult(ffi: resultsPtr[i]))
        }
    }

    let event = ShieldedSyncEvent(
        syncUnixSeconds: syncUnixSeconds,
        walletResults: results
    )

    // Snapshot the generation now, on the FFI callback thread, BEFORE the
    // event is enqueued onto the main actor. A subsequent stop bumps
    // the counter, so this trailing event is dropped when it finally runs.
    let generation = handler.manager?.shieldedSyncGeneration.current() ?? 0

    Task { @MainActor [weak manager = handler.manager] in
        manager?.handleShieldedSyncCompleted(event, generation: generation)
    }
}

/// C trampoline matching `EventHandlerCallbacks.on_shielded_sync_progress_fn`.
/// Fires once per ~2048 notes processed during a cold sync. Cheap —
/// just hops to the main actor and publishes the snapshot.
func shieldedSyncProgressCallback(
    context: UnsafeMutableRawPointer?,
    cumulativeScanned: UInt64,
    blockHeight: UInt64
) {
    guard let context else { return }

    let handler = Unmanaged<PlatformWalletEventHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    // Snapshot the generation now, on the FFI callback thread, BEFORE the
    // event is enqueued onto the main actor. A subsequent stop bumps
    // the counter, so this trailing event is dropped when it finally runs.
    let generation = handler.manager?.shieldedSyncGeneration.current() ?? 0

    Task { @MainActor [weak manager = handler.manager] in
        manager?.handleShieldedSyncProgress(
            cumulativeScanned: cumulativeScanned,
            blockHeight: blockHeight,
            generation: generation
        )
    }
}

/// C trampoline matching `EventHandlerCallbacks.on_shielded_tree_progress_fn`.
/// The "checked / committed-to-tree" signal — fires once per committed
/// batch as commitments are appended to the local Orchard tree.
/// `totalTarget == 0` means the on-chain total is indeterminate. Cheap —
/// just hops to the main actor and publishes the snapshot.
func shieldedTreeProgressCallback(
    context: UnsafeMutableRawPointer?,
    leavesCommitted: UInt64,
    totalTarget: UInt64
) {
    guard let context else { return }

    let handler = Unmanaged<PlatformWalletEventHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    // Snapshot the generation now, on the FFI callback thread, BEFORE the
    // event is enqueued onto the main actor. A subsequent stop bumps
    // the counter, so this trailing event is dropped when it finally runs.
    let generation = handler.manager?.shieldedSyncGeneration.current() ?? 0

    Task { @MainActor [weak manager = handler.manager] in
        manager?.handleShieldedTreeProgress(
            committed: leavesCommitted,
            total: totalTarget,
            generation: generation
        )
    }
}
