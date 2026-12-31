package org.dashfoundation.dashsdk.services

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceSnapshot
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceState
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.dashfoundation.dashsdk.wallet.shieldedBalanceKey

/**
 * Reactive view of the Rust-owned shielded (Orchard) sync loop — port of
 * `ShieldedService.swift`.
 *
 * Only functional when the native library was built with shielded support
 * ([Sdk.hasShielded]); [bind] is a no-op otherwise (matching Swift's
 * `isBound` gate) and [shieldedBalance] stays empty.
 *
 * State is a single [ShieldedSyncState] StateFlow (isSyncing, totalScanned,
 * totalNewNotes, syncCountSinceLaunch) fed by the manager's completion +
 * progress events (`on_shielded_sync_*` callbacks). Balances are the ones
 * Rust announces ([PlatformWalletManager.shieldedBalances]): [localBalance],
 * [ordinaryBalance] and [accountBalance] pass them on per wallet, and nothing
 * here reads or adds up a balance. Cumulative counters accumulate
 * across passes since [bind], mirroring Swift's `totalScanned` /
 * `totalNewNotes` / `syncCountSinceLaunch`.
 *
 * [bind] drives the Rust-side shielded bind (configure + bind, like the
 * Swift service) and then reflects the loop; start/stop stay on
 * [PlatformWalletManager].
 *
 * **Single UI mirror + multi-engine-bind** (port of the same design in
 * `ShieldedService.swift`): the service mirrors exactly ONE wallet — the
 * app-level first wallet — for the global Sync-status surface via [bind].
 * [bindEngine] is the additive companion used by
 * `AppContainer.rebindWalletScopedServices()` to engine-register EVERY
 * OTHER loaded wallet into the same network-scoped coordinator (no mirror
 * repoint). A single shielded sync pass then trial-decrypts against the
 * union of all wallets' viewing keys and routes note hits to each
 * wallet's own persister (SH-14/15/16 cross-wallet flows). Per-wallet
 * receive addresses and balances are read on demand
 * ([PlatformWalletManager.shieldedDefaultAddress], [localBalance]) rather
 * than from this singleton mirror.
 */
class ShieldedService {

    /**
     * Rolling shielded sync state — the Kotlin analogue of Swift's
     * `@Published` shielded scalars.
     *
     * Carries no balance: a sync result's balance goes stale between
     * passes (a send, a failed scan, a rebind), so the one balance
     * the service publishes is the one Rust announces, through
     * [shieldedBalance], [ordinaryBalance] and [accountBalance].
     *
     * @param isSyncing a pass is currently in flight.
     * @param lastNewNotes new notes in the most recent pass.
     * @param lastNewlySpent notes newly spent in the most recent pass.
     * @param totalScanned cumulative encrypted notes scanned since [bind].
     * @param totalNewNotes cumulative decrypted notes since [bind].
     * @param syncCountSinceLaunch completed passes observed since [bind].
     * @param treeLeavesCommitted latest committed Orchard-tree leaf count.
     * @param treeTotalTarget on-chain leaf total (0 = indeterminate).
     */
    data class ShieldedSyncState(
        val isSyncing: Boolean = false,
        val lastNewNotes: Int = 0,
        val lastNewlySpent: Int = 0,
        val totalScanned: Long = 0,
        val totalNewNotes: Long = 0,
        /**
         * Live in-pass cumulative scan counter (Rust progress callback) —
         * distinct from the lifetime [totalScanned], which only grows on
         * successful completion (← Swift `currentShieldedSyncScanned` vs
         * `totalScanned`, ShieldedService.swift:335/756).
         */
        val currentSyncScanned: Long = 0,
        val syncCountSinceLaunch: Int = 0,
        val treeLeavesCommitted: Long = 0,
        val treeTotalTarget: Long = 0,
    )

    private val scope = CoroutineScope(SupervisorJob())

    private val _state = MutableStateFlow(ShieldedSyncState())

    /** Current rolling shielded sync state. */
    val state: StateFlow<ShieldedSyncState> = _state.asStateFlow()

    private var eventJob: Job? = null

    /** Orders [bind] and [unbind]; see [BindingTurns]. */
    private val bindingTurns = BindingTurns()

    /**
     * One bind's native calls at a time, so that a bind that a later one
     * overtook while it waited can see that and leave the native side alone.
     */
    private val nativeBind = Mutex()
    private var pollJob: Job? = null

