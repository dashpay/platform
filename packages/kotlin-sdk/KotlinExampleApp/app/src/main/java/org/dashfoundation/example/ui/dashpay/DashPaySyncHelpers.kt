package org.dashfoundation.example.ui.dashpay

import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.acceptContactRequestThroughKeyExchange
import org.dashfoundation.dashsdk.wallet.latestContactRequests
import org.dashfoundation.example.util.toHex

/**
 * Shared DashPay sync helpers — port of the free functions in
 * `ContactsView.swift` (`attachOrStartSync` / `kickDashPaySync`), used by
 * the DashPay hub, Contacts, and Requests screens.
 */

/**
 * Pull-to-refresh sync: if a sweep is already in flight, attach to it (wait
 * for [PlatformWalletManager.dashPaySyncIsSyncing] to clear) instead of
 * double-firing; otherwise run one pass. It does not say which identities it read
 * for ([syncPublicContactRequests]). ← Swift `attachOrStartSync`.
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

/**
 * How the latest requests between [ourIdentityId] and [contactId] went, as the
 * wallet knows it, and whether another one can follow. Null when it could not be
 * read, which says nothing of either. Read it again after each sync and each send.
 */
suspend fun latestContactRequests(
    manager: PlatformWalletManager?,
    wallet: ManagedPlatformWallet?,
    ourIdentityId: ByteArray,
    contactId: ByteArray,
): LatestContactRequests? {
    if (manager == null || wallet == null) return null
    return try {
        manager.latestContactRequests(wallet.walletId, ourIdentityId, contactId)
    } catch (e: CancellationException) {
        throw e
    } catch (e: DashSdkError) {
        null
    } catch (e: Exception) {
        // As an answer that this app does not know: never one that offers anything.
        Log.e("DashPay", "Could not take the wallet's answer about the latest contact requests", e)
        null
    }
}

/**
 * Whether [ourIdentityId]'s latest request to [contactId] went through a key
 * exchange ([latestContactRequests]). False where there is none, null when it
 * could not be read.
 * ← Swift `sentThroughKeyExchange` (`ContactsView.swift`).
 */
suspend fun sentThroughKeyExchange(
    manager: PlatformWalletManager?,
    wallet: ManagedPlatformWallet?,
    ourIdentityId: ByteArray,
    contactId: ByteArray,
): Boolean? = latestContactRequests(manager, wallet, ourIdentityId, contactId)
    ?.isSentThroughKeyExchange

/** Whether the identity's latest request to the contact went through a key exchange. Only such a one can be followed. */
internal val LatestContactRequests.isSentThroughKeyExchange: Boolean get() = sent == LatestContactRequest.KEY_EXCHANGE

/**
 * Whether [contactId] is a contact of [ourIdentityId], or has a request from it, of
 * any type, as the wallet knows it now. Null when it could not say.
 */
internal suspend fun isInOurLists(
    wallet: ManagedPlatformWallet?,
    ourIdentityId: ByteArray,
    contactId: ByteArray,
): Boolean? {
    if (wallet == null) return null
    return try {
        val lists = wallet.dashpay.contacts(ourIdentityId)
        (lists.outgoing + lists.established).any { it.contentEquals(contactId) }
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
    KeyExchangeContactRefreshNotice.notice(manager.syncKeyExchangeContactRequests(wallet.walletId))
        ?.let(::UnreadContactRequests)
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    KeyExchangeContactRefreshNotice.unread(e)
}

/**
 * Read the public contact requests of [wallet]'s identities. The DashPay sync
 * reads them too, but counts a wallet as fine where it read them for only some of
 * its identities, so this runs in every refresh. Returns for which identities some
 * may be left, and why.
 */
internal suspend fun syncPublicContactRequests(wallet: ManagedPlatformWallet): List<UnreadContactRequests> = try {
    PublicContactRefreshNotice.unread(wallet.dashpay.syncContactRequestsReporting())
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    // No read ran.
    listOfNotNull(KeyExchangeContactRefreshNotice.unread(e))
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
 * the manager's identity signer. [CollisionAccept.PrivateReply] replies
 * privately, paid from the shielded balance: to a request that came privately, and
 * even to one that came publicly from Add Contact with "Send privately" on.
 * [CollisionAccept.PublicReply] replies with a document. It is not the accept
 * that replies in kind (`acceptContactRequestReplyingInKind`), which would pay
 * for a private reply where the wallet finds a private request only now.
 * [shieldedAddress] is for the two older replies.
 * [onCalling] runs right before the call that can send: what fails before it
 * sent nothing. Close what it returns.
 * ← Swift `PlatformWalletManager.acceptContactRequest(_:as:wallet:of:signer:)`
 * (`ContactRequestRoutes.swift`).
 */
suspend fun acceptContactRequest(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    request: ContactRequestRef,
    accept: CollisionAccept,
    shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    onCalling: () -> Unit = {},
): AcceptedReply = when (accept) {
    CollisionAccept.PrivateReply -> {
        onCalling()
        manager.acceptPrivateContactRequest(wallet.walletId, request, shieldedAddress = shieldedAddress)
            .let { AcceptedReply(it, it.missingShieldedAddress) }
    }
    CollisionAccept.PublicReply -> {
        onCalling()
        wallet.dashpay.acceptContactRequest(
            request,
            signerHandle = manager.signerHandle,
            coreSignerHandle = manager.mnemonicResolverHandle,
            shieldedAddress = shieldedAddress,
        ).let { AcceptedReply(it, it.missingShieldedAddress) }
    }
    CollisionAccept.ThroughKeyExchange ->
        AcceptedReply(
            manager.acceptContactRequestThroughKeyExchange(wallet.walletId, request, onPaying = onCalling),
        )
}
