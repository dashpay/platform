package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.testing.spendUnconfirmed
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.text.DateFormat
import java.util.Date

/** The words for the wallet's hold after a shielded transfer of unknown outcome. */
class ShieldedTransferHoldTextTest {

    private val address = DashAddress.encodeOrchard(ByteArray(43) { 7 }, Network.TESTNET)

    @Test
    fun `should name the amount and the recipient as the wallet lists them`() {
        assertEquals(
            "1.50000000001 DASH to $address",
            ShieldedTransferHoldText.title(unresolvedTransfer(), Network.TESTNET),
        )
    }

    /** After a wallet was removed and added again the wallet may not know them yet. */
    @Test
    fun `should say what the wallet could not read`() {
        assertEquals(
            "1.50000000001 DASH to a recipient the wallet cannot read",
            ShieldedTransferHoldText.title(unresolvedTransfer(recipient = null), Network.TESTNET),
        )
        assertEquals(
            "An amount the wallet cannot read, to $address",
            ShieldedTransferHoldText.title(unresolvedTransfer(amount = null), Network.TESTNET),
        )
        assertEquals(
            "An amount and a recipient the wallet cannot read",
            ShieldedTransferHoldText.title(unresolvedTransfer(recipient = null, amount = null), Network.TESTNET),
        )
    }

