package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The question before a rotation (TEST_PLAN DP-63), as each "Send and pay" is
 * paid for, and that its answer is seen before the button is tapped again.
 */
@RunWith(RobolectricTestRunner::class)
class KeyExchangeRotationContentTest {

    @get:Rule
    val compose = createComposeRule()

    private var canSend by mutableStateOf(true)
    private var hasPrivateAddress by mutableStateOf(true)
    private var isConfirming by mutableStateOf(false)
    private var isRotating by mutableStateOf(false)
    private var running by mutableStateOf<String?>(null)
    private var isSyncing by mutableStateOf(false)
    private var lastSentAt by mutableStateOf<Long?>(null)
    private var end by mutableStateOf<KeyExchangeRequestEnd?>(null)
    private var notice by mutableStateOf(RotationNotice(null, offersSync = false))
    private var rotations = 0

    private val scroll = ScrollState(0)

    private fun show() = compose.setContent { Section() }

    /** The section in the middle of a page that is longer than what is seen of it. */
    private fun showOnAPage(visible: Dp) = compose.setContent {
        Column(Modifier.height(visible).verticalScroll(scroll)) {
            Spacer(Modifier.height(1000.dp))
            Section()
            Spacer(Modifier.height(1000.dp))
        }
    }

    @Composable
    private fun Section() {
        KeyExchangeRotationContent(
            contactName = "bob",
            hasPrivateAddress = hasPrivateAddress,
            lastSentAt = lastSentAt,
            canSend = canSend,
            isRotating = isRotating,
            running = running,
            end = end,
            notice = notice,
            isSyncing = isSyncing,
            onSync = { isSyncing = true },
            isConfirming = isConfirming,
            onAsk = { isConfirming = it },
            onRotate = { rotations++ },
        )
    }

    @Test
    fun `should pay only after the question`() {
        show()
        compose.onNodeWithTag("dashpay.detail.rotate").performClick()
        assertEquals(0, rotations)
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").performClick()
        assertEquals(1, rotations)
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertDoesNotExist()
    }

    /**
     * The page can be open twice, as a link from another app can start a second
     * activity. What was asked before the other one paid is asked again.
     */
    @Test
    fun `should not pay on a question asked before the contact was busy`() {
        show()
        compose.onNodeWithTag("dashpay.detail.rotate").performClick()
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertIsDisplayed()

        canSend = false
        compose.waitForIdle()
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate").assertIsNotEnabled()

        canSend = true
        compose.waitForIdle()
        assertFalse("it is not asked by itself", isConfirming)
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertDoesNotExist()
        assertEquals(0, rotations)
    }

    @Test
    fun `should show the sync beside a text that asks for it`() {
        notice = RotationNotice(ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE, offersSync = true)
        show()
        compose.onNodeWithTag("dashpay.detail.rotate.message").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.detail.rotate.sync").assertIsDisplayed()
    }

    /** The contact had a newer address already: not the text of one that was sent, and the sync beside it. */
    @Test
    fun `should say that nothing was sent or paid where the contact has a newer address`() {
        end = KeyExchangeRequestEnd.AlreadySent
        notice = RotationNotice(null, offersSync = true)
        show()
        compose.onNodeWithTag("dashpay.detail.rotate.alreadySent").assertTextEquals(
            "This contact already has a newer private address from this identity. Nothing new was sent, and " +
                "nothing was paid. Once requests are synced, asking again sends another one, which is paid for.",
        )
        compose.onNodeWithTag("dashpay.detail.rotate.sent").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate.sync").assertIsEnabled()

        // After the sync.
        end = null
        notice = RotationNotice(null, offersSync = false)
        compose.waitForIdle()
        compose.onNodeWithTag("dashpay.detail.rotate.alreadySent").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate").assertIsEnabled()

        end = KeyExchangeRequestEnd.Sent
        compose.waitForIdle()
        compose.onNodeWithTag("dashpay.detail.rotate.sent").assertTextEquals(ROTATION_SENT_MESSAGE)
        compose.onNodeWithTag("dashpay.detail.rotate.alreadySent").assertDoesNotExist()
    }