    private val _boundAccounts = MutableStateFlow<List<Int>>(emptyList())

    /** ZIP-32 account indices bound for the current wallet (Swift `boundAccounts`). */
    val boundAccounts: StateFlow<List<Int>> = _boundAccounts.asStateFlow()

    private val _shieldedBalance = MutableStateFlow<Flow<Long?>>(emptyFlow())

    /**
     * The bound wallet's shielded balance (credits): [ordinaryBalance] of the
     * bound wallet. Empty until [bind].
     *
     * The inner flow emits `Long?`. Null means the balance is not known (not
     * announced yet, restoration incomplete, or its amount has no evidence
     * behind it); it is not zero, and a collector should show it as unknown.
     * Earlier versions emitted a non-null `Long` summed from the stored
     * notes.
     */
    val shieldedBalance: StateFlow<Flow<Long?>> = _shieldedBalance.asStateFlow()

    /**
     * Where the balance updates come from: the bound manager's
     * [PlatformWalletManager.shieldedBalances], or nothing while no manager
     * is bound. A flow of flows so that a collector follows a rebind to
     * another manager (another network).
     */
    internal val balanceUpdates =
        MutableStateFlow<Flow<Map<String, ShieldedBalanceUpdate>>>(flowOf(emptyMap()))

    /**
     * [walletId]'s local shielded balances as Rust last announced them, or
     * null while there are no numbers: the wallet was not announced yet, it
     * is not bound, or its restoration is incomplete. Rust announces the
     * state whenever it has changed (after a scan ends, a spend reserves or
     * releases notes, a bind), so a collector needs no refresh of
     * its own. An update is the latest state Rust read, not one per change:
     * notes reserved and released again before Rust reads produce none.
     */
    @OptIn(ExperimentalCoroutinesApi::class)
    fun localBalance(walletId: ByteArray): Flow<ShieldedLocalBalanceSnapshot?> {
        val key = shieldedBalanceKey(walletId)
        return balanceUpdates
            .flatMapLatest { it }
            // No buffer between the sources and the collector: a value of
            // the source that was switched away from must not be handed
            // over after the switch.
            .buffer(Channel.RENDEZVOUS)
            .map { updates -> (updates[key]?.state as? ShieldedLocalBalanceState.Ready)?.snapshot }
            .distinctUntilChanged()
    }

    /**
     * [walletId]'s shielded balance (credits): spendable credits of its
     * ordinary accounts, which leaves out identity accounts. The number is
     * Rust's ([ShieldedLocalBalanceSnapshot.ordinaryBalance]); null while it
     * is not known, which is not zero.
     */
    fun ordinaryBalance(walletId: ByteArray): Flow<Long?> =
        localBalance(walletId).map { it?.ordinaryBalance }.distinctUntilChanged()

    /**
     * Credits a send from [account] of [walletId] can spend now, as Rust
     * reports them for that account ([ShieldedLocalBalanceSnapshot.accountBalance]);
     * null while not known or when the account is not bound. A screen that
     * sends from one account shows this, not the wallet's total.
     */
    fun accountBalance(walletId: ByteArray, account: Int): Flow<Long?> =
        localBalance(walletId).map { it?.accountBalance(account) }.distinctUntilChanged()

    /**
     * Credits of [walletId]'s ordinary accounts held by payments that are not
     * settled yet ([ShieldedLocalBalanceSnapshot.ordinaryReservedCredits]),
     * which [ordinaryBalance] leaves out; 0 while there are no numbers. Show
     * it next to the balance when not zero: the credits are not gone.
     */
    fun ordinaryReservedCredits(walletId: ByteArray): Flow<Long> =
        localBalance(walletId).map { it?.ordinaryReservedCredits ?: 0 }.distinctUntilChanged()

    /** The same for one [account] of [walletId], which [accountBalance] leaves out. */
    fun accountReservedCredits(walletId: ByteArray, account: Int): Flow<Long> =
        localBalance(walletId).map { it?.accountReservedCredits(account) ?: 0 }.distinctUntilChanged()

    /** Whether shielded support is compiled into the native library. */
    val isAvailable: Boolean get() = Sdk.hasShielded()

    private val _isBound = MutableStateFlow(false)

