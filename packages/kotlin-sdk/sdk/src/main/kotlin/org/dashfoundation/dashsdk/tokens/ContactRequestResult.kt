package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.owningPaidHandle
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.TokensNative

/**
 * Which contact request of DashPay's older types, public or private, is wanted: the user's to say.
 * ← Swift `ContactRequestIntent`.
 *
 * @property ffiValue the `CONTACT_REQUEST_INTENT_*` number.
 */
enum class ContactRequestIntent(internal val ffiValue: Int) {
    /**
     * The first request to the contact. One already sent, of any type and from any device with this
     * wallet's phrase, is the answer, and nothing is published or paid.
     */
    FIRST(0),

    /**
     * Another request, after the one the wallet knows of: the repair for a contact whose payments do
     * not arrive. It is published or paid again, so send it only on the user's explicit wish. It
     * carries the same Core key as the one before it; only the shielded address in it is new. One
     * sent meanwhile, by another device or by a call whose answer was lost, is the answer, and
     * nothing is published or paid.
     */
    AGAIN(1),
}

/**
 * Whether a contact request of DashPay's older types, a reply included, gives the contact a shielded
 * address of the sender's to pay them at: the user's to say, for each request. It is about this
 * request alone. The contact's wallet drops an address that an earlier request gave once it reads
 * this one, but whoever kept that address can still pay it, as anybody can pay one that the sender's
 * profile publishes. A request through a key exchange always gives one.
 * ← Swift `ShieldedAddressChoice`.
 *
 * @property leavesOut the C interface's `leave_out_shielded_address`.
 */
enum class ShieldedAddressChoice(internal val leavesOut: Boolean) {
    /** Give one where the wallet can ([MissingShieldedAddress] says why it could not). */
    GIVE(false),

    /** The user does not want to be paid at one by this contact: leave it out. */
    LEAVE_OUT(true),
}

/** What a send of one of DashPay's older contact requests came to. ← Swift `ContactRequestOutcome`. */
enum class ContactRequestOutcome(internal val ffiValue: Int) {
    /** This call sent the request. */
    SENT(0),

    /**
     * This request was sent before, and can be of another type than the one asked for. Nothing was
     * published or paid. Either intent can end so.
     */
    ALREADY_SENT(1),
    ;

    internal companion object {
        /** The outcome of a `CONTACT_REQUEST_OUTCOME_*` number. */
        fun of(raw: Long): ContactRequestOutcome =
            checkNotNull(entries.firstOrNull { it.ffiValue.toLong() == raw }) {
                "unknown contact request outcome $raw"
            }
    }
}

/**
 * Why a contact request of DashPay's older types, a reply included, went out without the sender's
 * shielded address, so that the contact has none of theirs to pay them at privately. The request was
 * sent all the same. One through a key exchange is never sent without the address.
 * ← Swift `MissingShieldedAddress`.
 *
 * @property isExpected whether there is nothing to tell the user, as that is so for every request
 *   this wallet sends, on this network and with this library, or is what they asked for. Rust
 *   decides.
 */
data class MissingShieldedAddress(val reason: Reason, val isExpected: Boolean) {
    /** @property ffiValue the `MISSING_SHIELDED_ADDRESS_*` number. */
    enum class Reason(internal val ffiValue: Int) {
        /** The network's contact requests do not carry one yet. */
        NETWORK_DOES_NOT_CARRY_IT(1),

        /** The native library was built without shielded support. */
        BUILT_WITHOUT_SHIELDED(2),

        /**
         * The wallet's shielded side was not set up when the request was sent. Another request sent
         * once it is can carry the address.
         */
        SHIELDED_NOT_SET_UP(3),

        /**
         * The wallet could not prove that the identity is its own. Finding the identity again helps
         * where the wallet holds it at a wrong index, and then another request carries the address.
         */
        IDENTITY_NOT_PROVED(4),

        /**
         * The identity moved to another index in the wallet while the address was derived. Another request carries it.
         */
        IDENTITY_CHANGED(5),

