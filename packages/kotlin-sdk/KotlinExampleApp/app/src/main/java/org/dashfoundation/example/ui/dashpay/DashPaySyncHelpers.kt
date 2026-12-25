package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.Dashpay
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
 * double-firing; otherwise run one pass. ← Swift `attachOrStartSync`.
 */
suspend fun attachOrStartSync(manager: PlatformWalletManager) {
    if (manager.dashPaySyncIsSyncing.value) {
        manager.dashPaySyncIsSyncing.first { !it }
    } else {
        runCatching { manager.dashPaySyncNow() }
    }
}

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
 * [wallet], returning what the refresh should tell the user, or null.
 * Private requests reach the wallet only through this read, so it runs with
 * every pull-to-refresh of the request list. A network before protocol
 * version 15 does not serve the store yet, which is expected and quiet; any
 * other failure, or requests read but not saved, is reported.
 * ← Swift `syncPrivateContactRequests` (`ContactsView.swift`).
 */
suspend fun syncPrivateContactRequests(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
): String? = try {
    val result = wallet.dashpay.syncPrivateContactRequests(manager.mnemonicResolverHandle)
    PrivateContactRefreshNotice.notice(result.unpersistedIdentityCount)
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    PrivateContactRefreshNotice.notice(e)
}

/**
 * Read the contact requests written through a key exchange (protocol version
 * 16) for [wallet], which tracks what it finds, so the lists show it from
 * their stored rows. Returns what the refresh should tell the user, or null.
 * ← Swift `syncKeyExchangeContactRequests` (`ContactsView.swift`).
 */
suspend fun syncKeyExchangeContactRequests(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
): String? = try {
    val result = manager.syncKeyExchangeContactRequests(wallet.walletId)
    KeyExchangeContactRefreshNotice.notice(
        secureStoreLocked = result.wrappingKeyUnavailable,
        unpersistedIdentityCount = result.unpersistedIdentityCount,
    )
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    KeyExchangeContactRefreshNotice.notice(e)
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
).joinToString("\n").ifEmpty { null }

/** What became of an accept ([acceptIncomingContactRequest]). */
enum class AcceptedRequest {
    /** The wallet replied, or took a reply it had sent before. It does not say which. */
    ACCEPTED,

    /** The request is answered and the sender a contact: a reply sent before was read back just now. */
    ALREADY_ANSWERED,

    /** The request is not in local state. */
    NOT_FOUND,
}

/**
 * Accepts the request [find] gives. A request that is answered is no longer
 * among the incoming ones, and the read that comes before every route can find
 * our own reply just then, so one that is missing is an answered one where
 * [isContact] says so.
 */
internal suspend fun <R : AutoCloseable> acceptFoundRequest(
    find: suspend () -> R?,
    isContact: suspend () -> Boolean,
    accept: suspend (R) -> Unit,
): AcceptedRequest {
    val request = find()
        ?: return if (isContact()) AcceptedRequest.ALREADY_ANSWERED else AcceptedRequest.NOT_FOUND
    request.use { accept(it) }
    return AcceptedRequest.ACCEPTED
}

/**
 * Accept the incoming request from [senderId] to [ourIdentityId] the way
 * [accept] says. Ask Rust for the route first ([readContactRequestRoute]):
 * [CollisionAccept.ThroughKeyExchange] is for a contact it says is reached
 * through a key exchange, and pays for the reply from the shielded balance;
 * no identity signer signs it. The other two are the older accepts, signed by
 * the manager's identity signer. [CollisionAccept.ReplyInKind] is
 * the wallet's one older accept, which replies the way the request came:
 * privately (paid from the wallet's shielded balance) or with a document; the
 * wallet decides and the app makes one call. [CollisionAccept.PrivateReply]
 * replies privately, paid from the shielded balance, even to a request that
 * came publicly: Add Contact's collision accept with "Send privately" on.
 * ← Swift `PlatformWalletManager.acceptContactRequestReplyingInKind`,
 * `acceptPrivateContactRequest` and `acceptThroughKeyExchange`, as `ContactRequestsView.swift` and
 * `AddContactView.swift` call them.
 */
suspend fun acceptIncomingContactRequest(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    ourIdentityId: ByteArray,
    senderId: ByteArray,
    accept: CollisionAccept,
): AcceptedRequest = acceptFoundRequest(
    find = { wallet.dashpay.incomingContactRequest(ourIdentityId, senderId) },
    isContact = { wallet.dashpay.contacts(ourIdentityId).established.any { it.contentEquals(senderId) } },
    accept = {
        when (accept) {
            CollisionAccept.PrivateReply -> manager.acceptPrivateContactRequest(wallet.walletId, it)
            CollisionAccept.ReplyInKind -> manager.acceptContactRequestReplyingInKind(wallet.walletId, it)
            CollisionAccept.ThroughKeyExchange -> manager.acceptContactRequestThroughKeyExchange(wallet.walletId, it)
        }.close()
    },
)
