import Foundation
import DashSDKFFI

/// Recipient entry for `shieldedFundFromAssetLock(...)`.
///
/// The Rust-side API today enforces exactly one recipient with
/// `nil` credits (= "remainder" semantics — receives
/// `lock_value − protocol_min_fee`). Type 18's Orchard bundle
/// builder is single-output; multi-recipient with explicit per-
/// recipient amounts lands when DPP grows multi-output bundles.
/// The list shape is exposed here so the call site doesn't have
/// to change when that happens.
public struct ShieldedFundFromAssetLockRecipient: Sendable {
    /// Raw 43-byte Orchard payment address (11-byte diversifier +
    /// 32-byte pk_d). Same shape
    /// `platform_wallet_manager_shielded_default_address` returns
    /// and `shieldedTransfer` consumes.
    public let recipientRaw43: Data

    /// Explicit credit amount this recipient receives, or `nil`
    /// for the "remainder" semantics (the recipient gets
    /// `lock_value − min_fee`). Today the wallet enforces `nil`
    /// for the single-recipient case; explicit `Some(_)` values
    /// will be honored once DPP grows multi-output Orchard
    /// bundles for Type 18.
    public let credits: UInt64?

    public init(recipientRaw43: Data, credits: UInt64? = nil) {
        self.recipientRaw43 = recipientRaw43
        self.credits = credits
    }
}

/// Live progress for `seedShieldedPoolNotes(...)`, emitted once before and
/// once after each `ShieldFromAssetLock` batch.
public struct SeedShieldedPoolProgress: Sendable {
    /// 0-based index of the batch about to run / just completed.
    public let batchIndex: UInt64
    /// Estimated total number of batches to reach `target` from the count
    /// observed when seeding started. An estimate only.
    public let batchesTotalEstimate: UInt64
    /// Pool note count observed at this checkpoint.
    public let poolNotesNow: UInt64
    /// The target total note count seeding is driving toward.
    public let target: UInt64
}

/// Box that carries the host's progress handler across the C ABI as an
/// opaque context pointer. Retained for the duration of the FFI call via
/// `Unmanaged.passRetained` and released in the calling Swift frame.
///
/// `@unchecked Sendable`: the only stored value is an `@Sendable` closure,
/// and the box itself is constructed and consumed entirely inside the
/// off-actor detached task that drives the FFI call.
private final class SeedPoolProgressBox: @unchecked Sendable {
    let handler: @Sendable (SeedShieldedPoolProgress) -> Void
    init(_ handler: @escaping @Sendable (SeedShieldedPoolProgress) -> Void) {
        self.handler = handler
    }
}

/// C trampoline matching the Rust
/// `platform_wallet_manager_shielded_seed_pool_notes` progress callback.
/// Re-materializes the `SeedPoolProgressBox` from the opaque context and
/// forwards the counters. Called from a background worker thread.
private func seedPoolProgressTrampoline(
    context: UnsafeMutableRawPointer?,
    batchIndex: UInt64,
    batchesTotalEstimate: UInt64,
    poolNotesNow: UInt64,
    target: UInt64
) {
    guard let context else { return }
    let box = Unmanaged<SeedPoolProgressBox>.fromOpaque(context).takeUnretainedValue()
    box.handler(
        SeedShieldedPoolProgress(
            batchIndex: batchIndex,
            batchesTotalEstimate: batchesTotalEstimate,
            poolNotesNow: poolNotesNow,
            target: target
        )
    )
}