        /** The identity's index is past the ones that have a shielded account. */
        NO_SHIELDED_ACCOUNT(6),

        /** The user did not want the contact to get one ([ShieldedAddressChoice.LEAVE_OUT]). */
        NOT_WANTED(7),
    }

    internal companion object {
        /** `MISSING_SHIELDED_ADDRESS_NONE`: there is nothing to say. */
        private const val NONE = 0L

        /** The reason of a `MISSING_SHIELDED_ADDRESS_*` number, and 1 where it is expected. */
        fun of(reason: Long, isExpected: Long): MissingShieldedAddress? {
            if (reason == NONE) return null
            val known = checkNotNull(Reason.entries.firstOrNull { it.ffiValue.toLong() == reason }) {
                "unknown reason $reason for a missing shielded address"
            }
            return MissingShieldedAddress(known, isExpected != 0L)
        }
    }
}

/**
 * The request the contact now has, and whether this call sent it. Close it when done.
 *
 * @property missingShieldedAddress why the request this call sent carries no shielded address of the
 *   sender: null where it carries one, and where the call sent none.
 */
class ContactRequestResult internal constructor(
    val request: ContactRequestRef,
    val outcome: ContactRequestOutcome,
    val missingShieldedAddress: MissingShieldedAddress?,
) : AutoCloseable {
    override fun close() = request.close()

    internal companion object {
        /**
         * The result of the four longs a send returns: the request's handle, the outcome's number,
         * then the two of [MissingShieldedAddress.of]. The request may have gone out by now, so longs
         * Kotlin cannot read carry Rust's handback class, and the handle is released. Tests replace
         * [destroy], [failure] and [own], as they never load the native library.
         */
        inline fun of(
            sent: LongArray?,
            destroy: (Long) -> Unit = TokensNative::contactRequestDestroy,
            failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
            own: (Long) -> ContactRequestRef = ::ContactRequestRef,
        ): ContactRequestResult {
            val handle = readingPaidOutput("the sent contact request", failure) {
                checkNotNull(sent) { "the native call returned nothing" }[0]
            }
            return owningPaidHandle("the sent contact request", handle, destroy, failure) {
                val outcome = ContactRequestOutcome.of(checkNotNull(sent)[1])
                val missing = MissingShieldedAddress.of(reason = sent[2], isExpected = sent[3])
                ContactRequestResult(own(it), outcome, missing)
            }
        }
    }
}

/**
 * What an accept with a reply of DashPay's older types came to. Close it when done.
 * ← Swift `AcceptedContactRequest`.
 *
 * @property contact the contact, with whom requests now went both ways.
 * @property missingShieldedAddress why the reply this call sent carries no shielded address of the
 *   accepting identity: null where it carries one, and where the call sent no reply but found the one
 *   sent before.
 */
class AcceptedContactRequest internal constructor(
    val contact: EstablishedContactRef,
    val missingShieldedAddress: MissingShieldedAddress?,
) : AutoCloseable {
    override fun close() = contact.close()

    internal companion object {
        /**
         * The result of the three longs an accept returns: the contact's handle, then the two of
         * [MissingShieldedAddress.of]. The reply may have gone out by now, so what Kotlin cannot read
         * ends as in [ContactRequestResult.of].
         */
        inline fun of(
            accepted: LongArray?,
            destroy: (Long) -> Unit = TokensNative::establishedContactDestroy,
            failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
            own: (Long) -> EstablishedContactRef = ::EstablishedContactRef,
        ): AcceptedContactRequest {
            val handle = readingPaidOutput("the established contact", failure) {
                checkNotNull(accepted) { "the native call returned nothing" }[0]
            }
            return owningPaidHandle("the established contact", handle, destroy, failure) {
                val missing = MissingShieldedAddress.of(
                    reason = checkNotNull(accepted)[1],
                    isExpected = accepted[2],
                )
                AcceptedContactRequest(own(it), missing)
            }
        }
    }
}
