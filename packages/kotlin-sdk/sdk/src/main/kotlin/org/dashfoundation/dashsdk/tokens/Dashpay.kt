package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.errors.owningPaidHandle
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.DashpayNative
import org.dashfoundation.dashsdk.ffi.KeyExchangesNative
import org.dashfoundation.dashsdk.ffi.NativeCleaner
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.TokensNative

/**
 * DashPay contact-request lifecycle + payments — the Android analog of the
 * Swift `ManagedPlatformWallet` DashPay calls driving `FriendsView`
 * (`packages/swift-sdk/.../PlatformWallet/ManagedPlatformWallet.swift`).
 *
 * Covers the single-call operations: send / accept a contact request,
 * ignore / un-ignore a sender (the reversible local mute that replaced the
 * old per-request reject), send a payment, and read / sync the cached
 * DashPay profile — plus the `FriendsView` hydration surface
 * ([syncContactRequests] / [fetchSentContactRequests] + [contacts] /
 * [acceptIncomingRequest]) built over the managed-identity contact-id
 * enumerators.
 *
 * Contact-request and established-contact handles are opaque native handles
 * (`Long`); [ContactRequestRef] / [EstablishedContactRef] wrap them as
 * [AutoCloseable] with the same ownership discipline as `DataContractRef`.
 *
 * [walletHandle] is a live `PlatformWallet` handle from
 * `WalletManagerNative.getWallet`; [signerHandle] is a native `SignerHandle`
 * from `SignerNative.createSigner`.
 */
