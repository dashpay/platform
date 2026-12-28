package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.owningPaidHandle
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.KeyExchangesNative
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.security.WalletStorageWrappingKeys
import org.dashfoundation.dashsdk.security.withKeyExchangeSecretStore
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.EstablishedContactRef

// Sending and accepting DashPay contact requests through a key exchange (protocol version 16).
// They live on the manager because the payment needs its shielded coordinator, its mnemonic
// resolver and the store that keeps the exchanges' wrapping key.
//
// Whether a request goes this way (`Dashpay.contactRequestRoute`), which keys sign and seal it,
// whether one was sent before, the fee and the outcome are Rust's (`rs-platform-wallet`). These
// wrappers only marshal, and keep nothing.

/**
 * Which contact request [sendKeyExchangeContactRequest] is asked for: the user's to say, because
 * a wallet that was stopped after a payment does not know whether an earlier request landed.
 *
 * @property ffiValue the `KEY_EXCHANGE_REQUEST_INTENT_*` number.
 */
enum class KeyExchangeRequestIntent(internal val ffiValue: Int) {
    /**
     * The first request to the contact through a key exchange. One already sent that way is the
     * answer, and nothing is paid. So is one of an older type that the wallet finds while this call
     * waits. One of an older type that it knew before is replaced, and that is paid for.
     */
    FIRST(0),

    /**
     * Another request, after the latest one the user was told of, which gives the contact new
     * addresses. One that was sent and that no call has returned yet (the app was ended, no node
     * answered, another device sent it) is the answer, once, and nothing is paid
     * ([KeyExchangeRequestOutcome.ALREADY_SENT]). The call after that pays, so never repeat one
     * without asking the user.
     * Refused while another send or accept for the contact runs, with
     * [DashSdkError.PlatformWallet.PrivateContactRequestPending] as not sent.
     */
    ROTATION(1),
}

/** What [sendKeyExchangeContactRequest] came to. */
enum class KeyExchangeRequestOutcome(internal val ffiValue: Int) {
    /** This call paid for the request, and the wallet read it back. */
    SENT(0),

    /**
     * This request was sent before, by this wallet or another device with its phrase. Nothing was
     * paid. Either intent can end so, and the request can be of an older type.
     */
    ALREADY_SENT(1),
    ;

    internal companion object {
        /** The outcome of a `KEY_EXCHANGE_REQUEST_OUTCOME_*` number. */
        fun of(raw: Long): KeyExchangeRequestOutcome =
            checkNotNull(entries.firstOrNull { it.ffiValue.toLong() == raw }) {
                "unknown contact request outcome $raw"
            }
    }
}

/** The request the contact now has, and whether this call paid for it. Close it when done. */
class KeyExchangeContactRequestResult internal constructor(
    val request: ContactRequestRef,
    val outcome: KeyExchangeRequestOutcome,
) : AutoCloseable {
    override fun close() = request.close()

    internal companion object {
        /**
         * The result of the two longs `KeyExchangesNative.sendContactRequest` returns: the request's
         * handle, then the outcome's number. The request may be paid for by now, so longs Kotlin
         * cannot read carry Rust's handback class, and the handle is released. Inline, as
         * [owningPaidHandle] is: nothing is allocated between the paid call and the guard. Tests
         * replace [destroy], [failure] and [own], as they never load the native library.
         */
        inline fun of(
            sent: LongArray?,
            destroy: (Long) -> Unit = TokensNative::contactRequestDestroy,
            failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
            own: (Long) -> ContactRequestRef = ::ContactRequestRef,
        ): KeyExchangeContactRequestResult {
            val handle = readingPaidOutput("the sent contact request", failure) {
                checkNotNull(sent) { "the native call returned nothing" }[0]
            }
            return owningPaidHandle("the sent contact request", handle, destroy, failure) {
                val outcome = KeyExchangeRequestOutcome.of(checkNotNull(sent)[1])
                KeyExchangeContactRequestResult(own(it), outcome)
            }
        }
    }
}

/** Refuses a call on a library that does not have it, before anything is called. */
private fun requireShieldedBuild() {
    if (!Sdk.hasShielded()) {
        throw DashSdkError.InvalidState(
            "This build has no shielded support: a contact request through a key exchange cannot be paid for",
        )
    }
}

