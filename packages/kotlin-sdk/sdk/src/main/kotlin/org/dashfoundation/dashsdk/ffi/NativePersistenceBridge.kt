package org.dashfoundation.dashsdk.ffi

/**
 * The receiving side of the platform-wallet-ffi `PersistenceCallbacks`
 * vtable, reached from Rust via JNI trampolines in
 * `rs-unified-sdk-jni/src/persistence.rs`.
 *
 * ## Why an abstract class, not an interface
 *
 * The Rust trampolines resolve each method with a single `GetMethodID`
 * against this concrete class. A `class` hierarchy keeps that lookup
 * stable and lets the vtable builder cache the method ids off one
 * `FindClass`. Every method has a base implementation here so a subclass
 * only overrides the slots it cares about; the defaults are no-ops that
 * return the success sentinel.
 *
 * ## Vtable slots
 *
 * Each method maps 1:1 onto a `PersistenceCallbacks` slot (names kept
 * verbatim modulo camelCase). The exact JNI descriptor the Rust side
 * uses to resolve the method is documented next to each declaration —
 * these MUST stay byte-for-byte in sync with `persistence.rs`.
 *
 * ## Marshalling conventions
 *
 * - `walletId` and every other id is a 32-byte (`ByteArray`) copy made
 *   inside the trampoline before the Rust-owned pointer expires.
 * - Array-of-struct persist payloads are delivered **one bridge call per
 *   entry** with flat primitive + `ByteArray` args (spec option (a)),
 *   except the deeply nested wallet changeset which is decomposed into
 *   per-account / per-utxo / per-transaction calls bracketed by
 *   [onWalletChangesetAccountBegin] / [onWalletChangesetAccountEnd].
 * - Persist slots return `Int` (0 = ok, non-zero flips the round's
 *   success flag so [onChangesetEnd] delivers the rollback).
 * - A plain non-zero return means "failed, do not retry". A handler that
 *   can classify its own failure may instead return one of the two
 *   sentinels `platform-wallet-ffi` defines — [PERSIST_RC_TRANSIENT] for
 *   a retryable failure after which nothing was applied, or
 *   [PERSIST_RC_CONSTRAINT] for an integrity violation. The native side
 *   forwards the classification to its caller (surfacing as
 *   `DashSdkError.PlatformWallet.PersisterStoreTransient` and friends). A
 *   round refused as transient whose change the wallet already holds is
 *   delivered again before that wallet's next one. Returning the transient
 *   sentinel from a ROUND callback additionally asserts that a failed
 *   round is rolled back whole — see `PersistenceCallbacks` in
 *   `rs-platform-wallet-ffi/src/persistence.rs` for the exact contract.
 * - Load slots return flattened representations (`Array<...>` / typed
 *   holder objects) that the trampoline re-packs into Rust-owned FFI
 *   structs; Kotlin never allocates native memory. **Only the
 *   `Int`-returning persist slots can carry a sentinel.** A load has no
 *   `Int` to put one in, so every load failure — a thrown exception
 *   included — reaches Rust as a fatal, unclassified error, and no load
 *   on this binding can report itself as transient or constraint-class.
 *   A subclass must therefore let a failed load THROW: returning an empty
 *   array reports a successful restore of nothing, which Rust reads as a
 *   fresh device, turning a store fault into apparent data loss.
 *
 * ## Threading
 *
 * Callbacks arrive **synchronously** on the native thread that runs the
 * wallet operation, and must complete before returning. That thread is
 * attached to the JVM for the callback and is not always a Tokio worker:
 * wallet create, the persisted-wallet load, shielded configure and bind,
 * and wallet startup run their work on a short-lived native thread
 * (`pw-ffi-bigstack`) while the thread that called into native code stays
 * blocked until it finishes. A callback must therefore not dispatch
 * synchronously to the thread that made the native call: that deadlocks.
 * Subclasses that touch Room do so with `runBlocking` on a dedicated
 * dispatcher (see `PlatformWalletPersistenceHandler`).
 *
 * Known coverage deviation: the deferred contact-crypto queue
 * (`PlatformWalletChangeSet.pending_contact_crypto_added/_cleared`) has
 * no vtable slot, so it is NOT durable on this host. After a restart Rust
 * queues the account builds missing for the restored contacts again when it
 * loads the wallet; every other entry waits for the recurring sweep.
 */
abstract class NativePersistenceBridge {

    companion object {
        // Both values are the ABI defined by
        // `packages/rs-platform-wallet-ffi/src/persistence.rs` and must
        // change only together with it.

        /**
         * A retryable failure after which nothing was applied. Returning it
         * from a callback inside a changeset round also asserts that the
         * failed round was rolled back whole.
         *
         * The round-end callback is the exception: failing it when the round
         * had already failed means the rollback itself did not complete, so
         * what reached the store is unknown. Rust classifies that as fatal and
         * withholds the retry regardless of this value — re-issuing a
         * changeset the store could neither apply nor undo risks merging it
         * twice. This sentinel is honoured at round end only on a clean
         * round, where the commit failed but the rollback succeeded.
         */
        const val PERSIST_RC_TRANSIENT: Int = -2

        /** A constraint / integrity violation — the data is wrong, not the store. */
        const val PERSIST_RC_CONSTRAINT: Int = -3

        /**
         * `PersistenceCapabilities::CORE_SWEEP_REMOVAL` (bit 11, `0x800`).
         * The one Kotlin home of this bit: `PlatformWalletPersistenceHandler`
         * declares it through [persistenceCapabilitiesBits] and the public
         * diagnostic mirror (`PlatformWalletPersistenceCapabilities`) aliases
         * it, so the declaration and the mirror can never drift apart.
         */
        const val CAPABILITY_CORE_SWEEP_REMOVAL: Long = 0x800

        /**
         * `PersistenceCapabilities::DASHPAY_PAYMENTS` (bit 12, `0x1000`): the
         * store keeps the payments [onPersistDashpayPayment] hands it, in the
         * round that carries them. The one Kotlin home of this bit, aliased by
         * the public diagnostic mirror.
         */
        const val CAPABILITY_DASHPAY_PAYMENTS: Long = 1L shl 12

        /**
         * `PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS` (bit 13,
         * `0x2000`): a tracked asset lock's operation id survives store and
         * load, on the terminal row too, and missing or malformed data fails
         * the load instead of reading as empty. Rust requires it before a
         * wallet drain may read "no lock carries this id" as "not sent". A
         * store declaring it implements [onPersistAssetLockOperationId] and
         * [onLoadAssetLockOperationId]. The one Kotlin home of this bit,
         * aliased by the public diagnostic mirror.
         */
        const val CAPABILITY_ASSET_LOCK_OPERATION_IDS: Long = 1L shl 13

        /** Bytes of an asset lock's operation id (a UUID). */
        const val ASSET_LOCK_OPERATION_ID_SIZE: Int = 16

        /**
         * `PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS` (bit 14,
         * `0x4000`): the Orchard recipient a shielded asset-lock funding was
         * built to pay survives store and load with its row, so a resume
         * after a restart pays that recipient and refuses another. A store
         * declaring it implements [onPersistAssetLockShieldedRecipient] and
         * [onLoadAssetLockShieldedRecipient]. The one Kotlin home of this
         * bit, aliased by the public diagnostic mirror.
         */
        const val CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS: Long = 1L shl 14

        /** Bytes of a raw Orchard recipient address. */
        const val ASSET_LOCK_SHIELDED_RECIPIENT_SIZE: Int = 43

        /**
         * `PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE`
         * (bit 15, `0x8000`): the
         * private contact request sync's scan state is stored on its round
         * and restored at load. A store declaring it keeps a position record
         * marked unresolved through its wallet's removal, until a record
         * stored cleared for the same wallet and identity replaces it, and
         * lists that wallet ([onLoadPrivateContactScanStateWallets]). The
         * one Kotlin home of this bit, aliased by the public diagnostic
         * mirror.
         */
        const val CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE: Long = 1L shl 15

        /**
         * `PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS` (bit 18,
         * `0x40000`): the identity an unbound identity top-up was built or
         * assigned to pay survives store and load with its row, consumed
         * rows included, so a resume after a restart pays that identity and
         * refuses another. Required, not reported: together with
         * `ATOMIC_CHANGESETS` and `ASSET_LOCK_FUNDING_INDICES`, native builds
         * no unbound top-up lock, and assigns no recipient, for a host
         * without it. A store declaring it implements
         * [onPersistAssetLockIdentityRecipient] and
         * [onLoadAssetLockIdentityRecipient]. The one Kotlin home of this
         * bit.
         */
        const val CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS: Long = 1L shl 18

        /** Bytes of an identity id. */
        const val ASSET_LOCK_IDENTITY_RECIPIENT_SIZE: Int = 32

        /**
         * `PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`
         * (bit 19, `0x80000`): the Platform addresses an external
         * Platform-address funding pays survive store and load with its row,
         * consumed rows included, so a resume after a restart pays exactly
         * those and never returns the payment to this wallet. Required, not
         * reported: together with `ATOMIC_CHANGESETS`,
         * `ASSET_LOCK_FUNDING_INDICES`, `WALLET_RESTORE` and
         * `TRACKED_ASSET_LOCKS`, native builds no external Platform-address
         * funding for a host without it. A store declaring it implements
         * [onPersistAssetLockPlatformAddressRecipients] and
         * [onLoadAssetLockPlatformAddressRecipients]: native refuses the
         * wallet load of a bridge that declares it without the load. The one
         * Kotlin home of this bit, aliased by the public diagnostic mirror.
         */
        const val CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS: Long = 1L shl 19

        /**
         * The most bytes a Platform-address recipient record takes
         * (`PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN`).
         * It is never empty.
         */
        const val ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE: Int = 8192

        /**
         * `PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES` (bit 17,
         * `0x20000`): the wallets' own post-quantum (P2PQKH) Platform
         * addresses are stored and restored. Declaring it is what makes a
         * wallet hold such addresses at all: native then derives them when a
         * wallet is registered, looks for what they hold in every Platform
         * address sync and counts it in the wallet's credits. A store
         * declaring it implements [onPersistP2pqkhAddresses] and
         * [onLoadWalletP2pqkhAddresses] and declares
         * `ATOMIC_CHANGESETS` too. The one Kotlin home of this bit.
         */
        const val CAPABILITY_PLATFORM_P2PQKH_ADDRESSES: Long = 1L shl 17

        /**
         * `PersistenceCapabilities::TRACKED_MASTERNODES` (bit 10, `0x400`):
         * the masternodes the user follows without owning them are stored
         * and restored, so they are still tracked after a restart. Without
         * it tracking works but ends with the process. A store declaring it
         * implements [onPersistTrackedMasternodes] and
         * [onLoadTrackedMasternodes]. The one Kotlin home of this bit,
         * aliased by the public diagnostic mirror.
         */
        const val CAPABILITY_TRACKED_MASTERNODES: Long = 1L shl 10

        /**
         * Packed row width of [onPersistP2pqkhAddresses] and
         * [onLoadWalletP2pqkhAddresses], little-endian: account index (u32),
         * key class (u32), address index (u32), key type (1), used (1: 0 or
         * 1), has funds (1: 0 or 1), nonce (u32), balance (u64), as-of height
         * (u64), hash (32).
         */
        const val P2PQKH_ADDRESS_ENTRY_SIZE: Int = 4 + 4 + 4 + 1 + 1 + 1 + 4 + 8 + 8 + 32

        /**
         * Packed row widths of [onPersistPrivateContactScanState] and
         * [onLoadPrivateContactScanState]: a read position is the identity
         * id (32), the position (u64, little-endian), the key fingerprint
         * (32) and the unresolved private payment marker (1: 0 or 1); a
         * shielded address the owner id (32), the contact id (32) and the
         * address (43); an address removal the owner and contact ids; a
         * cleared identity its id.
         */
        const val PRIVATE_POSITION_ENTRY_SIZE: Int = 32 + 8 + 32 + 1
        const val PRIVATE_ADDRESS_ENTRY_SIZE: Int = 32 + 32 + 43
        const val PRIVATE_ADDRESS_REMOVAL_ENTRY_SIZE: Int = 32 + 32
        const val PRIVATE_CLEARED_IDENTITY_ENTRY_SIZE: Int = 32
    }

    /**
     * Versioned semantic capability declaration consumed when JNI builds the
     * native callback vtable. Defaults are deliberately zero: a no-op subclass
     * must never gain capabilities merely because JNI supplies trampolines for
     * every virtual method.
     */
    open fun persistenceCapabilitiesVersion(): Int = 0