    @Test
    fun `should say when it was started, its fee and that it was sent again, where known`() {
        val started = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(1_798_000_000_000))
        // The wallet's counter is no number of sends: it can jump to its whole allowance in one claim.
        // And a claim is saved before the send, so a sync that was interrupted may not have sent it.
        for (counter in listOf(1u, 2u, 12u)) {
            val details = ShieldedTransferHoldText.details(unresolvedTransfer(rebroadcasts = counter))
            assertEquals("Started $started. Fee 0.0015 DASH. A shielded sync has tried to send it again.", details)
            assertFalse("no count is shown", details.contains("time(s)"))
        }
        assertEquals("Started $started. Fee 0.0015 DASH.", ShieldedTransferHoldText.details(unresolvedTransfer()))
        assertEquals("", ShieldedTransferHoldText.details(unresolvedTransfer(fee = null, startedAtMs = null)))
    }

    /** A private balance move pays the wallet itself, and a payment into the pool for an own address is never refused. */
    @Test
    fun `should say that the wallet itself is no recipient the hold refuses a payment into the pool for`() {
        assertTrue(
            ShieldedTransferHoldText.HELD_NOTE.contains(
                "no payment into the shielded pool for the same recipient, unless that is this wallet itself.",
            ),
        )
        assertTrue(ShieldedTransferHoldText.POOL_NOTICE.contains("One to this wallet's own address goes through"))
        assertTrue(ShieldedTransferHoldText.HELD_NOTE.contains("it sends no other shielded transfer"))
    }

    @Test
    fun `should tell the user to sync first and that a release cancels nothing`() {
        for (text in listOf(
            ShieldedTransferHoldText.RELEASE_DIALOG_TEXT,
            ShieldedTransferHoldText.RELEASE_UNREADABLE_DIALOG_TEXT,
        )) {
            assertTrue(text, text.startsWith("Sync the shielded balance first"))
            assertTrue(text, text.contains("A release cancels nothing."))
            assertTrue(text, text.endsWith("so a new payment may pay twice."))
        }
    }

    @Test
    fun `should report a payment into the pool that the wallet refused for the hold as not sent`() {
        val failure = ShieldedTransferHoldText.poolPaymentFailure(
            nativeWalletError(133, "An earlier shielded transfer from this wallet is not settled", PaymentDelivery.NOT_SENT),
        )
        assertEquals("Not sent", failure.title)
        assertFalse("it holds no slot: nothing left the wallet", failure.holdsSlot)
        assertEquals(
            "Nothing was sent. This request cannot go through as it is. " + ShieldedTransferHoldText.POOL_PAYMENT_REFUSED,
            failure.message,
        )
        assertFalse(failure.message.contains("may have gone through"))
        assertFalse(failure.releasableAfterReconciliation)
    }

    @Test
    fun `should leave every other failure of a payment into the pool as it is`() {
        val error = spendUnconfirmed("no answer")
        val unconfirmed = ShieldedTransferHoldText.poolPaymentFailure(error)
        assertEquals(PaymentFailure.of(error), unconfirmed)
        assertEquals("May have gone through", unconfirmed.title)
        assertTrue(unconfirmed.holdsSlot)
    }

    @Test
    fun `should say nothing when deleting a wallet that holds nothing`() {
        assertNull(ShieldedTransferHoldText.deleteWalletParagraph(heldBy()))
    }

    @Test
    fun `should say that a shielded transfer may still go through and that the wallet stays held when added again`() {
        val one = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unresolvedTransfer()))!!
        assertTrue(one, one.startsWith("A shielded transfer of this wallet may already have gone through or may still do so."))
        assertTrue(one, one.contains("Deleting the wallet does not cancel anything"))
        assertTrue(one, one.contains("the wallet stays held if you add it again"))
        val two = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unresolvedTransfer(), unresolvedTransfer()))!!
        assertTrue(two, two.startsWith("2 shielded transfers of this wallet"))
    }

    /** One that is being sent has no record yet while it proves. */
    @Test
    fun `should say the same of a transfer that this session is sending`() {
        val running = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(), isRunning = true)!!
        assertTrue(running, running.startsWith("A shielded transfer of this wallet may already have gone through"))
        val listed = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unresolvedTransfer()), isRunning = true)!!
        assertTrue("it is not counted twice", listed.startsWith("A shielded transfer of this wallet"))
    }

    /** Not read is not none. */
    @Test
    fun `should keep the warning when the wallet's hold could not be read`() {
        val notRead = ShieldedTransferHoldText.deleteWalletParagraph(null)!!
        assertTrue(notRead, notRead.contains("could not be read"))
        assertTrue(notRead, notRead.contains("the wallet stays held by it if you add it again"))
    }

    /** The wallet keeps such a record through a deletion too, until the user releases it. */
    @Test
    fun `should say that a spend that cannot be read may still go through and holds the wallet when added again`() {
        val unreadable = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unreadable = true))!!
        assertTrue(unreadable, unreadable.startsWith("A saved shielded spend of this wallet cannot be read"))
        assertTrue(unreadable, unreadable.contains("may already have gone through or may still do so"))
        assertTrue(unreadable, unreadable.contains("Deleting the wallet does not cancel anything"))
        assertTrue(unreadable, unreadable.contains("the wallet stays held if you add it again"))
        assertTrue("no sync settles it", unreadable.endsWith("until you release it."))
    }

    @Test
    fun `should say both where a transfer is open and a saved spend cannot be read`() {
        val both = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unresolvedTransfer(), unreadable = true))!!
        assertTrue(both, both.startsWith("A shielded transfer of this wallet, and a saved shielded spend that cannot be read,"))
        assertTrue(both, both.contains("the wallet stays held if you add it again"))
        assertTrue(both, both.endsWith("and until you release the spend that cannot be read."))
        val running = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unreadable = true), isRunning = true)!!
        assertEquals(both, running)
    }

    @Test
    fun `should say that a release of what cannot be read does not cover a spend that stops reading later`() {
        assertTrue(ShieldedTransferHoldText.UNREADABLE.endsWith("a spend that stops reading later holds the wallet again."))
    }

    /**
     * The wallet refuses for the open transfer's recipient, and for anyone but itself where it
     * cannot read that recipient or a saved spend. So the text does not say whom the earlier one paid.
     */
    @Test
    fun `should not claim that the earlier transfer paid the recipient of a refused payment into the pool`() {
        val text = ShieldedTransferHoldText.POOL_PAYMENT_REFUSED
        assertTrue(text, text.startsWith("An earlier shielded transfer from this wallet is not settled, so this payment was not sent."))
        assertFalse(text, text.contains("to this recipient"))
        assertTrue(text, text.contains("for its recipient, unless that is this wallet itself,"))
        assertTrue(text, text.contains("where it cannot read the recipient, or a saved spend of its own, none for anyone but itself"))
        assertTrue("no sync settles it", text.contains("A spend that cannot be read ends only by its release."))
    }

    /** The read that was started at the tap came before the wallet saved the transfer's record. */
    @Test
    fun `should keep the warning of a transfer that is being sent whatever the wallet lists yet`() {
        val atTap = ShieldedTransferAtDelete.atTap(ShieldedTransferCoordinator.State.InFlight)
        val warning = atTap.paragraph!!
        assertTrue(warning, warning.startsWith("A shielded transfer of this wallet may already have gone through"))
        assertEquals("the wallet listed nothing yet", warning, atTap.answered(heldBy()).paragraph)
        assertEquals("nor does a read that failed", warning, atTap.answered(null).paragraph)
        assertEquals(atTap, atTap.afterTransferBecame(ShieldedTransferCoordinator.State.InFlight))
    }

    /** It ended with an unknown outcome: the warning never goes because it ended. */
    @Test
    fun `should say that the hold is not known once the transfer of the delete tap ended, until it is read again`() {
        val failed = ShieldedTransferCoordinator.State.Failed(PaymentFailure.of(spendUnconfirmed("no answer")))
        for (ended in listOf(failed, ShieldedTransferCoordinator.State.Completed, null)) {
            // An answer from before the end said that nothing is open.
            val atTap = ShieldedTransferAtDelete.atTap(ShieldedTransferCoordinator.State.InFlight).answered(heldBy())
            val after = atTap.afterTransferBecame(ended)
            assertEquals("nothing read before counts", ShieldedTransferAtDelete(), after)
            assertTrue("$ended", after.paragraph!!.contains("could not be read"))
            assertTrue("a read that fails keeps it", after.answered(null).paragraph!!.contains("could not be read"))

            val listed = after.answered(heldBy(unresolvedTransfer())).paragraph!!
            assertTrue(listed, listed.startsWith("A shielded transfer of this wallet may already have gone through"))
            assertNull("only the wallet's answer ends the warning", after.answered(heldBy()).paragraph)
        }
    }

    @Test
    fun `should take what the delete confirmation says from the tap alone when no transfer ran`() {
        for (notRunning in listOf(null, ShieldedTransferCoordinator.State.Completed)) {
            val atTap = ShieldedTransferAtDelete.atTap(notRunning)
            assertTrue("until the wallet answered, not read is not none", atTap.paragraph!!.contains("could not be read"))
            assertNull("the wallet holds nothing", atTap.answered(heldBy()).paragraph)
            assertTrue(atTap.answered(heldBy(unresolvedTransfer())).paragraph!!.contains("stays held if you add it again"))
            // Nothing ran at the tap, so nothing that happens to the session's transfer reads again.
            val answered = atTap.answered(heldBy())
            assertEquals(answered, answered.afterTransferBecame(null))
            assertEquals(answered, answered.afterTransferBecame(ShieldedTransferCoordinator.State.Completed))
        }
    }

    @Test
    fun `should put the paragraph after the wallet's delete message`() {
        val paragraph = ShieldedTransferHoldText.deleteWalletParagraph(heldBy(unresolvedTransfer()))
        val message = PendingOperationText.deleteWalletMessage(0, paragraph)
        assertTrue(message.contains("cannot be undone"))
        assertFalse(message.contains("pending operation"))
        assertTrue(message.endsWith("\n\n" + paragraph))
        val both = PendingOperationText.deleteWalletMessage(2, paragraph)
        assertTrue(both.contains("2 pending operations whose"))
        assertTrue(both.endsWith("\n\n" + paragraph))
        assertEquals(PendingOperationText.deleteWalletMessage(1), PendingOperationText.deleteWalletMessage(1, null))
    }
}
