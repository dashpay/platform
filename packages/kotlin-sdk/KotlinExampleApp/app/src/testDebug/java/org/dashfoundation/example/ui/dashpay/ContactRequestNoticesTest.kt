package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.ui.components.ScreenLeftEffect
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** How long the line stands that says how a request ended (TEST_PLAN DP-62). */
@RunWith(RobolectricTestRunner::class)
class ContactRequestNoticesTest {

    @get:Rule
    val compose = createComposeRule()

    private val coordinator = ContactRequestCoordinator(CoroutineScope(Dispatchers.Unconfined))
    private val line get() = compose.onNodeWithTag("dashpay.privateRequest.notice")
    private val sent = "Your private reply to bob was sent."

    private fun ended(end: ContactRequestEnd) =
        coordinator.start(Key("aa", "01"), Request(Kind.REPLY, "bob")) { end }

    @androidx.compose.runtime.Composable
    private fun Lines() {
        val state by coordinator.state.collectAsState()
        ContactRequestNotices(state.notices(setOf("aa")), onDismiss = coordinator::told)
    }

    @Test
    fun `should say for a minute that a request was sent`() {
        compose.setContent { Lines() }
        ended(ContactRequestEnd.Sent)
        line.assertTextEquals(sent)
        compose.mainClock.advanceTimeBy(55_000)
        line.assertTextEquals(sent)
        compose.mainClock.advanceTimeBy(10_000)
        line.assertDoesNotExist()
    }

    /** It may have been sent, and the wallet settled that since: what became of it takes the place of the text. */
    @Test
    fun `should say what became of a request once the wallet settled it`() {
        val key = Key("aa", "01")
        compose.setContent { Lines() }
        fun mayHaveBeenSent() = ended(
            ContactRequestEnd.Failed(
                ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
            ),
        )
        fun settle(sent: LatestContactRequest) = coordinator.settle(
            key,
            LatestContactRequests(sent, LatestContactRequest.NONE, KeyExchangeRotation.POSSIBLE),
            askedAt = coordinator.state.value.moment,
        )
        mayHaveBeenSent()
        coordinator.told(key)
        line.assertDoesNotExist()
        settle(LatestContactRequest.NONE)
        compose.mainClock.advanceTimeBy(180_000)
        line.assertTextEquals(
            "Your private reply to bob did not arrive, and nothing is on its way any more. You can send it again.",
        )
        compose.onNodeWithTag("dashpay.privateRequest.dismiss").performClick()
        line.assertDoesNotExist()

        mayHaveBeenSent()
        settle(LatestContactRequest.KEY_EXCHANGE)
        line.assertTextEquals(sent)
        compose.mainClock.advanceTimeBy(65_000)
        line.assertDoesNotExist()
    }

    /** The user has to act on it, or at least to know. */
    @Test
    fun `should say until it is dismissed that nothing was sent`() {
        compose.setContent { Lines() }
        ended(ContactRequestEnd.NotSent("No node answered."))
        compose.mainClock.advanceTimeBy(180_000)
        line.assertTextEquals("Your private reply to bob was not sent. No node answered.")
    }

    /** Requests is left for another screen: that one does not repeat it. The device turning is not leaving. */
    @Test
    fun `should end with the screen it was shown on, but not when the device turns`() {
        var left = 0
        lateinit var navController: NavHostController
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            navController = rememberNavController()
            NavHost(navController, startDestination = "tab") {
                composable("tab") { Lines() }
                composable("requests") {
                    ScreenLeftEffect(navController) {
                        left++
                        coordinator.toldDelivered("aa")
                    }
                    Lines()
                }
            }
        }
        compose.runOnIdle { navController.navigate("requests") }
        ended(ContactRequestEnd.Sent)
        line.assertTextEquals(sent)

        restoration.emulateSavedInstanceStateRestore()
        line.assertTextEquals(sent)
        assertEquals("only turned", 0, left)

        compose.runOnUiThread { navController.popBackStack() }
        assertEquals("at once, not after the screens changed places", 1, left)
        line.assertDoesNotExist()
    }

    @Test
    fun `should keep a failure when the screen is left`() {
        ended(ContactRequestEnd.NotSent("No node answered."))
        coordinator.toldDelivered("aa")
        assertEquals(1, coordinator.state.value.notices(setOf("aa")).size)
        ended(ContactRequestEnd.AlreadySent)
        coordinator.toldDelivered("bb")
        assertEquals("another identity", 1, coordinator.state.value.notices(setOf("aa")).size)
        coordinator.toldDelivered("aa")
        assertEquals(0, coordinator.state.value.notices(setOf("aa")).size)
    }
}
