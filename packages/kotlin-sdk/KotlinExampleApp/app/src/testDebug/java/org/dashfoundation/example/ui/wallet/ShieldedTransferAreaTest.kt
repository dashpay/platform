package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.services.shielded.InMemoryPreferences
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.testing.spendUnconfirmed
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.theme.ExampleTheme
import org.dashfoundation.example.util.DashAddress
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.io.IOException

/**
 * What the Send form shows of a shielded transfer: the one this session sends, and the hold the
 * wallet puts on itself after one that may have been sent (TEST_PLAN SH-05). The app keeps no
 * record of it: every start of the app here is a new coordinator and a new model on the same wallet.
 */
@RunWith(RobolectricTestRunner::class)
class ShieldedTransferAreaTest {

    @get:Rule
    val compose = createComposeRule()

    /** The wallet, which outlives the app's process, as does what the device keeps. */
    private val wallet = FakeShieldedTransferHoldWallet()
    private val device = InMemoryPreferences()
    private val toBob = unresolvedTransfer()
    private val bob = DashAddress.encodeOrchard(ByteArray(43) { 7 }, Network.TESTNET)

    private var legacy by mutableStateOf(newLegacy())
    private var coordinator by mutableStateOf(newCoordinator())
    private var model by mutableStateOf(newModel())
    private var isOpen by mutableStateOf(true)
    private var forPoolPayment by mutableStateOf(false)
    private var payments = 0
    private lateinit var colors: ColorScheme

    private fun newLegacy() = LegacyShieldedTransferHolds(CoroutineScope(Dispatchers.Unconfined), device)

    private fun newCoordinator() = ShieldedTransferCoordinator(CoroutineScope(Dispatchers.Unconfined))

    private fun newModel() = ShieldedTransferHoldModel("aa", wallet, legacy)

    /** Everything the app has in memory is made anew; the wallet and the device stay. */
    private fun startAppAgain() {
        legacy = newLegacy()
        coordinator = newCoordinator()
        model = newModel()
        compose.waitForIdle()
    }

    /** The parts of the form that are about the transfer, as `SendTransactionScreen` puts them together. */
    @Composable
    private fun Form() = ExampleTheme {
        colors = MaterialTheme.colorScheme
        val states by coordinator.states.collectAsState()
        val wallets by legacy.wallets.collectAsState()
        val legacyFailure by legacy.readFailure.collectAsState()
        val earlier = LegacyShieldedTransferHolds.holdOf(wallets, legacyFailure, "aa")
        val transfer = states["aa"]
        if (isOpen) {
            // On open and after every send, as `rememberShieldedTransferHold` reads it.
            LaunchedEffect(model, transfer) { model.refresh() }
            Column {
                ShieldedTransferHoldSection(
                    model,
                    Network.TESTNET,
                    isRunning = transfer is ShieldedTransferCoordinator.State.InFlight,
                    earlier = earlier,
                    forPoolPayment = forPoolPayment,
                )
                SubmitButton(
                    text = "Send",
                    isLoading = transfer is ShieldedTransferCoordinator.State.InFlight,
                    enabled = shieldedTransferOffered(transfer, model, earlier),
                    modifier = Modifier.testTag("send.submitButton"),
                ) { payments++ }
            }
            ShieldedTransferOutcome(transfer, onTold = { coordinator.told("aa") }, onLeave = { isOpen = false })
        }
    }

    /** The wallet saves its record before it sends, and then the outcome stays unknown. */
    private fun sendWithUnknownOutcome() {
        coordinator.start("aa") {
            wallet.onFile = heldBy(toBob)
            throw spendUnconfirmed("no answer")
        }
        compose.waitForIdle()
    }

    private fun reopen() {
        isOpen = true
        compose.waitForIdle()
    }

    private fun assertHeld() {
        compose.onNodeWithTag("send.shieldedTransfer.held")
            .assertIsDisplayed()
            .assertTextContains("1.50000000001 DASH to $bob")
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
    }

    private fun assertNotHeld() {
        compose.onNodeWithTag("send.shieldedTransfer.held").assertDoesNotExist()
        compose.onNodeWithTag("paymentHold.release").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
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
        sendWithUnknownOutcome()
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
        sendWithUnknownOutcome()
        reopen()
        compose.onNodeWithTag("send.paymentFailure").assertIsDisplayed()
        assertHeld()
    }

