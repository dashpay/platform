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

/** The request the contact now has, and whether this call sent it. Close it when done. */
class ContactRequestResult internal constructor(
    val request: ContactRequestRef,
    val outcome: ContactRequestOutcome,
) : AutoCloseable {
    override fun close() = request.close()

    internal companion object {
        /**
         * The result of the two longs a send returns: the request's handle, then the outcome's
         * number. The request may have gone out by now, so longs Kotlin cannot read carry Rust's
         * handback class, and the handle is released. Tests replace [destroy], [failure] and [own],
         * as they never load the native library.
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
                ContactRequestResult(own(it), outcome)
            }
        }
    }
}
