package org.dashfoundation.dashsdk.dpns

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The DPNS marketplace trades and the name give-up: each `...WithWaitResult` twin is its plain
 * form's call with a slot for the evidence. The plain form passes none and returns what it always
 * returned; the twin returns the same value with the evidence, an evidence with no steps,
 * `NotWritten` or `Unreadable`, and never fails the write for it. The name state is read with
 * `org.json`, hence Robolectric.
 */
@RunWith(RobolectricTestRunner::class)
class DpnsWritesWaitResultTest {
    private val owner = ByteArray(32) { 2 }
    private val recipient = ByteArray(32) { 3 }
    private val documentId = ByteArray(32) { 0x0a }

    private class FakeWrites(private val slot: Slot, private val block: () -> Unit = {}) : DpnsMarketplaceWritesNative {
        val prices = mutableListOf<Long>()

        override fun setPrice(
            walletHandle: Long, ownerIdentityId: ByteArray, name: String, priceCredits: Long, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            block()
            prices += priceCredits
            slot.fill(waitResultOut)
            return NAME
        }

        override fun delist(
            walletHandle: Long, ownerIdentityId: ByteArray, name: String, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return NAME
        }

        override fun transfer(
            walletHandle: Long, ownerIdentityId: ByteArray, name: String, recipientIdentityId: ByteArray,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return NAME
        }

        override fun purchase(
            walletHandle: Long, purchaserIdentityId: ByteArray, name: String, expectedPriceCredits: Long,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            prices += expectedPriceCredits
            slot.fill(waitResultOut)
            return NAME
        }

        override fun giveUp(
            walletHandle: Long, ownerIdentityId: ByteArray, name: String, expectedDocumentId: ByteArray, method: Int,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return GIVEN_UP
        }
    }

    /** The name state a trade returns, compared by content (it holds byte arrays). */
    private fun assertName(name: DpnsMarketplaceName) {
        assertArrayEquals(ByteArray(32) { 1 }, name.documentId)
        assertEquals("Alice", name.label)
        assertEquals(5_000uL, name.priceCredits)
    }

    /** Runs one trade's plain form and twin against a stand-in for each evidence case. */
    private suspend fun checkTrade(
        plain: suspend (DpnsMarketplace) -> DpnsMarketplaceName,
        twin: suspend (DpnsMarketplace) -> WalletWriteResult<DpnsMarketplaceName>,
    ) {
        for (case in cases) {
            val slot = Slot(case.text)
            val marketplace = DpnsMarketplace(null, FakeWrites(slot))
            assertName(plain(marketplace))
            twin(marketplace).let {
                assertName(it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return each trade's name state alone from the plain form and with the evidence from the twin`() = runTest {
        checkTrade({ it.setPrice(1, owner, "alice", ULong.MAX_VALUE, 9) }, { it.setPriceWithWaitResult(1, owner, "alice", ULong.MAX_VALUE, 9) })
        checkTrade({ it.delist(1, owner, "alice", 9) }, { it.delistWithWaitResult(1, owner, "alice", 9) })
        checkTrade({ it.transfer(1, owner, "alice", recipient, 9) }, { it.transferWithWaitResult(1, owner, "alice", recipient, 9) })
        checkTrade({ it.purchase(1, owner, "alice", 5_000u, 9) }, { it.purchaseWithWaitResult(1, owner, "alice", 5_000u, 9) })
    }

    @Test
    fun `should pass an unsigned price as its two's-complement Long, as before`() = runTest {
        val native = FakeWrites(Slot(null))
        val marketplace = DpnsMarketplace(null, native)
        marketplace.setPrice(1, owner, "alice", ULong.MAX_VALUE, 9)
        marketplace.setPriceWithWaitResult(1, owner, "alice", ULong.MAX_VALUE, 9)
        assertEquals(listOf(-1L, -1L), native.prices)
    }

    @Test
    fun `should return a give-up with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val marketplace = DpnsMarketplace(null, FakeWrites(slot))
            val plain = marketplace.giveUpName(1, owner, "alice", documentId, DpnsNameGiveUpMethod.DELETE, 9)
            assertEquals(DpnsNameGiveUpMethod.DELETE, plain.method)
            assertArrayEquals(documentId, plain.documentId)
            marketplace.giveUpNameWithWaitResult(1, owner, "alice", documentId, DpnsNameGiveUpMethod.DELETE, 9).let {
                assertEquals(DpnsNameGiveUpMethod.DELETE, it.value.method)
                assertArrayEquals(documentId, it.value.documentId)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    /**
     * A trade that completes after its caller was cancelled still hands back the name state, in
     * the plain form and in the twin, with and without a teardown gate. The plain trades ran on
     * `gate.op` before, which dropped a completed trade's state for a cancelled caller.
     */
    @Test
    fun `should hand a completed trade to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val marketplace = DpnsMarketplace(gate, FakeWrites(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block))
                val received = resultReachingACancelledCaller(blocking) {
                    if (twin) {
                        marketplace.setPriceWithWaitResult(1, owner, "alice", 5_000u, 9)
                    } else {
                        marketplace.setPrice(1, owner, "alice", 5_000u, 9)
                    }
                }
                if (twin) {
                    val result = received as WalletWriteResult<*>
                    assertName(result.value as DpnsMarketplaceName)
                    assertEquals(WalletWriteEvidenceFixtures.waited, result.evidence)
                } else {
                    assertTrue(received is DpnsMarketplaceName)
                    assertName(received as DpnsMarketplaceName)
                }
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        val NAME =
            """{"documentId":"${"01".repeat(32)}","ownerId":"${"02".repeat(32)}","recordsIdentityId":null,""" +
                """"label":"Alice","normalizedLabel":"a11ce","priceCredits":5000,"createdAtMs":1,"updatedAtMs":2,""" +
                """"transferredAtMs":0}"""
        val GIVEN_UP = """{"documentId":"${"0a".repeat(32)}","method":0,"tombstoneId":null}"""
    }
}