    open fun persistenceCapabilitiesBits(): Long = 0L

    // ── Transactional bracketing ──────────────────────────────────────

    /** `on_changeset_begin_fn` — descriptor `([B)I`. */
    open fun onChangesetBegin(walletId: ByteArray): Int = 0

    /** `on_changeset_end_fn` — descriptor `([BZ)I`. */
    open fun onChangesetEnd(walletId: ByteArray, success: Boolean): Int = 0

    /** `on_store_fn` — descriptor `([B)I`. */
    open fun onStore(walletId: ByteArray): Int = 0

    /** `on_flush_fn` — descriptor `([B)I`. Never called: a round is durable once it ends. */
    open fun onFlush(walletId: ByteArray): Int = 0

    // ── Platform address balances ─────────────────────────────────────

    /**
     * `on_persist_address_balances_fn`, one call per `AddressBalanceEntryFFI`.
     * Descriptor `([BB[BJIIIJ)I`.
     *
     * @param addressType 0 = P2PKH, 1 = P2SH
     * @param addressHash 20-byte platform-address hash
     * @param accountIndex event context only; an address-balance callback does
     *   not mutate the persisted address/index bijection. Conflict-removal
     *   events may carry the competing address's index.
     * @param addressIndex event context only; see [accountIndex].
     */
    open fun onPersistAddressBalance(
        walletId: ByteArray,
        addressType: Byte,
        addressHash: ByteArray,
        balance: Long,
        nonce: Int,
        accountIndex: Int,
        addressIndex: Int,
        asOfHeight: Long,
    ): Int = 0

    // ── Sync state ────────────────────────────────────────────────────

    /** `on_persist_sync_state_fn` — descriptor `([BJJJ)I`. */
    open fun onPersistSyncState(
        walletId: ByteArray,
        syncHeight: Long,
        syncTimestamp: Long,
        lastKnownRecentBlock: Long,
    ): Int = 0

    // ── Wallet metadata ───────────────────────────────────────────────

    /**
     * `on_persist_wallet_metadata_fn` — descriptor `([BI[BI)I`.
     *
     * @param network FFINetwork ordinal (0 Mainnet, 1 Testnet, 2 Devnet, 3 Regtest)
     * @param walletGroupId 32-byte network-independent group id
     */
    open fun onPersistWalletMetadata(
        walletId: ByteArray,
        network: Int,
        walletGroupId: ByteArray,
        birthHeight: Int,
    ): Int = 0

    // ── Account registrations ─────────────────────────────────────────

    /**
     * `on_persist_account_registrations_fn`, one call per `AccountSpecFFI`.
     * Descriptor `([BBBIII[B[B[B)I`.
     *
     * @param typeTag AccountTypeTagFFI raw value
     * @param standardTag StandardAccountTypeTagFFI raw value
     * @param userIdentityId 32-byte id (Dashpay variants), else 32 zero bytes
     * @param friendIdentityId 32-byte id (Dashpay variants), else 32 zero bytes
     * @param accountXpubBytes bincode `ExtendedPubKey`, or empty
     */
    open fun onPersistAccountRegistration(
        walletId: ByteArray,
        typeTag: Byte,
        standardTag: Byte,
        index: Int,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        accountXpubBytes: ByteArray,
    ): Int = 0

    // ── Account address pools ─────────────────────────────────────────

    /**
     * `on_persist_account_address_pools_fn`, one call per
     * `CoreAddressEntryFFI` inside each `AccountAddressPoolFFI`. The owning
     * account spec fields are flattened onto every row so the handler can
     * resolve the parent account. Descriptor
     * `([BBBIII[B[BB[BZBIZLjava/lang/String;Ljava/lang/String;)I`.
     *
     * @param poolTypeTag AddressPoolTypeTagFFI raw value
     * @param publicKey 33-byte compressed pubkey (valid iff hasPublicKey)
     */
    @Suppress("LongParameterList")
    open fun onPersistAccountAddressPoolEntry(
        walletId: ByteArray,
        accountTypeTag: Byte,
        accountStandardTag: Byte,
        accountIndex: Int,
        accountRegistrationIndex: Int,
        accountKeyClass: Int,
        accountUserIdentityId: ByteArray,
        accountFriendIdentityId: ByteArray,
        poolTypeTag: Byte,
        publicKey: ByteArray,
        hasPublicKey: Boolean,
        addressPoolTypeTag: Byte,
        addressIndex: Int,
        isUsed: Boolean,
        addressBase58: String,
        derivationPath: String,
    ): Int = 0

    // ── Wallet (core) changeset ───────────────────────────────────────

    /**
     * `on_persist_wallet_changeset_fn` chain / balance / chainlock header.
     * Fired once before the per-account decomposition. Descriptor
     * `([BZIZJJJJ[B)I`.
     */
    open fun onWalletChangesetHeader(
        walletId: ByteArray,
        hasSyncedHeight: Boolean,
        syncedHeight: Int,
        hasBalance: Boolean,
        confirmedDelta: Long,
        unconfirmedDelta: Long,
        immatureDelta: Long,
        lockedDelta: Long,
        lastAppliedChainLockBytes: ByteArray,
    ): Int = 0

    /**
     * One `AccountChangeSetFFI` — the account row itself. UTXO adds/spends
     * and transactions follow via the calls below, then
     * [onWalletChangesetAccountEnd]. Descriptor
     * `([BIBBII[B[BIZIZ)I`.
     */
    open fun onWalletChangesetAccountBegin(
        walletId: ByteArray,
        accountIndex: Int,
        typeTag: Byte,
        standardTag: Byte,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        externalHighestUsed: Int,
        hasExternalHighestUsed: Boolean,
        internalHighestUsed: Int,
        hasInternalHighestUsed: Boolean,
    ): Int = 0

    /** One `UtxoEntryFFI` added on the current account. Descriptor `([B[BIJLjava/lang/String;[BIZZZZ)I`. */
    @Suppress("LongParameterList")
    open fun onWalletChangesetUtxoAdded(
        walletId: ByteArray,
        txid: ByteArray,
        vout: Int,
        amount: Long,
        address: String,
        scriptPubKey: ByteArray,
        height: Int,
        isCoinbase: Boolean,
        isConfirmed: Boolean,
        isInstantLocked: Boolean,
        isLocked: Boolean,
    ): Int = 0

    /** One `SpentOutPointFFI` on the current account. Descriptor `([B[BI[B)I`. */
    open fun onWalletChangesetUtxoSpent(
        walletId: ByteArray,
        txid: ByteArray,
        vout: Int,
        spendingTxid: ByteArray,
    ): Int = 0

    /**
     * One `TransactionRecordFFI` on the current account. Descriptor
     * `([B[B[BII[BIILjava/lang/String;IJJZLjava/lang/String;J[BIBBIII[B[BIZ)I`.
     *
     * [inputOutpoints] is a flat `36 * inputOutpointCount` byte array — the
     * i-th input outpoint (vin order) is `copyOfRange(i*36, i*36+36)`, packed
     * as `txid[32] || vout(u32 LE)`, byte-identical to `makeOutpoint`. Empty
     * for coinbase. Carries every spent outpoint even when the funding TXO is
     * not yet known to Rust, so hosts can reconcile spend-before-funding via
     * the pending-input table (see `PlatformWalletPersistenceHandler`).
     *
     * The final account tuple is copied from the enclosing
     * `AccountChangeSetFFI`; it must be forwarded on every call rather than
     * inferred from mutable callback state. [blockPosition] and
     * [hasBlockPosition] already exist on `TransactionRecordFFI` and add no
     * fields to the C POD.
     */
    @Suppress("LongParameterList")
    open fun onWalletChangesetTransaction(
        walletId: ByteArray,
        txid: ByteArray,
        txData: ByteArray,
        context: Int,
        blockHeight: Int,
        blockHash: ByteArray,
        blockTimestamp: Int,
        direction: Int,
        transactionType: String,
        transactionTypeKind: Int,
        netAmount: Long,
        fee: Long,
        hasFee: Boolean,
        label: String,
        firstSeen: Long,
        inputOutpoints: ByteArray,
        inputOutpointCount: Int,
        accountTypeTag: Byte = (-1).toByte(),
        accountStandardTag: Byte = 0,
        accountIndex: Int = -1,
        accountRegistrationIndex: Int = 0,
        accountKeyClass: Int = 0,
        accountUserIdentityId: ByteArray = ByteArray(0),
        accountFriendIdentityId: ByteArray = ByteArray(0),
        blockPosition: Int = 0,
        hasBlockPosition: Boolean = false,
    ): Int = 0

    /** Close the current account bucket. Descriptor `([BI)I`. */
    open fun onWalletChangesetAccountEnd(walletId: ByteArray, accountIndex: Int): Int = 0

    /**
     * Transactions the wallet removed in one sweep batch: [txidCount] raw
     * 32-byte txids packed back to back in [txids], the single transaction
     * [supersededBy] that settled their inputs, and the
     * [releasedOutpointCount] 36-byte outpoint keys (raw txid followed by a
     * little-endian vout, the same packing as `onWalletChangesetTransaction`'s
     * `inputOutpoints`) packed in [releasedOutpoints] that this batch
     * actually freed. Descriptor `([B[BI[B[BIZI)I`.
     *
     * Order within a round, stated once here (`store()` in
     * `rs-platform-wallet-ffi/src/persistence.rs`): native fires the
     * changeset callback — the header, then every account slice
     * (transactions, then `utxos_added`, then `utxos_spent` per account) —
     * then the chainlock-height slot ([onWalletChangesetChainLockHeight])
     * when the round carries a chainlock, then this slot once PER BATCH in
     * the round's emission order, and only when the round swept
     * something. Batches are non-commutative — each release is true only
     * of the wallet its own sweep saw, and a later batch can keep spent a
     * coin an earlier one freed — so an implementation must apply every
     * call's holds before its releases and must apply the calls in order.
     * It may buffer them until the round's end (the handler does, so the
     * co-swept set spans the round), but it must never reorder them.
     *
     * [hasWinnerMinedHeight] says whether [winnerMinedHeight] is the
     * winner's own mined block height (a block-context sweep) or
     * meaningless (an InstantSend-locked winner not yet mined). It keys the
     * lifetime of the durable claim every non-released input retains: a
     * stamped hold is collectible once the chainlock finality boundary
     * reaches the stamp, while the unmined case leaves the SAME hold
     * UNSTAMPED — an IS-locked winner has no mining deadline, so no
     * boundary can prove the held input's funding delivered-or-never — and
     * no collector may ever remove an unstamped hold: it resolves only
     * through proof, when the funding TXO materializes it, a later
     * block-context sweep re-stamps it, or a release deletes it. An
     * implementation that drops the hold instead (either by skipping it
     * for an unmined winner or by aging it out) deletes the only
     * cross-restart carrier of a consumed coin's spend claim and later
     * restores that coin as spendable.
     *
     * Each removed transaction was a recorded spend that its winner beat to
     * one of its inputs, so it can never confirm. Every other slot on this
     * bus is additive; this is the only removal, and an implementation that
     * ignores it keeps dead rows that are handed back at the next load and
     * re-create a balance the wallet has already corrected.
     *
     * [releasedOutpoints] is wallet-scoped, not attributed per removal: an
     * implementation holds every input of every row it deletes, so it only
     * needs to know which of them came free. Everything else it holds was
     * taken by the transaction that won those inputs and must stay spent.
     * The set cannot be inferred from [supersededBy] — that transaction may
     * pay entirely to outside addresses and never be reported here at all.
     *
     * Native delivers these through the persistence extension's
     * size-negotiated sweep callback (not the wallet-changeset struct, whose
     * bare-pointer ABI cannot version itself). The JNI layer wires that
     * slot only when the concrete bridge OVERRIDES this method
     * (`rs-unified-sdk-jni/src/persistence.rs`, `bridge_overrides`), and
     * Rust's own derivation — slot present AND
     * [CAPABILITY_CORE_SWEEP_REMOVAL] declared through
     * [persistenceCapabilitiesBits] — is the gate: a subclass that declares
     * the bit without overriding never has the slot wired, so Rust strips
     * the bit and the sync watermark with it rather than trusting a
     * removal that would never be applied. This default is therefore the
     * benign ignore, never reached in production for a wired slot.
     */
    open fun onWalletChangesetTransactionsSwept(
        walletId: ByteArray,
        txids: ByteArray,
        txidCount: Int,
        supersededBy: ByteArray,
        releasedOutpoints: ByteArray,
        releasedOutpointCount: Int,
        hasWinnerMinedHeight: Boolean,
        winnerMinedHeight: Int,
    ): Int = 0

