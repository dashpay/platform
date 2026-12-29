package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.example.services.shielded.InMemoryPreferences
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.Transfer
import org.dashfoundation.example.services.shielded.ShieldedTransferStore
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.theme.ExampleTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.io.IOException

/** What the Send form shows of a shielded transfer, and that a held one offers no plain second send (TEST_PLAN SH-05). */
@RunWith(RobolectricTestRunner::class)
class ShieldedTransferAreaTest {

    @get:Rule
    val compose = createComposeRule()

    /** What the device keeps past the app's process. */
    private val device = InMemoryPreferences()
    private var coordinator by mutableStateOf(newCoordinator())
    private val toBob = Transfer("bob", "tdash1z", amount = 150_000_000_001, startedAtMillis = 1_798_000_000_000)
    private var isOpen by mutableStateOf(true)
    private var payments = 0
    private lateinit var colors: ColorScheme

    /** On the same [device] this is what a start of the app makes. */
    private fun newCoordinator() =
        ShieldedTransferCoordinator(CoroutineScope(Dispatchers.Unconfined), ShieldedTransferStore(device))

    /** The parts of the form that are about the transfer, as `SendTransactionScreen` puts them together. */
    @Composable
    private fun Form() = ExampleTheme {
        colors = MaterialTheme.colorScheme
        val states by coordinator.states.collectAsState()
        val readFailure by coordinator.readFailure.collectAsState()
        val transfer = states?.get("aa")
        if (isOpen) {
            Column {
                ShieldedTransferHold(transfer, onRelease = { coordinator.release("aa") })
                ShieldedTransfersNotRead(readFailure, onRead = { coordinator.read() })
                SubmitButton(
                    text = "Send",
                    isLoading = transfer is ShieldedTransferCoordinator.State.InFlight,
                    enabled = shieldedTransferPermitted(states, "aa"),
                    modifier = Modifier.testTag("send.submitButton"),
                ) { payments++ }
            }
            ShieldedTransferOutcome(transfer, onTold = { coordinator.told("aa") }, onLeave = { isOpen = false })
        }
    }

    private fun walletError(delivery: PaymentDelivery) = DashSdkError.PlatformWallet.WalletOperation(
        "detail",
        DashSDKException(1006, "detail", null, paymentDelivery = delivery),
    )

    private fun fail(delivery: PaymentDelivery) {
        coordinator.start("aa", toBob) { throw walletError(delivery) }
        compose.waitForIdle()
    }

    private fun reopen() {
        isOpen = true
        compose.waitForIdle()
    }

    private fun assertHeld() {
        compose.onNodeWithTag("send.shieldedTransfer.hold")
            .assertIsDisplayed()
            .assertTextContains("1.50000000001 DASH to bob", substring = true)
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
    }

    private fun colorOf(tag: String): Color {
        val layouts = mutableListOf<TextLayoutResult>()
        compose.onNodeWithTag(tag, useUnmergedTree = true)
            .performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
        return layouts.single().layoutInput.style.color
    }

    @Test
    fun `should still hold after the message was closed and the form opened again`() {
        compose.setContent { Form() }
        fail(PaymentDelivery.MAYBE_SENT)
        compose.onNodeWithTag("send.paymentFailure").assertIsDisplayed()
        compose.onNodeWithText("OK").performClick()
        compose.waitForIdle()
        assertEquals("the form closes, as before", false, isOpen)

        repeat(2) {
            reopen()
            compose.onNodeWithTag("send.paymentFailure").assertDoesNotExist()
            assertHeld()
            isOpen = false
            compose.waitForIdle()
        }
        assertEquals(0, payments)
    }

    /** Left by another tab, so nobody has seen how it ended. */
    @Test
    fun `should tell how it ended on the form that is opened next, and hold`() {
        compose.setContent { Form() }
        isOpen = false
        fail(PaymentDelivery.MAYBE_SENT)
        reopen()
        compose.onNodeWithTag("send.paymentFailure").assertIsDisplayed()
        assertHeld()
    }

    @Test
    fun `should still run and still hold after the device was turned`() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Form() }
        val proof = CompletableDeferred<Unit>()
        coordinator.start("aa", toBob) { proof.await() }
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()

        proof.completeExceptionally(walletError(PaymentDelivery.MAYBE_SENT))
        compose.waitForIdle()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("send.paymentFailure").assertIsDisplayed()
        assertHeld()
    }

    /** The form comes back as it was, and everything else is made anew. */
    @Test
    fun `should still hold in the form that comes back after the system ended the app`() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Form() }
        fail(PaymentDelivery.MAYBE_SENT)

        coordinator = newCoordinator()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("send.paymentFailure").assertDoesNotExist()
        assertHeld()

        compose.onNodeWithTag("send.shieldedTransfer.release").performClick()
        compose.onNodeWithTag("send.shieldedTransfer.release.confirm").performClick()
        coordinator = newCoordinator()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("send.shieldedTransfer.hold").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }

    @Test
    fun `should send nothing while it cannot read whether an earlier one may have been sent`() {
        fail(PaymentDelivery.MAYBE_SENT)
        device.readError = IOException("not now")
        coordinator = newCoordinator()
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.notRead").assertTextContains("not now", substring = true)
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()

        device.readError = null
        compose.onNodeWithTag("send.shieldedTransfer.read").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.notRead").assertDoesNotExist()
        assertHeld()
    }

    @Test
    fun `should send again only after the confirmed release`() {
        compose.setContent { Form() }
        fail(PaymentDelivery.MAYBE_SENT)
        coordinator.told("aa")
        compose.waitForIdle()

        compose.onNodeWithTag("send.shieldedTransfer.release").performClick()
        compose.onNodeWithText("Cancel").performClick()
        assertHeld()
        compose.onNodeWithTag("send.shieldedTransfer.release").performClick()
        compose.onNodeWithTag("send.shieldedTransfer.release.confirm").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.hold").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }

    @Test
    fun `should keep the form open for another try after a refusal`() {
        compose.setContent { Form() }
        fail(PaymentDelivery.NOT_SENT)
        compose.onNodeWithTag("send.paymentFailure").assertTextContains("Nothing was sent.", substring = true)
        compose.onNodeWithTag("send.shieldedTransfer.hold").assertDoesNotExist()
        compose.onNodeWithText("OK").performClick()
        compose.waitForIdle()
        assertEquals(true, isOpen)
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }

    @Test
    fun `should show a refusal and a hold as errors`() {
        compose.setContent { Form() }
        fail(PaymentDelivery.NOT_SENT)
        assertEquals(colors.error, colorOf("send.paymentFailure"))
        coordinator.told("aa")
        fail(PaymentDelivery.MAYBE_SENT)
        assertEquals(colors.error, colorOf("send.paymentFailure"))
        assertEquals(colors.error, colorOf("send.shieldedTransfer.hold"))
    }

    @Test
    fun `should say that a transfer is complete, and close the form`() {
        compose.setContent { Form() }
        coordinator.start("aa", toBob) {}
        compose.waitForIdle()
        compose.onNodeWithTag("send.successMessage").assertTextContains("Shielded transfer complete")
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        assertEquals(false, isOpen)
        assertEquals(null, coordinator.states.value?.get("aa"))
    }
}
