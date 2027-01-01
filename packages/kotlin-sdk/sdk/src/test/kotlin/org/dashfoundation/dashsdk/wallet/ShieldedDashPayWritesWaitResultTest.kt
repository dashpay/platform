package org.dashfoundation.dashsdk.wallet

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.security.WalletStorageWrappingKeys
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestOutcome
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The DashPay writes paid from the shielded pool, with an evidence form. Each `...WithWaitResult`
 * twin runs its plain form's body with an evidence slot: the plain form passes none and returns
 * what it always returned; the twin returns the same value with the evidence, an evidence with no
 * steps, `NotWritten` or `Unreadable`, and never fails the write for it. The writes through a key
 * exchange open a secret store around their payment and release it however the payment ends. JVM
 * tests cannot build a `PlatformWalletManager`, so the shared bodies are driven with stand-ins for
 * the JNI calls, and the store with a Robolectric `WalletStorage`. The request and contact handles
 * are built and never closed: closing one would call the native library.
 */
@RunWith(RobolectricTestRunner::class)
class ShieldedDashPayWritesWaitResultTest {
    private val walletId = ByteArray(32) { 1 }
    private val sender = ByteArray(32) { 2 }
    private val recipient = ByteArray(32) { 3 }
    private val contractId = ByteArray(32) { 4 }
    private lateinit var storage: WalletStorage

    @Before
    fun setUp() {
        storage = WalletStorage(ApplicationProvider.getApplicationContext())
    }