    /** A button that is off never stands without a word. */
    @Test
    fun `should say that a request runs while the button is off`() {
        running = "Sending your private request to bob."
        canSend = false
        show()
        compose.onNodeWithTag("dashpay.detail.rotate.running").assertTextEquals("Sending your private request to bob.")
        compose.onNodeWithTag("dashpay.detail.rotate").assertIsNotEnabled()
        running = null
        compose.onNodeWithTag("dashpay.detail.rotate.running").assertDoesNotExist()
    }

    /** The contact may have only requests of older types, as every one does before protocol version 16. */
    @Test
    fun `should not say that the contact has a private address where the wallet could not say`() {
        show()
        val claim = compose.onNodeWithText("This contact pays you at a shielded address", substring = true)
        claim.assertIsDisplayed()
        hasPrivateAddress = false
        canSend = false
        notice = RotationNotice(PrivateRepliesPendingSnapshot.UNAVAILABLE_MESSAGE, offersSync = true)
        compose.waitForIdle()
        claim.assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate.message").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.detail.rotate").assertIsNotEnabled()
    }

    /** The last one that the contact has a place for was sent all the same. */
    @Test
    fun `should say of the last request that it was sent before that no more can be`() {
        end = KeyExchangeRequestEnd.Sent
        notice = RotationNotice(ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE, offersSync = false)
        canSend = false
        show()
        compose.onNodeWithTag("dashpay.detail.rotate.sent").assertTextEquals(
            "Sent. Once they read it, this contact pays you at the new address.\n" +
                "This identity has used up its private requests to this contact, so no more can be sent. The contact " +
                "stays as it is.",
        )
        compose.onNodeWithTag("dashpay.detail.rotate.message").assertDoesNotExist()
    }

    // region Where the answer stands

    private class Answer(val end: KeyExchangeRequestEnd?, val notice: RotationNotice, val tag: String)

    private val answers = listOf(
        Answer(KeyExchangeRequestEnd.Sent, RotationNotice(null, offersSync = false), ".sent"),
        Answer(KeyExchangeRequestEnd.AlreadySent, RotationNotice(null, offersSync = true), ".alreadySent"),
        Answer(
            KeyExchangeRequestEnd.NotSent("no node answered"),
            RotationNotice("Nothing was sent. no node answered", offersSync = false),
            ".message",
        ),
        Answer(
            null,
            RotationNotice(ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE, offersSync = true),
            ".message",
        ),
        Answer(
            null,
            RotationNotice(ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE, offersSync = true),
            ".message",
        ),
    )

    private fun node(tag: String) = compose.onNodeWithTag("dashpay.detail.rotate$tag")

    private fun say(answer: Answer) {
        end = answer.end
        notice = answer.notice
        isRotating = false
        canSend = true
        compose.waitForIdle()
    }

    /** Taps the button, agrees to pay, and lets it run. */
    private fun rotate() {
        node("").performClick()
        node(".confirm").performClick()
        run()
    }

    private fun run() {
        isRotating = true
        canSend = false
        end = null
        notice = RotationNotice(null, offersSync = false)
        compose.waitForIdle()
    }

    private fun scrollBy(distance: Dp) {
        compose.runOnIdle { scroll.dispatchRawDelta(with(compose.density) { distance.toPx() }) }
        compose.waitForIdle()
    }

    /** Scrolls until the button is the last thing seen. */
    private fun scrollToTheLowerEdge(visible: Dp) = scrollBy(node("").getUnclippedBoundsInRoot().bottom - visible)

    private fun assertSeen(answer: Answer) {
        for (tag in listOfNotNull(answer.tag, ".sync".takeIf { answer.notice.offersSync }, "")) {
            val all = node(tag).getUnclippedBoundsInRoot()
            val seen = node(tag).getBoundsInRoot()
            assertTrue("$tag is at $all, of which $seen is seen", all.height - seen.height < 1.dp)
        }
    }

    /** A tap on the button pays, so whatever there is to say stands before it. */
    @Test
    fun `should say everything above the button`() {
        lastSentAt = 1_766_730_000_000
        show()
        fun assertInOrder(vararg nodes: SemanticsNodeInteraction?) =
            nodes.filterNotNull().map { it.getUnclippedBoundsInRoot() }.zipWithNext { above, below ->
                assertTrue("$above, then $below", above.bottom <= below.top)
            }
        val explanation = compose.onNodeWithText("This contact pays you", substring = true)
        assertInOrder(explanation, node(".lastSent"), node(""))
        for (answer in answers) {
            say(answer)
            assertInOrder(
                explanation,
                node(".lastSent"),
                node(answer.tag),
                node(".sync").takeIf { answer.notice.offersSync },
                node(""),
            )
        }
    }

    /** The case of the devnet run: the button at the lower edge, and nothing seen but that it stops being busy. */
    @Test
    fun `should scroll until the answer and the button are seen`() {
        showOnAPage(300.dp)
        for (answer in answers) {
            scrollToTheLowerEdge(300.dp)
            rotate()
            scrollToTheLowerEdge(300.dp)
            say(answer)
            assertSeen(answer)
        }
    }

    /** The same words a second time are an answer too. */
    @Test
    fun `should scroll to the same answer again`() {
        showOnAPage(300.dp)
        scrollToTheLowerEdge(300.dp)
        repeat(2) {
            rotate()
            scrollBy(node("").getUnclippedBoundsInRoot().top)
            say(answers[1])
            assertSeen(answers[1])
        }
    }

    /** A refusal can come before the page has drawn that anything runs. */
    @Test
    fun `should scroll to an answer that comes at once`() {
        showOnAPage(300.dp)
        scrollToTheLowerEdge(300.dp)
        node("").performClick()
        node(".confirm").performClick()
        say(answers[2])
        assertSeen(answers[2])
    }

    /** Why the sync failed is said there too, where the user has scrolled on meanwhile. */
    @Test
    fun `should scroll to what a sync came to`() {
        notice = RotationNotice(ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE, offersSync = true)
        showOnAPage(300.dp)
        scrollBy(1000.dp)
        node(".sync").performClick()
        compose.waitForIdle()
        scrollBy(600.dp)
        val failed = Answer(null, RotationNotice("no node answered", offersSync = true), ".message")
        isSyncing = false
        say(failed)
        assertSeen(failed)
    }

    /** On a page too low for both the answer comes first: the button is of no use without it. */
    @Test
    fun `should show the answer where the button does not fit beside it`() {
        showOnAPage(70.dp)
        for (from in listOf(0.dp, 2000.dp)) {
            run()
            scrollBy((-5000).dp)
            scrollBy(from)
            say(answers[0])
            val text = node(".sent")
            assertEquals("from $from", text.getUnclippedBoundsInRoot().height, text.getBoundsInRoot().height)
        }
    }

    @Test
    fun `should not move a page that shows the answer and the button`() {
        showOnAPage(460.dp)
        scrollBy(950.dp)
        val before = scroll.value
        assertNotEquals(0, before)
        for (answer in answers) {
            rotate()
            say(answer)
            assertSeen(answer)
            assertEquals(before, scroll.value)
        }
    }

    /** What the wallet held before is no answer: a contact's page starts at its top. */
    @Test
    fun `should not move the page to a hold that nobody asked about`() {
        showOnAPage(300.dp)
        say(answers.last())
        assertEquals(0, scroll.value)
    }

    /** The device was turned while it ran, so this page never saw the tap. */
    @Test
    fun `should scroll to the answer on a page made anew`() {
        run()
        showOnAPage(300.dp)
        compose.waitForIdle()
        assertEquals(0, scroll.value)
        say(answers[1])
        assertSeen(answers[1])
    }

    // endregion
}
