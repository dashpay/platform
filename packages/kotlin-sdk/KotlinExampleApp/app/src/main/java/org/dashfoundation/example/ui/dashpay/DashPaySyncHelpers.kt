package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.EstablishedContactRef
import org.dashfoundation.dashsdk.wallet.DashPaySyncSummary
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.acceptContactRequestThroughKeyExchange
import org.dashfoundation.example.util.toHex

/**
 * Shared DashPay sync helpers — port of the free functions in
 * `ContactsView.swift` (`attachOrStartSync` / `kickDashPaySync`), used by
 * the DashPay hub, Contacts, and Requests screens.
 */

/**
 * Pull-to-refresh sync: if a sweep is already in flight, attach to it (wait
 * for [PlatformWalletManager.dashPaySyncIsSyncing] to clear) instead of
 * double-firing; otherwise run one pass. Returns whether it is known to have
 * read for every wallet ([readEveryWallet]): how a sweep it attached to ended is
 * not. ← Swift `attachOrStartSync`.
 */
suspend fun attachOrStartSync(manager: PlatformWalletManager): Boolean {
    if (manager.dashPaySyncIsSyncing.value) {
        manager.dashPaySyncIsSyncing.first { !it }
        return false
    }
    return runCatching { manager.dashPaySyncNow() }.getOrNull()?.readEveryWallet() == true
}

/** Whether the sweep ended without an error, and did run: it does not while another one does, and has no time then. */
internal fun DashPaySyncSummary.readEveryWallet(): Boolean = errors == 0 && syncUnixSeconds > 0

/**
 * Fire-and-forget kick of a sweep pass after a local mutation (send /
 * accept / pay) so the user isn't left on a stale list. The Rust manager
 * folds an in-flight pass into a no-op. ← Swift `kickDashPaySync`.
 */
fun kickDashPaySync(scope: CoroutineScope, manager: PlatformWalletManager) {
    scope.launch { runCatching { manager.dashPaySyncNow() } }
}

/**
 * The wallet's holds on [ourIdentityId]'s pairs with [contactIds], as
 * hex ids, one read of each per contact: held for a private request, as a
 * send decides it (`Dashpay.privateRepliesPending`: a private request in
 * flight, paid and not yet read back, or kept by the shielded store's
 * journal), whether that is one through a key exchange
 * (`Dashpay.keyExchangeRequestsPending`), and held for a public request whose broadcast may have been
 * delivered (`Dashpay.publicContactRequestsUnconfirmed`), which a DashPay
 * sync settles. While either holds a pair, Rust refuses another send or
 * reply to it, so the screens offer neither. Empty when the identity is not
 * managed, as the wallet then holds nothing for it. Null when the wallet
 * could not be read (no wallet, or a read failed), which the screens keep
 * apart from "nothing held" ([PrivateRepliesPendingSnapshot]).
 * ← Swift `contactRequestHolds(wallet:identityId:contactIds:)` (`ContactsView.swift`).
 */
suspend fun contactRequestHolds(
    wallet: ManagedPlatformWallet?,
    ourIdentityId: ByteArray,
    contactIds: List<ByteArray>,
): ContactRequestHolds? {
    if (contactIds.isEmpty()) return ContactRequestHolds()
    if (wallet == null) return null
    return contactRequestHolds(
        readPrivatelyHeld = {
            wallet.dashpay.privateRepliesPending(ourIdentityId, contactIds).map { it.toHex() }.toSet()
        },
        readThroughKeyExchange = {
            wallet.dashpay.keyExchangeRequestsPending(ourIdentityId, contactIds).map { it.toHex() }.toSet()
        },
        readPublicUnconfirmed = {
            wallet.dashpay.publicContactRequestsUnconfirmed(ourIdentityId, contactIds)
                .map { it.toHex() }.toSet()
        },
    )
}

/**
 * Whether [ourIdentityId]'s latest request to [contactId] went through a key
 * exchange, as the wallet knows it (`Dashpay.sentThroughKeyExchange`): only
 * such a one can be followed by a rotation. False where there is none, null
 * when it could not be read. Read it again after each sync.
 * ← Swift `sentThroughKeyExchange` (`ContactsView.swift`).
 */
suspend fun sentThroughKeyExchange(
    wallet: ManagedPlatformWallet?,
    ourIdentityId: ByteArray,
    contactId: ByteArray,
): Boolean? {
    if (wallet == null) return null
    return try {
        wallet.dashpay.sentThroughKeyExchange(ourIdentityId, contactId) ?: false
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }
}

/** The wallet's readiness for an identity's contact requests and, when it flags a failed restoration, why. */
data class PrivateContactReadinessRead(
    val readiness: Dashpay.PrivateContactReadiness,
    val restoreFailure: String?,
)

/**
 * The wallet's readiness for [ourIdentityId]'s contact requests and, when it
 * flags a failed restoration, why it failed; null when the readiness could
 * not be read ([PrivateRepliesPendingSnapshot.withReadiness] keeps the last
 * one then).
 * ← Swift `privateContactReadiness(wallet:identityId:)` (`ContactsView.swift`).
 */