    /**
     * The round's numeric chainlock height, fired on every round whose
     * changeset carries a chainlock, after the changeset callback and
     * before the sweep batches (see [onWalletChangesetTransactionsSwept]
     * for the full order). Descriptor `([BI)I`.
     *
     * The bincode chainlock blob on the header call is opaque to Kotlin,
     * and this scalar is the half of the swept-tombstone collection
     * boundary `min(chainlockHeight, syncedHeight)` an implementation
     * cannot otherwise know. Purely additive: a host that ignores it
     * simply never collects tombstones, which is the safe direction —
     * holding a tombstone forever is junk, collecting one early is a
     * wrongly-freed claim.
     */
    open fun onWalletChangesetChainLockHeight(walletId: ByteArray, height: Int): Int = 0

    /**
     * `on_persist_wallet_changeset_instant_locks_fn`: the transactions whose
     * InstantSend lock the round brings, as [count] packed 32-byte txids,
     * after the round's changeset. A lock is a fact beside a transaction's
     * context: a mined one keeps its block. The store remembers it, because a
     * locked transaction whose block a chain fork drops is mined again.
     * Wired only for a bridge that overrides it. Descriptor: `([B[BI)I`.
     */
    open fun onWalletChangesetInstantLocks(walletId: ByteArray, txids: ByteArray, count: Int): Int = 0

    /**
     * `on_persist_dashpay_payments_fn`: one DashPay payment of the wallet's
     * identity [ownerId], as Rust records it. Keyed by [txid], the display hex,
     * and written again when it changes. Fired after the identities of the
     * round, so the owner's row is there. [direction] is 0 for sent and 1 for
     * received, [status] 0 for pending, 1 for confirmed and 2 for failed.
     *
     * Wired only for a bridge that overrides it, and Rust hands the verdicts on
     * sent payments only to a store that also declares
     * [CAPABILITY_DASHPAY_PAYMENTS].
     *
     * Descriptor: `([B[B[BJIILjava/lang/String;Ljava/lang/String;)I`.
     */
    @Suppress("LongParameterList")
    open fun onPersistDashpayPayment(
        walletId: ByteArray,
        ownerId: ByteArray,
        counterpartyId: ByteArray,
        amountDuffs: Long,
        direction: Int,
        status: Int,
        txid: String,
        memo: String?,
    ): Int = 0

    /**
     * First half of `on_persist_chain_truncation_fn`: read the rows Rust plans
     * a chain fork from. [height] is the last block the fork keeps, and
     * [restoredOutpoints] the coins the wallet holds again, 36 bytes each.
     *
     * Rust plans the fork from them and calls [onFollowChainFork], both inside
     * one round that carries nothing else. The slot is wired only for a bridge
     * that overrides both, which is what tells Rust that the store follows
     * forks. A read that fails throws, which fails the round.
     *
     * Descriptor: `([BI[B)Lorg/dashfoundation/dashsdk/ffi/ChainForkRowsData;`.
     */
    open fun onLoadChainForkRows(
        walletId: ByteArray,
        height: Int,
        restoredOutpoints: ByteArray,
    ): ChainForkRowsData = throw UnsupportedOperationException("this store does not follow chain forks")

    /**
     * Second half of `on_persist_chain_truncation_fn`: write Rust's plan. The
     * contract is the one of `PersistChainTruncationFn` in
     * `rs-platform-wallet-ffi/src/persistence.rs`.
     *
     * - [removed]: transactions that go, stored or not, 32 bytes each.
     * - [unconfirmed]: transactions that stay without their block.
     * - [unspent]: coins that become unspent, 36 bytes each. No other does.
     *
     * [PERSIST_RC_TRANSIENT] has the fork offered again every second, with
     * every later wallet event waiting for it: only for a failure that passes.
     *
     * Descriptor: `([BI[B[B[B)I`.
     */
    open fun onFollowChainFork(
        walletId: ByteArray,
        height: Int,
        removed: ByteArray,
        unconfirmed: ByteArray,
        unspent: ByteArray,
    ): Int = 0

    /**
     * The wallet's DashPay coreHeight backfill record — the durable half of
     * the contact rescan guard (dashpay/platform#4302). Fired inside the
     * round, after the wallet changeset header, on every round whose
     * changeset carries a record; the rescan sweep writes it on the SAME
     * round as the lowered `syncedHeight` it belongs with, so a handler that
     * stores both holds a record that only ever vouches for a cursor it also
     * stored. Descriptor `([BII[BI)I`.
     *
     * Whole-record semantics: replace what the wallet row holds, never
     * merge. [covered] is ONE flat `byte[]` of `72 * coveredCount` bytes —
     * per receival account the owner identity id (32), the contact identity
     * id (32), the account index (u32) and the height it is covered from
     * (u32), both little-endian — the same
     * packing the sweep slot uses for its txids. Store it as an opaque blob
     * and hand it back unchanged on [WalletRestoreData.dashPayBackfillCovered];
     * only native reads it.
     *
     * Purely additive: an implementation that ignores it keeps today's
     * behaviour — the backfill re-fires on every launch, re-walking every
     * filter from the earliest contact's core height. Slow, never lossy.
     *
     * Delivered only to a bridge that also overrides [onWalletChangesetHeader]:
     * the record vouches for the cursor that callback stores, so a bridge
     * keeping the inherited no-op header never receives it.
     */
    open fun onWalletChangesetDashPayBackfill(
        walletId: ByteArray,
        floor: Int,
        rewoundFrom: Int,
        covered: ByteArray,
        coveredCount: Int,
    ): Int = 0

    /**
     * The private contact request sync's scan state a round writes, inside
     * the round after its contacts. Descriptor `([B[B[B[B[B)I`. Each array
     * packs whole rows (see [PRIVATE_POSITION_ENTRY_SIZE] and its siblings):
     *
     * - [positions]: replace the identity's stored read position.
     * - [addresses]: replace the stored address for `(owner, contact)`.
     * - [removedAddresses]: delete the stored address for `(owner, contact)`.
     * - [clearedIdentities]: identities the round removed from the wallet;
     *   delete each one's position and every address it owns.
     *
     * Delivered only to a bridge that overrides both this and
     * [onLoadPrivateContactScanState]: an inherited no-op would acknowledge
     * a read position it never kept. Without them each launch reads the
     * private store from its start.
     */
    open fun onPersistPrivateContactScanState(
        walletId: ByteArray,
        positions: ByteArray,
        addresses: ByteArray,
        removedAddresses: ByteArray,
        clearedIdentities: ByteArray,
    ): Int = 0

    /**
     * The engine's credit verdicts for the round (dashpay/platform#4638):
     * every `Received` / `Change` output of the round's records that the
     * engine did NOT credit to the owning account. Fired inside the
     * begin/end bracket BEFORE the changeset callback, and only on rounds
     * that carry at least one verdict, so an implementation has them in
     * hand when the round's [onWalletChangesetUtxoAdded] entries arrive.
     * Descriptor `([B[B[B[II)I`.
     *
     * [outpoints] is [count] 36-byte keys (32-byte wire-order txid plus a
     * little-endian vout) packed into one array; [verdicts] holds one
     * `UTXO_CREDIT_VERDICT_*` code per outpoint (1 observed spent, 2
     * doomed, 3 uncredited) and [spentAtHeights] the observed spending
     * block's height for code 1, 0 otherwise. Purely additive: a host that
     * ignores the verdicts writes exactly what it wrote before the slot
     * existed.
     */
    open fun onWalletChangesetUtxoVerdicts(
        walletId: ByteArray,
        outpoints: ByteArray,
        verdicts: ByteArray,
        spentAtHeights: IntArray,
        count: Int,
    ): Int = 0

    /**
     * This wallet's Core balance in one account, in duffs, for the stored
     * account row. Rust calls it once per account that holds the wallet's
     * own coins, inside the begin/end bracket right after the round's
     * changeset callback, on every round of an event that carries a
     * balance, whether or not the account's balance moved. Each value is
     * the account's whole balance, not a delta; the balance is computed by
     * the rule the live per-account read uses. The account is named by the
     * tuple [onWalletChangesetAccountBegin] carries. Descriptor
     * `([BIBBII[B[BJJJJ)I`.
     *
     * Purely additive: an implementation that ignores it keeps the stored
     * account balances at 0, as before the slot existed.
     */
    @Suppress("LongParameterList")
    open fun onWalletChangesetAccountBalance(
        walletId: ByteArray,
        accountIndex: Int,
        typeTag: Byte,
        standardTag: Byte,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        confirmed: Long,
        unconfirmed: Long,
        immature: Long,
        locked: Long,
    ): Int = 0

    /**
     * `on_persist_transaction_accounting_fn`: [walletId]'s own accounting of
     * [count] transactions, one stored row per (wallet, txid), replaced by a
     * later one. [txids] is 32-byte wire-order ids back to back; the other
     * arrays hold one element per txid: [netAmounts] the wallet's signed net
     * change in duffs, [directions] 0 incoming, 1 outgoing, 2 internal or 3
     * CoinJoin, and [fees] the fee in duffs (unsigned), known only where
     * [hasFees]. Fired inside a round after its changeset callback, so the
     * transaction rows exist, and inside the load-time backfill's own round.
     * Rust computed every value: store them as given. Descriptor
     * `([B[B[J[I[J[ZI)I`.
     *
     * Purely additive: an implementation that ignores it has no wallet's own
     * side of a transaction to show. One that stores the rows also overrides
     * [onLoadCoreHistoryForAccounting] and [onPersistCoreHistoryAccounted].
     */
    @Suppress("LongParameterList")
    open fun onPersistTransactionAccounting(
        walletId: ByteArray,
        txids: ByteArray,
        netAmounts: LongArray,
        directions: IntArray,
        fees: LongArray,
        hasFees: BooleanArray,
        count: Int,
    ): Int = 0

    /**
     * `on_persist_core_history_accounted_fn`: every stored transaction of
     * [walletId] now has its accounting. Fired in the backfill's round after
     * its rows, so both commit or neither does; from then on
     * [onLoadCoreHistoryForAccounting] answers null. Descriptor `([B)I`.
     */
    open fun onPersistCoreHistoryAccounted(walletId: ByteArray): Int = 0

    // ── Identities ────────────────────────────────────────────────────

    /**
     * One `IdentityEntryFFI` upsert. DPNS labels + acquired-at timestamps
     * ride as parallel arrays. The own DashPay profile's payment addresses
     * ([dashpayCorePaymentAddress], 21 bytes; [dashpayPlatformPaymentAddress],
     * 21 bytes for a P2PKH or P2SH address and 33 for a post-quantum one;
     * [dashpayShieldedAddress], 43 bytes) are null when the profile publishes
     * none. Descriptor
     * `([B[BJJZIBZ[B[Ljava/lang/String;[JZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;[BZ[BZLjava/lang/String;[B[B[B)I`.
     */
    @Suppress("LongParameterList")
    open fun onPersistIdentityUpsert(
        walletId: ByteArray,
        identityId: ByteArray,
        balance: Long,
        revision: Long,
        identityIndexIsSome: Boolean,
        identityIndex: Int,
        status: Byte,
        walletIdIsSome: Boolean,
        identityWalletId: ByteArray,
        dpnsNames: Array<String>,
        dpnsNamesAcquiredAt: LongArray,
        dashpayProfilePresent: Boolean,
        dashpayDisplayName: String?,
        dashpayBio: String?,
        dashpayAvatarUrl: String?,
        dashpayAvatarHash: ByteArray,
        dashpayAvatarHashPresent: Boolean,
        dashpayAvatarFingerprint: ByteArray,
        dashpayAvatarFingerprintPresent: Boolean,
        dashpayPublicMessage: String?,
        dashpayCorePaymentAddress: ByteArray? = null,
        dashpayPlatformPaymentAddress: ByteArray? = null,
        dashpayShieldedAddress: ByteArray? = null,
    ): Int = 0

    /** One identity-id removal. Descriptor `([B[B)I`. */
    open fun onPersistIdentityRemoval(walletId: ByteArray, identityId: ByteArray): Int = 0

    // ── DPNS marketplace state extension ─────────────────────────────