/** Which kind of contact request the latest one from one identity to another is (`LATEST_CONTACT_REQUEST_*`). */
enum class LatestContactRequest(internal val raw: Long) {
    /** The wallet tracks none. */
    NONE(1),

    /** One of DashPay's older types, public or private. */
    OLDER_TYPE(2),

    /** One through a key exchange. */
    KEY_EXCHANGE(3),
}

/**
 * Whether an identity can send a contact another request through a key exchange, as the wallet judges
 * it ([KeyExchangeRequestIntent.ROTATION], `KEY_EXCHANGE_ROTATION_*`). Offer one only for [POSSIBLE].
 * The keys of the two identities and the funds are not looked at, and the send may still refuse.
 */
enum class KeyExchangeRotation(internal val raw: Long) {
    POSSIBLE(1),

    /** The identity sent the contact no request through a key exchange that one could follow. */
    NOTHING_TO_FOLLOW(2),

    /** A request to the contact, of any type, is being sent or may still land. */
    EARLIER_UNSETTLED(3),

    /** No further request can be sent to the contact ([DashSdkError.PlatformWallet.KeyExchangeRequestsUsedUp]). */
    REFERENCES_USED_UP(4),

    /**
     * The wallet has not read everything that says so: read the requests
     * ([PlatformWalletManager.syncKeyExchangeContactRequests]) and ask again. It says nothing of an
     * earlier request.
     */
    NOT_READ_YET(5),
}

/** How the latest contact requests between an identity and a contact went ([latestContactRequests]). */
data class LatestContactRequests(
    /** The identity's to the contact. */
    val sent: LatestContactRequest,
    /** The contact's to the identity. One through a key exchange gives no Core address to pay its sender at. */
    val received: LatestContactRequest,
    val rotation: KeyExchangeRotation,
) {
    internal companion object {
        /**
         * The answer of the numbers `KeyExchangesNative.latestContactRequests` returns. One that is
         * not known is an error: a host must never take it for a rotation that is possible.
         */
        fun of(numbers: LongArray?): LatestContactRequests {
            check(numbers?.size == 3) { "expected 3 numbers of the latest contact requests, got ${numbers?.size}" }
            val (sent, received, rotation) = checkNotNull(numbers)
            fun request(raw: Long) =
                checkNotNull(LatestContactRequest.entries.firstOrNull { it.raw == raw }) { "unknown contact request kind $raw" }
            return LatestContactRequests(
                request(sent),
                request(received),
                checkNotNull(KeyExchangeRotation.entries.firstOrNull { it.raw == rotation }) {
                    "unknown key exchange rotation $rotation"
                },
            )
        }
    }
}

/**
 * How the latest contact requests between [identityId], one of [walletId]'s identities, and
 * [contactId] went, and whether another one can follow, as far as the wallet has read: run
 * [PlatformWalletManager.syncKeyExchangeContactRequests] first, and ask again after each read and each
 * send. It asks neither the network nor a signer. It needs the shielded store configured
 * ([PlatformWalletManager.configureShielded]) and waits while that store is written. An identity the
 * wallet does not manage is an error.
 */
suspend fun PlatformWalletManager.latestContactRequests(
    walletId: ByteArray,
    identityId: ByteArray,
    contactId: ByteArray,
): LatestContactRequests = teardownGate.op {
    requireShieldedBuild()
    requireId("walletId", walletId)
    requireId("identityId", identityId)
    requireId("contactId", contactId)
    LatestContactRequests.of(
        mapNativeErrors { KeyExchangesNative.latestContactRequests(managerHandle, walletId, identityId, contactId) },
    )
}

private fun requireId(name: String, id: ByteArray) =
    require(id.size == 32) { "$name must be exactly 32 bytes, got ${id.size}" }

/**
 * Refuses a [text] that cannot be handed to Rust as a C string. The native call refuses it too, but
 * by then the caller was told that the call that pays has started.
 */
internal fun requireNativeText(name: String, text: String?) =
    require(text == null || ('\u0000' !in text && Charsets.UTF_8.newEncoder().canEncode(text))) {
        "$name must be valid text without a NUL character"
    }

