package org.dashfoundation.dashsdk.documents

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Each document write's `...WithWaitResult` twin is its plain form's call with a slot for the
 * evidence: the plain form passes none and returns what it always returned; the twin returns the
 * same value with the evidence, an evidence with no steps, `NotWritten` or `Unreadable`, and
 * never fails the write for it.
 */
class DocumentWritesWaitResultTest {
    private val owner = ByteArray(32) { 3 }
    private val contract = ByteArray(32) { 4 }
    private val document = ByteArray(32) { 5 }

    /** A stand-in for every document export with a twin: the slots it was handed, the text it gives back. */
    private class FakeDocumentWrites(
        private val text: String?,
        private val erase: String = NOT_SUBMITTED,
    ) : DocumentWritesNative {
        val slots = mutableListOf<Array<String?>?>()
        val purchases = mutableListOf<Boolean>()
        val prices = mutableListOf<Long>()
        val agreements = mutableListOf<String?>()
        var block: () -> Unit = {}

        private fun <T> slot(out: Array<String?>?, value: T): T {
            block()
            slots += out
            out?.set(0, text)
            return value
        }

        override fun price(
            purchase: Boolean, walletHandle: Long, actorId: ByteArray, contractId: ByteArray, documentType: String,
            documentId: ByteArray, price: Long, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            agreements += actionFeeAgreement
            purchases += purchase
            prices += price
            return slot(waitResultOut, DOCUMENT)
        }

        override fun create(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, propertiesJson: String,
            maxContestFund: Long, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            agreements += actionFeeAgreement
            return slot(waitResultOut, DOCUMENT)
        }

        override fun replace(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            propertiesJson: String, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            agreements += actionFeeAgreement
            return slot(waitResultOut, DOCUMENT)
        }

        override fun delete(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray {
            agreements += actionFeeAgreement
            return slot(waitResultOut, documentId.copyOf())
        }

        override fun deleteByValues(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            propertiesJson: String, actionFeeAgreement: String?, signerHandle: Long,
        ): ByteArray {
            agreements += actionFeeAgreement
            return documentId.copyOf()
        }

        override fun eraseAndObserve(
            walletHandle: Long, submittingIdentityId: ByteArray, contractId: ByteArray, documentType: String,
            documentId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = slot(waitResultOut, erase)

        override fun transfer(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            recipientId: ByteArray, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            agreements += actionFeeAgreement
            return slot(waitResultOut, DOCUMENT)
        }
    }

    @Test
    fun `each document write returns its value with the evidence`() = runTest {
        for (case in cases) {
            val native = FakeDocumentWrites(case.text)
            val docs = DocumentTransactions(native = native)

            assertEquals(DOCUMENT, docs.purchase(1, owner, contract, "note", document, 10, 2))
            docs.purchaseWithWaitResult(1, owner, contract, "note", document, 10, 2).let {
                assertEquals(DOCUMENT, it.value)
                case.expect(it.evidence)
            }
            assertEquals(DOCUMENT, docs.setPrice(1, owner, contract, "note", document, 10, 2))
            docs.setPriceWithWaitResult(1, owner, contract, "note", document, 10, 2).let {
                assertEquals(DOCUMENT, it.value)
                case.expect(it.evidence)
            }
            assertEquals(DOCUMENT, docs.create(1, owner, contract, "note", "{}", 2))
            docs.createWithWaitResult(1, owner, contract, "note", "{}", 2).let {
                assertEquals(DOCUMENT, it.value)
                case.expect(it.evidence)
            }
            assertEquals(DOCUMENT, docs.replace(1, owner, contract, "note", document, "{}", 2))
            docs.replaceWithWaitResult(1, owner, contract, "note", document, "{}", 2).let {
                assertEquals(DOCUMENT, it.value)
                case.expect(it.evidence)
            }
            assertArrayEquals(document, docs.delete(1, owner, contract, "note", document, 2))
            docs.deleteWithWaitResult(1, owner, contract, "note", document, 2).let {
                assertArrayEquals(document, it.value)
                case.expect(it.evidence)
            }
            val notSubmitted = DocumentEraseOutcome.fromJson(NOT_SUBMITTED)
            assertEquals(notSubmitted, docs.eraseAndObserve(1, owner, contract, "note", document, 2))
            docs.eraseAndObserveWithWaitResult(1, owner, contract, "note", document, 2).let {
                assertEquals(notSubmitted, it.value)
                case.expect(it.evidence)
            }
            assertEquals(DOCUMENT, docs.transfer(1, owner, contract, "note", document, ByteArray(32) { 6 }, 2))
            docs.transferWithWaitResult(1, owner, contract, "note", document, ByteArray(32) { 6 }, 2).let {
                assertEquals(DOCUMENT, it.value)
                case.expect(it.evidence)
            }

            assertEquals(14, native.slots.size)
            for (i in 0 until 7) {
                assertNull("plain write $i asks for no evidence", native.slots[2 * i])
                assertEquals(1, native.slots[2 * i + 1]?.size)
            }
            assertEquals(listOf(true, true, false, false), native.purchases)
        }
    }

    /** What the user agreed to reaches Rust on every write a type may charge for, and only that. */
    @Test
    fun `should pass each write the action fee agreement it is given`() = runTest {
        val native = FakeDocumentWrites(cases.first().text)
        val docs = DocumentTransactions(native = native)
        val fee = DocumentActionFeeAgreement(10u, 20u, AgreedFeeMultiplier(1500u, 25u))
        val to = ByteArray(32) { 6 }

        docs.purchase(1, owner, contract, "note", document, 10, 2, fee)
        docs.purchaseWithWaitResult(1, owner, contract, "note", document, 10, 2, fee)
        docs.setPrice(1, owner, contract, "note", document, 10, 2, fee)
        docs.setPriceWithWaitResult(1, owner, contract, "note", document, 10, 2, fee)
        docs.create(1, owner, contract, "note", "{}", 2, actionFeeAgreement = fee)
        docs.createWithWaitResult(1, owner, contract, "note", "{}", 2, actionFeeAgreement = fee)
        docs.replace(1, owner, contract, "note", document, "{}", 2, fee)
        docs.replaceWithWaitResult(1, owner, contract, "note", document, "{}", 2, fee)
        docs.delete(1, owner, contract, "note", document, 2, fee)
        docs.deleteWithWaitResult(1, owner, contract, "note", document, 2, fee)
        docs.deleteByValues(1, owner, contract, "note", document, "{}", 2, fee)
        docs.transfer(1, owner, contract, "note", document, to, 2, fee)
        docs.transferWithWaitResult(1, owner, contract, "note", document, to, 2, fee)
        val json = """{"owner":10,"moderators":20,"fee_multiplier":{"known_permille":1500,"increase_tolerance_percent":25}}"""
        assertEquals(List(13) { json }, native.agreements)

        native.agreements.clear()
        docs.create(1, owner, contract, "note", "{}", 2)
        docs.delete(1, owner, contract, "note", document, 2)
        docs.deleteByValues(1, owner, contract, "note", document, "{}", 2)
        assertEquals(listOf(null, null, null), native.agreements)
    }

    /** A price of 0 is Platform's to judge: every purchase and price update passes it on. */
    @Test
    fun `should pass a price of 0 on to Rust`() = runTest {
        val native = FakeDocumentWrites(cases.first().text)
        val docs = DocumentTransactions(native = native)

        docs.purchase(1, owner, contract, "note", document, 0, 2)
        docs.purchaseWithWaitResult(1, owner, contract, "note", document, 0, 2)
        docs.setPrice(1, owner, contract, "note", document, 0, 2)
        docs.setPriceWithWaitResult(1, owner, contract, "note", document, 0, 2)

        assertEquals(listOf(0L, 0L, 0L, 0L), native.prices)
        assertEquals(listOf(true, true, false, false), native.purchases)
    }

    /**
     * An erase that submitted nothing made no write of its own: Rust writes evidence with no
     * steps, and it reads as evidence, never as "not written".
     */
    @Test
    fun `an erase that submitted nothing comes back with evidence of no steps`() = runTest {
        val docs = DocumentTransactions(native = FakeDocumentWrites("""{"steps":[]}"""))

        val erased = docs.eraseAndObserveWithWaitResult(1, owner, contract, "note", document, 2)

        assertEquals(DocumentEraseOutcome.fromJson(NOT_SUBMITTED), erased.value)
        assertEquals(WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())), erased.evidence)
    }

    /**
     * A document write that completes after its caller was cancelled still hands back its value
     * and the evidence, in the twin and in the plain form, with and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed document write`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeDocumentWrites(WalletWriteEvidenceFixtures.WAITED).apply { block = blocking::block }
                val created = resultReachingACancelledCaller(blocking) {
                    val docs = DocumentTransactions(gate, native)
                    if (twin) docs.createWithWaitResult(1, owner, contract, "note", "{}", 2) else docs.create(1, owner, contract, "note", "{}", 2)
                }
                assertEquals(if (twin) WalletWriteResult(DOCUMENT, WalletWriteEvidenceFixtures.waited) else DOCUMENT, created)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val DOCUMENT = """{"id":"GgBaCs3NCBuZN12kCJgAW63ydqohFkHEdfdEXBPzLHq"}"""
        const val NOT_SUBMITTED =
            """{"kind":"NOT_SUBMITTED","reason":"PREFLIGHT_UNAVAILABLE","owner":null,"before":null,"after":null}"""
    }
}
