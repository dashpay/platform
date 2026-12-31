package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedSpendPlan
import org.dashfoundation.example.services.shielded.InMemoryPreferences
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.testing.spendUnconfirmed
import org.dashfoundation.example.ui.dashpay.ShieldedIdentityBalanceRead
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
import org.dashfoundation.example.ui.wallet.FakeShieldedTransferHoldWallet
import org.dashfoundation.example.ui.wallet.ShieldedTransferHoldModel
import org.dashfoundation.example.ui.wallet.heldBy
import org.dashfoundation.example.ui.wallet.unresolvedTransfer
import org.dashfoundation.example.util.DashAddress
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.io.IOException

/** What an identity's page shows of its private balance, and when it offers to move it (TEST_PLAN DP-68). */
@RunWith(RobolectricTestRunner::class)
class PrivateBalanceSectionTest {

    @get:Rule
    val compose = createComposeRule()

    private var balance by mutableStateOf<ShieldedIdentityBalance?>(null)
    private var movable by mutableStateOf(0L)
    private var isMoving by mutableStateOf(false)
    private var canMove by mutableStateOf(true)
    private var isAccountProved by mutableStateOf(true)
    private var failure by mutableStateOf<String?>(null)
    private var isBusy by mutableStateOf(false)
    private var isBalanceBusy by mutableStateOf(false)
    private var held by mutableStateOf(0L)
    private var prepares = 0
    private var moves = 0

    private fun setContent() = compose.setContent {
        PrivateBalanceSection(
            balance = ShieldedIdentityBalanceRead(balance, isBusy = isBalanceBusy),
            held = held,
            received = failure?.let { ReceivedPaymentsRead(failure = it) } ?: ReceivedPaymentsRead(
                ReceivedShieldedPayments(true, isAccountProved, true, 150_000_000, movable, 0, emptyList()),
                isBusy = isBusy,
            ),
            isMoving = isMoving,
            canMove = canMove,
            isPreparing = false,
            error = null,
            onPrepare = { prepares++ },
            onMove = { moves++ },
        )
    }

    private fun node(tag: String = "") = compose.onNodeWithTag("identity.privateBalance$tag", useUnmergedTree = true)

    private fun available(credits: Long) = ShieldedIdentityBalance.Available(0x4000_0002, credits)

    @Test
    fun `should offer to prepare an account that is not proved, and nothing else`() {
        balance = ShieldedIdentityBalance.Unverified
        movable = 9
        setContent()
        node(".prepare").performClick()
        assertEquals(1, prepares)
        node(".move").assertDoesNotExist()
        node(".belowFee").assertDoesNotExist()
        balance = ShieldedIdentityBalance.Unavailable(0x4000_0002)
        compose.waitForIdle()
        node(".prepare").assertDoesNotExist()
        node(".move").assertDoesNotExist()
    }

    @Test
    fun `should offer to move what a private payment can move`() {
        balance = available(1_000_000_000)
        movable = 850_000_000
        setContent()
        node(".move").assertIsEnabled().performClick()
        assertEquals(1, moves)
        node(".belowFee").assertDoesNotExist()
        // What a busy wallet left standing can be spent by now
        isBusy = true
        compose.waitForIdle()
        node(".move").assertIsNotEnabled()
        isBusy = false
        compose.waitForIdle()
        node(".move").assertIsEnabled()
        canMove = false
        compose.waitForIdle()
        node(".move").assertIsNotEnabled()
        isMoving = true
        compose.waitForIdle()
        node(".move").assertDoesNotExist()
        node(".moving").assertExists()
    }

    @Test
    fun `should say that a balance the fee would take cannot be moved`() {
        balance = available(123_000_000)
        setContent()
        node(".move").assertDoesNotExist()
        // Many small payments cost more than the least fee, and can come to more than it
        node(".belowFee").assertTextEquals(
            "This cannot be moved now: the fee would take all of it. A private payment costs at least 0.0015 DASH, " +
                "and more when it is made of many small ones.",
        )
        isBusy = true
        compose.waitForIdle()
        node(".belowFee").assertDoesNotExist()
        isBusy = false
        // An older balance does not go with a newer answer about what can be moved
        isBalanceBusy = true
        compose.waitForIdle()
        node(".belowFee").assertDoesNotExist()
        node(".busy").assertTextEquals("The shielded store is busy. Reading again shortly.")
        isBalanceBusy = false
        balance = available(0)
        compose.waitForIdle()
        node(".belowFee").assertDoesNotExist()
        node(".busy").assertDoesNotExist()
    }

