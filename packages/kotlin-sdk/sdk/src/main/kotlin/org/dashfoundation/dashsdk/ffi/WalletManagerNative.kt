package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the platform-wallet `PlatformWalletManager`
 * lifecycle and per-wallet accessors — mirrors
 * `rs-unified-sdk-jni/src/wallet_manager.rs`.
 *
 * [nativeCreate] takes the SDK handle plus the Kotlin bridge objects
 * (persistence, event, and optionally the pending operation store), builds
 * the native vtables with boxed `GlobalRef` contexts, hands them — **with
 * ownership** (the vtables carry a `release_fn`) — to
 * `platform_wallet_manager_create_with_sdk_and_options`, and returns a
 * boxed **bundle** pointer as a `jlong`. The native manager
 * frees each context box exactly once, when its last worker reference
 * drops; [nativeDestroy] shuts the manager down (bounded quiesce + join
 * of every callback-firing task) and a worker that straggles past it
 * keeps its bridge `GlobalRef` alive until that worker exits.
 *
 * The raw manager `Handle` used by the sync / wallet-accessor calls is
 * read from the bundle via [nativeManagerHandle].
 *
 * All calls throw [DashSDKException] on a non-`Success`
 * `PlatformWalletFFIResult`; the public wrappers convert via
 * `mapNativeErrors`.
 */
internal object WalletManagerNative {

    /**
     * Create a manager. On an adaptive SDK the manager serves the SDK the
     * quorum keys of its own SPV client for as long as it lives, and a
     * second manager on that SDK is refused while the first lives.
     *
     * @param sdkHandle the `SDKHandle` from [SdkNative.createTrusted] or
     *   [SdkNative.createAdaptive].
     * @param persistenceBridge the persistence callback receiver.
     * @param eventBridge the wallet-event / error receiver.
     * @param pendingOperationStore where the manager keeps pending
     *   operations, or null to keep them in memory (a restart then forgets
     *   them). Native code owns its reference from the moment it reads the
     *   store's table, also when the create then fails.
     * @return non-zero bundle handle, or 0 after a thrown exception.
     */
    external fun nativeCreate(
        sdkHandle: Long,
        persistenceBridge: NativePersistenceBridge,
        eventBridge: NativeWalletEventBridge,
        pendingOperationStore: NativePendingOperationStoreBridge?,
    ): Long

    /** The raw manager `Handle` for a bundle (for sync / accessor calls). */
    external fun nativeManagerHandle(bundle: Long): Long

    /** Effective, post-intersection persistence contract for diagnostics. */
    external fun nativePersistenceCapabilitiesVersion(bundle: Long): Int

    external fun nativePersistenceCapabilitiesBits(bundle: Long): Long

    /** Shut down + free a bundle from [nativeCreate]. Safe on 0. */
    external fun nativeDestroy(bundle: Long)

    /**
     * Resolve every (name, descriptor) pair the Rust persistence
     * trampolines dispatch against [NativePersistenceBridge]. Returns
     * `null` when all slots resolve; otherwise the first unresolvable
     * `"name descriptor"` pair. Virtual dispatch defers each resolution to
     * the slot's first live call, so without this check a drifted
     * descriptor would surface only mid-flow at runtime — the instrumented
     * suite calls it to pin the Rust↔Kotlin lockstep up front.
     */
    external fun nativeVerifyPersistenceBridgeDescriptors(
        bridge: NativePersistenceBridge,
    ): String?

    /**
     * The persistence capability bits a manager created with [bridge] would
     * attest, without creating one: its declaration intersected with the
     * callbacks JNI wires for it, built exactly as [nativeCreate] builds
     * them (which methods the bridge overrides decides some of those). The
     * instrumented suite checks with it that a capability needs every
     * override it depends on.
     */
    external fun nativeEffectivePersistenceCapabilityBits(bridge: NativePersistenceBridge): Long

    // ── Wallet creation / restore ─────────────────────────────────────

    /**
     * Create a wallet from a BIP39 mnemonic.
     *
     * Both out-buffers are caller-allocated and validated by the native
     * side BEFORE the wallet is created: creation synchronously commits
     * Room rows through the persistence callbacks, so no fallible JNI
     * allocation may sit between that commit and the handle/id reaching
     * Kotlin (a post-commit publish failure would strand rows Kotlin has
     * no id to clean up).
     *
     * @param outWalletHandle a `LongArray(1)` receiving the created
     *   `PlatformWallet` handle.
     * @param outWalletId a `ByteArray(32)` receiving the wallet id.
     */
    external fun createWalletFromMnemonic(
        managerHandle: Long,
        mnemonic: String,
        network: Int,
        createDefaultAccounts: Boolean,
        outWalletHandle: LongArray,
        outWalletId: ByteArray,
    )

    /**
     * Create a wallet from a BIP39 mnemonic with an explicit SPV
     * birth-height override.
     *
     * @param hasBirthHeightOverride when `false`, behaves exactly like
     *   [createWalletFromMnemonic] (birth height from the confirmed header
     *   tip — the fresh-wallet default).
     * @param birthHeightOverride the SPV compact-filter scan start height
     *   when [hasBirthHeightOverride] is `true` (reinterpreted as `u32`);
     *   imported/restored mnemonics pass `0` for a full historical scan.
     * @param outWalletHandle a `LongArray(1)` receiving the created handle.
     * @param outWalletId a `ByteArray(32)` receiving the wallet id —
     *   caller-allocated and pre-validated for the same reason as
     *   [createWalletFromMnemonic].
     */
    external fun createWalletFromMnemonicWithBirthHeight(
        managerHandle: Long,
        mnemonic: String,
        network: Int,
        createDefaultAccounts: Boolean,
        hasBirthHeightOverride: Boolean,
        birthHeightOverride: Int,
        outWalletHandle: LongArray,
        outWalletId: ByteArray,
    )

    /**
     * [createWalletFromMnemonicWithBirthHeight] with the wallet's BIP-39
     * [passphrase] (the "25th word"), taken as typed
     * (`platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase`).
     * `null` or empty creates the wallet of the phrase alone; any other value
     * creates a different wallet with a different id. Rust does not keep the
     * passphrase and refuses one of 1024 UTF-8 bytes or more; one with a NUL
     * is refused before the create (`InvalidParameter`).
     */
    external fun createWalletFromMnemonicWithPassphrase(
        managerHandle: Long,
        mnemonic: String,
        passphrase: String?,
        network: Int,
        createDefaultAccounts: Boolean,
        hasBirthHeightOverride: Boolean,
        birthHeightOverride: Int,
        outWalletHandle: LongArray,
        outWalletId: ByteArray,
    )

    /** Rehydrate the manager from its persister (fires `onLoadWalletList`). */
    external fun loadFromPersistor(managerHandle: Long)

    /** `PlatformWallet` handle for a registered wallet id; throws NotFound. */
    external fun getWallet(managerHandle: Long, walletId: ByteArray): Long