    /**
     * Whether the Rust-side shielded bind currently holds for this wallet —
     * observable so the UI recomposes when binding flips (Swift's
     * `@Published isBound`). Flips `true` only on a successful
     * [configureShielded][PlatformWalletManager.configureShielded] +
     * [bindShielded][PlatformWalletManager.bindShielded] pair, back to `false`
     * on a bind failure or a hard [unbind]. Distinct from [canResume]: a
     * failed re-bind leaves us NOT bound but still resumable.
     */
    val isBound: StateFlow<Boolean> = _isBound.asStateFlow()

    private val _canResume = MutableStateFlow(false)

    /**
     * Whether the service holds a wallet to re-bind on demand — port of
     * Swift's `canResume`. Kept `true` across a bind failure; only a hard
     * [unbind] (no wallet on the network) clears it.
     */
    val canResume: StateFlow<Boolean> = _canResume.asStateFlow()

    /**
     * Bind to [manager]'s [walletId] shielded sub-wallet and start
     * reflecting the loop — port of Swift
     * `ShieldedService.bind(walletManager:walletId:network:resolver:accounts:)`
     * (`SwiftExampleApp/Core/Services/ShieldedService.swift`). No-op
     * (leaves state at its defaults) when shielded support is absent.
     * Re-binding rebinds cleanly and resets the cumulative counters.
     *
     * Like iOS, the service drives the Rust-side bind itself:
     * [PlatformWalletManager.configureShielded] with [dbPath] (idempotent
     * at the path level — first call opens the per-network commitment-tree
     * SQLite file, same-path repeats no-op) then
     * [PlatformWalletManager.bindShielded] (resolver-driven mnemonic
     * lookup, ZIP-32 derivation per [accounts]). The pair is best-effort:
     * on failure (no mnemonic in the store, biometric prompt declined,
     * etc.) the service stays unbound — logged, since [ShieldedSyncState]
     * carries no error field (Swift records `lastError`) — and nothing is
     * thrown; a later [bind] retry picks up cleanly.
     *
     * @param dbPath absolute path of the per-network commitment-tree
     *   SQLite file (Swift `ShieldedService.dbPath(for:)`); the caller
     *   supplies it because the service holds no Android `Context`.
     * @param accounts ZIP-32 account indices to bind (deduped + sorted,
     *   matching Swift); published as [boundAccounts] on success.
     */
    suspend fun bind(
        manager: PlatformWalletManager,
        walletId: ByteArray,
        dbPath: String,
        accounts: List<Int> = listOf(0),
    ) {
        if (!isAvailable) return
        val sortedAccounts = accounts.distinct().sorted()

        // Cancel the prior subscriptions and zero the published mirror, but,
        // unlike unbind(), keep the wallet: [canResume] stays true even if the
        // Rust bind below fails (a mnemonic resolver that declined in the
        // background), so the screens can offer a retry. Mirrors Swift's
        // `ShieldedService.bind`; only [isBound] tracks the actual outcome.
        val turn = bindingTurns.begin { stillThisTurn ->
            eventJob?.cancel()
            eventJob = null
            pollJob?.cancel()
            pollJob = null
            // Each write below can wake a collector on this thread, and a
            // collector may call unbind() or bind() from there, taking a
            // later turn inside this one. What that turn published must
            // stand, so the rest of this install is skipped once it
            // happened.
            if (stillThisTurn()) _boundAccounts.value = sortedAccounts
            if (stillThisTurn()) _canResume.value = true
            if (stillThisTurn()) _isBound.value = false
            if (stillThisTurn()) _state.value = ShieldedSyncState()
            if (stillThisTurn()) balanceUpdates.value = manager.shieldedBalances
            if (stillThisTurn()) _shieldedBalance.value = ordinaryBalance(walletId)
        }

        var bound = false
        try {
            nativeBind.withLock {
                // A later bind may have gone through here while this one
                // waited for its turn. Its registration (its
                // accounts) is the one that must stand, so this bind leaves
                // the native side alone.
                if (!bindingTurns.isLatest(turn)) return
                manager.configureShielded(dbPath)
                manager.bindShielded(walletId, sortedAccounts)
            }
            bound = true
        } catch (e: Exception) {
            // Stay resumable: a later bind() retry picks up cleanly.
            android.util.Log.w(
                TAG,
                "Shielded bind failed: ${e.message}",
                e,
            )
        }

        // Attach subscriptions regardless of bind outcome (Swift keeps
        // subscribing so a later successful retry / the running loop's events
        // update the mirror). Harmless when unbound: the coordinator emits no
        // events for an unregistered wallet and the balance flow just reflects
        // whatever rows persist. Only the latest bind attaches them: one
        // that a later bind or an unbind overtook while it was suspended
        // above leaves the service as the later turn set it.
        bindingTurns.finish(turn) { stillThisTurn ->
            _isBound.value = bound
            // A collector of [isBound] may have answered that write with an
            // unbind or a bind on this thread. The jobs below belong to this
            // turn and are not started for a service that has moved on.
            if (!stillThisTurn()) return@finish
            // Both jobs write [state] only while this bind is the latest
            // turn: cancelling a job does not stop a write it has already
            // reached, and that write must not land on the state an unbind
            // or a later bind has reset.
            eventJob = scope.launch {
                manager.syncEvents.collect { event ->
                    bindingTurns.finish(turn) { reduce(walletId, event) }
                }
            }
            pollJob = scope.launch { pollSyncing(manager, turn) }
        }
    }