extension PlatformWalletManager {
    /// Fund the shielded pool from a Core L1 asset lock, orchestrated
    /// entirely on the Rust side (build asset-lock tx → wait for
    /// IS-lock or fall back to ChainLock → submit
    /// `ShieldFromAssetLockTransition` → consume the lock on
    /// success). The asset-lock private key never crosses the FFI
    /// boundary — both Core-side derivation and the outer ST
    /// signature route through a local `MnemonicResolver`.
    ///
    /// Mirrors `ManagedPlatformAddressWallet.fundFromAssetLock` for
    /// platform-address funding, with two differences specific to
    /// the shielded pool:
    ///
    /// 1. The recipient list is **single-entry today** (Type 18's
    ///    Orchard bundle builder is single-output; the multi-output
    ///    case is a deferred DPP change). The preflight rejects any
    ///    other length with a typed error.
    /// 2. There is no immediate balance changeset to return — the
    ///    new shielded note arrives via the next sync, not from
    ///    the broadcast call. The function returns `Void` on
    ///    success.
    ///
    /// - Parameters:
    ///   - walletId: 32-byte wallet identifier (the same key
    ///     `bindShielded` uses to look up the bound subwallet).
    ///   - fundingAccountIndex: standard-family index the asset lock
    ///     funds from — POOLS the BIP44 and BIP32 accounts at that
    ///     index with every DashPay receiving account (change returns
    ///     to BIP44); it does not restrict DashPay contributions.
    ///   - amountDuffs: L1 amount to lock in Core duffs. Must be
    ///     large enough to cover `recipients.credits + Platform fee`;
    ///     undersized locks fail at Platform submission.
    ///   - recipients: Destination addresses with explicit credit
    ///     amounts (exactly one entry today; preflight rejects
    ///     empty or multi-recipient lists). Each recipient's
    ///     `credits` becomes the Orchard `value_balance` for that
    ///     output.
    ///   - surplusOutput: Optional platform address (raw
    ///     `PlatformAddress` storage bytes: the variant tag and the
    ///     hash, 21 bytes for a P2PKH or P2SH address and 33 for a
    ///     P2PQKH or P2PQSH one) to receive the asset-lock surplus
    ///     (`lock_value − shield_amount − pool_fee`). Pass `nil` for
    ///     none. In today's single-recipient "remainder" flow the
    ///     surplus is structurally zero (the recipient receives
    ///     `lock_value − pool_fee`), so `nil` is always valid; the
    ///     parameter is exposed for parity with the Rust builder and
    ///     forward-compatibility with multi-output bundles.
    ///   - onAssetLockBuilt: Called at most once, with the new asset
    ///     lock's outpoint (`AssetLockBuiltOutPoint`), before
    ///     the lock's row is persisted or the lock is broadcast. See
    ///     `AssetLockBuiltHandler`.
    ///   - maxFeeDuffs: Highest Core miner fee the asset lock may pay, the
    ///     fee the user approved; `nil` for none. A lock that would pay more
    ///     is refused before anything is sent, with
    ///     `PlatformWalletError.assetLockFeeAboveCeiling` carrying its fee.
    ///
    /// Deliberately not admitted as a native operation: it can wait for a
    /// ChainLock with no deadline and `shutdown()` cannot cancel a native
    /// call, so this keeps shutdown from waiting on the funding itself. A
    /// shield-class payment queued behind it still holds shutdown (#6003).
    public func shieldedFundFromAssetLock(
        walletId: Data,
        fundingAccountIndex: UInt32,
        amountDuffs: UInt64,
        recipients: [ShieldedFundFromAssetLockRecipient],
        surplusOutput: Data? = nil,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws {
        try await shieldedFundFromAssetLock(
            walletId: walletId, fundingAccountIndex: fundingAccountIndex, amountDuffs: amountDuffs,
            recipients: recipients, surplusOutput: surplusOutput,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs, waitEvidence: .discard
        )
    }

    /// ``shieldedFundFromAssetLock(walletId:fundingAccountIndex:amountDuffs:recipients:surplusOutput:onAssetLockBuilt:maxFeeDuffs:)``
    /// with the evidence of its waits (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the funding succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, and like it is not admitted as a native
    /// operation of the manager (#6003).
    ///
    /// After an error, read its payment class
    /// (`PlatformWalletError.payment`): under `.lockHeld` the asset lock
    /// exists and the funding goes on only by resuming it
    /// (``shieldedResumeFundFromAssetLock(walletId:outPointTxid:outPointVout:recipients:surplusOutput:)``);
    /// do not fund again.
    ///
    /// Its one step, ``WalletWriteStep/shieldFromAssetLock``, holds what the
    /// wait established: the state the transition affects (the lock,
    /// consumed), which alone does not prove that this transition executed.
    /// A verified receipt of its success, when the node sent one, does: the
    /// step's ``WaitEvidence/executionProved`` says which. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    ///
    /// Where the wait returned no verified result and proved reads then showed
    /// the shield executed, the step carries the reason and no wait:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block holds
    /// the transition this call sent, with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where only its effect
    /// is proved: the pool records the nullifiers of its bundle as spent, or
    /// the block holds an attempt that an earlier call may have sent.
    public func shieldedFundFromAssetLockWithWaitResult(
        walletId: Data,
        fundingAccountIndex: UInt32,
        amountDuffs: UInt64,
        recipients: [ShieldedFundFromAssetLockRecipient],
        surplusOutput: Data? = nil,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedFundFromAssetLock(
            walletId: walletId, fundingAccountIndex: fundingAccountIndex, amountDuffs: amountDuffs,
            recipients: recipients, surplusOutput: surplusOutput,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs,
            waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedFundFromAssetLock<Evidence>(
        walletId: Data,
        fundingAccountIndex: UInt32,
        amountDuffs: UInt64,
        recipients: [ShieldedFundFromAssetLockRecipient],
        surplusOutput: Data?,
        onAssetLockBuilt: AssetLockBuiltHandler?,
        maxFeeDuffs: UInt64?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try shieldedFundFromAssetLockPreflight(
            walletId: walletId,
            recipients: recipients
        )

        let handle = self.handle
        let recipientRaw43 = recipients[0].recipientRaw43
        // Constructed on the calling actor so it lives for the
        // entire detached Task. Released after `withExtendedLifetime`
        // returns. See `ManagedPlatformAddressWallet.fundFromAssetLock`
        // for the rationale on why a bare `_ = coreSigner` is NOT
        // a substitute — the -O optimizer can elide the discard
        // and drop the resolver mid-FFI-call, leading to a UAF in
        // the vtable callback.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            return try walletId.withUnsafeBytes { widRaw -> Evidence in
                guard
                    let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter(
                        "walletId baseAddress is nil"
                    )
                }
                return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                    guard
                        let recipientPtr = recipientRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter(
                            "recipient baseAddress is nil"
                        )
                    }
                    return try Self.withOptionalSurplusOutput(surplusOutput) {
                        surplusPtr, surplusLen -> Evidence in
                        return try waitEvidence.walletCall({ waitResultOut in
                            withExtendedLifetime(coreSigner) {
                                withAssetLockBuiltCallback(onAssetLockBuilt) { builtFn, builtContext in
                                    platform_wallet_manager_shielded_fund_from_asset_lock_with_wait_result(
                                        handle,
                                        widPtr,
                                        fundingAccountIndex,
                                        amountDuffs,
                                        // UInt64.max sets no fee ceiling.
                                        maxFeeDuffs ?? .max,
                                        recipientPtr,
                                        surplusPtr,
                                        surplusLen,
                                        coreSigner.handle,
                                        builtFn,
                                        builtContext,
                                        waitResultOut
                                    )
                                }
                            }
                        }, value: {}).evidence
                    }
                }
            }
        }.value
    }

    /// Fund the shielded pool by DRAINING the wallet's CoinJoin account
    /// (`m/9'/coinType'/4'/accountIndex'`) into a single asset lock.
    ///
    /// Sibling to [`shieldedFundFromAssetLock`] with drain funding: every
    /// final mixed-coin UTXO is consumed and the lock value is
    /// `Σ inputs − L1 fee`, computed Rust-side — the mixed coins never hop
    /// through a transparent BIP44 address. The recipient receives
    /// `lock_value − pool_fee` credits. The Rust preflight rejects a drain
    /// whose balance could not clear the Type 18 pool fee, so an
    /// unrecoverable dust lock is never broadcast. A stuck lock resumes via
    /// [`shieldedResumeFundFromAssetLock`] exactly like a BIP44-funded one.
    ///
    /// - Parameters:
    ///   - walletId: 32-byte wallet identifier.
    ///   - coinJoinAccountIndex: CoinJoin account whose whole balance funds
    ///     the asset lock (account 0 for every current wallet).
    ///   - recipients: Destination Orchard address (exactly one entry, no
    ///     explicit credits — same single-recipient remainder contract as
    ///     `shieldedFundFromAssetLock`).
    ///   - onAssetLockBuilt: Called at most once, with the new asset
    ///     lock's outpoint (`AssetLockBuiltOutPoint`), before
    ///     the lock's row is persisted or the lock is broadcast. See
    ///     `AssetLockBuiltHandler`.
    ///
    /// Deliberately not admitted, for the same reason as
    /// [`shieldedFundFromAssetLock`]: its ChainLock wait has no deadline and
    /// `shutdown()` cannot cancel it. A shield-class payment queued behind it
    /// still holds shutdown (#6003).
    public func shieldedFundFromCoinJoinDrain(
        walletId: Data,
        coinJoinAccountIndex: UInt32 = 0,
        recipients: [ShieldedFundFromAssetLockRecipient],
        onAssetLockBuilt: AssetLockBuiltHandler? = nil
    ) async throws {
        try await shieldedFundFromCoinJoinDrain(
            walletId: walletId, coinJoinAccountIndex: coinJoinAccountIndex, recipients: recipients,
            onAssetLockBuilt: onAssetLockBuilt, waitEvidence: .discard
        )
    }

    /// ``shieldedFundFromCoinJoinDrain(walletId:coinJoinAccountIndex:recipients:onAssetLockBuilt:)``
    /// with the evidence of its waits (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the funding succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, and like it is not admitted as a native
    /// operation of the manager (#6003).
    ///
    /// After an error, read its payment class
    /// (`PlatformWalletError.payment`): under `.lockHeld` the asset lock
    /// exists and the funding goes on only by resuming it
    /// (``shieldedResumeFundFromAssetLock(walletId:outPointTxid:outPointVout:recipients:surplusOutput:)``);
    /// do not fund again.
    ///
    /// Its one step, ``WalletWriteStep/shieldFromAssetLock``, holds what the
    /// wait established: the state the transition affects (the lock,
    /// consumed), which alone does not prove that this transition executed.
    /// A verified receipt of its success, when the node sent one, does: the
    /// step's ``WaitEvidence/executionProved`` says which. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    ///
    /// Where the wait returned no verified result and proved reads then showed
    /// the shield executed, the step carries the reason and no wait:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block holds
    /// the transition this call sent, with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where only its effect
    /// is proved: the pool records the nullifiers of its bundle as spent, or
    /// the block holds an attempt that an earlier call may have sent.
    public func shieldedFundFromCoinJoinDrainWithWaitResult(
        walletId: Data,
        coinJoinAccountIndex: UInt32 = 0,
        recipients: [ShieldedFundFromAssetLockRecipient],
        onAssetLockBuilt: AssetLockBuiltHandler? = nil
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedFundFromCoinJoinDrain(
            walletId: walletId, coinJoinAccountIndex: coinJoinAccountIndex, recipients: recipients,
            onAssetLockBuilt: onAssetLockBuilt, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedFundFromCoinJoinDrain<Evidence>(
        walletId: Data,
        coinJoinAccountIndex: UInt32,
        recipients: [ShieldedFundFromAssetLockRecipient],
        onAssetLockBuilt: AssetLockBuiltHandler?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try shieldedFundFromAssetLockPreflight(
            walletId: walletId,
            recipients: recipients
        )

        let handle = self.handle
        let recipientRaw43 = recipients[0].recipientRaw43
        // Constructed on the calling actor so it lives for the entire
        // detached Task — see `shieldedFundFromAssetLock` for why
        // `withExtendedLifetime` (not a bare discard) is required.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            return try walletId.withUnsafeBytes { widRaw -> Evidence in
                guard
                    let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter(
                        "walletId baseAddress is nil"
                    )
                }
                return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                    guard
                        let recipientPtr = recipientRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter(
                            "recipient baseAddress is nil"
                        )
                    }
                    return try waitEvidence.walletCall({ waitResultOut in
                        withExtendedLifetime(coreSigner) {
                            withAssetLockBuiltCallback(onAssetLockBuilt) { builtFn, builtContext in
                                platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain_with_wait_result(
                                    handle,
                                    widPtr,
                                    coinJoinAccountIndex,
                                    recipientPtr,
                                    coreSigner.handle,
                                    builtFn,
                                    builtContext,
                                    waitResultOut
                                )
                            }
                        }
                    }, value: {}).evidence
                }
            }
        }.value
    }

    /// Resume a stuck shielded fund-from-asset-lock from an
    /// already-tracked outpoint.
    ///
    /// Sibling to [`shieldedFundFromAssetLock`]: the wallet-balance
    /// variant builds a fresh asset-lock transaction; this variant
    /// picks up a lock that's already tracked
    /// (`Broadcast` / `InstantSendLocked` / `ChainLocked`) and
    /// drives whatever stages remain. Use case mirrors the
    /// platform-address resume path — a prior attempt left the lock
    /// in storage but the shield ST never landed, and the user
    /// picks the lock from a "Resumable Funding" surface.
    ///
    /// The call holds the manager's native-operation admission until it
    /// returns, like `shieldedFundFromWalletDrain`: `deleteWallet` refuses
    /// and `shutdown()` waits for it. Its ChainLock wait has no deadline, so
    /// do not stop SPV while it is in flight; shutdown cannot interrupt it
    /// yet (#6003).
    ///
    /// - Parameters:
    ///   - walletId: 32-byte wallet identifier.
    ///   - outPointTxid: 32-byte raw txid (little-endian wire
    ///     order, same as `OutPointFFI.txid`).
    ///   - outPointVout: Funding output index (always 0 for asset
    ///     locks built by this wallet, but kept for generality).
    ///   - recipients: Destination addresses (single-entry today;
    ///     same preflight as the fresh-build variant).
    ///   - surplusOutput: Optional surplus-output platform address —
    ///     see `shieldedFundFromAssetLock`. The surplus is structurally
    ///     zero in this flow and the Rust side re-derives an identical
    ///     `shield_amount` on every attempt, so a resume cannot desync
    ///     the surplus destination regardless of this value; pass the
    ///     same value used on the original attempt (typically `nil`).
    public func shieldedResumeFundFromAssetLock(
        walletId: Data,
        outPointTxid: Data,
        outPointVout: UInt32,
        recipients: [ShieldedFundFromAssetLockRecipient],
        surplusOutput: Data? = nil
    ) async throws {
        try await shieldedResumeFundFromAssetLock(
            walletId: walletId, outPointTxid: outPointTxid, outPointVout: outPointVout,
            recipients: recipients, surplusOutput: surplusOutput, waitEvidence: .discard
        )
    }

    /// ``shieldedResumeFundFromAssetLock(walletId:outPointTxid:outPointVout:recipients:surplusOutput:)``
    /// with the evidence of its waits (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the funding succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, admitted as it is.
    ///
    /// After an error, read its payment class
    /// (`PlatformWalletError.payment`): under `.lockHeld` the asset lock is
    /// still held and the funding goes on only by resuming it again; do not
    /// fund again.
    ///
    /// Its one step, ``WalletWriteStep/shieldFromAssetLock``, holds what the
    /// wait established: the state the transition affects (the lock,
    /// consumed), which alone does not prove that this transition executed.
    /// A verified receipt of its success, when the node sent one, does: the
    /// step's ``WaitEvidence/executionProved`` says which. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    ///
    /// It can succeed with no wait of this call, and the step then carries the
    /// reason and no wait. ``WalletWriteAbsentWait/earlierResultAdopted``: this
    /// call sent nothing, because a shield the wallet sent before with this
    /// lock is proved executed, or because Platform proved the lock of a drain
    /// consumed. When this call sent the shield, its wait returned no verified
    /// result and proved reads then showed it executed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block holds
    /// the transition this call sent, with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where only its effect
    /// is proved: the pool records the nullifiers of its bundle as spent, or
    /// the block holds an attempt that an earlier call may have sent.
    /// For a drain the second can also mean only that its lock is proved
    /// consumed, which does not tell what consumed it.
    public func shieldedResumeFundFromAssetLockWithWaitResult(
        walletId: Data,
        outPointTxid: Data,
        outPointVout: UInt32,
        recipients: [ShieldedFundFromAssetLockRecipient],
        surplusOutput: Data? = nil
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedResumeFundFromAssetLock(
            walletId: walletId, outPointTxid: outPointTxid, outPointVout: outPointVout,
            recipients: recipients, surplusOutput: surplusOutput, waitEvidence: .keepWalletWrite
        )
    }

    private func shieldedResumeFundFromAssetLock<Evidence>(
        walletId: Data,
        outPointTxid: Data,
        outPointVout: UInt32,
        recipients: [ShieldedFundFromAssetLockRecipient],
        surplusOutput: Data?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        try shieldedFundFromAssetLockPreflight(
            walletId: walletId,
            recipients: recipients
        )

        let recipientRaw43 = recipients[0].recipientRaw43
        let coreSigner = MnemonicResolver()

        // Admitted because this call also recovers a wallet drain by its
        // exact outpoint: `deleteWallet` must refuse and `shutdown()` must
        // wait until it returns, as for the drain call itself.
        return try await withAdmittedNativeOperation("shieldedResumeFundFromAssetLock") {
            handle -> Evidence in
            var txidTuple:
                (
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
                ) = (
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                )
            outPointTxid.withUnsafeBytes { src in
                Swift.withUnsafeMutableBytes(of: &txidTuple) { dst in
                    dst.copyMemory(from: src)
                }
            }
            var outPoint = OutPointFFI(txid: txidTuple, vout: outPointVout)

            return try walletId.withUnsafeBytes { widRaw -> Evidence in
                guard
                    let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter(
                        "walletId baseAddress is nil"
                    )
                }
                return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                    guard
                        let recipientPtr = recipientRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter(
                            "recipient baseAddress is nil"
                        )
                    }
                    return try Self.withOptionalSurplusOutput(surplusOutput) {
                        surplusPtr, surplusLen -> Evidence in
                        return try waitEvidence.walletCall({ waitResultOut in
                            withExtendedLifetime(coreSigner) {
                                platform_wallet_manager_shielded_resume_fund_from_asset_lock_with_wait_result(
                                    handle,
                                    widPtr,
                                    &outPoint,
                                    recipientPtr,
                                    surplusPtr,
                                    surplusLen,
                                    coreSigner.handle,
                                    waitResultOut
                                )
                            }
                        }, value: {}).evidence
                    }
                }
            }
        }
    }

    /// Seed the shielded pool's anonymity set up to `targetTotalNotes`
    /// by submitting a series of `ShieldFromAssetLock` (Type 18) batches,
    /// each adding as many notes as one shielded transition carries at the
    /// network's protocol version (1 real note to the wallet's own default
    /// shielded address, the others zero-value anonymity-set fillers): 16,
    /// the consensus action cap, from protocol version 16, and before it
    /// the 6 that fit the 20 KiB `max_state_transition_size`. The bound is
    /// `max_actions_per_batch` in rs-platform-wallet's `seed_pool.rs`.
    ///
    /// **Devnet/testnet only** — the Rust side hard-errors on mainnet
    /// (`Network.mainnet`). It exists so a freshly-reset devnet can satisfy
    /// the 250-note outgoing-transition minimum from the example app in one
    /// action, without a `DRIVE_SHIELDED_SNAPSHOT` genesis ingest.
    ///
    /// Batches run serially and each waits for proven execution, so a
    /// 250-note seed from an empty pool is 16 batches from protocol version
    /// 16 (about 42 before it) and can take a long time. `progress`
    /// is invoked before and after each batch with the live counters; it is
    /// called from a background worker thread, so hop to your own UI executor
    /// inside the handler if you touch UI state.
    ///
    /// - Parameters:
    ///   - walletId: 32-byte wallet identifier (the same key `bindShielded`
    ///     uses). Must match the wallet that funds the seeding.
    ///   - account: shielded BIP44 account whose default address receives
    ///     each batch's real note (must be bound).
    ///   - targetTotalNotes: drive the on-chain pool note count up to (at
    ///     least) this value. A no-op if the pool already has this many.
    ///   - fundingAccountIndex: standard-family index each per-batch
    ///     asset lock funds from — POOLS the BIP44 and BIP32 accounts at
    ///     that index with every DashPay receiving account (change
    ///     returns to BIP44); it does not restrict DashPay contributions.
    ///   - progress: optional live-progress handler (see above).
    ///
    /// Deliberately not admitted as a native operation: a seeding run lasts
    /// tens of minutes and `shutdown()` cannot cancel a native call, so
    /// admitting it would let shutdown hang (#6003).
    public func seedShieldedPoolNotes(
        walletId: Data,
        account: UInt32 = 0,
        targetTotalNotes: UInt64 = 250,
        fundingAccountIndex: UInt32 = 0,
        progress: (@Sendable (SeedShieldedPoolProgress) -> Void)? = nil
    ) async throws {
        try await seedShieldedPoolNotes(
            walletId: walletId, account: account, targetTotalNotes: targetTotalNotes,
            fundingAccountIndex: fundingAccountIndex, progress: progress, waitEvidence: .discard
        )
    }

    /// ``seedShieldedPoolNotes(walletId:account:targetTotalNotes:fundingAccountIndex:progress:)``
    /// with the evidence of its waits (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the run succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, and like it is not admitted as a native operation of
    /// the manager (#6003).
    ///
    /// A run sends one transition per batch, so its evidence has one step
    /// per batch, in the order the batches were sent, and every one of them
    /// is ``WalletWriteStep/shieldFromAssetLock``, each as the funding's
    /// step is. Read the whole list (``WalletWriteEvidence/steps``):
    /// ``WalletWriteEvidence/waitEvidence(for:)`` returns the first batch's
    /// wait only. A run that found the pool at its target sends nothing and
    /// its evidence has no steps. A run that fails throws its error and
    /// hands out no evidence, also when earlier batches succeeded.
    public func seedShieldedPoolNotesWithWaitResult(
        walletId: Data,
        account: UInt32 = 0,
        targetTotalNotes: UInt64 = 250,
        fundingAccountIndex: UInt32 = 0,
        progress: (@Sendable (SeedShieldedPoolProgress) -> Void)? = nil
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await seedShieldedPoolNotes(
            walletId: walletId, account: account, targetTotalNotes: targetTotalNotes,
            fundingAccountIndex: fundingAccountIndex, progress: progress,
            waitEvidence: .keepWalletWrite
        )
    }

    private func seedShieldedPoolNotes<Evidence>(
        walletId: Data,
        account: UInt32,
        targetTotalNotes: UInt64,
        fundingAccountIndex: UInt32,
        progress: (@Sendable (SeedShieldedPoolProgress) -> Void)?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes (was \(walletId.count))"
            )
        }

        let handle = self.handle

        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            // Constructed inside the detached task so nothing crosses back
            // to the main actor. The `MnemonicResolver` and the progress
            // box live only for this off-actor frame (same rationale as
            // `shieldedFundFromAssetLock`'s resolver).
            let coreSigner = MnemonicResolver()
            // Box the progress handler (if any) so it crosses the C ABI as
            // an opaque context. Retained for the FFI call, released after.
            let progressBox = progress.map { SeedPoolProgressBox($0) }

            return try walletId.withUnsafeBytes { widRaw -> Evidence in
                guard
                    let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                else {
                    throw PlatformWalletError.invalidParameter(
                        "walletId baseAddress is nil"
                    )
                }

                let ctx: UnsafeMutableRawPointer? = progressBox.map {
                    Unmanaged.passRetained($0).toOpaque()
                }
                defer {
                    if let ctx { Unmanaged<SeedPoolProgressBox>.fromOpaque(ctx).release() }
                }

                return try waitEvidence.walletCall({ waitResultOut in
                    withExtendedLifetime(coreSigner) {
                        platform_wallet_manager_shielded_seed_pool_notes_with_wait_result(
                            handle,
                            widPtr,
                            account,
                            targetTotalNotes,
                            fundingAccountIndex,
                            coreSigner.handle,
                            progressBox == nil ? nil : seedPoolProgressTrampoline,
                            ctx,
                            waitResultOut
                        )
                    }
                }, value: {}).evidence
            }
        }.value
    }

    /// Validate the recipient list before the FFI sees it. The Rust
    /// side enforces the same invariants — duplicating them here
    /// produces a synchronous, type-specific error before paying
    /// for the `Task.detached` setup, the resolver allocation, and
    /// the (potentially long-running) Halo 2 proof build.
    private func shieldedFundFromAssetLockPreflight(
        walletId: Data,
        recipients: [ShieldedFundFromAssetLockRecipient]
    ) throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes (was \(walletId.count))"
            )
        }
        guard !recipients.isEmpty else {
            throw PlatformWalletError.invalidParameter("recipients is empty")
        }
        // TODO(multi-output): drop this once DPP grows multi-output
        // Orchard bundles for Type 18 (today
        // `build_output_only_bundle` is single-output and is shared
        // with the Shield Type 15 path, so lifting it on Type 18
        // would also affect Type 15).
        guard recipients.count == 1 else {
            throw PlatformWalletError.invalidParameter(
                "shieldedFundFromAssetLock currently supports exactly one recipient "
                    + "(multi-output Orchard bundles for Type 18 are pending in DPP); got \(recipients.count)"
            )
        }
        for r in recipients {
            guard r.recipientRaw43.count == 43 else {
                throw PlatformWalletError.invalidParameter(
                    "ShieldedFundFromAssetLockRecipient.recipientRaw43 must be exactly 43 bytes (got \(r.recipientRaw43.count))"
                )
            }
            // TODO(multi-output): drop this once DPP grows multi-output
            // Orchard bundles for Type 18 and honors explicit `Some(_)`
            // recipient credits. Today the wallet rejects explicit
            // amounts (the single recipient receives `lock_value - min_fee`),
            // so we catch it here before paying for the FFI roundtrip.
            guard r.credits == nil else {
                throw PlatformWalletError.invalidParameter(
                    "ShieldedFundFromAssetLockRecipient.credits must be nil today "
                        + "(the single recipient receives lock_value - protocol min fee). "
                        + "Explicit amounts will be honored when DPP grows multi-output bundles for Type 18."
                )
            }
        }
    }

    /// Run `body` with a `(pointer, length)` view of the optional
    /// surplus-output address bytes.
    ///
    /// `nil` (or empty) yields `(nil, 0)`, which the FFI reads as "no
    /// surplus output". A non-nil value is pinned for the call via
    /// `withUnsafeBytes` so the pointer is valid for the duration of
    /// `body`. The FFI expects raw `PlatformAddress` storage bytes
    /// (the variant tag and the hash, 21 or 33 bytes); it decodes them
    /// exactly and returns an error for malformed input, so no length
    /// check is duplicated here.
    ///
    /// `nonisolated` because `PlatformWalletManager` is
    /// `@MainActor`-isolated by default and the call sites run inside
    /// the synchronous, off-main-actor `Task.detached` bodies — this is
    /// pure byte marshalling that reads no `PlatformWalletManager` state.
    nonisolated private static func withOptionalSurplusOutput<R>(
        _ surplusOutput: Data?,
        _ body: (UnsafePointer<UInt8>?, UInt) throws -> R
    ) throws -> R {
        guard let surplusOutput, !surplusOutput.isEmpty else {
            return try body(nil, 0)
        }
        return try surplusOutput.withUnsafeBytes { raw in
            guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                throw PlatformWalletError.invalidParameter(
                    "surplusOutput baseAddress is nil"
                )
            }
            return try body(ptr, UInt(raw.count))
        }
    }
}