    /** Remove one wallet from the manager (idempotent on missing). */
    external fun removeWallet(managerHandle: Long, walletId: ByteArray)

    // ── Per-wallet accessors ──────────────────────────────────────────

    /** Balance as `long[4]` = {confirmed, unconfirmed, immature, locked}. */
    external fun walletGetBalance(walletHandle: Long): LongArray

    /**
     * Widen an account's address-pool gap limit, generating the addresses
     * the wider limit now requires (capped Rust-side at MAX_GAP_LIMIT =
     * 1000). The compact-filter scan watches `last used index + gap`, so
     * this is the host's lever for wallets whose usage frontier advanced
     * OUTSIDE the SDK's view (another client on the same seed spending
     * past the default window). `accountType`: 0 BIP44, 1 BIP32,
     * 2 CoinJoin — AllSpendable (3) is rejected, gap limits are
     * per-account.
     */
    external fun coreWalletSetGapLimit(
        walletHandle: Long,
        accountType: Int,
        accountIndex: Int,
        gapLimit: Int,
    )

    // ── TXO-store reconcile (dashpay/platform#4638) ─────────────────────
    //
    // One export = one `platform-wallet` call. The schedule, the start
    // gates, the heal verdicts, the stale-page retry limit, the page budget
    // and where a run resumes all live in
    // `platform_wallet::manager::txo_reconcile`; Kotlin pages its own Room
    // rows, resolves owners, writes, and reports each page it applied.

    /** [walletManagerTxoReconcileBegin]: the run may start
     *  (`TXO_RECONCILE_GATE_RUN`). */
    const val TXO_RECONCILE_GATE_RUN = 0

    /** [walletManagerTxoReconcileBegin]'s `outStart[0]`, mirroring
     *  rs-platform-wallet-ffi `TXO_RECONCILE_START_*`: a new cycle at the
     *  heal pass. */
    const val TXO_RECONCILE_START_HEAL = 0

    /** The heal pass, where the wallet's last run stopped. The native
     *  reconciler keeps that place; the host passes no cursor. */
    const val TXO_RECONCILE_START_HEAL_RESUMED = 1

    /** Straight to the classify pass, after the store cursor
     *  [walletManagerTxoReconcileBegin] hands back in `outStoreAfter[0]`. */
    const val TXO_RECONCILE_START_CLASSIFY = 2

    /**
     * The wallets whose reconcile is due now, as concatenated 32-byte ids
     * (`platform_wallet_manager_txo_reconcile_due_wallets`). Called on every
     * SPV progress poll, running or not: the poll is the schedule's clock,
     * and the native side detects the steady-state edge and applies the
     * cadence. Reporting a wallet consumes nothing: its cadence restarts
     * only when [walletManagerTxoReconcileBegin] claims it, so a wallet the
     * host does not launch is reported again on the next poll.
     */
    external fun walletManagerTxoReconcileDueWallets(managerHandle: Long): ByteArray?

    /**
     * Claim [walletId] for one reconcile run and check that it may start
     * (`platform_wallet_manager_txo_reconcile_begin`). Returns
     * [TXO_RECONCILE_GATE_RUN] or a `TXO_RECONCILE_SKIP_*` reason (see
     * [org.dashfoundation.dashsdk.wallet.TxoReconcileSkipReason.fromGateCode]);
     * on [TXO_RECONCILE_GATE_RUN] the claim holds until
     * [walletManagerTxoReconcileFinish]. The native claim keeps the scan tip
     * the run is measured against; the host never sees it.
     *
     * On [TXO_RECONCILE_GATE_RUN] `outStart[0]` is where the run starts, as
     * the native reconciler decides it from the wallet's checkpoint:
     * [TXO_RECONCILE_START_HEAL], [TXO_RECONCILE_START_HEAL_RESUMED] or
     * [TXO_RECONCILE_START_CLASSIFY]. For the last, `outStoreAfter[0]` is
     * the store cursor to start after, the bytes the host last passed to
     * [walletManagerTxoReconcileClassifyPageApplied] (empty: the first
     * row); otherwise it is null. [outStart] is an `IntArray(1)`,
     * [outStoreAfter] an `arrayOfNulls<ByteArray>(1)`, both checked before
     * the claim is taken.
     */
    external fun walletManagerTxoReconcileBegin(
        managerHandle: Long,
        walletId: ByteArray,
        outStart: IntArray,
        outStoreAfter: Array<ByteArray?>,
    ): Int

    /**
     * Release the claim a [TXO_RECONCILE_GATE_RUN] from
     * [walletManagerTxoReconcileBegin] granted; [ran] is whether the run went
     * ahead, which restarts the wallet's cadence
     * (`platform_wallet_manager_txo_reconcile_finish`).
     */
    external fun walletManagerTxoReconcileFinish(managerHandle: Long, walletId: ByteArray, ran: Boolean)

    /**
     * Whether a reconcile run classifies a page again after it came back
     * stale for the [staleInARow]-th time in a row, or stops incomplete
     * (`platform_wallet_txo_reconcile_retry_stale_page`, which holds the
     * limit).
     */
    external fun txoReconcileRetryStalePage(staleInARow: Int): Boolean

    /**
     * One bounded page of the engine's UTXO inventory for one wallet,
     * across every funds account, each row with the engine's heal verdict
     * (measured against the run's own tip, which the native claim keeps), as
     * JSON `{"utxos":[...],"hasMore":<bool>,"budgetSpent":<bool>}`. A
     * serialization shim over one Rust call
     * (`platform_wallet_txo_reconcile_heal_page`): account ordering, the
     * run's place in the inventory, the page bound, the page budget, the
     * address rendering and the verdicts all live in `platform-wallet`.
     *
     * Paged, not swept whole: a wallet's UTXO count is chain-controlled
     * (anyone who knows a watched address can keep sending dust to it), so
     * a full-inventory read would let a remote party decide how much this
     * process allocates on every steady-state transition and every cadence
     * pass. The native side keeps the run's place, so the host passes no
     * cursor: each page starts after the last one reported with
     * [walletManagerTxoReconcileHealPageApplied] (or where the wallet's last
     * run stopped), and a page read again before it is reported is the same
     * page. Keep going while `hasMore` is true; it is false on an empty
     * page. Each call is one page of the
     * run's budget; `budgetSpent` true means nothing was read and nothing
     * is held: the run has used its budget and stops. [limit] caps the rows
     * in one page; non-positive asks for the engine's own default, and the
     * engine clamps its own maximum, so no bound is mirrored on this side.
     *
     * Contact watch-only chains (`DashpayExternalAccount`) are absent by
     * construction — those coins are the contact's money, not this
     * wallet's — so the inventory never offers one to heal.
     *
     * Each `utxos` row is a
     * [org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler.EngineUtxoRow]:
     * the owning account tuple, the txid hex in the same byte order the
     * changeset path hands the handler (so hex→bytes reproduces the
     * `txos.txid` blob), vout, amount (duffs), the engine's own
     * Base58Check address (empty when the script has no address form),
     * scriptHex, height, the engine's own `isConfirmed` /
     * `isInstantLocked` / `isCoinbase` / `isLocked` flags, and its
     * `healVerdict` (`TXO_HEAL_VERDICT_*`).
     *
     * Only for the wallet's claimed reconcile run. The page comes back with
     * the engine's wallet lock still held for reading, so no fork can drop a
     * coin it offers before the page is written: the guard is written to
     * [outHeld] (a `LongArray(1)`; 0 when nothing is held) only together
     * with the page, and is released with [txoReconcileHeldVerdictsFree]
     * under the rules [walletManagerTxoReconcileClassifyOutpoints] gives.
     */
    external fun walletManagerTxoHealPageJson(
        managerHandle: Long,
        walletId: ByteArray,
        limit: Int,
        outHeld: LongArray,
    ): String?

