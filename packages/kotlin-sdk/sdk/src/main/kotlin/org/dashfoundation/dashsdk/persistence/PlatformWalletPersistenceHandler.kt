package org.dashfoundation.dashsdk.persistence

import android.util.Log
import androidx.annotation.VisibleForTesting
import androidx.room.withTransaction
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.ExecutorCoroutineDispatcher
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.ChainForkRowsData
import org.dashfoundation.dashsdk.ffi.AccountSpecData
import org.dashfoundation.dashsdk.ffi.ContactProfileRestoreData
import org.dashfoundation.dashsdk.ffi.ContactRequestRestoreData
import org.dashfoundation.dashsdk.ffi.CoreAddressPoolRestoreData
import org.dashfoundation.dashsdk.ffi.CoreAddressRestoreData
import org.dashfoundation.dashsdk.ffi.CoreTxRecordData
import org.dashfoundation.dashsdk.ffi.IdentityKeyRestoreData
import org.dashfoundation.dashsdk.ffi.IdentityRestoreData
import org.dashfoundation.dashsdk.ffi.PaymentRestoreData
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.ffi.PlatformAddressBalanceRestoreData
import org.dashfoundation.dashsdk.ffi.ProviderSpecialTxRestoreData
import org.dashfoundation.dashsdk.ffi.ShieldedActivityData
import org.dashfoundation.dashsdk.ffi.ShieldedNoteData
import org.dashfoundation.dashsdk.ffi.UtxoRestoreData
import org.dashfoundation.dashsdk.ffi.ShieldedOutgoingNoteData
import org.dashfoundation.dashsdk.ffi.ShieldedSyncStateData
import org.dashfoundation.dashsdk.ffi.ShieldedViewingKeyData
import org.dashfoundation.dashsdk.ffi.TrackedAssetLockRestoreData
import org.dashfoundation.dashsdk.ffi.TrackedMasternodeData
import org.dashfoundation.dashsdk.ffi.UnconfirmedInputCoinData
import org.dashfoundation.dashsdk.ffi.UnconfirmedOutgoingTxRecordData
import org.dashfoundation.dashsdk.ffi.UnresolvedAssetLockTxRecordData
import org.dashfoundation.dashsdk.ffi.WalletRestoreData
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactProfileEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayProfileEntity
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.security.IdentityKeyPrivateKeyDeriver
import org.dashfoundation.dashsdk.security.IdentityKeyStoredEntryRefusedException
import org.dashfoundation.dashsdk.security.PendingIdentityKeyDelete
import org.dashfoundation.dashsdk.persistence.entities.InvitationEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressesSyncStateEntity
import org.dashfoundation.dashsdk.persistence.entities.PrivateContactRequestsPositionEntity
import org.dashfoundation.dashsdk.persistence.entities.PrivateShieldedAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedNoteEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedOutgoingNoteEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedSyncStateEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedViewingKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TrackedMasternodeEntity
import org.dashfoundation.dashsdk.persistence.UInt64Value
import org.dashfoundation.dashsdk.persistence.entities.PendingInputEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountInvolvementEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountingEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import java.util.concurrent.Executors

/**
 * Android port of
 * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletPersistenceHandler.swift`.
 *
 * Receives the platform-wallet-ffi persistence callbacks (via the JNI
 * trampolines in `rs-unified-sdk-jni/src/persistence.rs`) and writes them
 * into Room. **The handler only persists and loads — zero orchestration
 * decisions live here** (see `packages/kotlin-sdk/CLAUDE.md`).
 *
 * ## Threading (mirrors the Swift serial queue)
 *
 * The Swift handler confines its `ModelContext` to one serial dispatch
 * queue and runs every callback body synchronously — Rust needs the
 * return value before it yields back on the Tokio worker thread. We do
 * the same: a single-thread [dispatcher] serializes all callback work and
 * each callback body runs under [runBlocking] on it, so Room's suspend
 * DAOs complete before the trampoline returns to Rust.
 *
 * ## Changeset bracketing (mirrors `beginChangeset` / `endChangeset`)
 *
 * Swift's `ModelContext` batches every per-kind write into its pending
 * buffer between `beginChangeset` and `endChangeset`, then does exactly
 * one `save()` (success) or `rollback()` (failure). Room has no
 * long-lived pending buffer across suspend calls, so we replicate the
 * batching explicitly: while a round is open we append each write to a
 * per-`walletId` [ChangesetBuffer]; [onChangesetEnd] with `success=true`
 * replays the whole buffer inside a single [withTransaction] (one atomic
 * commit per Rust `store()` round), and `success=false` discards it.
 *
 * Callbacks that can fire **outside** a round (metadata, account
 * registrations, address pools, shielded persist — matching the Swift
 * `if !inChangeset { save() }` writers) commit immediately in their own
 * transaction when no round is open.
 *
 * ## Load failure policy (mirrors the Swift `errored` return)
 *
 * A failed load FAILS the native load: the Room exception crosses into
 * the trampoline, which returns a non-zero FFI code that reaches the host
 * as [DashSdkError.PlatformWallet.PersisterLoadFatal]. Degrading to an
 * empty result would report a successful restore of nothing, which Rust
 * reads as a fresh device — a store fault would masquerade as data loss.
 *
 * @param database the Room database to persist into.
 * @param dispatcher single-thread dispatcher confining all callback work;
 *   `null` (the production default) creates a dedicated owned executor
 *   that [close] shuts down. Tests inject their own dispatcher, which the
 *   handler never closes.
 * @param privateKeyDeriver derives + persists the private half of
 *   an identity key when the persist callback carries a derivation
 *   breadcrumb. `null` (the default) keeps every key watch-only — the
 *   pre-item-1 behavior — so unit tests and watch-only wallets need no
 *   native/Keystore backing. The manager injects a real implementation
 *   (see [IdentityKeyPrivateKeyDeriver]); tests inject a fake.
 */
class PlatformWalletPersistenceHandler internal constructor(
    private val database: DashDatabase,
    dispatcher: CoroutineDispatcher? = null,
    private val privateKeyDeriver: PrivateKeyDeriver? = null,
    /**
     * Network the owning manager is locked to. Load callbacks that hydrate
     * the Rust manager MUST scope to it (← Swift
     * `PlatformWalletPersistenceHandler.loadWalletList()`'s `self.network`
     * filter) — the Rust loader inserts every returned row unconditionally,
     * so an unscoped list either registers foreign-network wallets or
     * aborts the transactional load on the first cross-network row.
     * Null = unscoped (unit tests exercising raw persistence only).
     */
    private val network: org.dashfoundation.dashsdk.Network? = null,
    /**
     * Where the sweep pass gets a stored loser's input outpoints (the
     * outpoint-keyed hold, see `applySweptTransactions`). The production
     * default decodes the stored consensus bytes through platform-wallet-ffi's
     * `platform_wallet_transaction_decode`; tests inject a fake keyed by txid, since the
     * native library is not loadable under Robolectric.
     */
    private val storedTransactionInputs: StoredTransactionInputs =
        NativeStoredTransactionInputs(network),
    /**
     * Durably records the key aliases of an identity whose rows a persisted
     * identity removal deletes, before the round commits, so their stored
     * private keys are deleted once nothing needs them (see
     * `org.dashfoundation.dashsdk.wallet.settlePendingIdentityKeyDeletes`).
     * The manager wires `WalletStorage`; null (tests) records nothing.
     */
    private val recordRemovedIdentityKeys:
        (suspend (identityId: ByteArray, List<PendingIdentityKeyDelete>) -> Unit)? = null,
    /**
     * Settles pending identity-key deletes, leaving alone the aliases passed
     * in (still staged by another open round). Called when a round that
     * staged identity-key rows ends, committed or rolled back, so a delete a
     * settle deferred while that round was open is retried then rather than
     * at the next removal. The manager wires
     * `org.dashfoundation.dashsdk.wallet.settlePendingIdentityKeyDeletes`;
     * null (tests) retries nothing. A failure is logged and left for a later
     * settle; it never fails the round.
     */
    private val settlePendingKeyDeletesAfterRound: (suspend (inFlight: Set<String>) -> Unit)? = null,
    /**
     * Where a token balance callback gets the canonical token id of a saved
     * token, to link the balance row to its `tokens` row (keyed by
     * `contractId || position`, while the callback carries the canonical
     * id). The production default calls the native `calculateTokenId`;
     * tests inject a fake, since the native library is not loadable under
     * Robolectric.
     */
    private val canonicalTokenIds: CanonicalTokenIds = NativeCanonicalTokenIds,
    /**
     * Whether this store keeps the wallets' own post-quantum (P2PQKH)
     * Platform addresses, declaring [CAPABILITY_PLATFORM_P2PQKH_ADDRESSES].
     * Off by default, as Swift's `storesP2pqkhAddresses`: declaring it is
     * what makes a wallet hold such addresses at all.
     */
    private val storesP2pqkhAddresses: Boolean = false,
    /** Rust's rules about rows that wallets share, and about chain forks. JVM tests hand in their own. */
    private val storeRules: StoreRules,
) : NativePersistenceBridge(), AutoCloseable {

    /** The handler with Rust's own rules. The parameters are those of the primary constructor. */
    constructor(
        database: DashDatabase,
        dispatcher: CoroutineDispatcher? = null,
        privateKeyDeriver: PrivateKeyDeriver? = null,
        network: org.dashfoundation.dashsdk.Network? = null,
        storedTransactionInputs: StoredTransactionInputs = NativeStoredTransactionInputs(network),
        recordRemovedIdentityKeys: (suspend (identityId: ByteArray, List<PendingIdentityKeyDelete>) -> Unit)? = null,
        settlePendingKeyDeletesAfterRound: (suspend (inFlight: Set<String>) -> Unit)? = null,
        canonicalTokenIds: CanonicalTokenIds = NativeCanonicalTokenIds,
        storesP2pqkhAddresses: Boolean = false,
    ) : this(
        database, dispatcher, privateKeyDeriver, network, storedTransactionInputs, recordRemovedIdentityKeys,
        settlePendingKeyDeletesAfterRound, canonicalTokenIds, storesP2pqkhAddresses, NativeStoreRules,
    )

    override fun persistenceCapabilitiesVersion(): Int = PERSISTENCE_CAPABILITIES_VERSION

    override fun persistenceCapabilitiesBits(): Long =
        CAPABILITY_ATOMIC_CHANGESETS or
            CAPABILITY_INVITATIONS or
            CAPABILITY_ASSET_LOCK_FUNDING_INDICES or
            CAPABILITY_SHIELDED_VIEWING_KEYS or
            CAPABILITY_PROVIDER_TRANSACTIONS or
            CAPABILITY_UNSIGNED_TOKEN_STORAGE or
            CAPABILITY_WALLET_RESTORE or
            CAPABILITY_DPNS_NAME_STATES or
            CAPABILITY_TRACKED_ASSET_LOCKS or
            CAPABILITY_TRACKED_MASTERNODES or
            CAPABILITY_CORE_SWEEP_REMOVAL or
            NativePersistenceBridge.CAPABILITY_DASHPAY_PAYMENTS or
            CAPABILITY_ASSET_LOCK_OPERATION_IDS or
            CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS or
            CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE or
            CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS or
            CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS or
            (if (storesP2pqkhAddresses) CAPABILITY_PLATFORM_P2PQKH_ADDRESSES else 0L)

    /**
     * The single-thread executor created when no [dispatcher] is injected.
     * Owned by this handler and released by [close] — its "dash-persistence"
     * thread is non-daemon, so a manager retired on network switch would
     * otherwise leak one live OS thread per switch, unbounded.
     */
    private val ownedDispatcher: ExecutorCoroutineDispatcher? =
        if (dispatcher == null) {
            Executors.newSingleThreadExecutor { r -> Thread(r, "dash-persistence") }
                .asCoroutineDispatcher()
        } else {
            null
        }

    /** What a shared transaction row means to one wallet, and how a fork takes its part out. */
    private val sharedRows = SharedTransactionRows(storeRules) { db, txid -> spendByFinalizedAssetLock(db, txid) }

    /** All callback work is confined to this single-thread dispatcher. */
    private val dispatcher: CoroutineDispatcher = dispatcher ?: ownedDispatcher!!

    /**
     * Shut down the owned executor (no-op for an injected dispatcher).
     * The manager invokes this after `nativeDestroy`'s bounded shutdown
     * has quiesced the callback-firing tasks. A native worker that
     * straggled past that shutdown holds its own strong reference to the
     * bridge (Rust owns the callback context and frees it when the worker
     * exits), so a late callback is memory-safe; if it dispatches onto
     * the already-closed executor it is rejected and dropped, which is
     * fine — every persistence hook is reconciliation-based and re-runs
     * on the next launch.
     */
    override fun close() {
        ownedDispatcher?.close()
    }

    /**
     * One in-flight store() round. Holds the ordered list of Room
     * mutations staged by the per-kind callbacks, replayed atomically on
     * [onChangesetEnd].
     */
    private class ChangesetBuffer {
        val ops: MutableList<suspend (DashDatabase) -> Unit> = mutableListOf()

        /**
         * Outpoint hexes of the asset locks this round upserted. An identity
         * recipient for any other lock arrives alone, in an assignment round
         * (see [onPersistAssetLockIdentityRecipient]); Platform-address
         * recipients never do.
         */
        val upsertedAssetLocks: MutableSet<String> = mutableSetOf()

        /**
         * The identity recipient each of [upsertedAssetLocks] carries in this
         * round, by outpoint hex. Recorded when the recipient callback runs,
         * so the row's upsert, which runs at the round's end, checks it
         * against the row as stored before the round, as the SQLite store
         * does.
         */
        val incomingIdentityRecipients: MutableMap<String, ByteArray> = mutableMapOf()

        /** [incomingIdentityRecipients]' counterpart for the Platform-address recipients. */
        val incomingPlatformAddressRecipients: MutableMap<String, ByteArray> = mutableMapOf()

        /**
         * [pendingIdentityKeys] map deltas staged by
         * [onPersistIdentityKeyUpsert] during this round. The matching
         * `PublicKeyEntity` row is only BUFFERED until [onChangesetEnd], so
         * the pending-state change it describes is not true until that row
         * commits: publishing a record early would flag a key whose
         * watch-only row may be discarded by rollback, and publishing a
         * clear early would drop the repair signal for an old watch-only
         * row whose successful re-derive then rolls back (alias cleanup
         * deletes the newly stored scalar). Applied in order, in ONE atomic
         * [MutableStateFlow.update], only after the Room transaction
         * commits; discarded with the buffer on rollback/abort so an
         * aborted round leaves the pre-round map untouched
         * (dashpay/platform#4060, finding de3cf44a71fc).
         */
        val pendingKeyDeltas: MutableList<PendingKeyDelta> = mutableListOf()

        /**
         * The round's effective repair state per identity key, kept as each
         * delta in [pendingKeyDeltas] is staged, so an upsert asks whether
         * its key is pending as the round leaves it in O(1), without
         * replaying the round's deltas or copying the published map. Dies
         * with the buffer, like the deltas.
         */
        val stagedRepair: StagedRepairState = StagedRepairState()

        /**
         * The round's sweep batches, in emission order. Buffered rather
         * than staged as ops so [onChangesetEnd] can apply them as one
         * pass after every account slice — the co-swept predicate must see
         * the union of every batch's txids — and before the collector.
         */
        val sweepBatches: MutableList<SweepBatch> = mutableListOf()

        /**
         * Set when the round advanced the synced height (header slot) or
         * the chainlock height (chainlock-height slot): the tombstone
         * collection boundary may have moved, so [onChangesetEnd] runs
         * [collectFinalizedSweptTombstones] once, last.
         */
        var finalityAdvanced: Boolean = false

        /**
         * Hex of every identity-key alias this round upserts. Its row is only
         * buffered until [onChangesetEnd], so a pending identity-key delete
         * for it must not be settled meanwhile ([aliasesStagedInOpenRounds]).
         */
        val stagedKeyAliases: MutableSet<String> = mutableSetOf()

        /**
         * The engine's credit verdicts for this round (dashpay/platform#4638)
         * — every `Received` / `Change` output the round's records carry that
         * the engine did NOT credit to the owning account — keyed by the hex
         * of the 36-byte outpoint, valued by the `UTXO_CREDIT_VERDICT_*`
         * code. Delivered by [onWalletChangesetUtxoVerdicts] BEFORE the
         * changeset callback, so [onWalletChangesetUtxoAdded] can hand each
         * row its verdict as it stages it: a row for a coin the engine never
         * held would otherwise be written unspent, restored into the engine
         * at the next launch, and show as a phantom balance
         * (rust-dashcore#992). An outpoint absent here is credited — the
         * ordinary case. Dies with the buffer, so a rolled-back or abandoned
         * round leaves nothing behind.
         */
        val utxoCreditVerdicts: HashMap<String, Byte> = HashMap()

        /** How [upsertUtxoRow] applied [utxoCreditVerdicts] — logged once, as
         *  counts, by [onChangesetEnd]. */
        val utxoCreditTally = UtxoCreditVerdictTally()
    }

    /**
     * Per-round tally of how [upsertUtxoRow] applied the engine's credit
     * verdicts. Logged as counts only: the outpoints themselves are wallet
     * history and never leave the store.
     */
    internal class UtxoCreditVerdictTally {
        /** Rows written spent on an observed-spent verdict. */
        var observedSpent = 0

        /** Rows written spent on a doomed verdict. */
        var doomed = 0

        /** Rows that were already spent when their verdict arrived. */
        var alreadySpent = 0

        /** Context-free verdicts, which only vetoed the recovery clear. */
        var uncredited = 0

        val total: Int get() = observedSpent + doomed + alreadySpent + uncredited
    }

    /**
     * Identity-key aliases an open round has staged a row for but not yet
     * committed. Settling a pending identity-key delete leaves these alone:
     * their wallet's claim and stored key belong to a row about to commit
     * (or to a round about to roll back). The caller holds
     * [callbackExclusion] (via [withCallbackExclusion]), which guards
     * [buffers].
     */
    internal fun aliasesStagedInOpenRounds(): Set<String> =
        buffers.values.flatMapTo(mutableSetOf()) { it.stagedKeyAliases }

    /** Open rounds keyed by walletId hex (a round is per-walletId). */
    private val buffers = HashMap<String, ChangesetBuffer>()

    /**
     * `privkey.*` alias hexes NEWLY CREATED by
     * [PrivateKeyDeriver.deriveAndStore] during the currently-OPEN round,
     * per walletId hex. Only aliases [DerivedKeyStoreResult.wasNewlyCreated]
     * marks true are recorded — re-derives that overwrite an already-valid
     * scalar (add-key flows that store before Rust persistence begins,
     * a load or discovery re-emitting breadcrumbs on existing keys) must never
     * become rollback-deletion candidates.
     *
     * The alias write happens immediately (the identifier must be baked
     * into the staged row) while the row itself is buffered until
     * [onChangesetEnd] — so between those points the alias exists with no
     * committed row to discover it by. This map is the fence over that
     * gap:
     *  - a FAILED round deletes the aliases it created (their rows never
     *    commit — without this they'd be stranded ciphertext forever);
     *  - the wallet-deletion sweep unions [pendingAliasesFor] into its
     *    Room enumeration so a mid-round wipe still reaches them;
     *  - a SUCCESSFUL round just drops the record (the committed rows
     *    make the aliases discoverable the normal way).
     * All access happens under [callbackExclusion].
     */
    private val pendingRoundAliases = HashMap<String, MutableSet<String>>()

    /**
     * Round-created aliases whose rollback deletion FAILED, per walletId
     * hex. Cleanup state is never dropped until an atomic deletion
     * succeeds: entries are retried at the next [onChangesetBegin] and
     * remain discoverable by the wallet-deletion sweep via
     * [pendingAliasesFor]. All access under [callbackExclusion].
     */
    private val orphanedAliases = HashMap<String, MutableSet<String>>()

    /**
     * Aliases created during the wallet's open round plus any orphans
     * whose earlier cleanup failed (empty when neither exists). Caller
     * must hold [callbackExclusion] (the wallet-deletion sweep does, via
     * [withCallbackExclusion]).
     */
    internal fun pendingAliasesFor(walletId: ByteArray): Set<String> {
        val key = walletId.toHex()
        return (pendingRoundAliases[key].orEmpty() + orphanedAliases[key].orEmpty()).toSet()
    }

    /**
     * Delete round-created aliases whose rows never committed, returning
     * the hexes that could NOT be deleted (never silently dropped).
     * Aliases that a row committed by ANOTHER round now references (same
     * pubkey persisted concurrently — its identifier points at the same
     * `privkey.*` entry) are RETAINED and leave tracking: they are
     * legitimately discoverable through that committed row, and deleting
     * them would break its signing. Aliases a SIBLING wallet's durable
     * owner index claims (via [WalletStorage.storeVerifiedPrivateKey] or
     * [WalletStorage.checkStoredPrivateKey], no committed
     * row needed) are retained for the same reason, checked ATOMICALLY
     * with the delete by [PrivateKeyDeriver.deleteUnownedStored] — mirrors
     * the cross-wallet check `PlatformWalletManager.removeWallet` runs
     * (there, in the SAME lock hold as its own alias delete; a plain
     * check-then-delete pair here would leave a window for a sibling's
     * [WalletStorage.storeVerifiedPrivateKey] to adopt an alias between them and
     * lose it to this delete anyway). Caller must hold [callbackExclusion].
     */
    private fun scrubAliases(hexes: Set<String>, walletId: ByteArray): MutableSet<String> {
        if (hexes.isEmpty()) return mutableSetOf()
        val toDelete = hexes.filterTo(mutableSetOf()) { hex ->
            runBlockingResult {
                database.publicKeyDao().getByPublicKeyData(hex.hexToByteArray())
                    .none { it.privateKeyKeychainIdentifier != null }
            }
        }
        if (toDelete.isEmpty()) return mutableSetOf()
        return try {
            privateKeyDeriver?.deleteUnownedStored(toDelete, walletId)
            mutableSetOf()
        } catch (t: Throwable) {
            Log.w(
                TAG,
                "failed to delete ${toDelete.size} rolled-back alias(es); retained for retry",
                t,
            )
            toDelete
        }
    }

    /** Scrub the wallet's round-created aliases; keep failures as orphans. */
    private fun scrubPendingAliases(walletIdHex: String) {
        val pending = pendingRoundAliases.remove(walletIdHex) ?: return
        val remaining = scrubAliases(pending, walletIdHex.hexToByteArray())
        if (remaining.isNotEmpty()) {
            orphanedAliases.getOrPut(walletIdHex) { mutableSetOf() }.addAll(remaining)
        }
    }

    /** Retry any earlier failed cleanup for this wallet. */
    private fun retryOrphanedAliases(walletIdHex: String) {
        val orphans = orphanedAliases.remove(walletIdHex) ?: return
        val remaining = scrubAliases(orphans, walletIdHex.hexToByteArray())
        if (remaining.isNotEmpty()) {
            orphanedAliases[walletIdHex] = remaining
        }
    }

    /**
     * Serializes every persistence callback against compound external
     * sequences (wallet deletion's snapshot → secret delete → cascade).
     * Each [guarded]/[loadOrThrow] callback acquires it AT ENTRY on the
     * JNI caller thread — before any hop onto [dispatcher] — so a parked
     * callback never holds the persistence thread, and an exclusion
     * holder may safely run dispatcher-confined work. Callbacks fire
     * while Rust holds the wallet-manager write lock, so an exclusion
     * holder must NEVER call into native code (ABBA deadlock), except for
     * pure functions that take no wallet lock ([StoreRules]); it must
     * also never re-enter a public locking entry point (non-reentrant).
     */
    private val callbackExclusion = Mutex()

    /**
     * Run [block] with persistence callbacks excluded: no callback (and
     * so no [PrivateKeyDeriver] alias write and no changeset commit) can
     * interleave with it. See [callbackExclusion] for the rules the block
     * must obey (no native calls, no re-entrant locking).
     */
    suspend fun <T> withCallbackExclusion(block: suspend () -> T): T =
        callbackExclusion.withLock { block() }

    /**
     * One identity key, as its repair record names it: the wallet the key
     * belongs to, the identity holding it, its key id on that identity, and
     * its key type. The key of [pendingIdentityKeys], of every repair change a
     * round stages, and of the restart reconstruction, which builds one record
     * per `public_keys` row; the durable part of the record rides that row
     * ([PublicKeyEntity.privateKeyLeftUnchecked],
     * [PublicKeyEntity.privateKeyRefused]).
     *
     * Not the public key data: keys of different types can hold the same data
     * (an `ECDSA_HASH160` key and an `EDDSA_25519_HASH160` key with the same
     * 20 bytes), on different identities too, and share one stored copy. Each
     * of them has its own record, so a verdict on one never reads or moves
     * another's.
     */
    data class IdentityKeyRef(
        /** Hex of the wallet the key belongs to. */
        val walletIdHex: String,
        /** Base58 of the owning identity id. */
        val identityIdBase58: String,
        /** On-identity key id. */
        val keyId: Int,
        /** DPP `KeyType` discriminant of the key. */
        val keyType: Int,
    )

    /**
     * An identity key whose private-half derivation/storage failed — the
     * key was persisted **watch-only** and cannot sign until re-derived
     * (e.g. via `PlatformWalletManager.repairIdentityKey`).
     */
    data class PendingIdentityKey(
        /** Hex of the wallet the key belongs to. */
        val walletIdHex: String,
        /** Base58 of the owning identity id. */
        val identityIdBase58: String,
        /** On-identity key id. */
        val keyId: Int,
        /** DPP `KeyType` discriminant of the key. */
        val keyType: Int,
        /**
         * Lowercase hex of the key's public key data (the storage key of its
         * stored copy, which other keys with the same data share).
         */
        val publicKeyHex: String,
        /** Derivation breadcrumb: identity index. */
        val identityIndex: Int,
        /** Derivation breadcrumb: key index. */
        val keyIndex: Int,
        /** Human-readable failure reason (exception message or contract miss). */
        val reason: String,
        /** Epoch millis of the (latest) failure. */
        val failedAtMs: Long,
    ) {
        /**
         * Where the verdict this entry stands for falls in the handler's
         * staging order ([pendingKeyRecordSequence]): for a failure a round
         * staged, its place when staged, whenever the round later publishes
         * it; for a refusal at signing, its place before its copy was
         * checked; for an entry rebuilt from a row (the restart
         * reconstruction), the place of the last durable verdict this process
         * recorded on that row, or 0. A verified clear of the key drops only
         * entries up to its own verification point (see
         * [PendingKeyDelta.ClearRecordedUpTo]), so an entry rebuilt from a row
         * a later verification made good is dropped, and a verdict newer than
         * the verification stands. Not part of equality: an equal record
         * staged later moves the published entry's place forward instead of
         * replacing it ([recordPendingKeyDelta]).
         */
        @Volatile
        internal var recordedAtSequence: Long = 0L

        /** The identity key this entry is the repair record of. */
        val ref: IdentityKeyRef get() = IdentityKeyRef(walletIdHex, identityIdBase58, keyId, keyType)
    }

    /**
     * The staging order of [PendingIdentityKey] records: each record takes
     * the next value when it is staged or reconstructed. A repair reads it at
     * its verification point, so its clear can tell a record staged before
     * the verification (which the repair supersedes) from one staged after
     * it (a newer failure, which stands).
     */
    private val pendingKeyRecordSequence = java.util.concurrent.atomic.AtomicLong()

    /**
     * One identity key's row as a durable verdict names it: its identity, key
     * id and key type, whatever wallet a record of it names.
     */
    private data class KeyRow(val identityIdBase58: String, val keyId: Int, val keyType: Int)

    /** A durable verdict on a key's row: its place in the staging order, and whether it refused the key's copy. */
    private class DurableVerdict(val recordedAt: Long, val refused: Boolean)

    /**
     * The last verdict this process wrote straight to each key's row, outside
     * a round: a repair's durable write, a signature with the key's own copy
     * ([recordSigningKeyAccepted]), a refusal at signing
     * ([flagKeysRefusedAtSigning]). A round's row write of the key captured
     * before that verdict keeps the row's record as the verdict left it
     * ([onPersistIdentityKeyUpsert]), and an entry rebuilt from the row takes
     * its place ([PendingIdentityKey.recordedAtSequence]). Process-lifetime:
     * rounds do not survive a restart, and the rows hold the verdicts
     * themselves. Read and written only under [callbackExclusion].
     */
    private val durableVerdicts = HashMap<KeyRow, DurableVerdict>()

    /** [row]'s key as [durableVerdicts] names it, or null when its key type does not read back. */
    private fun keyRowOf(row: PublicKeyEntity): KeyRow? =
        row.keyType.toIntOrNull()?.let { KeyRow(row.identityId, row.keyId, it) }

    /**
     * Pending-key changes a committed transaction found while its writes ran
     * (a key id that now holds another key type), published with the
     * transaction's staged changes once it commits and dropped when it does
     * not. Guarded by [callbackExclusion], like the transactions that fill it.
     */
    private val foundInTransaction = mutableListOf<PendingKeyDelta>()

    private val _pendingIdentityKeys =
        MutableStateFlow<Map<IdentityKeyRef, PendingIdentityKey>>(emptyMap())

    /**
     * Queryable "keys pending" state: identity keys whose private half
     * could not be derived/stored by [onPersistIdentityKeyUpsert], one entry
     * per identity key ([IdentityKeyRef]: wallet, identity, key id, key
     * type). Such keys are persisted watch-only (signing with them fails),
     * so hosts should watch this flow and surface a repair path. An entry
     * clears automatically when a later persist round (or an explicit
     * re-derive that replays the upsert) stores the key.
     *
     * Two identity keys with the same public key data (keys of different
     * types can hold the same bytes) have an entry each, and a verdict on
     * one never adds or removes the other's.
     *
     * Transactional with the round it belongs to: while a store round is
     * open, record/clear mutations are staged in the round's
     * [ChangesetBuffer] and published only after the Room transaction
     * commits — a rolled-back or aborted round leaves this map exactly as
     * it was before the round (see [ChangesetBuffer.pendingKeyDeltas]).
     * Standalone (non-bracketed) upserts and [markIdentityKeyRepaired]
     * publish immediately.
     */
    val pendingIdentityKeys: StateFlow<Map<IdentityKeyRef, PendingIdentityKey>> =
        _pendingIdentityKeys.asStateFlow()

    /**
     * Stage a write. If a round is open for [walletId] the op is buffered
     * for the round's single transaction; otherwise it runs immediately
     * in its own transaction (the standalone-callback path), and the
     * pending-key changes it found ([foundInTransaction]) are published once
     * it commits.
     */
    private fun stage(walletId: ByteArray, op: suspend (DashDatabase) -> Unit) {
        val buffer = openRound(walletId)
        if (buffer != null) {
            buffer.ops.add(op)
        } else {
            foundInTransaction.clear()
            try {
                runBlockingCatching {
                    database.withTransaction { op(database) }
                }
                publishPendingKeyDeltas(foundInTransaction.toList())
            } finally {
                foundInTransaction.clear()
            }
            // A standalone write commits store state exactly like a round
            // does, so it stales a reconcile verdict read before it too.
            committedRoundGeneration++
        }
    }

    /**
     * Writes committed by persistence callbacks since this handler was
     * built: every successful [onChangesetEnd] commit, and every standalone
     * [stage] write. The TXO reconcile reads it together with each store
     * page and asks the engine about that page OUTSIDE [callbackExclusion];
     * a round that commits in that gap may have re-credited one of the
     * page's coins (a reorg of its spender hands it back in `utxos_added`),
     * so the verdicts are applied only while the count is unchanged and no
     * round is open for the wallet — see [classifyStoreRows]. Read and
     * written only under [callbackExclusion].
     */
    private var committedRoundGeneration = 0L

    /** The open round for [walletId], or null on the standalone-callback path. */
    private fun openRound(walletId: ByteArray): ChangesetBuffer? = buffers[walletId.toHex()]

    // ── Bracketing ────────────────────────────────────────────────────

    override fun onChangesetBegin(walletId: ByteArray): Int = guarded {
        val key = walletId.toHex()
        // A pending leftover here means the previous round never reached
        // its end callback (abandoned mid-round) — its rows never
        // committed, so its aliases are orphans; scrub them like a
        // rolled-back round (its staged pending-key deltas vanish with the
        // replaced buffer). Then retry any earlier failed cleanup.
        scrubPendingAliases(key)
        retryOrphanedAliases(key)
        // The abandoned round's staged identity-key rows never commit either:
        // settle the pending deletes a settle deferred for them.
        buffers.remove(key)?.let(::retryDeferredKeyDeletes)
        buffers[key] = ChangesetBuffer()
        0
    }

    override fun onChangesetEnd(walletId: ByteArray, success: Boolean): Int = guarded {
        val key = walletId.toHex()
        val buffer = buffers.remove(key) ?: return@guarded 0
        try {
            endRound(walletId, key, buffer, success)
        } finally {
            retryDeferredKeyDeletes(buffer)
        }
        0
    }

    /** [onChangesetEnd] body for [buffer], already detached from [buffers]. */
    private fun endRound(walletId: ByteArray, key: String, buffer: ChangesetBuffer, success: Boolean) {
        if (!success) {
            // Rollback: discard every staged write, mirroring
            // `backgroundContext.rollback()` — and delete the aliases the
            // deriver already wrote for this round: their rows will never
            // commit, so leaving them would strand undiscoverable
            // identity-key ciphertext in the DataStore forever. The round's
            // staged pending-key deltas are discarded with the buffer, so
            // the pre-round [pendingIdentityKeys] map survives untouched.
            scrubPendingAliases(key)
            return
        }
        foundInTransaction.clear()
        try {
            runBlockingCatching {
                database.withTransaction {
                    for (op in buffer.ops) {
                        op(database)
                    }
                    // Sweeps run after every account slice, so a winner
                    // arriving in this very round has its own rows written
                    // before the removal touches the coins it took; the
                    // collector runs last, after the sweeps, on the wallet
                    // row as this round left it.
                    if (buffer.sweepBatches.isNotEmpty()) {
                        applySweepRound(database, walletId, buffer.sweepBatches)
                    }
                    if (buffer.finalityAdvanced) {
                        collectFinalizedSweptTombstones(database, walletId)
                    }
                }
            }
            // Rows committed — the aliases are discoverable the normal way,
            // and the round's pending-key state changes are now true.
            committedRoundGeneration++
            pendingRoundAliases.remove(key)
            publishPendingKeyDeltas(buffer.pendingKeyDeltas + foundInTransaction)
            foundInTransaction.clear()
            logUtxoCreditTally(buffer.utxoCreditTally, roundSuccess = true)
        } catch (t: Throwable) {
            foundInTransaction.clear()
            // Commit failed: the staged rows never landed, so the round's
            // aliases are orphans exactly like the !success branch — and its
            // pending-key deltas are equally void (discarded with the buffer).
            scrubPendingAliases(key)
            logUtxoCreditTally(buffer.utxoCreditTally, roundSuccess = false)
            throw t
        }
    }

    /**
     * After a round that staged identity-key rows ends, settle the pending
     * identity-key deletes a settle may have deferred for those aliases
     * meanwhile. Caller holds [callbackExclusion] (every callback does).
     */
    private fun retryDeferredKeyDeletes(buffer: ChangesetBuffer) {
        val settle = settlePendingKeyDeletesAfterRound ?: return
        if (buffer.stagedKeyAliases.isEmpty()) return
        try {
            runBlockingCatching { settle(aliasesStagedInOpenRounds()) }
        } catch (t: Throwable) {
            Log.w(TAG, "pending identity-key deletes left for a later settle", t)
        }
    }

    /**
     * Settle every pending identity-key delete once, as on a fresh launch
     * where no round is open: the recovery for a round-end settle that failed
     * or a process that died before one. Runs under [callbackExclusion].
     * Throws what the settle throws; the caller decides whether that is fatal.
     */
    internal suspend fun settlePendingIdentityKeyDeletesNow() {
        val settle = settlePendingKeyDeletesAfterRound ?: return
        withCallbackExclusion { settle(aliasesStagedInOpenRounds()) }
    }

    /**
     * One line per round that applied a credit verdict — the Kotlin twin of
     * Swift's `persistence_txo_credit_verdicts` event. Counts only: no
     * txid, outpoint, address or script. A rolled-back round never ran its
     * staged writes, so it has nothing to report.
     */
    private fun logUtxoCreditTally(tally: UtxoCreditVerdictTally, roundSuccess: Boolean) {
        if (tally.total == 0) return
        Log.i(
            TAG,
            "txo credit verdicts: observedSpent=${tally.observedSpent} " +
                "doomed=${tally.doomed} alreadySpent=${tally.alreadySpent} " +
                "uncredited=${tally.uncredited} roundSuccess=$roundSuccess",
        )
    }


    // on_store_fn / on_flush_fn have no Swift analog — they are
    // FFIPersister-level notifications. The begin/end bracket is the only
    // durable transaction boundary, so these stay no-ops (the base class
    // already returns 0).

    // ── Platform address balances (update-only) ───────────────────────

    override fun onPersistAddressBalance(
        walletId: ByteArray,
        addressType: Byte,
        addressHash: ByteArray,
        balance: Long,
        nonce: Int,
        accountIndex: Int,
        addressIndex: Int,
        asOfHeight: Long,
    ): Int = guarded {
        stage(walletId) { db ->
            // Update-only: the row is seeded by the address-pool emit
            // path (persistAccountAddressPools). Skip if it doesn't exist,
            // matching `persistAddressBalances`.
            //
            // Scope by walletId + hash: a hash-only predicate can match
            // another wallet's row in a multi-wallet store (same seed
            // imported on coin-type-sharing networks, watch-only
            // duplicates) — the same fix the Swift handler carries.
            val row = db.platformAddressDao()
                .getByWalletAndAddressHash(walletId, addressHash) ?: return@stage
            db.platformAddressDao().upsert(
                row.copy(
                    balance = balance,
                    nonce = nonce,
                    isUsed = row.isUsed || balance > 0 || nonce > 0,
                    // Balance height pin (← Swift handler's lastSeenHeight
                    // = asOfHeight); platform heights fit an Int.
                    lastSeenHeight = asOfHeight.coerceIn(0, Int.MAX_VALUE.toLong()).toInt(),
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    // ── Sync state (one position per wallet) ──────────────────────────
    //
    // Stored as given: Rust rewinds it to zero for a resync. Earlier versions
    // kept one row per network, where a wallet's pass moved the others past
    // blocks they had not scanned. That row is dropped, so each wallet scans
    // its addresses in full once.

    override fun onPersistSyncState(
        walletId: ByteArray,
        syncHeight: Long,
        syncTimestamp: Long,
        lastKnownRecentBlock: Long,
    ): Int = guarded {
        stage(walletId) { db ->
            // Resolve the network from the wallet row; skip if unknown.
            val networkRaw = db.walletDao().getByWalletId(walletId)?.networkRaw ?: return@stage
            db.platformAddressDao().deleteSyncState(legacySyncStateKey(networkRaw))
            db.platformAddressDao().upsertSyncState(
                PlatformAddressesSyncStateEntity(
                    walletId = walletId,
                    networkRaw = networkRaw,
                    syncHeight = syncHeight,
                    syncTimestamp = syncTimestamp,
                    lastKnownRecentBlock = lastKnownRecentBlock,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    // ── Wallet metadata (fetch-or-create the wallet row) ──────────────

    override fun onPersistWalletMetadata(
        walletId: ByteArray,
        network: Int,
        walletGroupId: ByteArray,
        birthHeight: Int,
    ): Int = guarded {
        stage(walletId) { db ->
            val existing = db.walletDao().getByWalletId(walletId)
            val row = (existing ?: WalletEntity(walletId = walletId)).copy(
                networkRaw = network,
                walletGroupId = if (walletGroupId.isNotEmpty()) walletGroupId
                else existing?.walletGroupId ?: ByteArray(0),
                birthHeight = birthHeight,
                lastUpdated = now(),
            )
            db.walletDao().upsert(row)
        }
        0
    }

    // ── Account registrations ─────────────────────────────────────────

    override fun onPersistAccountRegistration(
        walletId: ByteArray,
        typeTag: Byte,
        standardTag: Byte,
        index: Int,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        accountXpubBytes: ByteArray,
    ): Int = guarded {
        stage(walletId) { db ->
            // Drop if the wallet row is missing (mirrors persistAccount's
            // drop-on-missing; metadata seeds the wallet first).
            if (db.walletDao().getByWalletId(walletId) == null) return@stage
            upsertAccount(
                db,
                walletId,
                typeTag.toInt() and 0xFF,
                index,
                standardTag.toInt() and 0xFF,
                registrationIndex,
                keyClass,
                userIdentityId,
                friendIdentityId,
                xpub = accountXpubBytes.takeIf { it.isNotEmpty() },
            )
        }
        0
    }

    // ── Account address pools ─────────────────────────────────────────

    override fun onPersistAccountAddressPoolEntry(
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
    ): Int = guarded {
        if (addressBase58.isEmpty()) return@guarded 0
        stage(walletId) { db ->
            val account = fetchAccount(
                db, walletId, accountTypeTag.toInt() and 0xFF, accountIndex,
                accountStandardTag.toInt() and 0xFF, accountRegistrationIndex,
                accountKeyClass, accountUserIdentityId, accountFriendIdentityId,
            ) ?: run {
                // The IdentityInvitation pool write is load-bearing: Rust's
                // pre-broadcast gate treats this round's success as "voucher
                // funding index durably recorded" and only then broadcasts.
                // Silently skipping on a missing parent account row would let
                // the funding index reset on restart and re-export the same
                // one-time bearer key. Create the account row (mirroring
                // onWalletChangesetAccountBegin's upsert-on-missing); if it
                // still can't be resolved (e.g. no wallet row), fail the
                // round so create aborts before any funds move.
                if ((accountTypeTag.toInt() and 0xFF) != ACCOUNT_TYPE_IDENTITY_INVITATION) {
                    return@stage
                }
                upsertAccount(
                    db, walletId, accountTypeTag.toInt() and 0xFF, accountIndex,
                    accountStandardTag.toInt() and 0xFF, accountRegistrationIndex,
                    accountKeyClass, accountUserIdentityId, accountFriendIdentityId,
                    xpub = null,
                )
                fetchAccount(
                    db, walletId, accountTypeTag.toInt() and 0xFF, accountIndex,
                    accountStandardTag.toInt() and 0xFF, accountRegistrationIndex,
                    accountKeyClass, accountUserIdentityId, accountFriendIdentityId,
                ) ?: error(
                    "invitation funding account row unresolvable; " +
                        "failing round to keep the funding index durable",
                )
            }
            if ((accountTypeTag.toInt() and 0xFF) == ACCOUNT_TYPE_PLATFORM_PAYMENT) {
                // DIP-17 PlatformPayment pool → PlatformAddressEntity
                // (mirror of Swift `persistPlatformPaymentAddresses`). Rust
                // emits the DIP-0018 bech32m form; decode it to the 20-byte
                // hash + address type here so BLAST balance updates (which
                // arrive with `addressHash` only) can upsert the same row.
                val components = decodePlatformAddress(addressBase58) ?: return@stage
                // Wallet-scoped upsert key — an address-only lookup could
                // grab another wallet's row (same seed imported twice) and
                // reassign its walletId/accountId on the copy() below.
                val existing = db.platformAddressDao().getByWalletAndAddress(walletId, addressBase58)
                val row = (existing ?: PlatformAddressEntity(
                    address = addressBase58,
                    addressType = components.first,
                    addressHash = components.second,
                    accountIndex = accountIndex,
                    addressIndex = addressIndex,
                    derivationPath = derivationPath,
                    walletId = walletId,
                )).copy(
                    addressType = components.first,
                    addressHash = components.second,
                    publicKey = if (hasPublicKey) publicKey else existing?.publicKey ?: ByteArray(0),
                    accountIndex = accountIndex,
                    addressIndex = addressIndex,
                    derivationPath = derivationPath,
                    // Emit is authoritative for `isUsed` on creation; keep a
                    // prior funded flag rather than lowering it under funds.
                    isUsed = when {
                        isUsed -> true
                        existing != null && existing.balance == 0L && existing.nonce == 0 -> false
                        else -> existing?.isUsed ?: false
                    },
                    // Balance is BLAST-driven only; keep what it last wrote.
                    balance = existing?.balance ?: 0L,
                    accountId = account.id,
                    walletId = walletId,
                    lastUpdated = now(),
                )
                db.platformAddressDao().upsert(row)
                return@stage
            }
            // Core (on-chain) address pool → CoreAddressEntity.
            db.coreAddressDao().upsert(
                CoreAddressEntity(
                    walletId = walletId,
                    address = addressBase58,
                    publicKey = if (hasPublicKey) publicKey else ByteArray(0),
                    poolTypeTag = addressPoolTypeTag.toInt() and 0xFF,
                    addressIndex = addressIndex,
                    derivationPath = derivationPath,
                    isUsed = isUsed,
                    accountId = account.id,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    // ── Wallet (core) changeset ───────────────────────────────────────

    override fun onWalletChangesetHeader(
        walletId: ByteArray,
        hasSyncedHeight: Boolean,
        syncedHeight: Int,
        hasBalance: Boolean,
        confirmedDelta: Long,
        unconfirmedDelta: Long,
        immatureDelta: Long,
        lockedDelta: Long,
        lastAppliedChainLockBytes: ByteArray,
    ): Int = guarded {
        // The synced-height half of the tombstone collection boundary
        // moved: flag the round so `onChangesetEnd` runs the collector once,
        // after every slice and every sweep (see
        // [collectFinalizedSweptTombstones]). Outside a round the write and
        // the collection run together in the standalone transaction.
        val round = openRound(walletId)
        if (hasSyncedHeight) round?.finalityAdvanced = true
        stage(walletId) { db ->
            // Drop stale post-deletion callbacks (can't resurrect a wallet).
            val wallet = db.walletDao().getByWalletId(walletId) ?: return@stage
            db.walletDao().upsert(
                wallet.copy(
                    syncedHeight = if (hasSyncedHeight) syncedHeight else wallet.syncedHeight,
                    lastAppliedChainLockBytes = if (lastAppliedChainLockBytes.isNotEmpty())
                        lastAppliedChainLockBytes else wallet.lastAppliedChainLockBytes,
                    lastUpdated = now(),
                ),
            )
            if (hasSyncedHeight && round == null) collectFinalizedSweptTombstones(db, walletId)
        }
        0
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistWalletChangesetChainLockHeight`: record the round's numeric
     * chainlock height on the wallet row — monotonic max, through the
     * narrow [org.dashfoundation.dashsdk.persistence.dao.WalletDao.advanceChainLockHeight]
     * UPDATE so it cannot clobber what the header slot wrote moments
     * earlier in the same round — and flag the round for the end-of-round
     * collector. This slot is what turns the boundary on at all (no numeric
     * height, no collection), so a chainlock-advancing round collects too,
     * not only a header round.
     */
    /**
     * The wallet's DashPay coreHeight backfill record (dashpay/platform#4302):
     * whole-record replace of the three `wallets.dashPayBackfill*` columns,
     * staged into the round so it commits with — or rolls back with — the
     * lowered `syncedHeight` the header slot wrote moments earlier in the
     * same round. A record that vouches for a cursor the round never
     * committed must not survive on its own.
     */
    override fun onWalletChangesetDashPayBackfill(
        walletId: ByteArray,
        floor: Int,
        rewoundFrom: Int,
        covered: ByteArray,
        coveredCount: Int,
    ): Int = guarded {
        require(covered.size == coveredCount * DASHPAY_BACKFILL_COVERED_ENTRY_SIZE) {
            "DashPay backfill cover set must be $DASHPAY_BACKFILL_COVERED_ENTRY_SIZE bytes per contact"
        }
        stage(walletId) { db ->
            // Drop stale post-deletion callbacks (can't resurrect a wallet).
            val wallet = db.walletDao().getByWalletId(walletId) ?: return@stage
            db.walletDao().upsert(
                wallet.copy(
                    dashPayBackfillFloor = floor,
                    dashPayBackfillRewoundFrom = rewoundFrom,
                    dashPayBackfillCovered = covered.copyOf(),
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistPrivateContactScanState`: staged into the round, so the read
     * position commits with, or rolls back with, the contact requests read
     * before it. Identities the round removed lose theirs first, so a new
     * position or address in the same round stands.
     */
    override fun onPersistPrivateContactScanState(
        walletId: ByteArray,
        positions: ByteArray,
        addresses: ByteArray,
        removedAddresses: ByteArray,
        clearedIdentities: ByteArray,
    ): Int = guarded {
        val positionRows = unpackPrivatePositions(walletId, positions)
        val addressRows = unpackPrivateAddresses(walletId, addresses)
        val removed = chunks(removedAddresses, NativePersistenceBridge.PRIVATE_ADDRESS_REMOVAL_ENTRY_SIZE)
            .map { it.copyOfRange(0, 32) to it.copyOfRange(32, 64) }
        val cleared = chunks(clearedIdentities, NativePersistenceBridge.PRIVATE_CLEARED_IDENTITY_ENTRY_SIZE)
        stage(walletId) { db ->
            // Drop stale post-deletion callbacks (can't resurrect a wallet).
            db.walletDao().getByWalletId(walletId) ?: return@stage
            val dao = db.privateContactScanStateDao()
            for (identityId in cleared) {
                dao.deletePositionsOfIdentity(walletId, identityId)
                dao.deleteAddressesOfIdentity(walletId, identityId)
            }
            positionRows.forEach { dao.upsertPosition(it) }
            addressRows.forEach { dao.upsertAddress(it) }
            for ((ownerId, contactId) in removed) {
                dao.deleteAddress(walletId, ownerId, contactId)
            }
        }
        0
    }

    /** The stored scan state of [walletId], packed as it was stored. */
    override fun onLoadPrivateContactScanState(walletId: ByteArray): Array<ByteArray> =
        loadOrThrow {
            runBlockingResult {
                val dao = database.privateContactScanStateDao()
                arrayOf(
                    packPrivatePositions(dao.positionsByWallet(walletId)),
                    packPrivateAddresses(dao.addressesByWallet(walletId)),
                )
            }
        }

    override fun onLoadPrivateContactScanStateWallets(): ByteArray =
        loadOrThrow {
            runBlockingResult {
                database.privateContactScanStateDao().walletIdsWithPositions()
                    .fold(ByteArray(0)) { packed, id -> packed + id }
            }
        }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistP2pqkhAddresses`: staged into the round (Rust fires it only
     * inside one, and an address must commit with the round that derived
     * it), applied by [applyP2pqkhAddresses].
     */
    override fun onPersistP2pqkhAddresses(walletId: ByteArray, entries: ByteArray): Int = guarded {
        if (openRound(walletId) == null) {
            Log.e(TAG, "P2PQKH addresses arrived outside a changeset round")
            return@guarded 1
        }
        val rows = P2pqkhAddressRows.unpack(entries)
        stage(walletId) { db ->
            // Drop stale post-deletion callbacks (can't resurrect a wallet).
            db.walletDao().getByWalletId(walletId) ?: return@stage
            applyP2pqkhAddresses(db.platformP2pqkhAddressDao(), walletId, rows, System.currentTimeMillis())
        }
        0
    }

    /** Every P2PQKH address stored for [walletId], packed as stored. */
    override fun onLoadWalletP2pqkhAddresses(walletId: ByteArray): ByteArray =
        loadOrThrow {
            runBlockingResult {
                P2pqkhAddressRows.pack(database.platformP2pqkhAddressDao().byWallet(walletId))
            }
        }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistTrackedMasternodes`: [network]'s stored set is replaced by the
     * one handed over, in one transaction that has committed before this
     * returns. The write arrives outside any changeset round and belongs to
     * no wallet, so it is never staged into a round: a wallet's round can
     * neither absorb it nor roll it back. A network name this build does not
     * know fails the write instead of filing the rows under another network.
     */
    override fun onPersistTrackedMasternodes(
        network: String,
        proTxHashes: ByteArray,
        labels: Array<String?>,
        addedAts: LongArray,
        snapshots: Array<String>,
    ): Int = guarded {
        val networkRaw = Network.fromNetworkName(network)?.ffiValue
        if (networkRaw == null) {
            Log.e(TAG, "tracked masternodes arrived for an unknown network")
            return@guarded 1
        }
        val count = addedAts.size
        if (proTxHashes.size != count * 32 || labels.size != count || snapshots.size != count) {
            Log.e(TAG, "tracked masternodes arrived as arrays of different lengths")
            return@guarded 1
        }
        val rows = List(count) { i ->
            TrackedMasternodeEntity(
                networkRaw = networkRaw,
                proTxHash = proTxHashes.copyOfRange(i * 32, i * 32 + 32),
                label = labels[i],
                addedAt = addedAts[i],
                snapshotJson = snapshots[i],
            )
        }
        runBlockingCatching { database.trackedMasternodeDao().replaceForNetwork(networkRaw, rows) }
        0
    }

    /**
     * Every tracked masternode stored for [network], in the order they were
     * tracked. A row whose proTxHash is not 32 bytes names no masternode and
     * is left out, as Swift's `loadTrackedMasternodes` leaves it out.
     */
    override fun onLoadTrackedMasternodes(network: String): Array<TrackedMasternodeData> =
        loadOrThrow {
            val networkRaw = requireNotNull(
                Network.fromNetworkName(network)?.ffiValue,
            ) { "tracked masternodes asked for an unknown network" }
            runBlockingResult {
                database.trackedMasternodeDao().byNetwork(networkRaw)
                    .filter { row ->
                        (row.proTxHash.size == 32).also { usable ->
                            if (!usable) {
                                Log.w(TAG, "skipped a tracked masternode row of ${row.proTxHash.size} hash bytes")
                            }
                        }
                    }
                    .map { TrackedMasternodeData(it.proTxHash, it.label, it.addedAt, it.snapshotJson) }
                    .toTypedArray()
            }
        }

    override fun onWalletChangesetChainLockHeight(walletId: ByteArray, height: Int): Int = guarded {
        val round = openRound(walletId)
        round?.finalityAdvanced = true
        stage(walletId) { db ->
            // Drop stale post-deletion callbacks (can't resurrect a wallet).
            val updated = db.walletDao().advanceChainLockHeight(
                walletId, height, System.currentTimeMillis(),
            )
            if (updated == 0) return@stage
            if (round == null) collectFinalizedSweptTombstones(db, walletId)
        }
        0
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `collectFinalizedSweptTombstones`, the Room mirror of the SQLite
     * store's `collect_finalized_tombstones`. Delete this wallet's swept
     * tombstones whose winner's mined height the chainlock finality
     * boundary `min(chainlockHeight, syncedHeight)` has reached —
     * key-wallet's `prune_finalized_observed_spends` condition over applied
     * chainlocks. Both halves must be on record: without a numeric
     * chainlock height nothing is provably final, and without filter
     * coverage up to the winner's height the funding output could still be
     * delivered by the unscanned range.
     *
     * Runs ONCE per round, at the end — from [onChangesetEnd], after every
     * account slice and after every sweep batch, gated by
     * [ChangesetBuffer.finalityAdvanced] — and reads both halves back from
     * the wallet row as this round left it, so no caller assembles a
     * fresh/stored pair. Running earlier (from the header, as it once did)
     * was unsound: a round can fold a backward rescan that delivers a
     * tombstone's funding output through `utxos_added` together with the
     * synced height that finalizes it, and a header-time collection would
     * delete the tombstone before the drain could move its hold onto the
     * TXO, landing a provably consumed coin unspent.
     */
    private suspend fun collectFinalizedSweptTombstones(db: DashDatabase, walletId: ByteArray) {
        val wallet = db.walletDao().getByWalletId(walletId) ?: return
        val chainLockHeight = wallet.lastAppliedChainLockHeight ?: return
        if (wallet.syncedHeight <= 0) return
        db.documentDao().collectFinalizedSweptTombstones(
            walletId,
            boundary = minOf(chainLockHeight, wallet.syncedHeight),
        )
    }

    /**
     * Remember the InstantSend locks a round brings, on this wallet's coins of
     * each transaction. A locked transaction whose block a fork drops is mined
     * again, and after a restart only the store can say so.
     *
     * The transaction's own context stays: a mined one keeps its block. One
     * that left this wallet no coin has nowhere to keep its lock, so a fork the
     * wallet names nothing of removes it.
     */
    override fun onWalletChangesetInstantLocks(walletId: ByteArray, txids: ByteArray, count: Int): Int = guarded {
        val locked = unpackFixed(txids, count, TXID_BYTES, "InstantSend locks")
        stage(walletId) { db ->
            chunked(locked) { db.chainForkDao().markInstantLocked(it, walletId, now()) }
        }
        0
    }

    /**
     * The rows Rust plans a chain fork from. Read outside the round's
     * transaction, which opens only at its end. Rust runs one round at a time,
     * and what the reconcile heals in between is found all the same: the write
     * takes its rows by txid, inside the transaction.
     */
    override fun onLoadChainForkRows(
        walletId: ByteArray,
        height: Int,
        restoredOutpoints: ByteArray,
    ): ChainForkRowsData = loadOrThrow {
        require(restoredOutpoints.size % OUTPOINT_BYTES == 0) { "restored outpoints are not 36 bytes each" }
        val restored = chunks(restoredOutpoints, OUTPOINT_BYTES)
        runBlockingResult { sharedRows.forkRows(database, walletId, height, restored) }
    }

    /**
     * Write Rust's plan of a chain fork ([SharedTransactionRows.follow]). Like
     * every failure of a callback here, one is reported as fatal and never as
     * [PERSIST_RC_TRANSIENT]: Rust would offer the fork again every second and
     * hold back every later wallet event until then.
     */
    override fun onFollowChainFork(
        walletId: ByteArray,
        height: Int,
        removed: ByteArray,
        unconfirmed: ByteArray,
        unspent: ByteArray,
    ): Int = guarded {
        val removedTxids = unpackFixed(removed, removed.size / TXID_BYTES, TXID_BYTES, "removed txids")
        val unconfirmedTxids =
            unpackFixed(unconfirmed, unconfirmed.size / TXID_BYTES, TXID_BYTES, "unconfirmed txids")
        val unspentOutpoints = unpackFixed(unspent, unspent.size / OUTPOINT_BYTES, OUTPOINT_BYTES, "unspent coins")
        stage(walletId) { db ->
            sharedRows.follow(db, walletId, height, removedTxids, unconfirmedTxids, unspentOutpoints)
        }
        0
    }

    override fun onWalletChangesetAccountBegin(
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
    ): Int = guarded {
        stage(walletId) { db ->
            if (db.walletDao().getByWalletId(walletId) == null) return@stage
            val existing = fetchAccount(
                db, walletId, typeTag.toInt() and 0xFF, accountIndex,
                standardTag.toInt() and 0xFF, registrationIndex, keyClass,
                userIdentityId, friendIdentityId,
            )
            val base = existing ?: run {
                upsertAccount(
                    db, walletId, typeTag.toInt() and 0xFF, accountIndex,
                    standardTag.toInt() and 0xFF, registrationIndex, keyClass,
                    userIdentityId, friendIdentityId, xpub = null,
                )
                fetchAccount(
                    db, walletId, typeTag.toInt() and 0xFF, accountIndex,
                    standardTag.toInt() and 0xFF, registrationIndex, keyClass,
                    userIdentityId, friendIdentityId,
                ) ?: return@stage
            }
            db.accountDao().update(
                base.copy(
                    externalHighestUsed = if (hasExternalHighestUsed) externalHighestUsed
                    else base.externalHighestUsed,
                    internalHighestUsed = if (hasInternalHighestUsed) internalHighestUsed
                    else base.internalHighestUsed,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    override fun onWalletChangesetTransaction(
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
        accountTypeTag: Byte,
        accountStandardTag: Byte,
        accountIndex: Int,
        accountRegistrationIndex: Int,
        accountKeyClass: Int,
        accountUserIdentityId: ByteArray,
        accountFriendIdentityId: ByteArray,
        blockPosition: Int,
        hasBlockPosition: Boolean,
    ): Int = guarded {
        val round = openRound(walletId)
        stage(walletId) { db ->
            val existing = db.transactionDao().getByTxid(txid)
            // A record for a txid an earlier round swept is upstream's newer
            // word — the wallet's sweep state is not monotonic (a chainlocked
            // return beats the IS-locked conflict that swept it), and the
            // sweep deleted the row outright, so this upsert simply
            // re-creates it. Its outputs come back only if this round also
            // carries a fresh `onWalletChangesetUtxoAdded` for them, the same
            // way any transaction's outputs ordinarily arrive alongside its
            // record; nothing here can reconstruct them.
            // firstSeen: adopt non-zero from FFI; else keep existing;
            // else stamp now (never leave a placeholder zero).
            val resolvedFirstSeen = when {
                firstSeen != 0L -> firstSeen
                existing != null && existing.firstSeen != 0L -> existing.firstSeen
                else -> nowSeconds()
            }
            db.transactionDao().upsert(
                TransactionEntity(
                    txid = txid,
                    transactionData = txData,
                    context = context,
                    blockHeight = blockHeight,
                    blockHash = blockHash.takeIf { it.any { b -> b.toInt() != 0 } },
                    blockTimestamp = blockTimestamp,
                    blockPosition = blockPosition,
                    hasBlockPosition = hasBlockPosition,
                    // The shared last-writer scalars. The wallet's own values
                    // arrive through [onPersistTransactionAccounting].
                    direction = direction,
                    transactionType = transactionType.ifEmpty { "Standard" },
                    transactionTypeKind = transactionTypeKind,
                    netAmount = netAmount,
                    fee = if (hasFee) fee else null,
                    label = label,
                    firstSeen = resolvedFirstSeen,
                    createdAt = existing?.createdAt ?: java.util.Date(),
                    lastUpdated = now(),
                ),
            )
            // Record the account Rust attributed this record to, as Swift
            // does for `involvedAccounts`. For an asset lock crediting one of
            // this wallet's identity keys but funded by another wallet it is
            // the only trace of the wallet's part. The account row is the one
            // `onWalletChangesetAccountBegin` upserted earlier in this round.
            // The provider restore set filters on the account type itself, so
            // a provider-kind record seen by a Standard account does not reach
            // a provider account's set.
            val accountType = accountTypeTag.toInt() and 0xFF
            val account = fetchAccount(
                db,
                walletId,
                accountType,
                accountIndex,
                accountStandardTag.toInt() and 0xFF,
                accountRegistrationIndex,
                accountKeyClass,
                accountUserIdentityId,
                accountFriendIdentityId,
            )
            if (account != null) {
                db.transactionDao().upsertInvolvement(
                    TransactionAccountInvolvementEntity(txid, account.id),
                )
            } else if (accountType in 8..11 && transactionTypeKind in 2..5) {
                // A provider transaction may have no other link to its wallet,
                // and a restore without it loses the masternode.
                error("transaction callback account tuple was not persisted")
            }
            // Reconcile every spent input outpoint against our TXOs — a port
            // of Swift `resolveInputOutpoint`
            // (PlatformWalletPersistenceHandler.swift). `inputOutpoints`
            // carries EVERY input of this spending tx (even ones whose funding
            // TXO isn't known yet — Rust builds it from tx.input directly, not
            // the classified utxos_spent slice), so a spend observed before its
            // funding output can't be lost: if the funding TXO is present we
            // link the spend now; otherwise we stage a pending row that the
            // funding TXO's later upsert drains. Without this the UTXO-restore
            // path (CORE-06) would hand a consumed output back to Rust as
            // spendable after relaunch.
            // What this round sweeps too. Its sweeps run after its records.
            val sweptNow = round?.sweepBatches.orEmpty().flatMapTo(HashSet()) { batch -> batch.txids.map { it.toHex() } }
            for (i in 0 until inputOutpointCount) {
                val outpoint = inputOutpoints.copyOfRange(i * 36, i * 36 + 36)
                val txo = db.txoDao().getByOutpoint(outpoint)
                val claims = db.documentDao().getPendingInputsByOutpoint(outpoint)
                // The wallet recorded a spender of the coin, which says more
                // than a detached claim does. One the sweep of this round names
                // is still needed there.
                val outdated = claims.filter { p ->
                    p.isDetached && p.walletId.contentEquals(walletId) && p.spendingTxid.toHex() !in sweptNow &&
                        (txo != null || !p.spendingTxid.contentEquals(txid))
                }
                for (p in outdated) db.documentDao().deletePendingInput(p)
                if (txo != null) {
                    // Found: link the spend through the one link writer
                    // ([linkSpender]) shared with the `utxos_spent` channel
                    // and the pending drain. The LINK is guarded, not
                    // last-writer-wins: a network-final spender keeps it
                    // against any lower-context arrival
                    // ([keepSettledSpenderLink]), because the sweep release
                    // pass reads the link as a veto and upstream cannot
                    // re-supply a claim it has pruned or lost across a
                    // restart. A stamped, unlinked row ADOPTS this spender's
                    // link — attribution matters for `walletFundedTransaction`
                    // — but keeps `isSpent` and its stamp: the hold is the
                    // stamp, not the link.
                    val keepExistingLink = keepSettledSpenderLink(db, txo, txid, context)
                    val spentInBlock = blockSpends(db, txo, txid, context, recorder = walletId)
                    db.txoDao().upsert(linkSpender(txo, txid, i, spentInBlock, keepExistingLink))
                    // Pending rows on an outpoint whose TXO exists are stale.
                    // When this record's claim was refused, only its OWN rows
                    // are stale; another wallet's claim or tombstone on the
                    // outpoint is not this record's to erase. Otherwise this
                    // wallet's ordinary rows are stale (their spend is now
                    // linked or displaced); tombstones stay — they carry a
                    // hold the collector or a release owns.
                    val stale = claims.filter { p ->
                        if (keepExistingLink) {
                            p.spendingTransactionTxid?.contentEquals(txid) == true
                        } else {
                            p.walletId.contentEquals(walletId) && !p.isSweptTombstone && !p.isDetached
                        }
                    }
                    for (p in stale) db.documentDao().deletePendingInput(p)
                } else {
                    // Funding TXO unknown — defer via a pending row (dedup-guarded
                    // on outpoint + spendingTxid + walletId: a second wallet
                    // recording the same transaction gets its own row, because
                    // sweep holds and releases are decided per wallet). FK
                    // parent = the tx row upserted just above, so the CASCADE
                    // relationship holds. A detached claim of this very
                    // transaction has its row back, and is written over.
                    val own = claims.filter {
                        it.walletId.contentEquals(walletId) && it.spendingTxid.contentEquals(txid)
                    }
                    val detached = own.firstOrNull { it.isDetached }
                    if (own.isNotEmpty() && detached == null) continue
                    db.documentDao().upsertPendingInput(
                        PendingInputEntity(
                            id = detached?.id ?: 0,
                            outpoint = outpoint,
                            inputIndex = i,
                            spendingTxid = txid,
                            spendingTransactionTxid = txid,
                            walletId = walletId,
                        ),
                    )
                }
            }
        }
        0
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistWalletChangesetUtxoVerdicts` (dashpay/platform#4638 Part 1):
     * stage the round's credit verdicts (see
     * [ChangesetBuffer.utxoCreditVerdicts]). Fired by Rust inside the
     * begin/end bracket BEFORE the changeset callback, only on rounds that
     * carry at least one verdict. Nothing is written here — the verdicts
     * are applied by [upsertUtxoRow] when the round's `utxos_added` entries
     * arrive, and a verdict for an outpoint no entry names is simply dropped
     * with the round. A malformed batch fails the round rather than losing
     * a verdict: a dropped verdict is a phantom coin the store hands back
     * to the engine at the next load.
     */
    override fun onWalletChangesetUtxoVerdicts(
        walletId: ByteArray,
        outpoints: ByteArray,
        verdicts: ByteArray,
        spentAtHeights: IntArray,
        count: Int,
    ): Int = guarded {
        require(
            count >= 0 && outpoints.size == count * OUTPOINT_BYTES &&
                verdicts.size == count && spentAtHeights.size == count,
        ) { "credit-verdict batch does not match its count ($count)" }
        // Rust fires this slot only inside a round; with no round open there
        // is no `utxos_added` delivery for the verdicts to scope.
        val round = openRound(walletId) ?: return@guarded 0
        for (i in 0 until count) {
            val outpoint = outpoints.copyOfRange(i * OUTPOINT_BYTES, (i + 1) * OUTPOINT_BYTES)
            round.utxoCreditVerdicts[outpoint.toHex()] = verdicts[i]
        }
        0
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistWalletChangesetAccountBalances`: store one account's balance
     * as Rust sent it on that account's rows. When either value differs
     * from what a row holds, `balanceConfirmed` and `balanceUnconfirmed`
     * take the values given and `lastUpdated` moves; otherwise the row is
     * left as it is. `immature` and `locked` have no column. An account
     * this store holds no row for is skipped: account rows come from
     * registration and the changeset callback, which runs earlier in the
     * same round.
     *
     * Rows are matched as [findReconcileAccount] matches them: an empty
     * identity column and 32 zero bytes both mean "no identity", so a row
     * stored with either form gets its balance. Every matching row is
     * written. A read that fails fails the round, as every other callback
     * of the round does.
     */
    @Suppress("LongParameterList")
    override fun onWalletChangesetAccountBalance(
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
    ): Int = guarded {
        stage(walletId) { db ->
            val rows = matchingAccounts(
                db, walletId, typeTag.toInt() and 0xFF, accountIndex,
                standardTag.toInt() and 0xFF, registrationIndex, keyClass,
                userIdentityId, friendIdentityId,
                normaliseIdentity = { if (it.isEmpty()) ByteArray(32) else it },
            )
            for (account in rows) {
                if (account.balanceConfirmed == confirmed &&
                    account.balanceUnconfirmed == unconfirmed
                ) {
                    continue
                }
                db.accountDao().update(
                    account.copy(
                        balanceConfirmed = confirmed,
                        balanceUnconfirmed = unconfirmed,
                        lastUpdated = now(),
                    ),
                )
            }
        }
        0
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistTransactionAccounting`: upsert one wallet's Rust-emitted
     * accounting rows, keyed by (wallet, txid), in the round they came with.
     * A wallet deleted meanwhile gets none, and a transaction this store does
     * not hold has nothing to attach a row to. A failed read fails the round:
     * read as a miss, the backfill would record completion over a row it
     * never wrote.
     */
    @Suppress("LongParameterList")
    override fun onPersistTransactionAccounting(
        walletId: ByteArray,
        txids: ByteArray,
        netAmounts: LongArray,
        directions: IntArray,
        fees: LongArray,
        hasFees: BooleanArray,
        count: Int,
    ): Int = guarded {
        val ids = unpackFixed(txids, count, TXID_BYTES, "transaction accounting txids")
        require(listOf(netAmounts.size, directions.size, fees.size, hasFees.size).all { it == count }) {
            "transaction accounting columns do not match their count ($count)"
        }
        stage(walletId) { db ->
            // Drop stale post-deletion callbacks (can't resurrect a wallet).
            db.walletDao().getByWalletId(walletId) ?: return@stage
            val stored = chunkedFlatMap(ids) { db.transactionDao().getExistingTxids(it) }
                .mapTo(HashSet()) { it.toHex() }
            val updated = now()
            db.transactionDao().upsertAccounting(
                ids.indices.filter { ids[it].toHex() in stored }.map { i ->
                    TransactionAccountingEntity(
                        walletId = walletId,
                        txid = ids[i],
                        netAmount = netAmounts[i],
                        direction = directions[i],
                        fee = if (hasFees[i]) fees[i] else null,
                        lastUpdated = updated,
                    )
                },
            )
        }
        0
    }

    /**
     * Port of Swift `persistCoreHistoryAccounted`: Rust's accounting backfill
     * covered this wallet's stored history. Staged into the backfill's round
     * after its rows, so both commit or neither does.
     */
    override fun onPersistCoreHistoryAccounted(walletId: ByteArray): Int = guarded {
        stage(walletId) { db -> db.walletDao().markTransactionAccountingBackfilled(walletId) }
        0
    }

    /**
     * Port of Swift `loadCoreHistoryForAccounting`: null once the wallet's
     * marker is set (or its row is gone), one indexed read; otherwise the
     * bodies of its stored transactions without its accounting row. Rust
     * fetches any funding transaction it needs itself ([onGetCoreTxRecord]).
     */
    override fun onLoadCoreHistoryForAccounting(walletId: ByteArray): Array<ByteArray>? =
        loadOrThrow {
            runBlockingResult {
                val wallet = database.walletDao().getByWalletId(walletId)
                if (wallet == null || wallet.transactionAccountingBackfilled) {
                    null
                } else {
                    database.transactionDao().getUnaccountedBodies(walletId).toTypedArray()
                }
            }
        }

    override fun onWalletChangesetUtxoAdded(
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
    ): Int = guarded {
        // The round's verdicts all arrived before this callback, so the
        // engine's verdict on this output (if it did NOT credit it) is
        // final here and travels with the staged write.
        val round = openRound(walletId)
        val creditVerdict = round?.utxoCreditVerdicts?.get(makeOutpoint(txid, vout).toHex())
        stage(walletId) { db ->
            upsertUtxoRow(
                db, walletId, txid, vout, amount, address, scriptPubKey,
                height, isCoinbase, isConfirmed, isInstantLocked, isLocked,
                creditVerdict = creditVerdict,
                creditTally = round?.utxoCreditTally,
            )
        }
        0
    }

    /**
     * The single TXO-insert discipline, shared by the changeset callback
     * ([onWalletChangesetUtxoAdded]) and the reconcile sweep
     * ([reconcileTxos]): stub the parent transaction row so the FK holds,
     * upsert the TXO preserving any existing spend linkage, then drain
     * pending-input rows staged before this funding TXO existed.
     *
     * Returns the row's final `isSpent` as written, after the drain.
     */
    private suspend fun upsertUtxoRow(
        db: DashDatabase,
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
        // The Room account this output belongs to, when the CALLER could
        // resolve it (the reconcile resolves it from the engine inventory's
        // account tags). Stamped on the row so ownership survives even when
        // the address projection is absent — a heal into a store that lost
        // BOTH the TXO and its address row must not produce a row the
        // restore loader cannot attribute (it would be skipped at the next
        // mirror-reload, recreating the fund loss the heal repaired). An
        // existing row's accountId always wins; changeset callbacks pass
        // null and keep their address-projection behavior.
        resolvedAccountId: Long? = null,
        // The engine's credit verdict on this output for the round
        // delivering it (see [ChangesetBuffer.utxoCreditVerdicts]), or null
        // when the engine credited it. Only the changeset callback passes
        // one; the reconcile heal inserts coins the engine HOLDS.
        creditVerdict: Byte? = null,
        creditTally: UtxoCreditVerdictTally? = null,
    ): Boolean {
        val outpoint = makeOutpoint(txid, vout)
        // Ensure a parent transaction row exists (stub if missing, so
        // the TXO FK holds; the real tx upsert overwrites it later).
        if (db.transactionDao().getByTxid(txid) == null) {
            db.transactionDao().upsert(
                TransactionEntity(txid = txid, transactionData = ByteArray(0)),
            )
        }
        val existing = db.txoDao().getByOutpoint(outpoint)
        val coreAddressId = if (address.isNotEmpty()) address else null
        // A materialised coin the wallet re-delivers unspent follows the
        // wallet — the mirror of the SQLite store's upsert valve, which
        // holds only never-materialised placeholders. The wallet knows
        // this coin, and any network-final spender of a coin it knows is
        // wallet-relevant by BIP158 prevout matching, so its own scan
        // re-discovers the spend; refusing the re-delivery would lock a
        // real coin out forever after a reorg of the winner, and on this
        // side of the FFI a row at `isSpent = true` is never restored to
        // Rust again. So a spent row is cleared, stamp included — a sweep
        // hold, a legacy flag with nothing behind it, or a row linked to a
        // mempool spender alike. The link itself is kept: it is this
        // store's spend attribution, and the pending drain below, the
        // spend channels and the sweep pass own it. The one exception, as
        // in Swift's `upsertUtxo`, is a row linked to a spender whose
        // stored row is at or above InstantSend-locked
        // ([hasSettledSpender]): confirmed evidence on record is never
        // displaced by a re-delivery, unless its block is one only another
        // wallet can believe. A spender that funds an asset lock
        // the network has locked (InstantSendLocked or beyond) counts too,
        // whatever its own row says — that row is often missing or stuck
        // at mempool context — mirroring the restore guard (#4336). A
        // mempool link is not that evidence — a mempool spender can be
        // dropped or reorged away, and holding the flag behind it would
        // hide a coin the wallet credits from every later restore.
        //
        // Any credit verdict vetoes that clear (dashpay/platform#4638): the
        // wallet is not handing this coin back as unspent — its record
        // merely still names the output as ours. An observed-spent or
        // doomed verdict is block-context evidence the coin is not
        // spendable (a block spent it before the output was recognised —
        // the spender may never have been recorded, rust-dashcore#992 — or
        // the record can never confirm), so the row is written spent with
        // no new spender link. `isSpent` is monotonic: a row already spent
        // is left as it is. An uncredited verdict carries no context and
        // only keeps the clear from resurrecting the row. A verdict does
        // not outlive its round: a later credited re-delivery of the same
        // coin (a reorg handed it back) clears the row by the rule above.
        val clearRecovered = existing != null && existing.isSpent && creditVerdict == null &&
            !hasSettledSpender(db, existing)
        val alreadySpent = existing?.isSpent == true && !clearRecovered
        val bornSpent = creditVerdict == UTXO_CREDIT_VERDICT_OBSERVED_SPENT ||
            creditVerdict == UTXO_CREDIT_VERDICT_DOOMED
        if (creditVerdict != null && creditTally != null) {
            when {
                !bornSpent -> creditTally.uncredited++
                alreadySpent -> creditTally.alreadySpent++
                creditVerdict == UTXO_CREDIT_VERDICT_OBSERVED_SPENT -> creditTally.observedSpent++
                else -> creditTally.doomed++
            }
        }
        val row = TxoEntity(
            outpoint = outpoint,
            vout = vout,
            amount = amount,
            address = address,
            scriptPubKey = scriptPubKey,
            height = height,
            isCoinbase = isCoinbase,
            isConfirmed = isConfirmed,
            // A mined record does not show its lock, which stays all the same
            // (see [onWalletChangesetInstantLocks]).
            isInstantLocked = isInstantLocked || existing?.isInstantLocked == true,
            isLocked = isLocked,
            isSpent = alreadySpent || bornSpent,
            walletId = walletId,
            txid = txid,
            spendingTxid = existing?.spendingTxid,
            // A cleared row with no link has no spend to index.
            spendingInputIndex = if (clearRecovered && existing?.spendingTxid == null) {
                null
            } else {
                existing?.spendingInputIndex
            },
            accountId = existing?.accountId ?: resolvedAccountId,
            // Looked up even for a linked row: it may have been another
            // wallet's until now, and the link names this wallet's address.
            coreAddressId = coreAddressIdIfPresent(db, walletId, coreAddressId ?: existing?.coreAddressId),
            createdAt = existing?.createdAt ?: java.util.Date(),
            lastUpdated = now(),
            supersededByTxid = if (clearRecovered) null else existing?.supersededByTxid,
        )
        db.txoDao().upsert(row)
        var written = row
        // Drain any pending-input rows staged before this funding TXO
        // existed — a port of the Swift `upsertUtxo` drain
        // (PlatformWalletPersistenceHandler.swift). A spend that arrived
        // first was deferred (see onWalletChangesetTransaction); now that
        // the funding output is here, resolve the claim and clear the rows
        // so the UTXO-restore path won't hand this consumed output back to
        // Rust as spendable.
        val pending = db.documentDao().getPendingInputsByOutpoint(outpoint)
            .filter { sharedRows.counts(db, it, walletId) }
        if (pending.isNotEmpty()) {
            // A tombstone outranks every ordinary row regardless of age:
            // ordinary rows are competing *observations*, a tombstone is
            // the sweep's settled verdict that its winner consumed this
            // coin. Only this wallet's own count.
            val tombstone = pending.filter { it.isSweptTombstone }.maxByOrNull { it.createdAt }
            if (tombstone != null) {
                // A drained tombstone STAMPS, it never mints a spender
                // link: the winner need not have its own `transactions`
                // row, and a link would make the coin non-releasable
                // (the release pass frees stamped, unlinked rows) when a
                // later sweep proves the winner never took it. The
                // existing link, if any, is carried as it was.
                written = row.copy(
                    isSpent = true,
                    supersededByTxid = tombstone.spendingTxid,
                    lastUpdated = now(),
                )
                db.txoDao().upsert(written)
            } else {
                // Competing ordinary observations: a network-final spender
                // outranks a newer mempool one (its row is the settled
                // claim the link guard protects); among equals the newest
                // wins, as before (reorg / double-spend: newest wins).
                val ranked = pending.map { p -> p to db.transactionDao().getByTxid(p.spendingTxid) }
                val (chosen, spending) = ranked.maxWithOrNull(
                    compareBy<Pair<PendingInputEntity, TransactionEntity?>>(
                        { it.second?.context ?: 0 },
                        { it.first.createdAt },
                    ),
                )!!
                val spendingContext = spending?.context ?: 0
                val keepExistingLink =
                    keepSettledSpenderLink(db, row, chosen.spendingTxid, spendingContext)
                val spentInBlock = blockSpends(db, row, chosen.spendingTxid, spendingContext)
                written = linkSpender(row, chosen.spendingTxid, chosen.inputIndex, spentInBlock, keepExistingLink)
                db.txoDao().upsert(written)
            }
            for (p in pending) db.documentDao().deletePendingInput(p)
        }
        return written.isSpent
    }

    /**
     * One row of a heal page, exactly as `walletManagerTxoHealPageJson`
     * serializes it (rs-unified-sdk-jni `UtxoPageRow`, serde on that side,
     * kotlinx on this one). The contract is typed on BOTH ends so a renamed
     * or missing key fails the decode loudly instead of healing a row with a
     * defaulted owner or a zero amount into the mirror the engine reloads
     * from. The account tuple (`typeTag`…`friendIdentityId`) is the routing
     * context [findReconcileAccount] resolves the owning Room account by, so
     * every field of it is required except the DashPay identity halves,
     * which are absent on every non-DashPay account. Every other field is
     * required too: the address, the script and the engine's flags are
     * written into a healed row as given, so a missing one must not decode
     * as an empty address, an empty script or a guessed flag. [healVerdict]
     * is the engine's decision whether the store may heal the coin in
     * (`TXO_HEAL_VERDICT_*`, `platform_wallet::manager::txo_reconcile`) —
     * confirmations, maturity and well-formedness are its call, not this
     * side's.
     */
    @Serializable
    data class EngineUtxoRow(
        val typeTag: Int,
        val standardTag: Int,
        val index: Int,
        val registrationIndex: Int,
        val keyClass: Int,
        val userIdentityId: String? = null,
        val friendIdentityId: String? = null,
        val txid: String,
        val vout: Int,
        val amount: Long,
        val address: String,
        val scriptHex: String,
        val height: Int,
        /** The engine's own flags for the coin. Stamped onto a healed row
         *  as given: guessing them (a coinbase row filed as non-coinbase)
         *  would misstate maturity in the mirror the engine reloads from. */
        val isConfirmed: Boolean,
        val isInstantlocked: Boolean,
        val isCoinbase: Boolean,
        val isLocked: Boolean,
        val healVerdict: Int,
    )

    /**
     * One store row handed to `walletManagerTxoReconcileClassifyOutpoints`:
     * the account tuple the STORE files the coin under, its outpoint, and
     * the script the store recorded for it. The account and script are the
     * store's claim — the engine checks both against its own pools rather
     * than trusting them, which is why a bare outpoint cannot ask the
     * question. Serialized against the same field names the Rust
     * `OutpointQuery` deserializes.
     *
     * Only the identity halves have defaults. The Rust tuple requires every
     * other account field, and kotlinx's default `Json` omits a property
     * equal to its default — so a defaulted `standardTag`/`index`/… went
     * out missing for the common BIP44 account-0 row and the native side
     * rejected the whole batch.
     */
    @Serializable
    data class OutpointQuery(
        val typeTag: Int,
        val standardTag: Int,
        val index: Int,
        val registrationIndex: Int,
        val keyClass: Int,
        val userIdentityId: String? = null,
        val friendIdentityId: String? = null,
        val txid: String,
        val vout: Int,
        val scriptHex: String,
    )

    /**
     * One heal page: the rows, whether more pages follow, and whether the
     * run had already used its page budget (`budgetSpent`), in which case
     * nothing was read. The page carries no cursor: the native reconciler
     * keeps the run's place and moves it past a page only once the page is
     * reported applied.
     *
     * All three keys are required: a missing `hasMore` would read as the
     * last page and end the heal walk early, leaving later engine coins
     * unrepaired, and a missing `budgetSpent` would read a budget stop as an
     * empty last page. A budget-spent page that carries rows, or says more
     * follow, fails the decode too: it would be a read the native side says
     * it did not make.
     */
    @Serializable
    data class EngineUtxoPage(
        val utxos: List<EngineUtxoRow>,
        val hasMore: Boolean,
        val budgetSpent: Boolean,
    ) {
        init {
            require(!budgetSpent || (utxos.isEmpty() && !hasMore)) {
                "an inventory page past the run's budget carries a read"
            }
        }
    }

    /**
     * Where one [reconcileTxos] run starts, as the native reconciler decides
     * it from the wallet's checkpoint when it grants the run's claim
     * (`walletManagerTxoReconcileBegin`'s `TXO_RECONCILE_START_*`). The
     * checkpoint is native: it moves only past a page the host reported
     * applied, a fresh process starts a new cycle, and the wallet's removal
     * drops it.
     */
    sealed class TxoReconcileStart {
        /** A new cycle: the heal pass from the engine's first page, then
         *  the classify pass from the store's first row. */
        object NewCycle : TxoReconcileStart()

        /** The heal pass, where the wallet's last run stopped. The native
         *  reconciler keeps that place, so nothing is passed here. */
        object HealResumed : TxoReconcileStart()

        /** Straight to the classify pass, at the first unspent row after
         *  the store cursor [after]: the bytes an earlier run reported with
         *  its last applied classify page (empty: the first row). */
        class Classify(val after: ByteArray) : TxoReconcileStart()
    }

    /**
     * One classification, as [TxoReconcileEngine.classify] returns it: one
     * verdict byte per query, positionally, or [budgetSpent] when the run
     * had already used its page budget, in which case nothing was
     * classified or held and [classes] means nothing.
     */
    class OutpointVerdicts(val classes: ByteArray, val budgetSpent: Boolean = false)

    /**
     * The engine side of one claimed [reconcileTxos] run — the Kotlin twin
     * of Swift's `CoreTxoReconcileEngine`. Every decision is the engine's
     * (`platform_wallet::manager::txo_reconcile`): which coins may be
     * healed, which rows are proven spent, how many pages the run may read,
     * where its next page starts and how often a stale page is classified
     * again. The manager implements it over the native calls; tests over a
     * fake.
     *
     * [healPage] and [classify] answer under a read guard on the engine's
     * wallet lock that stays held until [releaseVerdicts], so the page is
     * written before any fork can move the engine past it. Neither may be
     * called inside [callbackExclusion] or from a persistence callback, and
     * [healPageApplied], [classifyPageApplied] and the next read resolve the
     * native manager handle, so they are only ever called after
     * [releaseVerdicts]. A null answer is a failed call: the run stops and
     * counts it.
     */
    interface TxoReconcileEngine {
        /** One heal page as JSON ([EngineUtxoPage]), held. The engine keeps
         *  the run's place: the same page until it is reported applied. */
        suspend fun healPage(limit: Int): String?

        /** The heal page last read is applied. Whether the run has budget
         *  left for another page. */
        suspend fun healPageApplied(): Boolean?

        /** The verdicts on one store page's queries (JSON
         *  [OutpointQuery] array, `[]` too), held. */
        suspend fun classify(queriesJson: String): OutpointVerdicts?

        /** The store page last classified is applied; [nextAfter] is the
         *  store cursor past it, null on the store's last page. Whether the
         *  run has budget left for another page. */
        suspend fun classifyPageApplied(nextAfter: ByteArray?): Boolean?

        /** Release the guard of the last page read, if any. Never resolves
         *  the native manager handle, never waits and never suspends, so it
         *  runs in a cancelled run's `finally` as it is. */
        fun releaseVerdicts()

        /** Whether a page that came back stale for the [staleInARow]-th time
         *  in a row is classified again, or the run stops. */
        fun retryStalePage(staleInARow: Int): Boolean
    }

    /**
     * What one [reconcileTxos] run did — the Kotlin twin of Swift's
     * `CoreTxoReconcileReport` (dashpay/platform#4638). Counts only: no
     * outpoint, address or amount of an individual coin leaves the store
     * through this type or the log lines built from it.
     */
    data class TxoReconcileReport(
        // Heal pass (engine → store, insert-only).
        /** Engine inventory rows walked. */
        val engineRows: Int = 0,
        /** Engine coins the store already held. */
        val alreadyPresent: Int = 0,
        /** Engine coins inserted unspent. A non-zero value after a completed
         *  sync means a changeset failed to deliver an owned output (the
         *  CoinJoin-funded-send change-drop class), which would have become
         *  a fund-loss on the next engine reload from this store. */
        val inserted: Int = 0,
        val insertedDuffs: Long = 0,
        /** Engine coins the store lacked whose row the pending-input drain
         *  wrote spent on insert: the divergence is recorded, not repaired. */
        val healedSpent: Int = 0,
        /** Engine coins the engine's heal verdict calls immature (not
         *  confirmed, or not deep enough yet) — they age into a later run. */
        val skippedImmature: Int = 0,
        /** Engine coins whose account has no store row to file them under.
         *  Never inserted unowned: the restore loader routes by account, so
         *  an unowned row would be dropped at the next launch. */
        val skippedUnresolvedAccount: Int = 0,
        /** Engine coins whose address has no saved row under the coin's
         *  account. A cold restore rebuilds each account's address pool from
         *  the rows filed under it, so without one the coin has no derivation
         *  path and no build could sign for it. Healed by a later run once
         *  the address is persisted under that account. */
        val skippedMissingAddress: Int = 0,
        /** Engine coins the engine's heal verdict calls invalid, or whose
         *  fields this store could not decode (a txid that is not 32 bytes
         *  of hex, a malformed script or identity half). */
        val skippedInvalid: Int = 0,
        // Classify pass (store → engine, flip-only).
        /** Unspent store rows of this wallet handed to the engine. */
        val storeRows: Int = 0,
        /** Store rows the engine reported unspent — consistent. */
        val unspent: Int = 0,
        /** Store rows marked spent on the engine's positive
         *  [OUTPOINT_CLASS_KNOWN_UNCREDITED] verdict. */
        val flipped: Int = 0,
        val flippedDuffs: Long = 0,
        /** Store rows the engine has no opinion about — left untouched. A
         *  watch-only DIP-15 contact row is one: the engine gives a
         *  contact's coin no verdict. */
        val unknown: Int = 0,
        /** Store rows filed under an account that does not monitor their
         *  script — left untouched, reported. */
        val notOwned: Int = 0,
        /** Unspent store rows whose owning account resolves through neither
         *  the explicit link nor the address projection. They carry no claim
         *  for the engine to check, so they are counted, not asked about. */
        val unresolvedAccount: Int = 0,
        // Run shape.
        /** Pages classified again because a persistence round committed
         *  between their read and their apply, or was still open at it. */
        val staleRetries: Int = 0,
        /** Engine calls that failed (an inventory page, the first one
         *  included, a classification batch, or a page's applied report);
         *  the run stops at the first. */
        val transportFailures: Int = 0,
        /** Store steps that failed and rolled back; the run stops at the first. */
        val storeFailures: Int = 0,
        /**
         * `false` when the run stopped before the end of the classify pass:
         * cancelled, a failed read or write, too many stale pages, or the
         * page budget ([stoppedOnBudget]). What landed before the stop stays.
         *
         * A budget stop is not a fault, but it still reads `false`, for two
         * reasons. The summary line calls a run with `completed` and zero
         * [mutations] "mirror consistent", and a run that stopped on its
         * budget has not looked at the rest of the inventory, so it cannot
         * say that. And Swift's `completed` is `false` for every run that
         * stopped before the end, whatever the cause. Read [stoppedOnBudget]
         * to tell the budget stop apart from a failure.
         *
         * `true` means this run reached the end of the cycle. For a run that
         * [resumedFromCheckpoint], that is the end of the part an earlier
         * run left over, not a walk of the whole inventory in this run.
         */
        val completed: Boolean = true,
        /** The run used the page budget the engine gives one run before the
         *  end of the cycle and stopped cleanly between pages. The wallet's
         *  next run picks up at the first page this one did not apply;
         *  [completed] is `false`. */
        val stoppedOnBudget: Boolean = false,
        /** The run picked up where an earlier run of this wallet stopped,
         *  rather than at the first heal page. Its counts cover only the
         *  pages it walked itself. */
        val resumedFromCheckpoint: Boolean = false,
    ) {
        /** Rows this run wrote: healed, flipped, and healed rows the drain
         *  wrote spent on insert — the last is a divergence recorded, not
         *  repaired, but it is a row the store did not have before. */
        val mutations: Int get() = inserted + healedSpent + flipped

        /** The counts of this report and [other] added together; the
         *  run-shape flags ([completed], [stoppedOnBudget],
         *  [resumedFromCheckpoint]) stay this report's. */
        internal operator fun plus(other: TxoReconcileReport) = copy(
            engineRows = engineRows + other.engineRows,
            alreadyPresent = alreadyPresent + other.alreadyPresent,
            inserted = inserted + other.inserted,
            insertedDuffs = insertedDuffs + other.insertedDuffs,
            healedSpent = healedSpent + other.healedSpent,
            skippedImmature = skippedImmature + other.skippedImmature,
            skippedUnresolvedAccount = skippedUnresolvedAccount + other.skippedUnresolvedAccount,
            skippedMissingAddress = skippedMissingAddress + other.skippedMissingAddress,
            skippedInvalid = skippedInvalid + other.skippedInvalid,
            storeRows = storeRows + other.storeRows,
            unspent = unspent + other.unspent,
            flipped = flipped + other.flipped,
            flippedDuffs = flippedDuffs + other.flippedDuffs,
            unknown = unknown + other.unknown,
            notOwned = notOwned + other.notOwned,
            unresolvedAccount = unresolvedAccount + other.unresolvedAccount,
            staleRetries = staleRetries + other.staleRetries,
            transportFailures = transportFailures + other.transportFailures,
            storeFailures = storeFailures + other.storeFailures,
        )
    }

    /** The report of a [reconcileTxos] run while it is in flight. */
    private class ReconcileTally(resumedFromCheckpoint: Boolean) {
        /** `completed` is set only where the classify pass reaches the
         *  store's last page; every other exit leaves the run incomplete. */
        var report = TxoReconcileReport(completed = false, resumedFromCheckpoint = resumedFromCheckpoint)

        operator fun plusAssign(counts: TxoReconcileReport) {
            report += counts
        }

        /** The engine said the run's budget is spent: it stops cleanly
         *  between pages. */
        fun stopOnBudget() {
            report = report.copy(stoppedOnBudget = true)
        }

        /** An engine call failed: the run stops and says so. */
        fun stopOnTransport() {
            this += TxoReconcileReport(transportFailures = 1)
        }
    }

    /**
     * What one heal or classify store step wrote: its [counts], merged into
     * the run only once the step commits, and the rows to log then, each
     * with its action. [stale] is a classify step that wrote nothing because
     * a round committed between the page's read and its apply, or one is
     * open at the apply: the page is classified again.
     */
    private class StoreStepResult(
        val counts: TxoReconcileReport,
        val logged: List<Pair<String, ByteArray>> = emptyList(),
        val stale: Boolean = false,
    )

    /**
     * One page of the wallet's unspent store rows for the classify pass:
     * the rows the engine is asked about with their queries, what the page
     * set aside, the cursor to continue from, and [committedRoundGeneration]
     * as read together with the rows.
     */
    private class UnspentPage(
        val rows: List<TxoEntity>,
        val queries: List<OutpointQuery>,
        /** Rows the page read before setting any aside. */
        val fetched: Int,
        val lastOutpoint: ByteArray?,
        val unresolvedAccount: Int,
        val generation: Long,
    )

    /**
     * Reconcile the Room `txos` mirror against the engine — the Kotlin port
     * of Swift's `runCoreTxoReconcile` (dashpay/platform#4638 Part 2), for
     * one run the native reconciler has granted ([start] is where it says
     * the run begins). The mirror is write-behind and is itself the source
     * the engine is restored from at every launch ([buildUtxoRestoreData]
     * hands back every `isSpent = 0` row), so two failure classes outlive a
     * full scan: a coin the engine credited whose row the store never got
     * (the job-flower 106.43→86.33 restart drop — rescan dropping the change
     * outputs of CoinJoin-funded sends), and a row the store holds unspent
     * for a coin the engine never credited (rust-dashcore#992: the spender
     * had no wallet-owned output and was discarded before the coin was
     * known). The restore hands the second back, and the engine shows a
     * balance it had just corrected (dashpay/platform#4575). This repairs
     * exactly what positive evidence supports:
     *
     *  * [healMissingTxos] pages the ENGINE ([TxoReconcileEngine.healPage])
     *    and inserts each coin the store lacks that the engine's verdict
     *    calls eligible, whose owning account the store resolves, and whose
     *    address the store has a saved row for under that account.
     *  * [classifyStoreRows] pages the wallet's UNSPENT store rows and asks
     *    the engine about each page ([TxoReconcileEngine.classify]). Only
     *    [OUTPOINT_CLASS_KNOWN_UNCREDITED] — the owning account recorded the
     *    funding transaction, owns the script, does not hold the coin, AND a
     *    funds account holds a record spending it in a block the wallet's
     *    ChainLock covers — marks a row spent.
     *
     * Every decision is the engine's: which coins may be healed, which rows
     * to flip, how many pages one run reads, where the run's next page
     * starts and how often a stale page is classified again — and the
     * DIP-15 contact exclusion: the engine never offers a contact's coin to
     * heal and gives a contact's row no verdict. This side pages its store,
     * resolves owners, applies the host-side checks (the address row, the
     * round fences) and writes.
     *
     * It never deletes a row, never un-marks a spent row, and never acts on
     * absence alone. It is idempotent (a consistent store yields a report
     * with zero [TxoReconcileReport.mutations]) and bounded in both
     * directions: each page bounds memory, and the engine's page budget
     * bounds the work of one run — anyone can send dust to a watched
     * address, so a run that always walked the whole inventory would let a
     * remote party decide how much a phone does on every automatic run.
     *
     * Each page goes: engine read (held), store step, guard released, then —
     * only when the step committed or there was nothing to write — the page
     * reported applied, whose answer says whether the run may read another.
     * A page that failed, came back stale, was cancelled or did not decode is
     * never reported, so the engine serves it again (to this run or the
     * wallet's next). The run stops cleanly between pages when a read comes
     * back budget-spent or a report leaves no budget before the cycle's end
     * ([TxoReconcileReport.stoppedOnBudget]); the classify pass's last store
     * page is reported with no cursor, which ends the cycle.
     *
     * Lock order, the engine's own: the native handle registry (read only
     * transiently, inside one native call), the engine's wallet lock (held
     * for reading from a page's read until [TxoReconcileEngine.releaseVerdicts]),
     * [callbackExclusion], the Room transaction. The engine calls the
     * persistence callbacks — which take [callbackExclusion] — while it holds
     * its wallet lock for writing, so every engine read happens OUTSIDE
     * [callbackExclusion] and never from a callback, and each page's guard is
     * released after its store step has let go of [callbackExclusion] and
     * before anything resolves the manager handle again. The guard is
     * released on every path out of a page — a committed step, a stale
     * page, a failed or cancelled step, an exception — in a `finally`.
     *
     * Every store step runs under [callbackExclusion], one Room transaction
     * each, after re-checking [isCancelled]: the manager bumps its epoch on
     * close and on wallet deletion, and the run stops between pages,
     * reporting `completed = false`. A page that does not decode as an
     * [EngineUtxoPage] is a contract violation between the JNI emitter and
     * this reader, and it throws (the guard released first) rather than
     * being absorbed.
     *
     * `netAmount` is never repaired: a record born blind to one of its own
     * outputs persisted a net short by exactly that output's value, but the
     * record may equally have been corrected already by a callback racing
     * this run, and blind addition double-credits.
     *
     * Logs one summary line of counts per run (see [logReconcileSummary]).
     * Must NOT be called from the handler's own [dispatcher] (it takes
     * [callbackExclusion] and runs Room transactions).
     */
    suspend fun reconcileTxos(
        walletId: ByteArray,
        start: TxoReconcileStart,
        engine: TxoReconcileEngine,
        pageSize: Int = TXO_RECONCILE_PAGE_SIZE,
        isCancelled: () -> Boolean = { false },
    ): TxoReconcileReport {
        val limit = pageSize.coerceAtLeast(1)
        val walletRef = logReference(walletId)
        val tally = ReconcileTally(resumedFromCheckpoint = start != TxoReconcileStart.NewCycle)
        val healDone = when (start) {
            // The heal pass of this cycle already reached its end.
            is TxoReconcileStart.Classify -> true
            // A resumed heal pass needs nothing from here: the engine
            // serves the page after the last one reported applied.
            TxoReconcileStart.NewCycle, TxoReconcileStart.HealResumed ->
                healMissingTxos(walletId, limit, isCancelled, engine, tally, walletRef)
        }
        if (healDone) {
            classifyStoreRows(walletId, classifyStartCursor(start), limit, isCancelled, engine, tally, walletRef)
        }
        val report = tally.report
        logReconcileSummary(report, walletRef)
        return report
    }

    /**
     * The outpoint the classify pass starts after: the store cursor the
     * engine handed back for a [TxoReconcileStart.Classify] start, or the
     * empty BLOB, which sorts before every real outpoint (the first row).
     * The cursor is this side's own — a 36-byte outpoint it reported with
     * an applied page — so anything else (an engine that kept none, or a
     * cursor from a build that paged differently) starts at the first row:
     * the passes are idempotent, so walking a few rows again costs only
     * the walk.
     */
    private fun classifyStartCursor(start: TxoReconcileStart): ByteArray =
        (start as? TxoReconcileStart.Classify)?.after?.takeIf { it.size == OUTPOINT_BYTES } ?: ByteArray(0)

    /**
     * Report the page just applied, after its guard was released (the call
     * resolves the native manager handle). Returns whether the run may read
     * another page, or null when it must stop: cancelled (the page is left
     * unreported, so the engine serves it again; its step is idempotent),
     * or the report failed (counted).
     */
    private suspend fun reportPageApplied(
        tally: ReconcileTally,
        isCancelled: () -> Boolean,
        applied: suspend () -> Boolean?,
    ): Boolean? {
        if (isCancelled()) return null
        return applied() ?: run {
            tally.stopOnTransport()
            null
        }
    }

    /**
     * Heal pass of [reconcileTxos]: one engine page at a time, one store
     * step each. Each page is read OUTSIDE the exclusion lock — the read is
     * a native call into the engine, and the lock exists to keep changeset
     * callbacks out of our writes, not out of the engine. Returns whether
     * the run may go on to the classify pass: the inventory's end was
     * reached with budget left.
     *
     * The engine answers each page under a read guard on its wallet lock
     * and keeps it until [TxoReconcileEngine.releaseVerdicts]: a fork that
     * truncated the engine between the read and the write would leave a
     * healed row unspent in the store for a coin the engine no longer owns —
     * the classify pass answers unknown for it and leaves it, and the next
     * launch restores it as spendable. The guard is released in a `finally`,
     * after the page's step, before the page is reported applied.
     */
    private suspend fun healMissingTxos(
        walletId: ByteArray,
        limit: Int,
        isCancelled: () -> Boolean,
        engine: TxoReconcileEngine,
        tally: ReconcileTally,
        walletRef: String,
    ): Boolean {
        while (true) {
            if (isCancelled()) return false
            val page = try {
                val pageJson = engine.healPage(limit)
                if (pageJson == null) {
                    // The transport died. Everything already applied stands
                    // (insert-only, idempotent); the rest waits for the next run.
                    tally.stopOnTransport()
                    return false
                }
                // Strict decode: an unknown key, a missing required field or a
                // mistyped value throws — the row would otherwise be healed with
                // a defaulted owner or a zero amount.
                val page = decodeEngineUtxoPage(pageJson)
                if (page.budgetSpent) {
                    // Nothing read, nothing held: the wallet's next run picks
                    // up at this page.
                    tally.stopOnBudget()
                    return false
                }
                if (page.utxos.isNotEmpty()) {
                    val healed = reconcileStoreStep(tally, walletRef, "heal", isCancelled) {
                        database.withTransaction { healEngineRows(walletId, page.utxos) }
                    } ?: return false
                    commitStoreStep(tally, healed, walletRef)
                }
                // Counted once the page's step is done, as Swift counts it.
                tally += TxoReconcileReport(engineRows = page.utxos.size)
                page
            } finally {
                engine.releaseVerdicts()
            }
            // The page is applied and its guard released: report it, so the
            // next page, and the wallet's next run if this one stops here,
            // starts after it.
            val budgetLeft = reportPageApplied(tally, isCancelled) { engine.healPageApplied() } ?: return false
            if (!budgetLeft) {
                // After the pass's last page too: the engine moved the
                // wallet's next run on to the classify pass, which waits
                // for it.
                tally.stopOnBudget()
                return false
            }
            // The engine reports no more on an empty page.
            if (!page.hasMore) return true
        }
    }

    /**
     * Merge a committed store step into the run, then log its rows — only
     * now, so a rolled-back step never claims a row it did not write.
     */
    private fun commitStoreStep(tally: ReconcileTally, step: StoreStepResult, walletRef: String) {
        tally += step.counts
        for ((action, outpoint) in step.logged) logReconcileItem(action, outpoint, walletRef)
    }

    /**
     * Apply one engine inventory page to the store (inside the caller's
     * exclusion lock and Room transaction) — Swift's
     * `reconcileHealMissingTxos`. Each row is judged in its order:
     *
     *  1. fields this store cannot decode (txid not 32 bytes of hex, a
     *     malformed script or identity half), or the engine's
     *     [TXO_HEAL_VERDICT_INVALID] (no script or no address), or a verdict
     *     this build does not know → invalid;
     *  2. the engine's [TXO_HEAL_VERDICT_IMMATURE] (not confirmed, or not
     *     deep enough at the run's tip — a fresh coin can still reorg or,
     *     for coinbase, be immature) → immature; it ages into a later run;
     *  3. the store already holds the outpoint → already present;
     *  4. the seven-field account tuple names no store account → unresolved,
     *     NOT inserted: the restore loader routes by account, and an unowned
     *     row would be dropped at the next launch, recreating the loss;
     *  5. the address has no saved `core_addresses` row filed under that
     *     account → missing address, NOT inserted: a cold restore rebuilds
     *     each account's address pool from the rows filed under it, so the
     *     coin would come back into the balance with no derivation path and
     *     no build could sign for it. A later run heals it once the address
     *     is persisted under the account.
     *
     * The engine never offers a watch-only DIP-15 contact coin (the
     * contact's money, not this wallet's), so there is no contact check
     * here. The store is read in bulk, before any row is written: one
     * presence query for the page's eligible rows, one account lookup per
     * distinct tuple, and one address query for the rows the store lacks
     * whose account resolves. Nothing a heal writes changes an account or an
     * address row, and a row the page itself inserted counts as present for
     * a later row on the same outpoint, so every row gets the answer it
     * would get read one at a time.
     *
     * A row that passes is inserted through [upsertUtxoRow] — the changeset
     * path's own insert, so both writers honour the same rules (stub parent
     * transaction, account stamp, address link, pending-input drain) — with
     * `isConfirmed = true` (an eligible coin is engine-confirmed) and the
     * engine's other flags as given. A row the drain wrote spent on the spot
     * is counted as [TxoReconcileReport.healedSpent]: the engine holds the
     * coin and the store now says spent, which is not a repair of the
     * divergence the engine reported.
     */
    private suspend fun healEngineRows(walletId: ByteArray, rows: List<EngineUtxoRow>): StoreStepResult {
        var counts = TxoReconcileReport()
        // Steps 1 and 2: what the row says and what the engine says of it.
        val eligible = ArrayList<HealCandidate>(rows.size)
        for (row in rows) {
            val candidate = HealCandidate.decode(row)
            when {
                candidate == null -> counts += TxoReconcileReport(skippedInvalid = 1)
                row.healVerdict == TXO_HEAL_VERDICT_ELIGIBLE -> eligible += candidate
                row.healVerdict == TXO_HEAL_VERDICT_IMMATURE -> counts += TxoReconcileReport(skippedImmature = 1)
                // TXO_HEAL_VERDICT_INVALID, and any verdict this build does
                // not know: nothing the engine vouched for.
                else -> counts += TxoReconcileReport(skippedInvalid = 1)
            }
        }
        val present = chunkedFlatMap(eligible.map { it.outpoint }) { database.txoDao().getExistingOutpoints(it) }
            .mapTo(HashSet()) { it.toHex() }
        // The owning account of each row the store lacks, one lookup per
        // tuple; absent identity halves are the non-DashPay case.
        val accountByTuple = HashMap<HealCandidate.AccountTuple, AccountEntity?>()
        val accounts = eligible.associateWith { c ->
            if (c.outpointHex in present) {
                null
            } else {
                accountByTuple.memo(c.accountTuple) {
                    findReconcileAccount(
                        walletId, c.row.typeTag, c.row.index, c.row.standardTag, c.row.registrationIndex,
                        c.row.keyClass, c.userIdentityId ?: ByteArray(0), c.friendIdentityId ?: ByteArray(0),
                    )
                }
            }
        }
        val addressRows = chunkedFlatMap(
            eligible.filter { accounts[it] != null }.map { it.row.address }.distinct(),
        ) { database.coreAddressDao().getByAddresses(walletId, it) }.associateBy { it.address }

        val healed = ArrayList<ByteArray>()
        val healedSpent = ArrayList<ByteArray>()
        for (c in eligible) {
            if (c.outpointHex in present) {
                counts += TxoReconcileReport(alreadyPresent = 1)
                continue
            }
            val account = accounts[c]
            if (account == null) {
                counts += TxoReconcileReport(skippedUnresolvedAccount = 1)
                continue
            }
            // A cold restore rebuilds each account's address pool from the
            // rows filed under it, so an address with no row, a row with no
            // account, or a row under another account leaves the coin with
            // no derivation path: it would be restored into the balance, but
            // no build could sign for it. Leave it out until the address is
            // persisted under this account; a later run heals it.
            if (addressRows[c.row.address]?.accountId != account.id) {
                counts += TxoReconcileReport(skippedMissingAddress = 1)
                continue
            }
            val row = c.row
            val writtenSpent = upsertUtxoRow(
                database, walletId, c.txid, row.vout, row.amount, row.address, c.script, row.height,
                isCoinbase = row.isCoinbase,
                isConfirmed = true,
                isInstantLocked = row.isInstantlocked,
                isLocked = row.isLocked,
                resolvedAccountId = account.id,
            )
            present += c.outpointHex
            // netAmount is NOT mutated here. The record's net may already be
            // correct (a corrective record callback can land while its TXO
            // delivery races this run), and adding the healed amount to an
            // already-corrected net double-credits.
            if (writtenSpent) {
                // A pending-input claim or a swept tombstone already covered
                // this outpoint, so the drain wrote the row spent on the spot.
                counts += TxoReconcileReport(healedSpent = 1)
                healedSpent += c.outpoint
            } else {
                counts += TxoReconcileReport(inserted = 1, insertedDuffs = row.amount)
                healed += c.outpoint
            }
        }
        return StoreStepResult(
            counts,
            healed.map { "healed" to it } + healedSpent.map { "healed_spent" to it },
        )
    }

    /** An engine inventory row whose fields this store could decode. */
    private class HealCandidate(
        val row: EngineUtxoRow,
        val txid: ByteArray,
        val script: ByteArray,
        val userIdentityId: ByteArray?,
        val friendIdentityId: ByteArray?,
    ) {
        val outpoint = makeOutpoint(txid, row.vout)
        val outpointHex = outpoint.toHex()
        val accountTuple = AccountTuple(
            row.typeTag, row.standardTag, row.index, row.registrationIndex, row.keyClass,
            row.userIdentityId, row.friendIdentityId,
        )

        /** The seven fields an engine row names its account by. */
        data class AccountTuple(
            val typeTag: Int,
            val standardTag: Int,
            val index: Int,
            val registrationIndex: Int,
            val keyClass: Int,
            val userIdentityId: String?,
            val friendIdentityId: String?,
        )

        companion object {
            /** [row]'s fields as bytes, or null when one does not decode: a
             *  txid that is not 32 bytes of hex, a malformed script or
             *  identity half. */
            fun decode(row: EngineUtxoRow): HealCandidate? {
                val txid = row.txid.hexToByteArrayOrNull()?.takeIf { it.size == 32 } ?: return null
                val script = row.scriptHex.hexToByteArrayOrNull() ?: return null
                val user = row.userIdentityId?.let { it.hexToByteArrayOrNull() ?: return null }
                val friend = row.friendIdentityId?.let { it.hexToByteArrayOrNull() ?: return null }
                return HealCandidate(row, txid, script, user, friend)
            }
        }
    }

    /**
     * Non-creating lookup of the store account an engine row's seven-field
     * tuple names — [fetchAccount]'s match, except that an empty identity
     * column and 32 zero bytes both mean "no identity" (the account
     * registration path stores whatever the FFI handed it, the inventory
     * projects zeros), as Swift's `findAccountRow` treats them.
     */
    private suspend fun findReconcileAccount(
        walletId: ByteArray,
        accountType: Int,
        accountIndex: Int,
        standardTag: Int,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
    ): AccountEntity? = fetchAccount(
        database, walletId, accountType, accountIndex, standardTag, registrationIndex, keyClass,
        userIdentityId, friendIdentityId,
        normaliseIdentity = { if (it.isEmpty()) ByteArray(32) else it },
    )

    /**
     * Classify pass of [reconcileTxos]: the wallet's `isSpent = 0` rows, a
     * page at a time, each page asked about in one batch. Spent rows are
     * never asked about — nothing here un-marks a row, so their verdict
     * could change nothing.
     *
     * Each page is read under [callbackExclusion] together with
     * [committedRoundGeneration], classified OUTSIDE the lock under an engine
     * guard, and the verdicts are applied back under the lock in one Room
     * transaction — only if no round committed in between and none is open
     * for the wallet. A round that did may have re-credited one of the
     * page's coins, so then nothing is written, the guard is released, and
     * the same page is read and classified again (another page of the
     * budget) for as long as the engine's stale-page rule
     * ([TxoReconcileEngine.retryStalePage]) allows; then the run stops
     * incomplete. An open round counts too: it has not moved
     * [committedRoundGeneration] yet, but it may already have staged that
     * re-credit, and a flip landing first could survive it — a credited
     * re-delivery clears a spent row unless it is linked to a settled
     * spender ([hasSettledSpender], see [upsertUtxoRow]), and no later run
     * looks at a spent row again.
     *
     * Those fences see this store's rounds, not the engine, and the engine
     * can move with no round at all: dash-spv follows a fork by truncating
     * the wallet, which drops the spender and restores the coin it spent,
     * and a truncation reaches no persistence round. Flipping the row after
     * such a fork would retire a live coin for good. So the engine answers
     * under a read guard on its wallet lock, which a truncation needs for
     * writing, and keeps it until [TxoReconcileEngine.releaseVerdicts]: the
     * verdicts are applied while the spenders they name are still there.
     *
     * The walk is keyed by outpoint (`outpoint > after`, the primary-key
     * order), not by offset, so the flips themselves never disturb it: a
     * flipped row leaves the `isSpent = 0` predicate behind the cursor,
     * never ahead of it. (Swift walks by offset and has to step back by the
     * number of rows it flipped.) The same key is the store cursor the
     * engine keeps between runs: rows inserted or flipped between runs never
     * shift the rows after it.
     *
     * Every store page is classified, one with nothing to ask (an empty
     * page, or every row unresolved) too: each classification
     * is one page of the run's budget, and it names the page
     * [TxoReconcileEngine.classifyPageApplied] reports. A page is reported
     * once its flips committed (or it had none to write) and its guard is
     * released, with its last outpoint as the cursor (36 bytes, within the
     * engine's store-cursor bound); the store's last page — a short one — is
     * reported with no cursor, which ends the cycle. A stale page is not
     * reported.
     *
     * A page's rows count toward the run once, unless the page is handed
     * back unwalked — a budget-spent read, or a stale page classified
     * again; every other exit keeps the page counted.
     */
    private suspend fun classifyStoreRows(
        walletId: ByteArray,
        from: ByteArray,
        limit: Int,
        isCancelled: () -> Boolean,
        engine: TxoReconcileEngine,
        tally: ReconcileTally,
        walletRef: String,
    ) {
        var after = from
        var staleInARow = 0
        while (true) {
            if (isCancelled()) return
            val page = reconcileStoreStep(tally, walletRef, "unspent_page", isCancelled) {
                readUnspentPage(walletId, after, limit)
            } ?: return

            // The engine guard is held from the classification to the
            // `finally`, across the apply only — see above.
            var handedBack = false
            try {
                val answer = engine.classify(encodeOutpointQueries(page.queries))
                if (answer == null) {
                    // No verdicts, no classification: stop rather than guess.
                    tally.stopOnTransport()
                    return
                }
                if (answer.budgetSpent) {
                    // Nothing classified, nothing held: this run walked none
                    // of the page, and the wallet's next run reads it.
                    handedBack = true
                    tally.stopOnBudget()
                    return
                }
                if (answer.classes.size != page.rows.size) {
                    tally.stopOnTransport()
                    return
                }
                if (page.rows.isNotEmpty()) {
                    val applied = reconcileStoreStep(tally, walletRef, "flip", isCancelled) {
                        if (committedRoundGeneration != page.generation || openRound(walletId) != null) {
                            StoreStepResult(TxoReconcileReport(), stale = true)
                        } else {
                            database.withTransaction { applyEngineClasses(page.rows, answer.classes) }
                        }
                    } ?: return
                    if (applied.stale) {
                        staleInARow++
                        tally += TxoReconcileReport(staleRetries = 1)
                        if (!engine.retryStalePage(staleInARow)) return
                        // Same cursor, not reported: nothing was written, so
                        // the page is read again and classified against the
                        // store as it is now.
                        handedBack = true
                        continue
                    }
                    commitStoreStep(tally, applied, walletRef)
                }
            } finally {
                if (!handedBack) {
                    tally += TxoReconcileReport(storeRows = page.rows.size, unresolvedAccount = page.unresolvedAccount)
                }
                engine.releaseVerdicts()
            }
            staleInARow = 0
            // The page is applied and its guard released: report it. A short
            // page is the store's last, reported with no cursor: the cycle is
            // over and the wallet's next run starts at the heal pass again.
            val next = if (page.fetched < limit) null else page.lastOutpoint
            val budgetLeft = reportPageApplied(tally, isCancelled) { engine.classifyPageApplied(next) } ?: return
            if (next == null) {
                tally.report = tally.report.copy(completed = true)
                return
            }
            if (!budgetLeft) {
                tally.stopOnBudget()
                return
            }
            after = next
        }
    }

    /**
     * Read half of one classify step (inside the caller's exclusion lock):
     * one page of the wallet's unspent rows from [after], and the query the
     * engine classifies each by — the account tuple the STORE files the
     * coin under and the script it recorded. Those are the store's claim;
     * the engine checks both against its own pools rather than trusting
     * them, which is why a row whose owning account cannot be resolved is
     * counted rather than asked about, and why a bare outpoint cannot ask
     * the question. A row still mid-insert (no 32-byte txid) is not
     * classifiable at all.
     *
     * A watch-only DIP-15 contact row is asked about like any other: the
     * engine gives a contact's coin no verdict, so it is never flipped.
     */
    private suspend fun readUnspentPage(walletId: ByteArray, after: ByteArray, limit: Int): UnspentPage {
        val fetched = database.txoDao().pageUnspentByWallet(walletId, after, limit)
        val rows = ArrayList<TxoEntity>(fetched.size)
        val queries = ArrayList<OutpointQuery>(fetched.size)
        var unresolvedAccount = 0
        val accountByAddress = HashMap<String, AccountEntity?>()
        val accountById = HashMap<Long, AccountEntity?>()
        for (row in fetched) {
            val txid = row.txid
            if (txid == null || txid.size != 32 || row.outpoint.size != OUTPOINT_BYTES) continue
            val owner = resolveTxoOwnerAccount(row, accountByAddress, accountById)
            if (owner == null) {
                unresolvedAccount++
                continue
            }
            rows.add(row)
            queries.add(outpointQueryFor(owner, txid, row.vout, row.scriptPubKey))
        }
        return UnspentPage(
            rows = rows,
            queries = queries,
            fetched = fetched.size,
            lastOutpoint = fetched.lastOrNull()?.outpoint,
            unresolvedAccount = unresolvedAccount,
            generation = committedRoundGeneration,
        )
    }

    /**
     * Owning Room account of a `txos` row — the one resolution the restore
     * loader ([buildUtxoRestoreData]) and the reconcile ([readUnspentPage])
     * share, so every row the loader hands back to Rust is a row the
     * reconcile can ask the engine about. The explicit link first, then the
     * address projection production writes use, keyed by the row's own
     * address: [upsertUtxoRow] leaves `coreAddressId` null when the address
     * row is not there yet, and the address-pool callback that inserts it
     * later does not backfill the TXO, so `coreAddressId` alone misses rows
     * the loader restores. [accountByAddress] and [accountById] memoise
     * the address leg and the account reads across one walk of one wallet (its
     * coins cluster on few addresses and accounts). The screens' queries use
     * the same rule in SQL (`ACCOUNT_OWNS_TXO` in `TxoDao.kt`).
     */
    private suspend fun resolveTxoOwnerAccount(
        txo: TxoEntity,
        accountByAddress: MutableMap<String, AccountEntity?>,
        accountById: MutableMap<Long, AccountEntity?>,
    ): AccountEntity? {
        suspend fun account(id: Long) = accountById.memo(id) { database.accountDao().getById(id) }
        txo.accountId?.let { id -> account(id)?.let { return it } }
        val address = txo.coreAddressId ?: txo.address.takeIf { it.isNotEmpty() } ?: return null
        return accountByAddress.memo(address) {
            database.coreAddressDao().getByAddress(txo.walletId, address)?.accountId?.let { account(it) }
        }
    }

    /**
     * Write half of one classify step (inside the caller's exclusion lock
     * and Room transaction, the generation already checked): apply the
     * engine's verdicts to the rows they were asked about. Only
     * [OUTPOINT_CLASS_KNOWN_UNCREDITED] writes — the row is marked spent
     * with no spender link (the spender may never have been recorded —
     * rust-dashcore#992), its `lastUpdated` bumped, and every pending-input
     * row on the outpoint dropped (Swift's `removePendingInputs`), so a
     * claim on a settled coin does not linger. `isSpent` is monotonic: a
     * row already spent, or gone, by now is stale and left alone (the
     * spent-mark matches only an unspent row). Unspent, unknown and
     * not-owned verdicts are counted, never acted on: absence of a coin from
     * the engine proves nothing.
     */
    private suspend fun applyEngineClasses(rows: List<TxoEntity>, verdicts: ByteArray): StoreStepResult {
        var counts = TxoReconcileReport()
        val flipped = ArrayList<ByteArray>()
        for ((i, row) in rows.withIndex()) {
            counts += when (verdicts[i]) {
                OUTPOINT_CLASS_UNSPENT -> TxoReconcileReport(unspent = 1)
                OUTPOINT_CLASS_NOT_OWNED -> TxoReconcileReport(notOwned = 1)
                OUTPOINT_CLASS_KNOWN_UNCREDITED -> {
                    // A row already spent, or gone, changed under the walk.
                    if (database.txoDao().markSpentByOutpoint(row.outpoint, now()) == 0) continue
                    flipped += row.outpoint
                    TxoReconcileReport(flipped = 1, flippedDuffs = row.amount)
                }
                // 0 (unknown), and any code this build does not know: the
                // engine has no opinion. After a restart its finalized set
                // is empty, so this is the ordinary answer rather than the
                // alarming one.
                else -> TxoReconcileReport(unknown = 1)
            }
        }
        chunked(flipped) { database.documentDao().deletePendingInputsByOutpoints(it) }
        return StoreStepResult(counts, flipped.map { "flipped_spent" to it })
    }

    /**
     * Run one reconcile store step under [callbackExclusion], so no
     * changeset round commits inside it. Returns null when the run must
     * stop — cancelled, or failed.
     * Cancellation is re-checked UNDER the lock: wallet deletion bumps the
     * manager's epoch before it takes the lock for its cascade, so a step
     * that gets the lock after the cascade writes nothing for the deleted
     * wallet. A step that throws rolled back its Room transaction, so
     * nothing it staged survives; it is logged by operation and exception
     * type only.
     */
    private suspend fun <T : Any> reconcileStoreStep(
        tally: ReconcileTally,
        walletRef: String,
        operation: String,
        isCancelled: () -> Boolean,
        step: suspend () -> T,
    ): T? =
        txoReconcileOrNull(
            onFailure = { message ->
                tally += TxoReconcileReport(storeFailures = 1)
                Log.e(TAG, message)
            },
            what = "store step failed operation=$operation",
            walletRef = walletRef,
        ) {
            callbackExclusion.withLock { if (isCancelled()) null else step() }
        }

    /** One line per healed / healed-spent / flipped row: the action and
     *  keyed references only ([logReference]) — never the outpoint,
     *  address or amount. */
    private fun logReconcileItem(action: String, outpoint: ByteArray, walletRef: String) {
        Log.i(TAG, "txos reconcile: item action=$action outpoint=${logReference(outpoint)} wallet=$walletRef")
    }

    /**
     * The one summary line per run: counts, `completed`, the budget and
     * resume flags, and the wallet's reference digest. No amount: the report's duff totals stay with the
     * host, since a logged total would expose the wallet's activity in
     * value to logcat and anything that collects it. A completed run with
     * zero mutations starts with `txos reconcile: mirror consistent`; a run
     * that stopped on its budget with zero mutations starts with
     * `txos reconcile: page budget used`; anything else is a warning.
     * Device tooling greps for `txos reconcile`.
     */
    private fun logReconcileSummary(report: TxoReconcileReport, walletRef: String) {
        val counts = "engineRows=${report.engineRows} storeRows=${report.storeRows} " +
            "inserted=${report.inserted} healedSpent=${report.healedSpent} " +
            "flipped=${report.flipped} " +
            "alreadyPresent=${report.alreadyPresent} unspent=${report.unspent} " +
            "unknown=${report.unknown} notOwned=${report.notOwned} " +
            "skippedImmature=${report.skippedImmature} " +
            "skippedUnresolvedAccount=${report.skippedUnresolvedAccount} " +
            "skippedMissingAddress=${report.skippedMissingAddress} " +
            "skippedInvalid=${report.skippedInvalid} " +
            "unresolvedAccount=${report.unresolvedAccount} staleRetries=${report.staleRetries} " +
            "transportFailures=${report.transportFailures} storeFailures=${report.storeFailures} " +
            "completed=${report.completed} stoppedOnBudget=${report.stoppedOnBudget} " +
            "resumedFromCheckpoint=${report.resumedFromCheckpoint} wallet=$walletRef"
        when {
            report.completed && report.mutations == 0 ->
                Log.i(TAG, "txos reconcile: mirror consistent ($counts)")
            // The budget stop is the expected shape for a large inventory:
            // nothing found so far, and the next run carries on. A failed
            // read or write stops the run before the budget can, so a
            // budget stop never hides one.
            report.stoppedOnBudget && report.mutations == 0 ->
                Log.i(TAG, "txos reconcile: page budget used, resuming next run ($counts)")
            else -> Log.w(TAG, "txos reconcile: $counts")
        }
    }

    override fun onWalletChangesetUtxoSpent(
        walletId: ByteArray,
        txid: ByteArray,
        vout: Int,
        spendingTxid: ByteArray,
    ): Int = guarded {
        stage(walletId) { db ->
            val outpoint = makeOutpoint(txid, vout)
            val txo = db.txoDao().getByOutpoint(outpoint) ?: return@stage
            // Port of Swift `markUtxoSpent`
            // (PlatformWalletPersistenceHandler.swift), through the same link
            // writer as `onWalletChangesetTransaction` ([linkSpender]): the
            // link is guarded by [keepSettledSpenderLink] and `isSpent` is
            // monotonic — an
            // arrival that is not in-block never lowers a flag a block, a
            // sweep stamp, or a healed asset-lock spend already set. This
            // channel IS reachable with a conflicting spender:
            // `buildUtxoRestoreData` deliberately restores rows whose
            // spender is IS-locked (context 1), so a later conflicting
            // `utxos_spent` for that outpoint arrives here, and the guard is
            // the only thing stopping an in-block usurper from stealing the
            // settled link. A spender with no row yet cannot be linked (the
            // FK forbids it) — the record channel links it when its record
            // lands.
            val spending = db.transactionDao().getByTxid(spendingTxid)
            val keepExistingLink =
                spending == null || keepSettledSpenderLink(db, txo, spendingTxid, spending.context)
            db.txoDao().upsert(
                linkSpender(
                    txo,
                    spendingTxid,
                    // This channel carries no vin index; a link it moves starts unindexed.
                    inputIndex = null,
                    spentInBlock = spending != null &&
                        blockSpends(db, txo, spendingTxid, spending.context, recorder = walletId),
                    keepExistingLink = keepExistingLink,
                ),
            )
        }
        0
    }

    override fun onWalletChangesetAccountEnd(walletId: ByteArray, accountIndex: Int): Int = 0

    /**
     * The one place a spender link and `isSpent` are decided, shared by the
     * record channel, the `utxos_spent` channel and the ordinary pending
     * drain. `isSpent` is monotonic on every channel:
     * `existing || spentInBlock || stamped` — a block the coin's own wallet
     * can believe flips it ([blockSpends]), a sweep
     * stamp keeps it, and no lower-context arrival lowers it. In-block
     * evidence counts even when the link is refused ([keepExistingLink]):
     * the coin is provably consumed whichever spender is attributed. The
     * link itself moves to [spender] unless the existing one is kept; a
     * stamped, unlinked row adopts the new link and keeps its stamp.
     */
    private fun linkSpender(
        txo: TxoEntity,
        spender: ByteArray,
        inputIndex: Int?,
        spentInBlock: Boolean,
        keepExistingLink: Boolean,
    ): TxoEntity =
        txo.copy(
            isSpent = txo.isSpent || spentInBlock || txo.supersededByTxid != null,
            spendingTxid = if (keepExistingLink) txo.spendingTxid else spender,
            spendingInputIndex = if (keepExistingLink) txo.spendingInputIndex else inputIndex,
            lastUpdated = now(),
        )

    /**
     * Whether the block of [spender], stored at [spenderContext], spends [txo]
     * for the wallet the coin is of. Another wallet's record links the coin
     * too, but a fork never reaches a wallet that had yet to see that block, so
     * nothing would undo the flag. [recorder] is the wallet recording the
     * spender right now.
     */
    private suspend fun blockSpends(
        db: DashDatabase,
        txo: TxoEntity,
        spender: ByteArray,
        spenderContext: Int,
        recorder: ByteArray? = null,
    ): Boolean {
        if (spenderContext < CONTEXT_IN_BLOCK) return false
        val recorded = recorder != null && txo.walletId.contentEquals(recorder)
        return sharedRows.contextFor(db, spender, spenderContext, txo.walletId, recorded).settled
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `settledSpenderLinkIsKept`: whether [txo]'s existing `spendingTxid`
     * link must survive an arriving spender ([newSpendingTxid], at
     * [newContext]) that also claims the outpoint. A network-final spender's
     * link is load-bearing — the sweep release pass reads it as a veto, and
     * upstream cannot re-supply it for a spender it has pruned or lost
     * across a restart.
     *
     * Kept when the existing spender's row still exists and is
     * network-final: IS-locked, in-block, or chainlocked
     * (context >= [CONTEXT_INSTANT_SEND]). Two mempool spenders keep
     * last-writer-wins — neither claim outranks the other and a final
     * winner sorts them out. The single sanctioned takeover mirrors DIP-10
     * precedence: a chainlocked arrival (context == [CONTEXT_CHAIN_LOCKED])
     * may take the coin from a spender that was only IS-locked — a plain
     * in-block arrival may not, exactly as upstream's sweep gate refuses a
     * plain block against a signed lock. A re-emit of the same spender is
     * never a takeover. An unlinked row (stamped or not) keeps nothing —
     * the stamp is not a link, and adoption is what attributes the coin.
     * Only the spender row's own context is read, as in Swift: the
     * asset-lock status is a yes/no settledness signal ([isSettledSpender])
     * and does not rank one spender against another. Moving this
     * precedence into `rs-platform-wallet` is tracked in #5977.
     */
    private suspend fun keepSettledSpenderLink(
        db: DashDatabase,
        txo: TxoEntity,
        newSpendingTxid: ByteArray,
        newContext: Int,
    ): Boolean {
        val existingTxid = txo.spendingTxid ?: return false
        if (existingTxid.contentEquals(newSpendingTxid)) return false
        val existing = db.transactionDao().getByTxid(existingTxid) ?: return false
        if (existing.context < CONTEXT_INSTANT_SEND) return false
        // A block that spends nothing for the coin's wallet holds no link.
        if (existing.context >= CONTEXT_IN_BLOCK && !blockSpends(db, txo, existingTxid, existing.context)) return false
        val chainlockOverIsLock =
            newContext >= CONTEXT_CHAIN_LOCKED && existing.context == CONTEXT_INSTANT_SEND
        return !chainlockOverIsLock
    }

    /**
     * Whether [txo] is linked to a settled spender
     * ([isSettledSpender]). The recovery clear in [upsertUtxoRow]
     * refuses only for such a spender, the check Swift's `upsertUtxo`
     * makes.
     */
    private suspend fun hasSettledSpender(db: DashDatabase, txo: TxoEntity): Boolean {
        val link = txo.spendingTxid ?: return false
        return isSettledSpender(db, link, db.transactionDao().getByTxid(link), txo.walletId)
    }

    /**
     * Whether the spender [spendingTxid] is settled for [walletId]. [spender]
     * is its stored row, if any. What settles it is Rust's to say
     * ([SharedTransactionRows.contextFor]).
     *
     * A missing row is settled only when the spender funds an asset lock the
     * network has locked ([spendByFinalizedAssetLock]): such a spender's row
     * often never arrives, and the lock's own status is the signal that does,
     * as in the restore guard (#4336).
     *
     * Shared by the re-delivery clear ([hasSettledSpender]) and the
     * sweep-release veto ([releaseVetoed]). An unreadable asset-lock table
     * throws and fails the round rather than treating the spender as
     * unsettled.
     */
    private suspend fun isSettledSpender(
        db: DashDatabase,
        spendingTxid: ByteArray,
        spender: TransactionEntity?,
        walletId: ByteArray,
    ): Boolean =
        if (spender == null) {
            spendByFinalizedAssetLock(db, spendingTxid)
        } else {
            sharedRows.contextFor(db, spendingTxid, spender.context, walletId).settled
        }

    // ── Sweeps ────────────────────────────────────────────────────────

    /** One sweep batch, unpacked from the JNI trampoline's flat arrays at the callback. */
    private class SweepBatch(
        val txids: List<ByteArray>,
        val supersededBy: ByteArray,
        val releasedOutpoints: List<ByteArray>,
        /** The winner's own mined height for a block-context sweep; null for an IS-locked, unmined winner. */
        val winnerMinedHeight: Int?,
    )

    /**
     * One input a swept loser claimed: the outpoint and, when the loser's
     * bytes named it, its vin index (informational on a minted tombstone).
     */
    private class LoserInput(val outpoint: ByteArray, val inputIndex: Int?)

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `persistWalletChangesetSweeps`: buffer one sweep batch into the open
     * round. Batches are applied in order by [applySweepRound] from
     * [onChangesetEnd] — after every account slice, before the collector —
     * so the co-swept predicate sees the union of every batch's txids in
     * the round, exactly as the SQLite store's `swept_txids` spans
     * `cs.sweeps`. Outside a round (no `onChangesetBegin`) the batch is a
     * round of its own, applied in its own transaction.
     */
    override fun onWalletChangesetTransactionsSwept(
        walletId: ByteArray,
        txids: ByteArray,
        txidCount: Int,
        supersededBy: ByteArray,
        releasedOutpoints: ByteArray,
        releasedOutpointCount: Int,
        hasWinnerMinedHeight: Boolean,
        winnerMinedHeight: Int,
    ): Int = guarded {
        require(supersededBy.size == 32) { "sweep winner must be a 32-byte txid" }
        val batch = SweepBatch(
            txids = unpackFixed(txids, txidCount, 32, "sweep txids"),
            supersededBy = supersededBy.copyOf(),
            releasedOutpoints = unpackFixed(releasedOutpoints, releasedOutpointCount, 36, "released outpoints"),
            winnerMinedHeight = winnerMinedHeight.takeIf { hasWinnerMinedHeight },
        )
        val round = openRound(walletId)
        if (round != null) {
            round.sweepBatches += batch
        } else {
            runBlockingCatching {
                database.withTransaction { applySweepRound(database, walletId, listOf(batch)) }
            }
        }
        0
    }

    /**
     * Apply a round's sweep batches, in order. The co-swept set — an input
     * whose funding txid is itself swept this round is a dead parent's
     * output, deleted rather than held — spans every batch of the round;
     * everything else is per batch, because each release is true only of
     * the wallet its own sweep saw and a later batch has to be able to keep
     * spent a coin an earlier one freed.
     */
    private suspend fun applySweepRound(db: DashDatabase, walletId: ByteArray, batches: List<SweepBatch>) {
        // Drop stale post-deletion callbacks (can't resurrect a wallet).
        if (db.walletDao().getByWalletId(walletId) == null) return
        val sweptTxidKeys = batches.flatMapTo(HashSet()) { batch -> batch.txids.map { it.toHex() } }
        for (batch in batches) applySweptTransactions(db, walletId, batch, sweptTxidKeys)
    }

    /**
     * Port of `PlatformWalletPersistenceHandler.swift`'s
     * `applySweptTransaction`, for one batch of losers at once — the Room
     * mirror of the SQLite store's `apply_sweep` plus its by-outpoint
     * release pass.
     *
     * Each loser was a recorded spend that its winner beat to one of its
     * inputs, so it can never confirm and Rust has already dropped it.
     * Keeping the row would hand it back at the next load and re-create a
     * balance the wallet has already corrected; its own outputs are dead
     * coins for every wallet.
     *
     * THE HOLD IS KEYED BY OUTPOINT, NOT BY LINK. A loser's inputs are
     * decoded from its stored bytes ([storedTransactionInputs]); a link can
     * move between the record and the sweep — a winner recorded in the
     * same round takes it first, at `isSpent = 0` while it is only
     * IS-locked — and a hold keyed by `spendingTxid = loser` would miss
     * exactly the coin the winner consumed. For every input NOT in this
     * wallet's released set: a `txos` row is stamped
     * (`isSpent = 1`, `supersededByTxid = winner`) whatever it is linked to
     * — only a link that points at a swept loser is detached; a link to the
     * winner or to any other surviving record is kept; the wallet's
     * pending row claimed by the loser becomes a tombstone; and where
     * nothing carries the claim for this wallet a tombstone is minted, so
     * the funding output's later arrival drains into a stamp instead of
     * landing the coin unspent. The loser's rows are the record-lost
     * fallback: rows still linked to it and pending rows still claimed by
     * it are unioned into the input set, so a loser whose bytes are gone
     * (or a stub row `utxos_added` wrote) still holds by link.
     *
     * A SWEEP CHANGES THE COINS AND CLAIMS OF ITS OWN WALLET ONLY, AND LEAVES
     * EVERY OTHER WALLET WHOSE COIN THE LOSER SPENDS A CLAIM THAT NAMES THE
     * LOSER. The first callback that sees the sweep deletes the loser's row for
     * all of them, and another wallet's own sweep names the loser and not the
     * coin. So its claims outlive the row ([PendingInputEntity.isDetached]),
     * and a coin that is there gets one, whether or not that wallet recorded the
     * loser: it can know it from a load, which offers it the unconfirmed
     * spenders of its coins. Nothing else of that wallet changes, whatever the
     * winner is. Its own callback, earlier, later or never, settles its rows.
     *
     * One thing is not kept: the loser's outputs go for every wallet, with the
     * row. A wallet that still has the loser in a block a fork replaced, and
     * whose block wins in the end, misses them until a rescan.
     *
     * A released input is REFUSED when a stored network-final spender
     * still claims it ([releaseVetoed]) — the mirror of the SQLite store's
     * `surviving_stored_input_claims` — and a released outpoint whose
     * funding transaction is itself swept this round is deleted, not freed.
     *
     * Every statement is a chunked bulk form (`IN (:chunk)`,
     * [SWEEP_BIND_CHUNK]) so the arity never crosses API 29's 999-variable
     * ceiling; the pending-row writes are rowid-keyed.
     */
    private suspend fun applySweptTransactions(
        db: DashDatabase,
        walletId: ByteArray,
        batch: SweepBatch,
        sweptTxidKeys: Set<String>,
    ) {
        val losers = batch.txids
        val releasedKeys = batch.releasedOutpoints.mapTo(HashSet()) { it.toHex() }
        val loserRows = chunkedFlatMap(losers) { db.transactionDao().getByTxids(it) }
            .associateBy { it.txid.toHex() }
        // Dead coins first: the losers' own outputs, for every wallet.
        chunked(losers) { db.txoDao().deleteByTxids(it) }

        // The losers' inputs, by outpoint: decoded bytes first, then the
        // link-keyed and claim-keyed fallbacks.
        val linkedRows = chunkedFlatMap(losers) { db.txoDao().getBySpendingTxids(it) }
        val (claimedRows, claimsOfOthers) =
            chunkedFlatMap(losers) { db.documentDao().getPendingInputsBySpendingTxids(it) }
                .partition { it.walletId.contentEquals(walletId) }
        val inputs = LinkedHashMap<String, LoserInput>()
        // Which losers spend an input, by its bytes or by a link.
        val spenders = HashMap<String, LinkedHashMap<String, ByteArray>>()
        fun spends(loser: ByteArray, outpoint: ByteArray) {
            spenders.getOrPut(outpoint.toHex()) { LinkedHashMap() }[loser.toHex()] = loser
        }
        for (loser in losers) {
            val row = loserRows[loser.toHex()] ?: continue
            if (row.transactionData.isEmpty()) continue
            storedTransactionInputs.inputOutpoints(loser, row.transactionData).forEachIndexed { i, outpoint ->
                inputs.putIfAbsent(outpoint.toHex(), LoserInput(outpoint, i))
                spends(loser, outpoint)
            }
        }
        for (txo in linkedRows) {
            inputs.putIfAbsent(txo.outpoint.toHex(), LoserInput(txo.outpoint, txo.spendingInputIndex))
            txo.spendingTxid?.let { spends(it, txo.outpoint) }
        }
        for (claim in claimedRows) {
            inputs.putIfAbsent(claim.outpoint.toHex(), LoserInput(claim.outpoint, claim.inputIndex))
        }
        val claimsByOutpoint = claimedRows.groupBy { it.outpoint.toHex() }

        val coSwept = ArrayList<ByteArray>()
        val held = ArrayList<LoserInput>()
        val released = ArrayList<ByteArray>()
        for ((key, input) in inputs) {
            when {
                sweptTxidKeys.contains(outpointTxid(input.outpoint).toHex()) -> coSwept += input.outpoint
                releasedKeys.contains(key) -> released += input.outpoint
                else -> held += input
            }
        }

        // Co-swept: a dead parent's output — nobody's coin, not something
        // the winner took. Upstream's descendant closure always sweeps
        // parent and child together and excludes exactly these outpoints
        // from the released set, so the claim is neither released nor
        // legitimate to hold; holding it would wedge the parent's
        // chainlocked reinstatement (the re-delivered output would drain
        // into the tombstone). Another wallet keeps its claim: in its chain the
        // parent can stand and the child lose alone. Released: this wallet's
        // claims are deleted outright, and its `txos` rows are decided by the
        // by-outpoint pass below.
        chunked(coSwept) { db.txoDao().deleteByOutpoints(it) }
        chunked((coSwept + released).flatMap { claimsByOutpoint[it.toHex()].orEmpty() }.map { it.id }) {
            db.documentDao().deletePendingInputsByIds(it)
        }

        // What stays of the losers for the other wallets: one claim per coin,
        // loser and wallet. Read off the losers' inputs and not off the coin's
        // link, which the winner's own record can have moved already.
        chunked(claimsOfOthers.map { it.id }) { db.documentDao().detachPendingInputs(it) }
        val claimed = claimsOfOthers.filterNot { it.isSweptTombstone }
            .mapTo(HashSet()) { listOf(it.outpoint.toHex(), it.spendingTxid.toHex(), it.walletId.toHex()) }
        val (heldCoins, coinsOfOthers) =
            chunkedFlatMap(held.map { it.outpoint } + released) { db.txoDao().getByOutpoints(it) }
                .partition { it.walletId.contentEquals(walletId) }
        val left = coinsOfOthers.flatMap { txo ->
            val key = txo.outpoint.toHex()
            spenders[key].orEmpty().filterKeys { listOf(key, it, txo.walletId.toHex()) !in claimed }.values.map {
                PendingInputEntity(
                    outpoint = txo.outpoint,
                    inputIndex = inputs[key]?.inputIndex ?: 0,
                    spendingTxid = it,
                    walletId = txo.walletId,
                )
            }
        }
        if (left.isNotEmpty()) db.documentDao().insertPendingInputs(left)

        // Held: stamp the coins that are there, tombstone the claims, mint this
        // wallet's tombstone where nothing carries the claim. A block-context
        // winner stamps its mined height; an IS-locked, unmined winner leaves a
        // new tombstone unstamped and an existing stamp untouched. A detached
        // claim beside its coin has done its work once the coin is stamped.
        val ownCoins = heldCoins.mapTo(HashSet()) { it.outpoint.toHex() }
        val coins = coinsOfOthers.mapTo(HashSet(ownCoins)) { it.outpoint.toHex() }
        chunked(held.map { it.outpoint }.filter { it.toHex() in ownCoins }) {
            db.txoDao().holdByOutpoints(it, batch.supersededBy)
        }
        val (spentClaims, heldClaims) = held.flatMap { claimsByOutpoint[it.outpoint.toHex()].orEmpty() }
            .partition { it.isDetached && it.outpoint.toHex() in ownCoins }
        chunked(spentClaims.map { it.id }) { db.documentDao().deletePendingInputsByIds(it) }
        chunked(heldClaims.map { it.id }) { ids ->
            db.documentDao().tombstonePendingInputs(
                ids, batch.supersededBy,
                hasWinnerMinedHeight = batch.winnerMinedHeight != null,
                winnerMinedHeight = batch.winnerMinedHeight ?: 0,
            )
        }
        val minted = held.filter { input ->
            input.outpoint.toHex().let { it !in coins && claimsByOutpoint[it] == null }
        }.map { input ->
            PendingInputEntity(
                outpoint = input.outpoint,
                inputIndex = input.inputIndex ?: 0,
                spendingTxid = batch.supersededBy,
                spendingTransactionTxid = null,
                walletId = walletId,
                isSweptTombstone = true,
                winnerMinedHeight = batch.winnerMinedHeight,
            )
        }
        if (minted.isNotEmpty()) db.documentDao().insertPendingInputs(minted)

        // Only now the dead links and the rows themselves: every hold above
        // is already in place, so the cascade can only take claims that were
        // released or attached to nothing.
        chunked(losers) { db.txoDao().detachSpenders(it) }
        chunked(losers) { db.transactionDao().deleteByTxids(it) }

        applyReleases(db, walletId, batch, sweptTxidKeys)
    }

    /**
     * The by-outpoint release pass for one batch, this wallet's rows only.
     * Releases are outpoint-keyed facts applied after the losers rather
     * than only through each loser's decoded inputs: the loser freeing a
     * coin need not have a row here any more (another wallet's callback
     * deleted it, or a fatal flush wiped the round that carried it), and
     * dropping the release with it would leave the hold in place forever.
     *
     * A released outpoint whose funding transaction is swept in this round
     * is deleted whatever its shape — a coin created by a dead transaction
     * cannot be unspent, only gone, together with this wallet's tombstone
     * on it. Every other released row of this wallet is freed unless a
     * stored network-final spender vetoes it ([releaseVetoed]); this
     * wallet's tombstones on released outpoints are deleted (a released
     * placeholder is never left as a freed tombstone). Another wallet's row
     * on an outpoint this wallet released is not this wallet's to decide.
     */
    private suspend fun applyReleases(
        db: DashDatabase,
        walletId: ByteArray,
        batch: SweepBatch,
        sweptTxidKeys: Set<String>,
    ) {
        if (batch.releasedOutpoints.isEmpty()) return
        val (deadOutputs, candidates) = batch.releasedOutpoints.partition {
            sweptTxidKeys.contains(outpointTxid(it).toHex())
        }
        chunked(deadOutputs) {
            db.txoDao().deleteByOutpoints(it)
            db.documentDao().deleteWalletSweptTombstonesByOutpoints(walletId, it)
        }
        val finalClaims = HashMap<String, FinalClaim?>()
        val freed = ArrayList<ByteArray>()
        for (row in chunkedFlatMap(candidates) { db.txoDao().getByOutpoints(it) }) {
            if (!row.walletId.contentEquals(walletId)) continue
            if (releaseVetoed(db, row, sweptTxidKeys, finalClaims)) continue
            freed += row.outpoint
        }
        chunked(freed) { db.txoDao().releaseByOutpoints(it, walletId) }
        chunked(candidates) { db.documentDao().deleteWalletSweptTombstonesByOutpoints(walletId, it) }
    }

    /**
     * A stored network-final claimant of a released coin, memoised per
     * txid within one release pass. [inputs] is the set of outpoint keys
     * its stored bytes spend; null when those bytes could not be decoded,
     * in which case the claim vetoes every outpoint it is asked about —
     * failing CLOSED, as the SQLite store's claim scan does, rather than
     * silently dropping a veto.
     */
    private class FinalClaim(val inputs: Set<String>?)

    /**
     * The release veto — the mirror of the SQLite store's
     * `surviving_stored_input_claims`: a release of [row]'s outpoint is
     * refused when the row is linked to a settled spender
     * ([isSettledSpender]: a stored row that is settled for this wallet,
     * or a spender whose asset lock the network has locked) that is not
     * swept in this round, or when its stamp names a stored transaction
     * settled in the same way AND that transaction's stored bytes
     * actually spend the outpoint (a hold stamps the winner on every
     * non-released input of a loser, including one a different surviving
     * record claimed, so the stamp alone is not proof the winner took the
     * coin — the reference vetoes by the claimant's inputs, and so does
     * this). A stamp whose transaction has no stored row (a chained sweep
     * already deleted it, or it never paid this wallet) does not veto.
     * A bare mempool claimant never vetoes — a mempool row is the one
     * context that can go stale forever, and letting it veto an
     * authoritative release would strand the coin — unless it is a linked
     * spender whose asset lock the network has locked, which is final
     * whatever its row's context says.
     */
    private suspend fun releaseVetoed(
        db: DashDatabase,
        row: TxoEntity,
        sweptTxidKeys: Set<String>,
        finalClaims: HashMap<String, FinalClaim?>,
    ): Boolean {
        val link = row.spendingTxid
        if (link != null && !sweptTxidKeys.contains(link.toHex())) {
            val spender = db.transactionDao().getByTxid(link)
            if (isSettledSpender(db, link, spender, row.walletId)) return true
        }
        val stamp = row.supersededByTxid ?: return false
        val stampKey = stamp.toHex()
        if (sweptTxidKeys.contains(stampKey)) return false
        val claim = finalClaims.getOrPut(stampKey) {
            val winner = db.transactionDao().getByTxid(stamp)
            if (winner == null || winner.transactionData.isEmpty() ||
                !isSettledSpender(db, stamp, winner, row.walletId)
            ) {
                null
            } else {
                val inputs = try {
                    storedTransactionInputs.inputOutpoints(stamp, winner.transactionData)
                        .mapTo(HashSet()) { it.toHex() }
                } catch (t: Throwable) {
                    Log.w(TAG, "sweep release: stored winner bytes undecodable; vetoing its stamped coins", t)
                    null
                }
                FinalClaim(inputs)
            }
        } ?: return false
        val inputs = claim.inputs ?: return true
        return inputs.contains(row.outpoint.toHex())
    }

    /** Run [op] over [items] in [SWEEP_BIND_CHUNK]-sized slices (no-op on an empty list). */
    private suspend fun <T> chunked(items: List<T>, op: suspend (List<T>) -> Unit) {
        for (slice in items.chunked(SWEEP_BIND_CHUNK)) op(slice)
    }

    /** [chunked] for reads: the concatenation of every slice's rows. */
    private suspend fun <T, R> chunkedFlatMap(items: List<T>, op: suspend (List<T>) -> List<R>): List<R> {
        if (items.isEmpty()) return emptyList()
        val out = ArrayList<R>()
        for (slice in items.chunked(SWEEP_BIND_CHUNK)) out += op(slice)
        return out
    }

    /**
     * Split a flat `count × width` byte array (the JNI trampoline's packing
     * for txids and outpoints) into its elements, refusing a length that
     * disagrees with the count — a descriptor or packing drift must fail
     * the round, not silently truncate a sweep.
     */
    private fun unpackFixed(packed: ByteArray, count: Int, width: Int, what: String): List<ByteArray> {
        require(count >= 0 && packed.size == count * width) {
            "$what: expected $count × $width bytes, got ${packed.size}"
        }
        return List(count) { i -> packed.copyOfRange(i * width, (i + 1) * width) }
    }

    // ── Identities ────────────────────────────────────────────────────

    override fun onPersistIdentityUpsert(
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
        dashpayCorePaymentAddress: ByteArray?,
        dashpayPlatformPaymentAddress: ByteArray?,
        dashpayShieldedAddress: ByteArray?,
    ): Int = guarded {
        stage(walletId) { db ->
            val ownerWallet = if (walletIdIsSome) identityWalletId else walletId
            val networkRaw = db.walletDao().getByWalletId(ownerWallet)?.networkRaw
                ?: db.walletDao().getByWalletId(walletId)?.networkRaw
                ?: NETWORK_TESTNET
            val existing = db.identityDao().getByIdentityId(identityId)
            val resolvedWalletId =
                if (walletIdIsSome) identityWalletId else existing?.walletId
            val row = (existing ?: IdentityEntity(
                identityId = identityId,
                networkRaw = networkRaw,
                isLocal = false,
            )).copy(
                balance = balance,
                revision = revision,
                identityIndex = if (identityIndexIsSome) identityIndex
                else existing?.identityIndex ?: 0,
                walletId = resolvedWalletId,
                // Things from the wallet are always local — promote as soon
                // as the row carries a wallet link. One-way: no path here
                // writes `false` over a `true`, so a manual add (tracked,
                // wallet-less) keeps its flag. An observed out-of-wallet
                // identity has no link and stays `false`. The old constant
                // `false` mis-marked every wallet-owned identity. Mirrors
                // Swift `persistIdentities`
                // (PlatformWalletPersistenceHandler.swift:1827-1829).
                isLocal = existing?.isLocal == true || resolvedWalletId != null,
                lastUpdated = now(),
            )
            db.identityDao().upsert(row)

            // IdentityEntryFFI carries the complete canonical label set of this
            // wallet's network. Drop owned labels that are no longer present; a
            // marketplace state callback in the same changeset re-inserts
            // departed rows with their sold/transferred status and
            // counterparty. Rows another network stored for the same identity
            // are not described by this snapshot and are left alone.
            val canonicalLabels = dpnsNames
                .asSequence()
                .filter { it.isNotEmpty() }
                .map(::normalizeDpnsLabel)
                .toSet()
            for (persisted in db.dpnsNameDao().getAllByIdentityOnNetwork(identityId, networkRaw)) {
                if (persisted.normalizedLabel in canonicalLabels) continue
                if (persisted.documentId == null) {
                    // No marketplace history is attached, so this is only a
                    // stale label-cache row and can be removed entirely.
                    db.dpnsNameDao().delete(persisted)
                } else {
                    // Marketplace-tracked: the row survives as departed
                    // history (its sale status and counterparty are the
                    // record of where the name went), but owned-name
                    // queries and UI selection must not surface it. The
                    // identity snapshot's authority stops at `isOwned` —
                    // deleting here permanently destroyed the sale history
                    // whenever the departure round could not classify it.
                    db.dpnsNameDao().upsert(
                        persisted.copy(isOwned = false, lastUpdated = now()),
                    )
                }
            }

            // DPNS labels (last-write-wins; upsert this identity's row of the name).
            for (i in dpnsNames.indices) {
                val label = dpnsNames[i]
                if (label.isEmpty()) continue
                val acquiredAt = dpnsNamesAcquiredAt.getOrElse(i) { 0L }
                val normalized = normalizeDpnsLabel(label)
                val existingName = db.dpnsNameDao().getByUniqueKey(
                    networkRaw, "dash", normalized, identityId,
                )
                db.dpnsNameDao().upsert(
                    DpnsNameEntity(
                        networkRaw = networkRaw,
                        label = label,
                        normalizedLabel = normalized,
                        acquiredAt = if (acquiredAt != 0L) acquiredAt
                        else existingName?.acquiredAt ?: 0L,
                        identityId = identityId,
                        documentId = existingName?.documentId,
                        isOwned = true,
                        // Marketplace columns belong to the marketplace
                        // reconciliation lane, not to the identity
                        // snapshot: this branch refreshes only
                        // acquiredAt/label (+ `isOwned = true`) and carries
                        // every marketplace field through untouched.
                        // Writing 0/null here clobbered a live listing or a
                        // recorded sale on the next identity sweep. Mirrors
                        // Swift `upsertDPNSNames`
                        // (PlatformWalletPersistenceHandler.swift:1932-1958).
                        priceCredits = existingName?.priceCredits,
                        saleStatusRaw = existingName?.saleStatusRaw ?: 0,
                        counterpartyIdentityId = existingName?.counterpartyIdentityId,
                        documentCreatedAtMs = existingName?.documentCreatedAtMs ?: 0L,
                        documentUpdatedAtMs = existingName?.documentUpdatedAtMs ?: 0L,
                        documentTransferredAtMs = existingName?.documentTransferredAtMs ?: 0L,
                        marketplaceUpdatedAt = existingName?.marketplaceUpdatedAt ?: 0L,
                        createdAt = existingName?.createdAt ?: java.util.Date(),
                        lastUpdated = now(),
                    ),
                )
            }

            // The display cache readers fall back to when no main name was
            // picked: kept while the identity owns that name, else its first
            // owned name, else null. Mirrors Swift `upsertDPNSNames`.
            if (row.dpnsName == null || normalizeDpnsLabel(row.dpnsName) !in canonicalLabels) {
                val fallback = dpnsNames.firstOrNull { it.isNotEmpty() }
                if (fallback != row.dpnsName) {
                    db.identityDao().updateDpnsName(identityId, fallback, System.currentTimeMillis())
                }
            }

            // DashPay profile: present == "update the whole document";
            // absent == "no update" (a removal is its own call,
            // [onPersistDashpayProfileRemoval]). The payment addresses
            // are part of the document: a null one is not published, so it
            // overwrites a previously stored one (Swift
            // `PersistentDashpayPaymentAddresses.replace`). They ride the
            // same row, so the profile and its addresses commit together.
            if (dashpayProfilePresent) {
                db.dashpayDao().upsertProfile(
                    DashpayProfileEntity(
                        networkRaw = networkRaw,
                        identityId = identityId,
                        displayName = dashpayDisplayName,
                        publicMessage = dashpayPublicMessage,
                        bio = dashpayBio,
                        avatarUrl = dashpayAvatarUrl,
                        avatarHash = if (dashpayAvatarHashPresent) dashpayAvatarHash else null,
                        avatarFingerprint = if (dashpayAvatarFingerprintPresent)
                            dashpayAvatarFingerprint else null,
                        corePaymentAddress = dashpayCorePaymentAddress,
                        platformPaymentAddress = dashpayPlatformPaymentAddress,
                        shieldedAddress = dashpayShieldedAddress,
                        lastUpdated = now(),
                    ),
                )
            }
        }
        0
    }

    override fun onPersistDashpayProfileRemoval(walletId: ByteArray, identityId: ByteArray): Int = guarded {
        stage(walletId) { db ->
            // The network the upsert of this round stored the profile under.
            val networkRaw = db.walletDao().getByWalletId(walletId)?.networkRaw ?: NETWORK_TESTNET
            db.dashpayDao().deleteProfile(networkRaw, identityId)
        }
        0
    }

    /**
     * Port of Swift `persistDashpayPayments`. A row that did not change is left
     * alone: a refresh hands over the whole history, and a rewrite would fire
     * every observer of an open payment list.
     *
     * Payments hang on their identity. One whose owner this store lacks fails
     * the round: a sent payment and its memo are nowhere on the chain.
     */
    @Suppress("LongParameterList")
    override fun onPersistDashpayPayment(
        walletId: ByteArray,
        ownerId: ByteArray,
        counterpartyId: ByteArray,
        amountDuffs: Long,
        direction: Int,
        status: Int,
        txid: String,
        memo: String?,
    ): Int = guarded {
        stage(walletId) { db ->
            val owner = checkNotNull(db.identityDao().getByIdentityId(ownerId)) {
                "the owner of a DashPay payment is not stored"
            }
            val existing = db.dashpayDao().getPayment(owner.networkRaw, ownerId, txid)
            val payment = DashpayPaymentEntity(
                networkRaw = owner.networkRaw,
                ownerIdentityId = ownerId,
                counterpartyIdentityId = counterpartyId,
                amountDuffs = amountDuffs,
                directionRaw = direction,
                statusRaw = status,
                txid = txid,
                memo = memo,
                createdAt = existing?.createdAt ?: now(),
                lastUpdated = now(),
            )
            val unchanged = existing != null &&
                existing.counterpartyIdentityId.contentEquals(counterpartyId) &&
                existing.amountDuffs == amountDuffs && existing.directionRaw == direction &&
                existing.statusRaw == status && existing.memo == memo
            if (!unchanged) db.dashpayDao().upsertPayments(listOf(payment))
        }
        0
    }

    override fun onPersistIdentityRemoval(walletId: ByteArray, identityId: ByteArray): Int = guarded {
        val identityBase58 = identityId.toBase58String()
        stage(walletId) { db ->
            // Record the aliases the rows hold right now, inside the round,
            // before the delete below cascades them away.
            recordRemovedIdentityKeys?.let { record ->
                val owner = db.identityDao().getByIdentityId(identityId)?.walletId
                record(
                    identityId,
                    db.publicKeyDao().getByIdentityId(identityBase58)
                        .map { PendingIdentityKeyDelete(it.publicKeyData.toHex(), owner) },
                )
            }
            deleteIdentityFootprint(db, identityId, balanceNetwork(db, walletId))
        }
        // The identity delete cascades away all of its public-key rows, so
        // every pending-repair entry for this identity is now a phantom —
        // the key can never be re-derived/repaired into an identity that no
        // longer exists (dashpay/platform#4183 review). Drop them all from
        // [pendingIdentityKeys]. Staged with the round (mirroring
        // [onPersistIdentityKeyRemoval]): published only if the deletion
        // commits and discarded on rollback, so a rolled-back removal keeps
        // the pre-round map intact.
        stagePendingKeyDelta(walletId.toHex(), PendingKeyDelta.ClearIdentity(identityBase58))
        0
    }

    @Suppress("LongParameterList")
    override fun onPersistDpnsNameState(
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
    ): Int = guarded {
        require(status.toInt() in 0..2) { "unknown DPNS sale status $status" }
        stage(walletId) { db ->
            // The relationship is non-optional. A marketplace sweep can race
            // the first identity snapshot, so skip this row and let the next
            // sync re-emit it instead of rolling back the complete changeset.
            if (db.identityDao().getByIdentityId(walletIdentityId) == null) {
                return@stage
            }
            val networkRaw = db.walletDao().getByWalletId(walletId)?.networkRaw ?: NETWORK_TESTNET
            val existing = db.dpnsNameDao().getByUniqueKey(
                networkRaw,
                normalizedParentDomainName,
                normalizedLabel,
                walletIdentityId,
            )
            db.dpnsNameDao().upsert(
                DpnsNameEntity(
                    networkRaw = networkRaw,
                    label = label,
                    normalizedLabel = normalizedLabel,
                    parentDomainName = normalizedParentDomainName,
                    normalizedParentDomainName = normalizedParentDomainName,
                    acquiredAt = existing?.acquiredAt ?: createdAtMs,
                    identityId = walletIdentityId,
                    documentId = documentId,
                    isOwned = status.toInt() == 0,
                    priceCredits = if (hasPrice) priceCredits else null,
                    saleStatusRaw = status.toInt(),
                    counterpartyIdentityId = if (hasCounterparty) counterpartyId else null,
                    documentCreatedAtMs = createdAtMs,
                    documentUpdatedAtMs = updatedAtMs,
                    documentTransferredAtMs = transferredAtMs,
                    marketplaceUpdatedAt = lastSyncedAtMs,
                    createdAt = existing?.createdAt ?: now(),
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    override fun onRemoveDpnsNameState(
        walletId: ByteArray,
        documentId: ByteArray,
        walletIdentityId: ByteArray,
    ): Int = guarded {
        stage(walletId) { db ->
            db.dpnsNameDao().clearMarketplace(documentId, walletIdentityId, now())
        }
        0
    }

    // ── Identity keys ─────────────────────────────────────────────────

    override fun onPersistIdentityKeyUpsert(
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
        totalBudgetIsSome: Boolean,
        totalBudget: Long,
        expiresAtIsSome: Boolean,
        expiresAt: Long,
    ): Int = guarded {
        openRound(walletId)?.stagedKeyAliases?.add(publicKeyData.toHex())
        // Item 1 — private-key persistence (the CLAUDE.md "one allowed
        // exception" shape). The `IdentityKeyEntryFFI` payload carries only
        // a derivation breadcrumb (`wallet_id` + `identity_index` +
        // `key_index`), NOT the private key. Swift's handler re-derives
        // inline (retrieveMnemonic → seed → path → derive → store), which
        // is exactly the multi-step pipeline `packages/kotlin-sdk/CLAUDE.md`
        // forbids in the language layer. We do NOT replicate it: a single
        // Rust FFI entry point derives the ready bytes and hands them back,
        // Kotlin only encrypts them into Keystore-backed storage.
        //
        // The derive+store side effect runs NOW (synchronously on the
        // persistence dispatcher, which is the Rust caller thread), because
        // the identifier it produces must be baked into the (possibly
        // buffered) row. The deriver uses a wallet-manager-lock-free Rust
        // derive: this callback fires while platform-wallet holds the
        // wallet-manager write lock, so any derive that re-locks it would
        // deadlock (see IdentityNative.deriveIdentityKeyOfTypeWithResolver).
        // Skip the derive entirely when the wallet is gone from Room and
        // has no round open — the state after a wallet wipe. This check
        // and the wipe both run under [callbackExclusion], so it's
        // race-free: a late upsert from an operation that survived the
        // wallet's unregistration would otherwise re-write a `privkey.*`
        // alias whose row can never commit (the identity rows are gone),
        // stranding identity-key ciphertext behind a "successful" wipe.
        val roundKey = walletId.toHex()
        val walletStillPersisted = buffers.containsKey(roundKey) ||
            runBlockingResult { database.walletDao().getByWalletId(walletId) != null }
        val deriver = privateKeyDeriver
        // deriveAndStore's own "did this alias already exist" check runs
        // ATOMICALLY with the store (see DerivedKeyStoreResult) — no
        // separate up-front hasStored() call, and so no window for a
        // sibling wallet's concurrent store of the same alias to land
        // between a check and this store and be mis-classified. add-key
        // flows store the scalar before Rust persistence begins, and
        // existing-key operations (a load or discovery) re-emit breadcrumbs: an
        // overwrite of an already-valid scalar must never become a
        // rollback-deletion candidate; a failed derive/store is treated as
        // "not newly created" (never wrongly delete; at worst the
        // wallet-deletion sweep still reaches it through the committed row).
        //
        // The breadcrumb and Rust's checked derive decide, not the key's
        // on-chain `readOnly` flag: a read-only key still signs (dpp's
        // `test_read_only_transfer_key_can_sign`), so a read-only key the
        // wallet holds a slot for gets its private key like any other.
        //
        // The repair record this upsert reads and writes is the one of the
        // identity key Rust named: its wallet, identity id, key id and key
        // type ([IdentityKeyRef]). The public key data only locates the
        // stored copy, which keys of other types or identities with the same
        // data share; their records are never read or written here.
        val keyTypeCode = keyType.toInt() and 0xFF
        val identityBase58 = identityId.toBase58String()
        val keyOwnerWalletId = if (walletIdIsSome) keyWalletId else walletId
        val keyRef = IdentityKeyRef(keyOwnerWalletId.toHex(), identityBase58, keyId, keyTypeCode)
        // This upsert's place in the staging order: its verdicts on the key
        // (the clear of a verified private key, the row's record) stand only
        // against verdicts from before it. A verdict written straight to the
        // key's row after it ([durableVerdicts]: a repair, a signature, a
        // refusal at signing) is newer than what this round found, and the
        // round's commit leaves it as it is.
        val capturedAt = pendingKeyRecordSequence.incrementAndGet()
        // What this upsert makes of the key's own "left unchecked" record
        // (PublicKeyEntity.privateKeyLeftUnchecked): a value to write, or
        // null to keep what the row has.
        var leftUncheckedRecord: Boolean? = null
        // The same for the key's own refusal record
        // (PublicKeyEntity.privateKeyRefused): true when Rust refused the
        // stored copy as this key's, false when Rust verified a private key
        // for this key, null to keep what the row has.
        var refusedRecord: Boolean? = null
        val deriveResult: DerivedKeyStoreResult? =
            if (derivationIndicesIsSome && deriver != null && walletStillPersisted) {
                val outcome = runCatching {
                    deriver.deriveAndStore(
                        walletId = keyOwnerWalletId,
                        publicKeyData = publicKeyData,
                        identityIndex = identityIndex,
                        keyIndex = keyIndex,
                        keyType = keyTypeCode,
                    )
                }
                val id = outcome.getOrNull()
                val unresolved = outcome.exceptionOrNull()
                    as? org.dashfoundation.dashsdk.security.IdentityKeyStoredEntryUnresolvedException
                if (id != null) {
                    // Stored: clear any earlier failure of this key, up to
                    // this upsert's place, so a refusal at signing recorded
                    // after it stands. Staged with the round (when one is
                    // open): if this round rolls back, alias cleanup deletes
                    // the newly stored scalar, so the old watch-only row must
                    // keep its repair signal.
                    stagePendingKeyDelta(roundKey, PendingKeyDelta.ClearRecordedUpTo(keyRef, capturedAt))
                    leftUncheckedRecord = false
                    // Rust verified a private key for THIS key (its checked
                    // derive stored it, or it matched the stored copy): an
                    // earlier refusal of this key's copy no longer stands.
                    // Written on this key's row only; another key sharing the
                    // data keeps its own record.
                    refusedRecord = false
                } else if (unresolved != null) {
                    // The private key stored for the key could not be read
                    // now (the device is locked, a user authentication is
                    // needed) or Rust cannot check it: no verdict on the key.
                    // Keep its previous state: no pending entry is added and
                    // none is removed (a key already asking for a repair keeps
                    // asking), and the row below keeps the identifier and the
                    // refusal record it had (refusedRecord stays null), so
                    // nothing newly reports the key usable either. The next
                    // update or sign that reads the copy decides.
                    //
                    // So that a restart keeps that state too, the key's own
                    // record says whether it was left unchecked: never for a
                    // key that asks for a repair as this round leaves it (only
                    // a verified replacement or a repair ends a repair
                    // request), and otherwise when the copy is left for a
                    // later check. An entry unreadable for good records
                    // nothing new.
                    leftUncheckedRecord = when {
                        isPendingRepairAsStaged(roundKey, keyRef) -> false
                        unresolved.leftUnchecked -> true
                        else -> null
                    }
                    Log.i(
                        TAG,
                        "identity private key ${publicKeyData.toHex()} (identity " +
                            "${identityId.toBase58String()}, keyId $keyId) left as it was: " +
                            "${unresolved.message}",
                    )
                } else {
                    // NOT silent (dashpay/platform#4053): the key is being
                    // persisted watch-only, so every signature with it will
                    // fail until it is re-derived. Log loudly and record a
                    // queryable pending entry (see [pendingIdentityKeys]).
                    val reason = outcome.exceptionOrNull()?.let { t ->
                        t.message ?: t.javaClass.simpleName
                    } ?: "deriver returned no storage identifier"
                    Log.e(
                        TAG,
                        "identity private-key derive/store FAILED — key " +
                            "${publicKeyData.toHex()} (identity ${identityId.toBase58String()}, " +
                            "keyId $keyId, slot $identityIndex/$keyIndex) is persisted " +
                            "WATCH-ONLY and cannot sign until re-derived " +
                            "(see PlatformWalletPersistenceHandler.pendingIdentityKeys): $reason",
                        outcome.exceptionOrNull(),
                    )
                    // Staged with the round (when one is open): the row is
                    // being persisted watch-only INSIDE the round's buffer,
                    // so if the round aborts that row never commits and the
                    // pending entry would be a phantom (finding de3cf44a71fc).
                    stagePendingKeyDelta(
                        roundKey,
                        recordPendingKeyDelta(
                            PendingIdentityKey(
                                walletIdHex = keyRef.walletIdHex,
                                identityIdBase58 = identityBase58,
                                keyId = keyId,
                                keyType = keyTypeCode,
                                publicKeyHex = publicKeyData.toHex(),
                                identityIndex = identityIndex,
                                keyIndex = keyIndex,
                                reason = reason,
                                failedAtMs = System.currentTimeMillis(),
                            ),
                        ),
                    )
                    leftUncheckedRecord = false
                    // Rust refused the stored copy as this key's private key
                    // (IdentityKeyStoredEntryRefusedException): this key's
                    // own record keeps it asking for a repair after a
                    // restart, whatever is stored for its data since. Any
                    // other failure is no verdict on the stored copy and
                    // keeps the record as it was.
                    if (outcome.exceptionOrNull() is IdentityKeyStoredEntryRefusedException) {
                        refusedRecord = true
                    }
                }
                id
            } else {
                null
            }
        val leftUncheckedUpdate = leftUncheckedRecord
        val refusedUpdate = refusedRecord
        val derivedKeychainId = deriveResult?.identifier
        // While a round is open the row carrying this identifier is only
        // BUFFERED — record a NEWLY-CREATED alias so a rolled-back round
        // (or a wallet wipe racing the round) can still find and delete it.
        if (deriveResult != null && deriveResult.wasNewlyCreated && buffers.containsKey(roundKey)) {
            pendingRoundAliases.getOrPut(roundKey) { mutableSetOf() }
                .add(publicKeyData.toHex())
        }

        stage(walletId) { db ->
            val existing = db.publicKeyDao().getByIdentityAndKeyId(identityBase58, keyId)
            // The row's previous repair record carries over only while the
            // row is still the same identity key (same type and data).
            val sameKey = existing != null &&
                existing.keyType == keyTypeCode.toString() &&
                existing.publicKeyData.contentEquals(publicKeyData)
            // The key id now holds another key type: the replaced key's
            // repair record goes with it, published once this write commits.
            val replacedKeyType = existing?.keyType?.toIntOrNull()
            if (existing != null && replacedKeyType != null && replacedKeyType != keyTypeCode) {
                foundInTransaction += PendingKeyDelta.ClearIdentityKeyOfType(identityBase58, keyId, replacedKeyType)
            }
            // A verdict written straight to this key's row after this upsert
            // captured its own (a repair, a signature with its own copy, a
            // refusal at signing) is newer: the row keeps the record that
            // verdict left, and this upsert's record applies only otherwise.
            // (A repair's verdict is dated at its verification point, which may
            // equal the place of an upsert captured just before it.)
            val newerVerdict = sameKey &&
                (durableVerdicts[KeyRow(identityBase58, keyId, keyTypeCode)]?.recordedAt ?: -1L) >= capturedAt
            // This key's own refusal record (see refusedRecord): set by a
            // refusal, cleared only by a private key Rust verified for this
            // key, and otherwise kept while the row is still the same key. A
            // row that becomes another key starts without it.
            val refused = if (newerVerdict) {
                existing?.privateKeyRefused == true
            } else {
                refusedUpdate ?: (sameKey && existing?.privateKeyRefused == true)
            }
            // ContractBounds projection → the legacy JSON blob column +
            // doc-type name (Swift stores `[base64(contractId)]` JSON), plus
            // the kind itself: the blob holds the contract group id for kind
            // 3, which the other two columns cannot tell from kind 1.
            val boundsKind = contractBoundsKind.toInt() and 0xFF
            val boundsData = if (boundsKind != 0)
                contractBoundsIdToJson(contractBoundsId) else null
            val docTypeName = if (boundsKind == 2)
                contractBoundsDocumentType else null
            val row = PublicKeyEntity(
                id = existing?.id ?: 0,
                keyId = keyId,
                purpose = (purpose.toInt() and 0xFF).toString(),
                securityLevel = (securityLevel.toInt() and 0xFF).toString(),
                keyType = (keyType.toInt() and 0xFF).toString(),
                readOnly = readOnly,
                disabledAt = if (disabledAtIsSome) disabledAt else null,
                // Usage limits (protocol version 14); a key limits update
                // upserts the same key id with the raised values.
                totalBudget = if (totalBudgetIsSome) totalBudget else null,
                expiresAt = if (expiresAtIsSome) expiresAt else null,
                publicKeyData = publicKeyData,
                contractBoundsData = boundsData,
                contractBoundsDocumentTypeName = docTypeName,
                contractBoundsKind = boundsKind,
                // Set to the Keystore identifier when the deriver stored the
                // scalar; otherwise preserve any prior identifier (idempotent
                // re-persist) and fall back to watch-only (null) for
                // watch-only wallets / no-deriver builds.
                //
                // The identifier names where the ciphertext is, not whether it
                // signs. A failed derive keeps the identifier the row had (or
                // none). When Rust refused the stored private key as not this
                // key's (IdentityKeyStoredEntryRefusedException) the
                // ciphertext is kept, the key is pending, and this key's own
                // record says so (privateKeyRefused below), which the restart
                // reconstruction reads before anything about the stored copy:
                // a later write of the shared copy for another key with the
                // same data does not make this key usable. Nothing is marked
                // next to the copy at persist time (a marker would outlive a
                // round that rolls back): the signer keeps offering the key
                // until a sign Rust refuses records the refusal on the rows
                // and then marks the copy. When the stored copy could not be read or checked
                // (IdentityKeyStoredEntryUnresolvedException) the key keeps
                // its previous state: this identifier and its refusal record
                // as they were, and no pending change. A row left that way
                // with no identifier asks for no repair after a restart
                // either: its own record says the copy was left unchecked
                // (privateKeyLeftUnchecked below), and the reconstruction
                // then asks only whether the copy is still there and
                // readable. A key that already asked for a repair gets no
                // such record, so it keeps asking after a restart. The other
                // readers of the identifier only need the pointer: rollback
                // scrubbing (scrubAliases) keeps an alias a committed row
                // names, invalidation bookkeeping clears it, and a repair
                // rewrites it after storing a new entry.
                privateKeyKeychainIdentifier =
                    derivedKeychainId ?: existing?.privateKeyKeychainIdentifier,
                // This key's own records, written with its row so they commit
                // and roll back with the round (see leftUncheckedRecord and
                // refusedRecord). A refused key asks for a repair, so it never
                // also carries the "left unchecked" record.
                privateKeyLeftUnchecked = if (newerVerdict) {
                    existing?.privateKeyLeftUnchecked == true
                } else {
                    !refused && (leftUncheckedUpdate ?: (sameKey && existing?.privateKeyLeftUnchecked == true))
                },
                privateKeyRefused = refused,
                // Derivation breadcrumbs are recorded whenever Rust supplied
                // them — success AND failure paths (the breadcrumb is not a
                // failure marker; the null identifier is). They make the
                // pending-repair state reconstructible after restart
                // (dashpay/platform#4060 finding 5).
                derivationIdentityIndex =
                    if (derivationIndicesIsSome) identityIndex else existing?.derivationIdentityIndex,
                derivationKeyIndex =
                    if (derivationIndicesIsSome) keyIndex else existing?.derivationKeyIndex,
                // The wallet whose slot the breadcrumb names, the key's own:
                // what its repair record names, whichever wallet persisted
                // its identity last.
                derivationWalletId =
                    if (derivationIndicesIsSome) keyOwnerWalletId else existing?.derivationWalletId,
                identityId = identityBase58,
                identityIdData = identityId,
                createdAt = existing?.createdAt ?: java.util.Date(),
                lastAccessed = now(),
            )
            if (existing == null) db.publicKeyDao().insert(row) else db.publicKeyDao().update(row)
        }
        0
    }

    override fun onPersistIdentityKeyRemoval(
        walletId: ByteArray,
        identityId: ByteArray,
        keyId: Int,
    ): Int = guarded {
        val identityBase58 = identityId.toBase58String()
        stage(walletId) { db ->
            db.publicKeyDao().deleteByIdentityAndKeyId(identityBase58, keyId)
        }
        // The row is gone, so a pending-repair entry for it is now a phantom:
        // the key can never be re-derived/repaired into an identity that no
        // longer carries it (dashpay/platform#4183 review). Drop it from
        // [pendingIdentityKeys]. Staged with the round (mirroring the upsert
        // path): published only if the deletion commits and discarded on
        // rollback, so a rolled-back removal keeps the pre-round map intact.
        stagePendingKeyDelta(walletId.toHex(), PendingKeyDelta.ClearIdentityKey(identityBase58, keyId))
        0
    }

    // ── Token balances ────────────────────────────────────────────────

    override fun onPersistTokenBalanceUpsert(
        walletId: ByteArray,
        identityId: ByteArray,
        tokenId: ByteArray,
        balance: Long,
    ): Int = guarded {
        stage(walletId) { db ->
            val tokenBase58 = tokenId.toBase58String()
            val knownNetwork = balanceNetwork(db, walletId)
            // Scoped to the network when it is known, so the same identity
            // and token ids on another network keep their own row.
            val existing = if (knownNetwork != null) {
                db.tokenDao().getBalanceOnNetwork(tokenBase58, identityId, knownNetwork)
            } else {
                db.tokenDao().getBalance(tokenBase58, identityId)
            }
            val networkRaw = knownNetwork ?: existing?.networkRaw ?: NETWORK_TESTNET
            val row = TokenBalanceEntity(
                id = existing?.id ?: 0,
                tokenId = tokenBase58,
                identityId = identityId,
                balance = UInt64Value.fromRawLongBits(balance),
                frozen = existing?.frozen ?: false,
                networkRaw = networkRaw,
                // `identityRef` is a foreign key: set it only when the
                // identity is stored here (an identity watched before it is
                // saved still gets its balance, keyed by `identityId`).
                identityRef = identityId.takeIf { db.identityDao().getByIdentityId(it) != null },
                tokenRef = linkedTokenKey(db, tokenId, tokenBase58, networkRaw, existing?.tokenRef),
                createdAt = existing?.createdAt ?: java.util.Date(),
                lastUpdated = now(),
                lastSyncedAt = now(),
            )
            if (existing == null) db.tokenDao().insertBalance(row) else db.tokenDao().updateBalance(row)
        }
        0
    }

    /**
     * Network a token balance callback writes to: the wallet's, else this
     * handler's manager network. The identity-token sync sends its rows under
     * the all-zero wallet id, which names no wallet. Null only for an
     * unscoped handler (tests) on an unknown wallet.
     */
    private suspend fun balanceNetwork(db: DashDatabase, walletId: ByteArray): Int? =
        db.walletDao().getByWalletId(walletId)?.networkRaw ?: network?.ffiValue

    /** Canonical base58 token id per saved token key; a pure function, so cached. */
    private val canonicalTokenIdCache = java.util.concurrent.ConcurrentHashMap<String, String>()

    /**
     * The `tokens` row key a balance for [tokenId] links to: the row keyed by
     * [tokenId] itself, else the link the balance row already has, else the
     * saved token on [networkRaw] whose canonical id is [tokenBase58]. Null
     * when no saved token matches; a later upsert links it once the
     * contract is saved.
     */
    private suspend fun linkedTokenKey(
        db: DashDatabase,
        tokenId: ByteArray,
        tokenBase58: String,
        networkRaw: Int,
        existingRef: ByteArray?,
    ): ByteArray? {
        db.tokenDao().getTokenById(tokenId)?.let { return it.id }
        if (existingRef != null) return existingRef
        return db.tokenDao().getTokensByNetwork(networkRaw).firstOrNull { token ->
            val canonical = canonicalTokenIdCache[token.id.toHex()]
                ?: runCatching { canonicalTokenIds.canonicalTokenId(token.contractId, token.position) }
                    .getOrNull()
                    ?.also { canonicalTokenIdCache[token.id.toHex()] = it }
            canonical == tokenBase58
        }?.id
    }

    override fun onPersistTokenBalanceRemoval(
        walletId: ByteArray,
        identityId: ByteArray,
        tokenId: ByteArray,
    ): Int = guarded {
        stage(walletId) { db ->
            val knownNetwork = balanceNetwork(db, walletId)
            if (knownNetwork != null) {
                db.tokenDao().deleteBalanceOnNetwork(tokenId.toBase58String(), identityId, knownNetwork)
            } else {
                db.tokenDao().deleteBalance(tokenId.toBase58String(), identityId)
            }
        }
        0
    }

    // ── Contacts ──────────────────────────────────────────────────────

    /** Marker-less form: same row, no outbound-account marker (stored as NULL). */
    override fun onPersistContactUpsert(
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
    ): Int = onPersistContactUpsert(
        walletId, ownerId, contactId, isOutgoing, senderKeyIndex, recipientKeyIndex,
        accountReference, encryptedPublicKey, encryptedAccountLabel, autoAcceptProof,
        coreHeightCreatedAt, createdAt, paymentChannelBroken, alias, note, isHidden,
        contactAccountLabel, acceptedAccounts,
        hasExternalAccountReference = false,
        externalAccountReference = 0,
    )

    override fun onPersistContactUpsert(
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
    ): Int = guarded {
        stage(walletId) { db ->
            // The owner identity must exist (networkRaw is read off it).
            // Within a round identities apply before contacts, and native
            // stores contact requests only of identities it manages, so it
            // is there; when it is not, the round fails rather than being
            // acknowledged without the row: this store declares the private
            // contact request scan state, so an acknowledged round would let
            // native store a read position past a request that was never
            // saved, and no later scan would read it again.
            val owner = db.identityDao().getByIdentityId(ownerId)
                ?: throw IllegalStateException("contact request owner identity is not persisted")
            db.dashpayDao().upsertContactRequest(
                DashpayContactRequestEntity(
                    networkRaw = owner.networkRaw,
                    ownerIdentityId = ownerId,
                    contactIdentityId = contactId,
                    isOutgoing = isOutgoing,
                    senderKeyIndex = senderKeyIndex,
                    recipientKeyIndex = recipientKeyIndex,
                    accountReference = accountReference,
                    encryptedPublicKey = encryptedPublicKey,
                    encryptedAccountLabel = encryptedAccountLabel,
                    autoAcceptProof = autoAcceptProof,
                    coreHeightCreatedAt = coreHeightCreatedAt,
                    createdAtMillis = createdAt,
                    paymentChannelBroken = paymentChannelBroken,
                    contactAlias = alias,
                    contactNote = note,
                    contactHidden = isHidden,
                    contactAccountLabel = contactAccountLabel,
                    contactAcceptedAccounts = encodeAcceptedAccounts(acceptedAccounts),
                    externalAccountReference =
                        if (hasExternalAccountReference) externalAccountReference else null,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    /**
     * One per-sender ignore delta (mirror of the Swift
     * `persistContacts` `ignored` loop). An ignore (`isIgnored == true`)
     * drops **every** incoming request row from the sender — suppression
     * is per-sender, so rotated (bumped-`accountReference`) requests go
     * too — and upserts the durable [DashpayIgnoredSenderEntity] row the
     * restore path rehydrates the Rust `ignored_senders` set from. An
     * un-ignore deletes that row so the sender's requests resurface on
     * the next sweep (the Rust side rewinds the cursor to re-fetch them).
     */
    override fun onPersistContactIgnored(
        walletId: ByteArray,
        ownerId: ByteArray,
        senderId: ByteArray,
        isIgnored: Boolean,
    ): Int = guarded {
        stage(walletId) { db ->
            if (isIgnored) {
                db.dashpayDao().deleteContactRequest(ownerId, senderId, isOutgoing = false)
                // The owner identity must exist (networkRaw is read off it);
                // the round fails otherwise, as for a contact upsert.
                val owner = db.identityDao().getByIdentityId(ownerId)
                    ?: throw IllegalStateException("ignored sender owner identity is not persisted")
                db.dashpayDao().upsertIgnoredSender(
                    DashpayIgnoredSenderEntity(
                        networkRaw = owner.networkRaw,
                        ownerIdentityId = ownerId,
                        ignoredSenderId = senderId,
                        ignoredAt = now(),
                    ),
                )
            } else {
                db.dashpayDao().deleteIgnoredSender(ownerId, senderId)
            }
        }
        0
    }

    /**
     * One cached contact-profile delta riding an identity upsert (mirror
     * of the Swift `upsertDashpayContactProfiles` loop). A present entry
     * upserts the [DashpayContactProfileEntity] row; a tombstone
     * (`isPresent == false` — the contact removed their on-chain
     * profile) DELETEs it, so a stale name/avatar can't outlive the
     * on-chain deletion.
     */
    @Suppress("LongParameterList")
    override fun onPersistContactProfileDelta(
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
        corePaymentAddress: ByteArray?,
        platformPaymentAddress: ByteArray?,
        shieldedAddress: ByteArray?,
    ): Int = guarded {
        stage(walletId) { db ->
            // Owner identity must exist (networkRaw is read off it). In the
            // real flow this lookup always succeeds: the identity upsert is
            // staged into the same buffer BEFORE its contact-profile deltas
            // (persist_identity_upsert loops the deltas after the identity
            // call), so at replay the owner row is visible in the same
            // transaction. The skip is defensive, matching the sibling
            // contact paths.
            val owner = db.identityDao().getByIdentityId(ownerId) ?: return@stage
            if (isPresent) {
                db.dashpayDao().upsertContactProfile(
                    DashpayContactProfileEntity(
                        networkRaw = owner.networkRaw,
                        ownerIdentityId = ownerId,
                        contactIdentityId = contactId,
                        displayName = displayName,
                        publicMessage = publicMessage,
                        bio = bio,
                        avatarUrl = avatarUrl,
                        avatarHash = avatarHash.takeIf { avatarHashPresent },
                        avatarFingerprint = avatarFingerprint.takeIf { avatarFingerprintPresent },
                        corePaymentAddress = corePaymentAddress,
                        platformPaymentAddress = platformPaymentAddress,
                        shieldedAddress = shieldedAddress,
                        checkedAtMs = checkedAtMs,
                        lastUpdated = now(),
                    ),
                )
            } else {
                db.dashpayDao().deleteContactProfile(owner.networkRaw, ownerId, contactId)
            }
        }
        0
    }

    override fun onPersistContactRemovalSent(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
    ): Int = guarded {
        stage(walletId) { db -> db.dashpayDao().deleteContactRequest(ownerId, contactId, true) }
        0
    }

    override fun onPersistContactRemovalIncoming(
        walletId: ByteArray,
        ownerId: ByteArray,
        contactId: ByteArray,
    ): Int = guarded {
        stage(walletId) { db -> db.dashpayDao().deleteContactRequest(ownerId, contactId, false) }
        0
    }

    // ── Asset locks ───────────────────────────────────────────────────

    override fun onPersistAssetLockUpsert(
        walletId: ByteArray,
        outPoint: ByteArray,
        transactionBytes: ByteArray,
        accountIndex: Int,
        fundingType: Byte,
        identityIndex: Int,
        amountDuffs: Long,
        status: Byte,
        proofBytes: ByteArray?,
    ): Int = guarded {
        // An identity recipient that follows this upsert in the round rides
        // with the row; one that arrives alone is an assignment.
        val round = openRound(walletId)
        round?.upsertedAssetLocks?.add(encodeOutPointHex(outPoint))
        stage(walletId) { db ->
            val outPointHex = encodeOutPointHex(outPoint)
            val existing = db.assetLockDao().getByOutPointHex(outPointHex)
            // A snapshot naming another identity, or other Platform-address
            // recipients, than the stored row's is judged against the row as
            // it was before this upsert, as the SQLite store judges it:
            // refused, failing the round, for a live row; skipped whole for a
            // terminal one, which pays no one again. Checked after the
            // upsert, it would let a stale `Consumed` snapshot mark a live
            // lock consumed.
            if (existing != null) {
                val conflict = when {
                    changesRecorded(
                        existing.identityRecipientId,
                        round?.incomingIdentityRecipients?.get(outPointHex),
                    ) -> "a different identity recipient"
                    changesRecorded(
                        existing.platformAddressRecipients,
                        round?.incomingPlatformAddressRecipients?.get(outPointHex),
                    ) -> "different Platform-address recipients"
                    else -> null
                }
                if (conflict != null) {
                    if (isTerminalAssetLockStatus(existing.statusRaw)) {
                        Log.w(TAG, "snapshot for consumed asset lock $outPointHex names $conflict; skipped")
                        return@stage
                    }
                    error("asset lock $outPointHex already records $conflict")
                }
            }
            // Consumed (4) is the terminal lifecycle state — never let a
            // non-Consumed snapshot regress it. Writers race: the
            // wallet-event adapter's batched drain can deliver a stale
            // reconstruction/enrichment snapshot AFTER the live flow's
            // synchronous consumption write, and this upsert is otherwise
            // last-write-wins. Mirrors the same guard in
            // `AssetLockChangeSet::merge`, the rs-platform-wallet-storage
            // sqlite upsert, and Swift `persistAssetLocks`
            // (PlatformWalletPersistenceHandler.swift:270). All other
            // transitions stay last-write-wins because non-terminal
            // statuses legitimately move both ways.
            //
            // DrainCompleted (6) and Refunded (7) are terminal too, and
            // outrank Consumed: they are receipts that also say how the lock
            // was used, a finished wallet drain or a payment whose recorded
            // payees were not paid. A Consumed row may still become one, and
            // nothing replaces it, so a refund never turns into a payment.
            val incomingStatus = status.toInt() and 0xFF
            if (existing != null &&
                assetLockUpsertRegressesTerminal(existing.statusRaw, incomingStatus)
            ) {
                return@stage
            }
            db.assetLockDao().upsert(
                AssetLockEntity(
                    outPointHex = outPointHex,
                    walletId = walletId,
                    transactionBytes = transactionBytes,
                    fundingTypeRaw = fundingType.toInt() and 0xFF,
                    identityIndexRaw = identityIndex,
                    accountIndexRaw = accountIndex,
                    amountDuffs = amountDuffs,
                    statusRaw = incomingStatus,
                    proofBytes = proofBytes,
                    // The id and the recorded recipients arrive through their
                    // own callbacks, after this one; a later status upsert
                    // must not erase them.
                    operationId = existing?.operationId,
                    shieldedRecipientRaw43 = existing?.shieldedRecipientRaw43,
                    identityRecipientId = existing?.identityRecipientId,
                    platformAddressRecipients = existing?.platformAddressRecipients,
                    createdAt = existing?.createdAt ?: java.util.Date(),
                    updatedAt = now(),
                ),
            )
            // Spend-visibility reconcile: an asset-lock tx burns its value
            // into the special-tx PAYLOAD and often has no wallet-owned
            // standard output, so SPV block matching can miss it entirely —
            // the spender's transaction row then never leaves mempool
            // context and onWalletChangesetTransaction's in-block flip never
            // runs, leaving the funding TXOs isSpent=0 (spendingTxid set)
            // FOREVER. The lock's own STATUS is a signal that provably
            // does arrive (the proof wait drives it): once it reaches
            // InstantSendLocked (2) the network has locked the inputs, so
            // flip the linked TXOs here. Monotonic, and keyed strictly to
            // TXOs already linked to THIS lock's funding txid.
            if (incomingStatus >= ASSET_LOCK_STATUS_INSTANT_SEND_LOCKED) {
                val fundingTxid = outpointTxid(outPoint)
                db.txoDao().markSpentBySpendingTxid(fundingTxid, now())
            }
        }
        0
    }

    /**
     * Port of `persistAssetLockOperationId` in
     * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletPersistenceHandler.swift`.
     * Staged into the round, behind the lock's own upsert, and checked when
     * the round commits: the row must be there, must not carry a different
     * id, and no other lock of the wallet may carry this one. Any of those
     * fails the commit, so the row and its id land together or not at all.
     * Refused outside a round, where there would be no upsert to ride with.
     */
    override fun onPersistAssetLockOperationId(
        walletId: ByteArray,
        outPoint: ByteArray,
        operationId: ByteArray,
    ): Int = guarded {
        require(outPoint.size == RAW_OUT_POINT_SIZE) {
            "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
        }
        require(operationId.size == NativePersistenceBridge.ASSET_LOCK_OPERATION_ID_SIZE) {
            "asset-lock operation id must be " +
                "${NativePersistenceBridge.ASSET_LOCK_OPERATION_ID_SIZE} bytes, got ${operationId.size}"
        }
        val round = checkNotNull(openRound(walletId)) {
            "an asset-lock operation id is stored only inside a changeset round"
        }
        val outPointHex = encodeOutPointHex(outPoint)
        val id = operationId.copyOf()
        round.ops.add { db ->
            val dao = db.assetLockDao()
            val row = dao.getByOutPointHex(outPointHex)
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; its operation id has no row")
            val previous = row.operationId
            check(previous == null || previous.contentEquals(id)) {
                "asset lock $outPointHex already carries a different operation id"
            }
            check(dao.countOtherLocksWithOperationId(walletId, id, outPointHex) == 0) {
                "another asset lock of this wallet already carries this operation id"
            }
            if (previous == null) {
                check(dao.setOperationId(outPointHex, id) == 1) {
                    "asset lock $outPointHex vanished before its operation id was stored"
                }
            }
        }
        0
    }

    /**
     * Port of `loadAssetLockOperationId` in the same Swift file. A lock that
     * is not stored and an id of the wrong size both throw, failing the
     * native load: neither is evidence that the lock has no operation id.
     */
    override fun onLoadAssetLockOperationId(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
        loadOrThrow {
            require(outPoint.size == RAW_OUT_POINT_SIZE) {
                "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
            }
            val outPointHex = encodeOutPointHex(outPoint)
            val row = runBlockingResult { database.assetLockDao().getByOutPointHex(outPointHex) }
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; cannot read its operation id")
            row.operationId?.also { id ->
                check(id.size == NativePersistenceBridge.ASSET_LOCK_OPERATION_ID_SIZE) {
                    "asset lock $outPointHex stores an operation id of ${id.size} bytes"
                }
            }
        }

    /**
     * Port of `persistAssetLockShieldedRecipient` in
     * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletPersistenceHandler.swift`.
     * Staged into the round, behind the lock's own upsert, and checked when
     * the round commits: the row must be there and must not carry a
     * different recipient. Either failure fails the commit, so the row and
     * its recipient land together or not at all. Refused outside a round,
     * where there would be no upsert to ride with.
     */
    override fun onPersistAssetLockShieldedRecipient(
        walletId: ByteArray,
        outPoint: ByteArray,
        recipientRaw43: ByteArray,
    ): Int = guarded {
        require(outPoint.size == RAW_OUT_POINT_SIZE) {
            "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
        }
        require(recipientRaw43.size == NativePersistenceBridge.ASSET_LOCK_SHIELDED_RECIPIENT_SIZE) {
            "asset-lock shielded recipient must be " +
                "${NativePersistenceBridge.ASSET_LOCK_SHIELDED_RECIPIENT_SIZE} bytes, " +
                "got ${recipientRaw43.size}"
        }
        val round = checkNotNull(openRound(walletId)) {
            "an asset-lock shielded recipient is stored only inside a changeset round"
        }
        val outPointHex = encodeOutPointHex(outPoint)
        val recipient = recipientRaw43.copyOf()
        round.ops.add { db ->
            val dao = db.assetLockDao()
            val row = dao.getByOutPointHex(outPointHex)
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; its shielded recipient has no row")
            val previous = row.shieldedRecipientRaw43
            check(previous == null || previous.contentEquals(recipient)) {
                "asset lock $outPointHex already carries a different shielded recipient"
            }
            if (previous == null) {
                check(dao.setShieldedRecipient(outPointHex, recipient) == 1) {
                    "asset lock $outPointHex vanished before its shielded recipient was stored"
                }
            }
        }
        0
    }

    /**
     * Port of `loadAssetLockShieldedRecipient` in the same Swift file. A lock
     * that is not stored and a recipient of the wrong size both throw,
     * failing the native load: a missing row is a failed read, not a lock
     * without a recipient, and a stored value of the wrong size is
     * corruption, not absence.
     */
    override fun onLoadAssetLockShieldedRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
        loadOrThrow {
            require(outPoint.size == RAW_OUT_POINT_SIZE) {
                "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
            }
            val outPointHex = encodeOutPointHex(outPoint)
            val row = runBlockingResult { database.assetLockDao().getByOutPointHex(outPointHex) }
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; cannot read its shielded recipient")
            row.shieldedRecipientRaw43?.also { checkShieldedRecipientSize(row.outPointHex, it) }
        }

    override fun onPersistAssetLockRemoval(walletId: ByteArray, outPoint: ByteArray): Int = guarded {
        stage(walletId) { db ->
            // The terminal rule (a Consumed, DrainCompleted or Refunded row is
            // retained, so a removal reaching one is a stale write) lives in
            // the DAO's `statusRaw NOT IN (4, 6, 7)` clause (see
            // `AssetLockDao.deleteByOutPointHex`), the same predicate the
            // SQLite store's DELETE carries; mirrors Swift `persistAssetLocks`
            // (PlatformWalletPersistenceHandler.swift).
            db.assetLockDao().deleteByOutPointHex(encodeOutPointHex(outPoint))
        }
        0
    }

    /**
     * The identity an unbound identity top-up pays, for the lock at
     * [outPoint] (`on_persist_asset_lock_identity_recipient_fn`). Staged into
     * the round and checked when it commits, as the shielded recipient is:
     * the row must be there and must not record a different identity, or the
     * commit fails and the row and its recipient land together or not at
     * all. Refused outside a round.
     *
     * Native sends it in one of two rounds, which the SQLite store
     * (`rs-platform-wallet-storage`, `schema::asset_locks`) treats apart:
     * - After the row's upsert in the same round: a different identity for a
     *   terminal ([isTerminalAssetLockStatus]) row is skipped, not refused.
     *   Nothing can pay from that lock again, so a snapshot naming another
     *   identity is stale, and refusing it would fail the whole changeset.
     * - Alone, in an assignment round (`assign_identity_recipient`): a
     *   terminal row is refused even when it records none, since the lock
     *   may already have paid, and a row recording another identity is
     *   refused too.
     *
     * A consumed row keeps the recipient it records either way.
     */
    override fun onPersistAssetLockIdentityRecipient(
        walletId: ByteArray,
        outPoint: ByteArray,
        identityId: ByteArray,
    ): Int = guarded {
        require(outPoint.size == RAW_OUT_POINT_SIZE) {
            "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
        }
        require(identityId.size == NativePersistenceBridge.ASSET_LOCK_IDENTITY_RECIPIENT_SIZE) {
            "asset-lock identity recipient must be " +
                "${NativePersistenceBridge.ASSET_LOCK_IDENTITY_RECIPIENT_SIZE} bytes, " +
                "got ${identityId.size}"
        }
        val round = checkNotNull(openRound(walletId)) {
            "an asset-lock identity recipient is stored only inside a changeset round"
        }
        val outPointHex = encodeOutPointHex(outPoint)
        val identity = identityId.copyOf()
        val assignment = outPointHex !in round.upsertedAssetLocks
        if (!assignment) round.incomingIdentityRecipients[outPointHex] = identity
        round.ops.add { db ->
            val dao = db.assetLockDao()
            val row = dao.getByOutPointHex(outPointHex)
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; its identity recipient has no row")
            val previous = row.identityRecipientId
            val terminal = isTerminalAssetLockStatus(row.statusRaw)
            if (previous != null && !previous.contentEquals(identity)) {
                if (terminal && !assignment) {
                    Log.w(TAG, "identity recipient for consumed asset lock $outPointHex differs; skipped")
                    return@add
                }
                error("asset lock $outPointHex already records a different identity recipient")
            }
            check(!(assignment && terminal && previous == null)) {
                "asset lock $outPointHex is consumed; no identity recipient can be assigned"
            }
            if (previous == null) {
                check(dao.setIdentityRecipient(outPointHex, identity) == 1) {
                    "asset lock $outPointHex vanished before its identity recipient was stored"
                }
            }
        }
        0
    }

    /**
     * The identity recipient stored for the restored lock at [outPoint]
     * (`on_load_asset_lock_identity_recipient_fn`), or null when it records
     * none. A lock that is not stored and a recipient of the wrong size both
     * throw, failing the native load: neither is evidence that the lock pays
     * no one.
     */
    override fun onLoadAssetLockIdentityRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
        loadOrThrow {
            require(outPoint.size == RAW_OUT_POINT_SIZE) {
                "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
            }
            val outPointHex = encodeOutPointHex(outPoint)
            val row = runBlockingResult { database.assetLockDao().getByOutPointHex(outPointHex) }
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; cannot read its identity recipient")
            row.identityRecipientId?.also { identity ->
                check(identity.size == NativePersistenceBridge.ASSET_LOCK_IDENTITY_RECIPIENT_SIZE) {
                    "asset lock $outPointHex stores an identity recipient of ${identity.size} bytes"
                }
            }
        }

    /**
     * The Platform addresses an external Platform-address funding pays, for
     * the lock at [outPoint]
     * (`on_persist_asset_lock_platform_address_recipients_fn`): native's
     * opaque record, stored as given. Staged into the round behind the lock's
     * own upsert and checked when it commits, by the rules of the SQLite store
     * (`rs-platform-wallet-storage`, `schema::asset_locks`): the row must be
     * there, and a live one must not hold other bytes, or the commit fails and
     * the row and its recipients land together or not at all. Other bytes for
     * a terminal row are stale and skipped, since nothing can pay from that
     * lock again. Refused without the lock's upsert in the same round: unlike
     * an identity recipient, these are never assigned to a stored row.
     */
    override fun onPersistAssetLockPlatformAddressRecipients(
        walletId: ByteArray,
        outPoint: ByteArray,
        recipients: ByteArray,
    ): Int = guarded {
        require(outPoint.size == RAW_OUT_POINT_SIZE) {
            "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
        }
        val outPointHex = encodeOutPointHex(outPoint)
        checkPlatformAddressRecipientsSize(outPointHex, recipients)
        val round = checkNotNull(openRound(walletId)) {
            "asset-lock Platform-address recipients are stored only inside a changeset round"
        }
        check(outPointHex in round.upsertedAssetLocks) {
            "asset lock $outPointHex was not upserted in this round; its recipients cannot be assigned"
        }
        val record = recipients.copyOf()
        round.incomingPlatformAddressRecipients[outPointHex] = record
        round.ops.add { db ->
            val dao = db.assetLockDao()
            val row = dao.getByOutPointHex(outPointHex)
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; its Platform-address recipients have no row")
            val previous = row.platformAddressRecipients
            if (changesRecorded(previous, record)) {
                check(isTerminalAssetLockStatus(row.statusRaw)) {
                    "asset lock $outPointHex already records different Platform-address recipients"
                }
                Log.w(TAG, "Platform-address recipients for consumed asset lock $outPointHex differ; skipped")
            } else if (previous == null) {
                check(dao.setPlatformAddressRecipients(outPointHex, record) == 1) {
                    "asset lock $outPointHex vanished before its Platform-address recipients were stored"
                }
            }
        }
        0
    }

    /**
     * The Platform-address recipients stored for the restored lock at
     * [outPoint] (`on_load_asset_lock_platform_address_recipients_fn`), byte
     * for byte, or null when it records none. A lock that is not stored and a
     * record of an impossible size both throw, failing the native load:
     * neither is evidence that the lock pays this wallet.
     */
    override fun onLoadAssetLockPlatformAddressRecipients(
        walletId: ByteArray,
        outPoint: ByteArray,
    ): ByteArray? =
        loadOrThrow {
            require(outPoint.size == RAW_OUT_POINT_SIZE) {
                "asset-lock outpoint must be $RAW_OUT_POINT_SIZE bytes, got ${outPoint.size}"
            }
            val outPointHex = encodeOutPointHex(outPoint)
            val row = runBlockingResult { database.assetLockDao().getByOutPointHex(outPointHex) }
                ?.takeIf { it.walletId.contentEquals(walletId) }
                ?: error("asset lock $outPointHex is not stored; cannot read its Platform-address recipients")
            row.platformAddressRecipients?.also { checkPlatformAddressRecipientsSize(outPointHex, it) }
        }

    // ── Invitations (DIP-13) ──────────────────────────────────────────

    override fun onPersistInvitationUpsert(
        walletId: ByteArray,
        outPoint: ByteArray,
        fundingIndex: Int,
        amountDuffs: Long,
        expiryUnix: Int,
        createdAtSecs: Int,
        hasInviter: Boolean,
        status: Int,
    ): Int = guarded {
        stage(walletId) { db ->
            val outPointHex = encodeOutPointHex(outPoint)
            val existing = db.invitationDao().getByOutPointHex(outPointHex)
            db.invitationDao().upsert(
                InvitationEntity(
                    outPointHex = outPointHex,
                    rawOutPoint = outPoint,
                    walletId = walletId,
                    fundingIndexRaw = fundingIndex,
                    amountDuffs = amountDuffs,
                    expiryUnix = expiryUnix,
                    createdAtSecs = createdAtSecs,
                    hasInviter = hasInviter,
                    // Claimed/Reclaimed and the reclaim marker are written
                    // locally by the app (Rust emits only Created), so an
                    // existing row keeps them — a Rust re-emit of the same
                    // outpoint must never reset local status.
                    statusRaw = existing?.statusRaw ?: status,
                    reclaimInFlight = existing?.reclaimInFlight ?: false,
                    createdAt = existing?.createdAt ?: java.util.Date(),
                    updatedAt = now(),
                ),
            )
        }
        0
    }

    override fun onPersistInvitationRemoval(walletId: ByteArray, outPoint: ByteArray): Int = guarded {
        stage(walletId) { db -> db.invitationDao().deleteByOutPointHex(encodeOutPointHex(outPoint)) }
        0
    }

    // ── Shielded persist ──────────────────────────────────────────────

    override fun onPersistShieldedNote(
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
    ): Int = guarded {
        stage(walletId) { db ->
            // A re-save never clears a spent flag (see
            // `ShieldedChangeSet::notes_saved`): a sync pass can deliver a
            // note unspent after a concurrent send's round marked it spent.
            val alreadySpent = db.shieldedDao().getNoteByNullifier(nullifier)?.isSpent == true
            db.shieldedDao().upsertNote(
                ShieldedNoteEntity(
                    nullifier = nullifier,
                    walletId = noteWalletId,
                    accountIndex = accountIndex,
                    position = position,
                    cmx = cmx,
                    blockHeight = blockHeight,
                    isSpent = alreadySpent || isSpent.toInt() != 0,
                    value = value,
                    noteData = noteData,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    override fun onPersistShieldedNullifierSpent(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        nullifier: ByteArray,
    ): Int = guarded {
        stage(walletId) { db ->
            val note = db.shieldedDao().getNoteByNullifier(nullifier) ?: return@stage
            if (!note.isSpent) db.shieldedDao().upsertNote(note.copy(isSpent = true, lastUpdated = now()))
        }
        0
    }

    override fun onPersistShieldedOutgoingNote(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        cmx: ByteArray,
        recipient: ByteArray,
        value: Long,
        blockHeight: Long,
        memo: ByteArray,
    ): Int = guarded {
        stage(walletId) { db ->
            db.shieldedDao().upsertOutgoingNote(
                ShieldedOutgoingNoteEntity(
                    walletId = noteWalletId,
                    accountIndex = accountIndex,
                    cmx = cmx,
                    recipient = recipient,
                    value = value,
                    memo = memo,
                    blockHeight = blockHeight,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    override fun onPersistShieldedSyncedIndex(
        walletId: ByteArray,
        noteWalletId: ByteArray,
        accountIndex: Int,
        lastSyncedIndex: Long,
    ): Int = guarded {
        stage(walletId) { db ->
            // Stored as handed over: Rust advances it, and rewinds it to 0 for a resync.
            db.shieldedDao().upsertSyncState(
                ShieldedSyncStateEntity(
                    walletId = noteWalletId,
                    accountIndex = accountIndex,
                    lastSyncedIndex = lastSyncedIndex,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    override fun onPersistShieldedActivity(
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
    ): Int = guarded {
        stage(walletId) { db ->
            db.shieldedDao().upsertActivity(
                ShieldedActivityEntity(
                    walletId = noteWalletId,
                    accountIndex = accountIndex,
                    entryId = entryId,
                    kindTag = kindTag.toInt() and 0xFF,
                    direction = direction.toInt() and 0xFF,
                    status = status.toInt() and 0xFF,
                    amount = amount,
                    fee = fee,
                    hasFee = hasFee,
                    blockHeight = blockHeight,
                    hasBlockHeight = hasBlockHeight,
                    createdAtMs = createdAtMs,
                    identityId = if (hasIdentityId) identityId else ByteArray(0),
                    counterparty = counterparty,
                    memo = memo,
                    noteCmxs = noteCmxs,
                    spentNullifiers = spentNullifiers,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    override fun onPersistShieldedViewingKey(
        walletId: ByteArray,
        keyWalletId: ByteArray,
        accountIndex: Int,
        fvkBytes: ByteArray,
    ): Int = guarded {
        require(walletId.contentEquals(keyWalletId)) {
            "viewing-key entry walletId does not match its persistence batch"
        }
        stage(walletId) { db ->
            // Entity construction is the validation boundary. A malformed
            // fixed-size field returns non-zero immediately (or rolls back
            // the containing changeset) instead of persisting corruption.
            db.shieldedDao().upsertViewingKey(
                ShieldedViewingKeyEntity(
                    walletId = keyWalletId,
                    accountIndex = accountIndex,
                    fvkBytes = fvkBytes,
                    lastUpdated = now(),
                ),
            )
        }
        0
    }

    // ── Load callbacks ────────────────────────────────────────────────

    /**
     * One-shot upgrade heal: promote `isLocal` on wallet-linked identity
     * rows still carrying `false` — the persister used to write a constant
     * `false`, so a wallet's own identities (which are always local) were
     * mis-marked on stores from that era.
     *
     * Promote-only and idempotent; a `true` on an unlinked row (a manual
     * add) is never touched. Runs from the load path because that is the
     * one guaranteed per-launch pass over the store, outside any changeset
     * round — a round in flight would interleave this blanket UPDATE with
     * the round's own staged writes, so it is skipped while one is open
     * and picked up on the next launch. Mirror of Swift
     * `healIdentityIsLocalFlags` (PlatformWalletPersistenceHandler.swift:4688,
     * called from `loadWalletList` :4719).
     *
     * Safe on Android precisely because the Kotlin persister never
     * mislinked `walletId`: it only ever writes the link the FFI entry
     * declared, so "has a wallet link" is exactly "is wallet-owned".
     */
    private suspend fun healIdentityIsLocalFlags() {
        if (buffers.isNotEmpty()) return
        val healed = runCatching { database.identityDao().healIsLocalFlags() }
            .onFailure {
                // Non-fatal: the next launch retries. The restore fetches
                // below read the same rows and are unaffected by a skipped
                // heal (they never consult `isLocal`).
                Log.w(TAG, "load: isLocal heal failed; retrying next launch", it)
            }
            .getOrDefault(0)
        if (healed > 0) {
            Log.i(TAG, "load: healed isLocal on $healed identity row(s)")
        }
    }

    override fun onLoadWalletList(): Array<WalletRestoreData> = loadOrThrow {
        runBlockingResult {
            healIdentityIsLocalFlags()
            // Restorable = wallet with ≥1 account carrying an xpub,
            // scoped to the manager's network (see the constructor doc).
            val wallets = network
                ?.let { database.walletDao().getByNetwork(it.ffiValue) }
                ?: database.walletDao().observeAll().first()
            val out = ArrayList<WalletRestoreData>()
            for (w in wallets) {
                val accounts = database.accountDao().observeByWallet(w.walletId).first()
                    .filter { it.accountExtendedPubKeyBytes?.isNotEmpty() == true }
                    .sortedWith(
                        compareBy(
                            { it.accountType }, { it.accountIndex },
                            { it.registrationIndex }, { it.keyClass },
                        ),
                    )
                if (accounts.isEmpty()) continue
                val specs = accounts.map { a ->
                    AccountSpecData(
                        typeTag = a.accountType.toByte(),
                        standardTag = a.standardTag.toByte(),
                        index = a.accountIndex,
                        registrationIndex = a.registrationIndex,
                        keyClass = a.keyClass,
                        userIdentityId = a.userIdentityId,
                        friendIdentityId = a.friendIdentityId,
                        accountXpubBytes = a.accountExtendedPubKeyBytes ?: ByteArray(0),
                    )
                }.toTypedArray()
                val syncState = database.platformAddressDao().getSyncState(w.walletId)
                // Wallet-owned identities + their public keys, so each
                // restored `Identity` enters the in-memory `IdentityManager`
                // with a populated `public_keys` map — the gap that left
                // cold-started identities keyless and every write rejected
                // at DPP validation (mirror of Swift `buildIdentityRestoreBuffer`).
                val identities = buildIdentityRestoreData(w.walletId, w.networkRaw ?: NETWORK_TESTNET)
                // Cached platform-address balances — re-seeds the Rust
                // provider's per-account balance map + `as_of_height` pins
                // on cold start so the next BLAST sync resumes from the
                // persisted absolute instead of an empty found map. Without
                // this a credit at/below the trusted watermark is lost
                // across relaunches (SH-06). Mirror of the Swift
                // `loadCachedBalances` slice on `loadWalletList`.
                val platformAddressBalances = buildPlatformAddressBalances(w.walletId)
                // Unspent Core UTXOs — rehydrates the funds-bearing
                // accounts' UTXO maps (and via Rust's `update_balance`
                // the Core balance) on cold start. Without this the
                // balance reads 0 after every relaunch until a full SPV
                // re-scan (CORE-06). Mirror of the Swift
                // `buildUtxoRestoreBuffer` slice on `loadWalletList`.
                val utxos = buildUtxoRestoreData(w.walletId)
                // Persisted Core address pools — re-seed each funds
                // account's `AddressPool` so every restored address (incl.
                // those past the gap-limit window) maps back to a
                // derivation path; without this a restored UTXO on an
                // out-of-window address can't be signed after a cold
                // restart. Built from the SAME `accounts` list so each
                // pool's account tuple matches a restored account. Mirror
                // of the Swift `buildCoreAddressPoolBuffer` slice.
                val coreAddressPools = buildCoreAddressPoolData(accounts)
                // Tracked asset locks — rehydrate the Rust
                // `unused_asset_locks` map so a registration / top-up
                // funding flow interrupted mid-flight resumes from its
                // latest persisted status instead of re-deriving a fresh
                // lock. ALL rows (Rust keeps `Consumed` rows as tombstones). Mirror of
                // the Swift `buildAssetLockRestoreBuffer` slice.
                val trackedAssetLocks = buildTrackedAssetLockData(w.walletId)
                // Funding-tx records for the `statusRaw < 2` locks — re-seed
                // the in-memory transactions map so the next chain-lock
                // event can cascade-promote a still-`Broadcast` lock whose
                // block was already chain-locked. Mirror of the Swift
                // `buildUnresolvedAssetLockTxRecordBuffer` slice.
                val unresolvedAssetLockTxRecords =
                    buildUnresolvedAssetLockTxRecordData(w.walletId)
                // Sends no block holds yet, for Rust to apply and broadcast
                // again. Not the funding transaction of an asset lock, whatever
                // the lock's status: the asset-lock resume owns it.
                val lockTxids = trackedAssetLocks.mapTo(HashSet()) { outpointTxid(it.outPoint).toHex() }
                val unconfirmed = buildUnconfirmedTxData(w.walletId, lockTxids)
                val providerSpecialTxs = buildProviderSpecialTxRestoreData(w.walletId)
                // Persisted last-applied chainlock — decoded + stamped onto
                // the restored `WalletMetadata` so the asset-lock-resume
                // CL-from-metadata fallback can fire at launch without
                // waiting for a fresh SPV chainlock. Empty → null / 0
                // Rust-side. Mirror of the Swift `w.lastAppliedChainLockBytes`
                // slice.
                val lastAppliedChainLockBytes =
                    w.lastAppliedChainLockBytes ?: ByteArray(0)
                // Persisted DashPay backfill record — the durable half of the
                // contact rescan guard. Present only when every column is set
                // (one round writes all three); otherwise native treats the
                // wallet as never backfilled and rewinds once, as before.
                val backfillFloor = w.dashPayBackfillFloor
                val backfillRewoundFrom = w.dashPayBackfillRewoundFrom
                val backfillCovered = w.dashPayBackfillCovered
                val hasBackfill =
                    backfillFloor != null && backfillRewoundFrom != null && backfillCovered != null
                out.add(
                    WalletRestoreData(
                        walletId = w.walletId,
                        network = w.networkRaw ?: NETWORK_TESTNET,
                        accountSpecs = specs,
                        platformSyncHeight = syncState?.syncHeight ?: 0L,
                        platformSyncTimestamp = syncState?.syncTimestamp ?: 0L,
                        platformLastKnownRecentBlock = syncState?.lastKnownRecentBlock ?: 0L,
                        birthHeight = w.birthHeight,
                        syncedHeight = w.syncedHeight,
                        // No separate column — Swift reuses syncedHeight.
                        lastProcessedHeight = w.syncedHeight,
                        lastSynced = w.lastSynced,
                        identities = identities,
                        platformAddressBalances = platformAddressBalances,
                        utxos = utxos,
                        coreAddressPools = coreAddressPools,
                        trackedAssetLocks = trackedAssetLocks,
                        unresolvedAssetLockTxRecords = unresolvedAssetLockTxRecords,
                        providerSpecialTxs = providerSpecialTxs,
                        lastAppliedChainLockBytes = lastAppliedChainLockBytes,
                    ).apply {
                        unconfirmedOutgoingTxRecords = unconfirmed.sends
                        unconfirmedRelatedTxRecords = unconfirmed.related
                        unconfirmedInputCoins = unconfirmed.inputCoins
                        if (hasBackfill) {
                            hasDashPayBackfill = true
                            dashPayBackfillFloor = backfillFloor!!
                            dashPayBackfillRewoundFrom = backfillRewoundFrom!!
                            dashPayBackfillCovered = backfillCovered!!
                        }
                    },
                )
            }
            out.toTypedArray()
        }
    }

    override fun onLoadShieldedNotes(): Array<ShieldedNoteData> = loadOrThrow {
        runBlockingResult {
            // Shielded rows carry no wallet FK — read the whole table
            // directly (mirror of the Swift loader's fetch-all).
            database.shieldedDao().getAllNotes().map { n ->
                ShieldedNoteData(
                    walletId = n.walletId,
                    accountIndex = n.accountIndex,
                    position = n.position,
                    cmx = n.cmx,
                    nullifier = n.nullifier,
                    blockHeight = n.blockHeight,
                    isSpent = if (n.isSpent) 1 else 0,
                    value = n.value,
                    noteData = n.noteData,
                )
            }.toTypedArray()
        }
    }

    override fun onLoadShieldedOutgoingNotes(): Array<ShieldedOutgoingNoteData> =
        loadOrThrow {
            runBlockingResult {
                database.shieldedDao().getAllOutgoingNotes()
                    .filter { it.recipient.size == 43 }
                    .map { n ->
                        ShieldedOutgoingNoteData(
                            walletId = n.walletId,
                            accountIndex = n.accountIndex,
                            cmx = n.cmx,
                            recipient = n.recipient,
                            value = n.value,
                            blockHeight = n.blockHeight,
                            memo = n.memo,
                        )
                    }.toTypedArray()
            }
        }

    override fun onLoadShieldedSyncStates(): Array<ShieldedSyncStateData> =
        loadOrThrow {
            runBlockingResult {
                database.shieldedDao().getAllSyncStates().map { s ->
                    ShieldedSyncStateData(
                        walletId = s.walletId,
                        accountIndex = s.accountIndex,
                        lastSyncedIndex = s.lastSyncedIndex,
                    )
                }.toTypedArray()
            }
        }

    override fun onLoadShieldedActivity(): Array<ShieldedActivityData> = loadOrThrow {
        runBlockingResult {
            database.shieldedDao().getAllActivity().map { a ->
                ShieldedActivityData(
                    walletId = a.walletId,
                    accountIndex = a.accountIndex,
                    entryId = a.entryId,
                    kindTag = a.kindTag.toByte(),
                    direction = a.direction.toByte(),
                    status = a.status.toByte(),
                    amount = a.amount,
                    fee = a.fee,
                    hasFee = a.hasFee,
                    blockHeight = a.blockHeight,
                    hasBlockHeight = a.hasBlockHeight,
                    createdAtMs = a.createdAtMs,
                    identityId = a.identityId,
                    hasIdentityId = a.identityId.size == 32,
                    counterparty = a.counterparty,
                    memo = a.memo,
                    noteCmxs = a.noteCmxs,
                    spentNullifiers = a.spentNullifiers,
                )
            }.toTypedArray()
        }
    }

    /**
     * A malformed persisted viewing key must fail the native load: an
     * empty array would masquerade as "no persisted key" and silently
     * fall back to mnemonic resolution. The trampoline owns and frees
     * its copied native restore array.
     */
    override fun onLoadShieldedViewingKeys(): Array<ShieldedViewingKeyData> =
        loadOrThrow {
            runBlockingResult {
                val keys = network?.let { lockedNetwork ->
                    database.walletDao().getByNetwork(lockedNetwork.ffiValue)
                        .flatMap { wallet ->
                            database.shieldedDao().getViewingKeysByWallet(wallet.walletId)
                        }
                } ?: database.shieldedDao().getAllViewingKeys()
                keys.map { key ->
                    ShieldedViewingKeyData(
                        walletId = key.walletId,
                        accountIndex = key.accountIndex,
                        fvkBytes = key.fvkBytes,
                    )
                }.toTypedArray()
            }
        }

    /**
     * The stored transaction [txid], or null when this store holds none it
     * can hand over. A failed read throws, as in Swift: Rust's asset-lock
     * proof flow reads the failure as a miss and waits for the SPV event, but
     * its accounting backfill must tell the two apart, since a wallet input
     * whose funding transaction reads as missing could pass for a foreign one
     * (see `get_core_transaction` in
     * `rs-platform-wallet-ffi/src/persistence.rs`).
     *
     * Wallets share the row, and its block is evidence only to one that has a
     * part in it. Any other wallet gets the body as unconfirmed.
     */
    override fun onGetCoreTxRecord(walletId: ByteArray, txid: ByteArray): CoreTxRecordData? =
        loadOrThrow {
            runBlockingResult {
                val tx = database.transactionDao().getByTxid(txid) ?: return@runBlockingResult null
                if (tx.transactionData.isEmpty()) return@runBlockingResult null
                if (tx.context >= CONTEXT_IN_BLOCK &&
                    (tx.blockHash == null || tx.blockHash.size != 32)
                ) {
                    return@runBlockingResult null
                }
                // A row outside every block goes back as it is stored: Rust
                // answers a locked record with a miss, whatever it is asked for.
                val context = if (SharedTransactionRows.isInBlock(tx)) {
                    sharedRows.contextFor(database, txid, tx.context, walletId)
                } else {
                    null
                }
                CoreTxRecordData(
                    contextKind = (context?.context ?: tx.context).toByte(),
                    blockHeight = if (context?.inBlock == true) tx.blockHeight else 0,
                    blockHash = tx.blockHash?.takeIf { context?.inBlock == true } ?: ByteArray(32),
                    blockTimestamp = if (context?.inBlock == true) tx.blockTimestamp else 0,
                    txBytes = tx.transactionData,
                )
            }
        }

    // ── Shared load helpers ───────────────────────────────────────────

    /**
     * Assemble the [IdentityRestoreData] rows for one wallet: every
     * wallet-owned identity plus its public keys, sorted by identity index
     * then key id for a deterministic rehydrated `IndexMap` order (mirror
     * of Swift `buildIdentityRestoreBuffer`).
     *
     * Public-key rows are keyed in Room by the identity's **base58** id
     * (`onPersistIdentityKeyUpsert` writes `identityId.toBase58String()`),
     * so we look them up under that encoding. Discriminant strings
     * (`purpose` / `securityLevel` / `keyType` stored as `rawValue`
     * decimal) parse back to `UInt8`; an unparseable value maps to the
     * out-of-range `255` sentinel so the Rust side drops the row rather
     * than coercing it to MASTER/AUTHENTICATION (matches the Swift
     * `UInt8.max` fallback).
     */
    private suspend fun buildIdentityRestoreData(
        walletId: ByteArray,
        networkRaw: Int,
    ): Array<IdentityRestoreData> {
        val idRows = database.identityDao().observeByWallet(walletId).first()
            .sortedBy { it.identityIndex }
        if (idRows.isEmpty()) return emptyArray()
        return idRows.map { idRow ->
            val base58 = idRow.identityId.toBase58String()
            val keyRows = database.publicKeyDao().observeByIdentityId(base58).first()
                .sortedBy { it.keyId }
                .map { pk ->
                    // ContractBounds → (kind, 32-byte id, doc-type). Inverse
                    // of `contractBoundsIdToJson` on the persist side. The
                    // stored kind decides:
                    //   * no blob          → kind 0 (unbounded)
                    //   * stored kind 3    → kind 3 (ContractGroup, no docType)
                    //   * stored kind 2    → kind 2 with its docType; without
                    //                        one it demotes to kind 1, as the
                    //                        Rust loader does
                    //   * stored kind 1    → kind 1 (SingleContract)
                    //   * stored kind 0, or a kind this build does not know
                    //                      → kind 0, the same fallback the
                    //                        Swift restore path applies,
                    //                        rather than asserting a
                    //                        SingleContract bound the key
                    //                        never had
                    // A NULL stored kind is a legacy row (schema < 13) and
                    // keeps the inference those rows have always used:
                    // blob + docType → kind 2, blob alone → kind 1.
                    // A blob that fails to decode to 32 bytes degrades to
                    // kind 0 rather than crashing FFI marshalling.
                    val boundsId = pk.contractBoundsData?.let { contractBoundsJsonToId(it) }
                    val hasDocType = !pk.contractBoundsDocumentTypeName.isNullOrEmpty()
                    val storedKind = pk.contractBoundsKind
                    val (kind, id) = when {
                        boundsId == null -> 0.toByte() to ByteArray(0)
                        storedKind == 3 -> 3.toByte() to boundsId
                        storedKind == 1 -> 1.toByte() to boundsId
                        storedKind == 2 || storedKind == null ->
                            (if (hasDocType) 2 else 1).toByte() to boundsId
                        else -> 0.toByte() to ByteArray(0)
                    }
                    IdentityKeyRestoreData(
                        keyId = pk.keyId,
                        keyType = (pk.keyType.toIntOrNull() ?: 255).toByte(),
                        purpose = (pk.purpose.toIntOrNull() ?: 255).toByte(),
                        securityLevel = (pk.securityLevel.toIntOrNull() ?: 255).toByte(),
                        readOnly = pk.readOnly,
                        data = pk.publicKeyData,
                        contractBoundsKind = kind,
                        contractBoundsId = id,
                        contractBoundsDocumentType =
                            if (kind.toInt() == 2) pk.contractBoundsDocumentTypeName else null,
                        totalBudgetIsSome = pk.totalBudget != null,
                        totalBudget = pk.totalBudget ?: 0L,
                        expiresAtIsSome = pk.expiresAt != null,
                        expiresAt = pk.expiresAt ?: 0L,
                    ).apply {
                        pk.disabledAt?.let {
                            disabledAtIsSome = true
                            disabledAt = it
                        }
                    }
                }.toTypedArray()
            // DashPay contact rows — pending + established requests with
            // their contactInfo metadata (mirror of the Swift
            // `buildIdentityRestoreBuffer` contact block). Without these,
            // contacts only re-derive from chain on the first sweep and the
            // owner-private metadata is wiped during the DIP-15
            // deferred-publish window.
            val contactRows = database.dashpayDao()
                .getContactRequestsByOwner(idRow.identityId)
                .map { c ->
                    ContactRequestRestoreData(
                        ownerIdentityId = c.ownerIdentityId,
                        contactIdentityId = c.contactIdentityId,
                        isOutgoing = c.isOutgoing,
                        senderKeyIndex = c.senderKeyIndex,
                        recipientKeyIndex = c.recipientKeyIndex,
                        accountReference = c.accountReference,
                        encryptedPublicKey = c.encryptedPublicKey,
                        encryptedAccountLabel = c.encryptedAccountLabel,
                        autoAcceptProof = c.autoAcceptProof,
                        coreHeightCreatedAt = c.coreHeightCreatedAt,
                        createdAtMillis = c.createdAtMillis,
                        paymentChannelBroken = c.paymentChannelBroken,
                        alias = c.contactAlias,
                        note = c.contactNote,
                        isHidden = c.contactHidden,
                        contactAccountLabel = c.contactAccountLabel,
                        acceptedAccounts = decodeAcceptedAccounts(c.contactAcceptedAccounts),
                    ).apply {
                        c.externalAccountReference?.let { reference ->
                            hasExternalAccountReference = true
                            externalAccountReference = reference
                        }
                    }
                }.toTypedArray()
            // Ignored senders (per-sender mute) — restores the Rust
            // `ignored_senders` set so a previously-ignored sender doesn't
            // resurface after a relaunch. Drop any row with a wrong-length
            // id BEFORE handing it to the trampoline (which fails the whole
            // load on a non-32-byte id — same abort-on-corrupt convention
            // as the Swift buffer builder's up-front filter).
            val ignoredRows = database.dashpayDao()
                .getIgnoredSendersByOwner(idRow.identityId)
                .map { it.ignoredSenderId }
                .filter { it.size == 32 }
                .toTypedArray()
            // Payment history — restores the Rust `dashpay_payments` map
            // so Sent entries (and their memos) survive relaunch; the
            // reconcile sweep can only re-derive Received entries.
            val paymentRows = database.dashpayDao()
                .getPaymentsByOwner(idRow.identityId)
                // Wrong-length counterparty ids and empty txids are dropped
                // up front: the Rust restore fold inserts whatever key it is
                // given (an empty txid would land as an "" map key rather
                // than being skipped).
                .filter { it.counterpartyIdentityId.size == 32 && it.txid.isNotEmpty() }
                .map { p ->
                    PaymentRestoreData(
                        txid = p.txid,
                        counterpartyId = p.counterpartyIdentityId,
                        amountDuffs = p.amountDuffs,
                        directionRaw = p.directionRaw.toByte(),
                        statusRaw = p.statusRaw.toByte(),
                        memo = p.memo,
                    )
                }.toTypedArray()
            // Cached contact profiles (present only — tombstones deleted
            // the row at persist time) — restores the Rust
            // `contact_profiles` map so the contacts UI shows names +
            // avatars immediately after relaunch.
            val contactProfileRows = database.dashpayDao()
                .getContactProfilesByOwner(idRow.identityId)
                .filter { it.contactIdentityId.size == 32 }
                .map { cp ->
                    ContactProfileRestoreData(
                        contactId = cp.contactIdentityId,
                        displayName = cp.displayName,
                        bio = cp.bio,
                        avatarUrl = cp.avatarUrl,
                        avatarHash = cp.avatarHash,
                        avatarFingerprint = cp.avatarFingerprint,
                        publicMessage = cp.publicMessage,
                        checkedAtMs = cp.checkedAtMs,
                        corePaymentAddress = cp.corePaymentAddress,
                        platformPaymentAddress = cp.platformPaymentAddress,
                        shieldedAddress = cp.shieldedAddress,
                    )
                }.toTypedArray()
            IdentityRestoreData(
                identityId = idRow.identityId,
                balance = idRow.balance,
                revision = idRow.revision,
                identityIndex = idRow.identityIndex,
                // No `status` column on IdentityEntity (matches Swift, which
                // also lacks it) — fall back to Unknown(0); the next identity
                // sync round re-stamps it via the identity changeset path.
                status = 0,
                // Only what it owns on this wallet's network: a name it sold is history, and
                // the names another network stored for a shared identity are not this wallet's.
                dpnsNames = database.dpnsNameDao()
                    .getAllByIdentityOnNetwork(idRow.identityId, networkRaw)
                    .filter { it.isOwned }
                    .sortedWith(compareBy({ it.acquiredAt }, { it.label }))
                    .map { it.label }
                    .toTypedArray(),
                keys = keyRows,
                contacts = contactRows,
                ignoredSenders = ignoredRows,
                payments = paymentRows,
                contactProfiles = contactProfileRows,
            ).apply {
                // The profile the identity publishes itself, as this wallet's
                // network stored it.
                dashpayProfile = database.dashpayDao().getProfile(networkRaw, idRow.identityId)?.let { own ->
                    ContactProfileRestoreData(
                        contactId = own.identityId,
                        displayName = own.displayName,
                        bio = own.bio,
                        avatarUrl = own.avatarUrl,
                        avatarHash = own.avatarHash,
                        avatarFingerprint = own.avatarFingerprint,
                        publicMessage = own.publicMessage,
                        checkedAtMs = 0,
                        corePaymentAddress = own.corePaymentAddress,
                        platformPaymentAddress = own.platformPaymentAddress,
                        shieldedAddress = own.shieldedAddress,
                    )
                }
            }
        }.toTypedArray()
    }

    /**
     * Assemble the [PlatformAddressBalanceRestoreData] rows for one
     * wallet: every persisted `platform_addresses` row, mapped to the
     * `AddressBalanceEntryFFI` field set so the Rust load path re-seeds
     * the provider's per-account balance map (mirror of the Swift
     * `loadCachedBalances`).
     *
     * The durable derivation metadata (`addressType`, 20-byte
     * `addressHash`, `accountIndex`, `addressIndex`) and the sync-derived
     * state (`balance`, `nonce`, and the `lastSeenHeight` height pin) all
     * round-trip. The height pin (→ `as_of_height`) is load-bearing for
     * ADDR-09: it MUST carry through unchanged, or a persisted credit at
     * or below the trusted watermark is re-gated off and lost after
     * relaunch (SH-06).
     *
     * Rows whose `addressHash` isn't 20 bytes are dropped up front — the
     * trampoline packs exactly `platformAddressBalances.size` fixed-hash
     * `AddressBalanceEntryFFI` slots, so a wrong-length hash would fail
     * the fixed-length read and abort the whole load (matching the
     * abort-on-corrupt convention of the other restore builders; the
     * Swift buffer builder skips the row for the same reason).
     */
    private suspend fun buildPlatformAddressBalances(
        walletId: ByteArray,
    ): Array<PlatformAddressBalanceRestoreData> =
        database.platformAddressDao().observeByWallet(walletId).first()
            .filter { it.addressHash.size == 20 }
            .map { row ->
                PlatformAddressBalanceRestoreData(
                    addressType = row.addressType.toByte(),
                    addressHash = row.addressHash,
                    balance = row.balance,
                    nonce = row.nonce,
                    accountIndex = row.accountIndex,
                    addressIndex = row.addressIndex,
                    // `lastSeenHeight` is the persisted `as_of_height`
                    // pin (see onPersistAddressBalance); a stored `0`
                    // (never-synced) yields to the first pinned absolute
                    // on the Rust load path — the self-healing full
                    // reconcile.
                    asOfHeight = row.lastSeenHeight.toLong(),
                )
            }.toTypedArray()

    /**
     * Build the unchanged provider-special restore POD inputs for one
     * wallet. Membership comes only from the explicit typed-account join,
     * so payload-only transactions require no TXO. Empty raw bodies and
     * malformed block hashes are diagnosed and skipped here; non-empty
     * consensus bytes remain opaque and Rust performs authoritative decode,
     * diagnosing/skipping malformed payloads without crashing.
     */
    private suspend fun buildProviderSpecialTxRestoreData(
        walletId: ByteArray,
    ): Array<ProviderSpecialTxRestoreData> {
        val out = ArrayList<ProviderSpecialTxRestoreData>()
        for (tx in database.transactionDao().getProviderSpecialTransactionsByWallet(walletId)) {
            if (tx.transactionData.isEmpty()) {
                Log.w(TAG, "load: skipping provider transaction with empty consensus bytes")
                continue
            }
            val hash = tx.blockHash ?: ByteArray(32)
            if (hash.size != 32) {
                Log.w(TAG, "load: skipping provider transaction with ${hash.size}-byte block hash")
                continue
            }
            out.add(
                ProviderSpecialTxRestoreData(
                    txBytes = tx.transactionData,
                    contextRaw = tx.context,
                    blockHeight = tx.blockHeight,
                    blockHash = hash,
                    blockTimestamp = tx.blockTimestamp.toLong() and 0xFFFF_FFFFL,
                    blockPosition = tx.blockPosition,
                    hasBlockPosition = tx.hasBlockPosition,
                    firstSeen = tx.firstSeen,
                ),
            )
        }
        return out.toTypedArray()
    }

    /**
     * Whether the transaction [spendingTxid] funds an asset lock the
     * network has already locked (`InstantSendLocked` or beyond).
     *
     * Keyed on the funding TXID alone, never on a single outpoint:
     * DIP-0027 lets one funding transaction carry several credit
     * outputs, and Rust persists each tracked lock under its own
     * credit-output index, so the lock a given spend produced can sit at
     * any vout. Finality belongs to the transaction, so any of its locks
     * reaching InstantSendLocked means the inputs are gone.
     *
     * An unreadable asset-lock table fails the whole load rather than
     * dropping the candidate: silently withholding an output the guard
     * could not judge under-reports the wallet's funds, which is the
     * apparent-data-loss this load path must never produce. Mirror of
     * the Swift loader's `finalizedAssetLockFundingTxids` bail.
     */
    private suspend fun spendByFinalizedAssetLock(db: DashDatabase, spendingTxid: ByteArray): Boolean {
        val status = db.assetLockDao()
            .maxStatusForTxid(spendingTxid.reversedArray().toHex())
        return status != null && status >= ASSET_LOCK_STATUS_INSTANT_SEND_LOCKED
    }

    /**
     * Assemble the [UtxoRestoreData] rows for one wallet: every unspent
     * `txos` row, routed to its owning account for the leading
     * account-tag block the Rust load path uses to file the UTXO into
     * the right funds account (mirror of the Swift
     * `buildUtxoRestoreBuffer`).
     *
     * Routing: Swift reads the txo's parent-account relationship; on
     * Android `txos.accountId` is not populated by the changeset write
     * path, so the owning account resolves through the address instead
     * (`txos.address → core_addresses.accountId → accounts`) with the
     * FK as a fast path when present. Rows that resolve to no account
     * are skipped with a log (the Swift builder skips them the same
     * way) — a UTXO the wallet can't attribute can't be routed.
     *
     * Stale-flag guard: a row still `isSpent = false` whose linked
     * spending tx is already in a block, and settled for this wallet (it
     * recorded the block, or a lock is known), was consumed but missed its flip
     * (pre-reconcile rows; see `onWalletChangesetTransaction`). Handing
     * it back to Rust would overstate the balance as spendable, so it
     * is excluded here. Mempool-linked spends (spending tx not yet
     * in-block) stay IN the restore set — same semantics as iOS, where
     * the post-restart catch-up classifier needs the TXO back to
     * recognise the spend.
     *
     * `prevTxid` must be exactly 32 bytes (the trampoline's fixed-length
     * read aborts the whole load otherwise), so wrong-length rows are
     * pre-dropped like the SH-06 hash filter. Account tags outside the
     * u8 range are dropped for the same reason Swift aborts on them —
     * except here the single row is skipped rather than failing the
     * whole load, matching this builder's per-row-skip convention.
     */
    /** The txid of the transaction that created this coin: the row's own column, else the outpoint's txid half. */
    private fun TxoEntity.creatingTxid(): ByteArray = txid ?: outpoint.copyOfRange(0, minOf(32, outpoint.size))

    private suspend fun buildUtxoRestoreData(walletId: ByteArray): Array<UtxoRestoreData> {
        val rows = database.txoDao().observeUnspentByWallet(walletId).first()
        if (rows.isEmpty()) return emptyArray()
        val out = ArrayList<UtxoRestoreData>(rows.size)
        // The creating transactions' rows, read once for the whole batch:
        // each coin carries its transaction's stored context so the Rust
        // loader can raise a coin that lags its own transaction's
        // confirmation.
        val parentByTxid = chunkedFlatMap(
            rows.map { it.creatingTxid() }.distinctBy { it.toHex() },
        ) { database.transactionDao().getConfirmationsByTxids(it) }
            .associateBy { it.txid.toHex() }
        // Per-call memo of address → account row (a wallet's UTXOs
        // cluster on few addresses/accounts; avoids N duplicate joins).
        val accountByAddress = HashMap<String, AccountEntity?>()
        val accountById = HashMap<Long, AccountEntity?>()
        for (txo in rows) {
            // Stale-flag guard (see doc): consumed-but-unflipped rows
            // must not rehydrate as spendable.
            val spendingTxid = txo.spendingTxid
            if (spendingTxid != null) {
                val spending = database.transactionDao().getByTxid(spendingTxid)
                if (spending != null && SharedTransactionRows.isInBlock(spending) &&
                    sharedRows.contextFor(database, spendingTxid, spending.context, walletId).settled
                ) {
                    continue
                }
                // Asset-lock spender: the lock tx burns its value into the
                // special-tx payload and often has no wallet-owned standard
                // output, so SPV block matching can miss it and its row sits
                // at mempool context FOREVER — the guard above never fires,
                // and every relaunch resurrects the consumed output into the
                // engine's balance. The tracked lock's own status is the
                // finality signal that provably arrives; from
                // InstantSendLocked on this output is gone. Skip it, and
                // heal the flag so isSpent-based readers stop counting it.
                if (spendByFinalizedAssetLock(database, spendingTxid)) {
                    // Heal opportunistically: excluding the row from THIS
                    // restore does not depend on the repair becoming
                    // durable, so a failed write must not fail the load
                    // over one unhealed row. Log and carry on instead,
                    // the way `scrubAliases` treats its cleanup.
                    try {
                        database.txoDao().markSpentByOutpoint(txo.outpoint, now())
                    } catch (t: Throwable) {
                        Log.w(TAG, "load: failed to heal asset-lock-consumed TXO", t)
                    }
                    continue
                }
            }
            val account = resolveTxoOwnerAccount(txo, accountByAddress, accountById)
            if (account == null) {
                Log.w(TAG, "load: skipping UTXO with no resolvable account (address=${txo.address})")
                continue
            }
            if (account.accountType !in 0..255) {
                Log.w(TAG, "load: skipping UTXO with out-of-range accountType=${account.accountType}")
                continue
            }
            val typeTag = account.accountType.toByte()
            val prevTxid = txo.creatingTxid()
            if (prevTxid.size != 32) {
                Log.w(TAG, "load: skipping UTXO with ${prevTxid.size}-byte txid")
                continue
            }
            val parent = parentByTxid[prevTxid.toHex()]
            out.add(
                UtxoRestoreData(
                    typeTag = typeTag,
                    standardTag = account.standardTag.toByte(),
                    accountIndex = account.accountIndex,
                    registrationIndex = account.registrationIndex,
                    keyClass = account.keyClass,
                    userIdentityId = account.userIdentityId,
                    friendIdentityId = account.friendIdentityId,
                    prevTxid = prevTxid,
                    vout = txo.vout,
                    valueDuffs = txo.amount,
                    scriptPubKey = txo.scriptPubKey,
                    height = txo.height,
                    isCoinbase = txo.isCoinbase,
                    isConfirmed = txo.isConfirmed,
                    isInstantLocked = txo.isInstantLocked,
                    isLocked = txo.isLocked,
                    parentContext = parent?.context ?: 0,
                    parentBlockHeight = parent?.blockHeight ?: 0,
                ),
            )
        }
        return out.toTypedArray()
    }

    /**
     * Assemble the [CoreAddressPoolRestoreData] rows for one wallet's
     * accounts: for each account, its persisted `core_addresses` grouped
     * by pool type (external / internal / absent), so the Rust load path
     * can re-seed each funds account's `AddressPool` — restoring the
     * derivation-path mapping for every address, including those past the
     * gap-limit window `ManagedWalletInfo::from_wallet` pre-derives.
     *
     * Without this, a restored UTXO on an out-of-window address has no
     * derivation-path mapping and the wallet cannot sign a core-to-core
     * spend after a cold restart. Mirror of the Swift
     * `buildCoreAddressPoolBuffer`.
     *
     * The account tuple carried on each pool matches an account already
     * present in the restored wallet (built from the SAME `accounts` list
     * `onLoadWalletList` gathered), with empty xpub bytes — the Rust
     * loader ignores the xpub on this path (`account_xpub_bytes` is null on
     * `AccountAddressPoolFFI.account`). Accounts with no persisted
     * addresses emit no pool. Groups are sorted by pool tag to match the
     * Swift ordering.
     */
    private suspend fun buildCoreAddressPoolData(
        accounts: List<AccountEntity>,
    ): Array<CoreAddressPoolRestoreData> {
        val out = ArrayList<CoreAddressPoolRestoreData>()
        for (account in accounts) {
            val rows = database.coreAddressDao().observeByAccount(account.id).first()
            if (rows.isEmpty()) continue
            val spec = AccountSpecData(
                typeTag = account.accountType.toByte(),
                standardTag = account.standardTag.toByte(),
                index = account.accountIndex,
                registrationIndex = account.registrationIndex,
                keyClass = account.keyClass,
                userIdentityId = account.userIdentityId,
                friendIdentityId = account.friendIdentityId,
                // Loader ignores the xpub on this path; the account
                // already carries it via `accountSpecs`.
                accountXpubBytes = ByteArray(0),
            )
            // Group the account's addresses by pool type, then emit one
            // pool per tag in ascending tag order (Swift ordering).
            rows.groupBy { it.poolTypeTag }
                .toSortedMap()
                .forEach { (poolTypeTag, poolRows) ->
                    val addresses = poolRows.map { row ->
                        CoreAddressRestoreData(
                            // `has_public_key` is derived Rust-side from
                            // `publicKey.size == 33`; pass the bytes through.
                            publicKey = row.publicKey,
                            poolTypeTag = poolTypeTag.toByte(),
                            addressIndex = row.addressIndex,
                            isUsed = row.isUsed,
                            addressBase58 = row.address,
                            derivationPath = row.derivationPath,
                        )
                    }.toTypedArray()
                    out.add(
                        CoreAddressPoolRestoreData(
                            account = spec,
                            poolTypeTag = poolTypeTag.toByte(),
                            addresses = addresses,
                        ),
                    )
                }
        }
        return out.toTypedArray()
    }

    /**
     * Assemble the [TrackedAssetLockRestoreData] rows for one wallet: every
     * persisted `asset_locks` row (ALL statuses — the Rust load path
     * `build_unused_asset_locks` keeps `Consumed` rows as recovery
     * tombstones, so a used lock is not rebuilt from the chain as a fresh,
     * unassigned one; this builder emits terminal rows too, matching the
     * Swift `loadCachedAssetLocksOnQueue`).
     *
     * The persisted primary key `outPointHex` is display-order; [decodeOutPointHex]
     * flips it back to the 36-byte wire form the Rust trampoline reads via a
     * fixed-length field. A row that cannot be handed to Rust as it was
     * stored (a malformed key, empty `transactionBytes`, a `fundingTypeRaw` /
     * `statusRaw` outside `0..255`) FAILS the load, as Swift's
     * `loadCachedAssetLocksOnQueue` throws `malformedRecord`. Dropping it
     * instead would hand Rust a wallet without that lock, and a wallet drain
     * reads "no lock carries this operation id" as "not sent": the dropped
     * row could be the very lock a drain dispatched. This is what the
     * `ASSET_LOCK_OPERATION_IDS` capability attests.
     *
     * Without this, an interrupted identity registration re-derives a fresh
     * asset lock on relaunch instead of resuming the persisted one. Mirror
     * of the Swift `buildAssetLockRestoreBuffer`.
     */
    private suspend fun buildTrackedAssetLockData(
        walletId: ByteArray,
    ): Array<TrackedAssetLockRestoreData> {
        val rows = database.assetLockDao().observeByWallet(walletId).first()
        if (rows.isEmpty()) return emptyArray()
        val out = ArrayList<TrackedAssetLockRestoreData>(rows.size)
        for (row in rows) {
            val outPoint = checkNotNull(decodeOutPointHex(row.outPointHex)) {
                "asset-lock row has a malformed outPointHex: ${row.outPointHex}"
            }
            check(row.transactionBytes.isNotEmpty()) {
                "asset-lock row ${row.outPointHex} has empty transactionBytes"
            }
            check(row.fundingTypeRaw in 0..255) {
                "asset-lock row ${row.outPointHex} has fundingTypeRaw out of u8 range: ${row.fundingTypeRaw}"
            }
            check(row.statusRaw in 0..255) {
                "asset-lock row ${row.outPointHex} has statusRaw out of u8 range: ${row.statusRaw}"
            }
            // The recipient itself reaches Rust through
            // `onLoadAssetLockShieldedRecipient`; a corrupt one fails the
            // load here too, as Swift's `loadCachedAssetLocksOnQueue` does.
            row.shieldedRecipientRaw43?.let { checkShieldedRecipientSize(row.outPointHex, it) }
            out.add(
                TrackedAssetLockRestoreData(
                    outPoint = outPoint,
                    transactionBytes = row.transactionBytes,
                    accountIndex = row.accountIndexRaw,
                    fundingType = row.fundingTypeRaw.toByte(),
                    identityIndex = row.identityIndexRaw,
                    amountDuffs = row.amountDuffs,
                    status = row.statusRaw.toByte(),
                    // Rust maps empty → null / 0 (an absent proof).
                    proofBytes = row.proofBytes ?: ByteArray(0),
                ),
            )
        }
        return out.toTypedArray()
    }

    /**
     * Assemble the [UnresolvedAssetLockTxRecordData] rows for one wallet:
     * one per row of [locks] (`statusRaw < 2`, Built / Broadcast) whose
     * funding tx has a matching `transactions` row. The Rust load path
     * re-inserts each into the matching BIP44 account's in-memory
     * `transactions()` map so the next chain-lock event can cascade-promote
     * it via `apply_chain_lock`.
     *
     * The wire-order txid is the first 32 bytes of the decoded outpoint; a
     * malformed outpoint, a missing transaction row, or an empty
     * `transactionData` blob drops the record (Rust can't reconstruct the
     * funding body without its consensus bytes). Mirror of the Swift
     * `buildUnresolvedAssetLockTxRecordBuffer`.
     */
    private suspend fun buildUnresolvedAssetLockTxRecordData(
        walletId: ByteArray,
    ): Array<UnresolvedAssetLockTxRecordData> {
        val locks = database.assetLockDao().getUnresolvedByWallet(walletId)
        if (locks.isEmpty()) return emptyArray()
        val out = ArrayList<UnresolvedAssetLockTxRecordData>(locks.size)
        for (lock in locks) {
            val outPoint = decodeOutPointHex(lock.outPointHex) ?: continue
            val txid = outpointTxid(outPoint)
            val tx = database.transactionDao().getByTxid(txid) ?: continue
            if (tx.transactionData.isEmpty()) continue
            // A block another wallet alone can believe would finish the lock.
            val context = sharedRows.contextFor(database, txid, tx.context, walletId)
            out.add(
                UnresolvedAssetLockTxRecordData(
                    accountIndex = lock.accountIndexRaw,
                    txBytes = tx.transactionData,
                    contextRaw = context.context,
                    blockHeight = if (context.inBlock) tx.blockHeight else 0,
                    blockHash = tx.blockHash?.takeIf { context.inBlock } ?: ByteArray(0),
                    blockTimestamp = if (context.inBlock) tx.blockTimestamp.toLong() else 0,
                    firstSeen = tx.firstSeen,
                ),
            )
        }
        return out.toTypedArray()
    }

    /**
     * What Rust needs to apply and broadcast the wallet's unconfirmed sends
     * again. Without them the coins they spent, which [buildUtxoRestoreData]
     * hands back as unspent, could be spent again.
     *
     * The sends are those no block holds yet
     * (`TransactionDao.getUnconfirmedSends`), oldest first, except the funding
     * transactions of asset locks ([lockTxids]), which the asset-lock resume
     * owns. The wallet's other unconfirmed transactions and the rows of the
     * coins all of them spend go along, for Rust to find a send that can never
     * confirm.
     */
    private suspend fun buildUnconfirmedTxData(walletId: ByteArray, lockTxids: Set<String>): UnconfirmedTxData {
        val sends = database.transactionDao().getUnconfirmedSends(walletId)
            .filter { it.txid.toHex() !in lockTxids }
        val sendTxids = sends.mapTo(HashSet()) { it.txid.toHex() }
        val related = database.transactionDao().getUnconfirmedByWallet(walletId)
            .filter { it.txid.toHex() !in sendTxids }
        logUnconfirmedSends(walletId, sends)

        fun records(rows: List<TransactionEntity>) = rows
            .map { UnconfirmedOutgoingTxRecordData(txid = it.txid, txBytes = it.transactionData, firstSeen = it.firstSeen) }
            .toTypedArray()
        return UnconfirmedTxData(records(sends), records(related), buildUnconfirmedInputCoinData(walletId, sends + related))
    }

    private class UnconfirmedTxData(
        val sends: Array<UnconfirmedOutgoingTxRecordData>,
        val related: Array<UnconfirmedOutgoingTxRecordData>,
        val inputCoins: Array<UnconfirmedInputCoinData>,
    )

    /**
     * The rows of the wallet's coins that [transactions] spend. One whose
     * bytes cannot be decoded names none; Rust drops it.
     */
    private suspend fun buildUnconfirmedInputCoinData(
        walletId: ByteArray,
        transactions: List<TransactionEntity>,
    ): Array<UnconfirmedInputCoinData> {
        val inputs = transactions.flatMap { tx ->
            try {
                storedTransactionInputs.inputOutpoints(tx.txid, tx.transactionData)
            } catch (_: Exception) {
                emptyList()
            }
        }
        return chunkedFlatMap(inputs) { database.txoDao().getClaims(walletId, it) }
            .map {
                UnconfirmedInputCoinData(
                    outpoint = it.outpoint,
                    spendingTxid = it.spendingTxid,
                    spenderContext = it.spenderContext,
                    spenderBlockHeight = it.spenderBlockHeight,
                )
            }
            .toTypedArray()
    }

    /**
     * One line of counts for the load: the sends offered to Rust and how many
     * of them are older than a day. Nothing is logged when there are none.
     */
    private fun logUnconfirmedSends(walletId: ByteArray, offered: List<TransactionEntity>) {
        if (offered.isEmpty()) return
        val dayAgo = nowSeconds() - SECONDS_PER_DAY
        Log.i(
            TAG,
            "load: unconfirmed sends offered=${offered.size} " +
                "olderThanDay=${offered.count { it.firstSeen < dayAgo }} wallet=${logReference(walletId)}",
        )
    }

    // ── Shared write helpers ──────────────────────────────────────────

    /**
     * Upsert an account by its identity tuple. Room forbids `@Upsert` on
     * `accounts` (the surrogate PK + unique tuple would delete-and-reinsert,
     * cascading away children), so we fetch-then-insert/update like Swift.
     */
    private suspend fun upsertAccount(
        db: DashDatabase,
        walletId: ByteArray,
        accountType: Int,
        accountIndex: Int,
        standardTag: Int,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        xpub: ByteArray?,
    ) {
        val existing = fetchAccount(
            db, walletId, accountType, accountIndex, standardTag,
            registrationIndex, keyClass, userIdentityId, friendIdentityId,
        )
        val row = (existing ?: AccountEntity(
            walletId = walletId,
            accountType = accountType,
            accountIndex = accountIndex,
            accountTypeName = accountTypeName(accountType, standardTag),
        )).copy(
            standardTag = standardTag,
            registrationIndex = registrationIndex,
            keyClass = keyClass,
            userIdentityId = userIdentityId,
            friendIdentityId = friendIdentityId,
            accountExtendedPubKeyBytes = xpub ?: existing?.accountExtendedPubKeyBytes,
            accountTypeName = accountTypeName(accountType, standardTag),
            lastUpdated = now(),
        )
        if (existing == null) db.accountDao().insert(row) else db.accountDao().update(row)
    }

    /**
     * Fetch the account matching the full identity tuple. `getByKey`
     * narrows on `(walletId, accountType, accountIndex)`; the remaining
     * fields are verified in code, mirroring the Swift lookup.
     */
    private suspend fun fetchAccount(
        db: DashDatabase,
        walletId: ByteArray,
        accountType: Int,
        accountIndex: Int,
        standardTag: Int,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        // Maps an identity column to its canonical form before comparing,
        // on both sides. The persister's own lookups compare as stored.
        normaliseIdentity: (ByteArray) -> ByteArray = { it },
    ): AccountEntity? = matchingAccounts(
        db, walletId, accountType, accountIndex, standardTag, registrationIndex, keyClass,
        userIdentityId, friendIdentityId, normaliseIdentity,
    ).firstOrNull()

    /** Every account row [fetchAccount] would match, in the order Room returns them. */
    private suspend fun matchingAccounts(
        db: DashDatabase,
        walletId: ByteArray,
        accountType: Int,
        accountIndex: Int,
        standardTag: Int,
        registrationIndex: Int,
        keyClass: Int,
        userIdentityId: ByteArray,
        friendIdentityId: ByteArray,
        normaliseIdentity: (ByteArray) -> ByteArray = { it },
    ): List<AccountEntity> {
        val user = normaliseIdentity(userIdentityId)
        val friend = normaliseIdentity(friendIdentityId)
        return db.accountDao().getByKey(walletId, accountType, accountIndex).filter { c ->
            c.standardTag == standardTag &&
                c.registrationIndex == registrationIndex &&
                c.keyClass == keyClass &&
                normaliseIdentity(c.userIdentityId).contentEquals(user) &&
                normaliseIdentity(c.friendIdentityId).contentEquals(friend)
        }
    }

    private suspend fun coreAddressIdIfPresent(
        db: DashDatabase,
        walletId: ByteArray,
        address: String?,
    ): String? {
        if (address == null) return null
        return if (db.coreAddressDao().getByAddress(walletId, address) != null) address else null
    }

    // ── Wallet deletion (port of PlatformWalletPersistenceHandler.swift
    //    `deleteWalletData` / `identityIdsForWallet`) ───────────────────

    /**
     * The identity ids owned by [walletId] (empty if the wallet row is
     * absent) — port of Swift `identityIdsForWallet(walletId:)`.
     *
     * [PlatformWalletManager.removeWallet] reads these BEFORE the Room
     * wipe so it can purge each identity's Keystore private keys while the
     * `public_keys` rows still exist to enumerate the pubkey hexes.
     */
    suspend fun identityIdsForWallet(walletId: ByteArray): List<ByteArray> =
        runBlockingResult {
            database.identityDao().observeByWallet(walletId).first().map { it.identityId }
        }

    /**
     * Wipe a wallet's Room footprint — port of Swift `deleteWalletData`.
     *
     * SQLite cascades cleanly in one pass (unlike SwiftData, which fatals
     * nullifying a non-optional inverse mid-save and forces the Swift
     * multi-phase delete), so the wallet-owned CASCADE children — accounts
     * → core/platform addresses, transaction accounting rows, and every identity's public keys / DPNS
     * names / DashPay profile / contact requests / contact profiles /
     * payments / ignored senders — drop when their parent row is deleted.
     * The rows this delete must handle explicitly are:
     *  - identities (SET_NULL from wallet, Swift `.nullify`) + their
     *    SET_NULL `token_balances`;
     *  - the walletId-keyed tables with no wallet FK: txos, pending
     *    inputs, asset locks, invitations, platform addresses + sync
     *    state, and the five shielded (Orchard) tables.
     *
     * Idempotent: deleting an already-removed wallet is a
     * no-op.
     *
     * Runs under [withCallbackExclusion] so no persistence callback (and
     * so no changeset commit) can interleave with the cascade. A caller
     * already inside the exclusion (the wallet-deletion sequence) must
     * use [deleteWalletDataLocked] instead — the mutex is not reentrant.
     */
    suspend fun deleteWalletData(walletId: ByteArray) =
        withCallbackExclusion { deleteWalletDataLocked(walletId) }

    /**
     * [deleteWalletData] body; the caller must hold [callbackExclusion]
     * (via [withCallbackExclusion]).
     */
    internal suspend fun deleteWalletDataLocked(walletId: ByteArray) = runBlockingCatching {
        // Discard any open changeset round for this wallet: its staged ops
        // would otherwise commit AFTER the cascade below and resurrect
        // rows for the deleted wallet. The pending/orphaned alias records
        // are dropped too — the wallet-deletion sweep has already consumed
        // them (unioned into its enumeration) before calling this.
        buffers.remove(walletId.toHex())
        pendingRoundAliases.remove(walletId.toHex())
        orphanedAliases.remove(walletId.toHex())
        val deletedIdentities = mutableListOf<String>()
        database.withTransaction {
            deletedIdentities.clear()
            val walletRow = database.walletDao().getByWalletId(walletId)
            val walletNetwork = walletRow?.networkRaw

            // Identities: SET_NULL from wallet, so delete them (and their
            // SET_NULL token balances) explicitly. The identity delete
            // cascades every other identity child (public keys, DPNS
            // names, DashPay rows).
            val identities = database.identityDao().observeByWallet(walletId).first()
            for (identity in identities) {
                deletedIdentities += identity.identityId.toBase58String()
                database.tokenDao().deleteBalancesByIdentity(identity.identityId)
                database.identityDao().deleteByIdentityId(identity.identityId)
            }

            // walletId-keyed tables without a wallet FK — the wallet-row
            // delete below does not reach them.
            database.txoDao().deleteByWallet(walletId)
            database.documentDao().deletePendingInputsByWallet(walletId)
            database.assetLockDao().deleteByWallet(walletId)
            // A re-imported wallet with the same id must not inherit the ids
            // of Max transfers the user chose to forget with the wallet
            // (← Swift `WalletDrainCoordinator.forgetWallet`).
            database.walletDrainOperationDao().deleteByWallet(walletId)
            // Required, not a second line of defence: for a wallet the
            // manager does not hold, Rust reports success before its own purge.
            // Through the DAO and not the store object, which runs on its own
            // thread and belongs to Rust.
            database.pendingOperationDao().deleteByWallet(walletId)
            database.invitationDao().deleteByWallet(walletId)
            database.platformAddressDao().deleteByWallet(walletId)
            database.shieldedDao().deleteNotesByWallet(walletId)
            database.shieldedDao().deleteOutgoingNotesByWallet(walletId)
            database.shieldedDao().deleteActivityByWallet(walletId)
            database.shieldedDao().deleteSyncStatesByWallet(walletId)
            database.shieldedDao().deleteViewingKeysByWallet(walletId)
            // A position record marked unresolved outlives the wallet: its
            // private payment may still execute, and the next load hands it
            // back as retained, so a wallet registered again holds the
            // identity it names.
            database.privateContactScanStateDao().deleteUnmarkedPositionsByWallet(walletId)
            database.privateContactScanStateDao().deleteAddressesByWallet(walletId)
            database.platformP2pqkhAddressDao().deleteByWallet(walletId)

            // The wallet row itself — cascades accounts → core / platform
            // addresses.
            database.walletDao().deleteByWalletId(walletId)

            // Orphan-transaction sweep (Swift's post-delete pass): drop
            // transactions no TXO / pending-input references anymore.
            database.transactionDao().deleteOrphanTransactions()

            database.platformAddressDao().deleteSyncState(walletId)
            if (walletNetwork != null) {
                database.platformAddressDao().deleteSyncState(legacySyncStateKey(walletNetwork))
            }
        }
        // Only AFTER the delete transaction commits: prune every pending
        // repair entry scoped to this wallet. The cascade above removed all
        // of the wallet's identities and their public-key rows, so those
        // entries are now phantoms whose rows and derivation breadcrumbs no
        // longer exist — leaving them would keep signalling hosts to repair
        // keys that can never be re-derived (dashpay/platform#4183 review).
        // Placed past the transaction (not staged with a round) so a throw
        // that rolls the delete back skips this line and preserves the valid
        // signals (Room's cascade cannot mutate this process-local StateFlow).
        // The deleted identities' entries go too, whatever wallet they name:
        // a key of an identity another wallet also holds names the wallet
        // whose slot derives it, which may be that other wallet.
        publishPendingKeyDeltas(
            listOf(PendingKeyDelta.ClearWallet(walletId.toHex())) +
                deletedIdentities.map { PendingKeyDelta.ClearIdentity(it) },
        )
    }

    /**
     * Delete one identity's Room footprint for
     * `org.dashfoundation.dashsdk.wallet.deleteIdentityFromDevice`, in one
     * transaction: its token balances (SET_NULL children), its private
     * contact scan state (a position marked unresolved is kept but rewound to
     * the start, since the history its position covered goes), then the
     * identity row, whose delete cascades its public keys, DPNS names,
     * documents and DashPay rows. SQLite cascades in the same transaction,
     * so there is no SwiftData-style partial delete to order around. After
     * the commit, the identity's pending-repair entries are dropped. A failed
     * transaction deletes nothing and propagates.
     *
     * The caller must hold [callbackExclusion] (via [withCallbackExclusion]).
     * Idempotent: it also runs after the live wallet already removed the
     * identity through [onPersistIdentityRemoval]. An open changeset round is
     * not discarded: it belongs to the whole wallet.
     */
    internal suspend fun deleteIdentityDataLocked(identityId: ByteArray, networkRaw: Int) = runBlockingCatching {
        database.withTransaction { deleteIdentityFootprint(database, identityId, networkRaw) }
        publishPendingKeyDeltas(listOf(PendingKeyDelta.ClearIdentity(identityId.toBase58String())))
    }

    /**
     * An identity's Room footprint, in the caller's transaction: its token
     * balances on [networkRaw] (SET_NULL children, kept per network, so another
     * network's manager keeps its rows for the same identity id; none when
     * [networkRaw] is unknown, which never deletes another network's rows),
     * its private contact scan state (a position
     * marked unresolved kept but rewound to the start), then the identity row,
     * whose delete cascades its public keys, DPNS names, documents and DashPay
     * rows. Shared by [deleteIdentityDataLocked] and [onPersistIdentityRemoval],
     * so a removal Rust persisted leaves no dependent row behind either.
     */
    private suspend fun deleteIdentityFootprint(db: DashDatabase, identityId: ByteArray, networkRaw: Int?) {
        if (networkRaw != null) db.tokenDao().deleteBalancesByIdentityOnNetwork(identityId, networkRaw)
        db.privateContactScanStateDao().deleteUnmarkedPositionsOfIdentity(identityId)
        db.privateContactScanStateDao().rewindMarkedPositionsOfIdentity(identityId)
        db.privateContactScanStateDao().deleteAddressesOwnedBy(identityId)
        db.identityDao().deleteByIdentityId(identityId)
    }

    // ── Pending identity-key bookkeeping (#4053) ──────────────────────

    // Every publish to the map goes through `MutableStateFlow.update`
    // (atomic compare-and-set) rather than a plain read-modify-write on
    // `.value`: the persistence callback publishes on the Rust caller
    // thread while `markIdentityKeyRepaired` can clear from an arbitrary
    // host thread (via PlatformWalletManager.repairIdentityKey). A
    // non-atomic read-then-write could interleave and drop one of the two
    // mutations — losing a record leaves a watch-only key with no queryable
    // pending state, losing a clear leaves a repaired key stale.
    //
    // The mutations themselves are [PendingKeyDelta] values so the upsert
    // callback can STAGE them with the round's [ChangesetBuffer] instead of
    // publishing mid-round (finding de3cf44a71fc): the pending state a delta
    // describes only becomes true when the round's Room transaction commits,
    // and an aborted round must leave no trace. Every delta names identity
    // keys by [IdentityKeyRef] (or by the identity, key id or wallet a
    // removal carries), never by public key data.

    /**
     * One change to the identity keys' repair records, as a round stages it
     * and [applyPendingKeyDeltas] publishes it.
     */
    private sealed class PendingKeyDelta {
        /** [entry]'s key asks for a repair, for [entry]'s reason. */
        class Record(val entry: PendingIdentityKey) : PendingKeyDelta()

        /**
         * A private key of [ref]'s key was verified at [recordedUpTo] (a
         * [pendingKeyRecordSequence] value): by a persist round that stored or
         * matched it, by its repair, or by a signature with its own copy. A
         * record of the key that stands for a verdict up to then is dropped,
         * a later one stands (see [PendingIdentityKey.recordedAtSequence]).
         */
        class ClearRecordedUpTo(val ref: IdentityKeyRef, val recordedUpTo: Long) : PendingKeyDelta()

        /** Key [keyId] of identity [identityIdBase58] is gone, whatever its wallet and type. */
        class ClearIdentityKey(val identityIdBase58: String, val keyId: Int) : PendingKeyDelta()

        /**
         * Key [keyId] of identity [identityIdBase58] is no longer of [keyType]
         * (another key now has that key id), whatever its wallet.
         */
        class ClearIdentityKeyOfType(
            val identityIdBase58: String,
            val keyId: Int,
            val keyType: Int,
        ) : PendingKeyDelta()

        /** Every key of identity [identityIdBase58] is gone. */
        class ClearIdentity(val identityIdBase58: String) : PendingKeyDelta()

        /** Every key of wallet [walletIdHex] is gone. */
        class ClearWallet(val walletIdHex: String) : PendingKeyDelta()
    }

    /**
     * The repair state an open round leaves each identity key in, kept as the
     * round stages its [PendingKeyDelta]s ([ChangesetBuffer.stagedRepair]):
     * per key, the round's last record or clear of it, and the round's bulk
     * clears (an identity, one of its key ids, a wallet), each with its place
     * in the round's staging order. [isPending] answers for one key in O(1)
     * over the published map. Nothing here is ever published: the round's
     * deltas are, when it commits.
     */
    private class StagedRepairState {
        /**
         * The round's last change to one key: a record ([entry]), or a clear
         * ([entry] null), which, with [clearedUpTo], leaves a published
         * record of a verdict after that point standing.
         */
        private class Staged(val entry: PendingIdentityKey?, val order: Long, val clearedUpTo: Long? = null)

        private var order = 0L
        private val byKey = HashMap<IdentityKeyRef, Staged>()
        private val clearedIdentities = HashMap<String, Long>()
        private val clearedIdentityKeys = HashMap<Pair<String, Int>, Long>()
        private val clearedIdentityKeyTypes = HashMap<Triple<String, Int, Int>, Long>()
        private val clearedWallets = HashMap<String, Long>()

        /** Take [delta], just staged with the round, into the per-key state. */
        fun stage(delta: PendingKeyDelta) {
            val at = ++order
            when (delta) {
                is PendingKeyDelta.Record -> byKey[delta.entry.ref] = Staged(delta.entry, at)
                is PendingKeyDelta.ClearRecordedUpTo -> {
                    // A record this round staged after the verification point
                    // stands; otherwise the key is cleared as of the point,
                    // which a published record of a later verdict outlives.
                    val staged = byKey[delta.ref]?.entry
                    if (staged == null || staged.recordedAtSequence <= delta.recordedUpTo) {
                        byKey[delta.ref] = Staged(null, at, clearedUpTo = delta.recordedUpTo)
                    }
                }
                is PendingKeyDelta.ClearIdentityKey ->
                    clearedIdentityKeys[delta.identityIdBase58 to delta.keyId] = at
                is PendingKeyDelta.ClearIdentityKeyOfType ->
                    clearedIdentityKeyTypes[Triple(delta.identityIdBase58, delta.keyId, delta.keyType)] = at
                is PendingKeyDelta.ClearIdentity -> clearedIdentities[delta.identityIdBase58] = at
                is PendingKeyDelta.ClearWallet -> clearedWallets[delta.walletIdHex] = at
            }
        }

        /**
         * Whether [ref]'s key asks for a repair once this round's staged
         * deltas apply over [published]: the round's last change to the key
         * decides, unless a bulk clear came after it; with neither, the
         * published map does.
         */
        fun isPending(ref: IdentityKeyRef, published: Map<IdentityKeyRef, PendingIdentityKey>): Boolean {
            val bulkClearedAt = maxOf(
                clearedIdentities[ref.identityIdBase58] ?: 0L,
                clearedIdentityKeys[ref.identityIdBase58 to ref.keyId] ?: 0L,
                clearedIdentityKeyTypes[Triple(ref.identityIdBase58, ref.keyId, ref.keyType)] ?: 0L,
                clearedWallets[ref.walletIdHex] ?: 0L,
            )
            val staged = byKey[ref]
            return when {
                staged != null && staged.order > bulkClearedAt -> when {
                    staged.entry != null -> true
                    staged.clearedUpTo == null -> false
                    else -> (published[ref]?.recordedAtSequence ?: 0L) > staged.clearedUpTo
                }
                bulkClearedAt > 0L -> false
                else -> ref in published
            }
        }
    }

    /**
     * How many times a [PendingKeyDelta] was applied to a map: once per delta
     * per publication. Staging a delta and asking a key's staged state apply
     * none, so a round of N upserts costs N applications, all at its commit.
     */
    private val pendingKeyDeltaApplications = java.util.concurrent.atomic.AtomicLong()

    /** Test seam: [pendingKeyDeltaApplications]. */
    @VisibleForTesting
    internal val pendingKeyDeltaApplicationsForTesting: Long
        get() = pendingKeyDeltaApplications.get()

    /**
     * [map] with [deltas] applied in order. [map] is copied once, at the
     * first delta that changes it, and returned as it is when none does, so a
     * publication that changes nothing emits nothing. Pure but for one
     * monotonic side effect (a record equal to the held entry moves that
     * entry's place in the staging order forward), so a retried
     * [MutableStateFlow.update] may run it again.
     */
    private fun applyPendingKeyDeltas(
        map: Map<IdentityKeyRef, PendingIdentityKey>,
        deltas: List<PendingKeyDelta>,
    ): Map<IdentityKeyRef, PendingIdentityKey> {
        var copy: LinkedHashMap<IdentityKeyRef, PendingIdentityKey>? = null
        fun writable(): LinkedHashMap<IdentityKeyRef, PendingIdentityKey> =
            copy ?: LinkedHashMap(map).also { copy = it }
        for (delta in deltas) {
            pendingKeyDeltaApplications.incrementAndGet()
            val current: Map<IdentityKeyRef, PendingIdentityKey> = copy ?: map
            when (delta) {
                is PendingKeyDelta.Record -> {
                    val entry = delta.entry
                    val ref = entry.ref
                    val held = current[ref]
                    if (held != null && held == entry) {
                        // The same record again (the same reason in the
                        // same millisecond). A state flow keeps the map it
                        // holds when the new one is equal, so the held entry
                        // stays published: it takes this record's place in
                        // the staging order, or a repair verified in between
                        // would clear a failure recorded after it. Monotonic,
                        // so a retried update applies it alike.
                        held.recordedAtSequence = maxOf(held.recordedAtSequence, entry.recordedAtSequence)
                    } else {
                        writable()[ref] = entry
                    }
                }
                is PendingKeyDelta.ClearRecordedUpTo -> {
                    val held = current[delta.ref]
                    if (held != null && held.recordedAtSequence <= delta.recordedUpTo) {
                        writable().remove(delta.ref)
                    }
                }
                is PendingKeyDelta.ClearIdentityKey -> {
                    val gone = { ref: IdentityKeyRef ->
                        ref.identityIdBase58 == delta.identityIdBase58 && ref.keyId == delta.keyId
                    }
                    if (current.keys.any(gone)) writable().keys.removeAll(gone)
                }
                is PendingKeyDelta.ClearIdentityKeyOfType -> {
                    val gone = { ref: IdentityKeyRef ->
                        ref.identityIdBase58 == delta.identityIdBase58 &&
                            ref.keyId == delta.keyId &&
                            ref.keyType == delta.keyType
                    }
                    if (current.keys.any(gone)) writable().keys.removeAll(gone)
                }
                is PendingKeyDelta.ClearIdentity -> {
                    val gone = { ref: IdentityKeyRef -> ref.identityIdBase58 == delta.identityIdBase58 }
                    if (current.keys.any(gone)) writable().keys.removeAll(gone)
                }
                is PendingKeyDelta.ClearWallet -> {
                    val gone = { ref: IdentityKeyRef -> ref.walletIdHex == delta.walletIdHex }
                    if (current.keys.any(gone)) writable().keys.removeAll(gone)
                }
            }
        }
        return copy ?: map
    }

    /** A record of [entry]'s key, taking the next place in the staging order. */
    private fun recordPendingKeyDelta(entry: PendingIdentityKey): PendingKeyDelta {
        entry.recordedAtSequence = pendingKeyRecordSequence.incrementAndGet()
        return PendingKeyDelta.Record(entry)
    }

    /**
     * Test seam: records [entry] as [onPersistIdentityKeyUpsert] records a
     * failed derive, with the round open for its wallet or published at once.
     * Caller holds [callbackExclusion].
     */
    @VisibleForTesting
    internal fun recordPendingKeyForTesting(entry: PendingIdentityKey) {
        stagePendingKeyDelta(entry.walletIdHex, recordPendingKeyDelta(entry))
    }

    /**
     * Stage [delta] with the wallet's open round (published atomically by
     * [publishPendingKeyDeltas] after the round's transaction commits,
     * discarded on rollback/abort) and take it into the round's per-key
     * state, or publish it immediately when no round is open: the
     * standalone-callback path, whose Room write also commits immediately.
     * Caller must hold [callbackExclusion] (every persist callback does),
     * which also guards [buffers].
     */
    private fun stagePendingKeyDelta(walletIdHex: String, delta: PendingKeyDelta) {
        val buffer = buffers[walletIdHex]
        if (buffer != null) {
            buffer.pendingKeyDeltas.add(delta)
            buffer.stagedRepair.stage(delta)
        } else {
            publishPendingKeyDeltas(listOf(delta))
        }
    }

    /**
     * Whether [ref]'s key asks for a repair as of now: in
     * [pendingIdentityKeys] as [walletIdHex]'s open round, if any, leaves it,
     * so a failure an earlier upsert of the round staged for this same key
     * counts. O(1): read from the round's per-key state
     * ([ChangesetBuffer.stagedRepair]) and the published map, with no delta
     * replayed and nothing copied. Only [ref]'s own record is read; another
     * identity key with the same public key data has its own. Caller holds
     * [callbackExclusion], which guards [buffers].
     */
    private fun isPendingRepairAsStaged(walletIdHex: String, ref: IdentityKeyRef): Boolean {
        val published = _pendingIdentityKeys.value
        return buffers[walletIdHex]?.stagedRepair?.isPending(ref, published) ?: (ref in published)
    }

    /** Publish [deltas] in ONE atomic map update (a committed round's, or one standalone change). */
    private fun publishPendingKeyDeltas(deltas: List<PendingKeyDelta>) {
        if (deltas.isEmpty()) return
        _pendingIdentityKeys.update { map -> applyPendingKeyDeltas(map, deltas) }
    }

    /**
     * Drop [ref]'s pending entry from [pendingIdentityKeys] after a
     * successful out-of-band repair of that key.
     *
     * [onPersistIdentityKeyUpsert] is the only *persist-callback* path that
     * clears a pending entry, but [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.repairIdentityKey]
     * re-derives and stores the private key directly through the deriver,
     * bypassing that callback — so it must call this on success or a repaired
     * key would linger in [pendingIdentityKeys] until an unrelated re-persist
     * happens to fire for the same key. Idempotent: clearing an absent key is a
     * no-op. Publishes immediately: the repair's store already happened
     * out-of-band, not inside any changeset. Only [ref]'s entry: another
     * identity key with the same public key data keeps its own.
     *
     * The clear drops only an entry recorded up to [recordedUpTo] (a
     * [pendingKeyRecordSequence] value): the repair passes its verification
     * point, so a failure staged after the repair verified the stored blob
     * (its Keystore key went bad meanwhile, say) is a newer verdict and
     * stands, wherever it is: published by a round that committed since, or
     * recorded outside a round. By default the point is now.
     *
     * The clear is ALSO appended to every open round's staged deltas (and
     * taken into its per-key state). A round that opened before the repair
     * may have staged a record for this key (a failed derive), which
     * [publishPendingKeyDeltas] would otherwise apply on commit, after this
     * clear, bringing a key whose repaired private key is stored back as
     * pending. Staged after that record, the clear drops it on commit; on
     * rollback the buffer is discarded and the immediate clear stands. Either
     * way the published map matches what is stored. A record staged after the
     * verification point, before or after this call, is not dropped: on
     * commit the round publishes it as the newer verdict. Caller holds
     * [callbackExclusion], which guards [buffers].
     */
    internal fun markIdentityKeyRepaired(
        ref: IdentityKeyRef,
        recordedUpTo: Long = pendingKeyRecordSequence.get(),
    ) {
        val clear = PendingKeyDelta.ClearRecordedUpTo(ref, recordedUpTo)
        publishPendingKeyDeltas(listOf(clear))
        for (buffer in buffers.values) {
            buffer.pendingKeyDeltas.add(clear)
            buffer.stagedRepair.stage(clear)
        }
    }

    /**
     * Re-derive, verify, and durably repair one identity key, key [keyId] of
     * identity [identityId] on wallet [walletId]: the orchestration behind
     * `PlatformWalletManager.repairIdentityKey`, hoisted here so it is
     * unit-testable (the manager cannot be constructed on the JVM) and so it
     * shares this handler's authoritative [pendingIdentityKeys] state.
     *
     * ## One identity key
     *
     * The repair reads that key's own `public_keys` row and acts on its own
     * repair record only: the slot, the key type and the public key data all
     * come from that row, the durable identifier is written on that row, and
     * only that key's pending entry is cleared. Another identity key with the
     * same public key data (a key of another type, or on another identity)
     * shares the stored copy, but not this key's verdict: its record changes
     * only on its own update or repair.
     *
     * ## Derivation source (dashpay/platform#4060 blocker 1)
     *
     * The derivation indices are read from the PERSISTED row's derivation
     * breadcrumbs ([PublicKeyEntity.derivationIdentityIndex] /
     * [PublicKeyEntity.derivationKeyIndex]) — NEVER from a caller-supplied
     * index. A caller-supplied index (e.g. the DPP key id) can derive a
     * DIFFERENT valid scalar that round-trips through encrypt/decrypt fine;
     * the deriver's [PrivateKeyDeriver.deriveAndStore] `force` path then
     * proves the derived PUBLIC key equals the row's data BEFORE persisting
     * and throws [org.dashfoundation.dashsdk.security.IdentityKeyDerivationMismatchException]
     * on mismatch (nothing persisted, pending state untouched). A row with no
     * breadcrumbs cannot be safely repaired, so the repair fails without
     * clearing pending.
     *
     * ## Durability (dashpay/platform#4060 blocker 3)
     *
     * The durable Room write (recording the storage identifier so the restart
     * reconstruction does not resurrect the key) fails CLOSED: if it throws,
     * the pending state is NOT cleared and the failure propagates, so the live
     * session and a subsequent restart agree the repair is still pending. A
     * swallowed durable-write failure that still cleared live pending state
     * would let the session believe the repair was done while a restart's
     * reconstruction resurrected it. Only after the blob is verified
     * recoverable AND the durable write commits is the key dropped from
     * [pendingIdentityKeys].
     *
     * @param verifyRecoverable the real-decrypt probe
     *   (`WalletStorage.probeIdentityKeyRecoverability`) proving the just-written
     *   blob actually opens, asked for the repaired key's data and key type (a
     *   refusal recorded for another key type with the same data does not
     *   fail it); injected by the manager (this handler holds no
     *   `WalletStorage`).
     * @param persistDurableIdentifier the durable Room update, handed the
     *   repaired key ([IdentityKeyRef]), the public key data the repair
     *   verified, and the storage identifier (default:
     *   [recordRepairedIdentifier], which writes the repair's columns on the
     *   key's own `public_keys` row only while it is still that key, and fails
     *   the repair otherwise); a seam so a failed durable write, which must
     *   NOT clear pending, is exercisable in tests. It runs under the callback
     *   exclusion, so it must not call a persistence callback or anything
     *   else that takes it.
     * @return the recorded storage identifier, or null when the deriver
     *   declined to store (pending left intact). Throws (pending left intact)
     *   on a derivation/verification/durable-write failure.
     */
    internal suspend fun repairIdentityKeyDurably(
        walletId: ByteArray,
        identityId: ByteArray,
        keyId: Int,
        verifyRecoverable: suspend (pubkeyHex: String, keyType: Int) -> Boolean,
        abandonStoredKey: suspend (pubkeyHex: String) -> Unit = { pubkeyHex ->
            privateKeyDeriver?.deleteUnownedStored(listOf(pubkeyHex), walletId)
        },
        persistDurableIdentifier: suspend (
            ref: IdentityKeyRef,
            publicKeyData: ByteArray,
            storageIdentifier: String,
        ) -> Unit = { ref, publicKeyData, storageIdentifier ->
            recordRepairedIdentifier(walletId, ref, publicKeyData, storageIdentifier)
        },
    ): String? {
        val identityBase58 = identityId.toBase58String()
        val deriver = privateKeyDeriver
            ?: throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                "identity-key repair for key $keyId of identity $identityBase58 has no " +
                    "private-key deriver wired; the key remains unusable and pending state is " +
                    "left intact",
            )

        // BLOCKER 1: read the derivation indices, the DPP key type (Rust
        // derives the key as the wallet derives that type and checks it is the
        // key) and the key's data from the key's own persisted row, never from
        // the caller. A row lacking breadcrumbs, or whose key type does not
        // read back, cannot be safely repaired (we would have to guess the
        // slot or the type), so fail WITHOUT clearing pending.
        val row = database.publicKeyDao().getByIdentityAndKeyId(identityBase58, keyId)
            ?: throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                "cannot repair key $keyId of identity $identityBase58: no such identity key is " +
                    "stored on this device; pending state left intact",
            )
        val identityIndex = row.derivationIdentityIndex
        val keyIndex = row.derivationKeyIndex
        val keyType = row.keyType.toIntOrNull()
        val publicKeyData = row.publicKeyData
        val pubkeyHex = publicKeyData.toHex()
        if (identityIndex == null || keyIndex == null || keyType == null) {
            throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                "cannot repair identity key $pubkeyHex (key $keyId of identity $identityBase58): " +
                    "no derivation breadcrumbs are persisted for it " +
                    "(derivationIdentityIndex/derivationKeyIndex are null, or its key type does " +
                    "not read back): the correct slot is unknown; pending state left intact",
            )
        }
        val ref = IdentityKeyRef(walletId.toHex(), identityBase58, keyId, keyType)

        // force = true routes through WalletStorage.replacePrivateKey and, in
        // the production deriver, derives the key of the row's type with the
        // row's data as the expected data, so Rust refuses a key that is not
        // this one BEFORE any store: a mismatch throws
        // IdentityKeyDerivationMismatchException here, so nothing below runs
        // and pending is never cleared (BLOCKER 1).
        val storageIdentifier = deriver.deriveAndStore(
            walletId = walletId,
            publicKeyData = publicKeyData,
            identityIndex = identityIndex,
            keyIndex = keyIndex,
            keyType = keyType,
            force = true,
        )?.identifier ?: return null

        // Fence against an identity removal that ran while the key was being
        // derived: the slot was read from a row of this wallet that removal
        // has since deleted, so this store, and the claim it wrote for this
        // wallet, must not outlive it. Checked AFTER the store; a removal
        // still to come records and settles the key itself, as it does so
        // only after the rows are gone. [abandonStoredKey] records the key for
        // cleanup before deleting anything, so a failure there is retried.
        if (database.publicKeyDao().countReferencesForWallet(publicKeyData, walletId) == 0) {
            abandonStoredKey(pubkeyHex)
            throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                "identity-key repair for $pubkeyHex finished after its identity was " +
                    "removed from the device; the repaired key was deleted again",
            )
        }

        // The verification point. The clear below drops only failures staged
        // before it: one staged from here on (an open round whose derive
        // fails after the Keystore key went bad, say) is newer than what the
        // verification sees, and stays pending.
        val verifiedAt = pendingKeyRecordSequence.get()

        // Independent confirmation the stored blob actually decrypts, for
        // this key's type.
        if (!verifyRecoverable(pubkeyHex, keyType)) {
            throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                "identity-key repair stored a blob that does not decrypt for pubkey " +
                    "$pubkeyHex (slot $identityIndex/$keyIndex) — the key remains " +
                    "unusable; pending state left intact",
            )
        }

        // BLOCKER 3: the durable write fails CLOSED. Record the identifier on
        // the key's row so the restart reconstruction does not resurrect this
        // key — but if that write throws, DO NOT clear pending. A swallowed
        // failure that still cleared live state would resurrect the repair
        // after restart while the session believed it was done. Let it
        // propagate; pending stays intact and the repair is retryable. The
        // write names the key that was verified (its wallet, identity, key id,
        // key type and data), so it lands only on a row that is still that key.
        //
        // The write and the clear run in one hold of the callback exclusion
        // (which guards the round buffers; nothing native runs inside it), so
        // no reconstruction, publication or round commit reads the row between
        // them. A refusal at signing recorded after the verification point is
        // newer than the copy this repair verified (a copy written since was
        // refused): the repair then writes nothing and fails, and the key
        // stays pending.
        val keyRow = KeyRow(identityBase58, keyId, keyType)
        withCallbackExclusion {
            val newer = durableVerdicts[keyRow]
            if (newer != null && newer.refused && newer.recordedAt > verifiedAt) {
                throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                    "key $keyId of identity $identityBase58 was refused at signing while it was " +
                        "repaired; nothing was recorded for it, repair it again",
                )
            }
            persistDurableIdentifier(ref, publicKeyData, storageIdentifier)
            // The verdict stands as of the verification point: a round that
            // captured its verdict on the key before it leaves the repaired
            // row as it is, one that captured it after (a copy written since)
            // writes its own.
            durableVerdicts[keyRow] = DurableVerdict(verifiedAt, refused = false)
            // Durable write committed and blob verified: drop this key's
            // pending-repair signal recorded before the verification, from the
            // published map and from any open round's staged deltas.
            markIdentityKeyRepaired(ref, recordedUpTo = verifiedAt)
        }
        return storageIdentifier
    }

    /**
     * The production durable write of [repairIdentityKeyDurably]: the
     * repaired key [ref] names [storageIdentifier], and its repair record is
     * cleared, both its "left unchecked" and its refusal record (the repair
     * stored a private key Rust derived for it and verified its stored copy).
     *
     * One column-scoped `UPDATE`
     * ([org.dashfoundation.dashsdk.persistence.dao.PublicKeyDao.recordRepairedPrivateKey])
     * writes only those three columns, so a write of the row's other columns
     * that committed while the key was repaired (a usage limits update
     * raising its budget or expiry) is kept, and it lands only while the row
     * is still the key that was verified: on an identity of [walletId], the
     * same identity and key id, the same key type and [publicKeyData]. Throws
     * [DashSdkError.PlatformWallet.SigningKeyUnavailable], leaving pending
     * intact, when no such row is left: the row was removed, or replaced by
     * another key under the same key id, while the key was repaired.
     */
    private suspend fun recordRepairedIdentifier(
        walletId: ByteArray,
        ref: IdentityKeyRef,
        publicKeyData: ByteArray,
        storageIdentifier: String,
    ) {
        val updated = database.publicKeyDao().recordRepairedPrivateKey(
            identityId = ref.identityIdBase58,
            keyId = ref.keyId,
            keyType = ref.keyType.toString(),
            publicKeyData = publicKeyData,
            walletId = walletId,
            storageIdentifier = storageIdentifier,
        )
        if (updated == 0) {
            throw DashSdkError.PlatformWallet.SigningKeyUnavailable(
                "key ${ref.keyId} of identity ${ref.identityIdBase58} was removed, or replaced by " +
                    "another key, while it was repaired; nothing was recorded for it",
            )
        }
    }

    /**
     * Durable bookkeeping for a sign-time
     * `KeyPermanentlyInvalidatedException` (#4060 round-2 finding 3): null
     * out `privateKeyKeychainIdentifier` on every `public_keys` row carrying
     * [pubkeyHex], then re-run the pending-repair reconstruction so
     * [pendingIdentityKeys] seeds NOW — not just after the next restart.
     *
     * This is a fact about the stored copy, not a verdict on one identity key:
     * the copy under [pubkeyHex] can no longer be decrypted, and every row
     * that names it (keys of different types or on different identities share
     * one copy) loses it alike. Each such row's "left unchecked" record goes
     * too ([PublicKeyEntity.privateKeyLeftUnchecked]): a check left for later
     * is moot once the copy is gone, so the reconstruction asks for each
     * key's repair. Each row's refusal record
     * ([PublicKeyEntity.privateKeyRefused]) is left as it is: it is a verdict
     * on the key, not on the copy, and a row naming no copy asks for a repair
     * anyway. One column-scoped `UPDATE`
     * ([org.dashfoundation.dashsdk.persistence.dao.PublicKeyDao.clearInvalidatedPrivateKey])
     * writes these two columns and no other, so a concurrent write of a row's
     * other columns (a usage limits update) is kept. What each key's record
     * then says is decided per row, by the reconstruction; a key with this
     * data that it seeds is labeled with the invalidation, any other key it
     * finds needing a repair with the reconstruction's own reason.
     *
     * Load-bearing for LEGACY-alias-backed keys: the legacy Keystore aliases
     * are read-only (no deletion boundary), so after a KPIE the CHEAP
     * capability check keeps reporting the blob signable forever
     * (`hasLegacyKeysKey()` stays true) — the null identifier is the only
     * durable signal the reconstruction's usability filter can see. Harmless
     * for policy-alias keys (their generation-checked deletion already flips
     * the fingerprint gate; this merely accelerates the in-process seed).
     * Wired from `KeystoreSigner`'s identity-key bookkeeping via
     * `PlatformWalletManager`. Rows without derivation breadcrumbs
     * (pre-v8 legacy rows not yet re-persisted) cannot seed a repair slot —
     * the identifier null-out still lands, so they seed as soon as the next
     * persist round back-fills the breadcrumbs.
     *
     * [isStoredPrivateKeyUsable] is the reconstruction's test (see
     * [reconstructPendingIdentityKeysFromPersistence]).
     */
    internal suspend fun recordSigningKeyInvalidated(
        pubkeyHex: String,
        isStoredPrivateKeyUsable: suspend (pubkeyHex: String) -> Boolean,
    ) {
        val publicKeyData = pubkeyHex.hexToByteArray()
        val cleared = database.publicKeyDao().clearInvalidatedPrivateKey(publicKeyData)
        // Informational: no row naming the copy, or none with anything to
        // drop, is a legal outcome.
        Log.i(TAG, "stored copy ${pubkeyHex.take(16)}… permanently invalidated: $cleared row(s) cleared")
        reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = isStoredPrivateKeyUsable,
            reasonFor = { row ->
                if (row.publicKeyData.contentEquals(publicKeyData)) {
                    REASON_INVALIDATED_AT_SIGNING
                } else {
                    REASON_RECONSTRUCTED
                }
            },
        )
    }

    /**
     * Durable bookkeeping for Rust refusing to sign with a stored copy: the
     * private key read from the copy under [pubkeyHex] is not the private key
     * of the key of [keyType] whose data [pubkeyHex] names. [recordInStorage]
     * records the refusal next to the copy (`WalletStorage.recordSignTimeRefusal`)
     * only while the copy still holds the blob that was refused; only then is
     * it recorded here, on every `public_keys` row that is such a key (that
     * data AND that key type: [PublicKeyEntity.privateKeyRefused] set,
     * [PublicKeyEntity.privateKeyLeftUnchecked] cleared), and only those rows
     * are published as pending repair. Returns whether [recordInStorage]
     * recorded it.
     *
     * Rust's verdict depends only on the key type, the public key data and the
     * private key, and every such row shares the one stored copy, so it holds
     * for each of them. A row of another key type with the same data (an
     * `EDDSA_25519_HASH160` key sharing an `ECDSA_HASH160` key's 20 bytes) is
     * not touched: the copy may well be its private key. From then on the
     * refusal outlives whatever is written to the shared copy for another key;
     * only a private key Rust verifies for the key (a persist round's checked
     * derive or check, a signature with its own copy, see
     * [recordSigningKeyAccepted]), or its repair, clears it.
     *
     * Two steps ([flagKeysRefusedAtSigning], then
     * [publishKeysRefusedAtSigning]), each under the callback exclusion. Wired
     * from `KeystoreSigner`'s identity-key bookkeeping via
     * `PlatformWalletManager`, only for the copy stored under the requested
     * bytes themselves; the signer completes the sign when this returns.
     */
    internal suspend fun recordSigningKeyRefused(
        pubkeyHex: String,
        keyType: Int,
        recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean = { whileRecorded ->
            whileRecorded()
            true
        },
    ): Boolean {
        val refusal = flagKeysRefusedAtSigning(pubkeyHex, keyType, recordInStorage) ?: return false
        publishKeysRefusedAtSigning(refusal)
        return true
    }

    /**
     * What [flagKeysRefusedAtSigning] recorded: the rows it flagged (their
     * ids, data and key type) and the refusal's place in the staging order
     * ([pendingKeyRecordSequence]).
     */
    internal class SigningRefusal(
        val rowIds: List<Long>,
        val publicKeyData: ByteArray,
        val keyType: String,
        val recordedAtSequence: Long,
    )

    /**
     * The first step of [recordSigningKeyRefused]: under the callback
     * exclusion, the refusal takes its place in the staging order, then
     * [recordInStorage] records it next to the stored copy; only when it did
     * are the rows of that key type and data selected and flagged by id, in
     * one Room transaction, inside the block [recordInStorage] runs once it
     * found the copy still holding the refused blob and before it marks the
     * copy (in production under WalletStorage's private-key lock, so no new
     * copy of the key is stored between the check and the flag, and no
     * marker is written when the flag fails). Each flagged row's refusal is
     * its newest durable verdict ([durableVerdicts]). Returns null when
     * [recordInStorage] recorded nothing (the copy holds another blob now),
     * and the flagged rows otherwise, none when no row is such a key. A
     * [recordInStorage] that recorded the refusal without running the block
     * still gets the rows flagged, after it.
     *
     * The place is taken before the copy is checked: a repair that verifies
     * a new copy for one of these keys stores it after that check (or the
     * check fails), so it reads a later place and its clear drops this
     * refusal's pending entry ([markIdentityKeyRepaired]); and since the
     * repair's store waits for the flag, the repair's own row write lands
     * after it. Under the exclusion, the check and the flag are one step
     * against a persist round's write of these rows and against
     * [recordSigningKeyAccepted].
     */
    internal suspend fun flagKeysRefusedAtSigning(
        pubkeyHex: String,
        keyType: Int,
        recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
    ): SigningRefusal? = withCallbackExclusion {
        val recordedAt = pendingKeyRecordSequence.incrementAndGet()
        val publicKeyData = pubkeyHex.hexToByteArray()
        val keyTypeText = keyType.toString()
        val dao = database.publicKeyDao()
        var flagged: List<Long>? = null
        val flagRows: suspend () -> Unit = {
            val rows = database.withTransaction {
                val rows = dao.getByPublicKeyDataAndKeyType(publicKeyData, keyTypeText)
                if (rows.isNotEmpty()) dao.markPrivateKeyRefused(rows.map { it.id })
                rows
            }
            for (row in rows) {
                keyRowOf(row)?.let { durableVerdicts[it] = DurableVerdict(recordedAt, refused = true) }
            }
            flagged = rows.map { it.id }
        }
        if (!recordInStorage(flagRows)) return@withCallbackExclusion null
        if (flagged == null) flagRows()
        val rowIds = flagged.orEmpty()
        Log.i(
            TAG,
            "stored copy ${pubkeyHex.take(16)}… refused at signing as the key type $keyType " +
                "key: ${rowIds.size} row(s) flagged",
        )
        SigningRefusal(rowIds, publicKeyData, keyTypeText, recordedAt)
    }

    /**
     * The second step of [recordSigningKeyRefused]: publish a pending repair
     * for each row [refusal] flagged, and for no other, from the row as it is
     * now, read under the callback exclusion, the exclusion every round's
     * commit publishes its staged pending changes under. A row that no longer
     * carries the refusal (a persist round that verified a private key for
     * the key committed since, or a repair, or a signature with its own copy)
     * or is no longer that key (removed, or replaced under its key id) is not
     * published, so a clear published since is never undone. A row without
     * derivation breadcrumbs, or whose identity is not of a wallet on this
     * network, is not published either, as in the restart reconstruction.
     * A key already pending keeps its entry. Nothing to do when [refusal]
     * flagged no row.
     */
    internal suspend fun publishKeysRefusedAtSigning(
        refusal: SigningRefusal,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        if (refusal.rowIds.isEmpty()) return
        withCallbackExclusion {
            val entries = database.publicKeyDao().getByIds(refusal.rowIds)
                .filter { row ->
                    row.privateKeyRefused &&
                        row.keyType == refusal.keyType &&
                        row.publicKeyData.contentEquals(refusal.publicKeyData)
                }
                .mapNotNull { row -> repairRecordOf(row, REASON_REFUSED_AT_SIGNING, nowMs) }
            for (entry in entries) entry.recordedAtSequence = refusal.recordedAtSequence
            seedPendingIdentityKeys(entries)
        }
    }

    /**
     * Rust signed as the key of [keyType] whose data [pubkeyHex] names with
     * the private key read from the copy stored under [pubkeyHex]: that
     * private key is the key's, for every identity key of that key type and
     * data. While the copy still holds the blob that signed
     * ([isStillStored]), every such row whose record that changes (a refusal
     * record, a "left unchecked" record, or no stored copy named) is
     * recorded as a persist round that verified the copy would leave it: both
     * records cleared and, where none is named, this copy named. Then each
     * such key's pending entry is cleared as a repair clears it, as far as it
     * stands for a verdict up to this verification (see
     * [PendingKeyDelta.ClearRecordedUpTo]), in the published map and in any
     * open round, so the restart reconstruction and the live state agree the
     * key needs no repair.
     *
     * A row of another key type with the same data keeps its record (Rust's
     * answer was for this type), and a copy written since the signature,
     * which Rust has not seen, changes nothing. Wired from `KeystoreSigner`'s
     * identity-key bookkeeping via `PlatformWalletManager`, only for a
     * signature with the copy stored under the requested bytes themselves
     * (never one through a `registerAlias` mapping or by a bound signer), and
     * after the signature was completed.
     *
     * Costs one indexed read, and a look at the live map, when no such row
     * needs anything (the usual case). Otherwise the check of the copy, the
     * column-scoped update of those rows, and the clear run in one hold of the
     * callback exclusion, one step against a persist round's write of these
     * rows, a repair's, and [recordSigningKeyRefused]; the verification point
     * is taken inside it. [holdStoredEntry] wraps the check of the copy and
     * the record, inside that exclusion: a caller that passes the secure
     * storage's private-key exclusion makes them one step against any write
     * of the copy too, so a copy written between the check and the record is
     * never taken as verified. The record calls no secure-storage locking
     * entry point.
     */
    internal suspend fun recordSigningKeyAccepted(
        pubkeyHex: String,
        keyType: Int,
        holdStoredEntry: suspend (suspend () -> Unit) -> Unit = { it() },
        isStillStored: suspend () -> Boolean,
    ) {
        val publicKeyData = pubkeyHex.hexToByteArray()
        val keyTypeText = keyType.toString()
        val dao = database.publicKeyDao()
        val listed = _pendingIdentityKeys.value.values.any { it.publicKeyHex == pubkeyHex && it.keyType == keyType }
        if (!listed && dao.getIdsAwaitingVerification(publicKeyData, keyTypeText).isEmpty()) return
        withCallbackExclusion {
            holdStoredEntry { recordAcceptedLocked(pubkeyHex, publicKeyData, keyType, keyTypeText, isStillStored) }
        }
    }

    /** [recordSigningKeyAccepted]'s check and record, run under its exclusions. */
    private suspend fun recordAcceptedLocked(
        pubkeyHex: String,
        publicKeyData: ByteArray,
        keyType: Int,
        keyTypeText: String,
        isStillStored: suspend () -> Boolean,
    ) {
        val dao = database.publicKeyDao()
        val verifiedAt = pendingKeyRecordSequence.incrementAndGet()
        if (!isStillStored()) return
        val recorded = database.withTransaction {
            val ids = dao.getIdsAwaitingVerification(publicKeyData, keyTypeText)
            if (ids.isNotEmpty()) {
                dao.recordVerifiedAtSigning(
                    ids,
                    IdentityKeyPrivateKeyDeriver.PRIVKEY_IDENTIFIER_PREFIX + pubkeyHex,
                )
            }
            ids.size
        }
        if (recorded > 0) {
            Log.i(
                TAG,
                "stored copy ${pubkeyHex.take(16)}… signed as the key type $keyType key: " +
                    "$recorded row(s) recorded as verified",
            )
        }
        val published = _pendingIdentityKeys.value.keys
        for (row in dao.getByPublicKeyDataAndKeyType(publicKeyData, keyTypeText)) {
            val key = keyRowOf(row) ?: continue
            durableVerdicts[key] = DurableVerdict(verifiedAt, refused = false)
            // The key's own record, and any entry of the same key that a
            // record of another wallet names.
            val refs = published.filterTo(mutableSetOf()) {
                it.identityIdBase58 == key.identityIdBase58 && it.keyId == key.keyId && it.keyType == key.keyType
            }
            repairRefOf(row)?.let(refs::add)
            for (ref in refs) markIdentityKeyRepaired(ref, recordedUpTo = verifiedAt)
        }
    }

    /**
     * Rebuild [pendingIdentityKeys] from persistence after a process restart
     * (dashpay/platform#4060 finding 5) — the in-memory map is process-
     * lifetime only, but the durable `public_keys` rows carry the derivation
     * breadcrumbs and each key's own repair record. One record per row
     * ([IdentityKeyRef]: the row's identity's wallet, its identity, key id and
     * key type), decided from that row alone; two rows with the same public
     * key data are two keys, each seeded or not on its own. A row with
     * breadcrumbs is decided by its own record, in this order:
     *  - Rust refused the key's stored copy, at persist time or at sign time
     *    ([PublicKeyEntity.privateKeyRefused]): seeded, whatever is stored
     *    for its data now. A later write of the shared copy for another key
     *    with the same data (an `EDDSA_25519_HASH160` key verified over an
     *    `ECDSA_HASH160` key's 20 bytes) never accepted a private key for
     *    this one;
     *  - the row names a stored entry (a keychain identifier), or its record
     *    says the persist path left its stored copy unchecked
     *    ([PublicKeyEntity.privateKeyLeftUnchecked]: Rust could not check it,
     *    or the device was locked or wanted a user authentication): seeded
     *    only when [isStoredPrivateKeyUsable] says the copy is not there or
     *    cannot be read (production: `WalletStorage.isStoredCopyDecryptable`,
     *    the CHEAP capability check with no decrypt, no prompt and no key
     *    generation). This resurrects the repair slot for blobs stranded by a
     *    Keystore keypair replacement. The persist path keeps a key it left
     *    unchecked as it was, neither usable nor needing a repair, and so
     *    does the reconstruction; the next update or sign that reads the copy
     *    decides. The persist path writes that record only for a key that
     *    asked for no repair, so a key pending repair is pending again here,
     *    however many updates could not read its copy meanwhile;
     *  - otherwise (the derive failed at persist time, or the signer's
     *    invalidation bookkeeping cleared the identifier): seeded.
     *
     * The repair state of a key is never inferred from what WalletStorage
     * records about the stored copy (its `privkeyrejectedtypes.` marker):
     * that marker belongs to the copy, and a write of the copy for another
     * key clears it, while the key's own record does not change. The probe
     * asks only whether the copy is there and readable, so a row whose copy
     * could not be read at its last update keeps the state it had too. A row
     * whose key type does not read back names no identity key and is skipped
     * (logged). A key's on-chain `readOnly` flag does not exclude it: a
     * read-only key still signs, and the breadcrumb, not the flag, says the
     * wallet holds its slot.
     *
     * The rows are read and the result published under the callback
     * exclusion, which every round's commit publishes its staged pending
     * changes under, so a seed is decided from the rows as they are when it
     * is published: a clear a committed round published before it is never
     * undone by it. Seeding is ONE atomic [MutableStateFlow.update]; live
     * entries (from callbacks that already fired this process) are never
     * overwritten — their reason/timestamp are fresher. Publishes
     * immediately, as [markIdentityKeyRepaired] does. Each seeded entry
     * carries [reasonFor] its row.
     *
     * Called by `PlatformWalletManager.loadPersistedWallets` after the Room
     * rows are loaded, before the manager is handed to the host; the wallet
     * scoping comes from each row's identity (network + wallet id), matching
     * this handler's [network] when set. Never call it while holding the
     * callback exclusion.
     */
    internal suspend fun reconstructPendingIdentityKeysFromPersistence(
        isStoredPrivateKeyUsable: suspend (pubkeyHex: String) -> Boolean,
        nowMs: Long = System.currentTimeMillis(),
        reasonFor: (PublicKeyEntity) -> String = { REASON_RECONSTRUCTED },
    ) = withCallbackExclusion {
        val rows = database.publicKeyDao().getWithDerivationBreadcrumbs()
        val entries = mutableListOf<PendingIdentityKey>()
        for (row in rows) {
            val entry = repairRecordOf(row, reasonFor(row), nowMs) ?: continue
            val needsNoRepair = try {
                when {
                    // Rust refused this key's stored copy: a repair is asked
                    // for, whatever the copy holds now.
                    row.privateKeyRefused -> false
                    // The row names its copy, or the persist path left the
                    // copy unchecked (not usable, but not asking for a repair
                    // either): asks for none while the copy is there and
                    // readable.
                    row.privateKeyKeychainIdentifier != null || row.privateKeyLeftUnchecked ->
                        isStoredPrivateKeyUsable(entry.publicKeyHex)
                    else -> false
                }
            } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
                // The probe is suspend; runCatching turned its cancellation
                // into `false`, marking the row pending and returning
                // normally so callers (loadPersistedWallets, invalidation
                // bookkeeping) never observed the cancellation. Rethrow to
                // preserve structured concurrency; only genuine probe
                // failures become an unusable result (dashpay/platform#4183).
                throw cancellation
            } catch (_: Throwable) {
                false
            }
            if (needsNoRepair) continue
            // A copy of what the row says: it stands for the last verdict
            // this process wrote on the row, or for none, so a verification
            // after that verdict drops it.
            entries += entry.also { seeded ->
                seeded.recordedAtSequence = keyRowOf(row)?.let { durableVerdicts[it]?.recordedAt } ?: 0L
            }
        }
        seedPendingIdentityKeys(entries)
    }

    /**
     * The identity key [row] is, as its repair record names it: the wallet
     * whose slot derives it ([PublicKeyEntity.derivationWalletId]; for a row
     * that names none, its identity's wallet), its identity, key id and key
     * type. Null for a row whose identity is not stored on this handler's
     * [network] (when set), whose wallet is not known (its derivation wallet
     * is gone from the device, or neither names one), or whose key type does
     * not read back.
     */
    private suspend fun repairRefOf(row: PublicKeyEntity): IdentityKeyRef? {
        val identityIdData = row.identityIdData ?: return null
        val identity = database.identityDao().getByIdentityId(identityIdData) ?: return null
        val networkRaw = network?.ffiValue
        if (networkRaw != null && identity.networkRaw != networkRaw) return null
        val derivationWalletId = row.derivationWalletId
        val walletId = if (derivationWalletId != null) {
            derivationWalletId.takeIf { database.walletDao().getByWalletId(it) != null } ?: return null
        } else {
            identity.walletId ?: return null
        }
        val keyType = row.keyType.toIntOrNull() ?: return null
        return IdentityKeyRef(walletId.toHex(), row.identityId, row.keyId, keyType)
    }

    /**
     * The repair record [row] would be published as, with [reason] and
     * [nowMs], when it names an identity key the wallet holds a slot for: a
     * row with derivation breadcrumbs that [repairRefOf] names (a row whose
     * key type does not read back is logged and skipped). Null otherwise. Its
     * place in the staging order is the caller's to set.
     */
    private suspend fun repairRecordOf(row: PublicKeyEntity, reason: String, nowMs: Long): PendingIdentityKey? {
        val identityIndex = row.derivationIdentityIndex ?: return null
        val keyIndex = row.derivationKeyIndex ?: return null
        val keyType = row.keyType.toIntOrNull()
        if (keyType == null) {
            Log.w(
                TAG,
                "key ${row.keyId} of identity ${row.identityId}: its key type " +
                    "'${row.keyType}' does not read back; no repair record rebuilt for it",
            )
            return null
        }
        val ref = repairRefOf(row) ?: return null
        return PendingIdentityKey(
            walletIdHex = ref.walletIdHex,
            identityIdBase58 = row.identityId,
            keyId = row.keyId,
            keyType = keyType,
            publicKeyHex = row.publicKeyData.toHex(),
            identityIndex = identityIndex,
            keyIndex = keyIndex,
            reason = reason,
            failedAtMs = nowMs,
        )
    }

    /**
     * Publish [entries] in ONE atomic map update, each only for a key with no
     * entry yet: a live entry is never overwritten. Caller holds the callback
     * exclusion.
     */
    private fun seedPendingIdentityKeys(entries: List<PendingIdentityKey>) {
        if (entries.isEmpty()) return
        _pendingIdentityKeys.update { map ->
            if (entries.all { it.ref in map }) {
                map
            } else {
                LinkedHashMap(map).also { seeded ->
                    for (entry in entries) seeded.putIfAbsent(entry.ref, entry)
                }
            }
        }
    }

    // ── Error / threading guards ──────────────────────────────────────

    /**
     * Wrap a persist-callback body so no exception ever crosses the JNI
     * boundary — catch, log, and return non-zero (which flips the round's
     * success flag so [onChangesetEnd] rolls back). The body runs under
     * [callbackExclusion], acquired here on the JNI caller thread before
     * any [dispatcher] hop, so callbacks serialize against compound
     * external sequences (wallet deletion) without ever parking the
     * persistence thread.
     */
    private fun guarded(body: () -> Int): Int =
        try {
            runBlocking { callbackExclusion.withLock { body() } }
        } catch (t: Throwable) {
            Log.e(TAG, "persistence callback failed", t)
            1
        }

    /**
     * Load-callback variant: log the failure and let it cross the JNI
     * boundary, where the trampoline turns it into a non-zero FFI load
     * code (surfacing as [DashSdkError.PlatformWallet.PersisterLoadFatal]).
     * Takes [callbackExclusion] like [guarded] — loads read the same state
     * the deletion sequence mutates.
     *
     * The log happens here because the trampoline only clears the pending
     * exception; nothing downstream can still read its message or stack.
     *
     * Degrading to an empty result instead would report a successful
     * restore of nothing, which Rust reads as a fresh device — a store
     * fault would masquerade as data loss. Mirror of the Swift handler's
     * `errored` return.
     */
    private fun <T> loadOrThrow(body: () -> T): T =
        try {
            runBlocking { callbackExclusion.withLock { body() } }
        } catch (t: Throwable) {
            Log.e(TAG, "persistence load callback failed; failing the native load", t)
            throw t
        }

    private fun runBlockingCatching(block: suspend () -> Unit) {
        runBlocking(dispatcher) { block() }
    }

    private fun <T> runBlockingResult(block: suspend () -> T): T =
        runBlocking(dispatcher) { block() }

    companion object {
        /** Bytes of a `txos.outpoint` key: 32-byte txid (wire order) plus
         *  the vout as a little-endian `Int`. Also the wire format of the
         *  reconcile's outpoint-classification batch. */
        internal const val OUTPOINT_BYTES = 36

        /** Bytes of a `transactions.txid`. */
        private const val TXID_BYTES = 32

        /** `UTXO_CREDIT_VERDICT_*` codes of the credit-verdict slot
         *  (rs-platform-wallet-ffi `core_wallet_types.rs`). Observed spent:
         *  a block spent the outpoint before the output was recognised. */
        internal const val UTXO_CREDIT_VERDICT_OBSERVED_SPENT: Byte = 1

        /** The record is unconfirmed and a block already spent one of its
         *  inputs; nothing it created was credited. */
        internal const val UTXO_CREDIT_VERDICT_DOOMED: Byte = 2

        /** Not credited for a reason the bridge cannot name; no context. */
        @VisibleForTesting
        internal const val UTXO_CREDIT_VERDICT_UNCREDITED: Byte = 3

        /**
         * Rows per page in both directions of [reconcileTxos] — engine
         * UTXOs coming in, store rows going out for classification.
         *
         * The number itself is not delicate; that there IS one is the
         * point. Inventory size is chain-controlled, so an unpaged sweep
         * would let anyone who knows a watched address decide how much a
         * phone allocates at every SYNCED transition and cadence tick.
         */
        const val TXO_RECONCILE_PAGE_SIZE = 512

        /** [EngineUtxoRow.healVerdict] codes, mirroring rs-platform-wallet-ffi
         *  `TXO_HEAL_VERDICT_*` (`platform_wallet::manager::txo_reconcile::
         *  TxoHealVerdict`). The engine decides them; only
         *  [TXO_HEAL_VERDICT_ELIGIBLE] may be inserted. */
        @VisibleForTesting
        internal const val TXO_HEAL_VERDICT_INVALID = 0
        internal const val TXO_HEAL_VERDICT_IMMATURE = 1
        internal const val TXO_HEAL_VERDICT_ELIGIBLE = 2

        /**
         * Decoder for the engine inventory transport. Deliberately the
         * strict default (`ignoreUnknownKeys = false`, no coercion): the JNI
         * emitter and [EngineUtxoPage] are one contract, and a drift between
         * them must fail the decode, not heal a defaulted row.
         */
        private val engineJson = Json

        /** One page of `walletManagerTxoHealPageJson`, through [engineJson]. */
        internal fun decodeEngineUtxoPage(pageJson: String): EngineUtxoPage =
            engineJson.decodeFromString(EngineUtxoPage.serializer(), pageJson)

        /** One classification batch, as `walletManagerTxoReconcileClassifyOutpoints`
         *  deserializes it (rs-unified-sdk-jni `OutpointQuery`). */
        internal fun encodeOutpointQueries(queries: List<OutpointQuery>): String =
            engineJson.encodeToString(
                kotlinx.serialization.builtins.ListSerializer(OutpointQuery.serializer()),
                queries,
            )

        /** The query for one store coin filed under [owner]: the account
         *  tuple as the store holds it (an identity half only when it is a
         *  set 32-byte id, as the native side emits them) plus the
         *  outpoint and the script the store recorded. */
        internal fun outpointQueryFor(
            owner: AccountEntity,
            txid: ByteArray,
            vout: Int,
            scriptPubKey: ByteArray,
        ): OutpointQuery {
            fun setIdentityHex(id: ByteArray) = id.takeIf { it.size == 32 && it.any { b -> b != 0.toByte() } }?.toHex()
            return OutpointQuery(
                typeTag = owner.accountType,
                standardTag = owner.standardTag,
                index = owner.accountIndex,
                registrationIndex = owner.registrationIndex,
                keyClass = owner.keyClass,
                userIdentityId = setIdentityHex(owner.userIdentityId),
                friendIdentityId = setIdentityHex(owner.friendIdentityId),
                txid = txid.toHex(),
                vout = vout,
                scriptHex = scriptPubKey.toHex(),
            )
        }

        /** [reconcileTxos] classification verdicts, mirroring
         *  `platform_wallet::manager::accessors::OutpointClass`. Only
         *  [OUTPOINT_CLASS_KNOWN_UNCREDITED] is positive evidence: the
         *  owning account knows the funding txid, recognises the script,
         *  does not hold the coin, AND a funds account holds a MINED
         *  record that spends the outpoint. Plain absence from the live
         *  UTXO set is NOT evidence — a mempool spend that never confirms
         *  and a conflict sweep both leave a coin absent with its funding
         *  known — so those arrive as unknown (0). */
        internal const val OUTPOINT_CLASS_UNSPENT: Byte = 1
        internal const val OUTPOINT_CLASS_KNOWN_UNCREDITED: Byte = 2
        internal const val OUTPOINT_CLASS_NOT_OWNED: Byte = 3

        internal const val PERSISTENCE_CAPABILITIES_VERSION: Int = 1
        internal const val CAPABILITY_ATOMIC_CHANGESETS: Long = 0x01
        internal const val CAPABILITY_INVITATIONS: Long = 0x02
        internal const val CAPABILITY_ASSET_LOCK_FUNDING_INDICES: Long = 0x04
        internal const val CAPABILITY_SHIELDED_VIEWING_KEYS: Long = 0x08
        internal const val CAPABILITY_PROVIDER_TRANSACTIONS: Long = 0x10
        internal const val CAPABILITY_UNSIGNED_TOKEN_STORAGE: Long = 0x20
        internal const val CAPABILITY_WALLET_RESTORE: Long = 0x80
        internal const val CAPABILITY_DPNS_NAME_STATES: Long = 0x100
        internal const val CAPABILITY_TRACKED_ASSET_LOCKS: Long = 0x200
        internal const val CAPABILITY_TRACKED_MASTERNODES: Long =
            NativePersistenceBridge.CAPABILITY_TRACKED_MASTERNODES
        /**
         * Bytes per receival account in the opaque cover set
         * [onWalletChangesetDashPayBackfill] delivers: owner id (32),
         * contact id (32), account index (4), covered-from height (4).
         */
        internal const val DASHPAY_BACKFILL_COVERED_ENTRY_SIZE: Int = 32 + 32 + 4 + 4

        internal const val CAPABILITY_CORE_SWEEP_REMOVAL: Long =
            NativePersistenceBridge.CAPABILITY_CORE_SWEEP_REMOVAL

        internal const val CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE: Long =
            NativePersistenceBridge.CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE

        internal const val CAPABILITY_ASSET_LOCK_OPERATION_IDS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_OPERATION_IDS

        internal const val CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS

        internal const val CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS

        internal const val CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS

        /** Whether [incoming] would change what a row has already [recorded]. */
        private fun changesRecorded(recorded: ByteArray?, incoming: ByteArray?): Boolean =
            recorded != null && incoming != null && !recorded.contentEquals(incoming)

        /** A recipient record outside native's own bounds is corruption. */
        private fun checkPlatformAddressRecipientsSize(outPointHex: String, recipients: ByteArray) {
            check(recipients.size in 1..NativePersistenceBridge.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE) {
                "asset lock $outPointHex has Platform-address recipients of ${recipients.size} bytes"
            }
        }

        /** A stored shielded recipient of any size but 43 bytes is corruption. */
        private fun checkShieldedRecipientSize(outPointHex: String, recipient: ByteArray) {
            check(recipient.size == NativePersistenceBridge.ASSET_LOCK_SHIELDED_RECIPIENT_SIZE) {
                "asset lock $outPointHex stores a shielded recipient of ${recipient.size} bytes"
            }
        }

        /** Bytes of a raw outpoint: the txid in wire order, then the vout. */
        private const val RAW_OUT_POINT_SIZE = 36

        private const val TAG = "DashPersistence"

        /** Why a key the restart reconstruction finds needing a repair is pending. */
        internal const val REASON_RECONSTRUCTED = "reconstructed from persistence after restart"

        /** Why a key whose stored copy Rust refused at signing is pending. */
        internal const val REASON_REFUSED_AT_SIGNING = "Rust refused the stored private key at signing"

        /** Why a key whose stored copy could no longer be decrypted at signing is pending. */
        internal const val REASON_INVALIDATED_AT_SIGNING = "signing key permanently invalidated"

        /**
         * Slice size for the sweep pass's `IN (:chunk)` statements: well
         * under the 999-variable ceiling API 29's framework SQLite still
         * carries, with room for the statement's fixed binds.
         */
        private const val SWEEP_BIND_CHUNK = 500

        private const val SECONDS_PER_DAY = 24 * 60 * 60L

        /** `TransactionContext::InstantSend` — network-final under DIP-10. */
        private const val CONTEXT_INSTANT_SEND = 1

        /** `TransactionContext::InBlock` — spends only count once in-block. */
        private const val CONTEXT_IN_BLOCK = 2

        /**
         * Rust `AssetLockStatus` wire bytes
         * (`wallet::asset_lock::tracked`): Built 0, Broadcast 1,
         * InstantSendLocked 2, ChainLocked 3, Consumed 4,
         * RecoveredFromChain 5, DrainCompleted 6, Refunded 7. At
         * InstantSendLocked the network has
         * locked the funding inputs, and every status above it is a
         * strictly stronger finality claim — so the spend-visibility
         * reconcile treats the linked TXOs as spent from there on.
         */
        internal const val ASSET_LOCK_STATUS_INSTANT_SEND_LOCKED = 2

        /** `TransactionContext::InChainLockedBlock` — outranks an IS lock. */
        private const val CONTEXT_CHAIN_LOCKED = 3
        /** `Network.testnet` rawValue — the Swift fallback network. */
        private const val NETWORK_TESTNET = 1

        /** DIP-17 PlatformPayment account type tag (`accountTypeName` 14). */
        private const val ACCOUNT_TYPE_PLATFORM_PAYMENT = 14

        /** DIP-13 IdentityInvitation account type tag (`AccountTypeTagFFI` 5). */
        private const val ACCOUNT_TYPE_IDENTITY_INVITATION = 5

        /** `AssetLockStatus::Consumed` — the terminal lifecycle state. */
        private const val ASSET_LOCK_STATUS_CONSUMED = 4

        /**
         * `AssetLockStatus::DrainCompleted`: the receipt of a finished
         * wallet drain. Terminal; a Consumed row may still move to it.
         */
        private const val ASSET_LOCK_STATUS_DRAIN_COMPLETED = 6

        /**
         * `AssetLockStatus::Refunded`: the receipt of a payment that could
         * no longer be made. The recipients the row records were not paid
         * and the value went back to this wallet. Terminal; a Consumed row
         * may still move to it.
         */
        private const val ASSET_LOCK_STATUS_REFUNDED = 7

        /** Rust `AssetLockStatus::is_completion_receipt`: terminal, and says how the lock was used. */
        private fun isAssetLockReceipt(status: Int): Boolean =
            status == ASSET_LOCK_STATUS_DRAIN_COMPLETED || status == ASSET_LOCK_STATUS_REFUNDED

        /**
         * Whether upserting [incoming] over a stored [existing] status would
         * regress a terminal row, in which case the upsert is skipped. The
         * rule of Swift `persistAssetLocks` and `AssetLockChangeSet::merge`:
         * nothing replaces a receipt (DrainCompleted or Refunded), the other
         * receipt and Consumed included, and only a terminal status replaces
         * Consumed.
         */
        internal fun assetLockUpsertRegressesTerminal(existing: Int, incoming: Int): Boolean =
            when {
                isAssetLockReceipt(existing) -> incoming != existing
                existing == ASSET_LOCK_STATUS_CONSUMED -> !isTerminalAssetLockStatus(incoming)
                else -> false
            }

        /** Consumed, DrainCompleted or Refunded: all project to SQLite's `consumed`. */
        internal fun isTerminalAssetLockStatus(status: Int): Boolean =
            status == ASSET_LOCK_STATUS_CONSUMED || isAssetLockReceipt(status)

        private val HEX = "0123456789abcdef".toCharArray()
    }
}

/**
 * Derives + persists the private half of an identity key on behalf of
 * [PlatformWalletPersistenceHandler.onPersistIdentityKeyUpsert].
 *
 * The persist callback carries only a derivation breadcrumb; this
 * collaborator turns that into the ready private key (via a single
 * Rust FFI entry point — no derivation logic in Kotlin) and encrypts it
 * into Keystore-backed storage. Injected so the handler stays free of
 * native/Keystore coupling and unit tests can supply a fake.
 *
 * The default production wiring is [IdentityKeyPrivateKeyDeriver], created
 * by `PlatformWalletManager`. See `packages/kotlin-sdk/CLAUDE.md` — this is
 * the "one allowed exception" (Rust derives, Kotlin only encrypts/stores).
 */
interface PrivateKeyDeriver {
    /**
     * Make sure a usable private key is stored for the identity key of
     * [keyType] whose data is [publicKeyData], whose wallet slot is
     * ([identityIndex], [keyIndex]) on the wallet named by [walletId], and
     * return its storage identifier. The production deriver first has Rust
     * derive the key of [keyType] at the slot with [publicKeyData] as the
     * expected data; the key Rust hands back is the key's, so it is stored,
     * replacing any entry. When Rust derives another key there (or the
     * derive fails), an entry already stored is reported usable only when
     * Rust accepts its private key for the key's type and data; an entry
     * Rust refuses, or one that cannot be read or checked now, is left as it
     * is and NOT reported usable (this throws). On the production deriver's
     * [org.dashfoundation.dashsdk.security.IdentityKeyStoredEntryUnresolvedException]
     * (the entry could not be read or checked: no verdict) the persist
     * callback keeps the key's previous state, its row's identifier and its
     * pending repair entry or none, and records on the key's own row whether
     * the entry was left for a later check; on any other failure it records
     * the key as pending repair. The deriver keeps no state about the
     * identity key itself. "Did an entry already exist" is
     * decided ATOMICALLY with the store
     * ([DerivedKeyStoreResult.wasNewlyCreated]), so a sibling wallet's
     * concurrent store of the same alias can't land between a separate
     * check and this store and be mis-classified, and a replaced entry is
     * never reported newly created.
     * Returns `null` if the key could not be derived/stored (leaving it
     * watch-only), or throws: the persist callback treats both alike (but
     * for the unresolved signal above), and the repair path propagates the
     * throw. A key Rust derives at the slot
     * that is not the key whose data is [publicKeyData] is never stored; the
     * production deriver throws
     * [org.dashfoundation.dashsdk.security.IdentityKeyDerivationMismatchException]
     * for it when nothing is stored for the key.
     *
     * @param publicKeyData the key's data as the identity holds it (the
     *   compressed pubkey, its 20-byte HASH160, a post-quantum public key or
     *   its hash) — the storage key the signer locates the private key by,
     *   and the data Rust checks the derived key against.
     * @param keyType the DPP `KeyType` discriminant of this key, read from
     *   the key's row: Rust derives the key as the wallet derives that type
     *   (the ECDSA identity path, or the hardened tree for a post-quantum
     *   signature type), on both the store and the [force] repair path.
     * @param force when true, never fall back to the stored entry: the key
     *   Rust derives and checks REPLACES it, and a derive failure throws:
     *   the repair path (dashpay/platform#4060 finding 6), which exists to
     *   re-derive. The persistence-callback call site keeps the default
     *   `false`, where an entry Rust accepts (an imported key the slot does
     *   not derive) is kept.
     */
    fun deriveAndStore(
        walletId: ByteArray,
        publicKeyData: ByteArray,
        identityIndex: Int,
        keyIndex: Int,
        keyType: Int,
        force: Boolean = false,
    ): DerivedKeyStoreResult?

    /**
     * Delete each of [pubkeyHexes] that no wallet OTHER than
     * [excludingWalletId] durably owns, ATOMICALLY with that ownership
     * check — the rollback counterpart of [deriveAndStore], used when a
     * changeset round that wrote aliases fails (their rows never commit,
     * so the ciphertext would otherwise be stranded undiscoverably). A
     * sibling wallet can have already called
     * [WalletStorage.storeVerifiedPrivateKey] or
     * [WalletStorage.checkStoredPrivateKey] and adopted one of these (shared, deterministic) aliases while its
     * own row is still uncommitted — checking ownership and deleting in
     * one atomic step (not two separate calls) is what stops that
     * sibling's adopted key from being deleted anyway in the window
     * between them. Must THROW on an atomicity failure — the caller keeps
     * the cleanup record alive until a deletion succeeds.
     */
    fun deleteUnownedStored(pubkeyHexes: Collection<String>, excludingWalletId: ByteArray): Set<String>
}

/**
 * Outcome of [PrivateKeyDeriver.deriveAndStore].
 *
 * @param identifier the stored identifier (to record on the persisted row).
 * @param wasNewlyCreated false if an entry already existed under
 *   [identifier]'s alias (under any owner) at the time of the atomic
 *   check-and-store — distinguishes a round that CREATES an alias
 *   (rollback must delete it) from one that confirms, adopts or replaces
 *   an existing entry (rollback must leave it alone).
 */
data class DerivedKeyStoreResult(val identifier: String, val wasNewlyCreated: Boolean)

/**
 * Names a stored transaction's input outpoints for the sweep pass, which
 * keys its hold by OUTPOINT: a swept loser's inputs are read from its own
 * stored bytes, never inferred from which rows happen to link to it. The
 * txid is passed alongside the bytes so an implementation can refuse a
 * key/record disagreement — the typed key is what named the row a swept
 * loser, and processing some other record's inputs under it would hold or
 * free the wrong coins.
 *
 * Must throw on bytes it cannot decode: the round then fails and rolls
 * back (fail closed, as the SQLite store's `apply_sweep` does on a bad
 * blob) rather than sweeping a loser whose inputs are unknown.
 */
/**
 * Canonical base58 token id of a saved token (its contract id and
 * position), or null when it cannot be computed. See
 * [PlatformWalletPersistenceHandler]'s `canonicalTokenIds`.
 */
fun interface CanonicalTokenIds {
    fun canonicalTokenId(contractId: ByteArray, position: Int): String?
}

/**
 * Production [CanonicalTokenIds]: the native `calculateTokenId`, a pure
 * computation that takes no wallet-manager lock, so calling it from inside a
 * persistence callback cannot deadlock (as for [NativeStoredTransactionInputs]).
 */
object NativeCanonicalTokenIds : CanonicalTokenIds {
    override fun canonicalTokenId(contractId: ByteArray, position: Int): String? {
        org.dashfoundation.dashsdk.ffi.NativeLoader.ensureLoaded()
        return org.dashfoundation.dashsdk.ffi.QueriesNative.calculateTokenId(
            contractId.toBase58String(),
            position,
        )
    }
}

fun interface StoredTransactionInputs {
    /** 36-byte outpoints ([makeOutpoint] layout) of every input of [txid], in vin order. */
    fun inputOutpoints(txid: ByteArray, txData: ByteArray): List<ByteArray>
}

/**
 * Production [StoredTransactionInputs]: platform-wallet-ffi's
 * `platform_wallet_transaction_decode` through [org.dashfoundation.dashsdk.keywallet.TransactionDecoder].
 * The decoder is a stateless marshaler — it takes no wallet-manager lock —
 * so calling it from inside a persistence callback (which runs while Rust
 * holds that lock) cannot deadlock; the "no native calls under
 * `callbackExclusion`" rule guards the manager lock, not this. [network]
 * only shapes the decoder's address rendering, which this caller discards,
 * so an unscoped handler decodes on the default network.
 */
class NativeStoredTransactionInputs(
    private val network: org.dashfoundation.dashsdk.Network?,
) : StoredTransactionInputs {
    override fun inputOutpoints(txid: ByteArray, txData: ByteArray): List<ByteArray> {
        val decoded = org.dashfoundation.dashsdk.keywallet.TransactionDecoder.decode(
            txData,
            network ?: org.dashfoundation.dashsdk.Network.DEFAULT,
        )
        check(decoded.txid.contentEquals(txid)) {
            "stored transaction bytes disagree with their txid key"
        }
        return decoded.inputs.map { makeOutpoint(it.prevTxid, it.prevVout) }
    }
}

// ── Free functions (unit-testable, no `this`) ─────────────────────────

/**
 * Run one step of a TXO-store reconcile run, or of its launch, and turn a
 * failure into null: a [kotlin.coroutines.cancellation.CancellationException]
 * is rethrown, anything else is handed to [onFailure] as the line
 * `txos reconcile: <what> error=<exception type> wallet=<walletRef>` — the
 * exception type only, since a message can echo the input it rejected.
 */
internal inline fun <T> txoReconcileOrNull(
    onFailure: (message: String) -> Unit,
    what: String,
    walletRef: String,
    block: () -> T,
): T? =
    try {
        block()
    } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
        throw cancellation
    } catch (t: Throwable) {
        onFailure("txos reconcile: $what error=${t.javaClass.simpleName} wallet=$walletRef")
        null
    }

/** [getOrPut] that also remembers a null result, so a miss is looked up once. */
private inline fun <K, V : Any> MutableMap<K, V?>.memo(key: K, load: () -> V?): V? =
    if (containsKey(key)) get(key) else load().also { put(key, it) }

/**
 * Pack DIP-15 accepted-account indices (`u32`s crossing JNI as an
 * `IntArray` bit-pattern) into a big-endian 4-bytes-per-entry BLOB for
 * the `contactAcceptedAccounts` column. Empty → null (matches the
 * absent-optional convention of the other nullable columns).
 */
internal fun encodeAcceptedAccounts(accounts: IntArray): ByteArray? {
    if (accounts.isEmpty()) return null
    val buffer = java.nio.ByteBuffer.allocate(accounts.size * 4) // big-endian by default
    accounts.forEach { buffer.putInt(it) }
    return buffer.array()
}

/** Inverse of [encodeAcceptedAccounts]; null / ragged tail-safe. */
internal fun decodeAcceptedAccounts(blob: ByteArray?): IntArray {
    if (blob == null || blob.size < 4) return IntArray(0)
    val buffer = java.nio.ByteBuffer.wrap(blob)
    return IntArray(blob.size / 4) { buffer.int }
}

/** Lowercase hex of a byte array (used as the changeset-buffer key). */
internal fun ByteArray.toHex(): String {
    val out = CharArray(size * 2)
    val hex = "0123456789abcdef".toCharArray()
    for (i in indices) {
        val v = this[i].toInt() and 0xFF
        out[i * 2] = hex[v ushr 4]
        out[i * 2 + 1] = hex[v and 0x0F]
    }
    return String(out)
}

/** [hexToByteArray], or null when this is not well-formed hex. */
internal fun String.hexToByteArrayOrNull(): ByteArray? =
    try {
        hexToByteArray()
    } catch (_: IllegalArgumentException) {
        null
    }

/**
 * A log reference for [value]: the first 12 hex characters of its
 * HMAC-SHA256 under [logReferenceKey]. Lets log lines from one process run
 * be correlated (same wallet, same coin) without carrying the wallet id,
 * txid or outpoint itself.
 *
 * Keyed, unlike Swift's `SDKLogger.reference` (a plain SHA-256 prefix):
 * outpoints are public chain data, so an unkeyed digest lets anyone holding
 * the logs hash candidate outpoints and match them, and the wallet
 * reference on the same line then groups the matches into one wallet's
 * history. The key is random per process and never logged, so a reference
 * matches no digest computable outside the process and does not correlate
 * across runs.
 */
internal fun logReference(value: ByteArray): String =
    javax.crypto.Mac.getInstance(LOG_REFERENCE_MAC).run {
        init(logReferenceKey)
        doFinal(value)
    }.copyOf(6).toHex()

private const val LOG_REFERENCE_MAC = "HmacSHA256"

/** The [logReference] key: 32 random bytes, drawn once per process on
 *  first use and held only in memory. */
private val logReferenceKey: javax.crypto.spec.SecretKeySpec by lazy {
    val key = ByteArray(32).also { java.security.SecureRandom().nextBytes(it) }
    javax.crypto.spec.SecretKeySpec(key, LOG_REFERENCE_MAC)
}

/** Inverse of [toHex]; requires an even-length lowercase/uppercase hex string. */
internal fun String.hexToByteArray(): ByteArray {
    require(length % 2 == 0) { "hex string must have even length, got $length" }
    return ByteArray(length / 2) { i ->
        ((digitToInt(this[i * 2]) shl 4) or digitToInt(this[i * 2 + 1])).toByte()
    }
}

private fun digitToInt(c: Char): Int = when (c) {
    in '0'..'9' -> c - '0'
    in 'a'..'f' -> c - 'a' + 10
    in 'A'..'F' -> c - 'A' + 10
    else -> throw IllegalArgumentException("invalid hex digit '$c'")
}

/**
 * Base58 string for id columns Swift stores as base58
 * (`PersistentPublicKey.identityId`, `PersistentTokenBalance.tokenId`).
 *
 * Swift's `Data.toBase58String()` and the FFI helper
 * `dash_sdk_utils_hex_to_base58` both render a DPP `Identifier` via
 * `Identifier::to_string(Encoding::Base58)`, which is **plain base58 of
 * the raw 32 bytes** — NOT base58check (no version byte, no 4-byte
 * checksum). This encoder matches that exactly using the Bitcoin/IPFS
 * alphabet, so Kotlin-side uniqueness keys line up with what Swift wrote
 * (and with the human-readable id a user would compare against). The
 * value is display / lookup only; Rust never reads it back across the FFI.
 */
internal fun ByteArray.toBase58String(): String = base58Encode(this)

/** Bitcoin/IPFS base58 alphabet (matches `bs58` / DPP Identifier). */
private const val BASE58_ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"

/**
 * Plain base58 encode (big-endian), preserving leading-zero bytes as
 * leading `'1'`s — the standard bs58 behaviour DPP's `Encoding::Base58`
 * uses. Pure Kotlin so it needs no JNI hop for a display-only key.
 */
internal fun base58Encode(input: ByteArray): String {
    if (input.isEmpty()) return ""
    // Count leading zero bytes → leading '1' chars.
    var zeros = 0
    while (zeros < input.size && input[zeros].toInt() == 0) zeros++

    // Base-256 → base-58 via repeated division on a working copy.
    val buffer = input.copyOf()
    val encoded = StringBuilder()
    var start = zeros
    while (start < buffer.size) {
        var remainder = 0
        for (i in start until buffer.size) {
            val acc = (remainder shl 8) or (buffer[i].toInt() and 0xFF)
            buffer[i] = (acc / 58).toByte()
            remainder = acc % 58
        }
        encoded.append(BASE58_ALPHABET[remainder])
        if (buffer[start].toInt() == 0) start++
    }
    encoded.reverse()
    return "1".repeat(zeros) + encoded
}

/**
 * Encode a 36-byte outpoint (`txid` wire-order ++ `vout` LE) as the Swift
 * `outPointHex` = display-order txid hex + ":" + vout. Display order is the
 * byte-reversed txid.
 */
internal fun encodeOutPointHex(outPoint: ByteArray): String {
    require(outPoint.size == 36) { "outpoint must be 36 bytes, got ${outPoint.size}" }
    val txidWire = outpointTxid(outPoint)
    val displayTxid = txidWire.reversedArray()
    val vout = (outPoint[32].toInt() and 0xFF) or
        ((outPoint[33].toInt() and 0xFF) shl 8) or
        ((outPoint[34].toInt() and 0xFF) shl 16) or
        ((outPoint[35].toInt() and 0xFF) shl 24)
    return "${displayTxid.toHex()}:$vout"
}

/**
 * Inverse of [encodeOutPointHex]: parse the persisted display-order
 * `outPointHex` (`<display-txid-hex>:<vout>`) back into the 36-byte
 * outpoint Rust expects — 32-byte WIRE-order txid (the display hex
 * reversed) followed by the 4-byte little-endian vout. Returns `null` for
 * any malformed input (missing `:`, non-64-char / non-hex txid, or a vout
 * that isn't a valid unsigned 32-bit decimal), so callers can drop the row
 * rather than manufacture a bad outpoint. Mirror of the Swift
 * `decodeOutPointHex`.
 */
internal fun decodeOutPointHex(hex: String): ByteArray? {
    val sep = hex.indexOf(':')
    if (sep < 0) return null
    val txidHex = hex.substring(0, sep)
    val voutStr = hex.substring(sep + 1)
    if (txidHex.length != 64) return null
    val vout = voutStr.toUIntOrNull()?.toInt() ?: return null
    val displayTxid = ByteArray(32)
    for (i in 0 until 32) {
        val hi = Character.digit(txidHex[i * 2], 16)
        val lo = Character.digit(txidHex[i * 2 + 1], 16)
        if (hi < 0 || lo < 0) return null
        displayTxid[i] = ((hi shl 4) or lo).toByte()
    }
    // Reverse display order back to wire order for bytes 0..31.
    val out = ByteArray(36)
    for (i in 0 until 32) out[i] = displayTxid[31 - i]
    // LE-encode the vout into bytes 32..35.
    out[32] = (vout and 0xFF).toByte()
    out[33] = ((vout ushr 8) and 0xFF).toByte()
    out[34] = ((vout ushr 16) and 0xFF).toByte()
    out[35] = ((vout ushr 24) and 0xFF).toByte()
    return out
}

/** The 32-byte wire-order txid half of a 36-byte outpoint built by [makeOutpoint]. */
internal fun outpointTxid(outpoint: ByteArray): ByteArray = outpoint.copyOfRange(0, 32)

/** Build a 36-byte outpoint from a wire-order txid + vout (matches `makeOutpoint`). */
internal fun makeOutpoint(txid: ByteArray, vout: Int): ByteArray {
    val out = ByteArray(36)
    System.arraycopy(txid, 0, out, 0, minOf(32, txid.size))
    out[32] = (vout and 0xFF).toByte()
    out[33] = ((vout ushr 8) and 0xFF).toByte()
    out[34] = ((vout ushr 16) and 0xFF).toByte()
    out[35] = ((vout ushr 24) and 0xFF).toByte()
    return out
}

/**
 * DPNS homograph-safe normalization (mirror of
 * `PersistentDPNSName.normalize`): o/O→0, i/I/l/L→1, else lowercase.
 */
internal fun normalizeDpnsLabel(label: String): String =
    buildString {
        for (c in label) {
            when (c) {
                'o', 'O' -> append('0')
                'i', 'I', 'l', 'L' -> append('1')
                else -> append(c.lowercaseChar())
            }
        }
    }

/**
 * The key of the per-network address sync-state row earlier versions kept:
 * UTF-8 of `"platform-sync:<network>"` zero-padded to 32 bytes.
 */
internal fun legacySyncStateKey(networkRaw: Int): ByteArray {
    val name = when (networkRaw) {
        0 -> "mainnet"
        1 -> "testnet"
        2 -> "devnet"
        3 -> "regtest"
        else -> "testnet"
    }
    val prefix = "platform-sync:$name".toByteArray(Charsets.UTF_8)
    val out = ByteArray(32)
    System.arraycopy(prefix, 0, out, 0, minOf(prefix.size, 32))
    return out
}

/** Display name for an account type tag (mirror of the Swift helper). */
internal fun accountTypeName(accountType: Int, standardTag: Int): String = when (accountType) {
    0 -> if (standardTag == 1) "standardBip32" else "standardBip44"
    1 -> "coinJoin"
    2 -> "identityRegistration"
    3 -> "identityTopUp"
    4 -> "identityTopUpNotBoundToIdentity"
    5 -> "identityInvitation"
    6 -> "assetLockAddressTopUp"
    7 -> "assetLockShieldedAddressTopUp"
    8 -> "providerVotingKeys"
    9 -> "providerOwnerKeys"
    10 -> "providerOperatorKeys"
    11 -> "providerPlatformKeys"
    12 -> "dashpayReceivingFunds"
    13 -> "dashpayExternalAccount"
    14 -> "platformPayment"
    15 -> "identityAuthenticationEcdsa"
    16 -> "identityAuthenticationBls"
    else -> "unknown"
}

/**
 * Project a 32-byte contract-bounds id into the legacy JSON blob shape
 * Swift persists (`[base64(contractId)]`).
 */
internal fun contractBoundsIdToJson(contractBoundsId: ByteArray): ByteArray {
    val b64 = android.util.Base64.encodeToString(contractBoundsId, android.util.Base64.NO_WRAP)
    return "[\"$b64\"]".toByteArray(Charsets.UTF_8)
}

/**
 * Inverse of [contractBoundsIdToJson]: decode the legacy `[base64(id)]`
 * JSON blob back to the 32-byte contract id used on the identity-key
 * restore path. Returns null on any decode failure or a non-32-byte
 * payload (the caller degrades such a row to "no contract bounds" rather
 * than crashing FFI marshalling). Minimal string parse — the blob is
 * always the single-element form this class wrote, never arbitrary JSON.
 */
internal fun contractBoundsJsonToId(blob: ByteArray): ByteArray? {
    val text = blob.toString(Charsets.UTF_8).trim()
    // Expected shape: ["<base64>"]  — pull the first quoted element.
    val open = text.indexOf('"')
    if (open < 0) return null
    val close = text.indexOf('"', open + 1)
    if (close <= open) return null
    val b64 = text.substring(open + 1, close)
    val id = runCatching {
        android.util.Base64.decode(b64, android.util.Base64.NO_WRAP)
    }.getOrNull() ?: return null
    return if (id.size == 32) id else null
}

private fun now(): java.util.Date = java.util.Date()
private fun nowSeconds(): Long = System.currentTimeMillis() / 1000

/** [packed] split into its rows of [size] bytes; a partial row is refused. */
internal fun chunks(packed: ByteArray, size: Int): List<ByteArray> {
    require(packed.size % size == 0) { "packed rows must be $size bytes each" }
    return (0 until packed.size / size).map { packed.copyOfRange(it * size, (it + 1) * size) }
}

/** Rows of [NativePersistenceBridge.onPersistPrivateContactScanState]'s `positions`. */
internal fun unpackPrivatePositions(
    walletId: ByteArray,
    packed: ByteArray,
): List<PrivateContactRequestsPositionEntity> =
    chunks(packed, NativePersistenceBridge.PRIVATE_POSITION_ENTRY_SIZE).map { row ->
        PrivateContactRequestsPositionEntity(
            walletId = walletId.copyOf(),
            identityId = row.copyOfRange(0, 32),
            position = java.nio.ByteBuffer.wrap(row, 32, 8)
                .order(java.nio.ByteOrder.LITTLE_ENDIAN).long,
            keyFingerprint = row.copyOfRange(40, 72),
            privatePaymentsUnresolved = when (row[72].toInt()) {
                0 -> false
                1 -> true
                else -> throw IllegalArgumentException("the unresolved private payment marker must be 0 or 1")
            },
        )
    }

/** Rows of [NativePersistenceBridge.onPersistPrivateContactScanState]'s `addresses`. */
internal fun unpackPrivateAddresses(
    walletId: ByteArray,
    packed: ByteArray,
): List<PrivateShieldedAddressEntity> =
    chunks(packed, NativePersistenceBridge.PRIVATE_ADDRESS_ENTRY_SIZE).map { row ->
        PrivateShieldedAddressEntity(
            walletId = walletId.copyOf(),
            ownerId = row.copyOfRange(0, 32),
            contactId = row.copyOfRange(32, 64),
            address = row.copyOfRange(64, 107),
        )
    }

/**
 * [rows] packed as [NativePersistenceBridge.onLoadPrivateContactScanState]
 * hands them back. A stored row whose bytes have the wrong length (Room
 * keeps any blob) cannot cross the ABI: it throws, which fails the load
 * through [PlatformWalletPersistenceHandler.onLoadPrivateContactScanState]'s
 * `loadOrThrow`, rather than handing back the rest without it.
 */
internal fun packPrivatePositions(rows: List<PrivateContactRequestsPositionEntity>): ByteArray {
    require(rows.all { it.identityId.size == 32 && it.keyFingerprint.size == 32 }) {
        "a stored private contact request read position has a malformed id or fingerprint"
    }
    val buffer = java.nio.ByteBuffer
        .allocate(rows.size * NativePersistenceBridge.PRIVATE_POSITION_ENTRY_SIZE)
        .order(java.nio.ByteOrder.LITTLE_ENDIAN)
    for (row in rows) {
        buffer.put(row.identityId).putLong(row.position).put(row.keyFingerprint)
            .put(if (row.privatePaymentsUnresolved) 1.toByte() else 0.toByte())
    }
    return buffer.array()
}

/** See [packPrivatePositions]. */
internal fun packPrivateAddresses(rows: List<PrivateShieldedAddressEntity>): ByteArray {
    require(rows.all { it.ownerId.size == 32 && it.contactId.size == 32 && it.address.size == 43 }) {
        "a stored private shielded address has a malformed id or address"
    }
    val buffer = java.nio.ByteBuffer.allocate(rows.size * NativePersistenceBridge.PRIVATE_ADDRESS_ENTRY_SIZE)
    for (row in rows) {
        buffer.put(row.ownerId).put(row.contactId).put(row.address)
    }
    return buffer.array()
}

/**
 * Split a DIP-0018 bech32m platform address into `(addressType, 20-byte
 * hash)` — mirror of Swift `platformAddressComponents(fromBech32m:)`.
 * Pure decoding (marshalling, not policy): the HRP is `dash`/`tdash`, the
 * 21-byte payload is a DIP-0018 type byte followed by the RIPEMD160 hash.
 * Type bytes: `0xb0` → P2PKH (stored as 0), `0x80` → P2SH (stored as 1).
 * Returns null on any decode failure or unexpected type byte.
 */
internal fun decodePlatformAddress(address: String): Pair<Int, ByteArray>? {
    val decoded = Bech32m.decode(address.lowercase()) ?: return null
    if (decoded.hrp != "dash" && decoded.hrp != "tdash") return null
    if (decoded.data.size != 21) return null
    val typeByte = decoded.data[0].toInt() and 0xFF
    val hash = decoded.data.copyOfRange(1, 21)
    return when (typeByte) {
        0xb0 -> 0 to hash
        0x80 -> 1 to hash
        else -> null
    }
}

/**
 * Minimal BIP-350 bech32m decoder (marshalling only — no address policy).
 * Mirrors the subset of iOS `Bech32m` the platform-address path needs:
 * verify the bech32m checksum and return `(hrp, 8-bit converted data)`.
 */
internal object Bech32m {
    private const val CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
    private const val BECH32M_CONST = 0x2bc830a3

    data class Decoded(val hrp: String, val data: ByteArray)

    fun decode(input: String): Decoded? {
        if (input.any { it.code < 33 || it.code > 126 }) return null
        // No mixed case (already lowercased by caller, but be defensive).
        if (input != input.lowercase() && input != input.uppercase()) return null
        val s = input.lowercase()
        val pos = s.lastIndexOf('1')
        if (pos < 1 || pos + 7 > s.length) return null
        val hrp = s.substring(0, pos)
        val dataPart = s.substring(pos + 1)
        val values = IntArray(dataPart.length)
        for (i in dataPart.indices) {
            val idx = CHARSET.indexOf(dataPart[i])
            if (idx < 0) return null
            values[i] = idx
        }
        if (polymod(hrpExpand(hrp) + values.toList()) != BECH32M_CONST) return null
        val payload5 = values.copyOfRange(0, values.size - 6).toList()
        val payload8 = convertBits(payload5, 5, 8, false) ?: return null
        return Decoded(hrp, payload8.map { it.toByte() }.toByteArray())
    }

    private fun hrpExpand(hrp: String): List<Int> {
        val high = hrp.map { it.code shr 5 }
        val low = hrp.map { it.code and 31 }
        return high + listOf(0) + low
    }

    private fun polymod(values: List<Int>): Int {
        val gen = intArrayOf(0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3)
        var chk = 1
        for (v in values) {
            val top = chk shr 25
            chk = ((chk and 0x1ffffff) shl 5) xor v
            for (i in 0 until 5) {
                if (((top shr i) and 1) != 0) chk = chk xor gen[i]
            }
        }
        return chk
    }

    private fun convertBits(data: List<Int>, from: Int, to: Int, pad: Boolean): List<Int>? {
        var acc = 0
        var bits = 0
        val out = ArrayList<Int>()
        val maxv = (1 shl to) - 1
        for (value in data) {
            if (value < 0 || (value shr from) != 0) return null
            acc = (acc shl from) or value
            bits += from
            while (bits >= to) {
                bits -= to
                out.add((acc shr bits) and maxv)
            }
        }
        if (pad) {
            if (bits > 0) out.add((acc shl (to - bits)) and maxv)
        } else if (bits >= from || ((acc shl (to - bits)) and maxv) != 0) {
            return null
        }
        return out
    }
}
