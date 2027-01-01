package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for shielded-funding support helpers — the Halo 2
 * prover warm-up / readiness probe and the shielded fee estimator —
 * mirrors `rs-unified-sdk-jni/src/funding.rs`.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.funding.ShieldedProver] for the
 * process-global prover probes and
 * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.estimateShieldedFee]
 * for the (manager-handle) fee estimator. They back the shielded funding
 * screens' prover-status indicator and fee preview. Available only when
 * the native library was built with shielded support
 * ([org.dashfoundation.dashsdk.Sdk.hasShielded]); calling them on a
 * non-shielded build throws [UnsatisfiedLinkError].
 */
internal object FundingNative {

    external fun shieldedIdentityDebitRecoveryRecords(
        managerHandle: Long,
        walletId: ByteArray,
    ): Array<ShieldedIdentityDebitRecoveryData>

    /**
     * `platform_wallet_manager_shielded_transfer_hold`: what holds the
     * wallet's shielded transfers, read from the records Rust saved before
     * sending them. A read only; the rule is Rust's.
     */
    external fun shieldedTransferHold(
        managerHandle: Long,
        walletId: ByteArray,
    ): ShieldedTransferHoldData

    /**
     * `platform_wallet_manager_release_shielded_transfer_hold`: the user's
     * release of one shielded transfer's hold. Cancels nothing.
     */
    external fun releaseShieldedTransferHold(
        managerHandle: Long,
        walletId: ByteArray,
        accountIndex: Int,
        activityId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    )

    /**
     * `platform_wallet_manager_release_unreadable_shielded_transfer_hold`:
     * the user's release of the hold of saved spends that do not read back.
     */
    external fun releaseUnreadableShieldedTransferHold(
        managerHandle: Long,
        walletId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    )

    external fun abandonShieldedIdentityDebit(
        managerHandle: Long,
        walletId: ByteArray,
        accountIndex: Int,
        activityId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    )

    /** Build the Halo 2 proving key (~30s); blocks the calling thread until it is built. */
    external fun warmUpProver()

    /** Whether the Halo 2 proving key is already built (UI "preparing prover…" gate). */
    external fun proverIsReady(): Boolean

    /**
     * The flat shielded fee in credits for a transition of [kind]
     * (0 = ShieldedTransfer/Shield, 1 = Unshield, 2 = ShieldedWithdrawal,
     * 3 = ShieldFromIdentity: the compute-only floor, no storage term,
     * 4 = IdentityTopUpFromShieldedPool: base plus the flat
     * identity-balance write cost,
     * 5 = TokenPurchaseFromShieldedPool: the fee a purchase paid from the
     * notes adds on top of the price)
     * and Orchard action count [numActions], computed at [managerHandle]'s
     * network-tracked platform version. No network round-trip; throws on
     * an unknown kind, an invalid manager handle, or overflow.
     */
    external fun estimateShieldedFee(managerHandle: Long, kind: Int, numActions: Int): Long

    // ── Shielded funding submits (manager-handle calls) ──────────────

    /**
     * The 43-byte raw default Orchard payment address for [account] on the
     * wallet's bound shielded sub-wallet, or null when unbound (bridges
     * `platform_wallet_manager_shielded_default_address`). The "shield to
     * self" default recipient for [shieldedFundFromAssetLockV2].
     */
    external fun shieldedDefaultAddress(
        managerHandle: Long,
        walletId: ByteArray,
        account: Int,
    ): ByteArray?