/**
 * Runs [pay], the one native call of a send or an accept that can pay, with a secret store made for
 * it, and tells [onPaying] right before it. Everything that can fail before that belongs in front of
 * this, or in making the store. From [pay] on its end is what the caller gets:
 * - a failure of the wallet keeps the class Rust gave it;
 * - one that is no answer of the wallet (a Rust panic at the native boundary is a plain
 *   RuntimeException, and an Error can come from anywhere) carries Rust's handback class for [what],
 *   as the request may be paid for ([readingPaidOutput]);
 * - a store that cannot be destroyed changes neither.
 *
 * Tests replace [create], [destroy] and [failure], as they never load the native library.
 */
internal inline fun <T> payingOverSecretStore(
    what: String,
    storage: WalletStorage,
    onPaying: () -> Unit,
    create: (WalletStorageWrappingKeys) -> Long = KeyExchangesNative::createSecretStore,
    destroy: (Long) -> Unit = KeyExchangesNative::destroySecretStore,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
    pay: (secretStoreHandle: Long) -> T,
): T = mapNativeErrors {
    withKeyExchangeSecretStore(storage, create, destroy) { secretStoreHandle ->
        onPaying()
        readingPaidOutput(what, failure) { mapNativeErrors { pay(secretStoreHandle) } }
    }
}

/**
 * Send a DashPay contact request through a key exchange (protocol version 16) from
 * [senderIdentityId], one of [walletId]'s identities, to [recipientIdentityId], paying for it from
 * [account]'s shielded notes, so nothing on chain names either identity. One payment writes the
 * request, and the key exchange it is written under where the two have none. [accountLabel] is the
 * sender's name for the account. No identity signer is needed: this manager's resolver supplies the
 * spend authority and the sender's keys. Blocks for the Halo 2 proof, so warm the prover first
 * ([org.dashfoundation.dashsdk.funding.ShieldedProver.warmUp]).
 *
 * The order for a host: [PlatformWalletManager.syncKeyExchangeContactRequests], then
 * [Dashpay.contactRequestRoute], and this only where that says
 * [Dashpay.ContactRequestRoute.KEY_EXCHANGE].
 *
 * Read [DashSdkError.delivery] of an error before its type:
 * - [PaymentDelivery.NOT_SENT]: nothing was paid. [DashSdkError.isRetryable] says whether the same
 *   call may be run again.
 *   [DashSdkError.PlatformWallet.PrivateContactRequestPending] and
 *   [DashSdkError.PlatformWallet.KeyExchangePending] mean that an earlier payment to this contact is
 *   still settling, or that another send or accept for it still runs, and [DashSdkError.PlatformWallet.KeyExchangeRequestsUsedUp] that no further
 *   request can be sent to it.
 * - [PaymentDelivery.MAYBE_SENT], or no class once [onPaying] was called: do not send again.
 *   [DashSdkError.PlatformWallet.PrivateContactRequestPending] means here that the request is paid
 *   for and not read back yet, which the next [PlatformWalletManager.syncKeyExchangeContactRequests]
 *   does. [Dashpay.keyExchangeRequestsPending] says when it is settled.
 *
 * [onPaying] is called once, right before the call that can pay, on the thread that makes it; it must
 * not throw. An error raised before it (an argument this refuses, a closed manager, a cancellation, a
 * build without shielded support, which is [DashSdkError.InvalidState]) sent nothing and has no
 * class. From then on the request may be paid for: an error carries the class of the wallet, or
 * Rust's for an answer that cannot be read (maybe sent), and one with no class counts as maybe sent.
 *
 * The native call cannot observe cancellation, so a send can finish after the caller was
 * cancelled: its result is then returned rather than dropped.
 *
 * @return the request the contact has, and whether this call paid; close it (or `use {}`) when done.
 */