    /** The balance can be read before the payments are, which then stand as they were before the account was proved. */
    @Test
    fun `should not say that a balance cannot be moved by an answer from before the account was proved`() {
        balance = available(1_000_000_000)
        isAccountProved = false
        setContent()
        node(".move").assertDoesNotExist()
        node(".belowFee").assertDoesNotExist()
    }

    @Test
    fun `should say why it does not offer to move a balance it could not read about`() {
        balance = available(1_000_000_000)
        failure = "no store"
        setContent()
        node(".move").assertDoesNotExist()
        node(".notRead").assertTextContains("no store", substring = true)
        balance = available(0)
        compose.waitForIdle()
        node(".notRead").assertDoesNotExist()
    }

    @Test
    fun `should show what an unsettled payment holds beside a balance that leaves it out`() {
        balance = available(0)
        setContent()
        node(".held").assertDoesNotExist()
        held = 1_000_000_000
        compose.waitForIdle()
        node(".held").assertExists()
        compose.onNodeWithText("0.01 DASH", useUnmergedTree = true).assertExists()
    }

    private val plan = ShieldedSpendPlan(
        ShieldedSpendKind.Transfer, 0, amount = 850_000_000, recipientAmount = 850_000_000, fee = 150_000_000,
        totalInput = 1_000_000_000, totalDebited = 1_000_000_000, noteCount = 1, digest = ByteArray(32),
    )
    private val move = PrivateBalanceMove(0x4000_0002, ByteArray(43) { 7 }, plan, balance = 1_000_000_007)

    /** The wallet, which outlives the app's process, as does what the device keeps. */
    private val wallet = FakeShieldedTransferHoldWallet()
    private val device = InMemoryPreferences()
    private val toOwn = unresolvedTransfer(amount = 850_000_000u, accountIndex = 0x4000_0002u)
    private val own = DashAddress.encodeOrchard(ByteArray(43) { 7 }, Network.TESTNET)

    private var legacy by mutableStateOf(newLegacy())
    private var coordinator by mutableStateOf(newCoordinator())
    private var model by mutableStateOf(newModel())
    private var planned by mutableStateOf<PrivateBalanceMove?>(null)
    private var notStarted = 0
    private val paid = mutableListOf<PrivateBalanceMove>()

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

    /** The identity's page with the wallet's transfers, whose payment is [pay]. */
    private fun setTransferContent(pay: suspend () -> Unit) {
        balance = available(1_000_000_007)
        movable = 850_000_000
        compose.setContent {
            val states by coordinator.states.collectAsState()
            val wallets by legacy.wallets.collectAsState()
            val legacyFailure by legacy.readFailure.collectAsState()
            // On open and after every send, as `rememberShieldedTransferHold` reads it.
            LaunchedEffect(model, states["aa"]) { model.refresh() }
            // As the identity's page has them: one below the other
            Column {
                PrivateBalanceTransfer(
                    coordinator, "aa", model, Network.TESTNET,
                    LegacyShieldedTransferHolds.holdOf(wallets, legacyFailure, "aa"),
                    planned, onClose = { planned = null }, onNotStarted = { notStarted++ },
                    pay = {
                        paid += it
                        pay()
                    },
                ) { isMoving, isOffered ->
                    PrivateBalanceSection(
                        balance = ShieldedIdentityBalanceRead(balance),
                        held = held,
                        received = ReceivedPaymentsRead(
                            ReceivedShieldedPayments(true, true, true, 150_000_000, movable, 0, emptyList()),
                        ),
                        isMoving = isMoving,
                        canMove = isOffered,
                        isPreparing = false,
                        error = null,
                        onPrepare = {},
                        onMove = { planned = move },
                    )
                }
            }
        }
    }

    private fun confirmMove() {
        node(".move").performClick()
        compose.onNodeWithTag("privateBalance.move.confirm").performClick()
        compose.waitForIdle()
    }