suspend fun privateContactReadiness(
    wallet: ManagedPlatformWallet?,
    ourIdentityId: ByteArray,
): PrivateContactReadinessRead? {
    if (wallet == null) return null
    val readiness = try {
        wallet.dashpay.privateContactReadiness(ourIdentityId)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        return null
    }
    if (!readiness.privatePaymentsRestoreFailed) return PrivateContactReadinessRead(readiness, null)
    val reason = try {
        wallet.dashpay.privatePaymentsRestoreFailure(ourIdentityId)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }
    return PrivateContactReadinessRead(readiness, reason)
}

/**
 * Read DashPay's private contact request store (protocol version 15) for
 * [wallet], returning why some may be left unread, or null.
 * Private requests reach the wallet only through this read, so it runs with
 * every pull-to-refresh of the request list. A network before protocol
 * version 15 does not serve the store yet, which is expected and quiet; any
 * other failure, or requests read but not saved, is reported.
 * ← Swift `syncPrivateContactRequests` (`ContactsView.swift`).
 */
internal suspend fun syncPrivateContactRequests(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
): UnreadContactRequests? = try {
    val result = wallet.dashpay.syncPrivateContactRequests(manager.mnemonicResolverHandle)
    PrivateContactRefreshNotice.notice(result.unpersistedIdentityCount, isComplete = result.complete)
        ?.let(::UnreadContactRequests)
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    PrivateContactRefreshNotice.unread(e)
}

/**
 * Read the contact requests written through a key exchange (protocol version
 * 16) for [wallet], which tracks what it finds, so the lists show it from
 * their stored rows. Returns why some may be left unread, or null.
 * ← Swift `syncKeyExchangeContactRequests` (`ContactsView.swift`).
 */
internal suspend fun syncKeyExchangeContactRequests(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
): UnreadContactRequests? = try {
    val result = readingNewerEntries { manager.syncKeyExchangeContactRequests(wallet.walletId) }
    KeyExchangeContactRefreshNotice.notice(
        secureStoreLocked = result.wrappingKeyUnavailable,
        unpersistedIdentityCount = result.unpersistedIdentityCount,
        isComplete = result.isComplete,
    )?.let(::UnreadContactRequests)
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    KeyExchangeContactRefreshNotice.unread(e)
}

/**
 * Read the public contact requests of [wallet]'s identities, which the DashPay
 * sync reads too without saying why it could not. Returns why some may be left
 * unread, or null. The wallet fails only where it could read them for none of
 * its identities.
 */
internal suspend fun syncPublicContactRequests(wallet: ManagedPlatformWallet): UnreadContactRequests? = try {
    wallet.dashpay.syncContactRequests()
    null
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    KeyExchangeContactRefreshNotice.unread(e)
}

/**
 * [read], and once more where it left only entries that arrived while it ran.
 * Rust counts those before it can know whose they are, so they may be other
 * people's, and the user is only told what a second read leaves too.
 */
internal suspend fun readingNewerEntries(
    read: suspend () -> Dashpay.KeyExchangeContactSyncResult,
): Dashpay.KeyExchangeContactSyncResult {
    val first = read()
    return if (!first.isComplete && first.copy(entriesNotYet = 0).isComplete) read() else first
}

/**
 * Read both private stores, the older one and the one of requests through a
 * key exchange, as another sync ends a pending request of each. Returns what
 * the refresh should tell the user, or null.
 * ← Swift `syncAllPrivateContactRequests` (`ContactsView.swift`).
 */
suspend fun syncAllPrivateContactRequests(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
): String? = listOfNotNull(
    syncPrivateContactRequests(wallet, manager),
    syncKeyExchangeContactRequests(wallet, manager),
).map { it.notice }.distinct().joinToString("\n").ifEmpty { null }

/**
 * Accept [request] the way [accept] says. Ask Rust for the route first
 * ([readContactRequestRoute]) and look the request up after it
 * ([requestToAccept]).
 * [CollisionAccept.ThroughKeyExchange] is for a contact Rust says is reached
 * through a key exchange, and pays for the reply from the shielded balance;
 * no identity signer signs it. The other two are the older accepts, signed by
 * the manager's identity signer. [CollisionAccept.ReplyInKind] is
 * the wallet's one older accept, which replies the way the request came:
 * privately (paid from the wallet's shielded balance) or with a document; the
 * wallet decides and the app makes one call. [CollisionAccept.PrivateReply]
 * replies privately, paid from the shielded balance, even to a request that
 * came publicly: Add Contact's collision accept with "Send privately" on.
 * [onCalling] runs right before the call that can send: what fails before it
 * sent nothing. Close the contact it returns.
 * ← Swift `PlatformWalletManager.acceptContactRequestReplyingInKind`,
 * `acceptPrivateContactRequest` and `acceptThroughKeyExchange`, as
 * `ContactRequestsView.swift` and `AddContactView.swift` call them.
 */
suspend fun acceptContactRequest(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    request: ContactRequestRef,
    accept: CollisionAccept,
    onCalling: () -> Unit = {},
): EstablishedContactRef = when (accept) {
    CollisionAccept.PrivateReply -> {
        onCalling()
        manager.acceptPrivateContactRequest(wallet.walletId, request)
    }
    CollisionAccept.ReplyInKind -> {
        onCalling()
        manager.acceptContactRequestReplyingInKind(wallet.walletId, request)
    }
    CollisionAccept.ThroughKeyExchange ->
        manager.acceptContactRequestThroughKeyExchange(wallet.walletId, request, onPaying = onCalling)
}