    /**
     * `PersistenceCallbacksExtension.on_persist_dpns_name_states_fn`, one
     * call per upsert row. Descriptor
     * `([B[B[BZ[BLjava/lang/String;Ljava/lang/String;Ljava/lang/String;ZJBJJJJ)I`.
     */
    @Suppress("LongParameterList")
    open fun onPersistDpnsNameState(
        walletId: ByteArray,
        documentId: ByteArray,
        walletIdentityId: ByteArray,
        hasCounterparty: Boolean,
        counterpartyId: ByteArray,
        label: String,
        normalizedLabel: String,
        normalizedParentDomainName: String,
        hasPrice: Boolean,
        priceCredits: Long,
        status: Byte,
        createdAtMs: Long,
        updatedAtMs: Long,
        transferredAtMs: Long,
        lastSyncedAtMs: Long,
    ): Int = 0

    /**
     * DPNS marketplace removal of [walletIdentityId]'s row for [documentId]; another identity's
     * row for the same document stays. Descriptor `([B[B[B)I`.
     */
    open fun onRemoveDpnsNameState(
        walletId: ByteArray,
        documentId: ByteArray,
        walletIdentityId: ByteArray,
    ): Int = 0

    // ── Identity keys ─────────────────────────────────────────────────

    /**
     * One `IdentityKeyEntryFFI` upsert. Descriptor
     * `([B[BIBBBZZJ[B[BZ[BZIIB[BLjava/lang/String;ZJZJ)I`.
     * `contractBoundsKind`: 0 none, 1 SingleContract, 2 SingleContractDocumentType,
     * 3 ContractGroup (`contractBoundsId` is then the contract group id and
     * `contractBoundsDocumentType` is null). The last four arguments are the
     * key's usage limits (protocol version 14): the credits it may spend over
     * its lifetime when [totalBudgetIsSome], and the block time in milliseconds
     * from which it can no longer sign when [expiresAtIsSome].
     */
    @Suppress("LongParameterList")
    open fun onPersistIdentityKeyUpsert(
        walletId: ByteArray,
        identityId: ByteArray,
        keyId: Int,
        purpose: Byte,
        securityLevel: Byte,
        keyType: Byte,
        readOnly: Boolean,
        disabledAtIsSome: Boolean,
        disabledAt: Long,
        publicKeyData: ByteArray,
        publicKeyHash: ByteArray,
        walletIdIsSome: Boolean,
        keyWalletId: ByteArray,
        derivationIndicesIsSome: Boolean,
        identityIndex: Int,
        keyIndex: Int,
        contractBoundsKind: Byte,
        contractBoundsId: ByteArray,
        contractBoundsDocumentType: String?,
        totalBudgetIsSome: Boolean = false,
        totalBudget: Long = 0L,
        expiresAtIsSome: Boolean = false,
        expiresAt: Long = 0L,
    ): Int = 0

    /** One `(identityId, keyId)` removal. Descriptor `([B[BI)I`. */
    open fun onPersistIdentityKeyRemoval(walletId: ByteArray, identityId: ByteArray, keyId: Int): Int = 0

    // ── Token balances ────────────────────────────────────────────────

    /** One `TokenBalanceUpsertFFI`. Descriptor `([B[B[BJ)I`. */
    open fun onPersistTokenBalanceUpsert(
        walletId: ByteArray,
        identityId: ByteArray,
        tokenId: ByteArray,
        balance: Long,
    ): Int = 0

    /** One `TokenBalanceRemovalFFI`. Descriptor `([B[B[B)I`. */
    open fun onPersistTokenBalanceRemoval(
        walletId: ByteArray,
        identityId: ByteArray,
        tokenId: ByteArray,
    ): Int = 0

    // ── Contacts ──────────────────────────────────────────────────────

    /**
     * One `ContactRequestFFI` upsert, marker-less form (the signature this
     * API had before the outbound-account marker). Native calls the
     * overload below; this one stays so existing implementations keep
     * compiling and keep receiving rows through the delegating default.
     *
     * The tail block ([paymentChannelBroken] / [alias] / [note] /
     * [isHidden] / [contactAccountLabel] / [acceptedAccounts]) is
     * established-row relationship metadata (contactInfo + DIP-15
     * accepted accounts) — null / false / empty on pending rows.
     * [acceptedAccounts] is never null (empty when absent).
     *
     * [hasExternalAccountReference] / [externalAccountReference] mirror
     * `EstablishedContact::external_account_reference`: the incoming
     * `accountReference` the registered outbound (sending) account was
     * built from. Store it and hand it back on
     * [ContactRequestRestoreData]; a cold start that restores `None`
     * treats the account as rotated and rebuilds it on every launch
     * (dashpay/platform#4302). Replicated onto both established rows;
     * `false` / 0 on pending rows.
     */
    @Suppress("LongParameterList")
    open fun onPersistContactUpsert(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
        isOutgoing: Boolean,
        senderKeyIndex: Int,
        recipientKeyIndex: Int,
        accountReference: Int,
        encryptedPublicKey: ByteArray,
        encryptedAccountLabel: ByteArray?,
        autoAcceptProof: ByteArray?,
        coreHeightCreatedAt: Int,
        createdAt: Long,
        paymentChannelBroken: Boolean,
        alias: String?,
        note: String?,
        isHidden: Boolean,
        contactAccountLabel: String?,
        acceptedAccounts: IntArray,
    ): Int = 0

    /**
     * The overload native calls (descriptor
     * `([B[B[BZIII[B[B[BIJZLjava/lang/String;Ljava/lang/String;ZLjava/lang/String;[IZI)I`):
     * the row above plus `EstablishedContact::external_account_reference` as
     * `(hasExternalAccountReference, externalAccountReference)`. The default
     * body delegates to the marker-less overload, so an implementation that
     * overrides only that one keeps persisting every other field and merely
     * loses the marker (native then rebuilds the outbound account once per
     * launch, the pre-marker behaviour). Override this one to store it.
     */
    @Suppress("LongParameterList")
    open fun onPersistContactUpsert(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
        isOutgoing: Boolean,
        senderKeyIndex: Int,
        recipientKeyIndex: Int,
        accountReference: Int,
        encryptedPublicKey: ByteArray,
        encryptedAccountLabel: ByteArray?,
        autoAcceptProof: ByteArray?,
        coreHeightCreatedAt: Int,
        createdAt: Long,
        paymentChannelBroken: Boolean,
        alias: String?,
        note: String?,
        isHidden: Boolean,
        contactAccountLabel: String?,
        acceptedAccounts: IntArray,
        hasExternalAccountReference: Boolean,
        externalAccountReference: Int,
    ): Int = onPersistContactUpsert(
        walletId, ownerId, contactId, isOutgoing, senderKeyIndex, recipientKeyIndex,
        accountReference, encryptedPublicKey, encryptedAccountLabel, autoAcceptProof,
        coreHeightCreatedAt, createdAt, paymentChannelBroken, alias, note, isHidden,
        contactAccountLabel, acceptedAccounts,
    )

    /** One sent-side `ContactRequestRemovalFFI`. Descriptor `([B[B[B)I`. */
    open fun onPersistContactRemovalSent(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
    ): Int = 0

    /** One incoming-side `ContactRequestRemovalFFI`. Descriptor `([B[B[B)I`. */
    open fun onPersistContactRemovalIncoming(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
    ): Int = 0

    /**
     * One `ContactIgnoredSenderFFI` per-sender ignore delta. Descriptor
     * `([B[B[BZ)I`.
     *
     * [isIgnored] `true` ⇒ persist the ignored-sender row (an ignore —
     * also drop every incoming request row from that sender, rotations
     * included); `false` ⇒ delete it (an un-ignore). Ignore is a
     * local-only per-sender mute keyed `(ownerId, senderId)`.
     */
    open fun onPersistContactIgnored(
        walletId: ByteArray,
        ownerId: ByteArray,
        senderId: ByteArray,
        isIgnored: Boolean,
    ): Int = 0

    /**
     * The wallet keeps no own DashPay profile for the identity any more
     * (`IdentityEntryFFI.dashpay_profile_removed`). Descriptor `([B[B)I`.
     * Follows the identity's upsert in the same round. The stored profile row
     * must be DELETED, payment addresses included, or a later load hands the
     * old profile back to the wallet. An upsert that carries no profile is
     * not a removal, and a removal does not say that Platform holds no profile
     * document: one with no field the wallet keeps reads the same.
     */
    open fun onPersistDashpayProfileRemoval(walletId: ByteArray, identityId: ByteArray): Int = 0

    /**
     * One `ContactProfileRowFFI` delta riding an identity upsert
     * (`IdentityEntryFFI.contact_profiles`). Descriptor
     * `([B[B[BZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;[BZ[BZLjava/lang/String;J[B[B[B)I`.
     *
     * [isPresent] `true` ⇒ upsert the cached contact-profile row for
     * `(ownerId, contactId)`; `false` ⇒ tombstone — the contact removed
     * their on-chain profile and any persisted row must be DELETED (an
     * upsert-only pipeline would show the stale name/avatar forever).
     * Gate [avatarHash] / [avatarFingerprint] on their paired `_present`
     * flags — all-zero is a valid hash value. The contact's payment
     * addresses are null when its profile publishes none; its
     * [platformPaymentAddress] is 21 bytes for a P2PKH or P2SH address and
     * 33 for a post-quantum one.
     */
    @Suppress("LongParameterList")
    open fun onPersistContactProfileDelta(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
        isPresent: Boolean,
        displayName: String?,
        bio: String?,
        avatarUrl: String?,
        avatarHash: ByteArray,
        avatarHashPresent: Boolean,
        avatarFingerprint: ByteArray,
        avatarFingerprintPresent: Boolean,
        publicMessage: String?,
        checkedAtMs: Long,
        corePaymentAddress: ByteArray? = null,
        platformPaymentAddress: ByteArray? = null,
        shieldedAddress: ByteArray? = null,
    ): Int = 0

    // ── Asset locks ───────────────────────────────────────────────────

    /** One `AssetLockEntryFFI` upsert. Descriptor `([B[B[BIBIJB[B)I`. */
    @Suppress("LongParameterList")
    open fun onPersistAssetLockUpsert(
        walletId: ByteArray,
        outPoint: ByteArray,
        transactionBytes: ByteArray,
        accountIndex: Int,
        fundingType: Byte,
        identityIndex: Int,
        amountDuffs: Long,
        status: Byte,
        proofBytes: ByteArray?,
    ): Int = 0

    /** One 36-byte outpoint removal. Descriptor `([B[B)I`. */
    open fun onPersistAssetLockRemoval(walletId: ByteArray, outPoint: ByteArray): Int = 0

    /**
     * `on_persist_asset_lock_operation_id_fn`: associate the 16-byte
     * [operationId] of a wallet drain with the tracked lock at [outPoint]
     * (36 raw bytes: the txid in wire order, then the vout). Descriptor
     * `([B[B[B)I`. Fires after the lock's [onPersistAssetLockUpsert], inside
     * the same round, so the row and its id commit or roll back together.
     * An id never changes and names one lock: a different id for the same
     * lock, or the same id on another lock, must fail the round.
     *
     * Delivered only to a bridge that overrides this,
     * [onLoadAssetLockOperationId] and [onPersistAssetLockUpsert]: an
     * inherited no-op would acknowledge an id it never kept, and a drain
     * would then read its own dispatched lock as "not sent". Without them
     * Rust refuses a drain before any Core funds move. Port of
     * `persistAssetLockOperationId` in
     * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletPersistenceHandler.swift`.
     */
    open fun onPersistAssetLockOperationId(
        walletId: ByteArray,
        outPoint: ByteArray,
        operationId: ByteArray,
    ): Int = 0

    /**
     * `on_load_asset_lock_operation_id_fn`: the 16-byte operation id stored
     * for the restored lock at [outPoint], or null when that lock has none.
     * Descriptor `([B[B)[B`. Asked once per restored lock, terminal rows
     * included. Throw on a store that cannot be read and on a lock that is
     * not there: an id read as absent would hide a dispatched drain, so the
     * whole load fails instead. Port of `loadAssetLockOperationId` in the
     * same Swift file.
     */
    open fun onLoadAssetLockOperationId(walletId: ByteArray, outPoint: ByteArray): ByteArray? = null