    /** A stand-in for every export: the slot each call was handed, and the text it puts there. */
    private class FakeShieldedDashPayWrites(
        private val text: String?,
        private val outcome: Long = SENT,
    ) : ShieldedDashPayWritesNative {
        val slots = mutableListOf<Array<String?>?>()
        val calls = mutableListOf<String>()
        var block: () -> Unit = {}

        /** What a payment throws, after it was called. */
        var refusal: DashSDKException? = null

        /** Whether the library has shielded support. */
        var shielded: Boolean = true

        private fun <T> answer(call: String, out: Array<String?>?, value: T): T {
            block()
            calls += call
            refusal?.let { throw it }
            slots += out
            out?.set(0, text)
            return value
        }

        override fun sendPrivateContactRequest(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, senderIdentityId: ByteArray,
            recipientIdentityId: ByteArray, intent: Int, leaveOutShieldedAddress: Boolean, accountLabel: String?,
            autoAcceptProof: ByteArray?, signerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = answer(
            "send resolver $resolverHandle signer $signerHandle",
            waitResultOut,
            longArrayOf(REQUEST, outcome, NETWORK_DOES_NOT_CARRY_IT, 1),
        )

        override fun acceptPrivateContactRequest(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, requestHandle: Long,
            leaveOutShieldedAddress: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = answer(
            "accept $requestHandle",
            waitResultOut,
            longArrayOf(CONTACT, NETWORK_DOES_NOT_CARRY_IT, 1),
        )

        override fun sendKeyExchangeContactRequest(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
            senderIdentityId: ByteArray, recipientIdentityId: ByteArray, intent: Int, accountLabel: String?,
            waitResultOut: Array<String?>?,
        ): LongArray? = answer("send v2 store $secretStoreHandle", waitResultOut, longArrayOf(REQUEST, outcome))

        override fun sendKeyExchangeContactRequestFromCode(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
            senderIdentityId: ByteArray, recipientIdentityId: ByteArray, code: String, waitResultOut: Array<String?>?,
        ): LongArray? = answer("send code store $secretStoreHandle", waitResultOut, longArrayOf(REQUEST, outcome))

        override fun acceptContactRequestThroughKeyExchange(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
            requestHandle: Long, waitResultOut: Array<String?>?,
        ): Long = answer("accept v2 $requestHandle store $secretStoreHandle", waitResultOut, CONTACT)

        override fun createPrivateDocumentEntry(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            documentTypeName: String, senderIdentityId: ByteArray, recipientIdentityId: ByteArray,
            recipientKeyId: Long, authMode: Int, propertiesJson: String, waitResultOut: Array<String?>?,
        ): ByteArray? = answer("create", waitResultOut, CREATED)

        override fun createSecretStore(keys: WalletStorageWrappingKeys): Long {
            calls += "open store"
            return STORE
        }

        override fun destroySecretStore(handle: Long) {
            calls += "release store $handle"
        }

        override fun hasShielded(): Boolean = shielded

        /** The plain forms passed no slot, the twins one of one element, in turn. */
        fun assertSlotsPlainThenAsked(writes: Int) {
            assertEquals(2 * writes, slots.size)
            for (i in 0 until writes) {
                assertNull("plain write $i asks for no evidence", slots[2 * i])
                assertEquals(1, slots[2 * i + 1]?.size)
            }
        }
    }

    private val missing = MissingShieldedAddress(MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT, true)

    private fun privateSend(native: ShieldedDashPayWritesNative, out: Array<String?>?, account: Int = 0) =
        privateContactRequestSend(
            7, { RESOLVER }, { SIGNER }, walletId, sender, recipient, ContactRequestIntent.FIRST, "label", null,
            account, ShieldedAddressChoice.GIVE, out, native,
        )

    private fun privateAccept(native: ShieldedDashPayWritesNative, out: Array<String?>?) =
        privateContactRequestAccept(
            7, { RESOLVER }, { SIGNER }, walletId, ContactRequestRef(INCOMING), 0, ShieldedAddressChoice.GIVE, out,
            native,
        )

    private fun keyExchangeSend(native: ShieldedDashPayWritesNative, out: Array<String?>?, paying: () -> Unit = {}) =
        keyExchangeContactRequestSend(
            7, { RESOLVER }, storage, walletId, sender, recipient, KeyExchangeRequestIntent.FIRST, null, 0, paying, out,
            native,
        )

    private fun keyExchangeSendFromCode(native: ShieldedDashPayWritesNative, out: Array<String?>?) =
        keyExchangeContactRequestSendFromCode(
            7, { RESOLVER }, storage, walletId, sender, recipient, "dash:?du=alice", 0, {}, out, native,
        )

    private fun keyExchangeAccept(native: ShieldedDashPayWritesNative, out: Array<String?>?) =
        keyExchangeContactRequestAccept(
            7, { RESOLVER }, storage, walletId, ContactRequestRef(INCOMING), 0, {}, out, native,
        )

    private fun entryCreate(native: ShieldedDashPayWritesNative, out: Array<String?>?) =
        privateDocumentEntryCreate(
            7, { RESOLVER }, walletId, 0, contractId, "note", sender, recipient, 1, PrivateDocumentSenderAuth.ANONYMOUS,
            "{}", out, native,
        )

    @Test
    fun `the private send and accept return their value with the evidence`() {
        for (case in cases) {
            val native = FakeShieldedDashPayWrites(case.text)

            privateSend(native, null).let {
                assertEquals(REQUEST, it.request.value)
                assertEquals(ContactRequestOutcome.SENT, it.outcome)
                assertEquals(missing, it.missingShieldedAddress)
            }
            sendWithWaitResult { out -> privateSend(native, out) }.let {
                assertEquals(REQUEST, it.value.request.value)
                assertEquals(missing, it.value.missingShieldedAddress)
                case.expect(it.evidence)
            }
            privateAccept(native, null).let {
                assertEquals(CONTACT, it.contact.value)
                assertEquals(missing, it.missingShieldedAddress)
            }
            sendWithWaitResult { out -> privateAccept(native, out) }.let {
                assertEquals(CONTACT, it.value.contact.value)
                case.expect(it.evidence)
            }
            assertEquals(
                listOf("send resolver $RESOLVER signer $SIGNER", "send resolver $RESOLVER signer $SIGNER") +
                    listOf("accept $INCOMING", "accept $INCOMING"),
                native.calls,
            )
            assertEquals(4, native.slots.size)
            assertNull(native.slots[0])
            assertEquals(1, native.slots[1]?.size)
            assertNull(native.slots[2])
            assertEquals(1, native.slots[3]?.size)
        }
    }

    /**
     * The writes through a key exchange open the store before the payment and release it after,
     * and say that they pay right before the payment.
     */
    @Test
    fun `the writes through a key exchange return their value with the evidence and release the store`() {
        for (case in cases) {
            val native = FakeShieldedDashPayWrites(case.text)
            val paying = mutableListOf<String>()

            assertEquals(REQUEST, keyExchangeSend(native, null) { paying += "send" }.request.value)
            sendWithWaitResult { out -> keyExchangeSend(native, out) { paying += "twin" } }.let {
                assertEquals(REQUEST, it.value.request.value)
                assertEquals(KeyExchangeRequestOutcome.SENT, it.value.outcome)
                case.expect(it.evidence)
            }
            assertEquals(REQUEST, keyExchangeSendFromCode(native, null).request.value)
            sendWithWaitResult { out -> keyExchangeSendFromCode(native, out) }.let {
                assertEquals(REQUEST, it.value.request.value)
                case.expect(it.evidence)
            }
            assertEquals(CONTACT, keyExchangeAccept(native, null).value)
            sendWithWaitResult { out -> keyExchangeAccept(native, out) }.let {
                assertEquals(CONTACT, it.value.value)
                case.expect(it.evidence)
            }

            native.assertSlotsPlainThenAsked(3)
            assertEquals(listOf("send", "twin"), paying)
            val opened = List(6) { "open store" }
            val released = List(6) { "release store $STORE" }
            assertEquals(opened, native.calls.filter { it == "open store" })
            assertEquals(released, native.calls.filter { it.startsWith("release store") })
            // Each payment runs between the store's opening and its release.
            assertEquals(
                listOf("open store", "send v2 store $STORE", "release store $STORE"),
                native.calls.take(3),
            )
        }
    }

    @Test
    fun `the private document entry returns the entry with the evidence`() {
        for (case in cases) {
            val native = FakeShieldedDashPayWrites(case.text)

            entryCreate(native, null).let {
                assertArrayEquals(ByteArray(32) { 9 }, it.commitment)
                assertEquals(5L, it.senderKeyId)
            }
            sendWithWaitResult { out -> entryCreate(native, out) }.let {
                assertArrayEquals(ByteArray(32) { 9 }, it.value.commitment)
                assertEquals(5L, it.value.senderKeyId)
                case.expect(it.evidence)
            }
            native.assertSlotsPlainThenAsked(1)
        }
    }

    /**
     * A private request this call did not pay for: adopted from a public request a proved read of
     * this call returned, under the public step, or only tracked by the wallet, with no step. A
     * request through a key exchange the wallet had sent has no step either.
     */
    @Test
    fun `a request sent already comes back adopted under the public step or with no step`() {
        val adopted = """{"steps":[{"step":"dashpay_contact_request","wait_result":null,""" +
            """"absent":{"type":"earlier_result_adopted","tag":0}}]}"""
        val adoptedPublic = WalletWriteEvidenceResult.Available(
            WalletWriteEvidence(
                listOf(StepEvidence(WriteStep.DashPayContactRequest, StepWait.Absent(AbsentWait.EarlierResultAdopted))),
            ),
        )
        val noSteps = WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList()))
        for ((text, expected) in listOf(adopted to adoptedPublic, """{"steps":[]}""" to noSteps)) {
            val native = FakeShieldedDashPayWrites(text, outcome = ALREADY_SENT)
            val sent = sendWithWaitResult { out -> privateSend(native, out) }
            assertEquals(ContactRequestOutcome.ALREADY_SENT, sent.value.outcome)
            assertEquals(expected, sent.evidence)
            assertEquals(expected, sendWithWaitResult { out -> privateAccept(native, out) }.evidence)
            assertEquals(expected, sendWithWaitResult { out -> keyExchangeAccept(native, out) }.evidence)
        }
        val tracked = FakeShieldedDashPayWrites("""{"steps":[]}""", outcome = ALREADY_SENT)
        sendWithWaitResult { out -> keyExchangeSend(tracked, out) }.let {
            assertEquals(KeyExchangeRequestOutcome.ALREADY_SENT, it.value.outcome)
            assertEquals(noSteps, it.evidence)
        }
    }