    /**
     * Fund the wallet's shielded pool from a fresh Core L1 asset lock
     * built from the wallet balance (bridges
     * `platform_wallet_manager_shielded_fund_from_asset_lock_with_wait_result`).
     * [recipientRaw43] is the 43-byte raw Orchard address; [surplusOutput]
     * is the optional remainder platform address as its storage bytes (21 or
     * 33, decoded by Rust; null = none);
     * [coreSignerHandle] is the manager's `MnemonicResolverHandle`;
     * [onAssetLockBuilt] (or null) receives the new lock's outpoint once, as
     * [AssetLockBuiltBridge] describes. Blocks for the ~30s Halo 2 proof;
     * the note arrives on the next shielded sync. Returns the write's evidence
     * text when [wantWaitResult] is set and the wallet wrote it, null otherwise
     * (`rs-unified-sdk-jni/src/wait_result.rs`).
     *
     * Renamed from `shieldedFundFromAssetLock` when the evidence flag was added, so a stale
     * native library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments
     * on a paid write.
     */
    @Suppress("LongParameterList")
    external fun shieldedFundFromAssetLockV2(
        managerHandle: Long,
        walletId: ByteArray,
        fundingAccountIndex: Int,
        amountDuffs: Long,
        recipientRaw43: ByteArray,
        surplusOutput: ByteArray?,
        coreSignerHandle: Long,
        onAssetLockBuilt: AssetLockBuiltBridge?,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Fund the shielded pool by DRAINING the wallet's CoinJoin account into a
     * single asset lock (bridges
     * `platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain`).
     * Sibling of [shieldedFundFromAssetLockV2] with drain funding: there is no
     * amount (the lock value is `Σ inputs − L1 fee`, computed Rust-side) and no
     * surplus output (the single-recipient remainder flow pins it to zero).
     * [coinJoinAccountIndex] selects the CoinJoin account to drain;
     * [recipientRaw43] is the 43-byte raw Orchard address; [coreSignerHandle]
     * is the manager's `MnemonicResolverHandle`. Blocks for the ~30s Halo 2
     * proof; the note arrives on the next shielded sync.
     */
    external fun shieldedFundFromCoinJoinDrain(
        managerHandle: Long,
        walletId: ByteArray,
        coinJoinAccountIndex: Int,
        recipientRaw43: ByteArray,
        coreSignerHandle: Long,
    )

    /**
     * Resume a stuck shielded fund-from-asset-lock by outpoint (bridges
     * `platform_wallet_manager_shielded_resume_fund_from_asset_lock_with_wait_result`).
     * [outPointTxid] is the 32-byte raw txid (little-endian wire order).
     * Returns the write's evidence text as [shieldedFundFromAssetLockV2] does.
     *
     * Renamed from `shieldedResumeFundFromAssetLock` when the evidence flag was added, so a
     * stale native library fails with `UnsatisfiedLinkError` instead of receiving mismatched
     * arguments on a paid write.
     */
    external fun shieldedResumeFundFromAssetLockV2(
        managerHandle: Long,
        walletId: ByteArray,
        outPointTxid: ByteArray,
        outPointVout: Int,
        recipientRaw43: ByteArray,
        surplusOutput: ByteArray?,
        coreSignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Seed the wallet's shielded note pool toward [targetTotalNotes] in
     * batches (bridges
     * `platform_wallet_manager_shielded_seed_pool_notes_with_wait_result`).
     * [account] is the shielded account (usually 0); [fundingAccountIndex]
     * the Core account funding the asset locks; [coreSignerHandle] the
     * manager's `MnemonicResolverHandle`. [progressBridge] is an optional
     * [SeedPoolProgressBridge] fired per batch on a worker thread (null = no
     * progress). Blocks for one ~30s Halo 2 proof per batch. Returns the
     * run's evidence text as [shieldedFundFromAssetLockV2] does: one step per
     * batch, in the order the batches were sent.
     *
     * Renamed from `shieldedSeedPoolNotes` when the evidence flag was added, so a stale native
     * library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments on a
     * paid write.
     */
    external fun shieldedSeedPoolNotesV2(
        managerHandle: Long,
        walletId: ByteArray,
        account: Int,
        targetTotalNotes: Long,
        fundingAccountIndex: Int,
        coreSignerHandle: Long,
        progressBridge: SeedPoolProgressBridge?,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Shield from Platform balance, Type 15 (bridges
     * `platform_wallet_manager_shielded_shield`). Spends [amount] credits
     * (1 DASH = 1e11) from the wallet's [paymentAccount] Platform-Payment
     * addresses into its own bound shielded pool ([shieldedAccount]).
     * Unlike the pool-internal spends below, the shield touches the
     * transparent Platform-address side, so it takes the Keystore address
     * signer [signerAddressHandle] (the manager's `signerHandle`), not a
     * resolver. Self-shield only (Rust always targets this wallet's own
     * default Orchard address). Blocks for the ~30s Halo 2 proof.
     */
    external fun shieldedShield(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        paymentAccount: Int,
        amount: Long,
        signerAddressHandle: Long,
    )

    /**
     * Shield from Platform balance to a third-party Orchard address, Type 15
     * (bridges `platform_wallet_manager_shielded_shield_to_recipient`). See
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedShieldToRecipient].
     * [memoText] null or empty means no memo. Blocks for the ~30s Halo 2 proof.
     */
    external fun shieldedShieldToRecipient(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        paymentAccount: Int,
        recipientRaw43: ByteArray,
        amount: Long,
        memoText: String?,
        signerAddressHandle: Long,
    )

    /**
     * Shield from a Platform IDENTITY's balance, Type 21 (bridges
     * `platform_wallet_manager_shielded_shield_from_identity_with_wait_result`). Sibling of
     * [shieldedShield] with the identity, rather than the transparent
     * Platform-Payment addresses, as the funding side: [amount] credits move
     * straight out of [identityId]'s balance into this wallet's own bound
     * shielded pool ([shieldedAccount]), and the identity is debited [amount]
     * plus the metered fee plus the shielded compute fee. The identity must
     * be managed by this wallet. Self-shield only (Rust always targets the
     * account's own default Orchard address), so there is no recipient.
     * [signerIdentityHandle] is the Keystore identity signer (the manager's
     * `signerHandle`): the same handle credit transfers use, since the
     * transition is authorized by the identity's TRANSFER key. Blocks for the
     * ~30s Halo 2 proof; returns the funding identity's credit balance from
     * the verified snapshot (or a newer one the wallet already knows), not a
     * receipt for this debit.
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun shieldedShieldFromIdentity(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        identityId: ByteArray,
        amount: Long,
        signerIdentityHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long

    /**
     * Shield from a Platform IDENTITY's balance to a third-party Orchard
     * address, Type 21 (bridges
     * `platform_wallet_manager_shielded_shield_from_identity_to_recipient`).
     * See
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedShieldFromIdentityToRecipient].
     * [memoText] null or empty means no memo. Blocks for the ~30s Halo 2
     * proof; returns the funding identity's credit balance from the verified
     * snapshot (or a newer one the wallet already knows), not a receipt for
     * this debit.
     */
    external fun shieldedShieldFromIdentityToRecipient(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        identityId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        memoText: String?,
        signerIdentityHandle: Long,
    ): Long

    /**
     * Create an identity funded from the shielded pool, Type 20 (bridges
     * `platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result`). Spends a
     * note of the fixed exit [denomination] (credits — a member of the
     * ACTIVE protocol version's on-chain set: 0.1/0.3/0.5/1.0 DASH through
     * PV12, 0.03/0.1/0.25/0.5/1.0 DASH from PV13) from the wallet's bound Orchard pool
     * ([account]) to fund a new identity at [identityIndex]. [pubkeysBlob] is
     * the same flat registration-key blob ID-08 uses; [fallbackAddress] is
     * the REQUIRED PlatformAddress, as its storage bytes (21 or 33; see
     * [org.dashfoundation.dashsdk.wallet.PlatformAddressDestination]), that
     * receives the value (minus a penalty) if creation fails a stateful
     * check. Rust decodes it with its length and refuses a malformed one. [signerAddressHandle] is
     * the Keystore identity signer. Blocks for the ~30s Halo 2 proof. Returns
     * a tagged array, the tag one byte: `0` and the new 32-byte identity id on
     * success; `4`, the 32-byte derived id, the result's classes, its Platform
     * refusal marker and an optional UTF-8 diagnostic on an unconfirmed create
     * (native code 17). Every other failure throws,
     * code 91 included. `decodeShieldedCreatePayload` reads it.
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     * The slot is filled only on success: an unconfirmed create leaves it empty.
     */
    external fun shieldedIdentityCreateFromPool(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        denomination: Long,
        fallbackAddress: ByteArray,
        signerAddressHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    // ── Identity shielded accounts ────────────────────────────────────

    /**
     * Prepare the dedicated shielded account of a wallet-owned identity
     * (bridges `platform_wallet_manager_prepare_shielded_identity_address`)
     * and return its default 43-byte raw Orchard address. Publishes nothing
     * and moves no funds. Requires a prior shielded bind of [walletId].
     */
    external fun prepareShieldedIdentityAddress(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        identityId: ByteArray,
    ): ByteArray

    // ── Shielded activity ─────────────────────────────────────────────

    /**
     * The text a shielded note memo carries, for display (bridges
     * `platform_wallet_shielded_memo_text`, the rule in Rust). A pure read:
     * no handle and no wallet. [memo] is the memo a shielded activity row
     * stores, passed as stored. Returns null when Rust finds no text to show
     * in it. Throws code 1 for a [memo] the JNI layer cannot read.
     */
    external fun shieldedMemoText(memo: ByteArray): String?

    // ── Shielded tips to a DashPay username ───────────────────────────
    //
    // Each is one call into `platform-wallet-ffi`'s `shielded_tip.rs`. Rust
    // decides everything: what a typed amount is, whom a name pays, whether
    // that changed, whether an earlier payment is unresolved, which account
    // pays and whether an identity's balance is known.

    /**
     * Parse a tip amount the user typed in DASH into exact credits (bridges
     * `platform_wallet_parse_shielded_tip_amount`). A pure parse: no handle
     * and no wallet. Throws the wallet's refusal of the text (code 1002,
     * `ErrorInvalidParameter`, with the reason in the message), and code 1
     * for credits a `Long` cannot carry.
     */
    external fun parseShieldedTipAmount(amountText: String): Long

    /**
     * Resolve [username] for the user to confirm a shielded tip (bridges
     * `platform_wallet_manager_review_shielded_tip`). Changes nothing and
     * moves no funds; fetches from the network.
     *
     * Returns the C `ShieldedTipReviewFFI` as one BLOB in its field order:
     * `u8[32] recipientIdentityId, u8[43] recipientAddress, u8 change
     * (0 new, 1 unchanged, 2 changed, 3 maybe paid), u8[32] previousIdentityId,
     * u8[43] previousAddress` (both zero unless changed or maybe paid),
     * `u8 unresolved` (0 or 1). Decoded by
     * [org.dashfoundation.dashsdk.wallet.decodeShieldedTipReview].
     *
     * The payer is named as for [sendShieldedTip], and must be the one the
     * send will name: a non-null [sourceIdentityId] (32 bytes) is that wallet
     * identity and [sourceAccount] is ignored; a null one is account
     * [sourceAccount].
     *
     * A non-null [contactIdentityId] (32 bytes) is the identity the caller
     * expects the name to belong to; Rust refuses another one with code 1086
     * (`ErrorShieldedTipRecipientMismatch`). Null when the user typed the
     * name.
     *
     * Code 1095 (`ErrorShieldedTipNameNotFound`) refuses a name that does not
     * exist, and code 1096 (`ErrorShieldedTipNoShieldedAddress`) an identity
     * for which no valid shielded address is published.
     */
    external fun reviewShieldedTip(
        managerHandle: Long,
        walletId: ByteArray,
        sourceIdentityId: ByteArray?,
        sourceAccount: Int,
        username: String,
        contactIdentityId: ByteArray?,
    ): ByteArray

    /**
     * Send a shielded tip of [amount] credits to [username] (bridges
     * `platform_wallet_manager_send_shielded_tip_with_wait_result`). [expectedIdentityId]
     * (32 bytes) and [expectedAddress] (43 bytes) are the recipient a review
     * returned, passed back unchanged; Rust resolves the name again and
     * refuses a recipient that differs.
     *
     * A non-null [sourceIdentityId] pays from that wallet identity's own
     * shielded account and [sourceAccount] is ignored; a null one pays from
     * account [sourceAccount]. [resolverHandle] supplies the Orchard spend
     * authority for this call only, as for [shieldedTransfer]. [memoText] is
     * an optional UTF-8 memo (null / empty = none; Rust enforces the 32-byte
     * UTF-8 limit).
     *
     * Throws as [shieldedTransfer] does: code 1018
     * (`ErrorShieldedSpendUnconfirmed`) means the tip may have left the
     * wallet and must never be sent again. Code 1085
     * (`ErrorShieldedTipPending`) means it was refused and nothing was sent.
     * A non-null [contactIdentityId] is the identity the caller expects the
     * name to belong to, as for [reviewShieldedTip]; code 1086 refuses
     * another one, with nothing sent. Codes 1095 and 1096 refuse the name as
     * [reviewShieldedTip] does, and code 1097
     * (`ErrorShieldedTipRecipientChanged`) refuses a recipient that differs
     * from the reviewed one, each with nothing sent.
     * Returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    @Suppress("LongParameterList")
    external fun sendShieldedTip(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        sourceIdentityId: ByteArray?,
        sourceAccount: Int,
        username: String,
        expectedIdentityId: ByteArray,
        expectedAddress: ByteArray,
        contactIdentityId: ByteArray?,
        amount: Long,
        memoText: String?,
        wantWaitResult: Boolean,
    ): String?

    /**
     * [sendShieldedTip] against a plan (bridges
     * `platform_wallet_manager_send_shielded_tip_with_plan`). [planDigest] is
     * the 32-byte digest of a transfer plan of the paying account; code 1077
     * (`ErrorShieldedPlanChanged`) refuses a plan that no longer holds, with
     * nothing reserved or sent.
     */
    @Suppress("LongParameterList")
    external fun sendShieldedTipWithPlan(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        sourceIdentityId: ByteArray?,
        sourceAccount: Int,
        username: String,
        expectedIdentityId: ByteArray,
        expectedAddress: ByteArray,
        contactIdentityId: ByteArray?,
        amount: Long,
        memoText: String?,
        planDigest: ByteArray,
    )

    /**
     * The shielded balance of the wallet identity [identityId]'s own account
     * (bridges `platform_wallet_manager_shielded_identity_balance`). Reads
     * local state only.
     *
     * Returns the C `ShieldedIdentityBalanceFFI` as one BLOB in its field
     * order: `u8 state` (0 unverified, 1 unavailable, 2 available),
     * `u32 account` (0 when unverified), `u64 credits` (0 unless available),
     * big-endian. Decoded by
     * [org.dashfoundation.dashsdk.wallet.decodeShieldedIdentityBalance].
     *
     * Code 1087 (`ErrorShieldedBalanceBusy`) means the read did not finish
     * within its wait budget (the wallet's state or its shielded store was
     * held): the only code of this read
     * that means read again later.
     */
    external fun shieldedIdentityBalance(
        managerHandle: Long,
        walletId: ByteArray,
        identityId: ByteArray,
    ): ByteArray

    /**
     * The shielded payments the wallet identity [identityId] received in its own
     * account, each with the contact whose address was paid (bridges
     * `platform_wallet_manager_received_shielded_payments`). Reads local state
     * only.
     *
     * Returns one big-endian BLOB: `u8 isEstablished, u8 isAccountProved,
     * u8 isEveryContactKnown, u64 loneTransferFee, u64 movableCredits,
     * u64 unspentFromContacts, u32 count`, then for each payment
     * `u8[32] noteCommitment, u8 paidTo` (0 other, 1 a contact, 2 an unknown contact),
     * `u8[32] contactId, u64 credits, u64 seenAtHeight, u64 firstSeenMs`
     * (0 unknown), `u8 isSpent, u8 needsOthersToSpend`. Decoded by
     * [org.dashfoundation.dashsdk.wallet.decodeReceivedShieldedPayments].
     *
     * Code 1087 (`ErrorShieldedBalanceBusy`) means what it means for
     * [shieldedIdentityBalance]: read again later.
     */
    external fun receivedShieldedPayments(
        managerHandle: Long,
        walletId: ByteArray,
        identityId: ByteArray,
    ): ByteArray

    // ── Shielded outgoing spends (types 16/17/19) ─────────────────────
    //
    // Manager-handle calls like the funding submits above; each signs with
    // the bound shielded sub-wallet's own Orchard spend key Rust-side, so no
    // signer/resolver handle crosses JNI. Each blocks for the ~30s Halo 2
    // proof and returns nothing on success.

    /**
     * Shielded → shielded transfer, Type 16 (bridges
     * `platform_wallet_manager_shielded_transfer_with_wait_result`). [recipientRaw43] is the
     * recipient's raw 43-byte Orchard payment address; [amount] is in
     * credits (1 DASH = 1e11). [memoText] is an optional UTF-8 memo (null /
     * empty = none; Rust enforces the 32-byte UTF-8 limit).
     * Returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun shieldedTransfer(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        recipientRaw43: ByteArray,
        amount: Long,
        memoText: String?,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Shielded → Platform unshield, Type 17 (bridges
     * `platform_wallet_manager_shielded_unshield_with_wait_result`). [toPlatformAddress] is a
     * bech32m string (`dash1…` / `tdash1…`) parsed and network-checked on
     * the Rust side; [amount] is in credits.
     * Returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun shieldedUnshield(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        toPlatformAddress: String,
        amount: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Shielded to existing-identity top-up, Type 22 (bridges
     * `platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result`).
     * [identityId] is the 32-byte id of an EXISTING Platform identity (it
     * need not be one this wallet manages); [amount] is the credits the
     * identity receives, and the flat pool-paid fee ([estimateShieldedFee]
     * kind 4) is spent from the notes on top of it. [resolverHandle]
     * supplies the transient spend authority exactly as for
     * [shieldedUnshield].
     * Returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun shieldedIdentityTopUpFromPool(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        identityId: ByteArray,
        amount: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Shielded → Core L1 withdrawal, Type 19 (bridges
     * `platform_wallet_manager_shielded_withdraw_with_wait_result`). [toCoreAddress] is a
     * Base58Check string; [amount] is in credits (converted to duffs at
     * 1000:1 by the network); [coreFeePerByte] is the L1 fee rate in
     * duffs/byte: a non-zero Fibonacci number, usually
     * [org.dashfoundation.dashsdk.wallet.WithdrawalFees.defaultCoreFeePerByte].
     * Returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun shieldedWithdraw(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        toCoreAddress: String,
        amount: Long,
        coreFeePerByte: Int,
        wantWaitResult: Boolean,
    ): String?

    // ── Shielded spend plans (#5865) ──────────────────────────────────
    //
    // Plan a spend before it is confirmed, then run exactly that plan: each
    // `…WithPlan` call takes its plain sibling's parameters plus the plan's
    // 32-byte digest, and Rust refuses with `ErrorShieldedPlanChanged` (77)
    // before anything is reserved when the notes no longer select it.

    /**
     * Plan a shielded spend (bridges
     * `platform_wallet_manager_shielded_plan_spend`). [kind] is the FFI's
     * kind byte (0 transfer, 1 unshield, 2 withdrawal, 4 identity top-up);
     * a sweep passes [amount] 0 and [sweepAll] true; [coreFeePerByte] is the
     * withdrawal's rate, 0 for the other kinds; a withdrawal is priced for
     * a P2PKH destination (see [shieldedPlanWithdrawal]). Reads the shielded
     * store only: nothing is reserved or sent.
     */
    external fun shieldedPlanSpend(
        managerHandle: Long,
        walletId: ByteArray,
        account: Int,
        kind: Int,
        amount: Long,
        sweepAll: Boolean,
        coreFeePerByte: Int,
    ): ShieldedSpendPlanData

    /**
     * Plan a withdrawal priced for [toCoreAddress]'s Core script (bridges
     * `platform_wallet_manager_shielded_plan_withdrawal`); Rust parses the
     * address. A sweep passes [amount] 0 and [sweepAll] true. Reads the
     * shielded store only: nothing is reserved or sent.
     */
    external fun shieldedPlanWithdrawal(
        managerHandle: Long,
        walletId: ByteArray,
        account: Int,
        toCoreAddress: String,
        amount: Long,
        sweepAll: Boolean,
        coreFeePerByte: Int,
    ): ShieldedSpendPlanData

    /**
     * [shieldedTransfer] against a plan (bridges `…_shielded_transfer_with_plan_with_wait_result`).
     * Returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun shieldedTransferWithPlan(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        recipientRaw43: ByteArray,
        amount: Long,
        memoText: String?,
        planDigest: ByteArray,
        wantWaitResult: Boolean,
    ): String?

    /** [shieldedUnshield] against a plan (bridges `…_shielded_unshield_with_plan`). */
    external fun shieldedUnshieldWithPlan(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        toPlatformAddress: String,
        amount: Long,
        planDigest: ByteArray,
    )

    /**
     * [shieldedIdentityTopUpFromPool] against a plan (bridges
     * `…_shielded_identity_top_up_from_pool_with_plan`).
     */
    external fun shieldedIdentityTopUpFromPoolWithPlan(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        identityId: ByteArray,
        amount: Long,
        planDigest: ByteArray,
    )

    /**
     * [shieldedWithdraw] against a plan (bridges
     * `…_shielded_withdraw_with_plan`). [coreFeePerByte] must be the plan's
     * rate: another valid rate is refused with `ErrorShieldedPlanChanged`, an
     * invalid one by Rust's withdrawal preflight. Zero [amount] and
     * [coreFeePerByte] are Rust's to refuse on the plan calls.
     */
    external fun shieldedWithdrawWithPlan(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        toCoreAddress: String,
        amount: Long,
        coreFeePerByte: Int,
        planDigest: ByteArray,
    )
}

/**
 * Native → Kotlin bridge for shielded seed-pool progress. The native
 * `shieldedSeedPoolNotesV2` call invokes [onProgress] once per batch on a
 * Tokio worker thread (the JNI trampoline attaches it as a daemon), so
 * implementations must be thread-safe and non-blocking.
 */
abstract class SeedPoolProgressBridge {
    /**
     * @param batchIndex the batch just completed (1-based as it advances).
     * @param batchesTotalEstimate the estimated total batch count.
     * @param poolNotesNow the pool note count after this batch.
     * @param target the target note count.
     */
    abstract fun onProgress(
        batchIndex: Long,
        batchesTotalEstimate: Long,
        poolNotesNow: Long,
        target: Long,
    )
}