    /**
     * `on_persist_asset_lock_shielded_recipient_fn`: associate the raw
     * 43-byte Orchard [recipientRaw43] a shielded funding was built to pay
     * with the tracked lock at [outPoint] (36 raw bytes). Descriptor
     * `([B[B[B)I`. Fires after the lock's [onPersistAssetLockUpsert], inside
     * the same round, so the row and its recipient commit or roll back
     * together. A recorded recipient never changes: a different one for the
     * same lock must fail the round.
     *
     * Delivered only to a bridge that overrides this,
     * [onLoadAssetLockShieldedRecipient] and [onPersistAssetLockUpsert]:
     * an inherited no-op load would answer "no recipient" for a lock built
     * to pay one, and a resume would then pay whatever recipient its caller
     * names. Port of `persistAssetLockShieldedRecipient` in
     * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletPersistenceHandler.swift`.
     */
    open fun onPersistAssetLockShieldedRecipient(
        walletId: ByteArray,
        outPoint: ByteArray,
        recipientRaw43: ByteArray,
    ): Int = 0

    /**
     * `on_load_asset_lock_shielded_recipient_fn`: the 43-byte recipient
     * stored for the restored lock at [outPoint], or null when that lock has
     * none (not a shielded funding, or tracked before recipients were
     * recorded). Descriptor `([B[B)[B`. Asked once per restored lock,
     * terminal rows included. Throw on a store that cannot be read, on a
     * lock that is not there and on a stored value of the wrong size: the
     * whole load fails instead. Port of `loadAssetLockShieldedRecipient` in
     * the same Swift file.
     */
    open fun onLoadAssetLockShieldedRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
        null

    /**
     * `on_persist_asset_lock_identity_recipient_fn`: associate the 32-byte
     * [identityId] an unbound identity top-up pays with the tracked lock at
     * [outPoint] (36 raw bytes). Descriptor `([B[B[B)I`. Fires either after
     * the lock's [onPersistAssetLockUpsert] in the same round, or alone in a
     * recipient-only assignment round (no upsert before it); either way the
     * row and its recipient commit or roll back together. A recorded
     * recipient never changes: return non-zero for a lock with no row or
     * whose row records another identity; the same identity again
     * succeeds. A later upsert of the row (consumption included) keeps it.
     *
     * Delivered only to a bridge that overrides this,
     * [onLoadAssetLockIdentityRecipient] and [onPersistAssetLockUpsert]. See
     * [CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS].
     */
    open fun onPersistAssetLockIdentityRecipient(
        walletId: ByteArray,
        outPoint: ByteArray,
        identityId: ByteArray,
    ): Int = 0

    /**
     * `on_load_asset_lock_identity_recipient_fn`: the 32-byte identity
     * stored for the restored lock at [outPoint], or null when that lock
     * records none. Descriptor `([B[B)[B`. Asked once per restored lock,
     * terminal rows included. Throw on a store that cannot be read, on a
     * lock that is not there and on a stored value of the wrong size: a
     * recipient read as absent would let a resume pay whatever identity its
     * caller names, so the whole load fails instead.
     */
    open fun onLoadAssetLockIdentityRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
        null

    /**
     * `on_persist_asset_lock_platform_address_recipients_fn`: associate the
     * Platform addresses an external Platform-address funding pays with the
     * tracked lock at [outPoint] (36 raw bytes). [recipients] is native's own
     * opaque record, 1 to [ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE]
     * bytes, stored as given and handed back on load: a host never reads it
     * (`ManagedPlatformWallet.assetLockPlatformAddressRecipients` shows a
     * lock's recipients). Descriptor `([B[B[B)I`. Fires after the lock's
     * [onPersistAssetLockUpsert] in the same round, so the row and its
     * recipients commit or roll back together. A stored record never changes:
     * return non-zero for a lock with no row or whose row holds other bytes;
     * the same bytes again succeed. A later upsert of the row (consumption
     * included) keeps it.
     *
     * Delivered only to a bridge that overrides this,
     * [onLoadAssetLockPlatformAddressRecipients] and
     * [onPersistAssetLockUpsert]. See
     * [CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS].
     */
    open fun onPersistAssetLockPlatformAddressRecipients(
        walletId: ByteArray,
        outPoint: ByteArray,
        recipients: ByteArray,
    ): Int = 0

    /**
     * `on_load_asset_lock_platform_address_recipients_fn`: the record stored
     * for the restored lock at [outPoint], byte for byte, or null when that
     * lock has none. Descriptor `([B[B)[B`. Asked once per restored lock,
     * terminal rows included. Throw on a store that cannot be read, on a
     * lock that is not there and on a stored value of an impossible size:
     * recipients read as absent would let a resume return someone else's
     * payment to this wallet, so the whole load fails instead.
     */
    open fun onLoadAssetLockPlatformAddressRecipients(
        walletId: ByteArray,
        outPoint: ByteArray,
    ): ByteArray? = null

    // ── Invitations (DIP-13) ──────────────────────────────────────────

    /**
     * One `InvitationEntryFFI` upsert. Descriptor `([B[BIJIIZI)I`.
     *
     * A non-zero return fails the persist round: `create_invitation` treats
     * an unrecorded invitation row as a hard error (a funded voucher with no
     * durable record would be invisible and unreclaimable), so the handler
     * must never silently skip this write.
     *
     * @param outPoint 36-byte outpoint (`txid_le ‖ vout_le`)
     * @param status `InvitationStatus` discriminant (0 Created, 1 Claimed,
     *   2 Reclaimed); Rust emits only Created today
     */
    @Suppress("LongParameterList")
    open fun onPersistInvitationUpsert(
        walletId: ByteArray,
        outPoint: ByteArray,
        fundingIndex: Int,
        amountDuffs: Long,
        expiryUnix: Int,
        createdAtSecs: Int,
        hasInviter: Boolean,
        status: Int,
    ): Int = 0

    /** One 36-byte outpoint removal. Descriptor `([B[B)I`. */
    open fun onPersistInvitationRemoval(walletId: ByteArray, outPoint: ByteArray): Int = 0

    // ── Shielded persist ──────────────────────────────────────────────

    /**
     * One `ShieldedNoteFFI`. Descriptor `([B[BIJ[B[BJBJ[B)I`.
     *
     * An upsert by nullifier must keep an existing row's spent flag, whatever
     * `isSpent` says: a sync pass can deliver a note unspent after a send's
     * round already saved it spent. Fail the round if the existing row can't
     * be read (see `ShieldedNoteFFI`).
     */
    @Suppress("LongParameterList")
    open fun onPersistShieldedNote(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        position: Long,
        cmx: ByteArray,
        nullifier: ByteArray,
        blockHeight: Long,
        isSpent: Byte,
        value: Long,
        noteData: ByteArray,
    ): Int = 0

    /** One `ShieldedNullifierSpentFFI`. Descriptor `([B[BI[B)I`. */
    open fun onPersistShieldedNullifierSpent(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        nullifier: ByteArray,
    ): Int = 0

    /** One `ShieldedOutgoingNoteFFI`. Descriptor `([B[BI[B[BJJ[B)I`. */
    @Suppress("LongParameterList")
    open fun onPersistShieldedOutgoingNote(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        cmx: ByteArray,
        recipient: ByteArray,
        value: Long,
        blockHeight: Long,
        memo: ByteArray,
    ): Int = 0

    /** One `ShieldedSyncedIndexFFI`. Descriptor `([B[BIJ)I`. */
    open fun onPersistShieldedSyncedIndex(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        lastSyncedIndex: Long,
    ): Int = 0

    /** One `ShieldedActivityFFI`. Descriptor `([B[BI[BBBBJJZJZJ[BZ[B[B[B[B)I`. */
    @Suppress("LongParameterList")
    open fun onPersistShieldedActivity(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        entryId: ByteArray,
        kindTag: Byte,
        direction: Byte,
        status: Byte,
        amount: Long,
        fee: Long,
        hasFee: Boolean,
        blockHeight: Long,
        hasBlockHeight: Boolean,
        createdAtMs: Long,
        identityId: ByteArray,
        hasIdentityId: Boolean,
        counterparty: ByteArray,
        memo: ByteArray,
        noteCmxs: ByteArray,
        spentNullifiers: ByteArray,
    ): Int = 0

    /**
     * One `ShieldedViewingKeyFFI`. Descriptor `([B[BI[B)I`.
     * [fvkBytes] must be the exact 96-byte Orchard full-viewing-key encoding.
     */
    open fun onPersistShieldedViewingKey(
        walletId: ByteArray,
        keyWalletId: ByteArray,
        accountIndex: Int,
        fvkBytes: ByteArray,
    ): Int = 0

    // ── Load callbacks ────────────────────────────────────────────────
    //
    // These return objects rather than `Int`, so [PERSIST_RC_TRANSIENT] and
    // [PERSIST_RC_CONSTRAINT] cannot be expressed here: a failing load
    // reaches Rust as a fatal, unclassified error however it fails.

    /**
     * `on_load_wallet_list_fn`. Returns the persisted wallet list as an
     * array of flat holders; the Rust trampoline re-packs each into a
     * `WalletRestoreEntryFFI` (plus nested arrays) in Rust-owned memory,
     * freed by the paired free callback. Descriptor
     * `()[Lorg/dashfoundation/dashsdk/ffi/WalletRestoreData;`.
     *
     * A minimal-but-correct restore populates `accounts` (with xpub
     * bytes), the platform / core sync watermarks, the wallet's
     * identities, its cached platform-address balances, and its unspent
     * Core UTXOs; the remaining nested arrays (tracked asset locks,
     * address pools) default to empty. A bridge that declares
     * [CAPABILITY_ASSET_LOCK_OPERATION_IDS] or
     * [CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS] must return every
     * tracked asset lock it stores, terminal rows included: Rust reads an
     * operation id or a recipient only for a lock this restore hands back.
     */
    open fun onLoadWalletList(): Array<WalletRestoreData> = emptyArray()

    /** `on_load_shielded_notes_fn`. Descriptor `()[Lorg/dashfoundation/dashsdk/ffi/ShieldedNoteData;`. */
    open fun onLoadShieldedNotes(): Array<ShieldedNoteData> = emptyArray()

    /** `on_load_shielded_outgoing_notes_fn`. Descriptor `()[Lorg/dashfoundation/dashsdk/ffi/ShieldedOutgoingNoteData;`. */
    open fun onLoadShieldedOutgoingNotes(): Array<ShieldedOutgoingNoteData> = emptyArray()

    /** `on_load_shielded_sync_states_fn`. Descriptor `()[Lorg/dashfoundation/dashsdk/ffi/ShieldedSyncStateData;`. */
    open fun onLoadShieldedSyncStates(): Array<ShieldedSyncStateData> = emptyArray()

    /** `on_load_shielded_activity_fn`. Descriptor `()[Lorg/dashfoundation/dashsdk/ffi/ShieldedActivityData;`. */
    open fun onLoadShieldedActivity(): Array<ShieldedActivityData> = emptyArray()

    /**
     * `on_load_shielded_viewing_keys_fn`. The JNI trampoline copies these
     * fixed-size holders into a native `ShieldedViewingKeyRestoreFFI` array;
     * its paired C free callback owns and releases that native array, so no
     * JVM-side free method is required.
     */
    open fun onLoadShieldedViewingKeys(): Array<ShieldedViewingKeyData> = emptyArray()

    /**
     * `on_load_private_contact_scan_state_fn`: the stored scan state of
     * [walletId] as two packed arrays, `[positions, addresses]`, in the
     * layout [onPersistPrivateContactScanState] stores. Descriptor
     * `([B)[[B`. Throw on a store that cannot be read: an empty answer
     * would read the store from its start without saying why.
     */
    open fun onLoadPrivateContactScanState(walletId: ByteArray): Array<ByteArray> =
        arrayOf(ByteArray(0), ByteArray(0))

    /**
     * `on_load_private_contact_scan_state_wallets_fn`: the ids of every
     * wallet the store keeps scan state for, 32 bytes each, packed back to
     * back, a removed wallet whose position records were kept marked
     * included. Rust reads each one its wallet-list load does not return
     * through [onLoadPrivateContactScanState] and hands its marked records to
     * the wallet as retained. Descriptor `()[B`. Throw on a store that cannot
     * be read.
     */
    open fun onLoadPrivateContactScanStateWallets(): ByteArray = ByteArray(0)

    /**
     * `on_persist_p2pqkh_addresses_fn`: a round's post-quantum (P2PQKH)
     * Platform addresses of [walletId], [P2PQKH_ADDRESS_ENTRY_SIZE]-byte rows
     * back to back. One stored row per (account, key class, key type, index):
     * a new row takes the hash, an entry naming another hash for a stored
     * slot (or a stored hash at another slot) fails the round, the proven
     * state is replaced only by an entry that carries one, and the used
     * marker is only ever set. Fired inside the round. Descriptor `([B[B)I`.
     */
    open fun onPersistP2pqkhAddresses(walletId: ByteArray, entries: ByteArray): Int = 0