    /**
     * Report that the heal page [walletManagerTxoHealPageJson] last returned
     * was applied: its store step committed (a page with nothing to write
     * counts as applied) and its guard was released. The run's next heal
     * page starts after it, and so does the wallet's next run if this one
     * stops here (`platform_wallet_txo_reconcile_heal_page_applied`).
     * Returns whether the run has budget left for another page.
     *
     * Resolves [managerHandle] in the native registry, so it is never called
     * while a page's guard is held: release first, then report.
     */
    external fun walletManagerTxoReconcileHealPageApplied(managerHandle: Long, walletId: ByteArray): Boolean

    /**
     * Classify a batch of store rows against the engine's live state: the
     * reverse half of the reconcile transport, and the reason the paged
     * inventory above carries no spent-outpoint list. The caller pages its
     * OWN mirror rows and asks about them a batch at a time, so neither
     * side ever builds a set over the whole engine inventory.
     *
     * [queriesJson] is a JSON array of
     * [org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler.OutpointQuery]:
     * for each row, the account tuple the STORE files the coin under, its
     * txid hex, vout, and the scriptHex the store recorded. The account
     * and script are the store's claim — the engine checks both against
     * its own pools rather than trusting them, which is why a bare
     * outpoint is not enough to ask the question.
     *
     * Returns one verdict byte per query, positionally — see
     * `OUTPOINT_CLASS_*` on
     * [org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler]:
     * 0 unknown, 1 unspent, 2 known-uncredited, 3 not-owned. A query whose
     * account tag this build cannot map keeps `unknown`; the rest are
     * still answered.
     *
     * Only for the wallet's claimed reconcile run (between
     * [walletManagerTxoReconcileBegin] and [walletManagerTxoReconcileFinish]).
     * The answers come back with the engine's wallet lock still held for
     * reading, so no fork can drop a spender they name before the page is
     * applied. The guard is written to [outHeld] (a `LongArray(1)`; 0 when
     * nothing is held) only together with the answers. Release it with
     * [txoReconcileHeldVerdictsFree] once the page is applied and before
     * the next call that takes [managerHandle]: those resolve the handle in
     * the native registry, which must never be waited for while the guard
     * is held. Finish releases a guard left behind, as a backstop. Call it
     * outside the persistence handler's callback exclusion and never from
     * inside a persistence callback: the engine calls those callbacks while
     * it holds its wallet lock for writing.
     *
     * Called for every store page the classify pass reads, one with no
     * queries (`"[]"`) too: each call is one page of the run's budget, holds
     * a guard like any other, and names the page
     * [walletManagerTxoReconcileClassifyPageApplied] reports. Once the run
     * has used its budget `outBudgetSpent[0]` is true, every answer is
     * unknown and nothing is held: the run stops. [outBudgetSpent] is a
     * `BooleanArray(1)`.
     */
    external fun walletManagerTxoReconcileClassifyOutpoints(
        managerHandle: Long,
        walletId: ByteArray,
        queriesJson: String,
        outBudgetSpent: BooleanArray,
        outHeld: LongArray,
    ): ByteArray?

    /**
     * Report that the store page [walletManagerTxoReconcileClassifyOutpoints]
     * last classified was applied and its guard released
     * (`platform_wallet_txo_reconcile_classify_page_applied`). [nextAfter] is
     * the host's store cursor past that page, at most rs-platform-wallet-ffi
     * `TXO_RECONCILE_STORE_CURSOR_MAX` (64) bytes, which
     * [walletManagerTxoReconcileBegin] hands back to the wallet's next run;
     * null when that was the store's last page, which ends the cycle (the
     * next run starts at the heal pass again). Returns whether the run has
     * budget left for another page.
     *
     * Resolves [managerHandle] in the native registry, so it is never called
     * while a page's guard is held: release first, then report.
     */
    external fun walletManagerTxoReconcileClassifyPageApplied(
        managerHandle: Long,
        walletId: ByteArray,
        nextAfter: ByteArray?,
    ): Boolean

    /**
     * Release the engine guard [walletManagerTxoHealPageJson] or
     * [walletManagerTxoReconcileClassifyOutpoints] handed out. Takes no manager handle and touches no native registry,
     * so it completes whatever is queued there. 0 is a no-op; release each
     * value once.
     */
    external fun txoReconcileHeldVerdictsFree(held: Long)

    // ── Core transaction builder (1:1 over `core_wallet_tx_builder_*`) ─
    //
    // Each step is a thin extern (one export = one FFI call, per
    // `packages/kotlin-sdk/CLAUDE.md`); the `CoreTransactionBuilder` Kotlin
    // class orchestrates the sequence, mirroring the Swift
    // `CoreTransactionBuilder` + the `.coreToCore` flow in
    // `SendViewModel.swift`. `builder` is an opaque native pointer (the
    // builder's `FFITransactionBuilder`) carried as `Long`.

    /**
     * `core_wallet_tx_builder_new` — create a builder for [network]
     * (`Network.ffiValue`). Returns the builder pointer (0 after throwing);
     * free with [coreTxBuilderDestroy] or the consuming finalizers
     * [coreTxBuilderFinalize] / [coreWalletFinalizeSignedPayment].
     */
    external fun coreTxBuilderNew(network: Int): Long

    /**
     * `core_wallet_tx_builder_add_output` — append a recipient output.
     * [address] is network-checked Rust-side; [amount] (duffs) must be
     * positive.
     */
    external fun coreTxBuilderAddOutput(builder: Long, address: String, amount: Long)

    /**
     * `core_wallet_tx_builder_add_op_return` — append a zero-value OP_RETURN
     * output carrying [data] (a MAYACHAIN-style deposit memo). Rejected
     * Rust-side over the 80-byte standardness limit — BEFORE the builder's
     * state is consumed, so a refused memo leaves prior outputs intact.
     */
    external fun coreTxBuilderAddOpReturn(builder: Long, data: ByteArray)

    /**
     * `core_wallet_tx_builder_set_change_address` — override the change
     * address (network-checked). Optional; the finalizers pick a change
     * address themselves during funding selection.
     */
    external fun coreTxBuilderSetChangeAddress(builder: Long, address: String)

