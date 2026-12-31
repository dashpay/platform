package org.dashfoundation.dashsdk.tokens

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Each DashPay write that publishes a document has a `...WithWaitResult` twin that is its plain
 * form's call asking for the evidence: the plain form asks for none and returns what it always
 * returned; the twin returns the same value with the evidence, an evidence with no steps,
 * `NotWritten` or `Unreadable`, and never fails the write for it. The reason a sent request or
 * reply carries no shielded address comes back as it did.
 *
 * The request and contact handles are built and never closed: closing one would call the native
 * library, which JVM tests never load.
 */
class DashpayWritesWaitResultTest {
    private val id = ByteArray(32) { 3 }
    private val other = ByteArray(32) { 4 }

    /**
     * A stand-in for every DashPay write export: the slot it was handed, and the text it puts there;
     * and for the handles an incoming accept looks up and releases.
     */
    private class FakeDashpayWrites(
        private val text: String?,
        private val outcome: Long = SENT,
        private val contactInfo: Int = ContactInfoPublishOutcome.PUBLISHED.raw,
    ) : DashpayWritesNative {
        val slots = mutableListOf<Array<String?>?>()
        var block: () -> Unit = {}

        /** The managed identity's handle, or what the lookup throws. */
        var identity: () -> Long = { IDENTITY }

        /** The incoming request's handle: 0 when it is not in local state. */
        var incoming: Long = INCOMING

        /** What the accept throws, before it sends anything. */
        var acceptRefusal: DashSDKException? = null
        val acceptedRequests = mutableListOf<Long>()
        val destroyedRequests = mutableListOf<Long>()
        val destroyedIdentities = mutableListOf<Long>()

        private fun <T> answer(out: Array<String?>?, value: T): T {
            block()
            slots += out
            out?.set(0, text)
            return value
        }

        override fun sendContactRequest(
            walletHandle: Long, senderIdentityId: ByteArray, recipientIdentityId: ByteArray, intent: Int,
            leaveOutShieldedAddress: Boolean, accountLabel: String?, autoAcceptProof: ByteArray?,
            signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = answer(waitResultOut, longArrayOf(REQUEST, outcome, NETWORK_DOES_NOT_CARRY_IT, 1))

        override fun sendContactRequestFromQr(
            walletHandle: Long, senderIdentityId: ByteArray, uri: String, intent: Int,
            leaveOutShieldedAddress: Boolean, signerHandle: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): LongArray? = answer(waitResultOut, longArrayOf(REQUEST, outcome, 0, 0))

        override fun acceptContactRequest(
            walletHandle: Long, requestHandle: Long, leaveOutShieldedAddress: Boolean, signerHandle: Long,
            coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? {
            acceptedRequests += requestHandle
            acceptRefusal?.let { throw it }
            return answer(waitResultOut, longArrayOf(CONTACT, NETWORK_DOES_NOT_CARRY_IT, 1))
        }

        override fun setContactInfo(
            walletHandle: Long, identityId: ByteArray, contactId: ByteArray, alias: String?, note: String?,
            displayHidden: Boolean, signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): Int = answer(waitResultOut, contactInfo)

        override fun createOrUpdateProfile(
            walletHandle: Long, identityId: ByteArray, displayName: String?, publicMessage: String?,
            avatarUrl: String?, avatarBytes: ByteArray?, coreAddressAction: Int, coreAddressBytes: ByteArray?,
            platformAddressAction: Int, platformAddressBytes: ByteArray?, shieldedAddressAction: Int,
            shieldedAddressBytes: ByteArray?, doCreate: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = answer(waitResultOut, PROFILE)

        override fun managedIdentity(walletHandle: Long, identityId: ByteArray): Long = identity()

        override fun incomingContactRequest(identityHandle: Long, senderId: ByteArray): Long {
            assertEquals(IDENTITY, identityHandle)
            return incoming
        }

        override fun contactRequestDestroy(handle: Long) {
            destroyedRequests += handle
        }

        override fun managedIdentityDestroy(handle: Long) {
            destroyedIdentities += handle
        }

        /** The plain forms passed no slot, the twins one of one element, in turn. */
        fun assertSlotsPlainThenAsked(writes: Int) {
            assertEquals(2 * writes, slots.size)
            for (i in 0 until writes) {
                assertNull("plain write $i asks for no evidence", slots[2 * i])
                assertEquals(1, slots[2 * i + 1]?.size)
            }
        }
    }

    private fun dashpay(native: DashpayWritesNative, gate: TeardownGate? = null) =
        Dashpay(1, gate, writes = native)

    private fun request() = ContactRequestRef(REQUEST)

    private val missing = MissingShieldedAddress(MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT, true)

    private fun assertSent(sent: ContactRequestResult, missingShieldedAddress: MissingShieldedAddress?) {
        assertEquals(REQUEST, sent.request.value)
        assertEquals(ContactRequestOutcome.SENT, sent.outcome)
        assertEquals(missingShieldedAddress, sent.missingShieldedAddress)
    }

    @Test
    fun `the contact request sends return the request with the evidence`() = runTest {
        for (case in cases) {
            val native = FakeDashpayWrites(case.text)
            val dashpay = dashpay(native)

            assertSent(dashpay.sendContactRequest(id, other, ContactRequestIntent.FIRST, 2, 3), missing)
            dashpay.sendContactRequestWithWaitResult(id, other, ContactRequestIntent.FIRST, 2, 3).let {
                assertSent(it.value, missing)
                case.expect(it.evidence)
            }
            assertSent(dashpay.sendContactRequestFromQr(id, "dash:?du=a", ContactRequestIntent.FIRST, 2, 3), null)
            dashpay.sendContactRequestFromQrWithWaitResult(id, "dash:?du=a", ContactRequestIntent.FIRST, 2, 3).let {
                assertSent(it.value, null)
                case.expect(it.evidence)
            }
            native.assertSlotsPlainThenAsked(2)
        }
    }

    @Test
    fun `the accept returns the contact with the evidence`() = runTest {
        for (case in cases) {
            val native = FakeDashpayWrites(case.text)
            val dashpay = dashpay(native)

            dashpay.acceptContactRequest(request(), 2, 3).let {
                assertEquals(CONTACT, it.contact.value)
                assertEquals(missing, it.missingShieldedAddress)
            }
            dashpay.acceptContactRequestWithWaitResult(request(), 2, 3).let {
                assertEquals(CONTACT, it.value.contact.value)
                assertEquals(missing, it.value.missingShieldedAddress)
                case.expect(it.evidence)
            }
            native.assertSlotsPlainThenAsked(1)
        }
    }

    /**
     * The accept of an incoming request, plain form and twin: it accepts the request the lookup
     * found and returns the contact (with the evidence, in the twin), and releases the request's
     * handle and the managed identity's.
     */
    @Test
    fun `an incoming accept returns the contact with the evidence and releases both handles`() = runTest {
        for (case in cases) {
            val native = FakeDashpayWrites(case.text)
            val dashpay = dashpay(native)

            val plain = checkNotNull(dashpay.acceptIncomingRequest(id, other, 2, 3))
            assertEquals(CONTACT, plain.contact.value)
            assertEquals(missing, plain.missingShieldedAddress)
            val twin = checkNotNull(dashpay.acceptIncomingRequestWithWaitResult(id, other, 2, 3))
            assertEquals(CONTACT, twin.value.contact.value)
            assertEquals(missing, twin.value.missingShieldedAddress)
            case.expect(twin.evidence)

            native.assertSlotsPlainThenAsked(1)
            assertEquals(listOf(INCOMING, INCOMING), native.acceptedRequests)
            assertEquals(listOf(INCOMING, INCOMING), native.destroyedRequests)
            assertEquals(listOf(IDENTITY, IDENTITY), native.destroyedIdentities)
        }
    }

    /**
     * No managed identity (the wallet reports NotFound) or no such incoming request: both forms
     * return null and send nothing, and the identity handle that was taken is released.
     */
    @Test
    fun `an incoming accept with no identity or no request returns null and sends nothing`() = runTest {
        val noIdentity = FakeDashpayWrites(WalletWriteEvidenceFixtures.WAITED).apply {
            identity = { throw nativeError(DashSdkError.PLATFORM_WALLET_NOT_FOUND_CODE) }
        }
        assertNull(dashpay(noIdentity).acceptIncomingRequest(id, other, 2, 3))
        assertNull(dashpay(noIdentity).acceptIncomingRequestWithWaitResult(id, other, 2, 3))
        assertEquals(emptyList<Long>(), noIdentity.acceptedRequests)
        assertEquals(emptyList<Long>(), noIdentity.destroyedRequests)
        assertEquals(emptyList<Long>(), noIdentity.destroyedIdentities)

        val noRequest = FakeDashpayWrites(WalletWriteEvidenceFixtures.WAITED).apply { incoming = 0 }
        assertNull(dashpay(noRequest).acceptIncomingRequest(id, other, 2, 3))
        assertNull(dashpay(noRequest).acceptIncomingRequestWithWaitResult(id, other, 2, 3))
        assertEquals(emptyList<Long>(), noRequest.acceptedRequests)
        assertEquals(emptyList<Long>(), noRequest.destroyedRequests)
        assertEquals(listOf(IDENTITY, IDENTITY), noRequest.destroyedIdentities)
    }

    /** An accept that throws still releases both handles, in either form, and its error is the call's. */
    @Test
    fun `an incoming accept that throws releases both handles`() = runTest {
        for (twin in listOf(false, true)) {
            val native = FakeDashpayWrites(WalletWriteEvidenceFixtures.WAITED).apply {
                acceptRefusal = nativeError(WALLET_OPERATION)
            }
            val dashpay = dashpay(native)
            val failure = runCatching {
                if (twin) {
                    dashpay.acceptIncomingRequestWithWaitResult(id, other, 2, 3)
                } else {
                    dashpay.acceptIncomingRequest(id, other, 2, 3)
                }
            }.exceptionOrNull()
            assertTrue("$failure", failure is DashSdkError.PlatformWallet.WalletOperation)
            assertEquals(listOf(INCOMING), native.destroyedRequests)
            assertEquals(listOf(IDENTITY), native.destroyedIdentities)
        }
    }

    @Test
    fun `the contact info and profile writes return their outcome with the evidence`() = runTest {
        for (case in cases) {
            val native = FakeDashpayWrites(case.text)
            val dashpay = dashpay(native)

            assertEquals(
                ContactInfoPublishOutcome.PUBLISHED,
                dashpay.setContactInfo(id, other, "alias", null, false, 2, 3),
            )
            dashpay.setContactInfoWithWaitResult(id, other, "alias", null, false, 2, 3).let {
                assertEquals(ContactInfoPublishOutcome.PUBLISHED, it.value)
                case.expect(it.evidence)
            }
            assertEquals(PROFILE, dashpay.createOrUpdateProfile(id, "name", null, null, doCreate = true, signerHandle = 2))
            dashpay.createOrUpdateProfileWithWaitResult(id, "name", null, null, doCreate = true, signerHandle = 2).let {
                assertEquals(PROFILE, it.value)
                case.expect(it.evidence)
            }
            native.assertSlotsPlainThenAsked(2)
        }
    }

    /**
     * A request this call did not send: the wallet adopted it from a proved read of this call, its
     * step carrying the reason, or only tracked it as sent already, with no step. Either way the
     * twin returns the request the plain form returns.
     */
    @Test
    fun `a request sent already comes back with the reason or with no step`() = runTest {
        val adopted = """{"steps":[{"step":"dashpay_contact_request","wait_result":null,""" +
            """"absent":{"type":"earlier_result_adopted","tag":0}}]}"""
        for ((text, expected) in listOf(
            adopted to WalletWriteEvidenceResult.Available(
                WalletWriteEvidence(
                    listOf(StepEvidence(WriteStep.DashPayContactRequest, StepWait.Absent(AbsentWait.EarlierResultAdopted))),
                ),
            ),
            """{"steps":[]}""" to WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())),
        )) {
            val dashpay = dashpay(FakeDashpayWrites(text, outcome = ALREADY_SENT))
            val sent = dashpay.sendContactRequestWithWaitResult(id, other, ContactRequestIntent.AGAIN, 2, 3)
            assertEquals(ContactRequestOutcome.ALREADY_SENT, sent.value.outcome)
            assertEquals(expected, sent.evidence)
            val scanned = dashpay.sendContactRequestFromQrWithWaitResult(id, "dash:?du=a", ContactRequestIntent.AGAIN, 2, 3)
            assertEquals(ContactRequestOutcome.ALREADY_SENT, scanned.value.outcome)
            assertEquals(expected, scanned.evidence)
        }
    }

    /** Contact info the wallet only stores publishes nothing: the outcome says why, and no step. */
    @Test
    fun `contact info that publishes nothing comes back with no step`() = runTest {
        for (outcome in listOf(
            ContactInfoPublishOutcome.DEFERRED_UNTIL_TWO_CONTACTS,
            ContactInfoPublishOutcome.SKIPPED_WATCH_ONLY,
        )) {
            val dashpay = dashpay(FakeDashpayWrites("""{"steps":[]}""", contactInfo = outcome.raw))
            assertEquals(
                WalletWriteResult(outcome, WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList()))),
                dashpay.setContactInfoWithWaitResult(id, other, null, "note", true, 2, 3),
            )
        }
    }

    /**
     * The native write cannot observe cancellation, so it can finish after its caller was
     * cancelled. The contact info and profile writes, which moved to
     * `opReturningCompletedResult` with their twins, and a send, which was there already, still
     * hand the completed result back, twin and plain form. With and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed DashPay write`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val waited = WalletWriteEvidenceFixtures.waited
                fun <T> completed(call: suspend Dashpay.() -> T): T {
                    val blocking = BlockingNative()
                    val native = FakeDashpayWrites(WalletWriteEvidenceFixtures.WAITED).apply { block = blocking::block }
                    return resultReachingACancelledCaller(blocking) { dashpay(native, gate).call() }
                }

                val info = completed {
                    if (twin) {
                        setContactInfoWithWaitResult(id, other, "alias", null, false, 2, 3)
                    } else {
                        setContactInfo(id, other, "alias", null, false, 2, 3)
                    }
                }
                val publishedInfo = ContactInfoPublishOutcome.PUBLISHED
                assertEquals(if (twin) WalletWriteResult(publishedInfo, waited) else publishedInfo, info)

                val profile = completed {
                    if (twin) {
                        createOrUpdateProfileWithWaitResult(id, "name", null, null, doCreate = false, signerHandle = 2)
                    } else {
                        createOrUpdateProfile(id, "name", null, null, doCreate = false, signerHandle = 2)
                    }
                }
                assertEquals(if (twin) WalletWriteResult(PROFILE, waited) else PROFILE, profile)

                val sent = completed {
                    if (twin) {
                        sendContactRequestWithWaitResult(id, other, ContactRequestIntent.FIRST, 2, 3).let {
                            assertEquals(waited, it.evidence)
                            it.value
                        }
                    } else {
                        sendContactRequest(id, other, ContactRequestIntent.FIRST, 2, 3)
                    }
                }
                assertSent(sent, missing)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private fun nativeError(walletCode: Int) = DashSDKException(
        code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + walletCode,
        message = "refused",
        consensusError = null,
    )

    private companion object {
        const val REQUEST = 41L
        const val CONTACT = 42L
        const val IDENTITY = 43L
        const val INCOMING = 44L

        /** `ErrorWalletOperation`. */
        const val WALLET_OPERATION = 6
        const val SENT = 0L
        const val ALREADY_SENT = 1L
        const val NETWORK_DOES_NOT_CARRY_IT = 1L
        const val PROFILE = """{"displayName":"name"}"""
    }
}
