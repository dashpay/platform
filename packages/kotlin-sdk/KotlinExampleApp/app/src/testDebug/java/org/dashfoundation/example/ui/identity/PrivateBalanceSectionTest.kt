package org.dashfoundation.example.ui.identity

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedSpendPlan
import org.dashfoundation.example.ui.dashpay.ShieldedIdentityBalanceRead
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** What an identity's page shows of its private balance, and when it offers to move it (TEST_PLAN DP-68). */
@RunWith(RobolectricTestRunner::class)
class PrivateBalanceSectionTest {

    @get:Rule
    val compose = createComposeRule()

    private var balance by mutableStateOf<ShieldedIdentityBalance?>(null)
    private var movable by mutableStateOf(0L)
    private var isMoving by mutableStateOf(false)
    private var canMove by mutableStateOf(true)
    private var prepares = 0
    private var moves = 0

    private fun setContent() = compose.setContent {
        PrivateBalanceSection(
            balance = ShieldedIdentityBalanceRead(balance),
            received = ReceivedPaymentsRead(ReceivedShieldedPayments(true, true, true, 150_000_000, movable, 0, emptyList())),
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
        node(".belowFee").assertTextContains("at least 0.0015 DASH", substring = true)
        balance = available(0)
        compose.waitForIdle()
        node(".belowFee").assertDoesNotExist()
    }

    @Test
    fun `should show the exact amount and fee before anything is sent`() {
        var confirmed = 0
        val plan = ShieldedSpendPlan(
            ShieldedSpendKind.Transfer, 0, amount = 850_000_000, recipientAmount = 850_000_000, fee = 150_000_000,
            totalInput = 1_000_000_000, totalDebited = 1_000_000_000, noteCount = 1, digest = ByteArray(32),
        )
        val move = PrivateBalanceMove(0x4000_0002, ByteArray(43), plan, balance = 1_000_000_007)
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