    /**
     * `on_load_wallet_p2pqkh_addresses_fn`: every P2PQKH Platform address
     * stored for [walletId], packed as [onPersistP2pqkhAddresses] takes
     * them, as stored. Descriptor `([B)[B`. Throw on a store that cannot be
     * read: an empty answer would restore a wallet that does not watch them.
     */
    open fun onLoadWalletP2pqkhAddresses(walletId: ByteArray): ByteArray = ByteArray(0)

    /**
     * `on_persist_tracked_masternodes_fn`: the whole set of masternodes the
     * user tracks on [network], to store in place of the set stored for that
     * network (an empty set clears it). [network] is the network as Rust
     * names it (`mainnet`, `testnet`, `devnet`, `regtest`). The rows ride as
     * parallel arrays, one entry per masternode: [proTxHashes] is the
     * 32-byte wire-order hashes back to back, [labels] the user's label or
     * null, [addedAts] the Unix seconds each was tracked at (a `u64` bit
     * pattern) and [snapshots] Rust's snapshot document, stored as given and
     * handed back as stored. Public material only: no key crosses here.
     * Fired outside any changeset round, on the thread that changed the
     * set, and the write is durable before this returns 0. Descriptor
     * `(Ljava/lang/String;[B[Ljava/lang/String;[J[Ljava/lang/String;)I`.
     */
    open fun onPersistTrackedMasternodes(
        network: String,
        proTxHashes: ByteArray,
        labels: Array<String?>,
        addedAts: LongArray,
        snapshots: Array<String>,
    ): Int = 0

    /**
     * `on_load_tracked_masternodes_fn`: the tracked masternodes stored for
     * [network], named as [onPersistTrackedMasternodes] names it. The JNI
     * trampoline copies the holders into a native array its paired free
     * callback releases. Descriptor
     * `(Ljava/lang/String;)[Lorg/dashfoundation/dashsdk/ffi/TrackedMasternodeData;`.
     * Throw on a store that cannot be read.
     */
    open fun onLoadTrackedMasternodes(network: String): Array<TrackedMasternodeData> = emptyArray()

    /**
     * `on_load_core_history_for_accounting_fn`: the consensus bytes of every
     * stored transaction of [walletId] that has no accounting row for it, or
     * `null` once [onPersistCoreHistoryAccounted] was stored for the wallet
     * (and when this store keeps no accounting). Rust reads it at each wallet
     * load, computes the missing rows and writes them back through
     * [onPersistTransactionAccounting]. A transaction whose body is not
     * stored yet rides as an empty element, so the next load retries it.
     * Descriptor `([B)[[B`. Throw on a store that cannot be read: the
     * backfill then runs again at the next load.
     */
    open fun onLoadCoreHistoryForAccounting(walletId: ByteArray): Array<ByteArray>? = null

    /**
     * `on_get_core_tx_record_fn`. Returns the record for `txid` or `null`
     * if no row exists. Throw on a store that cannot be read: the accounting
     * backfill must not take a failed read for a missing transaction, and
     * the asset-lock proof flow reads the failure as a miss anyway.
     * Descriptor `([B[B)Lorg/dashfoundation/dashsdk/ffi/CoreTxRecordData;`.
     */
    open fun onGetCoreTxRecord(walletId: ByteArray, txid: ByteArray): CoreTxRecordData? = null
}

// ── Flat data holders for the load callbacks ──────────────────────────
//
// These are plain value classes the Rust trampolines read field-by-field
// via GetFieldID; keeping them primitive keeps the JNI reflection cheap
// and the native re-pack allocation-free on the Kotlin side.

/**
 * Minimal wallet-restore row. Mirrors the subset of
 * `WalletRestoreEntryFFI` this milestone rehydrates: identity of the
 * wallet, its accounts, and the sync watermarks.
 *
 * @param accountSpecs each `AccountSpecData` becomes one `AccountSpecFFI`
 */
class WalletRestoreData(
    @JvmField val walletId: ByteArray,
    /** FFINetwork ordinal (0 Mainnet, 1 Testnet, 2 Devnet, 3 Regtest). */
    @JvmField val network: Int,
    @JvmField val accountSpecs: Array<AccountSpecData>,
    @JvmField val platformSyncHeight: Long,
    @JvmField val platformSyncTimestamp: Long,
    @JvmField val platformLastKnownRecentBlock: Long,
    @JvmField val birthHeight: Int,
    @JvmField val syncedHeight: Int,
    @JvmField val lastProcessedHeight: Int,
    @JvmField val lastSynced: Long,
    /**
     * Per-wallet identities to rehydrate into the wallet's
     * `IdentityManager` (the `wallet_identities[wallet_id]` bucket), each
     * carrying its public keys. Empty when the wallet has no persisted
     * identities. The Rust trampoline re-packs each into an
     * `IdentityRestoreEntryFFI` (plus a nested `IdentityKeyRestoreFFI`
     * array) so the restored `Identity.public_keys` map is populated on
     * cold start — without this every Platform write is rejected at DPP
     * validation for a keyless identity (mirror of the Swift
     * `buildIdentityRestoreBuffer`).
     */
    @JvmField val identities: Array<IdentityRestoreData>,
    /**
     * Cached platform-address balances for this wallet, re-seeding the
     * Rust provider's per-account balance map on cold start so the next
     * BLAST sync resumes from the persisted `(balance, as_of_height)` pin
     * instead of an empty found map. Empty when the wallet has no
     * persisted platform-address rows. The Rust trampoline re-packs each
     * into an `AddressBalanceEntryFFI`.
     *
     * Without this, a persisted credit whose height is at or below the
     * trusted sync watermark is never rehydrated: the tree-scan re-pins
     * the address at the checkpoint height, the incremental delta at the
     * same height is gated off by the ADDR-09 height pin
     * (`op_height <= as_of_height`), and the balance stays 0 across
     * relaunches (SH-06). Mirror of the Swift
     * `loadCachedBalances` → `AddressBalanceEntryFFI` buffer path.
     */
    @JvmField val platformAddressBalances: Array<PlatformAddressBalanceRestoreData>,
    /**
     * Unspent Core UTXOs to rehydrate into the wallet's funds-bearing
     * accounts on cold start. Empty when the wallet has no persisted
     * unspent TXO rows. The Rust trampoline re-packs each into a
     * `UtxoRestoreEntryFFI`; the platform-wallet load path routes every
     * row into the matching account's `utxos` map and recomputes the
     * per-account + wallet balances (`update_balance`).
     *
     * Without this, the Core balance is served only from the in-memory
     * FFI state: a relaunch loads the wallet with an empty UTXO set and
     * the balance reads 0 until a full SPV re-scan (CORE-06). Mirror of
     * the Swift `buildUtxoRestoreBuffer` slice on `loadWalletList`.
     */
    @JvmField val utxos: Array<UtxoRestoreData>,
    /**
     * Persisted Core on-chain address pools, re-seeding each funds-bearing
     * managed account's `AddressPool` on cold start so every restored
     * address maps back to its derivation path — including addresses past
     * the gap-limit window `ManagedWalletInfo::from_wallet` pre-derives.
     * Empty when the wallet has no persisted `core_addresses` rows. The
     * Rust trampoline re-packs each into an `AccountAddressPoolFFI` (with a
     * nested `CoreAddressEntryFFI` array).
     *
     * Without this, a restored UTXO on an address BEYOND the gap window
     * has no derivation-path mapping, so `managed.address_derivation_path`
     * (resolved during the signing finalizers) fails and the wallet cannot
     * sign a core-to-core spend after a cold restart. Mirror
     * of the Swift `buildCoreAddressPoolBuffer` slice on `loadWalletList`.
     */
    @JvmField val coreAddressPools: Array<CoreAddressPoolRestoreData>,
    /**
     * Tracked asset-lock entries to rehydrate into the Rust
     * `ClientWalletStartState.unused_asset_locks` map on cold start, so an
     * identity registration / top-up funding flow interrupted mid-flight
     * (an asset lock still at `Built` / `Broadcast` / `InstantSendLocked` /
     * `ChainLocked`) resumes from its latest persisted status without
     * rebroadcasting the funding transaction. Empty when the wallet has no
     * persisted asset locks. The Rust trampoline re-packs each into an
     * `AssetLockEntryFFI`; the platform-wallet load path
     * (`build_unused_asset_locks`) is the sole filter — it skips `Consumed`
     * (statusRaw 4) rows itself, so this array carries ALL persisted rows
     * (matching the Swift `loadCachedAssetLocksOnQueue`, which likewise
     * emits every row and lets Rust drop the terminal ones).
     *
     * Without this, an interrupted registration re-derives a fresh asset
     * lock on relaunch instead of continuing the persisted one. Mirror of
     * the Swift `buildAssetLockRestoreBuffer` slice on `loadWalletList`.
     */
    @JvmField val trackedAssetLocks: Array<TrackedAssetLockRestoreData>,
    /**
     * Funding-transaction records for the tracked asset locks still at
     * `statusRaw < 2` (Built / Broadcast) whose funding tx has a matching
     * persisted transaction row. The Rust load path re-inserts each into
     * the matching `standard_bip44_accounts[accountIndex].transactions_mut()`
     * bucket so the next incoming chain-lock event can cascade-promote it
     * via `apply_chain_lock`. Empty when the wallet has no unresolved
     * locks. The Rust trampoline re-packs each into an
     * `UnresolvedAssetLockTxRecordFFI`.
     *
     * Without this the in-memory transactions map starts empty after every
     * restart, `apply_chain_lock` finds nothing to promote at the funding
     * block's height, and an asset lock whose block was already chain-locked
     * stays stuck at `Broadcast` indefinitely. Mirror of the Swift
     * `buildUnresolvedAssetLockTxRecordBuffer` slice on `loadWalletList`.
     */
    @JvmField val unresolvedAssetLockTxRecords: Array<UnresolvedAssetLockTxRecordData>,
    /** Provider kinds 2…5, scoped through explicit typed-account involvement. */
    @JvmField val providerSpecialTxs: Array<ProviderSpecialTxRestoreData> = emptyArray(),
    /**
     * Bincode-serialised `dashcore::…::chain_lock::ChainLock` carrying the
     * wallet's persisted `WalletMetadata.last_applied_chain_lock` from the
     * last session. Empty when no chainlock was ever persisted (fresh
     * wallet, or one that hasn't observed a chainlock since metadata-persist
     * shipped). When present, the Rust load path (`build_wallet_start_state`)
     * decodes and stamps it into
     * `wallet_info.metadata.last_applied_chain_lock` before the wallet
     * enters the manager, so the asset-lock-resume CL-from-metadata fallback
     * can fire on catch-up tasks at app launch without waiting for SPV to
     * re-apply a fresh chainlock. The Rust trampoline maps empty → null / 0.
     * Mirror of the Swift `w.lastAppliedChainLockBytes` slice on
     * `loadWalletList`.
     */
    @JvmField val lastAppliedChainLockBytes: ByteArray,
) {
    // The DashPay backfill record rides as body properties, not constructor
    // parameters, so this class keeps exactly the JVM constructors it had
    // before the record existed: a bridge compiled against the older SDK —
    // Java, or Kotlin using the defaulted `providerSpecialTxs` — still links
    // (dashpay/platform#4302 review). Set them with `apply { … }`; native
    // reads them by field name either way.

    /**
     * Whether the wallet row holds a DashPay coreHeight backfill record
     * (dashpay/platform#4302). `false` for a wallet that never rewound for a
     * contact or a row persisted before the record existed; native then
     * ignores the three fields below, and the first rescan sweep behaves as
     * it always did and writes one. Mirror of
     * `WalletRestoreEntryFFI.has_dashpay_backfill`.
     */
    @JvmField var hasDashPayBackfill: Boolean = false

    /** Lowest height the backfill rewound the cursor to. */
    @JvmField var dashPayBackfillFloor: Int = 0

    /**
     * Highest cursor the backfill rewound from — the height the scan climbs
     * back to for the backfill to be complete.
     */
    @JvmField var dashPayBackfillRewoundFrom: Int = 0

    /**
     * The record's cover set, exactly as [NativePersistenceBridge.onWalletChangesetDashPayBackfill]
     * delivered it: `72` bytes per covered receival account. Native re-packs it into
     * a `DashPayBackfillCoveredContactFFI` array; a blob that is not a whole
     * number of entries is read as no record.
     */
    @JvmField var dashPayBackfillCovered: ByteArray = ByteArray(0)

    /**
     * The wallet's own sends that no block holds yet, oldest first. A coin a
     * mempool transaction spent stays unspent in the store, so [utxos] hands
     * it back; Rust applies these transactions after the load, which takes
     * their coins out of the balance and of coin selection again, and then
     * broadcasts each once more. Rust leaves out a send that can never
     * confirm, which it finds with the two arrays below. Mirror of the Swift
     * `buildUnconfirmedOutgoingTxRecordBuffer` slice on `loadWalletList`.
     */
    @JvmField var unconfirmedOutgoingTxRecords: Array<UnconfirmedOutgoingTxRecordData> = emptyArray()

    /** The wallet's other unconfirmed transactions, received ones and asset locks too. Never replayed. */
    @JvmField var unconfirmedRelatedTxRecords: Array<UnconfirmedOutgoingTxRecordData> = emptyArray()

    /** What the store records about the wallet's coins that the transactions of both arrays spend. */
    @JvmField var unconfirmedInputCoins: Array<UnconfirmedInputCoinData> = emptyArray()
}

