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
    /** The first request to the contact. One already sent is the answer, and nothing is paid. */
    FIRST(0),

    /**
     * Another request, after one already sent, which gives the contact a new shielded address.
     * Every call pays, a repeated one included: only on the user's explicit wish. The exception is
     * an earlier one that the wallet had not read when the call was made and finds during it: that
     * is the answer then ([KeyExchangeRequestOutcome.ALREADY_SENT]), and nothing is paid.
     * Refused while another send or accept for the contact runs, with
     * [DashSdkError.PlatformWallet.PrivateContactRequestPending] as not sent.
     */
    ROTATION(1),
}

/** What [sendKeyExchangeContactRequest] came to. */
enum class KeyExchangeRequestOutcome(internal val ffiValue: Int) {
    /** This call paid for the request, and the wallet read it back. */
    SENT(0),

    /** The wallet had sent this request before. Nothing was paid. */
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

/** Refuses a payment on a library whose send and accept do not exist, before anything is called. */
private fun requireShieldedBuild() {
    if (!Sdk.hasShielded()) {
        throw DashSdkError.InvalidState(
            "This build has no shielded support: a contact request through a key exchange cannot be paid for",
        )
    }
}

private fun requireId(name: String, id: ByteArray) =
    require(id.size == 32) { "$name must be exactly 32 bytes, got ${id.size}" }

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
 * - [PaymentDelivery.MAYBE_SENT], or no class: do not send again.
 *   [DashSdkError.PlatformWallet.PrivateContactRequestPending] means here that the request is paid
 *   for and not read back yet, which the next [PlatformWalletManager.syncKeyExchangeContactRequests]
 *   does. [Dashpay.keyExchangeRequestsPending] says when it is settled.
 *
 * On a build without shielded support it throws [DashSdkError.InvalidState] before anything is
 * called. The native call cannot observe cancellation, so a send can finish after the caller was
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
): KeyExchangeContactRequestResult = teardownGate.opReturningCompletedResult {
    requireShieldedBuild()
    require(account >= 0) { "account must be non-negative, got $account" }
    requireId("walletId", walletId)
    requireId("senderIdentityId", senderIdentityId)
    requireId("recipientIdentityId", recipientIdentityId)
    val sent = mapNativeErrors {
        withKeyExchangeSecretStore(walletStorage) { secretStoreHandle ->
            KeyExchangesNative.sendContactRequest(
                managerHandle,
                walletId,
                mnemonicResolverHandle,
                secretStoreHandle,
                account,
                senderIdentityId,
                recipientIdentityId,
                intent.ffiValue,
                accountLabel,
            )
        }
    }
    KeyExchangeContactRequestResult.of(sent)
}

/**
 * Accept the incoming contact [request], of any type, with a request through a key exchange to its
 * sender, paid from [account]'s shielded notes on [walletId]. A request the wallet already sent to
 * that identity is adopted as the reply, and nothing is paid. The wallet does not say which of the
 * two it was, so do not tell the user that a fee was paid.
 *
 * The order, the errors, the prover and a build without shielded support are as for
 * [sendKeyExchangeContactRequest]. Where that says not to send again, do not accept again.
 *
 * @return the established contact; close it (or `use {}`) when done.
 */
suspend fun PlatformWalletManager.acceptContactRequestThroughKeyExchange(
    walletId: ByteArray,
    request: ContactRequestRef,
    account: Int = 0,
): EstablishedContactRef = teardownGate.opReturningCompletedResult {
    requireShieldedBuild()
    require(account >= 0) { "account must be non-negative, got $account" }
    requireId("walletId", walletId)
    val established = mapNativeErrors {
        withKeyExchangeSecretStore(walletStorage) { secretStoreHandle ->
            KeyExchangesNative.acceptContactRequest(
                managerHandle,
                walletId,
                mnemonicResolverHandle,
                secretStoreHandle,
                account,
                request.value,
            )
        }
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
