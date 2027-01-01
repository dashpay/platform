package org.dashfoundation.example.ui.contracts.moderation

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.moderation.ContractTeamActionSignature
import org.dashfoundation.dashsdk.moderation.ContractTeamActionStatus
import org.dashfoundation.example.testing.broadcastUnconfirmed
import org.dashfoundation.example.testing.consensusRefusal
import org.dashfoundation.example.util.Base58
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** What the moderation hub keeps of a write, and how it reads the typed ids. */
@OptIn(ExperimentalCoroutinesApi::class)
class ContractModerationWritesTest {

    private val writes = ContractModerationWritesViewModel()
    private val approval = ModerationOutcome.Approval(
        ContractTeamActionSignature("contract", "action", ContractTeamActionStatus.ACTIVE),
    )

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should run one write at a time and show its outcome only where it was sent`() {
        val answer = CompletableDeferred<ModerationOutcome>()
        writes.send("a", "approve") { answer.await() }
        assertTrue(writes.isSending("a", "approve"))
        assertFalse(writes.canSend("b"))
        writes.send("b", "other") { error("must not be sent") }

        answer.complete(approval)
        assertSame(approval, writes.outcome("a"))
        assertNull(writes.outcome("b"))
        assertEquals(1, writes.writesEnded)
        assertTrue(writes.canSend("a"))
    }

    @Test
    fun `should show a refusal with its code and allow another request`() {
        writes.send("a", "ban") { throw consensusRefusal("already banned", 41103, PaymentDelivery.NOT_SENT) }
        assertTrue(writes.error("a")!!.contains("41103"))
        assertNull(writes.hold("a"))
        assertTrue(writes.canSend("a"))
    }

    @Test
    fun `should send nothing more from a place whose request may have gone through until it is released`() {
        writes.send("a", "ban") { throw broadcastUnconfirmed("no answer") }
        assertNotNull(writes.hold("a"))
        assertNull(writes.error("a"))
        var sent = false
        writes.send("a", "ban") { sent = true; approval }
        assertFalse(sent)
        assertTrue("another subject is not held", writes.canSend("b"))

        writes.forgetOutcome()
        assertNotNull("leaving the screen releases nothing", writes.hold("a"))

        writes.release("a")
        writes.send("a", "ban") { sent = true; approval }
        assertTrue(sent)
    }

    @Test
    fun `should forget an outcome with the screen it belongs to, but not a running write`() {
        writes.send("a", "approve") { approval }
        writes.forgetOutcome()
        assertNull(writes.outcome("a"))

        val answer = CompletableDeferred<ModerationOutcome>()
        writes.send("a", "approve") { answer.await() }
        writes.forgetOutcome()
        answer.complete(approval)
        assertSame(approval, writes.outcome("a"))
    }

    @Test
    fun `should read the ids a moderation needs and name the one that is wrong`() {
        val id = ByteArray(32) { 7 }
        val text = Base58.encode(id)
        val ready = moderationIds(text, text, " $text ", "document", "spam", "") as ModerationIds.Ready
        assertArrayEquals(id, ready.targetId)
        assertEquals("spam", ready.reason.text)
        assertNull(ready.reason.reasonDocumentId)
        val withDocument = moderationIds(text, text, text, "document", "", text) as ModerationIds.Ready
        assertArrayEquals(id, withDocument.reason.reasonDocumentId)

        assertEquals(
            ModerationIds.Refused("The document id is not a base58 identifier."),
            moderationIds(text, text, "nope!", "document", "", ""),
        )
        assertEquals(
            ModerationIds.Refused("The reason document id is not a base58 identifier."),
            moderationIds(text, text, text, "target", "", "nope!"),
        )
    }

    @Test
    fun `should end a suspension the typed hours from now`() {
        assertEquals(1_000uL + 86_400_000uL, suspendUntilMs(" 24 ", 1_000))
        for (text in listOf("", "0", "-1", "1.5", "day", "${Long.MAX_VALUE}")) assertNull(text, suspendUntilMs(text, 1_000))
    }

    @Test
    fun `should name each changeable field in the template, escaped`() {
        val template = moderatorFieldsTemplate(listOf("status", "a\"b"))
        assertTrue(template.contains("\"status\": null"))
        assertTrue(template.contains("\"a\\\"b\": null"))
    }
}