/**
 * Kotlin staging row for the unchanged `ProviderSpecialTxRestoreEntryFFI`.
 * Consensus decoding remains Rust's authority; malformed non-empty bytes
 * are diagnosed and skipped by the native restore path.
 */
class ProviderSpecialTxRestoreData(
    @JvmField val txBytes: ByteArray,
    @JvmField val contextRaw: Int,
    @JvmField val blockHeight: Int,
    @JvmField val blockHash: ByteArray,
    @JvmField val blockTimestamp: Long,
    @JvmField val blockPosition: Int,
    @JvmField val hasBlockPosition: Boolean,
    @JvmField val firstSeen: Long,
)

/**
 * One flat unspent-UTXO row — mirror of `UtxoRestoreEntryFFI`.
 *
 * The leading account-tag block (`typeTag` … `friendIdentityId`) is the
 * same shape as [AccountSpecData] so the Rust load path can route the
 * row into the owning funds account via `account_type_from_spec`.
 * Keys-only and PlatformPayment tags never carry UTXOs and are skipped
 * Rust-side.
 *
 * [prevTxid] is the 32-byte txid in wire order (as persisted by
 * `onWalletChangesetUtxoAdded`); [scriptPubKey] is the output script —
 * the Rust side reconstructs the address from `(script, network)`, so
 * no address string crosses the FFI. `isTrusted` is runtime-only and
 * recomputed on the next SPV pass (not carried). [parentContext] /
 * [parentBlockHeight] carry the creating transaction's row so the loader
 * can raise a coin that lags its own transaction's confirmation.
 */
class UtxoRestoreData(
    @JvmField val typeTag: Byte,
    @JvmField val standardTag: Byte,
    @JvmField val accountIndex: Int,
    @JvmField val registrationIndex: Int,
    @JvmField val keyClass: Int,
    @JvmField val userIdentityId: ByteArray,
    @JvmField val friendIdentityId: ByteArray,
    @JvmField val prevTxid: ByteArray,
    @JvmField val vout: Int,
    @JvmField val valueDuffs: Long,
    @JvmField val scriptPubKey: ByteArray,
    @JvmField val height: Int,
    @JvmField val isCoinbase: Boolean,
    @JvmField val isConfirmed: Boolean,
    @JvmField val isInstantLocked: Boolean,
    @JvmField val isLocked: Boolean,
    /**
     * The stored context of the coin's creating transaction, copied as-is
     * (0=mempool, 1=instantSend, 2=inBlock, 3=inChainLockedBlock; 0 when
     * there is no row). The Rust loader decides what it means for the coin.
     */
    @JvmField val parentContext: Int,
    /** The stored block height of the coin's creating transaction; 0 when none. */
    @JvmField val parentBlockHeight: Int,
)

/**
 * One persisted Core on-chain address pool for one account — mirror of
 * `AccountAddressPoolFFI`.
 *
 * [account] is the same [AccountSpecData] tuple the Rust load path uses to
 * route the pool into the owning funds account (`account_type_from_spec`);
 * its xpub bytes stay empty because the loader ignores the xpub on this
 * path (the account already carries it from `accountSpecs`). [poolTypeTag]
 * is the `AddressPoolTypeTagFFI` discriminant (0 External, 1 Internal,
 * 2 Absent, 3 AbsentHardened); [addresses] carries one row per address in
 * this pool. Mirror of the Swift `buildCoreAddressPoolBuffer` pool group.
 */
class CoreAddressPoolRestoreData(
    @JvmField val account: AccountSpecData,
    @JvmField val poolTypeTag: Byte,
    @JvmField val addresses: Array<CoreAddressRestoreData>,
)

/**
 * One flat Core on-chain address row — mirror of `CoreAddressEntryFFI`.
 *
 * [publicKey] is the 33-byte compressed secp256k1 pubkey (empty when
 * unavailable); the Rust trampoline derives `has_public_key` from its
 * length (`== 33`). [addressBase58] and [derivationPath] are both required
 * non-null on the Rust load path (`address_info_from_ffi` rejects a null
 * for either), so the Kotlin builder emits them unconditionally.
 * [poolTypeTag] mirrors the enclosing pool's tag; [isUsed] round-trips the
 * persisted used flag.
 */
class CoreAddressRestoreData(
    @JvmField val publicKey: ByteArray,
    @JvmField val poolTypeTag: Byte,
    @JvmField val addressIndex: Int,
    @JvmField val isUsed: Boolean,
    @JvmField val addressBase58: String,
    @JvmField val derivationPath: String,
)

/**
 * One tracked asset-lock row — mirror of `AssetLockEntryFFI`.
 *
 * [outPoint] is the 36-byte outpoint the Rust side expects: 32-byte
 * wire-order txid followed by the 4-byte little-endian vout (the inverse
 * of `encodeOutPointHex`, decoded from the persisted display-order hex
 * key). [transactionBytes] is the consensus-encoded funding transaction
 * (Rust decodes it via `Transaction::consensus_decode`); a row with empty
 * transaction bytes is dropped Kotlin-side before it reaches here.
 * [fundingType] and [status] are the `AssetLockFundingType` /
 * `AssetLockStatus` discriminants — rows whose persisted raw value falls
 * outside `0..255` are dropped Kotlin-side (matching the Swift
 * `UInt8(exactly:)` guard). [proofBytes] is the bincode-encoded
 * `AssetLockProof` and is empty until the lock IS/Chain-locks; the Rust
 * trampoline maps empty → null / 0 (an absent proof). Mirror of the Swift
 * `AssetLockEntryFFI` build in `buildAssetLockRestoreBuffer`.
 */
class TrackedAssetLockRestoreData(
    @JvmField val outPoint: ByteArray,
    @JvmField val transactionBytes: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val fundingType: Byte,
    @JvmField val identityIndex: Int,
    @JvmField val amountDuffs: Long,
    @JvmField val status: Byte,
    @JvmField val proofBytes: ByteArray,
)

/**
 * One unresolved asset-lock funding-tx record — mirror of
 * `UnresolvedAssetLockTxRecordFFI`.
 *
 * Built from an asset-lock row at `statusRaw < 2` joined to its funding
 * `TransactionEntity` (matched by the wire-order txid, the first 32 bytes
 * of the decoded outpoint). [accountIndex] is the persisted BIP44 funding
 * account — the Rust side routes the record into
 * `standard_bip44_accounts[accountIndex]` and silently drops the restore
 * if that account is absent, so a non-zero value is load-bearing.
 * [txBytes] is the consensus-encoded funding tx; [contextRaw] is the
 * `TransactionContext` discriminant (0 Mempool, 1 InstantSend, 2 InBlock,
 * 3 InChainLockedBlock); [blockHash] is 32 wire-order bytes (empty →
 * zero-filled Rust-side). Mirror of the Swift
 * `UnresolvedAssetLockTxRecordFFI` build in
 * `buildUnresolvedAssetLockTxRecordBuffer`.
 */
class UnresolvedAssetLockTxRecordData(
    @JvmField val accountIndex: Int,
    @JvmField val txBytes: ByteArray,
    @JvmField val contextRaw: Int,
    @JvmField val blockHeight: Int,
    @JvmField val blockHash: ByteArray,
    @JvmField val blockTimestamp: Long,
    @JvmField val firstSeen: Long,
)

/**
 * One unconfirmed transaction of the wallet — mirror of
 * `UnconfirmedOutgoingTxRecordFFI`. Rust drops a record whose [txBytes] do
 * not hash to its [txid].
 */
class UnconfirmedOutgoingTxRecordData(
    /** 32 bytes, wire order. */
    @JvmField val txid: ByteArray,
    /** The consensus-encoded transaction. */
    @JvmField val txBytes: ByteArray,
    /** Unix seconds. */
    @JvmField val firstSeen: Long,
)

/**
 * The spender the store links to one coin that an unconfirmed transaction
 * spends — mirror of `UnconfirmedInputCoinFFI`. The values are the row's own;
 * Rust decides what they mean for the transaction.
 */
class UnconfirmedInputCoinData(
    /** 36 bytes: txid (wire order) + vout LE. */
    @JvmField val outpoint: ByteArray,
    /** The transaction linked as the coin's spender, wire order. */
    @JvmField val spendingTxid: ByteArray,
    /** That transaction's stored context, as in [UtxoRestoreData.parentContext]. */
    @JvmField val spenderContext: Int,
    /** That transaction's stored block height; 0 when none. */
    @JvmField val spenderBlockHeight: Int,
)

/**
 * One flat cached platform-address balance row — mirror of
 * `AddressBalanceEntryFFI` (the `#4019` layout with `as_of_height`).
 *
 * [addressType] is the DIP-0018 discriminant (0 = P2PKH, 1 = P2SH); the
 * Rust load path currently rehydrates P2PKH (0) only and skip-warns other
 * types. [addressHash] is the 20-byte platform-address hash. [asOfHeight]
 * is the platform block height [balance] is current as of — the ADDR-09
 * height pin (from the persisted `lastSeenHeight`); it MUST round-trip
 * faithfully (a reset to 0 would re-open the double-count gate the pin
 * closes). A persisted `0` means "unknown provenance" and self-heals by
 * yielding to the first pinned absolute on the next sync.
 */
class PlatformAddressBalanceRestoreData(
    @JvmField val addressType: Byte,
    @JvmField val addressHash: ByteArray,
    @JvmField val balance: Long,
    @JvmField val nonce: Int,
    @JvmField val accountIndex: Int,
    @JvmField val addressIndex: Int,
    @JvmField val asOfHeight: Long,
)

/** One flat account spec — mirror of `AccountSpecFFI`. */
class AccountSpecData(
    @JvmField val typeTag: Byte,
    @JvmField val standardTag: Byte,
    @JvmField val index: Int,
    @JvmField val registrationIndex: Int,
    @JvmField val keyClass: Int,
    @JvmField val userIdentityId: ByteArray,
    @JvmField val friendIdentityId: ByteArray,
    /** bincode `ExtendedPubKey`; empty when unavailable. */
    @JvmField val accountXpubBytes: ByteArray,
)

/**
 * One flat identity-restore row — mirror of `IdentityRestoreEntryFFI`.
 *
 * `status` uses the `IdentityStatus` discriminant encoding
 * (0 Unknown, 1 PendingCreation, 2 Active, 3 FailedCreation, 4 NotFound).
 */