    /**
     * Mirror whether a sync pass is in flight into [state], once a second,
     * for as long as [turn] is the latest binding turn.
     */
    private suspend fun pollSyncing(manager: PlatformWalletManager, turn: Long) {
        while (true) {
            // Poll the PASS-IN-FLIGHT flag, not the loop-alive flag. The
            // background loop stays alive (isShieldedSyncRunning == true)
            // for its whole lifetime, so polling that pinned "Syncing…" on
            // forever. Swift polls `isShieldedSyncing()` here for the same
            // reason.
            val syncing = runCatching { manager.isShieldedSyncing() }
                .getOrDefault(false)
            bindingTurns.finish(turn) {
                if (syncing != _state.value.isSyncing) {
                    _state.update { it.copy(isSyncing = syncing) }
                }
            }
            kotlinx.coroutines.delay(POLL_INTERVAL_MS)
        }
    }

    /**
     * Register [walletId]'s shielded sub-wallet with the Rust coordinator
     * WITHOUT repointing this service's display mirror — port of Swift
     * `ShieldedService.bindEngine`.
     *
     * [bind] attaches the single UI mirror (bound wallet, counters,
     * subscriptions) to exactly one wallet — the app-level first wallet.
     * [bindEngine] is the additive companion: it engine-binds EVERY OTHER
     * loaded wallet into the same network-scoped coordinator so a single
     * shielded sync pass trial-decrypts against the union of all wallets'
     * viewing keys and routes note hits to each wallet's own persister.
     * Per-wallet receive addresses and balances are then read on demand
     * rather than from this singleton mirror: the address from
     * [PlatformWalletManager.shieldedDefaultAddress], a wallet's balance from
     * [ordinaryBalance] and one account's from [accountBalance]. Do not sum
     * a wallet's stored notes for a balance: they include the notes of
     * identity accounts, which an ordinary send cannot spend.
     *
     * Best-effort and independent per wallet: a missing mnemonic /
     * declined keystore read for one wallet logs and returns `false`
     * without affecting the others or the mirror. Idempotent — safe to
     * call every rebind pass ([PlatformWalletManager.configureShielded]
     * no-ops on the same path; [PlatformWalletManager.bindShielded]
     * replaces that wallet's registration).
     *
     * No "already bound" fast path on purpose (iOS lesson): the only
     * cheap probe, [PlatformWalletManager.shieldedDefaultAddress],
     * reflects the wallet-level sub-wallet binding, not the coordinator
     * registration, which has no cheap query. So we always re-bind; the
     * mnemonic read + ZIP-32 re-derivation is low-millisecond per wallet
     * and rebind fires are rare (wallet-set change, network switch).
     *
     * @return whether the engine registration succeeded; callers running
     *   a best-effort fleet pass may ignore it.
     */
    suspend fun bindEngine(
        manager: PlatformWalletManager,
        walletId: ByteArray,
        dbPath: String,
        accounts: List<Int> = listOf(0),
    ): Boolean {
        val sortedAccounts = accounts.distinct().sorted()
        if (!isAvailable) return false
        val walletIdHex4 = walletId.take(4).joinToString("") { "%02x".format(it) }
        return try {
            nativeBind.withLock {
                manager.configureShielded(dbPath)
                manager.bindShielded(walletId, sortedAccounts)
            }
            android.util.Log.i(
                TAG,
                "Shielded engine-bound: walletId=$walletIdHex4… accounts=$sortedAccounts",
            )
            true
        } catch (e: Exception) {
            android.util.Log.w(
                TAG,
                "Shielded engine-bind failed for walletId=$walletIdHex4…: ${e.message}",
                e,
            )
            false
        }
    }