    /**
     * `core_wallet_tx_builder_preserve_output_order` — keep outputs in
     * insertion order instead of BIP-69 sorting them at build time
     * (MAYACHAIN deposits require vault = VOUT0, memo = VOUT1).
     */
    external fun coreTxBuilderPreserveOutputOrder(builder: Long)

    /**
     * `core_wallet_tx_builder_change_to_first_input` — route change to the
     * address of the first selected input (VIN0). MAYACHAIN identifies the
     * depositor by VIN0 and pays refunds there. Overrides the change address
     * funding selection assigned.
     */
    external fun coreTxBuilderChangeToFirstInput(builder: Long)

    /**
     * `core_wallet_default_fee_rate_sat_per_kb` — the fee rate in duffs/kB
     * every new builder starts at and the wallet's own transactions pay.
     */
    external fun coreDefaultFeeRateSatPerKb(): Long

    /**
     * `platform_wallet_default_withdrawal_core_fee_per_byte` — the Core fee
     * rate in duffs/byte a credit withdrawal pays when its caller does not
     * choose one.
     */
    external fun defaultWithdrawalCoreFeePerByte(): Int

    /**
     * `platform_wallet_manager_withdrawal_payout`: `[coreFee, payout, minimum]`
     * in credits, what a withdrawal of `amountCredits` at `coreFeePerByte`
     * duffs/byte pays out on Core and the smallest one Platform accepts.
     */
    external fun withdrawalPayout(managerHandle: Long, amountCredits: Long, coreFeePerByte: Int): LongArray

    /**
     * `core_wallet_default_fee_for_size` — the fee in duffs of a transaction
     * of `sizeBytes` bytes at the default rate, rounded as the builder rounds.
     */
    external fun coreDefaultFeeForSize(sizeBytes: Long): Long

    /**
     * `core_wallet_pooled_spendable_balance` — the gross balance a build
     * funded by [accountType] (0 BIP44, 1 BIP32, 2 CoinJoin, 3 AllSpendable)
     * could select from. Takes the CORE-wallet handle
     * (`platformWalletGetCore`).
     */
    external fun coreWalletPooledSpendableBalance(
        coreHandle: Long,
        accountType: Int,
        accountIndex: Int,
    ): Long

    /**
     * `core_wallet_pooled_max_sendable` — the largest amount a build funded
     * by [accountType] could pay out, net of fee, at [feeRateSatPerKb]
     * duffs/kB (0 = the default rate; negative is rejected).
     */
    external fun coreWalletPooledMaxSendable(
        coreHandle: Long,
        accountType: Int,
        accountIndex: Int,
        feeRateSatPerKb: Long,
    ): Long

    /** `core_wallet_tx_builder_set_fee_rate` — fee rate in duffs/kB (> 0). */
    external fun coreTxBuilderSetFeeRate(builder: Long, satPerKb: Long)

    /**
     * `core_wallet_tx_builder_set_selection_strategy` — coin-selection
     * strategy by discriminant (0 SmallestFirst, 1 LargestFirst,
     * 2 BranchAndBound, 3 OptimalConsolidation, 4 Random, 5 All).
     */
    external fun coreTxBuilderSetSelectionStrategy(builder: Long, strategy: Int)

    /**
     * `core_wallet_tx_builder_set_current_height` — advisory chain-tip
     * height (funding / build override it with the wallet's last processed
     * height). Non-negative.
     */
    external fun coreTxBuilderSetCurrentHeight(builder: Long, height: Int)

    /** Atomic finalizer; consumes [builder] and returns an opaque signed-transaction handle. */
    external fun coreTxBuilderFinalize(
        builder: Long,
        walletHandle: Long,
        accountType: Int,
        accountIndex: Int,
        coreSignerHandle: Long,
    ): Long

    /**
     * `core_wallet_tx_builder_destroy` — free a builder from [coreTxBuilderNew]
     * that was NOT consumed by [coreTxBuilderFinalize] /
     * [coreWalletFinalizeSignedPayment]. Safe on 0.
     */
    external fun coreTxBuilderDestroy(builder: Long)

    /**
     * `platform_wallet_get_core` — resolve the transient core-wallet handle
     * from a `PlatformWallet` handle, for
     * [coreWalletBroadcastSignedTransaction]. Free with [coreWalletDestroy].
     * Returns 0 after throwing.
     */
    external fun platformWalletGetCore(walletHandle: Long): Long

    /**
     * `core_wallet_sign_message` — sign [message] with the private key behind
     * [address] and return the base64 signature (a classic Dash signed message).
     *
     * [coreHandle] is a core-wallet handle from [platformWalletGetCore].
     * [address] must be a P2PKH address of THIS wallet on its network, owned by
     * a signable funds account: a foreign or watch-only address throws
     * `ErrorSigningKeyUnavailable` (31), while an unparseable, wrong-network, or
     * non-P2PKH address throws `ErrorInvalidParameter` (2). [message] is signed
     * verbatim — it is length-prefixed into the digest, so trailing whitespace
     * and newlines are significant, and an empty string is valid and signable.
     * [coreSignerHandle] is the manager's `MnemonicResolverHandle`.
     *
     * Moves no value: nothing is selected, reserved, broadcast, or persisted.
     */
    external fun coreWalletSignMessage(
        coreHandle: Long,
        address: String,
        message: String,
        coreSignerHandle: Long,
    ): String

    /**
     * `core_wallet_next_receive_address` — the engine's next unused BIP-44
     * EXTERNAL (receive) address for [accountIndex], base58-encoded.
     * Answered from the engine's in-memory used-set (authoritative over
     * the Room `core_addresses` mirror). Kotlin parity for the Swift
     * binding (`coreWallet().nextReceiveAddress(accountIndex:)`).
     */
    external fun coreWalletNextReceiveAddress(coreHandle: Long, accountIndex: Int): String

    /**
     * `core_wallet_next_change_address` — the engine's next unused BIP-44
     * INTERNAL (change) address for [accountIndex], base58-encoded. The
     * change-side twin of [coreWalletNextReceiveAddress].
     */
    external fun coreWalletNextChangeAddress(coreHandle: Long, accountIndex: Int): String

    /** Consume and broadcast an atomically finalized transaction. */
    external fun coreWalletBroadcastSignedTransaction(coreHandle: Long, transaction: Long): String

    /** Consume without sending and immediately release the reservation. */
    external fun coreWalletAbandonSignedTransaction(coreHandle: Long, transaction: Long)

    /** Idempotent cleaner fallback; abandons and releases the reservation. */
    external fun coreSignedTransactionFree(transaction: Long)

    /** Read the finalized transaction's fee before consumption. */
    external fun coreSignedTransactionFee(transaction: Long): Long

    /**
     * `core_wallet_signed_transaction_bytes` — the consensus-serialized
     * signed transaction bytes, read WITHOUT consuming the ownership token.
     * Lets the caller assert the deposit shape (e.g. MAYACHAIN's
     * vault/OP_RETURN/change ordering) before deciding to broadcast.
     */
    external fun coreSignedTransactionBytes(transaction: Long): ByteArray