class IdentityRestoreData(
    @JvmField val identityId: ByteArray,
    @JvmField val balance: Long,
    @JvmField val revision: Long,
    @JvmField val identityIndex: Int,
    @JvmField val status: Byte,
    /**
     * Labels of the DPNS names the identity owns. The marketplace sync finds
     * a name that was sold or transferred by its absence from Platform's list,
     * so without them a sale made before the app closed is never recorded.
     * Mirror of the Swift `buildIdentityRestoreBuffer` names block.
     */
    @JvmField val dpnsNames: Array<String>,
    @JvmField val keys: Array<IdentityKeyRestoreData>,
    /**
     * DashPay contact rows (pending + established, with their contactInfo
     * metadata) to rehydrate the Rust contact state at load — without
     * this, contacts only re-derive from chain on the first sync sweep
     * and the owner-private metadata is wiped during the DIP-15
     * deferred-publish window. Mirror of the Swift
     * `buildIdentityRestoreBuffer` contact block.
     */
    @JvmField val contacts: Array<ContactRequestRestoreData>,
    /**
     * 32-byte ids of ignored senders (per-sender mute, local-only) to
     * rehydrate the Rust `ignored_senders` set at load — without this a
     * previously-ignored sender's still-on-platform immutable
     * `contactRequest` documents re-ingest on the next sweep and the
     * sender resurfaces after every relaunch.
     */
    @JvmField val ignoredSenders: Array<ByteArray>,
    /**
     * DashPay payment-history rows to rehydrate the Rust
     * `dashpay_payments` map at load — without this *Sent* entries (and
     * their user-entered memos) vanish on every relaunch; the reconcile
     * sweep can only re-derive *Received* entries from UTXOs.
     */
    @JvmField val payments: Array<PaymentRestoreData>,
    /**
     * Cached contact-profile rows (present profiles only — tombstones
     * delete the Room row at persist time) to rehydrate the Rust
     * `contact_profiles` map at load, so the contacts UI shows names and
     * avatars before the first profile sweep.
     */
    @JvmField val contactProfiles: Array<ContactProfileRestoreData>,
) {
    // A body property, not a constructor parameter, for the same reason as
    // [WalletRestoreData]'s backfill fields: the class keeps the JVM
    // constructor it had before the profile was handed back.

    /**
     * The DashPay profile this identity publishes itself, so that the wallet
     * knows it before the first DashPay sync, and offline. Null when none is
     * stored, which does not say that none exists: it may never have been
     * read. The row is one of [contactProfiles] with the identity's own id;
     * its check time is not read.
     */
    @JvmField var dashpayProfile: ContactProfileRestoreData? = null
}

/**
 * One flat DashPay payment-history restore row — mirror of
 * `PaymentRestoreEntryFFI`. `directionRaw`: 0 Sent, 1 Received;
 * `statusRaw`: 0 Pending, 1 Confirmed, 2 Failed. [memo] null mirrors the
 * source `Option` being `None`.
 */
class PaymentRestoreData(
    @JvmField val txid: String,
    @JvmField val counterpartyId: ByteArray,
    @JvmField val amountDuffs: Long,
    @JvmField val directionRaw: Byte,
    @JvmField val statusRaw: Byte,
    @JvmField val memo: String?,
)

/**
 * One flat cached contact-profile restore row — mirror of
 * `ContactProfileRestoreEntryFFI`. [avatarHash] / [avatarFingerprint]
 * are null when absent (the trampoline derives the FFI `_present` flags
 * from nullability + length: 32 / 8 bytes respectively). The payment
 * addresses follow the same rule: 21 bytes for [corePaymentAddress], 43 for
 * [shieldedAddress], and [platformPaymentAddress] at its own length (21 for
 * a P2PKH or P2SH address, 33 for a post-quantum one; longer bytes are
 * handed over as no address). The wallet decides at restore whether the
 * bytes are an address.
 */
class ContactProfileRestoreData(
    @JvmField val contactId: ByteArray,
    @JvmField val displayName: String?,
    @JvmField val bio: String?,
    @JvmField val avatarUrl: String?,
    @JvmField val avatarHash: ByteArray?,
    @JvmField val avatarFingerprint: ByteArray?,
    @JvmField val publicMessage: String?,
    @JvmField val checkedAtMs: Long,
    @JvmField val corePaymentAddress: ByteArray? = null,
    @JvmField val platformPaymentAddress: ByteArray? = null,
    @JvmField val shieldedAddress: ByteArray? = null,
)

/**
 * One flat DashPay contact-request restore row — mirror of the
 * `ContactRequestFFI` rows carried on `IdentityRestoreEntryFFI.contacts`
 * (and of [NativePersistenceBridge.onPersistContactUpsert]'s parameter
 * list, whose Room rows feed this back).
 *
 * [encryptedAccountLabel] / [autoAcceptProof] use null for absent (the
 * trampoline maps null/empty back to `(null, 0)`); the metadata strings
 * use null for unset; [acceptedAccounts] is empty when absent.
 */
class ContactRequestRestoreData(
    @JvmField val ownerIdentityId: ByteArray,
    @JvmField val contactIdentityId: ByteArray,
    @JvmField val isOutgoing: Boolean,
    @JvmField val senderKeyIndex: Int,
    @JvmField val recipientKeyIndex: Int,
    @JvmField val accountReference: Int,
    @JvmField val encryptedPublicKey: ByteArray,
    @JvmField val encryptedAccountLabel: ByteArray?,
    @JvmField val autoAcceptProof: ByteArray?,
    @JvmField val coreHeightCreatedAt: Int,
    @JvmField val createdAtMillis: Long,
    @JvmField val paymentChannelBroken: Boolean,
    @JvmField val alias: String?,
    @JvmField val note: String?,
    @JvmField val isHidden: Boolean,
    @JvmField val contactAccountLabel: String?,
    @JvmField val acceptedAccounts: IntArray,
) {
    // Body properties, not constructor parameters, for the same reason as
    // [WalletRestoreData]'s backfill fields: the class keeps the JVM
    // constructor it had before the marker existed.

    /**
     * `EstablishedContact::external_account_reference` as a `(present,
     * value)` pair, exactly as [NativePersistenceBridge.onPersistContactUpsert]
     * delivered it. `false` restores `None`, which makes native rebuild the
     * outbound account once on the next sweep.
     */
    @JvmField var hasExternalAccountReference: Boolean = false

    @JvmField var externalAccountReference: Int = 0
}

/**
 * One flat identity-public-key row — mirror of `IdentityKeyRestoreFFI`.
 *
 * `keyType` / `purpose` / `securityLevel` are DPP `repr(u8)` discriminants
 * (out-of-range = 255 sentinel → Rust drops the row rather than coercing to
 * MASTER/AUTHENTICATION, matching the Swift loader's `UInt8.max` fallback).
 * `contractBoundsKind`: 0 none, 1 SingleContract, 2 SingleContractDocumentType,
 * 3 ContractGroup;
 * `contractBoundsId` is 32 bytes (or empty for kind 0): the contract id, or
 * the contract group id for kind 3;
 * `contractBoundsDocumentType` is non-null only for kind 2.
 * `totalBudget` / `expiresAt` are the key's usage limits (protocol version 14),
 * meaningful only when the matching `*IsSome` flag is set; a limited key must
 * restore as limited, or it would come back unlimited on cold restart.
 * `disabledAt` follows the same rule: without it a key disabled on Platform
 * would come back active, and the wallet would sign with it.
 */
class IdentityKeyRestoreData(
    @JvmField val keyId: Int,
    @JvmField val keyType: Byte,
    @JvmField val purpose: Byte,
    @JvmField val securityLevel: Byte,
    @JvmField val readOnly: Boolean,
    @JvmField val data: ByteArray,
    @JvmField val contractBoundsKind: Byte,
    @JvmField val contractBoundsId: ByteArray,
    @JvmField val contractBoundsDocumentType: String?,
    @JvmField val totalBudgetIsSome: Boolean = false,
    @JvmField val totalBudget: Long = 0L,
    @JvmField val expiresAtIsSome: Boolean = false,
    @JvmField val expiresAt: Long = 0L,
) {
    // Body properties, not constructor parameters, for the same reason as
    // [WalletRestoreData]'s backfill fields: the class keeps the JVM
    // constructor it had before them.

    /** Whether the key is disabled; [disabledAt] counts only then, 0 included. */
    @JvmField var disabledAtIsSome: Boolean = false

    /** The block time in milliseconds at which the key was disabled, as the stored bit pattern. */
    @JvmField var disabledAt: Long = 0L
}

/** Mirror of `ShieldedNoteRestoreFFI`. */
class ShieldedNoteData(
    @JvmField val walletId: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val position: Long,
    @JvmField val cmx: ByteArray,
    @JvmField val nullifier: ByteArray,
    @JvmField val blockHeight: Long,
    @JvmField val isSpent: Byte,
    @JvmField val value: Long,
    @JvmField val noteData: ByteArray,
)

/** Mirror of `ShieldedOutgoingNoteRestoreFFI`. */
class ShieldedOutgoingNoteData(
    @JvmField val walletId: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val cmx: ByteArray,
    @JvmField val recipient: ByteArray,
    @JvmField val value: Long,
    @JvmField val blockHeight: Long,
    @JvmField val memo: ByteArray,
)

/** Mirror of `ShieldedSubwalletSyncStateFFI`. */
class ShieldedSyncStateData(
    @JvmField val walletId: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val lastSyncedIndex: Long,
)

/** Mirror of fixed-size `ShieldedViewingKeyRestoreFFI`. */
class ShieldedViewingKeyData(
    @JvmField val walletId: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val fvkBytes: ByteArray,
)

/** Mirror of `ShieldedActivityRestoreFFI`. */
class ShieldedActivityData(
    @JvmField val walletId: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val entryId: ByteArray,
    @JvmField val kindTag: Byte,
    @JvmField val direction: Byte,
    @JvmField val status: Byte,
    @JvmField val amount: Long,
    @JvmField val fee: Long,
    @JvmField val hasFee: Boolean,
    @JvmField val blockHeight: Long,
    @JvmField val hasBlockHeight: Boolean,
    @JvmField val createdAtMs: Long,
    @JvmField val identityId: ByteArray,
    @JvmField val hasIdentityId: Boolean,
    @JvmField val counterparty: ByteArray,
    @JvmField val memo: ByteArray,
    @JvmField val noteCmxs: ByteArray,
    @JvmField val spentNullifiers: ByteArray,
)

/**
 * Mirror of the `on_get_core_tx_record_fn` output triad. `contextKind`
 * uses the `TransactionContext` discriminants (0 Mempool, 1 InstantSend,
 * 2 InBlock, 3 InChainLockedBlock); block fields are meaningful only for
 * kinds 2 and 3.
 */
class CoreTxRecordData(
    @JvmField val contextKind: Byte,
    @JvmField val blockHeight: Int,
    @JvmField val blockHash: ByteArray,
    @JvmField val blockTimestamp: Int,
    /** Raw transaction bytes, or empty if the row exists without them. */
    @JvmField val txBytes: ByteArray,
)

/**
 * Mirror of `TrackedMasternodeFFI`: one tracked masternode handed back by
 * [NativePersistenceBridge.onLoadTrackedMasternodes].
 */
class TrackedMasternodeData(
    /** proTxHash, 32 bytes in wire order. */
    @JvmField val proTxHash: ByteArray,
    /** The user's label, or null. */
    @JvmField val label: String?,
    /** Unix seconds when it was tracked, a `u64` bit pattern. */
    @JvmField val addedAt: Long,
    /** Rust's snapshot document, as it was stored. */
    @JvmField val snapshotJson: String,
)

/**
 * What [NativePersistenceBridge.onLoadChainForkRows] hands Rust: one entry per
 * transaction in each column. Read by field name in `chain_fork.rs`.
 *
 * "Replaced" is every transaction the wallet has a part in above the fork.
 * "Spender" is every stored transaction when the wallet has coins back, and
 * none when it has none: which of them still spend one is for Rust to say.
 */
class ChainForkRowsData(
    /** 32 bytes each. */
    @JvmField val replacedTxids: ByteArray,
    /** One byte each, [FLAG_INSTANT_LOCK] and [FLAG_LOCKED_ASSET_LOCK]. */
    @JvmField val replacedFlags: ByteArray,
    /** 32 bytes each. */
    @JvmField val spenderTxids: ByteArray,
    /** One byte each, with [FLAG_WALLET_HAS_PART] too. */
    @JvmField val spenderFlags: ByteArray,
    /** The raw context on each row. */
    @JvmField val spenderContexts: IntArray,
    /** The height on each row, 0 outside a block. */
    @JvmField val spenderHeights: IntArray,
    /** How many of [spenderCoins] each has. */
    @JvmField val spenderCoinCounts: IntArray,
    /** The restored coins the store links to each, 36 bytes a coin. */
    @JvmField val spenderCoins: ByteArray,
    /** How many of [spenderTxBytes] each has. */
    @JvmField val spenderTxLengths: IntArray,
    /** The stored bodies, one after the other. */
    @JvmField val spenderTxBytes: ByteArray,
) {
    companion object {
        /** The store holds an InstantSend lock of it, or a mark of one. */
        const val FLAG_INSTANT_LOCK: Int = 1

        /** It funds a stored asset lock that is InstantSend-locked or later. */
        const val FLAG_LOCKED_ASSET_LOCK: Int = 2

        /** The forking wallet has a part in it. */
        const val FLAG_WALLET_HAS_PART: Int = 4
    }
}