suspend fun PlatformWalletManager.sendKeyExchangeContactRequest(
    walletId: ByteArray,
    senderIdentityId: ByteArray,
    recipientIdentityId: ByteArray,
    intent: KeyExchangeRequestIntent,
    accountLabel: String? = null,
    account: Int = 0,
    onPaying: () -> Unit = {},
): KeyExchangeContactRequestResult = teardownGate.opReturningCompletedResult {
    requireShieldedBuild()
    require(account >= 0) { "account must be non-negative, got $account" }
    requireId("walletId", walletId)
    requireId("senderIdentityId", senderIdentityId)
    requireId("recipientIdentityId", recipientIdentityId)
    requireNativeText("accountLabel", accountLabel)
    val resolverHandle = mnemonicResolverHandle
    val sent = payingOverSecretStore("the sent contact request", walletStorage, onPaying) { secretStoreHandle ->
        KeyExchangesNative.sendContactRequest(
            managerHandle,
            walletId,
            resolverHandle,
            secretStoreHandle,
            account,
            senderIdentityId,
            recipientIdentityId,
            intent.ffiValue,
            accountLabel,
        )
    }
    KeyExchangeContactRequestResult.of(sent)
}

/**
 * Send a first contact request through a key exchange to [recipientIdentityId], the owner of the
 * scanned contact [code] that the user was asked about. It is [sendKeyExchangeContactRequest] with
 * [KeyExchangeRequestIntent.FIRST], in its order, errors, [onPaying] and result, and carries a proof
 * that it came from the code where the code holds a key for this kind and has not expired:
 * [ContactRequestRef.hasContactCodeProof] of the result tells.
 *
 * Rust looks the code's username up again. Where it belongs to another identity by now, nothing is
 * sent ([DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch]): ask the user about the new owner.
 *
 * Only where [Dashpay.contactRequestRoute] says [Dashpay.ContactRequestRoute.KEY_EXCHANGE]. A request
 * that has to go the older way is refused as not sent, and [Dashpay.sendContactRequestFromQr] sends it.
 */
suspend fun PlatformWalletManager.sendKeyExchangeContactRequestFromCode(
    walletId: ByteArray,
    senderIdentityId: ByteArray,
    recipientIdentityId: ByteArray,
    code: String,
    account: Int = 0,
    onPaying: () -> Unit = {},
): KeyExchangeContactRequestResult = teardownGate.opReturningCompletedResult {
    requireShieldedBuild()
    require(account >= 0) { "account must be non-negative, got $account" }
    requireId("walletId", walletId)
    requireId("senderIdentityId", senderIdentityId)
    requireId("recipientIdentityId", recipientIdentityId)
    requireNativeText("code", code)
    val resolverHandle = mnemonicResolverHandle
    val sent = payingOverSecretStore("the sent contact request", walletStorage, onPaying) { secretStoreHandle ->
        KeyExchangesNative.sendContactRequestFromCode(
            managerHandle,
            walletId,
            resolverHandle,
            secretStoreHandle,
            account,
            senderIdentityId,
            recipientIdentityId,
            code,
        )
    }
    KeyExchangeContactRequestResult.of(sent)
}

/**
 * Accept the incoming contact [request], of any type, with a request through a key exchange to its
 * sender, paid from [account]'s shielded notes on [walletId]. A request the wallet already sent to
 * that identity is adopted as the reply, and nothing is paid. The wallet does not say which of the
 * two it was, so do not tell the user that a fee was paid.
 *
 * The order, the errors, [onPaying], the prover and a build without shielded support are as for
 * [sendKeyExchangeContactRequest]. Where that says not to send again, do not accept again.
 *
 * @return the established contact; close it (or `use {}`) when done.
 */
suspend fun PlatformWalletManager.acceptContactRequestThroughKeyExchange(
    walletId: ByteArray,
    request: ContactRequestRef,
    account: Int = 0,
    onPaying: () -> Unit = {},
): EstablishedContactRef = teardownGate.opReturningCompletedResult {
    requireShieldedBuild()
    require(account >= 0) { "account must be non-negative, got $account" }
    requireId("walletId", walletId)
    val resolverHandle = mnemonicResolverHandle
    val requestHandle = request.value
    val established = payingOverSecretStore("the established contact", walletStorage, onPaying) { secretStoreHandle ->
        KeyExchangesNative.acceptContactRequest(
            managerHandle,
            walletId,
            resolverHandle,
            secretStoreHandle,
            account,
            requestHandle,
        )
    }
    // The reply may be paid for by now: an owner Kotlin cannot build releases the handle and
    // carries Rust's handback class.
    owningPaidHandle(
        "the established contact",
        established,
        TokensNative::establishedContactDestroy,
        own = ::EstablishedContactRef,
    )
}