    /** `core_wallet_destroy` — release a core handle from [platformWalletGetCore]. Safe on 0. */
    external fun coreWalletDestroy(coreHandle: Long)

    /**
     * `core_wallet_signed_payment_finalize_with_deliverable` — atomically fund,
     * reserve, sign, AND register a builder for deferred (BIP70/BIP270)
     * submission in one native call. Selection and reservation commit as a single unit under the
     * wallet-manager lock, closing the double-selection window. CONSUMES
     * [builder]. [accountType]/[accountIndex] identify the funding account
     * (0 BIP44, 1 BIP32, 2 CoinJoin); [coreSignerHandle] is a
     * `MnemonicResolverHandle`.
     *
     * Returns a big-endian BLOB decoded into a `SignedCoreTransaction`:
     * `u64 token, u64 feeDuffs, u64 deliverableDuffs, u32 txidLen, txid utf8,
     * u32 txBytesLen, txBytes`.
     *
     * `deliverableDuffs` sits between `feeDuffs` and `txidLen`, so every field
     * after it shifts by eight bytes against the pre-drain layout. It is the
     * value of the transaction's sole non-OP_RETURN output, or 0 when there is
     * no single such output.
     */
    external fun coreWalletFinalizeSignedPayment(
        builder: Long,
        walletHandle: Long,
        accountType: Int,
        accountIndex: Int,
        coreSignerHandle: Long,
    ): ByteArray

    /**
     * `core_wallet_signed_payment_broadcast` — broadcast the payment behind
     * [token], reconciling its reservation on failure and consuming the token.
     * Rather than double-broadcasting, an unusable token throws one of three
     * sibling codes — `ErrorStaleReservationToken` (34, aged out),
     * `ErrorReservationTokenConsumed` (35, already consumed/unknown), or
     * `ErrorReservationWalletMismatch` (36, different wallet generation).
     * [coreHandle] must resolve to the wallet the token was minted against.
     * Returns the txid as a lowercase hex string.
     */
    external fun coreWalletBroadcastSignedPayment(coreHandle: Long, token: Long): String

    /**
     * `core_wallet_signed_payment_release` — release the funding reservation
     * behind [token] and drop it. Idempotent: releasing an unknown /
     * already-consumed token is a silent no-op.
     */
    external fun coreWalletReleaseSignedPayment(token: Long)

    /**
     * Enumerate the wallet's Platform-payment addresses with cached credit
     * balances, as a big-endian blob: `u32 rowCount` then per row
     * `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 balance`. Backs
     * the top-up funding-input builder. Composite Rust call (get-platform →
     * enumerate → free → destroy-handle); no orchestration crosses here.
     */
    external fun walletAddressesWithBalances(walletHandle: Long): ByteArray

