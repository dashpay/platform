package org.dashfoundation.example.ui.masternodes

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.example.testing.consensusRefusal
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.PLATFORM_REFUSAL_NOTE
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The wording and the form rules of the tracked masternode screens. The
 * errors stand in for what the native wallet reports for
 * `platform_wallet_manager_tracked_masternode_withdraw`; no native library
 * is loaded.
 */
class TrackedMasternodeSupportTest {

    /** `ErrorMasternodeWithdrawalUnconfirmed` (42), which Rust classes as possibly sent. */
    private fun withdrawalUnconfirmed(delivery: PaymentDelivery? = PaymentDelivery.MAYBE_SENT) =
        nativeWalletError(42, "the withdrawal was sent but its result was not proved", delivery)

    /**
     * `ErrorInvalidParameter` (2) as the FFI builds it for key text it cannot
     * read or a role it does not know: refused at the boundary, before any
     * wallet error exists, so it carries no class.
     */
    private fun refusedAtTheBoundary() = nativeWalletError(2, "not a valid private key", delivery = null)

    /** `ErrorInvalidParameter` (2) from the wallet: a key that is not the chosen role's. Classed as not sent. */
    private fun refusedByTheWallet() =
        nativeWalletError(2, "this key does not match the masternode's owner key", PaymentDelivery.NOT_SENT)

    /** A value the JNI boundary refuses (code 1) before the FFI is called. */
    private fun refusedByJni() =
        DashSdkError.fromNative(DashSDKException(1, "amountCredits must be non-negative"))

    @Test
    fun shouldShortenAProTxHashInDisplayOrder() {
        val wire = ByteArray(32) { it.toByte() }
        // Display order is the bytes reversed: 1f 1e 1d … 02 01 00.
        assertEquals("1f1e1d…020100", MasternodeDisplay.proTxHashShort(wire))
        assertEquals("0a0a", MasternodeDisplay.proTxHashShort(byteArrayOf(0x0a, 0x0a)))
    }

    @Test
    fun shouldWordTheRecordsAsTheSwiftAppDoes() {
        assertEquals("Evonode", MasternodeDisplay.typeName(true))
        assertEquals("Masternode", MasternodeDisplay.typeName(false))
        assertEquals(
            listOf("Active", "Inactive", "Retired", "Unknown", "Unknown"),
            listOf(0, 1, 2, 3, 9).map(MasternodeDisplay::statusName),
        )
        assertEquals("Payout address", MasternodeDisplay.roleName(MasternodeKeyRole.OWNER_PAYOUT))
        assertEquals("Owner key", MasternodeDisplay.withdrawalKeyName(MasternodeKeyRole.OWNER))
        assertEquals("Payout address key", MasternodeDisplay.withdrawalKeyName(MasternodeKeyRole.OWNER_PAYOUT))
    }

    @Test
    fun shouldNameTheAmountsThatCanBeWithdrawn() {
        val amounts = IdentityWithdrawalAmounts(28_360_000L, 1_600_000_000L, 400_000_000L)
        assertEquals(
            "Enter an amount from 0.0002836 DASH to 0.016 DASH.",
            MasternodeCredits.amountNote(amounts),
        )
        assertEquals(
            "The balance is too small to withdraw. It has to cover the smallest withdrawal, " +
                "0.0002836 DASH, and 0.004 DASH for the fee.",
            MasternodeCredits.amountNote(amounts.copy(maximum = null)),
        )
    }

    @Test
    fun shouldReadTheIdentityIdAsTheProTxHashInDisplayOrder() {
        val wire = ByteArray(32) { it.toByte() }
        val id = MasternodeCredits.identityIdBase58(wire)
        assertArrayEquals(wire.reversedArray(), Base58.decode(id))
    }

    @Test
    fun shouldKeepWithdrawOffForAnAmountThatIsNotOneOrIsOutsideWhatRustAllows() {
        val amounts = IdentityWithdrawalAmounts(28_360_000L, 1_600_000_000L, 400_000_000L)
        assertEquals(28_360_000L, MasternodeCredits.withdrawalAmount("0.0002836", amounts))
        assertEquals(1_600_000_000L, MasternodeCredits.withdrawalAmount("0.016", amounts))
        assertNull("below the minimum", MasternodeCredits.withdrawalAmount("0.00028359999", amounts))
        assertNull("above the maximum", MasternodeCredits.withdrawalAmount("0.01600000001", amounts))
        assertNull("zero", MasternodeCredits.withdrawalAmount("0", amounts))
        assertNull("not a number", MasternodeCredits.withdrawalAmount("abc", amounts))
        assertNull("empty", MasternodeCredits.withdrawalAmount("", amounts))
        assertNull("negative", MasternodeCredits.withdrawalAmount("-1", amounts))
        assertNull("finer than a credit", MasternodeCredits.withdrawalAmount("0.0010000000001", amounts))
        assertNull("nothing can be withdrawn", MasternodeCredits.withdrawalAmount("0.001", amounts.copy(maximum = null)))
    }

    /** Code 42, and whatever the app's payment rule holds: possibly sent, a held lock, or no class. */
    @Test
    fun shouldHoldTheFormForAWithdrawalThatMayHaveBeenSent() {
        assertTrue(MasternodeCredits.mayHaveBeenSent(withdrawalUnconfirmed()))
        // Its type alone holds, were a native library to report it without a class.
        assertTrue(MasternodeCredits.mayHaveBeenSent(withdrawalUnconfirmed(delivery = null)))
        assertTrue(withdrawalUnconfirmed() is DashSdkError.PlatformWallet.MasternodeWithdrawalUnconfirmed)
        assertTrue(MasternodeCredits.mayHaveBeenSent(nativeWalletError(99, "sent", PaymentDelivery.MAYBE_SENT)))
        assertTrue(MasternodeCredits.mayHaveBeenSent(nativeWalletError(99, "held", PaymentDelivery.LOCK_HELD)))
        assertTrue(MasternodeCredits.mayHaveBeenSent(DashSdkError.Timeout("no answer")))
    }