class Dashpay internal constructor(private val walletHandle: Long,
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    private val paymentNative: DashPayPaymentNativeCall =
        DashPayPaymentNativeCall(TokensNative::sendDashPayPayment),
    private val writes: DashpayWritesNative = DashpayWritesNative.Jni,
    private val createInvitationNative: CreateInvitationNativeCall =
        CreateInvitationNativeCall(DashpayNative::createInvitation),
) {

    /**
     * Send a contact request to [recipientIdentityId], signing the document
     * state-transition with [signerHandle] and keying the contact crypto
     * (friendship xpub, ECDH, DIP-15 accountReference) through
     * [coreSignerHandle] — the manager's `MnemonicResolverHandle`
     * (`PlatformWalletManager.mnemonicResolverHandle`), matching the Swift
     * wrapper's internally-pinned `MnemonicResolver`. [accountLabel]
     * (encrypted by the SDK) and [autoAcceptProof] are optional. [intent] is
     * the user's to say, and so is [shieldedAddress]: whether the request gives
     * the contact a shielded address. Returns the request the contact has, whether this
     * call sent it, and why one it sent carries no shielded address — close it
     * (or `use {}`) when done.
     */
    suspend fun sendContactRequest(
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: ContactRequestIntent,
        signerHandle: Long,
        coreSignerHandle: Long,
        accountLabel: String? = null,
        autoAcceptProof: ByteArray? = null,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): ContactRequestResult = gate.opReturningCompletedResult {
        val sent = sendContactRequestNative(
            senderIdentityId, recipientIdentityId, intent, signerHandle, coreSignerHandle, accountLabel,
            autoAcceptProof, shieldedAddress, null,
        )
        ContactRequestResult.of(sent)
    }

    /**
     * [sendContactRequest] with the evidence of its wait beside the request: the same call,
     * refusing, failing and succeeding exactly as it does, the reason a sent request carries no
     * shielded address included. The evidence form of Swift's
     * `ManagedPlatformWallet.sendContactRequest`.
     *
     * Its one step is
     * [WriteStep.DashPayContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactRequest].
     * With [ContactRequestOutcome.SENT] it holds what the wait for the request established. With
     * [ContactRequestOutcome.ALREADY_SENT] this call sent nothing: the step carries
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]
     * where a proved read of this call returned the very request handed back (the same sender,
     * recipient, account reference and kind), and the evidence has no steps where the wallet only
     * tracked that request as sent already. Empty steps say that this call holds no result of a wait,
     * and no more: never that nothing was sent, and not that any call waited for the request. A send
     * that read one request and is handed a newer one the wallet tracked meanwhile returns the newer
     * one with no step.
     *
     * A returned result means the send succeeded. A thrown error is the plain form's, and does not by
     * itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
     * A panic in the native call comes back as
     * [TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]
     * (maybe sent, not retryable): sync the sender's contact requests before sending it again.
     */
    suspend fun sendContactRequestWithWaitResult(
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: ContactRequestIntent,
        signerHandle: Long,
        coreSignerHandle: Long,
        accountLabel: String? = null,
        autoAcceptProof: ByteArray? = null,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): WalletWriteResult<ContactRequestResult> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val sent = sendContactRequestNative(
            senderIdentityId, recipientIdentityId, intent, signerHandle, coreSignerHandle, accountLabel,
            autoAcceptProof, shieldedAddress, out,
        )
        walletWriteResult(out) { ContactRequestResult.of(sent) }
    }

    /** The native call [sendContactRequest] and its twin share, the evidence going to [waitResultOut]. */
    @Suppress("LongParameterList")
    internal fun sendContactRequestNative(
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: ContactRequestIntent,
        signerHandle: Long,
        coreSignerHandle: Long,
        accountLabel: String?,
        autoAcceptProof: ByteArray?,
        shieldedAddress: ShieldedAddressChoice,
        waitResultOut: Array<String?>?,
    ): LongArray? = mapNativeErrors {
        writes.sendContactRequest(
            walletHandle, senderIdentityId, recipientIdentityId, intent.ffiValue, shieldedAddress.leavesOut,
            accountLabel, autoAcceptProof, signerHandle, coreSignerHandle, waitResultOut,
        )
    }

    /**
     * Accept the incoming request wrapped by [request], sending the
     * reciprocal request via [signerHandle] and keying the reciprocal
     * send + external-account registration through [coreSignerHandle]
     * (the manager's `MnemonicResolverHandle`). Returns the newly-established
     * contact, and why a reply this call sent carries no shielded address
     * ([shieldedAddress] says whether it gives one):
     * close it (or `use {}`) when done.
     */
    suspend fun acceptContactRequest(
        request: ContactRequestRef,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): AcceptedContactRequest = gate.opReturningCompletedResult {
        val accepted = acceptContactRequestNative(request.value, signerHandle, coreSignerHandle, shieldedAddress, null)
        AcceptedContactRequest.of(accepted)
    }

    /**
     * [acceptContactRequest] with the evidence of its wait beside the contact: the same call,
     * refusing, failing and succeeding exactly as it does. The evidence form of Swift's
     * `ManagedPlatformWallet.acceptContactRequest`.
     *
     * An accept sends one state transition at most, its reply, under
     * [WriteStep.DashPayContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactRequest]:
     * the step holds what the wait for the reply established, or carries
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]
     * where this call found the reply on Platform with a proved read. An accept that sent no reply,
     * because the wallet tracked one already, has no steps: this call holds no result of a wait. That
     * does not say that no reply was sent, nor that any call waited for it.
     *
     * A returned result means the accept succeeded. A thrown error is the plain form's, and does not
     * by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before accepting again.
     * A panic in the native call comes back as
     * [TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]
     * (maybe sent, not retryable): sync contact requests before accepting it again.
     */
    suspend fun acceptContactRequestWithWaitResult(
        request: ContactRequestRef,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): WalletWriteResult<AcceptedContactRequest> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val accepted = acceptContactRequestNative(request.value, signerHandle, coreSignerHandle, shieldedAddress, out)
        walletWriteResult(out) { AcceptedContactRequest.of(accepted) }
    }

    /** The native call every accept and its twin share, the evidence going to [waitResultOut]. */
    internal fun acceptContactRequestNative(
        requestHandle: Long,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice,
        waitResultOut: Array<String?>?,
    ): LongArray? = mapNativeErrors {
        writes.acceptContactRequest(
            walletHandle, requestHandle, shieldedAddress.leavesOut, signerHandle, coreSignerHandle, waitResultOut,
        )
    }

    /**
     * Ignore the contact sender [contactIdentityId] (per-sender mute, =
     * block, reversible, **local-only** — no on-chain artifact). Drops
     * their pending incoming request and suppresses ALL of their requests
     * (including rotated ones) from future sweeps; persisted through the
     * changeset pipeline so it survives a relaunch. Replaces the removed
     * per-request reject. ← Swift `wallet.ignoreContactSender`.
     */
    suspend fun ignoreContactSender(
        ourIdentityId: ByteArray,
        contactIdentityId: ByteArray,
    ): Unit = gate.op {
        mapNativeErrors {
            TokensNative.ignoreContactSender(walletHandle, ourIdentityId, contactIdentityId)
        }
    }

    /**
     * Un-ignore the contact sender [contactIdentityId] (reverse
     * [ignoreContactSender]); their on-chain requests re-fetch on the next
     * sweep. A no-op when the sender wasn't ignored. ← Swift
     * `wallet.unignoreContactSender`.
     */
    suspend fun unignoreContactSender(
        ourIdentityId: ByteArray,
        contactIdentityId: ByteArray,
    ): Unit = gate.op {
        mapNativeErrors {
            TokensNative.unignoreContactSender(walletHandle, ourIdentityId, contactIdentityId)
        }
    }

    /**
     * Send a Dash payment from [fromIdentityId] to [toContactIdentityId],
     * signing the funding inputs through [coreSignerHandle] (the manager's
     * `MnemonicResolverHandle` — the seed never becomes resident).
     * [amountDuffs] is in duffs (not DASH). Returns the 32-byte transaction
     * id plus the exact network fee (Σin − Σout, sub-dust change folded in)
     * — the Swift `sendPayment` `(txid, feeDuffs)` shape — or null.
     *
     * Cancellation: the native call cannot observe it, so a payment can go
     * out after the caller was cancelled. Its result is then still returned
     * to the immediate caller instead of a `CancellationException` (see
     * `opReturningCompletedResult`), so the caller can tell the payment was
     * sent and does not send it again. Swift's detached task hands its value
     * back the same way. The calling coroutine stays cancelled: record the
     * result before the next cancellable suspension. A cancellation that
     * lands before the call is dispatched still throws, and nothing is sent.
     * ← Swift `ManagedPlatformWallet.sendDashPayPayment(fromIdentityId:toContactIdentityId:amountDuffs:memo:)`.
     */
    suspend fun sendPayment(
        fromIdentityId: ByteArray,
        toContactIdentityId: ByteArray,
        amountDuffs: Long,
        coreSignerHandle: Long,
        memo: String? = null,
    ): SendPaymentResult? = gate.opReturningCompletedResult {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        val packed = mapNativeErrors {
            paymentNative.call(
                walletHandle, fromIdentityId, toContactIdentityId, amountDuffs, memo,
                coreSignerHandle,
            )
        } ?: return@opReturningCompletedResult null
        // The payment already went out: a result Kotlin cannot read carries
        // Rust's handback class.
        readingPaidOutput("the DashPay payment result") {
            check(packed.size == 40) { "expected 40-byte txid||fee, got ${packed.size}" }
            var fee = 0L
            for (i in 0 until 8) fee = fee or ((packed[32 + i].toLong() and 0xFF) shl (8 * i))
            SendPaymentResult(txid = packed.copyOfRange(0, 32), feeDuffs = fee)
        }
    }

    /**
     * A broadcast DashPay payment: the transaction id and the exact network
     * fee the transaction pays (mirror of Swift's `(txid, feeDuffs)`).
     */
    data class SendPaymentResult(val txid: ByteArray, val feeDuffs: Long) {
        override fun equals(other: Any?): Boolean =
            other is SendPaymentResult && txid.contentEquals(other.txid) &&
                feeDuffs == other.feeDuffs

        override fun hashCode(): Int = 31 * txid.contentHashCode() + feeDuffs.hashCode()
    }

    /**
     * Refresh the cached DashPay profile of every managed identity from
     * Platform. Returns how many of the wallet's identities have a profile
     * there, whether or not a cached profile changed. Throws when the profiles
     * cannot be fetched, leaving every cached profile as it was.
     */
    suspend fun syncProfiles(): Int = gate.op {
        mapNativeErrors { TokensNative.syncDashPayProfiles(walletHandle) }
    }

    /**
     * Read the cached DashPay profile for [identityId] (no network round-trip).
     * Returns a JSON object string (displayName, publicMessage, avatarUrl,
     * avatarHash hex, avatarFingerprint hex, and the published
     * corePaymentAddress / platformPaymentAddress / shieldedAddress in their
     * stored form as hex, rendered by [DashPayPaymentAddresses.string]) or
     * null when there is no cached profile. The Platform address is 21 bytes
     * for a P2PKH or P2SH address and 33 for a post-quantum one. A loaded
     * wallet holds the profile it stored last, before any sync; until a sync
     * has read it, null does not say that the identity has no profile.
     */
    suspend fun getProfile(identityId: ByteArray): String? = withContext(Dispatchers.IO) {
        mapNativeErrors { TokensNative.getDashPayProfile(walletHandle, identityId) }
    }

    // ── Contact-request enumeration (FriendsView hydration) ───────────
    //
    // Ports the Swift `FriendsView.loadFriends()` pipeline: sync incoming
    // from the network, snapshot the managed identity, read three flat id
    // lists (incoming sender ids / sent recipient ids / established contact
    // ids), and accept via the incoming request handle looked up by sender.

    /**
     * Sync incoming contact requests from Platform for every managed
     * identity on the wallet (applies them to in-memory state; a subsequent
     * [contacts] call observes the result). Blocking; runs on IO. It fails only
     * where not one identity could be read: [syncContactRequestsReporting] says
     * which were missed. ← Swift `wallet.syncContactRequests()`.
     */
    suspend fun syncContactRequests(): Unit = gate.op {
        mapNativeErrors { TokensNative.syncContactRequests(walletHandle) }
    }

    /**
     * What a read of the public contact requests did not cover
     * ([syncContactRequestsReporting]). It names the identities it missed, not
     * those it tried: list the wallet's own before the read
     * ([org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.inMemoryIdentityIds]),
     * and take as read those that are in none of the three lists.
     */
    data class ContactSyncReport(
        /** How many identities it tried. */
        val attemptedCount: Long,
        /** Whether the three lists are empty. */
        val isComplete: Boolean,
        /** Whether there were identities and Platform answered for none of them. */
        val reachedNone: Boolean,
        /** The requests to them could not be read, so nothing is known of them. */
        val failedIdentities: List<ByteArray>,
        /** The requests to them were read, those from them could not be. */
        val degradedIdentities: List<ByteArray>,
        /** Read, and not everything was stored. */
        val unpersistedIdentities: List<ByteArray>,
    ) {
        internal companion object {
            /**
             * The report of the bytes `TokensNative.syncContactRequestsReporting`
             * returns. Bytes that do not fit are an error, never a complete read.
             */
            fun of(blob: ByteArray): ContactSyncReport = try {
                val bytes = java.nio.ByteBuffer.wrap(blob) // big-endian by default
                fun flag(): Boolean = bytes.get().toInt() != 0
                fun ids(): List<ByteArray> = List(bytes.int) { ByteArray(32).also(bytes::get) }
                ContactSyncReport(
                    attemptedCount = bytes.int.toUInt().toLong(),
                    isComplete = flag(),
                    reachedNone = flag(),
                    failedIdentities = ids(),
                    degradedIdentities = ids(),
                    unpersistedIdentities = ids(),
                ).also { check(!bytes.hasRemaining()) { "${bytes.remaining()} bytes left" } }
            } catch (e: RuntimeException) {
                throw IllegalStateException("cannot read the contact sync report of ${blob.size} bytes", e)
            }
        }
    }

    /**
     * [syncContactRequests], and which identities it did not cover. It returns
     * also when Platform answered for no identity, where [syncContactRequests]
     * throws: see [ContactSyncReport.reachedNone]. An error means that no read
     * ran.
     */
    suspend fun syncContactRequestsReporting(): ContactSyncReport = gate.op {
        ContactSyncReport.of(mapNativeErrors { TokensNative.syncContactRequestsReporting(walletHandle) })
    }

    /**
     * Fetch the contact requests sent by [identityId] from Platform. ← Swift
     * `wallet.fetchSentContactRequests(identityId:)`.
     */
    suspend fun fetchSentContactRequests(identityId: ByteArray): Unit = withContext(Dispatchers.IO) {
        mapNativeErrors { TokensNative.fetchSentContactRequests(walletHandle, identityId) }
    }

    /** The three contact-id lists hydrated from a managed-identity snapshot. */
    data class Contacts(
        /** 32-byte sender ids of incoming (received) contact requests. */
        val incoming: List<ByteArray>,
        /** 32-byte recipient ids of sent (outgoing) contact requests. */
        val outgoing: List<ByteArray>,
        /** 32-byte contact identity ids of established contacts. */
        val established: List<ByteArray>,
    )

    /**
     * Snapshot [identityId]'s managed identity and read its three contact-id
     * lists — the local-read stage of `FriendsView.loadFriends()`. Opens the
     * `ManagedIdentity` handle, reads the incoming / sent / established id
     * blobs, and destroys the handle before returning (ids copied into flat
     * Kotlin lists). Does no network I/O — call [syncContactRequests] /
     * [fetchSentContactRequests] first to refresh from Platform.
     */
    suspend fun contacts(identityId: ByteArray): Contacts = withContext(Dispatchers.IO) {
        mapNativeErrors {
            val identityHandle = managedIdentityHandleOrZero(identityId)
            if (identityHandle == 0L) {
                return@mapNativeErrors Contacts(emptyList(), emptyList(), emptyList())
            }
            try {
                Contacts(
                    incoming = decodeIdBlob(
                        TokensNative.managedIdentityIncomingContactRequestIds(identityHandle),
                    ),
                    outgoing = decodeIdBlob(
                        TokensNative.managedIdentitySentContactRequestIds(identityHandle),
                    ),
                    established = decodeIdBlob(
                        TokensNative.managedIdentityEstablishedContactIds(identityHandle),
                    ),
                )
            } finally {
                TokensNative.managedIdentityDestroy(identityHandle)
            }
        }
    }

    /**
     * Accept the incoming contact request from [senderId] to [ourIdentityId],
     * sending the reciprocal request via [signerHandle] and keying the
     * contact crypto through [coreSignerHandle] — port of Swift's
     * `FriendsView.acceptRequest`. Snapshots the managed identity, looks up
     * the incoming request handle by sender, calls the (already-bridged)
     * accept, and frees every transient handle. Gives what
     * [acceptContactRequest] does, or null when no such incoming request is in
     * local state (sync first).
     */
    suspend fun acceptIncomingRequest(
        ourIdentityId: ByteArray,
        senderId: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): AcceptedContactRequest? = gate.opReturningCompletedResult {
        acceptIncoming(ourIdentityId, senderId, signerHandle, coreSignerHandle, shieldedAddress, null) {
            AcceptedContactRequest.of(it)
        }
    }

    /**
     * [acceptIncomingRequest] with the evidence of its wait beside the contact: the same call,
     * returning null exactly where it does (no such incoming request in local state: nothing
     * sent), and otherwise what [acceptContactRequestWithWaitResult] returns.
     */
    suspend fun acceptIncomingRequestWithWaitResult(
        ourIdentityId: ByteArray,
        senderId: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): WalletWriteResult<AcceptedContactRequest>? = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        acceptIncoming(ourIdentityId, senderId, signerHandle, coreSignerHandle, shieldedAddress, out) {
            walletWriteResult(out) { AcceptedContactRequest.of(it) }
        }
    }

    /**
     * The accept of the incoming request from [senderId], read by [decode] as soon as it returns,
     * or null when no such request is in local state and nothing was sent. Every transient handle
     * is freed. Inline, so nothing is allocated between the accept and [decode]'s handback guard.
     */
    @Suppress("LongParameterList")
    private inline fun <T> acceptIncoming(
        ourIdentityId: ByteArray,
        senderId: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice,
        waitResultOut: Array<String?>?,
        decode: (LongArray?) -> T,
    ): T? = mapNativeErrors {
        // As managedIdentityHandleOrZero, through the writes' seam.
        val identityHandle = translateManagedIdentityNotFoundToZero {
            writes.managedIdentity(walletHandle, ourIdentityId)
        }
        if (identityHandle == 0L) return@mapNativeErrors null
        try {
            val requestHandle = writes.incomingContactRequest(identityHandle, senderId)
            if (requestHandle == 0L) return@mapNativeErrors null
            try {
                decode(
                    acceptContactRequestNative(requestHandle, signerHandle, coreSignerHandle, shieldedAddress, waitResultOut),
                )
            } finally {
                writes.contactRequestDestroy(requestHandle)
            }
        } finally {
            writes.managedIdentityDestroy(identityHandle)
        }
    }

    // ── DashPay private contact requests (protocol version 15) ────────
    //
    // ← Swift `PrivateContactRequests.swift`
    // (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift).
    // A private request is sealed to one of the recipient's DashPay keys and
    // paid for from the shielded pool, so nothing on chain names either
    // side; it is signed by the same identity signer as a public request.
    // The wallet records it as an ordinary contact request, so the Room rows
    // and [contacts] read it. The send and the private-reply accept are
    // shielded spends and live on `PlatformWalletManager`.

    /**
     * How an identity and one contact exchanged private contact requests.
     * ← Swift `PrivateContactInfo`.
     */
    data class PrivateContactInfo(
        /** The contact's request came privately, so accepting it replies privately. */
        val receivedPrivately: Boolean,
        /** This identity's request to the contact went privately. */
        val sentPrivately: Boolean,
        /**
         * The 43-byte Orchard address the contact asked to be paid at privately,
         * as far as the requests were read. It can be stored from an earlier launch.
         */
        val shieldedAddress: ByteArray?,
    ) {
        override fun equals(other: Any?): Boolean =
            other is PrivateContactInfo && receivedPrivately == other.receivedPrivately &&
                sentPrivately == other.sentPrivately &&
                (shieldedAddress?.contentEquals(other.shieldedAddress) ?: (other.shieldedAddress == null))

        override fun hashCode(): Int =
            (31 * receivedPrivately.hashCode() + sentPrivately.hashCode()) * 31 +
                (shieldedAddress?.contentHashCode() ?: 0)

        internal companion object {
            /** Decode the JSON object `DashpayNative.managedIdentityPrivateContact` returns. */
            fun fromJson(json: String): PrivateContactInfo {
                val obj = org.json.JSONObject(json)
                val address = if (obj.isNull("shieldedAddress")) {
                    null
                } else {
                    obj.getString("shieldedAddress").chunked(2).map { it.toInt(16).toByte() }.toByteArray()
                }
                return PrivateContactInfo(
                    receivedPrivately = obj.getBoolean("receivedPrivately"),
                    sentPrivately = obj.getBoolean("sentPrivately"),
                    shieldedAddress = address,
                )
            }
        }
    }

    /**
     * What a contact request from one of the wallet's identities waits for,
     * as the wallet decides it, so a host shows "restoring private payments"
     * apart from "reading the private store" and from a contact's pending
     * request rather than inferring them from the refusals it got.
     * ← Swift `PrivateContactReadiness`.
     */
    data class PrivateContactReadiness(
        /**
         * Whether the wallet's private payments are restored for the
         * identity. While false, its contact requests and acceptances, public
         * or private, are refused with
         * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.PrivateContactPaymentsNotRestored]
         * until the shielded store is configured or the wallet's shielded
         * account bound, or a contact request's own retry of a failed
         * restoration succeeds; no private sync lifts it.
         */
        val privatePaymentsRestored: Boolean,
        /**
         * Whether a private sync read DashPay's private contact request store
         * to its end for the identity with its current keys. Every contact
         * request and acceptance reads it again from the cursor before it is
         * decided, and is refused with
         * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.PrivateContactStoreNotRead]
         * while that read cannot finish.
         */
        val privateStoreRead: Boolean,
        /**
         * Whether a private contact request the identity paid for may still
         * be unresolved: the marker its private scan state stores, or a
         * payment the shielded store's journal keeps unresolved. One pair's
         * hold is [privateRepliesPending].
         */
        val unresolvedPrivatePayment: Boolean,
        /**
         * Whether the last restoration of the wallet's private payments
         * failed while [privatePaymentsRestored] is false: the hold then
         * lasts until one succeeds. [privatePaymentsRestoreFailure] reads why.
         */
        val privatePaymentsRestoreFailed: Boolean = false,
    )

    /** What one pass over DashPay's private contact request store did. */
    data class PrivateContactSyncResult(
        /** The requests the pass ingested, received and sent, including ones already held. */
        val requestCount: Long,
        /** The store pages read. */
        val pagesRead: Long,
        /** Entries that opened for one of the wallet's identities but were refused. */
        val rejectedCount: Long,
        /** The store position the pass stopped at. */
        val nextPosition: Long,
        /** Whether the pass read to the store's last entry. When false, sync again to read on. */
        val complete: Boolean,
        /** Identities whose ingest did not reach disk; the next pass reads their entries again. */
        val unpersistedIdentityCount: Long,
    )

    /**
     * Read DashPay's private contact request store for every identity of
     * this wallet, at most [maxPages] pages (the default reads to the end),
     * and ingest what it holds for them: requests to them, each sender's
     * signature checked, and requests they sent, recovered from the store
     * alone. The ingested requests reach Room through the persister.
     *
     * The store is opened with keys derived inside [coreSignerHandle], the
     * manager's `MnemonicResolverHandle`. Where the persister attests
     * `PRIVATE_CONTACT_REQUEST_SCAN_STATE` (the Room handler does), each
     * identity's read position is stored with the requests read before it
     * and restored at load, so a pass after launch reads on from there;
     * otherwise the first pass after launch reads the store from its start.
     * Private requests reach the wallet only through this read.
     * ← Swift `ManagedPlatformWallet.syncPrivateContactRequests(maxPages:)`.
     */
    suspend fun syncPrivateContactRequests(
        coreSignerHandle: Long,
        maxPages: Int = Int.MAX_VALUE,
    ): PrivateContactSyncResult = gate.op {
        val counters = mapNativeErrors {
            DashpayNative.syncPrivateContactRequests(walletHandle, coreSignerHandle, maxPages)
        }
        checkNotNull(counters) { "native syncPrivateContactRequests returned no report" }
        check(counters.size == 6) { "expected 6 sync counters, got ${counters.size}" }
        PrivateContactSyncResult(
            requestCount = counters[0],
            pagesRead = counters[1],
            rejectedCount = counters[2],
            nextPosition = counters[4],
            complete = counters[5] != 0L,
            unpersistedIdentityCount = counters[3],
        )
    }

    /**
     * What one read of the contact requests through a key exchange did
     * ([org.dashfoundation.dashsdk.wallet.PlatformWalletManager.syncKeyExchangeContactRequests]),
     * as Rust counted it. A read that ends without an error can still have left
     * some for a later one: [disposition] says so, never the counts.
     * ← Swift `KeyExchangeContactRequestsResult`.
     */
    data class KeyExchangeContactSyncResult(
        /**
         * The requests now tracked that were not before: from a new sender, or
         * in place of an older request of theirs.
         */
        val newRequestCount: Long,
        /** Entries read, over all pages. */
        val entriesRead: Long,
        /** Requests opened and kept, those in an identity's own direction included. */
        val requestsOpened: Long,
        /** Entries that opened but hold no request the type takes. */
        val requestsRejected: Long,
        /** Entries left for a later read. */
        val entriesNotYet: Long,
        /** Entries proved to exist that no page served yet. */
        val entriesNotServed: Long,
        /** The buckets whose pages were read. */
        val bucketsReadCount: Long,
        /** Identities that read nothing, because their exchanges were never read to the end yet. */
        val identitiesWaitingCount: Long,
        /** Identities with a request that was not stored; the next read tracks it. */
        val unpersistedIdentityCount: Long,
        /** Identities removed, or removed and loaded again, during the read. */
        val identitiesReplacedCount: Long,
        /**
         * Whether an entry, or an exchange one may be under, was left for later
         * because the Keystore refused the wrapping key as locked. Read again
         * once the device is unlocked. A mnemonic it refuses is thrown instead.
         */
        val wrappingKeyUnavailable: Boolean,
        /**
         * Whether requests may be missing, and whether to read again. A read made
         * while the wallet had no identity loaded is complete too, as there was
         * nothing to read for
         * ([org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.inMemoryIdentityIds]).
         */
        val disposition: KeyExchangeReadDisposition,
    ) {
        internal companion object {
            /** The result of the numbers `KeyExchangesNative.syncContactRequests` returns. */
            fun of(counters: LongArray): KeyExchangeContactSyncResult {
                check(counters.size == 12) { "expected 12 sync counters, got ${counters.size}" }
                return KeyExchangeContactSyncResult(
                    newRequestCount = counters[0],
                    entriesRead = counters[1],
                    requestsOpened = counters[2],
                    requestsRejected = counters[3],
                    entriesNotYet = counters[4],
                    entriesNotServed = counters[5],
                    bucketsReadCount = counters[6],
                    identitiesWaitingCount = counters[7],
                    unpersistedIdentityCount = counters[8],
                    identitiesReplacedCount = counters[9],
                    wrappingKeyUnavailable = counters[10] != 0L,
                    disposition = KeyExchangeReadDisposition.of(counters[11]),
                )
            }
        }
    }

    /**
     * What the wallet says of a read through key exchanges as a whole
     * (`KEY_EXCHANGE_READ_*`). It reads twice by itself where only entries that
     * arrived meanwhile were left, so do not loop.
     */
    enum class KeyExchangeReadDisposition(internal val raw: Long) {
        /** Everything the network held for the wallet's identities is read and tracked. */
        COMPLETE(1),

        /**
         * Some is left, and another read right now would stop there too: the
         * secure store is locked, an exchange's secret could not be opened again,
         * or a node is behind.
         */
        BLOCKED(2),

        /** Some is left that another read may reach. */
        READ_AGAIN(3),
        ;

        internal companion object {
            /** The disposition of Rust's number. One it does not have is an error, never complete. */
            fun of(raw: Long): KeyExchangeReadDisposition =
                checkNotNull(entries.firstOrNull { it.raw == raw }) { "unknown key exchange read disposition $raw" }
        }
    }

    /**
     * How an identity sends a contact request to a contact now, or replies to
     * one from it, as Rust decides it (`CONTACT_REQUEST_ROUTE_*`). Follow it:
     * a host holds no protocol version and no preference of its own.
     */
    enum class ContactRequestRoute(internal val raw: Int) {
        /** One of DashPay's older request types: the older sends and accepts. */
        CLASSICAL(0),

        /**
         * Through a key exchange, paid from shielded notes:
         * [org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequest] and
         * [org.dashfoundation.dashsdk.wallet.acceptContactRequestThroughKeyExchange].
         */
        KEY_EXCHANGE(1),

        /**
         * No send yet: the request has to go through a key exchange, and the
         * identity lacks a key for one. Add its key exchange keys first
         * ([org.dashfoundation.dashsdk.identity.IdentityRegistration.keyExchangeKeys]).
         */
        KEY_EXCHANGE_KEYS_MISSING(2),

        /**
         * No send yet: the contact holds only the classical DashPay keys, and
         * the identity lacks those. Add them first
         * ([org.dashfoundation.dashsdk.identity.IdentityRegistration.classicalDashPayKeys]).
         */
        CLASSICAL_KEYS_MISSING(3),
        ;

        internal companion object {
            /** The route of the number `KeyExchangesNative.contactRequestRoute` returns. */
            fun of(raw: Int): ContactRequestRoute =
                checkNotNull(entries.firstOrNull { it.raw == raw }) { "unknown contact request route $raw" }
        }
    }

    /**
     * How [identityId], an identity of this wallet, sends a contact request to
     * [contactId] now, or replies to one from it. Rust reads the network's
     * DashPay contract and both identities, proved, on every call. Without a
     * [contactId] only the identity's own side is judged: ask again once the
     * contact is known.
     *
     * Run
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.syncKeyExchangeContactRequests]
     * first, then ask, then send or accept. Until that read has run since the
     * app started, and saved what it read, this and the older sends are refused
     * with [DashSdkError.PlatformWallet.PrivateContactStoreNotRead] where the
     * two identities may share a key exchange. Asking again alone does not help
     * then; the read does. Nothing is sent, so any failure may be asked again.
     */
    suspend fun contactRequestRoute(
        identityId: ByteArray,
        contactId: ByteArray? = null,
    ): ContactRequestRoute = gate.op {
        ContactRequestRoute.of(
            mapNativeErrors { KeyExchangesNative.contactRequestRoute(walletHandle, identityId, contactId) },
        )
    }

    /**
     * How [ourIdentityId] and [contactId] exchanged private contact
     * requests: whether the contact's request came privately, whether ours
     * went privately, and the shielded address the contact asked to be paid
     * at (only when its request came privately, and only once a sync has read
     * it). The wallet stores that address, so after a launch it is the one of
     * an earlier run, which the contact may have replaced since: before paying
     * it, sync the contact requests
     * ([org.dashfoundation.dashsdk.wallet.PlatformWalletManager.syncKeyExchangeContactRequests])
     * and check that the sync read all. Null when neither tracked request
     * between them came or went privately, or the identity isn't managed by
     * this wallet. Read from a fresh managed-identity snapshot; local read.
     * ← Swift `ManagedIdentity.privateContact(contactId:)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift).
     */
    suspend fun privateContact(
        ourIdentityId: ByteArray,
        contactId: ByteArray,
    ): PrivateContactInfo? = withContext(Dispatchers.IO) {
        mapNativeErrors {
            withManagedIdentity(ourIdentityId) { handle ->
                DashpayNative.managedIdentityPrivateContact(handle, contactId)
            }?.let(PrivateContactInfo::fromJson)
        }
    }

    /**
     * What a contact request from [ourIdentityId] waits for, as the wallet
     * decides it ([PrivateContactReadiness]). Not a pure read: a journal
     * record discharged since (a payment proven never to execute) is applied
     * first, briefly taking the wallet's write lock, as a send would see it;
     * then it reads live wallet state. Read it again after the shielded store
     * is configured or the wallet binds its shielded account to see the
     * restore. Throws for an identity the wallet does not hold.
     * ← Swift `ManagedPlatformWallet.privateContactReadiness(identityId:)`.
     */
    suspend fun privateContactReadiness(ourIdentityId: ByteArray): PrivateContactReadiness =
        withContext(Dispatchers.IO) {
            val flags = mapNativeErrors { DashpayNative.privateContactReadiness(walletHandle, ourIdentityId) }
            checkNotNull(flags) { "native privateContactReadiness returned no flags" }
            check(flags.size == 4) { "expected 4 readiness flags, got ${flags.size}" }
            PrivateContactReadiness(
                privatePaymentsRestored = flags[0],
                privateStoreRead = flags[1],
                unresolvedPrivatePayment = flags[2],
                privatePaymentsRestoreFailed = flags[3],
            )
        }

    /**
     * Why the last restoration of the wallet's private payments failed,
     * while they are not restored for [ourIdentityId] and none succeeded
     * since, or null when none failed (restored, or only not restored yet).
     * What [PrivateContactReadiness.privatePaymentsRestoreFailed] flags.
     * Throws for an identity the wallet does not hold.
     * ← Swift `ManagedPlatformWallet.privatePaymentsRestoreFailure(identityId:)`.
     */
    suspend fun privatePaymentsRestoreFailure(ourIdentityId: ByteArray): String? =
        withContext(Dispatchers.IO) {
            mapNativeErrors { DashpayNative.privatePaymentsRestoreFailure(walletHandle, ourIdentityId) }
        }

    /**
     * The contacts among [contactIds] whose pair with [ourIdentityId] the
     * wallet holds for a private contact request, as a send decides it
     * (`DashPayView::private_pair_held`, one read per contact): a private
     * request in flight, paid and not yet read back from the store, or kept
     * by the shielded store's journal, also after the identity was removed
     * and added again. While a pair is held, Rust refuses another private
     * send or reply to it
     * ([DashSdkError.PlatformWallet.PrivateContactRequestPending]) and holds
     * a public one, so a host shows it as pending and offers neither. A
     * private sync that reads the entry back frees it, as does the payment
     * proven never to execute (its anchor pruned, which the shielded sync
     * judges); an endpoint's refusal of the payment does not. A journal
     * record discharged since is applied first. Empty when the identity
     * isn't managed. A request through a key exchange holds its pair too, but
     * another read ends it: [keyExchangeRequestsPending] tells the two apart.
     * ← Swift `ManagedPlatformWallet.privatePairHeld(senderId:recipientId:)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift).
     */
    suspend fun privateRepliesPending(
        ourIdentityId: ByteArray,
        contactIds: List<ByteArray>,
    ): List<ByteArray> = withContext(Dispatchers.IO) {
        if (contactIds.isEmpty()) return@withContext emptyList()
        mapNativeErrors {
            // An identity the wallet does not manage holds nothing.
            val managed = withManagedIdentity(ourIdentityId) { true } ?: false
            if (!managed) {
                emptyList()
            } else {
                contactIds.filter { DashpayNative.privatePairHeld(walletHandle, ourIdentityId, it) }
            }
        }
    }

    /**
     * The contacts among [contactIds] to which a contact request through a key
     * exchange from [ourIdentityId] is being paid for, or was paid for and is
     * not read back yet, as the wallet knows it
     * (`DashPayState::key_exchange_request_pending`). Show them as pending and
     * offer no second request. All of them are in [privateRepliesPending] too.
     *
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.syncKeyExchangeContactRequests]
     * ends one by reading the request back. A pass that returns without doing
     * so says nothing about the payment, so read this again after each. A
     * payment that never executes stays here until the next request through a key
     * exchange to that contact. After a restart it has a payment that may still
     * land again once the wallet is bound to its shielded store, and not one that
     * was seen to execute before its request was read back
     * (dashpay/platform#7030). Empty when the identity isn't managed.
     */
    suspend fun keyExchangeRequestsPending(
        ourIdentityId: ByteArray,
        contactIds: List<ByteArray>,
    ): List<ByteArray> = withContext(Dispatchers.IO) {
        if (contactIds.isEmpty()) return@withContext emptyList()
        mapNativeErrors {
            // One snapshot, taken for this read, answers for every contact.
            withManagedIdentity(ourIdentityId) { handle ->
                contactIds.filter { KeyExchangesNative.managedIdentityContactRequestPending(handle, it) }
            }.orEmpty()
        }
    }

    /**
     * The contacts among [contactIds] to which a public contact request from
     * [ourIdentityId] was broadcast and may have been delivered, with no
     * proof settling its outcome yet (`DashPayView::public_contact_request_unconfirmed`,
     * one read per contact). The send or accept that broadcast it threw
     * [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed] (20);
     * while it stands, the wallet refuses every contact request or acceptance
     * to the contact, public or private
     * ([DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed], 76), so
     * a host shows the pair as unconfirmed and offers neither. A DashPay sync
     * settles it: a request found is recorded as sent, a nonce proved used
     * frees the pair, and otherwise the same signed bytes are broadcast
     * again only while the wallet's tracked state still allows a public
     * request to the contact; a private send never broadcasts them again.
     * Read it beside [privateRepliesPending]. Empty when the identity
     * isn't managed.
     * ← Swift `ManagedPlatformWallet.publicContactRequestUnconfirmed(senderId:recipientId:)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift).
     */
    suspend fun publicContactRequestsUnconfirmed(
        ourIdentityId: ByteArray,
        contactIds: List<ByteArray>,
    ): List<ByteArray> = withContext(Dispatchers.IO) {
        if (contactIds.isEmpty()) return@withContext emptyList()
        mapNativeErrors {
            // An identity the wallet does not manage holds nothing.
            val managed = withManagedIdentity(ourIdentityId) { true } ?: false
            if (!managed) {
                emptyList()
            } else {
                contactIds.filter {
                    DashpayNative.publicContactRequestUnconfirmed(walletHandle, ourIdentityId, it)
                }
            }
        }
    }

    /**
     * The incoming contact request from [senderId] to [ourIdentityId] in
     * local state, or null when there is none (or the identity isn't
     * managed by this wallet). Close the returned ref when done. This is
     * the request `PlatformWalletManager.acceptContactRequestReplyingInKind`
     * takes: the accept that replies privately to a request that came
     * privately, and with a document otherwise. Local read; no network I/O.
     * ← Swift `ManagedIdentity.getIncomingContactRequest(senderId:)`.
     */
    suspend fun incomingContactRequest(
        ourIdentityId: ByteArray,
        senderId: ByteArray,
    ): ContactRequestRef? = withContext(Dispatchers.IO) {
        mapNativeErrors {
            withManagedIdentity(ourIdentityId) { identityHandle ->
                val requestHandle =
                    TokensNative.getIncomingContactRequest(identityHandle, senderId)
                if (requestHandle == 0L) null else ContactRequestRef(requestHandle)
            }
        }
    }

    // ── DashPay read surface (upstream #3841 parity) ───────────────────
    //
    // JSON-string reads over the managed-identity snapshot, following the
    // [getProfile] precedent (parsing happens at the consumer); see
    // `DashpayNative` for the field shapes.

    /**
     * Read [identityId]'s DashPay payment history as a JSON array string
     * (empty array when none). Local read over a managed-identity
     * snapshot — no network I/O. For display: the rows in Room are Rust's to
     * write (`PlatformWalletManager.refreshDashPayPayments` has it store them
     * again). Returns null when the
     * identity isn't managed by this wallet.
     * ← Swift `ManagedIdentity.getDashPayPayments()`.
     */
    suspend fun payments(identityId: ByteArray): String? = withContext(Dispatchers.IO) {
        mapNativeErrors {
            withManagedIdentity(identityId) { handle ->
                DashpayNative.managedIdentityDashPayPayments(handle)
            }
        }
    }

    /**
     * Read [identityId]'s DashPay sync state (collection counts +
     * high-water cursors) as a JSON object string, or null when the
     * identity isn't managed by this wallet. Local read.
     * ← Swift `ManagedIdentity.getDashPaySyncState()`.
     */
    suspend fun syncState(identityId: ByteArray): String? = withContext(Dispatchers.IO) {
        mapNativeErrors {
            withManagedIdentity(identityId) { handle ->
                DashpayNative.managedIdentityDashPaySyncState(handle)
            }
        }
    }

    /**
     * Read the cached public profile of [contactIdentityId] as seen by
     * [ownerIdentityId] (the contact-profile cache the requests/contacts
     * UI renders names + avatars from), or null when none is cached.
     * Same JSON shape as [getProfile]. Local read.
     * ← Swift `ManagedPlatformWallet.getContactProfile(owner:contact:)`.
     */
    suspend fun getContactProfile(
        ownerIdentityId: ByteArray,
        contactIdentityId: ByteArray,
    ): String? = withContext(Dispatchers.IO) {
        mapNativeErrors {
            DashpayNative.getContactProfile(walletHandle, ownerIdentityId, contactIdentityId)
        }
    }

    /**
     * Live DPNS prefix search against Platform (wallet-scoped — the call
     * path iOS `AddContactView` drives). Returns a JSON array string of
     * `{"label":…,"identityId":…hex}`; [limit] 0 takes the SDK's default (currently 10).
     * Blocking network call; runs on IO.
     * ← Swift `ManagedPlatformWallet.searchDpnsNames(prefix:limit:)`.
     */
    suspend fun searchDpnsNames(prefix: String, limit: Int = 10): String? =
        withContext(Dispatchers.IO) {
            require(limit >= 0) { "limit must be non-negative, got $limit" }
            mapNativeErrors { DashpayNative.searchDpnsNames(walletHandle, prefix, limit) }
        }

    /**
     * Resolve a DPNS name (`"alice"` or `"alice.dash"`) to the 32-byte id of
     * the identity that owns it, against Platform with proof
     * (wallet-scoped). Returns null when the name is unregistered; a network
     * or proof failure throws. Blocking network call; runs on IO.
     *
     * Counted by the teardown gate although it borrows no handle teardown
     * frees: the native call holds the wallet registry's read lock for the
     * whole network round trip, so a close that destroyed the wallet
     * meanwhile would wait on that lock and hold up every other registry
     * reader. Under the gate the close waits for the resolve first, holding
     * no lock, and a resolve started during a close fails fast.
     * ← Swift `ManagedPlatformWallet.resolveDpnsName(_:)`.
     */
    suspend fun resolveDpnsName(name: String): ByteArray? = gate.op {
        mapNativeErrors { DashpayNative.resolveDpnsName(walletHandle, name) }
    }

    /**
     * Reserve a fresh Core payout address of the established contact
     * [toContactIdentityId] for [fromIdentityId], to send them a Platform or
     * shielded withdrawal, keying the contact's account through
     * [coreSignerHandle] (the manager's `MnemonicResolverHandle`,
     * `PlatformWalletManager.mnemonicResolverHandle`). Call it only after
     * the user confirmed the withdrawal: the wallet persists the reservation
     * before returning, so each successful call consumes an address for
     * good, shared with Core sends. It submits no payment and records no
     * history. Returns the address string. Blocking; runs on IO.
     *
     * A caller cancelled while the native call runs still gets the address
     * once the call returns, instead of a `CancellationException` (see
     * `opReturningCompletedResult`): the reservation is already saved, so an
     * address dropped here would be used up without anyone being told. Swift's
     * detached task hands its value back the same way. Handle the address
     * before suspending again: the coroutine stays cancelled.
     * ← Swift `ManagedPlatformWallet.reserveDashPayPaymentAddress(fromIdentityId:toContactIdentityId:)`.
     */
    suspend fun reservePaymentAddress(
        fromIdentityId: ByteArray,
        toContactIdentityId: ByteArray,
        coreSignerHandle: Long,
    ): String = gate.opReturningCompletedResult {
        val address = mapNativeErrors {
            DashpayNative.reservePaymentAddress(
                walletHandle, fromIdentityId, toContactIdentityId, coreSignerHandle,
            )
        }
        checkNotNull(address) { "native reservePaymentAddress returned no address" }
    }

    // ── DIP-15 auto-accept QR (upstream #3841 parity) ──────────────────

    /**
     * Build the owner's DIP-15 auto-accept QR URI for [identityId]
     * (`dash:?du=…&dapk=…`), keying the proof through [coreSignerHandle].
     * The UI renders it as a QR (ZXing). ← Swift `buildAutoAcceptQR`.
     *
     * [username] is the owner's DPNS name and is **required** (matching
     * Swift's `username: String`): the underlying FFI rejects a null string,
     * so pass `""` for a nameless identity — Rust then resolves the name
     * on-chain (or surfaces a clear "no name registered" error).
     */
    suspend fun buildAutoAcceptQr(
        identityId: ByteArray,
        username: String,
        coreSignerHandle: Long,
    ): String? = gate.op {
        mapNativeErrors {
            DashpayNative.buildAutoAcceptQr(walletHandle, identityId, username, coreSignerHandle)
        }
    }

    /**
     * The contact code [identityId] shows to be added as a contact, valid for an
     * hour, with what the wallet says of it. A code belongs to the identity that
     * showed it. Rust decides which kind it is, and records it on this device before
     * it is given, so that [contactRequestsFromCode] can tell the requests that came
     * from it. [username] and [coreSignerHandle] are as for [buildAutoAcceptQr].
     * It asks the network, and can wait for the shielded store.
     */
    suspend fun showContactCode(
        identityId: ByteArray,
        username: String,
        coreSignerHandle: Long,
    ): ShownContactCode = gate.op {
        ShownContactCode.of(
            mapNativeErrors {
                DashpayNative.showContactCode(walletHandle, identityId, username, coreSignerHandle)
            },
        )
    }

    /**
     * The senders of the pending requests to [ourIdentityId] that came from a contact
     * code it showed on this device, for an app to show those first. Each waits for the
     * user as any other does, and one that is not among them is an ordinary request.
     *
     * Ask after each
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.syncKeyExchangeContactRequests]
     * and whenever the list is shown, and keep no copy: Rust makes the answer anew each
     * time. The order says nothing of when they came. It asks neither the network nor a
     * signer, but can wait for the shielded store. An identity the wallet does not manage
     * is an error.
     */
    suspend fun contactRequestsFromCode(ourIdentityId: ByteArray): List<ByteArray> = gate.op {
        decodeIdBlob(mapNativeErrors { TokensNative.contactRequestsFromCode(walletHandle, ourIdentityId) })
    }

    /**
     * Scan-to-send: parse an auto-accept QR [uri] and send the contact
     * request it describes from [senderIdentityId]. Blocking network
     * call; runs on IO. [intent], [shieldedAddress] and the result are as for
     * [sendContactRequest]; a request already sent is returned as it was
     * sent, with or without the code's proof.
     * ← Swift `sendContactRequestFromQR`.
     */
    suspend fun sendContactRequestFromQr(
        senderIdentityId: ByteArray,
        uri: String,
        intent: ContactRequestIntent,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): ContactRequestResult = gate.opReturningCompletedResult {
        val sent = sendContactRequestFromQrNative(senderIdentityId, uri, intent, signerHandle, coreSignerHandle, shieldedAddress, null)
        ContactRequestResult.of(sent)
    }

    /**
     * [sendContactRequestFromQr] with the evidence of its wait beside the request: the same call,
     * refusing, failing and succeeding exactly as it does. The evidence form of Swift's
     * `ManagedPlatformWallet.sendContactRequestFromQR`; its evidence is as for
     * [sendContactRequestWithWaitResult]: one
     * [WriteStep.DashPayContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactRequest]
     * step, waited for a request this call sent, adopted for one a proved read of this call
     * returned, and no steps for one the wallet only tracked as sent already (never that nothing
     * was sent). A thrown error and a panic are read as there.
     */
    suspend fun sendContactRequestFromQrWithWaitResult(
        senderIdentityId: ByteArray,
        uri: String,
        intent: ContactRequestIntent,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): WalletWriteResult<ContactRequestResult> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val sent = sendContactRequestFromQrNative(senderIdentityId, uri, intent, signerHandle, coreSignerHandle, shieldedAddress, out)
        walletWriteResult(out) { ContactRequestResult.of(sent) }
    }

    /** The native call [sendContactRequestFromQr] and its twin share, the evidence going to [waitResultOut]. */
    @Suppress("LongParameterList")
    internal fun sendContactRequestFromQrNative(
        senderIdentityId: ByteArray,
        uri: String,
        intent: ContactRequestIntent,
        signerHandle: Long,
        coreSignerHandle: Long,
        shieldedAddress: ShieldedAddressChoice,
        waitResultOut: Array<String?>?,
    ): LongArray? = mapNativeErrors {
        writes.sendContactRequestFromQr(
            walletHandle, senderIdentityId, uri, intent.ffiValue, shieldedAddress.leavesOut, signerHandle,
            coreSignerHandle, waitResultOut,
        )
    }

    // ── DIP-13 invitations ────────────────────────────────────────────
    //
    // The invitation link (parse input / create output) IS a bearer
    // credential — the one-time voucher private key rides inside as a
    // WIF. Never log or persist it; the claim/reclaim flows re-derive
    // everything they need from Rust-side state.

    /**
     * Decode a `dashpay://invite` link into a read-only [InvitationPreview]
     * — no network, no side effects. A malformed link yields
     * `structurallyValid == false`, never an exception, so the claim UI can
     * render a clean "invalid invitation" state.
     * ← Swift `ManagedPlatformWallet.parseInvitation`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift).
     */
    suspend fun parseInvitation(uri: String): InvitationPreview = gate.op {
        val json = mapNativeErrors { DashpayNative.parseInvitation(uri) }
        InvitationPreview.fromJson(json)
    }

    /**
     * What the invitation behind [uri] holds and whether it was claimed,
     * without claiming it. Asks the network, with the claim's own retries
     * (up to ~12 s); runs on IO. The [uri] is a bearer credential: never log
     * it.
     * ← Swift `ManagedPlatformWallet.invitationClaimStatusForThisWallet(uri:)`.
     *
     * Throws `DashSdkError` for a malformed link, a link of the other
     * network, or an answer that could not be had yet.
     */
    suspend fun invitationClaimStatusForThisWallet(uri: String): InvitationClaimStatus = gate.op {
        val json = mapNativeErrors { DashpayNative.invitationClaimStatusForThisWallet(walletHandle, uri) }
        InvitationClaimStatus.fromJson(requireNotNull(json) { "no invitation claim status" })
    }

    /**
     * Whether an invitation holding [amountDuffs]
     * ([InvitationClaimStatus.amountDuffs]) looks large enough to claim now,
     * for a screen to warn first. Advice only: Platform decides, and its
     * refusal (`DashSdkError.PlatformWallet.InvitationVoucherTooSmall`) does
     * not consume the voucher. Asks the network; runs on IO. Throws as
     * [invitationMinimumDuffs] does.
     * ← Swift `ManagedPlatformWallet.invitationAmountCheck(amountDuffs:)`.
     */
    suspend fun invitationAmountCheck(amountDuffs: Long): InvitationAmountCheck = gate.op {
        val json = mapNativeErrors { DashpayNative.invitationAmountCheck(walletHandle, amountDuffs) }
        InvitationAmountCheck.fromJson(requireNotNull(json) { "no invitation amount check" })
    }

    /**
     * The smallest amount, in duffs, [createInvitation] funds a voucher with
     * from this wallet, for a screen to show and check first. Rust's figure:
     * what a claim needs to register a new identity's keys at the protocol
     * version the network proves now, or at the latest this build knows when
     * that costs more. Needs no seed. Asks the network; runs on IO.
     * ← Swift `ManagedPlatformWallet.invitationMinimumDuffs()`.
     *
     * Throws `DashSdkError` when the network's protocol version cannot be
     * proved or is one this build does not know. Nothing is sent.
     */
    suspend fun invitationMinimumDuffs(): Long = gate.op {
        mapNativeErrors { DashpayNative.invitationMinimumDuffs(walletHandle) }
    }

    /**
     * Create a DashPay invitation voucher and return the shareable
     * `dashpay://invite` link. Blocking (builds + broadcasts an L1 asset
     * lock at the DIP-13 invitation path and waits for its InstantSend
     * proof); runs on IO. The sent-invitation row lands in Room via the
     * persistence callback before this returns, so the "Sent invitations"
     * `Flow` updates without any extra call.
     * ← Swift `ManagedPlatformWallet.createInvitation`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift).
     *
     * Amount bounds ([invitationMinimumDuffs], [maxInvitationDuffs]) are
     * enforced in Rust: a smaller voucher is refused with
     * `DashSdkError.PlatformWallet.IdentityFundingBelowMinimum` before
     * anything is funded.
     *
     * Pass a non-null [inviterIdentityId] (32 bytes) + [inviterUsername]
     * to opt into the contact-bootstrap (the link then carries the
     * username so the invitee can send a contact request back); null for a
     * pure funding voucher.
     *
     * **The returned link embeds the plaintext one-time voucher key.**
     *
     * Cancellation: an invitation funded after its caller was cancelled still
     * returns its link ([opReturningCompletedResult]). Handle the result before
     * the next suspension point; creating another funds a second voucher.
     */
    suspend fun createInvitation(
        amountDuffs: Long,
        fundingAccountIndex: Int,
        inviterIdentityId: ByteArray?,
        inviterUsername: String?,
        coreSignerHandle: Long,
        // Unix seconds as Long: the shared C API takes a u32, so an Int
        // default would go negative in 2038 and be rejected by the JNI
        // guard even though the API itself remains valid.
        nowUnix: Long = System.currentTimeMillis() / 1000L,
    ): String = gate.opReturningCompletedResult {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(fundingAccountIndex >= 0) {
            "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
        }
        require(inviterIdentityId == null || inviterIdentityId.size == 32) {
            "inviterIdentityId must be 32 bytes when set"
        }
        require(inviterIdentityId == null || !inviterUsername.isNullOrEmpty()) {
            "inviterUsername is required when inviterIdentityId is set"
        }
        val uri = mapNativeErrors {
            createInvitationNative.call(
                walletHandle, amountDuffs, fundingAccountIndex,
                inviterIdentityId, inviterUsername, nowUnix, coreSignerHandle,
            )
        }
        // The voucher is already funded: a missing link carries Rust's
        // handback class.
        readingPaidOutput("the invitation link") {
            checkNotNull(uri) { "native createInvitation returned no link" }
        }
    }

    // ── Profile / contactInfo writes (upstream #3841 parity) ──────────

    /**
     * Create ([doCreate] = true) or update the DashPay profile for
     * [identityId], signing with [signerHandle]. [avatarBytes] is the raw
     * image — Rust computes the SHA-256 hash + perceptual fingerprint.
     * Broadcasts a real document state transition (blocking, network).
     * Returns the resulting profile JSON (same shape as [getProfile]).
     * ← Swift `createDashPayProfile` / `updateDashPayProfile`.
     *
     * Cancellation: a write that completed after its caller was cancelled
     * still returns its profile ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     */
    @Suppress("LongParameterList")
    suspend fun createOrUpdateProfile(
        identityId: ByteArray,
        displayName: String?,
        publicMessage: String?,
        avatarUrl: String?,
        avatarBytes: ByteArray? = null,
        doCreate: Boolean,
        signerHandle: Long,
        corePaymentAddress: DashPayPaymentAddressUpdate = DashPayPaymentAddressUpdate.Keep,
        platformPaymentAddress: DashPayPaymentAddressUpdate = DashPayPaymentAddressUpdate.Keep,
        shieldedAddress: DashPayPaymentAddressUpdate = DashPayPaymentAddressUpdate.Keep,
    ): String? = gate.opReturningCompletedResult {
        writeProfile(
            identityId, displayName, publicMessage, avatarUrl, avatarBytes, doCreate, signerHandle,
            corePaymentAddress, platformPaymentAddress, shieldedAddress, null,
        )
    }

    /**
     * [createOrUpdateProfile] with the evidence of its wait beside the profile: the same call,
     * refusing, failing and succeeding exactly as it does. The evidence form of Swift's
     * `createDashPayProfile` / `updateDashPayProfile`.
     *
     * A profile write is one state transition, and its step holds what the wait for it
     * established: [WriteStep.DashPayProfileCreate][org.dashfoundation.dashsdk.batch.WriteStep.DashPayProfileCreate]
     * for a create, [WriteStep.DashPayProfileReplace][org.dashfoundation.dashsdk.batch.WriteStep.DashPayProfileReplace]
     * for an update. A profile write that succeeds always sent and waited, so its steps are never
     * empty.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before writing
     * again. A panic in the native call comes back as
     * [WalletOperation][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.WalletOperation]
     * (maybe sent, not retryable): sync profiles before writing it again.
     */
    @Suppress("LongParameterList")
    suspend fun createOrUpdateProfileWithWaitResult(
        identityId: ByteArray,
        displayName: String?,
        publicMessage: String?,
        avatarUrl: String?,
        avatarBytes: ByteArray? = null,
        doCreate: Boolean,
        signerHandle: Long,
        corePaymentAddress: DashPayPaymentAddressUpdate = DashPayPaymentAddressUpdate.Keep,
        platformPaymentAddress: DashPayPaymentAddressUpdate = DashPayPaymentAddressUpdate.Keep,
        shieldedAddress: DashPayPaymentAddressUpdate = DashPayPaymentAddressUpdate.Keep,
    ): WalletWriteResult<String?> = gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            writeProfile(
                identityId, displayName, publicMessage, avatarUrl, avatarBytes, doCreate, signerHandle,
                corePaymentAddress, platformPaymentAddress, shieldedAddress, out,
            )
        }
    }

    @Suppress("LongParameterList")
    private fun writeProfile(
        identityId: ByteArray,
        displayName: String?,
        publicMessage: String?,
        avatarUrl: String?,
        avatarBytes: ByteArray?,
        doCreate: Boolean,
        signerHandle: Long,
        corePaymentAddress: DashPayPaymentAddressUpdate,
        platformPaymentAddress: DashPayPaymentAddressUpdate,
        shieldedAddress: DashPayPaymentAddressUpdate,
        waitResultOut: Array<String?>?,
    ): String? = mapNativeErrors {
        writes.createOrUpdateProfile(
            walletHandle, identityId, displayName, publicMessage,
            avatarUrl, avatarBytes,
            corePaymentAddress.ffiAction, corePaymentAddress.ffiBytes,
            platformPaymentAddress.ffiAction, platformPaymentAddress.ffiBytes,
            shieldedAddress.ffiAction, shieldedAddress.ffiBytes,
            doCreate, signerHandle, waitResultOut,
        )
    }

    /**
     * Which payment addresses a profile write may set on the network this
     * wallet is connected to, as `platform-wallet` reports it from the
     * network's DashPay contract (protocol version 14 or later has them).
     * Blocks on the network; runs on IO. Removing an address needs no
     * support. ← Swift `ManagedPlatformWallet.dashPayPaymentAddressSupport()`.
     */
    suspend fun paymentAddressSupport(): DashPayPaymentAddressSupport = gate.op {
        val flags = mapNativeErrors { DashpayNative.paymentAddressSupport(walletHandle) }
        checkNotNull(flags) { "native paymentAddressSupport returned no flags" }
        DashPayPaymentAddressSupport.fromFlags(flags)
    }

    /**
     * Set the owner-private contactInfo (alias / note / [displayHidden])
     * for `(identityId, contactId)`. Every returned outcome means local state
     * updated; the encrypted on-chain publish is DIP-15-gated — the returned
     * [ContactInfoPublishOutcome] tells the UI whether the change is
     * cross-device yet ([ContactInfoPublishOutcome.DEFERRED_UNTIL_TWO_CONTACTS]
     * means local-only until a second contact establishes; surface that,
     * matching iOS). A thrown error refused before the document to write was
     * known changes nothing locally: notably
     * [DashSdkError.PlatformWallet.ContactInfoNotFullyReadable], where the
     * contact's saved details hold data this wallet cannot read in full.
     * Nothing is queued: the edit is not saved. ← Swift `setDashPayContactInfo`.
     *
     * Cancellation: a write that completed after its caller was cancelled
     * still returns its outcome ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     */
    @Suppress("LongParameterList")
    suspend fun setContactInfo(
        identityId: ByteArray,
        contactId: ByteArray,
        alias: String?,
        note: String?,
        displayHidden: Boolean,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ContactInfoPublishOutcome = gate.opReturningCompletedResult {
        ContactInfoPublishOutcome.fromRaw(
            writeContactInfo(identityId, contactId, alias, note, displayHidden, signerHandle, coreSignerHandle, null),
        )
    }

    /**
     * [setContactInfo] with the evidence of its wait beside the outcome: the same call, refusing,
     * failing and succeeding exactly as it does. The evidence form of Swift's
     * `setDashPayContactInfo`.
     *
     * With [ContactInfoPublishOutcome.PUBLISHED] its one step holds what the wait for the state
     * transition established:
     * [WriteStep.DashPayContactInfoCreate][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactInfoCreate]
     * where the contact had no document yet,
     * [WriteStep.DashPayContactInfoReplace][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactInfoReplace]
     * where its document was rewritten. The two outcomes that store the edit and publish nothing
     * ([ContactInfoPublishOutcome.DEFERRED_UNTIL_TWO_CONTACTS],
     * [ContactInfoPublishOutcome.SKIPPED_WATCH_ONLY]) have no steps: there nothing was sent, and
     * the outcome says why.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before writing
     * again. A panic in the native call comes back as
     * [TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]
     * (maybe sent, not retryable). Run a DashPay sync and read the contact before deciding to save
     * again, and do not take matching details alone as proof that the document was published: the
     * wallet stores the edit locally before it sends and keeps it when the send fails, and a sync
     * applies only documents it could fetch and decrypt.
     */
    @Suppress("LongParameterList")
    suspend fun setContactInfoWithWaitResult(
        identityId: ByteArray,
        contactId: ByteArray,
        alias: String?,
        note: String?,
        displayHidden: Boolean,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteResult<ContactInfoPublishOutcome> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val raw = writeContactInfo(identityId, contactId, alias, note, displayHidden, signerHandle, coreSignerHandle, out)
        walletWriteResult(out) { ContactInfoPublishOutcome.fromRaw(raw) }
    }

    @Suppress("LongParameterList")
    private fun writeContactInfo(
        identityId: ByteArray,
        contactId: ByteArray,
        alias: String?,
        note: String?,
        displayHidden: Boolean,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Int = mapNativeErrors {
        writes.setContactInfo(
            walletHandle, identityId, contactId, alias, note, displayHidden, signerHandle, coreSignerHandle,
            waitResultOut,
        )
    }

    /**
     * Snapshot the managed identity for [identityId], or 0 when the wallet
     * does not manage it. The native side reports an unmanaged identity as
     * a platform-wallet NotFound error rather than a zero handle, so the
     * "not managed" outcome is translated here — every local-read caller
     * treats it as an absence (null / empty / false), never an exception.
     * An invalid/stale wallet handle is a distinct native error
     * (ErrorInvalidHandle) that is NOT translated, so it propagates instead
     * of masquerading as an unmanaged identity (dashpay/platform#4060).
     */
    private fun managedIdentityHandleOrZero(identityId: ByteArray): Long =
        translateManagedIdentityNotFoundToZero {
            TokensNative.getManagedIdentity(walletHandle, identityId)
        }

    /**
     * Open the managed-identity handle for [identityId], run [block],
     * and destroy the handle before returning (the [contacts] /
     * [acceptIncomingRequest] discipline). Returns null when the
     * identity isn't managed by this wallet.
     */
    private inline fun <T> withManagedIdentity(
        identityId: ByteArray,
        block: (Long) -> T,
    ): T? {
        val handle = managedIdentityHandleOrZero(identityId)
        if (handle == 0L) return null
        return try {
            block(handle)
        } finally {
            TokensNative.managedIdentityDestroy(handle)
        }
    }

    private fun decodeIdBlob(blob: ByteArray?): List<ByteArray> {
        if (blob == null || blob.size < 4) return emptyList()
        val buffer = java.nio.ByteBuffer.wrap(blob) // big-endian by default
        val count = buffer.int
        val out = ArrayList<ByteArray>(count.coerceAtLeast(0))
        repeat(count) {
            if (buffer.remaining() < 32) return out
            val id = ByteArray(32)
            buffer.get(id)
            out.add(id)
        }
        return out
    }

    companion object {
        /**
         * The username the scanned contact [code] names (`dash:?du=<username>&dapk=<key>`),
         * to show and look up before anything is sent. The wallet reads it as its own send
         * from a code does, so what is refused here that refuses too. Signs, sends and looks
         * up nothing, and needs no wallet. Throws for a text that is no contact code, with a
         * message that can be shown.
         */
        fun contactCodeUsername(code: String): String {
            NativeLoader.ensureLoaded()
            return mapNativeErrors { DashpayNative.contactCodeUsername(code) }
        }

        /**
         * Which kind of request the scanned contact [code] holds a key for. It does not
         * say how a request to its owner goes: that is [contactRequestRoute]'s. Where the
         * two differ, the request carries no proof that it came from the code
         * ([ContactRequestRef.hasContactCodeProof]). Refuses what [contactCodeUsername] does.
         */
        fun contactCodeKind(code: String): ContactCodeKind {
            NativeLoader.ensureLoaded()
            return ContactCodeKind.of(mapNativeErrors { DashpayNative.contactCodeKind(code) })
        }

        /**
         * Upper bound, in duffs, on the amount an invitation voucher may
         * lock — the Rust-enforced cap [createInvitation] rejects above.
         * Read it rather than restating it: Rust owns the value, and a
         * client-side copy diverges the moment the constant moves.
         * ← Swift `ManagedPlatformWallet.maxInvitationDuffs`.
         */
        val maxInvitationDuffs: Long
            get() {
                NativeLoader.ensureLoaded()
                return DashpayNative.invitationMaxDuffs()
            }

        /**
         * Fixed floor, in duffs, under every invitation voucher. Not the
         * minimum a new one needs, which depends on the network: ask
         * [invitationMinimumDuffs] for the amount [createInvitation] takes.
         * ← Swift `ManagedPlatformWallet.minInvitationDuffs`.
         */
        val minInvitationDuffs: Long
            get() {
                NativeLoader.ensureLoaded()
                return DashpayNative.invitationMinDuffs()
            }
    }
}

/**
 * Outcome of a contactInfo write — mirror of the Rust
 * `CONTACT_INFO_*` discriminants (Swift `ContactInfoPublishOutcome`).
 * Local state always updated; this describes the on-chain publish.
 */
enum class ContactInfoPublishOutcome(val raw: Int) {
    /** Encrypted contactInfo document broadcast — cross-device. */
    PUBLISHED(0),

    /**
     * DIP-15 gate: fewer than two established contacts, so the encrypted
     * publish is deferred (local-only until a second contact establishes).
     */
    DEFERRED_UNTIL_TWO_CONTACTS(1),

    /** Watch-only wallet — cannot sign the publish; local-only. */
    SKIPPED_WATCH_ONLY(2),
    ;

    companion object {
        /**
         * Unknown discriminants degrade to [DEFERRED_UNTIL_TWO_CONTACTS]
         * (the "local-only, not yet cross-device" reading — the safe
         * assumption for a newer Rust enum case).
         */
        fun fromRaw(raw: Int): ContactInfoPublishOutcome =
            entries.firstOrNull { it.raw == raw } ?: DEFERRED_UNTIL_TWO_CONTACTS
    }
}

/** Which kind of contact request a contact code holds a key for (`CONTACT_CODE_KIND_*`). */
enum class ContactCodeKind(internal val raw: Int) {
    /** One of DashPay's older types. */
    OLDER_REQUEST(1),

    /** One through a key exchange. */
    KEY_EXCHANGE_REQUEST(2),
    ;

    internal companion object {
        fun of(raw: Int): ContactCodeKind =
            checkNotNull(entries.firstOrNull { it.raw == raw }) { "unknown contact code kind $raw" }
    }
}

/**
 * A contact code to show ([Dashpay.showContactCode]).
 *
 * @property code what the QR code holds. It has a key in it, so it is for the screen alone:
 *   never log it. [toString] leaves it out.
 * @property validUntil when it expires, in Unix seconds.
 * @property recorded whether this device can tell the requests that came from it
 *   ([Dashpay.contactRequestsFromCode]). False for [ContactCodeKind.OLDER_REQUEST], which has
 *   no record, and where none could be kept: the code works all the same, and requests from
 *   it are ordinary ones here. Showing a code again tries again.
 */
data class ShownContactCode(
    val code: String,
    val kind: ContactCodeKind,
    val validUntil: Long,
    val recorded: Boolean,
) {
    override fun toString(): String = "ShownContactCode(kind=$kind, validUntil=$validUntil, recorded=$recorded)"

    internal companion object {
        private const val HEADER_SIZE = 6

        /** The code of the bytes [DashpayNative.showContactCode] returns: kind, recorded, expiry (`u32`), text. */
        fun of(blob: ByteArray?): ShownContactCode {
            check(blob != null && blob.size > HEADER_SIZE) { "expected a contact code, got ${blob?.size} bytes" }
            val header = java.nio.ByteBuffer.wrap(blob) // big-endian by default
            val kind = ContactCodeKind.of(header.get().toInt())
            val recorded = header.get() != 0.toByte()
            val validUntil = Integer.toUnsignedLong(header.int)
            return ShownContactCode(blob.decodeToString(HEADER_SIZE), kind, validUntil, recorded)
        }
    }
}

/** Owned native `ContactRequest` handle from [Dashpay.sendContactRequest]. */
class ContactRequestRef internal constructor(handle: Long) : AutoCloseable {
    private val handleRef = AtomicLong(handle)
    private val cleanable = NativeCleaner.register(this, HandleCleanup(handleRef))

    internal val value: Long
        get() = handleRef.get().also { check(it != 0L) { "ContactRequestRef has been closed" } }

    /**
     * Whether the request carries the proof of a contact code of its own kind that was
     * valid when it was sent. Of a request that a send from a scanned code returned, false
     * means that the code holds a key for the other kind ([Dashpay.contactCodeKind]), that
     * it had expired, or that the request had been sent before without one.
     */
    fun hasContactCodeProof(): Boolean = try {
        mapNativeErrors { TokensNative.contactRequestHasContactCodeProof(value) }
    } finally {
        // Only the number crosses: without this the cleaner could free the handle during the call.
        java.lang.ref.Reference.reachabilityFence(this)
    }

    /** Idempotent: destroys the handle exactly once, on [close] or the GC backstop. */
    override fun close() {
        cleanable.clean()
    }

    /** Runs on [NativeCleaner] or [close]; destroys the handle exactly once. */
    private class HandleCleanup(private val handleRef: AtomicLong) : Runnable {
        override fun run() {
            val h = handleRef.getAndSet(0)
            if (h != 0L) TokensNative.contactRequestDestroy(h)
        }
    }
}

/** Owned native `EstablishedContact` handle from [Dashpay.acceptContactRequest]. */
class EstablishedContactRef internal constructor(handle: Long) : AutoCloseable {
    private val handleRef = AtomicLong(handle)
    private val cleanable = NativeCleaner.register(this, HandleCleanup(handleRef))

    internal val value: Long
        get() = handleRef.get().also { check(it != 0L) { "EstablishedContactRef has been closed" } }

    /** Idempotent: destroys the handle exactly once, on [close] or the GC backstop. */
    override fun close() {
        cleanable.clean()
    }

    /** Runs on [NativeCleaner] or [close]; destroys the handle exactly once. */
    private class HandleCleanup(private val handleRef: AtomicLong) : Runnable {
        override fun run() {
            val h = handleRef.getAndSet(0)
            if (h != 0L) TokensNative.establishedContactDestroy(h)
        }
    }
}

/**
 * The JNI call behind [Dashpay.sendPayment] ([TokensNative.sendDashPayPayment]),
 * replaceable in tests, which never load the native library.
 */
internal fun interface DashPayPaymentNativeCall {
    fun call(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toContactIdentityId: ByteArray,
        amountDuffs: Long,
        memo: String?,
        coreSignerHandle: Long,
    ): ByteArray?
}

/** The JNI call behind [Dashpay.createInvitation] ([DashpayNative.createInvitation]), replaceable in tests. */
internal fun interface CreateInvitationNativeCall {
    fun call(
        walletHandle: Long,
        amountDuffs: Long,
        fundingAccountIndex: Int,
        inviterIdentityId: ByteArray?,
        inviterUsername: String?,
        nowUnix: Long,
        coreSignerHandle: Long,
    ): String?
}

// ── Free functions (unit-testable, no `this`) ─────────────────────────

/**
 * Run [getHandle] (a `TokensNative.getManagedIdentity` call), translating
 * the platform-wallet NotFound error the native layer raises for an
 * identity the wallet does not manage into a zero handle — the same "not
 * managed" signal the callers already handle by returning null / empty.
 *
 * The FFI's blanket `Option → result` conversion reports the miss as
 * `PlatformWalletFFIResultCode::NotFound` (98, offset into the
 * `DashSDKException` code by [DashSdkError.PLATFORM_WALLET_CODE_OFFSET]),
 * so without this every local read over an unmanaged identity — e.g.
 * [Dashpay.syncState] on a contact's identity — would throw
 * a typed `DashSdkError.PlatformWallet.NotFound("…ManagedIdentity not
 * found")` instead of returning null. Any other error is rethrown
 * untouched.
 */
internal inline fun translateManagedIdentityNotFoundToZero(getHandle: () -> Long): Long =
    try {
        getHandle()
    } catch (e: DashSDKException) {
        val notFound = DashSdkError.PLATFORM_WALLET_CODE_OFFSET +
            DashSdkError.PLATFORM_WALLET_NOT_FOUND_CODE
        if (e.code == notFound) 0L else throw e
    }

/**
 * What an invitation holds and whether it was claimed, from
 * [Dashpay.invitationClaimStatusForThisWallet]. Mirror of Swift
 * `ManagedPlatformWallet.InvitationClaimStatus`.
 */
data class InvitationClaimStatus(
    /** The identity a claim would create, 32 bytes in lower hex. */
    val prospectiveIdentityIdHex: String,
    /** What the voucher holds, in duffs. */
    val amountDuffs: Long,
    /** The claim would submit an InstantSend proof. */
    val isInstant: Boolean,
    /** The funding transaction is chain-locked. */
    val isChainLocked: Boolean,
    /**
     * An identity already exists at [prospectiveIdentityIdHex]. False does
     * not prove the voucher is unspent: a top-up reclaim consumes it without
     * creating that identity.
     */
    val alreadyClaimed: Boolean,
    /**
     * Whether this wallet made the claim: true only when it records the
     * identity, false when nobody claimed, null when it is not known.
     */
    val claimedByThisWallet: Boolean?,
) {
    companion object {
        /** Decodes `DashpayNative.invitationClaimStatusForThisWallet`; throws on any other shape. */
        internal fun fromJson(json: String): InvitationClaimStatus {
            val obj = org.json.JSONObject(json)
            return InvitationClaimStatus(
                prospectiveIdentityIdHex = obj.getString("prospectiveIdentityId"),
                amountDuffs = obj.getLong("amountDuffs"),
                isInstant = obj.getBoolean("isInstant"),
                isChainLocked = obj.getBoolean("isChainLocked"),
                alreadyClaimed = obj.getBoolean("alreadyClaimed"),
                claimedByThisWallet = if (obj.isNull("claimedByThisWallet")) {
                    null
                } else {
                    obj.getBoolean("claimedByThisWallet")
                },
            )
        }
    }
}

/**
 * Whether an invitation's voucher looks large enough to claim now, from
 * [Dashpay.invitationAmountCheck]. Mirror of Swift
 * `ManagedPlatformWallet.InvitationAmountCheck`.
 */
data class InvitationAmountCheck(
    /** Rust's estimate, in duffs, of what a claim takes from the voucher. */
    val estimatedDuffs: Long,
    /**
     * The voucher is below the estimate. The estimate errs high, so the claim
     * may still succeed: warn, never refuse it or drop the link.
     */
    val mayBeTooSmall: Boolean,
) {
    companion object {
        /** Decodes `DashpayNative.invitationAmountCheck`; throws on any other shape. */
        internal fun fromJson(json: String): InvitationAmountCheck {
            val obj = org.json.JSONObject(json)
            return InvitationAmountCheck(
                estimatedDuffs = obj.getLong("estimatedDuffs"),
                mayBeTooSmall = obj.getBoolean("mayBeTooSmall"),
            )
        }
    }
}

/**
 * Read-only preview of a `dashpay://invite` link, decoded off-chain by
 * [Dashpay.parseInvitation] — mirror of Swift
 * `ManagedPlatformWallet.InvitationPreview`.
 *
 * The legacy link carries neither the amount nor an expiry, so
 * [amountDuffs] and [expiryUnix] are always 0 (the claim UI shows "—"; the
 * amount resolves when the claim refetches the funding tx). Gate contact
 * features on a non-null [inviterUsername], not on [hasInviter]: a
 * metadata-only link (display-name/avatar without a `du` username) sets
 * the flag while the username stays null.
 */
data class InvitationPreview(
    /** The link decoded structurally; when false every other field is unset. */
    val structurallyValid: Boolean,
    /** The link carried an `islock` (InstantSend); false ⇒ ChainLock invite. */
    val isInstant: Boolean,
    /** The link carried inviter metadata (username, display name, or avatar). */
    val hasInviter: Boolean,
    /** Inviter DPNS username, or null (metadata-only or pure funding link). */
    val inviterUsername: String?,
    /** Always 0 — not on the wire; resolved at claim time. */
    val amountDuffs: Long = 0,
    /** Always 0 — the legacy link carries no expiry field. */
    val expiryUnix: Int = 0,
) {
    companion object {
        /** An all-unset preview — the malformed-link shape. */
        val INVALID = InvitationPreview(
            structurallyValid = false,
            isInstant = false,
            hasInviter = false,
            inviterUsername = null,
        )

        /** Parse the compact JSON emitted by `DashpayNative.parseInvitation`. */
        internal fun fromJson(json: String?): InvitationPreview {
            if (json.isNullOrEmpty()) return INVALID
            return try {
                val obj = org.json.JSONObject(json)
                InvitationPreview(
                    structurallyValid = obj.optBoolean("structurallyValid", false),
                    isInstant = obj.optBoolean("isInstant", false),
                    hasInviter = obj.optBoolean("hasInviter", false),
                    inviterUsername = if (obj.isNull("inviterUsername")) {
                        null
                    } else {
                        obj.optString("inviterUsername").takeIf { it.isNotEmpty() }
                    },
                    amountDuffs = obj.optLong("amountDuffs", 0),
                    expiryUnix = obj.optInt("expiryUnix", 0),
                )
            } catch (_: org.json.JSONException) {
                INVALID
            }
        }
    }
}