    /**
     * Reduce one event for the bound wallet. Per-wallet completion results
     * accumulate the cumulative counters; a `cooldownSkip` preserves the
     * prior cache (its numeric fields are zero). Progress / tree events
     * update the live counters mid-pass.
     */
    internal fun reduce(walletId: ByteArray, event: WalletSyncEvent) {
        when (event) {
            is WalletSyncEvent.ShieldedResult -> {
                if (!event.walletId.contentEquals(walletId)) return
                if (event.cooldownSkip || event.skipped) return
                if (!event.success) return
                _state.update { s ->
                    s.copy(
                        lastNewNotes = event.newNotes,
                        lastNewlySpent = event.newlySpent,
                        totalScanned = s.totalScanned + event.totalScanned,
                        totalNewNotes = s.totalNewNotes + event.newNotes,
                        currentSyncScanned = 0,
                    )
                }
            }

            is WalletSyncEvent.ShieldedPassCompleted -> {
                _state.update { it.copy(syncCountSinceLaunch = it.syncCountSinceLaunch + 1) }
            }

            is WalletSyncEvent.ShieldedProgress -> {
                _state.update { it.copy(currentSyncScanned = event.cumulativeScanned) }
            }

            is WalletSyncEvent.ShieldedTreeProgress -> {
                _state.update {
                    it.copy(
                        treeLeavesCommitted = event.leavesCommitted,
                        treeTotalTarget = event.totalTarget,
                    )
                }
            }

            else -> Unit
        }
    }

    /**
     * Hard unbind — port of Swift `reset()`. Cancels subscriptions and
     * zeroes the published state including [isBound] and [canResume]. Used
     * when the active network genuinely has no wallet to bind (a network
     * switch), where there is nothing to resume to. NOT used by [bind]'s
     * re-bind path — that retains credentials so [canResume] survives a failed
     * re-bind (see [bind]).
     */
    fun unbind() {
        bindingTurns.begin { _ ->
            eventJob?.cancel()
            eventJob = null
            pollJob?.cancel()
            pollJob = null
            _boundAccounts.value = emptyList()
            // Not an empty flow: a collector that follows this to its next
            // inner flow must receive "not known", or it keeps showing the
            // balance of the wallet that was unbound.
            _shieldedBalance.value = flowOf(null)
            balanceUpdates.value = flowOf(emptyMap())
            _state.value = ShieldedSyncState()
            _isBound.value = false
            _canResume.value = false
        }
    }

    /** Tear down the service scope permanently. */
    fun close() {
        scope.cancel()
    }

    private companion object {
        const val TAG = "ShieldedService"
        const val POLL_INTERVAL_MS = 1_000L
    }
}

/**
 * Orders the binds and unbinds of one [ShieldedService]. Each takes a turn.
 * What a turn installs at its start runs under one lock, so two turns never
 * interleave their writes, and what a bind attaches at its end runs only if
 * no later turn began meanwhile. A bind suspends between the two (it calls
 * into native code), which is where a later bind or an unbind can overtake
 * it.
 */
internal class BindingTurns {
    private var latest = 0L

    /**
     * Take the next turn and run [install] as its first step. No other
     * thread's turn interleaves with it. [install] is handed a check that
     * says whether its turn is still the latest: an observer it wakes can
     * take a later turn on this same thread (the lock is reentrant), and
     * [install] must not write over what that turn set.
     */
    fun begin(install: (stillThisTurn: () -> Boolean) -> Unit): Long = synchronized(this) {
        // Fixed before [install] runs, so this call returns its own turn
        // whatever a nested turn does to [latest].
        val turn = latest + 1
        latest = turn
        install { latest == turn }
        turn
    }

    /** Whether no turn began after [turn]. */
    fun isLatest(turn: Long): Boolean = synchronized(this) { turn == latest }

    /**
     * Run [finish] if [turn] is still the latest, and say whether it was and
     * still is once [finish] returned. [finish] runs under the same lock as
     * every turn's first step and is handed the same check as an install:
     * a collector it wakes can take a later turn on this thread, after which
     * it must write nothing more.
     */
    fun finish(turn: Long, finish: (stillThisTurn: () -> Boolean) -> Unit): Boolean =
        synchronized(this) {
            if (turn != latest) {
                false
            } else {
                finish { latest == turn }
                latest == turn
            }
        }
}