    /** The wallet saves its record before it sends, and then the outcome stays unknown. */
    private fun mayHaveBeenSent(): Nothing {
        wallet.onFile = heldBy(toOwn)
        throw spendUnconfirmed("detail")
    }

    private fun assertHeld() {
        compose.onNodeWithTag("send.shieldedTransfer.held").assertTextContains("0.0085 DASH to $own")
        node(".move").assertIsNotEnabled()
    }

    @Test
    fun `should hold a move that may have been sent by the wallet's own hold, also after a start of the app`() {
        setTransferContent { mayHaveBeenSent() }
        confirmMove()
        assertEquals(listOf(move), paid)
        compose.onNodeWithTag("send.paymentFailure").assertExists()
        compose.onNodeWithText("OK").performClick()
        assertHeld()

        // Neither what the account has now nor a start of the app ends it
        movable = 1
        compose.waitForIdle()
        assertHeld()
        startAppAgain()
        assertHeld()
        assertEquals("nothing is sent twice", 1, paid.size)
        assertEquals("the app keeps no record of it", emptySet<String>(), device.names)

        compose.onNodeWithTag("paymentHold.release").performClick()
        compose.onNodeWithTag("paymentHold.release.confirm").performClick()
        compose.waitForIdle()
        assertEquals("the wallet releases it", listOf(toOwn), wallet.released)
        compose.onNodeWithTag("send.shieldedTransfer.held").assertDoesNotExist()
        node(".move").assertIsEnabled()
    }

    /** The wallet's proof ends the hold by itself. */
    @Test
    fun `should offer to move again once a shielded sync settled the move`() {
        setTransferContent { mayHaveBeenSent() }
        confirmMove()
        compose.onNodeWithText("OK").performClick()
        assertHeld()

        wallet.settle()
        runBlocking { model.refresh() }
        compose.waitForIdle()
        compose.onNodeWithTag("send.shieldedTransfer.held").assertDoesNotExist()
        node(".move").assertIsEnabled()
        assertEquals(emptyList<Any>(), wallet.released)
    }

    @Test
    fun `should send a confirmed move once, and nothing beside another transfer of the wallet`() {
        val proof = CompletableDeferred<Unit>()
        setTransferContent { proof.await() }
        confirmMove()
        node(".moving").assertExists()
        node(".move").assertDoesNotExist()
        // Planned while the first one had not started
        planned = move
        compose.onNodeWithTag("privateBalance.move.confirm").performClick()
        compose.waitForIdle()
        assertEquals(1, notStarted)
        assertEquals(1, paid.size)

        proof.complete(Unit)
        compose.onNodeWithTag("send.successMessage").assertExists()
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        node(".move").assertIsEnabled()
        startAppAgain()
        node(".move").assertIsEnabled()
    }

    /** Migration: the records by which an earlier version of the app held a wallet. */
    @Test
    fun `should not move while it cannot read whether an earlier version left a transfer on hold`() {
        device.readError = IOException("not now")
        legacy = newLegacy()
        model = newModel()
        setTransferContent {}
        node(".move").assertIsNotEnabled()
        compose.onNodeWithTag("send.shieldedTransfer.earlierVersion").assertTextContains("not now", substring = true)
        device.readError = null
        compose.onNodeWithTag("send.shieldedTransfer.read").performClick()
        compose.waitForIdle()
        node(".move").assertIsEnabled()
    }

    @Test
    fun `should show the exact amount and fee before anything is sent`() {
        var confirmed = 0
        assertEquals(7, move.left)
        compose.setContent { MovePrivateBalanceDialog(move, onDismiss = {}, onConfirm = { confirmed++ }) }
        for ((tag, text) in listOf("amount" to "0.0085 DASH", "fee" to "0.0015 DASH", "left" to "0.00000000007 DASH")) {
            compose.onNodeWithTag("privateBalance.move.$tag").assertExists()
            compose.onNodeWithText(text, useUnmergedTree = true).assertExists()
        }
        assertEquals(0, confirmed)
        compose.onNodeWithTag("privateBalance.move.confirm").performClick()
        assertEquals(1, confirmed)
    }
}