    /**
     * A failure with no class says nothing about whether the withdrawal was
     * sent (a paid call's result Rust could not hand back arrives that way),
     * so it holds, whatever its code or text says. So does a throwable that
     * is not an SDK error.
     */
    @Test
    fun shouldHoldTheFormForAFailureOfTheWithdrawCallWithNoClass() {
        val unclassified = refusedAtTheBoundary()
        assertNull(unclassified.delivery)
        assertTrue(MasternodeCredits.mayHaveBeenSent(unclassified))
        assertTrue(MasternodeCredits.mayHaveBeenSent(refusedByJni()))
        assertTrue(MasternodeCredits.mayHaveBeenSent(nativeWalletError(1, "invalid platform wallet manager handle", null)))
        assertTrue(MasternodeCredits.mayHaveBeenSent(RuntimeException("Rust panic in dash_sdk_jni")))
        assertTrue(MasternodeCredits.mayHaveBeenSent(IllegalStateException("manager closed")))
        // The same answer as the app's rule for every payment.
        assertTrue(PaymentFailure.ofPayment(unclassified)!!.holdsSlot)
    }

    /** Only what Rust classed as not sent is an ordinary error. */
    @Test
    fun shouldNotHoldTheFormForAFailureRustClassedAsNotSent() {
        val refusal = refusedByTheWallet()
        assertEquals(PaymentDelivery.NOT_SENT, refusal.delivery)
        assertFalse(MasternodeCredits.mayHaveBeenSent(refusal))
        assertFalse(
            "retryable or not",
            MasternodeCredits.mayHaveBeenSent(nativeWalletError(6, "busy", PaymentDelivery.NOT_SENT, retryable = true)),
        )
    }

    /** The local key check sends nothing: its failure says so and keeps the SDK's reason. */
    @Test
    fun shouldSayNothingWasSentWhenTheKeyCheckFails() {
        assertEquals(
            "Nothing was sent. not a valid private key",
            MasternodeCredits.keyCheckFailedText(refusedAtTheBoundary()),
        )
        assertEquals(
            "Nothing was sent. this key is for mainnet, the wallet is on testnet",
            MasternodeCredits.keyCheckFailedText(
                nativeWalletError(2, "this key is for mainnet, the wallet is on testnet", delivery = null),
            ),
        )
    }

    @Test
    fun shouldSayWhatAnUnknownOutcomeMeansAndKeepTheSdkText() {
        val text = MasternodeCredits.unconfirmedText(withdrawalUnconfirmed())
        assertTrue(text.startsWith(MasternodeCredits.UNCONFIRMED_NOTE))
        assertTrue(text.contains("the withdrawal was sent but its result was not proved"))

        // Platform's own refusal says so in place of "may have gone through", with its code.
        val refused = MasternodeCredits.unconfirmedText(
            consensusRefusal("identity has insufficient balance", 40500, PaymentDelivery.MAYBE_SENT, platformRefusal = true),
        )
        assertTrue(refused.startsWith(PLATFORM_REFUSAL_NOTE))
        assertTrue(refused.contains("Consensus error code: 40500"))

        assertEquals(
            "The withdrawal may have reached the network, but its result couldn't be confirmed: " +
                "it may have gone through. Check whether it went through before trying again.",
            MasternodeCredits.UNCONFIRMED_NOTE,
        )
    }

    /** The balances under a held withdrawal inform; the text claims nothing about them. */
    @Test
    fun shouldShowTheBalanceAtSubmissionBesideTheOneReadSince() {
        assertEquals(
            "Balance when submitted: 0.02 DASH. Balance now: 0.01 DASH.",
            MasternodeCredits.heldBalancesText(2_000_000_000L, 1_000_000_000L),
        )
        assertEquals(
            "Balance when submitted: 0.02 DASH. Balance now: 0.02 DASH.",
            MasternodeCredits.heldBalancesText(2_000_000_000L, 2_000_000_000L),
        )
        assertEquals("Balance when submitted: 0.02 DASH.", MasternodeCredits.heldBalancesText(2_000_000_000L, null))
        assertNull(MasternodeCredits.heldBalancesText(null, 1_000_000_000L))
    }

    @Test
    fun shouldWordTheReleaseOfAHeldWithdrawal() {
        assertEquals("Withdrawal checked: release", MasternodeCredits.RELEASE_LABEL)
        assertEquals("Release this withdrawal?", MasternodeCredits.RELEASE_DIALOG_TITLE)
        assertEquals(
            "Release only after you have checked whether the withdrawal went through, for example " +
                "that the payout arrived on Core or that the balance went down by its amount. " +
                "A new withdrawal may otherwise pay twice.",
            MasternodeCredits.RELEASE_DIALOG_TEXT,
        )
    }

    @Test
    fun shouldDescribeAnErrorByTheSdkTextAndItsConsensusCode() {
        assertEquals("not a valid private key", describeError(refusedAtTheBoundary()))
        assertEquals("RuntimeException", describeError(RuntimeException()))
        assertTrue(
            describeError(consensusRefusal("refused", 10200, PaymentDelivery.NOT_SENT))
                .endsWith("Consensus error code: 10200"),
        )
    }
}