    /**
     * Fund Platform addresses from a Core L1 asset lock built from the
     * wallet balance. Composite Rust call (get-platform →
     * `platform_address_wallet_fund_from_asset_lock_signer` → free-changeset
     * → destroy-handle). Returns the changeset blob (`u32 rowCount` then per
     * row `u8 addressType, u8[20] hash, u64 balance`).
     *
     * @param recipientsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressType, u8[20] hash, u8 hasBalance (0/1), u64 balance` —
     *   exactly one row must have `hasBalance = 0` (the fee-absorbing
     *   remainder recipient).
     * @param signerHandle the platform-address per-input `SignerHandle`.
     * @param coreSignerHandle the manager's `MnemonicResolverHandle` for the
     *   asset-lock's outer state-transition signature.
     */
    external fun walletFundFromAssetLock(
        walletHandle: Long,
        amountDuffs: Long,
        hasMaxFeeDuffs: Boolean,
        maxFeeDuffs: Long,
        accountIndex: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray

    /**
     * Resume a stuck Platform-address asset-lock funding from an already-
     * tracked lock. Sibling of [walletFundFromAssetLock] — same changeset
     * blob return, but keyed by the 32-byte little-endian [outPointTxid] +
     * [outPointVout] instead of a fresh amount/account.
     */
    external fun walletResumeFundFromAssetLock(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray

    /**
     * Pay a third party's Platform address from a Core L1 asset lock built
     * from the wallet balance. Sibling of [walletFundFromAssetLock] with the
     * same parameters and blob layouts; binds
     * `platform_address_wallet_fund_from_asset_lock_external_signer`, which
     * lets explicit-amount rows be any P2PKH address while the single
     * remainder row must still belong to [platformAccountIndex]. The
     * returned changeset holds only the wallet's own addresses.
     *
     * @param onAssetLockBuilt called at most once with the new lock's raw
     *   36-byte outpoint, before the lock is persisted or broadcast (see
     *   [AssetLockBuiltBridge]); null for no callback.
     */
    external fun walletFundFromAssetLockExternal(
        walletHandle: Long,
        amountDuffs: Long,
        hasMaxFeeDuffs: Boolean,
        maxFeeDuffs: Long,
        accountIndex: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        onAssetLockBuilt: AssetLockBuiltBridge?,
    ): ByteArray

    /**
     * Resume a stuck external-recipient funding from an already-tracked lock.
     * Sibling of [walletResumeFundFromAssetLock] with the relaxed recipient
     * rule of [walletFundFromAssetLockExternal]; binds
     * `platform_address_wallet_resume_fund_from_asset_lock_external_signer`.
     */
    external fun walletResumeFundFromAssetLockExternal(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray

    /**
     * [walletFundFromAssetLock] to recipients of any address type; binds
     * `platform_address_wallet_fund_from_asset_lock_signer_typed_with_wait_result`. The
     * fixed-row siblings above name P2PKH addresses only, which protocol
     * version 16 no longer credits.
     *
     * @param recipientsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressLen, u8[addressLen] address, u8 hasCredits (0/1),
     *   u64 credits`, each address a `PlatformAddress`'s storage bytes (see
     *   [org.dashfoundation.dashsdk.wallet.PlatformAddressDestination]).
     *   Rust decodes every address and applies the recipient rules.
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun walletFundFromAssetLockTyped(
        walletHandle: Long,
        amountDuffs: Long,
        hasMaxFeeDuffs: Boolean,
        maxFeeDuffs: Long,
        accountIndex: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    /**
     * [walletResumeFundFromAssetLock] to recipients of any address type,
     * with the recipient blob of [walletFundFromAssetLockTyped]; binds
     * `platform_address_wallet_resume_fund_from_asset_lock_signer_typed_with_wait_result`.
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun walletResumeFundFromAssetLockTyped(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    /**
     * [walletFundFromAssetLockExternal] to recipients of any address type,
     * with the recipient blob of [walletFundFromAssetLockTyped]; binds
     * `platform_address_wallet_fund_from_asset_lock_external_signer_typed`.
     */
    external fun walletFundFromAssetLockExternalTyped(
        walletHandle: Long,
        amountDuffs: Long,
        hasMaxFeeDuffs: Boolean,
        maxFeeDuffs: Long,
        accountIndex: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        onAssetLockBuilt: AssetLockBuiltBridge?,
    ): ByteArray

    /**
     * [walletResumeFundFromAssetLockExternal] to recipients of any address
     * type, with the recipient blob of [walletFundFromAssetLockTyped]; binds
     * `platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed`.
     */
    external fun walletResumeFundFromAssetLockExternalTyped(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        recipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray

    /**
     * The Platform addresses a tracked asset lock recorded when an external
     * funding built it, as the recipient blob of
     * [walletFundFromAssetLockTyped] in the wallet's order, or null when it
     * records none or is not tracked; binds
     * `platform_wallet_get_asset_lock_platform_address_recipients`.
     */
    external fun walletAssetLockPlatformAddressRecipients(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
    ): ByteArray?

    /**
     * Resume an external Platform-address funding to the recipients its
     * tracked lock recorded, without naming them; binds
     * `platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer_with_wait_result`.
     * Same changeset blob return as [walletResumeFundFromAssetLock].
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun walletResumeFundFromAssetLockToRecordedRecipients(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    /**
     * Whether the external Platform-address funding tracked at the outpoint
     * can no longer be paid; binds
     * `platform_address_wallet_external_funding_is_unpayable`. Asks the
     * network and blocks.
     */
    external fun walletExternalFundingIsUnpayable(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
    ): Boolean

    /**
     * Take back an external Platform-address funding that can no longer be
     * paid; binds
     * `platform_address_wallet_refund_unpayable_external_funding_signer_with_wait_result`.
     * [confirmedRecipientsBlob] is the recipient blob of
     * [walletFundFromAssetLockTyped]. Same changeset blob return as
     * [walletResumeFundFromAssetLock], which lists P2PKH addresses only and
     * so is empty here.
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun walletRefundUnpayableExternalFunding(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        confirmedRecipientsBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    // ── Wallet-signed Platform-address credit movement (ADDR-02/04) ───

    /**
     * Transfer platform-address credits to recipients, wallet-signed (AUTO
     * input selection; Rust owns selection/balancing/nonces/signing).
     * Composite Rust call (get-platform → `platform_address_wallet_transfer`
     * → free-changeset → destroy-handle). Returns the changeset blob (`u32
     * rowCount` then per row `u8 addressType, u8[20] hash, u64 balance`).
     *
     * @param outputsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressType (0 P2PKH only), u8[20] hash, u64 credits`.
     * @param signerHandle the platform-address per-input `SignerHandle`.
     */
    external fun walletPlatformAddressTransfer(
        walletHandle: Long,
        accountIndex: Int,
        outputsBlob: ByteArray,
        signerHandle: Long,
    ): ByteArray

    /**
     * [walletPlatformAddressTransfer] to recipients of any address type;
     * binds `platform_address_wallet_transfer_typed`. The fixed-row sibling
     * names P2PKH addresses only, which protocol version 16 no longer
     * credits.
     *
     * @param outputsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressLen, u8[addressLen] address, u64 credits`, each address a
     *   `PlatformAddress`'s storage bytes (see
     *   [org.dashfoundation.dashsdk.wallet.PlatformAddressDestination]).
     *   Rust decodes every address and refuses a malformed or repeated one.
     */
    external fun walletPlatformAddressTransferTyped(
        walletHandle: Long,
        accountIndex: Int,
        outputsBlob: ByteArray,
        signerHandle: Long,
    ): ByteArray

    /**
     * Withdraw platform-address credits (full account balance, AUTO input
     * selection) to a Core L1 address, wallet-signed. The address is
     * network-checked Rust-side. Composite Rust call (get-platform →
     * `platform_address_wallet_withdraw_to_address` → free-changeset →
     * destroy-handle). Returns the changeset blob (same layout as
     * [walletPlatformAddressTransfer]).
     *
     * @param coreAddress base58 Core address.
     * @param coreFeePerByte must be a Fibonacci-sequence value (DPP rejects
     *   non-Fibonacci rates).
     * @param signerHandle the platform-address per-input `SignerHandle`.
     */
    external fun walletPlatformAddressWithdraw(
        walletHandle: Long,
        accountIndex: Int,
        coreAddress: String,
        coreFeePerByte: Int,
        signerHandle: Long,
    ): ByteArray

    /**
     * Withdraw exactly the listed amounts from the listed platform addresses
     * (EXPLICIT input selection) to a Core L1 address, wallet-signed. Same
     * composite call, network check and changeset blob as
     * [walletPlatformAddressWithdraw]. The amount and fee semantics are
     * documented on the public
     * [org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.withdrawCredits]
     * overload that takes inputs.
     *
     * @param inputsBlob `u32 rowCount` then per row `u8 addressType,
     *   u8[20] hash, u64 credits` (big-endian).
     * @param coreAddress base58 Core address.
     * @param coreFeePerByte must be a Fibonacci-sequence value.
     * @param signerHandle the platform-address per-input `SignerHandle`.
     */
    external fun walletPlatformAddressWithdrawExplicit(
        walletHandle: Long,
        accountIndex: Int,
        inputsBlob: ByteArray,
        coreAddress: String,
        coreFeePerByte: Int,
        signerHandle: Long,
    ): ByteArray

    /**
     * Preflight an AUTO withdrawal without signing / broadcasting / consuming
     * a Core address. Returns `long[3]` = `[canWithdraw (0/1),
     * netWithdrawable, estimatedFee]` (figures 0 unless canWithdraw). The UI
     * gates on the canWithdraw flag (the authoritative signal).
     */
    external fun walletPlatformAddressPreflightWithdrawal(
        walletHandle: Long,
        accountIndex: Int,
        coreFeePerByte: Int,
    ): LongArray

    /**
     * The version-locked minimum input / output amounts (credits) that gate
     * the transfer/withdraw UI, as `long[2]` = `[minInput, minOutput]`.
     * Composite (get-platform → read both → destroy-handle).
     */
    external fun walletPlatformAddressMinAmounts(walletHandle: Long): LongArray

    /** Destroy a `PlatformWallet` handle. */
    external fun walletDestroy(walletHandle: Long)

    // ── Sync lifecycle (start / stop / isRunning per loop) ────────────

    external fun platformAddressSyncStart(managerHandle: Long)
    external fun platformAddressSyncStop(managerHandle: Long)
    external fun platformAddressSyncIsRunning(managerHandle: Long): Boolean

    /**
     * Reset the platform-address (BLAST) sync state (#3959). Quiesces the loop (leaves it
     * restartable, does NOT auto-restart), then clears each wallet's credit
     * balances + the provider watermark/seed so the next start is a full
     * rescan; the durable address bijection is preserved.
     */
    external fun platformAddressSyncReset(managerHandle: Long)

    /**
     * Run one platform-address sync pass across all registered wallets now,
     * independent of the background loop (never starts or stops it). Blocks
     * for the pass; call on `Dispatchers.IO`. Returns the pass's id (the one
     * its sync events carry), or 0 when no pass ran because one was already
     * in flight. Per-wallet failures arrive as sync events, not exceptions.
     */
    external fun platformAddressSyncNow(managerHandle: Long): Long

    /**
     * Whether a platform-address sync **pass is in flight right now** (loop
     * or [platformAddressSyncNow]) — distinct from
     * [platformAddressSyncIsRunning], which reports whether the background
     * loop is alive.
     */
    external fun platformAddressSyncIsSyncing(managerHandle: Long): Boolean

    /** Unix seconds of the last completed platform-address sync pass, or 0 if none ran. */
    external fun platformAddressSyncLastSyncUnixSeconds(managerHandle: Long): Long

    // ── State transition watch (`state_transition_watch.rs`) ──────────

    /** Bridges `platform_wallet_manager_state_transition_watch_is_running`. */
    external fun stateTransitionWatchIsRunning(managerHandle: Long): Boolean

    /** Bridges `platform_wallet_manager_state_transition_watch_is_streaming`. */
    external fun stateTransitionWatchIsStreaming(managerHandle: Long): Boolean

    /** Bridges `platform_wallet_manager_state_transition_watch_set_stream_platform_addresses`. */
    external fun stateTransitionWatchSetStreamPlatformAddresses(managerHandle: Long, enabled: Boolean)

    /** Bridges `platform_wallet_manager_state_transition_watch_streams_platform_addresses`. */
    external fun stateTransitionWatchStreamsPlatformAddresses(managerHandle: Long): Boolean

    external fun identitySyncStart(managerHandle: Long)
    external fun identitySyncStop(managerHandle: Long)
    external fun identitySyncIsRunning(managerHandle: Long): Boolean

    /**
     * Add or replace the identity-token sync registry row for [identityId]
     * (32 bytes). [tokenIds] is the watched token ids back to back
     * (`32 * N` bytes, empty for none).
     */
    external fun identitySyncRegisterIdentity(
        managerHandle: Long,
        identityId: ByteArray,
        tokenIds: ByteArray,
    )

    /** Run one identity-token sync pass now; blocks until it completes. */
    external fun identitySyncSyncNow(managerHandle: Long)

    /**
     * Whether the durable sync watermark has been frozen this session because
     * a persistence store was rejected (the lossless channel cannot drop
     * events) — the persisted
     * `syncedHeight` is held behind the chain tip and a rescan is pending on
     * the next launch. Latches for this manager instance's lifetime.
     */
    external fun syncFaultDetected(managerHandle: Long): Boolean

    /** Shielded loop — only present when the native library is built with shielded. */
    external fun shieldedSyncStart(managerHandle: Long)
    external fun shieldedSyncStop(managerHandle: Long)
    external fun shieldedSyncIsRunning(managerHandle: Long): Boolean

    /**
     * Whether a shielded sync **pass is in flight right now** — distinct from
     * [shieldedSyncIsRunning], which reports whether the background *loop* is
     * alive (and stays `true` for the loop's whole lifetime, even while it
     * sleeps between passes). Drives the UI "isSyncing" mirror.
     * Only present when the native library is built with shielded.
     */
    external fun shieldedSyncIsSyncing(managerHandle: Long): Boolean

    /**
     * Configure the network-scoped shielded coordinator: open (or create)
     * the per-network commitment-tree SQLite file at [dbPath], reused by
     * every subsequent [shieldedBind] on this manager. Idempotent at the
     * path level (same path no-ops; a different path throws). Only present
     * when the native library is built with shielded.
     */
    external fun shieldedConfigure(managerHandle: Long, dbPath: String)

    /**
     * Derive Orchard keys for [walletId] (32 bytes) via the SDK-level
     * mnemonic resolver [resolverHandle] and register the ZIP-32 account
     * indices in [accounts] (1..=64 non-negative entries) on the shielded
     * coordinator. Requires a prior [shieldedConfigure]; idempotent per
     * wallet. Only present when the native library is built with shielded.
     */
    external fun shieldedBind(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        accounts: IntArray,
    )

    /**
     * Set the background shielded sync interval in seconds (must be
     * positive). Only present when the native library is built with
     * shielded.
     */
    external fun shieldedSyncSetInterval(managerHandle: Long, intervalSeconds: Long)

    /**
     * Run one forced shielded sync pass across all registered wallets —
     * the "Sync Now" entry point (bypasses the caught-up cooldown). Blocks
     * for the pass; call on `Dispatchers.IO`. Only present when the native
     * library is built with shielded.
     */
    external fun shieldedSyncNow(managerHandle: Long)

    /**
     * Restart sync for one wallet ([walletId], 32 bytes) without deleting
     * anything. Marshals `platform_wallet_manager_resync_wallet`.
     */
    external fun resyncWallet(managerHandle: Long, walletId: ByteArray)

    /**
     * Start the Core SPV client — flattened form of
     * `platform_wallet_manager_spv_start` (11 discrete params, no config
     * struct). [userAgent] / [devnetName] pass JVM null → FFI null;
     * [devnetName] is required iff `network == Devnet.ffiValue`. The native
     * side validates the devnet / LLMQ pairing and throws on a mismatch.
     */
    external fun spvStart(
        managerHandle: Long,
        dataDir: String,
        network: Int,
        userAgent: String?,
        peers: Array<String>,
        restrictToConfiguredPeers: Boolean,
        startFromHeight: Int,
        devnetName: String?,
        llmqDevnetSize: Int,
        llmqDevnetThreshold: Int,
    )

    /**
     * Poll SPV sync progress. Fills [outLongs] (`LongArray(17)`) with the
     * integer / bool fields and [outPercentages] (`DoubleArray(5)`) with the
     * overall + per-phase percentages of the flattened `FFISpvSyncProgress`.
     * See `SpvProgressData.fromNative` for the field order.
     */
    external fun spvSyncProgress(
        managerHandle: Long,
        outLongs: LongArray,
        outPercentages: DoubleArray,
    )

    /** Unix seconds of the SPV header tip, or 0 if not running / no headers. */
    external fun spvTipUnixSeconds(managerHandle: Long): Long

    /**
     * Rewind one loaded wallet's in-memory compact-filter checkpoint.
     * JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvRescanFilters`;
     * descriptor `(J[BI)V`; marshals
     * `platform_wallet_manager_spv_rescan_filters`.
     */
    external fun spvRescanFilters(
        managerHandle: Long,
        walletId: ByteArray,
        fromHeight: Int,
    )

    /** Clear all persisted SPV storage (headers, filters, state). */
    external fun spvClearStorage(managerHandle: Long)

    /** SPV `is_running`. */
    external fun spvIsRunning(managerHandle: Long): Boolean
    external fun spvStop(managerHandle: Long)

    /**
     * The proTxHashes of every masternode in the accepted local deterministic
     * masternode list whose voting-key hash matches the 20-byte [votingKeyId]
     * (hash160 of a voting public key), as a flat `byte[]` of concatenated
     * 32-byte proTxHashes (internal byte order) — the caller splits into
     * 32-byte rows. Replaces dashj's
     * `MasternodeListManager.getMasternodesByVotingKey(votingKeyId)` used by
     * contested-username voting. An empty array means no matching entry.
     * Throws if the list is unavailable or fails SPV's freshness checks,
     * or if the FFI call fails.
     * JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_masternodesByVotingKey`;
     * bridges `platform_wallet_manager_masternodes_by_voting_key`.
     */
    external fun masternodesByVotingKey(
        managerHandle: Long,
        votingKeyId: ByteArray,
    ): ByteArray

    // ── Wallet-memory snapshots (Wave-1B) ─────────────────────────────

    /**
     * In-memory summary of a wallet's Rust-side state as `long[4]` =
     * `[identitiesCount, watchedCount, lastScannedIndex,
     * trackedAssetLocksCount]`. Bridges `platform_wallet_get_in_memory_summary`
     * (Swift `wallet.inMemorySummary()`).
     */
    external fun walletInMemorySummary(walletHandle: Long): LongArray

    /**
     * The ids of every identity the wallet currently manages, as a flat
     * `byte[]` (concatenated 32-byte ids). Bridges
     * `platform_wallet_list_in_memory_identity_ids`.
     */
    external fun walletInMemoryIdentityIds(walletHandle: Long): ByteArray

    /**
     * The ids of every out-of-wallet / observed identity, as a flat
     * `byte[]`. Bridges `platform_wallet_list_in_memory_watched_identity_ids`.
     */
    external fun walletInMemoryWatchedIdentityIds(walletHandle: Long): ByteArray

    /**
     * Copy one manager-owned tracked-lock snapshot into a single Kotlin
     * result. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_trackedAssetLocks`;
     * descriptor:
     * `(J[B)Lorg/dashfoundation/dashsdk/ffi/TrackedAssetLocksNativeResult;`.
     *
     * JNI owns the C list/free pairing; see [TrackedAssetLocksNativeResult].
     */
    external fun trackedAssetLocks(
        managerHandle: Long,
        walletId: ByteArray,
    ): TrackedAssetLocksNativeResult

    /**
     * The BIP-9 identity index recorded on a managed-identity snapshot
     * handle (from `TokensNative.getManagedIdentity`), or `-1` when the
     * identity is out-of-wallet. Bridges `managed_identity_get_identity_index`.
     */
    external fun managedIdentityGetIdentityIndex(identityHandle: Long): Long

    /**
     * The lifecycle status of a managed-identity snapshot handle as its
     * `IdentityStatusFFI` discriminant (0 Unknown, 1 PendingCreation,
     * 2 Active, 3 FailedCreation, 4 NotFound), or `-1` after throwing.
     * Bridges `managed_identity_get_status`.
     */
    external fun managedIdentityGetStatus(identityHandle: Long): Int

    // ── DAPI address ban list (Wave-1B) ───────────────────────────────

    /**
     * Snapshot of every DAPI address' ban state as a JSON array string, or
     * null when the list is empty. Bridges
     * `platform_wallet_manager_address_ban_info` (Swift `BannedAddressesView`).
     * Each element: `{"address","banned","banCount","bannedUntilMs","reason"}`.
     */
    external fun managerAddressBanInfo(managerHandle: Long): String?

    // ── Withdrawal preflight reason (Wave-1B micro-gap) ───────────────

    /**
     * The advisory `success_with_message` reason string surfaced when an
     * AUTO withdrawal can't be funded — the message the triple-returning
     * [walletPlatformAddressPreflightWithdrawal] discards. Returns null when
     * the withdrawal CAN proceed or no message was recorded; throws only on a
     * structural FFI error.
     */
    external fun walletPlatformAddressPreflightWithdrawalReason(
        walletHandle: Long,
        accountIndex: Int,
        coreFeePerByte: Int,
    ): String?

    // ── Ordered wallet bring-up ───────────────────────────────────────

    /**
     * Ordered wallet bring-up — identity → contacts → contact-account
     * drain — run as ONE bounded call so the host can start Core SPV
     * knowing the DIP-15 contact addresses exist and will be in the first
     * filter set. Wraps `platform_wallet_manager_start_wallet_subsystems`;
     * iOS binds the same call (`PlatformWalletManagerStartup.swift`), and
     * the ordering / retry / budget policy lives Rust-side in
     * `platform_wallet::manager::startup`.
     *
     * Blocks until the sequence finishes or its budget expires — call from
     * a background dispatcher. Throws [DashSDKException] only for a
     * malformed request (bad handle, unknown wallet, bad argument); an
     * unreachable Platform, a failed sync pass or an unfinished drain are
     * all reported through the returned blob's status, because the host
     * must be able to start Core SPV regardless.
     *
     * @param managerHandle the raw manager handle ([nativeManagerHandle]).
     * @param walletId the 32-byte wallet id.
     * @param mnemonicResolverHandle Keychain mnemonic resolver, or 0 for a
     *   wallet holding resident keys. Without it the drain is skipped and
     *   the pending count reported.
     * @param identitySignerHandle identity signer for the DIP-15
     *   auto-accept pass, or 0 to skip it.
     * @param budgetSecs ceiling for the whole sequence; 0 = SDK default
     *   (20s). Never unbounded — this call gates Core SPV.
     * @param gapLimit identity-discovery gap limit; 0 = SDK default.
     * @return a fixed 57-byte big-endian outcome blob, decoded by
     *   `WalletStartupOutcome.decode` (the layouts must match the JNI
     *   side): offset 0 status (1B), 1 hasIdentityId (1B), 2 identityId
     *   (32B), 34 discoveryAttempts (u32), 38 dashPaySyncRan (1B),
     *   39 seedBindingUnverified (1B), 40 identityScanIncomplete (1B),
     *   41 contactAccountsDrained (u32), 45 contactAccountsPending (u32),
     *   49 elapsedMs (u64).
     */
    external fun startWalletSubsystems(
        managerHandle: Long,
        walletId: ByteArray,
        mnemonicResolverHandle: Long,
        identitySignerHandle: Long,
        budgetSecs: Long,
        gapLimit: Int,
    ): ByteArray
}

/**
 * Native → Kotlin bridge for the asset-lock-built callback of
 * [WalletManagerNative.walletFundFromAssetLockExternal]. Rust invokes
 * [onAssetLockBuilt] at most once per call, on the SDK's runtime worker
 * thread (the JNI trampoline attaches it as a daemon), after the lock
 * transaction is signed and before the lock's row is persisted or the lock
 * is broadcast. An exception thrown here is cleared by the trampoline and
 * does not stop the funding.
 */
fun interface AssetLockBuiltBridge {
    /** @param outPoint 36 bytes: 32-byte txid (wire order) then the 4-byte little-endian vout. */
    fun onAssetLockBuilt(outPoint: ByteArray)
}