    /**
     * A payment that throws: its error comes back as the call's, with the class the wallet gave,
     * no evidence is handed out, and the secret store of a write through a key exchange is
     * released all the same.
     */
    @Test
    fun `a payment that throws releases the store and hands out no evidence`() {
        val writes: List<Pair<String, (FakeShieldedDashPayWrites, Array<String?>) -> Any>> = listOf(
            "private send" to { native, out -> privateSend(native, out) },
            "private accept" to { native, out -> privateAccept(native, out) },
            "key exchange send" to { native, out -> keyExchangeSend(native, out) },
            "key exchange send from a code" to { native, out -> keyExchangeSendFromCode(native, out) },
            "key exchange accept" to { native, out -> keyExchangeAccept(native, out) },
            "private document entry" to { native, out -> entryCreate(native, out) },
        )
        for ((name, write) in writes) {
            val refusal = DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + SHIELDED_SPEND_UNCONFIRMED,
                message = "may be on chain",
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
            )
            val native = FakeShieldedDashPayWrites(WalletWriteEvidenceFixtures.WAITED).apply { this.refusal = refusal }
            val out = arrayOfNulls<String>(1)
            val failure = assertThrows(name, DashSdkError::class.java) { write(native, out) }
            assertSame(name, refusal, failure.native)
            assertEquals(name, PaymentDelivery.MAYBE_SENT, failure.delivery)
            assertTrue(name, failure is DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed)
            assertNull(name, out[0])
            assertEquals(
                name,
                native.calls.count { it == "open store" },
                native.calls.count { it.startsWith("release store") },
            )
        }
    }

    /**
     * On a library without shielded support each write is refused with
     * [DashSdkError.InvalidState] before anything else: no argument check, no handle read, no
     * secret store opened, no native call, and [onPaying][keyExchangeContactRequestSend] is not
     * called. The JNI exports these writes call are not in such a library.
     */
    @Test
    fun `a library without shielded support is refused before anything is called`() {
        val native = FakeShieldedDashPayWrites(WalletWriteEvidenceFixtures.WAITED).apply { shielded = false }
        var handlesRead = 0
        val handle = { handlesRead++; RESOLVER }
        var paid = false
        val writes: List<Pair<String, () -> Any>> = listOf(
            "a private contact request cannot be paid for" to {
                privateContactRequestSend(
                    7, handle, handle, walletId, sender, recipient, ContactRequestIntent.FIRST, null, null, -1,
                    ShieldedAddressChoice.GIVE, arrayOfNulls(1), native,
                )
            },
            "a private contact request cannot be paid for" to {
                privateContactRequestAccept(
                    7, handle, handle, walletId, ContactRequestRef(INCOMING), 0, ShieldedAddressChoice.GIVE, null, native,
                )
            },
            "a contact request through a key exchange cannot be paid for" to {
                keyExchangeContactRequestSend(
                    7, handle, storage, walletId, sender, recipient, KeyExchangeRequestIntent.FIRST, null, 0,
                    { paid = true }, null, native,
                )
            },
            "a contact request through a key exchange cannot be paid for" to {
                keyExchangeContactRequestSendFromCode(
                    7, handle, storage, walletId, sender, recipient, "dash:?du=alice", 0, { paid = true }, null, native,
                )
            },
            "a contact request through a key exchange cannot be paid for" to {
                keyExchangeContactRequestAccept(
                    7, handle, storage, walletId, ContactRequestRef(INCOMING), 0, { paid = true }, arrayOfNulls(1), native,
                )
            },
            "a private document entry cannot be created" to {
                privateDocumentEntryCreate(
                    7, handle, walletId, 0, ByteArray(31), "note", sender, recipient, 1,
                    PrivateDocumentSenderAuth.ANONYMOUS, "{}", null, native,
                )
            },
        )
        for ((cannot, write) in writes) {
            val failure = assertThrows(cannot, DashSdkError.InvalidState::class.java) { write() }
            assertEquals("This build has no shielded support: $cannot", failure.message)
        }
        assertEquals(0, handlesRead)
        assertEquals(false, paid)
        assertEquals(emptyList<String>(), native.calls)
    }

    /** An argument the body refuses is refused before a handle is read or anything is called. */
    @Test
    fun `an argument refused reads no handle and calls nothing`() {
        val native = FakeShieldedDashPayWrites(WalletWriteEvidenceFixtures.WAITED)
        var handlesRead = 0
        val handle = { handlesRead++; RESOLVER }
        val refused = listOf(
            { privateContactRequestSend(7, handle, handle, walletId, sender, recipient, ContactRequestIntent.FIRST, null, null, -1, ShieldedAddressChoice.GIVE, arrayOfNulls(1), native) },
            { privateContactRequestAccept(7, handle, handle, walletId, ContactRequestRef(INCOMING), -1, ShieldedAddressChoice.GIVE, arrayOfNulls(1), native) },
            { keyExchangeContactRequestSend(7, handle, storage, ByteArray(31), sender, recipient, KeyExchangeRequestIntent.FIRST, null, 0, {}, arrayOfNulls(1), native) },
            { keyExchangeContactRequestSendFromCode(7, handle, storage, walletId, sender, recipient, "a\u0000b", 0, {}, arrayOfNulls(1), native) },
            { keyExchangeContactRequestAccept(7, handle, storage, walletId, ContactRequestRef(INCOMING), -1, {}, arrayOfNulls(1), native) },
            { privateDocumentEntryCreate(7, handle, walletId, 0, ByteArray(31), "note", sender, recipient, 1, PrivateDocumentSenderAuth.ANONYMOUS, "{}", arrayOfNulls(1), native) },
        )
        for ((index, call) in refused.withIndex()) {
            assertThrows("write $index", IllegalArgumentException::class.java) { call() }
        }
        assertEquals(0, handlesRead)
        assertEquals(emptyList<String>(), native.calls)
    }

    /**
     * The native call cannot observe cancellation, so a write can finish after its caller was
     * cancelled: a private send and a send through a key exchange, twin and plain form, still hand
     * the completed result back. With and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed write paid from the pool`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeShieldedDashPayWrites(WalletWriteEvidenceFixtures.WAITED).apply { block = blocking::block }
                val sent = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        if (twin) {
                            sendWithWaitResult { out -> privateSend(native, out) }.also {
                                assertEquals(WalletWriteEvidenceFixtures.waited, it.evidence)
                            }.value
                        } else {
                            privateSend(native, null)
                        }
                    }
                }
                assertEquals(REQUEST, sent.request.value)

                val blockingExchange = BlockingNative()
                val exchange = FakeShieldedDashPayWrites(WalletWriteEvidenceFixtures.WAITED).apply {
                    block = blockingExchange::block
                }
                val exchanged = resultReachingACancelledCaller(blockingExchange) {
                    gate.opReturningCompletedResult {
                        if (twin) {
                            sendWithWaitResult { out -> keyExchangeSend(exchange, out) }.value
                        } else {
                            keyExchangeSend(exchange, null)
                        }
                    }
                }
                assertEquals(REQUEST, exchanged.request.value)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val REQUEST = 41L
        const val CONTACT = 42L
        const val INCOMING = 43L
        const val STORE = 44L
        const val RESOLVER = 45L
        const val SIGNER = 46L
        const val SENT = 0L
        const val ALREADY_SENT = 1L
        const val NETWORK_DOES_NOT_CARRY_IT = 1L

        /** `ErrorShieldedSpendUnconfirmed`. */
        const val SHIELDED_SPEND_UNCONFIRMED = 18

        /** The commitment (32 bytes of 9), then the sender key id 5 as a little-endian u32. */
        val CREATED = ByteArray(32) { 9 } + byteArrayOf(5, 0, 0, 0)
    }
}
