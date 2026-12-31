package org.dashfoundation.example.ui.wallet

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedTransferHold
import org.dashfoundation.dashsdk.wallet.UnresolvedShieldedTransfer
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds
import org.dashfoundation.example.util.toHex

/** The wallet calls the hold of one wallet is read and released with. */
internal interface ShieldedTransferHoldWallet {
    suspend fun hold(): ShieldedTransferHold

    /** After the user confirmed that it may have gone through. */
    suspend fun release(transfer: UnresolvedShieldedTransfer)

    /** After the user confirmed that it may have gone through. */
    suspend fun releaseUnreadable()

    suspend fun sync()
}

/** [walletId]'s hold on this manager. */
internal fun PlatformWalletManager.shieldedTransferHoldWallet(walletId: ByteArray) =
    object : ShieldedTransferHoldWallet {
        override suspend fun hold() = shieldedTransferHold(walletId)

        override suspend fun release(transfer: UnresolvedShieldedTransfer) = releaseShieldedTransferHold(
            walletId = walletId,
            accountIndex = transfer.accountIndex,
            activityId = transfer.activityId,
            acknowledgePossibleExecution = true,
        )

        override suspend fun releaseUnreadable() =
            releaseUnreadableShieldedTransferHold(walletId, acknowledgePossibleExecution = true)

        override suspend fun sync() = syncShieldedNow()
    }

/**
 * What a screen shows of the hold a wallet puts on itself after a shielded
 * transfer of unknown outcome: the wallet's last answer ([hold]), read again
 * with [refresh], and its release. It keeps no record and has no rule: the
 * wallet refuses, and this shows why.
 *
 * [wallet] is null while the wallet is not ready. Then nothing is read, which
 * is not the same as nothing held.
 */
internal class ShieldedTransferHoldModel(
    private val walletIdHex: String,
    private val wallet: ShieldedTransferHoldWallet?,
    private val legacy: LegacyShieldedTransferHolds,
) {
    /** The wallet's last answer. Null until one arrived. */
    var hold by mutableStateOf<ShieldedTransferHold?>(null)
        private set

    /** Why the last read gave no answer. [hold] is then the one from before. */
    var readFailure by mutableStateOf<String?>(null)
        private set

    /** A release or a sync runs. */
    var isBusy by mutableStateOf(false)
        private set

    /** Why the last release or sync failed. */
    var actionFailure by mutableStateOf<String?>(null)
        private set

    /** Reads can overlap (a resume, a sync, a send that ended): only the one started last sets the answer. */
    private var latestRead = 0

    /**
     * Reads the wallet's hold. An answer also ends the migration of an
     * earlier version's record for this wallet: the wallet holds from here on.
     */
    suspend fun refresh() {
        // Again after a failure, so that "Read again" has one thing to do.
        legacy.read()
        val wallet = wallet ?: return
        val read = ++latestRead
        val answer = try {
            Result.success(wallet.hold())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.failure(e)
        }
        // An older read says nothing once a newer one started: neither to the form nor to the migration.
        if (read != latestRead) return
        answer.fold(
            onSuccess = {
                hold = it
                readFailure = null
            },
            onFailure = { readFailure = it.message ?: it.javaClass.simpleName },
        )
        // Only after this answer is the one shown, so that no moment has neither hold.
        if (answer.isSuccess) legacy.walletAnswered(walletIdHex)
    }

    /** Only after the user confirmed the warning. */
    suspend fun release(transfer: UnresolvedShieldedTransfer) = act { it.release(transfer) }

    /** Only after the user confirmed the warning. */
    suspend fun releaseUnreadable() = act { it.releaseUnreadable() }

    /** A shielded sync is what settles a transfer. The hold is read again whatever it returns. */
    suspend fun sync() = act { it.sync() }

    private suspend fun act(action: suspend (ShieldedTransferHoldWallet) -> Unit) {
        val wallet = wallet ?: return
        if (isBusy) return
        isBusy = true
        actionFailure = null
        try {
            action(wallet)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            actionFailure = e.message ?: e.javaClass.simpleName
        } finally {
            isBusy = false
        }
        refresh()
    }
}

/**
 * The hold of [walletId] on [manager], read on open, on every resume, after
 * every shielded sync result for the wallet, when the shielded store was bound
 * and whenever one of [after] changes (a send that ended). Null in a build without shielded support,
 * which has nothing to read it with and sends no shielded transfer.
 */
@Composable
internal fun rememberShieldedTransferHold(
    manager: PlatformWalletManager?,
    walletId: ByteArray,
    vararg after: Any?,
): ShieldedTransferHoldModel? {
    if (!remember { Sdk.hasShielded() }) return null
    val legacy = LocalAppContainer.current.legacyShieldedTransferHolds
    val walletIdHex = walletId.toHex()
    // Another wallet's or manager's answer never shows here: the model is keyed by both.
    val model = remember(manager, walletIdHex) {
        ShieldedTransferHoldModel(walletIdHex, manager?.shieldedTransferHoldWallet(walletId), legacy)
    }
    var epoch by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        epoch++
        onPauseOrDispose {}
    }
    // The wallet answers once its shielded store is opened, which the first bind of a session does.
    val isBound by LocalAppContainer.current.shieldedService.isBound.collectAsStateWithLifecycle()
    LaunchedEffect(model, epoch, isBound, *after) { model.refresh() }
    // A finished sync pass is what settles a transfer.
    LaunchedEffect(manager, walletIdHex) {
        manager?.syncEvents?.collect { event ->
            if (event is WalletSyncEvent.ShieldedResult && event.walletId.contentEquals(walletId)) epoch++
        }
    }
    return model
}

/**
 * What the record of an earlier version of the app still does to [walletId]
 * (migration, see [LegacyShieldedTransferHolds]).
 */
@Composable
internal fun rememberEarlierVersionHold(walletId: ByteArray): LegacyShieldedTransferHolds.Hold {
    val legacy = LocalAppContainer.current.legacyShieldedTransferHolds
    val wallets by legacy.wallets.collectAsStateWithLifecycle()
    val failure by legacy.readFailure.collectAsStateWithLifecycle()
    return LegacyShieldedTransferHolds.holdOf(wallets, failure, walletId.toHex())
}