    /** The app has no record: what holds is what the wallet has on file. */
    @Test
    fun `should still hold after the app was started again, by the wallet's answer alone`() {
        compose.setContent { Form() }
        sendWithUnknownOutcome()
        compose.onNodeWithText("OK").performClick()
        reopen()

        repeat(2) {
            startAppAgain()
            compose.onNodeWithTag("send.paymentFailure").assertDoesNotExist()
            assertHeld()
        }
        assertEquals("nothing of it is on the device", emptySet<String>(), device.names)
    }

    @Test
    fun `should say that one is being sent, and hold after the device was turned`() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Form() }
        val proof = CompletableDeferred<Unit>()
        coordinator.start("aa") {
            wallet.onFile = heldBy(toBob)
            proof.await()
        }
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("send.shieldedTransfer.running").assertIsDisplayed()
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
        // The wallet lists it already, and refuses its release while it is sent.
        compose.onNodeWithTag("paymentHold.release").assertDoesNotExist()

        proof.completeExceptionally(spendUnconfirmed("no answer"))
        compose.waitForIdle()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("send.paymentFailure").assertIsDisplayed()
        compose.onNodeWithTag("send.shieldedTransfer.running").assertDoesNotExist()
        assertHeld()
    }

    @Test
    fun `should send again only after the confirmed release, which the wallet makes`() {
        compose.setContent { Form() }
        sendWithUnknownOutcome()
        coordinator.told("aa")
        compose.waitForIdle()

        compose.onNodeWithTag("paymentHold.release").performClick()
        compose.onNodeWithTag("paymentHold.release.warning", useUnmergedTree = true).assertTextEquals(
            "Sync the shielded balance first: a sync may settle this transfer with no risk. A release cancels " +
                "nothing. The transfer may have gone through, or may still, so a new payment may pay twice.",
        )
        compose.onNodeWithText("Cancel").performClick()
        assertHeld()
        assertEquals("the button alone releases nothing", emptyList<Any>(), wallet.released)

        compose.onNodeWithTag("paymentHold.release").performClick()
        compose.onNodeWithTag("paymentHold.release.confirm").performClick()
        compose.waitForIdle()
        assertEquals(listOf(toBob), wallet.released)
        assertNotHeld()
        startAppAgain()
        assertNotHeld()
    }

    /** The wallet's proof ends the hold by itself. */
    @Test
    fun `should send again without a release once a shielded sync settled the transfer`() {
        compose.setContent { Form() }
        sendWithUnknownOutcome()
        coordinator.told("aa")
        compose.waitForIdle()
        assertHeld()

        wallet.onSync = wallet::settle
        compose.onNodeWithTag("send.shieldedTransfer.sync").performClick()
        compose.waitForIdle()
        assertEquals(1, wallet.syncs)
        assertEquals(emptyList<Any>(), wallet.released)
        assertNotHeld()
    }

    /** The wallet refuses a release while a shielded transfer or a tip from it is being sent. */
    @Test
    fun `should stay held when the wallet refuses the release, and say why`() {
        wallet.onFile = heldBy(toBob)
        wallet.releaseError = IllegalStateException("a shielded transfer from this wallet is being sent")
        compose.setContent { Form() }
        compose.onNodeWithTag("paymentHold.release").performClick()
        compose.onNodeWithTag("paymentHold.release.confirm").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.actionFailure")
            .assertTextEquals("a shielded transfer from this wallet is being sent")
        assertHeld()
    }

    /** A release dialog belongs to its transfer, not to its place in the list. */
    @Test
    fun `should close a release dialog with its transfer, and never move it to another one`() {
        val toCarol = unresolvedTransfer(recipient = ByteArray(43) { 8 }, amount = 5u, activityId = 10)
        wallet.onFile = heldBy(toBob, toCarol)
        compose.setContent { Form() }
        compose.onAllNodesWithTag("paymentHold.release")[0].performClick()
        compose.onNodeWithTag("paymentHold.release.confirm").assertIsDisplayed()

        // A shielded sync settled the first one while its dialog was open.
        wallet.onFile = heldBy(toCarol)
        runBlocking { model.refresh() }
        compose.waitForIdle()
        compose.onNodeWithTag("paymentHold.release.confirm").assertDoesNotExist()
        compose.onAllNodesWithTag("paymentHold.release").assertCountEquals(1)
        assertEquals("nothing was released that the user did not choose", emptyList<Any>(), wallet.released)
    }

    @Test
    fun `should release the transfer whose dialog was confirmed`() {
        val toCarol = unresolvedTransfer(recipient = ByteArray(43) { 8 }, amount = 5u, activityId = 10)
        wallet.onFile = heldBy(toBob, toCarol)
        compose.setContent { Form() }
        compose.onAllNodesWithTag("paymentHold.release")[1].performClick()
        compose.onNodeWithTag("paymentHold.release.confirm").performClick()
        compose.waitForIdle()
        assertEquals(listOf(toCarol), wallet.released)

        compose.onAllNodesWithTag("paymentHold.release").assertCountEquals(1)
        compose.onNodeWithTag("paymentHold.release").performClick()
        compose.onNodeWithTag("paymentHold.release.confirm").performClick()
        compose.waitForIdle()
        assertEquals(listOf(toCarol, toBob), wallet.released)
        assertNotHeld()
    }

    @Test
    fun `should show a saved spend that cannot be read, and release it with the same warning`() {
        wallet.onFile = heldBy(unreadable = true)
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.unreadable")
            .assertTextContains("A saved shielded spend of this wallet cannot be read", substring = true)
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
        compose.onNodeWithTag("paymentHold.release").assertDoesNotExist()

        compose.onNodeWithTag("paymentHold.releaseUnreadable").performClick()
        compose.onNodeWithTag("paymentHold.releaseUnreadable.warning", useUnmergedTree = true)
            .assertTextContains("Sync the shielded balance first", substring = true)
            .assertTextContains("A release cancels nothing.", substring = true)
            .assertTextContains("so a new payment may pay twice.", substring = true)
        assertEquals(0, wallet.unreadableReleases)
        compose.onNodeWithTag("paymentHold.releaseUnreadable.confirm").performClick()
        compose.waitForIdle()
        assertEquals(1, wallet.unreadableReleases)
        compose.onNodeWithTag("send.shieldedTransfer.unreadable").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }

    /** After a wallet was deleted and added again, until its paying account is bound. */
    @Test
    fun `should hold by a transfer whose amount and recipient the wallet cannot read`() {
        wallet.onFile = heldBy(unresolvedTransfer(recipient = null, amount = null, fee = null))
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.held")
            .assertTextContains("An amount and a recipient the wallet cannot read")
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
        compose.onNodeWithTag("paymentHold.release").assertIsDisplayed()
    }

    @Test
    fun `should keep the form open for another try after a refusal`() {
        compose.setContent { Form() }
        coordinator.start("aa") { throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT) }
        compose.waitForIdle()
        compose.onNodeWithTag("send.paymentFailure").assertTextContains("Nothing was sent.", substring = true)
        compose.onNodeWithTag("send.shieldedTransfer.held").assertDoesNotExist()
        compose.onNodeWithText("OK").performClick()
        compose.waitForIdle()
        assertEquals(true, isOpen)
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }

    /** A tap that got past a form which had not read the hold yet: the wallet refuses, with nothing sent. */
    @Test
    fun `should say that the wallet refused a held transfer, and then show the hold`() {
        wallet.readError = IOException("store busy")
        wallet.onFile = heldBy(toBob)
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.notRead").assertTextContains("store busy", substring = true)
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()

        wallet.readError = null
        coordinator.start("aa") {
            throw nativeWalletError(133, "An earlier shielded transfer from this wallet is not settled", PaymentDelivery.NOT_SENT)
        }
        compose.waitForIdle()
        compose.onNodeWithText("Not sent").assertIsDisplayed()
        compose.onNodeWithTag("send.paymentFailure")
            .assertTextContains("An earlier shielded transfer from this wallet is not settled", substring = true)
        compose.onNodeWithText("OK").performClick()
        compose.waitForIdle()
        assertEquals("nothing was sent, so the form stays", true, isOpen)
        compose.onNodeWithTag("send.shieldedTransfer.notRead").assertDoesNotExist()
        assertHeld()
    }

    @Test
    fun `should show a refusal and a hold as errors`() {
        compose.setContent { Form() }
        coordinator.start("aa") { throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT) }
        compose.waitForIdle()
        assertEquals(colors.error, colorOf("send.paymentFailure"))
        coordinator.told("aa")
        sendWithUnknownOutcome()
        assertEquals(colors.error, colorOf("send.paymentFailure"))
        assertEquals(colors.error, colorOf("send.shieldedTransfer.held.note"))
    }

    @Test
    fun `should say that a transfer is complete, and close the form`() {
        compose.setContent { Form() }
        coordinator.start("aa") {}
        compose.waitForIdle()
        compose.onNodeWithTag("send.successMessage").assertTextContains("Shielded transfer complete")
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        assertEquals(false, isOpen)
        assertEquals(null, coordinator.states.value["aa"])
    }

    /** `ShieldedFundScreen`: the wallet refuses a shield for the same recipient only, so it is a notice. */
    @Test
    fun `should show the hold as a notice without a release where a payment into the pool is made`() {
        forPoolPayment = true
        wallet.onFile = heldBy(toBob, unreadable = true)
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.held").assertTextContains("1.50000000001 DASH to $bob")
        compose.onNodeWithTag("send.shieldedTransfer.held.note", useUnmergedTree = true)
            .assertTextEquals(ShieldedTransferHoldText.POOL_NOTICE)
        compose.onNodeWithTag("send.shieldedTransfer.unreadable").assertIsDisplayed()
        compose.onNodeWithTag("paymentHold.release").assertDoesNotExist()
        compose.onNodeWithTag("paymentHold.releaseUnreadable").assertDoesNotExist()
    }

    /** The wallet refuses a held payment all the same. */
    @Test
    fun `should show nothing where a payment into the pool is made and the hold could not be read`() {
        forPoolPayment = true
        wallet.readError = IOException("shielded support not configured")
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.notRead").assertDoesNotExist()
        compose.onNodeWithTag("send.shieldedTransfer.read").assertDoesNotExist()
    }

    // Migration: the record by which an earlier version of the app held the wallet

    private fun leaveEarlierRecord() {
        runBlocking { device.edit { it[stringPreferencesKey("shielded_transfer.aa")] = "{}" } }
        legacy = newLegacy()
        model = newModel()
    }

    @Test
    fun `should stay held by an earlier version's record until the wallet's hold could be read`() {
        leaveEarlierRecord()
        wallet.readError = IOException("no coordinator")
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion")
            .assertTextEquals(ShieldedTransferHoldText.EARLIER_VERSION_RECORD)
        compose.onNodeWithTag("send.shieldedTransfer.notRead").assertTextContains("no coordinator", substring = true)
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
        startAppAgain()
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()
        assertEquals(setOf("shielded_transfer.aa"), device.names)

        // The transfer it stood for is still open: the wallet holds from here on.
        wallet.readError = null
        wallet.onFile = heldBy(toBob)
        compose.onNodeWithTag("send.shieldedTransfer.read").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion").assertDoesNotExist()
        assertEquals("the record is removed", emptySet<String>(), device.names)
        assertHeld()
    }

    @Test
    fun `should end an earlier version's hold once the wallet answered that nothing is open`() {
        leaveEarlierRecord()
        compose.setContent { Form() }
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion").assertDoesNotExist()
        assertNotHeld()
        assertEquals(emptySet<String>(), device.names)
    }

    /** Send is off meanwhile, so the form says why. */
    @Test
    fun `should say that an earlier version's records are being read, and keep Send off meanwhile`() {
        runBlocking { device.edit { it[stringPreferencesKey("shielded_transfer.bb")] = "{}" } }
        val slowRead = CompletableDeferred<Unit>()
        device.beforeRead = {
            device.beforeRead = {}
            slowRead.await()
        }
        legacy = newLegacy()
        model = newModel()
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion.reading")
            .assertTextEquals(ShieldedTransferHoldText.EARLIER_VERSION_READING)
        assertEquals("it is no error", colors.onSurfaceVariant, colorOf("send.shieldedTransfer.earlierVersion.reading"))
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion").assertDoesNotExist()
        compose.onNodeWithTag("send.shieldedTransfer.read").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()

        slowRead.complete(Unit)
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion.reading").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }

    /** Only a shielded transfer waits for the records. */
    @Test
    fun `should say nothing of an earlier version's records where a payment into the pool is made`() {
        forPoolPayment = true
        val slowRead = CompletableDeferred<Unit>()
        device.beforeRead = {
            device.beforeRead = {}
            slowRead.await()
        }
        legacy = newLegacy()
        model = newModel()
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion.reading").assertDoesNotExist()
        slowRead.complete(Unit)
    }

    @Test
    fun `should send nothing while an earlier version's records cannot be read`() {
        runBlocking { device.edit { it[stringPreferencesKey("shielded_transfer.aa")] = "{}" } }
        device.readError = IOException("not now")
        legacy = newLegacy()
        model = newModel()
        compose.setContent { Form() }
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion").assertTextContains("not now", substring = true)
        compose.onNodeWithTag("send.submitButton").assertIsNotEnabled()

        device.readError = null
        compose.onNodeWithTag("send.shieldedTransfer.read").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion").assertDoesNotExist()
        compose.onNodeWithTag("send.submitButton").assertIsEnabled()
    }
}
