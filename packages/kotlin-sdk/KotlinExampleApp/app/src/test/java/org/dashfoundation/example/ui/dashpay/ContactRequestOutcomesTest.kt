package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeReadDisposition
import org.dashfoundation.example.util.toHex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Port of `ContactRequestOutcomesTests.swift`, code by code: an unconfirmed
 * private send or reply (18) stays pending with no fresh submission offered,
 * a held pair (71) is pending until the per-contact read says free,
 * unrestored payments (72) show "setting up" or why the restoration failed,
 * an unsupported store (73) and a pinned SDK (75) are configuration messages,
 * an unfinished private store read (74) is a retry with no pending row, and a
 * network that does not serve the private store yet is quiet while real
 * failures are shown. A public request or accept that may have gone through
 * (20), or one the wallet refuses while an earlier one awaits its outcome
 * (76), shows "being checked" with no submission offered until the wallet's
 * read of the pair says settled.
 */
class ContactRequestOutcomesTest {

    @Test
    fun shouldKeepAnUnconfirmedPrivateSubmissionPending() {
        val error = DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed(
            "result could not be confirmed",
            classed(PaymentDelivery.MAYBE_SENT),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.MayHaveGoneThrough,
            ContactRequestSubmissionOutcome.of(error),
        )
    }

    /**
     * Code 20: a state transition the SDK could not confirm after it may have
     * been accepted, which a private send or accept can now return through
     * the spend contract, and a public one through the blanket conversion. It
     * may have executed: nothing is offered again, on a contact request or a
     * shielded send alike.
     */
    @Test
    fun shouldKeepAnUnconfirmedStateTransitionPending() {
        val wallet = DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed(
            "result could not be confirmed",
            classed(PaymentDelivery.MAYBE_SENT),
        )
        val sdk = DashSdkError.StateTransitionResultUnconfirmed("result could not be confirmed")
        assertEquals(ContactRequestSubmissionOutcome.MayHaveGoneThrough, ContactRequestSubmissionOutcome.of(wallet))
        assertEquals(ContactRequestSubmissionOutcome.MayHaveGoneThrough, ContactRequestSubmissionOutcome.of(sdk))
        assertTrue(paymentMayHaveGoneThrough(wallet))
        assertTrue(
            paymentMayHaveGoneThrough(
                DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed(
                    "not proved",
                    classed(PaymentDelivery.MAYBE_SENT),
                ),
            ),
        )
        assertFalse(
            paymentMayHaveGoneThrough(
                DashSdkError.PlatformWallet.ShieldedBroadcastFailed(
                    "never sent",
                    classed(PaymentDelivery.NOT_SENT),
                ),
            ),
        )
    }

    /**
     * A shielded send and a contact request read the native payment class,
     * not the error's type: any type the wallet classed as maybe sent or
     * holding a lock may have gone through, and an unconfirmed type it
     * classed as not sent does not.
     */
    @Test
    fun shouldReadThePaymentClassNotTheErrorType() {
        val maybeSent = DashSdkError.PlatformWallet.WalletOperation(
            "verdict after a dispatch",
            classed(PaymentDelivery.MAYBE_SENT),
        )
        val lockHeld = DashSdkError.PlatformWallet.WalletOperation("lock held", classed(PaymentDelivery.LOCK_HELD))
        val notSent = DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed(
            "never sent",
            classed(PaymentDelivery.NOT_SENT),
        )
        assertTrue(paymentMayHaveGoneThrough(maybeSent))
        assertTrue(paymentMayHaveGoneThrough(lockHeld))
        assertFalse(paymentMayHaveGoneThrough(notSent))
        // An SDK error with no class (a timeout, a network error) is
        // unresolved, as on every payment screen: it may have gone through.
        // Only a throwable that is not an SDK error (the screen's own check)
        // did not.
        assertTrue(paymentMayHaveGoneThrough(DashSdkError.Timeout("proof wait timed out")))
        assertTrue(paymentMayHaveGoneThrough(DashSdkError.NetworkError("connection reset")))
        assertFalse(paymentMayHaveGoneThrough(IllegalArgumentException("amount is zero")))
        assertEquals(ContactRequestSubmissionOutcome.MayHaveGoneThrough, ContactRequestSubmissionOutcome.of(maybeSent))
        assertEquals(ContactRequestSubmissionOutcome.MayHaveGoneThrough, ContactRequestSubmissionOutcome.of(lockHeld))
        assertEquals(ContactRequestSubmissionOutcome.Failed(notSent.message!!), ContactRequestSubmissionOutcome.of(notSent))
    }

    /**
     * Both contact-request holds keep their own outcome so the screens mark
     * the contact pending, whatever their class: the wallet classes the
     * private hold as not sent and not retryable (an earlier request blocks
     * it) and the public one as maybe sent.
     */
    @Test
    fun shouldKeepAHoldsOutcomeOverItsPaymentClass() {
        assertEquals(
            ContactRequestSubmissionOutcome.PrivateRequestPending,
            ContactRequestSubmissionOutcome.of(
                DashSdkError.PlatformWallet.PrivateContactRequestPending(
                    "held",
                    classed(PaymentDelivery.NOT_SENT, retryable = false),
                ),
            ),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
            ContactRequestSubmissionOutcome.of(
                DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed(
                    "held",
                    classed(PaymentDelivery.MAYBE_SENT),
                ),
            ),
        )
    }

    /**
     * A pending private request (code 71), which a public send or accept can
     * meet too, sent nothing: it is shown as pending, with a private sync to
     * settle it, rather than as a submission that may have gone through.
     */
    @Test
    fun shouldKeepAPendingPrivateRequestPending() {
        val error = DashSdkError.PlatformWallet.PrivateContactRequestPending("not yet read back from the store")
        assertEquals(
            ContactRequestSubmissionOutcome.PrivateRequestPending,
            ContactRequestSubmissionOutcome.of(error),
        )
    }

    @Test
    fun shouldShowAWalletPendingReplyOverAnEarlierError() {
        assertEquals(
            ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE,
            ContactRequestSubmissionOutcome.rowMessage(pending = true, error = "Accept failed: boom"),
        )
        assertEquals(
            "Accept failed: boom",
            ContactRequestSubmissionOutcome.rowMessage(pending = false, error = "Accept failed: boom"),
        )
        assertEquals(
            PrivateRepliesPendingSnapshot.UNAVAILABLE_MESSAGE,
            ContactRequestSubmissionOutcome.rowMessage(
                pending = false,
                unavailable = true,
                error = "Accept failed: boom",
            ),
        )
        assertNull(ContactRequestSubmissionOutcome.rowMessage(pending = false, error = null))
    }

    /**
     * A read that found a private request pending, followed by a failed
     * read: the contact stays pending and nothing is offered for any
     * contact, until a read succeeds again.
     */
    @Test
    fun shouldKeepThePendingSnapshotAndOfferNothingAfterAFailedRead() {
        val contacts = listOf("01", "02")
        var snapshot = PrivateRepliesPendingSnapshot().recorded(privatelyHeld("01"), contacts)
        assertTrue(snapshot.isPending("01"))
        assertFalse(snapshot.allowsSubmission("01"))
        assertTrue(snapshot.allowsSubmission("02"))

        snapshot = snapshot.recorded(null, contacts)
        assertTrue(snapshot.isUnavailable)
        assertTrue("the last snapshot stays", snapshot.isPending("01"))
        assertFalse(snapshot.allowsSubmission("01"))
        assertFalse(snapshot.allowsSubmission("02"))

        snapshot = snapshot.recorded(privatelyHeld(), contacts)
        assertFalse(snapshot.isUnavailable)
        assertTrue(snapshot.allowsSubmission("01"))
    }

    /**
     * A send refused as pending (code 71) marks the contact pending at once;
     * the next read of the pair, which reads what the refusal read, decides:
     * held keeps it pending, free re-enables it. The readiness alone never
     * re-enables it.
     */
    @Test
    fun shouldReEnableARefusedPairOnlyWhenThePerContactReadSaysFree() {
        var snapshot = PrivateRepliesPendingSnapshot()
            .recorded(privatelyHeld(), listOf("01"))
            .withRefusal("01")
        assertTrue(snapshot.isPending("01"))
        assertFalse(snapshot.allowsSubmission("01"))
        assertEquals(
            ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE,
            ContactRequestSubmissionOutcome.rowMessage(pending = snapshot.isPending("01"), error = null),
        )

        // A readiness that says the store was read and nothing is held for
        // the wallet does not free one pair.
        snapshot = snapshot.withReadiness(readiness(restored = true, storeRead = true))
        assertFalse(snapshot.allowsSubmission("01"))

        // The pair's read says held: still pending.
        snapshot = snapshot.recorded(privatelyHeld("01"), listOf("01"))
        assertTrue(snapshot.isPending("01"))
        assertFalse(snapshot.allowsSubmission("01"))

        // A payment that will never land frees the pair once the wallet
        // proves so; the next read says free and the controls come back.
        snapshot = snapshot.recorded(privatelyHeld(), listOf("01"))
        assertFalse(snapshot.isPending("01"))
        assertTrue(snapshot.allowsSubmission("01"))
    }

    /** A read that does not cover a refused contact leaves its refusal. */
    @Test
    fun shouldKeepARefusalAReadDidNotCover() {
        val snapshot = PrivateRepliesPendingSnapshot()
            .withRefusal("01")
            .recorded(privatelyHeld(), listOf("02"))
        assertTrue(snapshot.isPending("01"))
        assertTrue(snapshot.allowsSubmission("02"))
    }

    /**
     * Code 74: the private store read every contact request runs first did
     * not finish. Nothing was sent and nothing is pending: its own outcome,
     * with a retry message, and no pending row.
     */
    @Test
    fun shouldOfferARetryForAnUnfinishedPrivateStoreRead() {
        assertEquals(
            ContactRequestSubmissionOutcome.PrivateStoreNotRead,
            ContactRequestSubmissionOutcome.of(
                DashSdkError.PlatformWallet.PrivateContactStoreNotRead("not read to its end"),
            ),
        )
        val snapshot = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))
        assertFalse("the screen records no refusal for 74", snapshot.isPending("01"))
        assertTrue(snapshot.allowsSubmission("01"))
        assertTrue(
            ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE !=
                ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE,
        )
    }

    /** Code 75 is the developer's setting, shown as such, on a send and on a refresh alike. */
    @Test
    fun shouldShowAPinnedSdkAsADeveloperMessage() {
        val error = DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion(
            "pinned at 14",
            classed(PaymentDelivery.NOT_SENT, retryable = false),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.Failed(ContactRequestSubmissionOutcome.SDK_PINNED_MESSAGE),
            ContactRequestSubmissionOutcome.of(error),
        )
        assertEquals(ContactRequestSubmissionOutcome.SDK_PINNED_MESSAGE, PrivateContactRefreshNotice.notice(error))
    }

    /**
     * The store opened, but the wallet's journal restoration failed for a
     * transient reason. A DashPay refresh asks the wallet to retry even
     * though no store-open failure is recorded, reads the readiness after the
     * attempt, and once the retry restores the payments the gate lifts: no
     * bind, no restart and no submitted request.
     */
    @Test
    fun shouldRetryARestorationThatFailedAfterTheStoreOpenedOnARefresh() = runTest {
        var restorationFails = true
        var configures = 0
        val read: suspend () -> PrivateContactReadinessRead? = {
            if (restorationFails) {
                PrivateContactReadinessRead(
                    readiness(restored = false, storeRead = true, restoreFailed = true),
                    "the journal could not be read",
                )
            } else {
                PrivateContactReadinessRead(readiness(restored = true, storeRead = true), null)
            }
        }
        var snapshot = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))

        // The first refresh: the store opened, the restoration failed, and the
        // retry it asks for fails too.
        var refreshed = PrivatePaymentsRecovery.refresh(snapshot.readiness, null, read) {
            configures++
            null
        }
        snapshot = snapshot.withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
        assertEquals("not restored asks the wallet to retry with no store failure recorded", 1, configures)
        assertNull(refreshed.storeFailure)
        assertFalse(snapshot.allowsSubmission("01"))
        assertEquals("the journal could not be read", snapshot.restoreFailure)
        assertNotNull(PrivatePaymentsRecovery.recheckDelayMs(snapshot.readiness, 0))

        // The failure was transient: the next refresh asks first, the retry
        // restores, and the readiness shown is the one read after it.
        refreshed = PrivatePaymentsRecovery.refresh(snapshot.readiness, null, read) {
            configures++
            restorationFails = false
            null
        }
        snapshot = snapshot.withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
        assertEquals(2, configures)
        assertFalse(snapshot.isRestoringPrivatePayments)
        assertNull(snapshot.restoreFailure)
        assertTrue("the gate lifts on the refresh alone", snapshot.allowsSubmission("01"))
        assertNull(PrivatePaymentsRecovery.recheckDelayMs(snapshot.readiness, 1))
    }

    /**
     * A refresh asks for the retry before it reads the readiness it shows:
     * a screen that last showed "not restored" asks first and shows only the
     * read made after it, so recovery without an isBound change re-enables
     * the existing screen.
     */
    @Test
    fun shouldShowTheReadinessReadAfterTheRetry() = runTest {
        val events = mutableListOf<String>()
        var restored = false
        val refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness = readiness(restored = false, storeRead = true),
            storeFailure = null,
            readReadiness = {
                events += "read"
                PrivateContactReadinessRead(readiness(restored = restored, storeRead = true), null)
            },
            configureAgain = {
                events += "configure"
                restored = true
                null
            },
        )
        assertEquals(listOf("configure", "read"), events)
        assertEquals(true, refreshed.read?.readiness?.privatePaymentsRestored)
        val shown = PrivateRepliesPendingSnapshot()
            .withReadiness(readiness(restored = false, storeRead = true))
            .recorded(privatelyHeld(), listOf("01"))
            .withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
        assertTrue(shown.allowsSubmission("01"))
    }

    /** Restored payments and an open store need no retry: one read. */
    @Test
    fun shouldNotAskTheWalletToRetryWhenThePaymentsAreRestored() = runTest {
        var configures = 0
        var reads = 0
        val refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness = readiness(restored = true, storeRead = true),
            storeFailure = null,
            readReadiness = {
                reads++
                PrivateContactReadinessRead(readiness(restored = true, storeRead = true), null)
            },
            configureAgain = {
                configures++
                null
            },
        )
        assertEquals(0, configures)
        assertEquals(1, reads)
        assertEquals(true, refreshed.read?.readiness?.privatePaymentsRestored)
    }

    /**
     * Opening the store succeeds on the refresh after a failed open: the
     * failure clears, whatever the readiness says.
     */
    @Test
    fun shouldOpenTheStoreAgainWhileAStoreFailureIsRecorded() = runTest {
        var configures = 0
        val refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness = null,
            storeFailure = "disk full",
            readReadiness = { null },
            configureAgain = {
                configures++
                null
            },
        )
        assertEquals(1, configures)
        assertNull(refreshed.storeFailure)
    }

    /**
     * A restoration the wallet deferred behind a scan that holds the store for
     * minutes: the screen keeps refreshing past the first minute (every 3 s
     * for 20 refreshes, then every 15 s, with no last one), and the refresh
     * after the deferred restoration completes re-enables submission and
     * schedules no more.
     */
    @Test
    fun shouldKeepRefreshingWhileARestorationStaysDeferred() = runTest {
        var deferredDone = false
        val read: suspend () -> PrivateContactReadinessRead? = {
            PrivateContactReadinessRead(readiness(restored = deferredDone, storeRead = true), null)
        }
        var snapshot = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))
        val pauses = mutableListOf<Long>()
        var refreshes = 0
        // Well past the first minute: 200 automatic refreshes, about 46 minutes.
        for (attempt in 0 until 200) {
            val refreshed = PrivatePaymentsRecovery.refresh(snapshot.readiness, null, read) { null }
            snapshot = snapshot.withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
            refreshes++
            if (attempt == 150) deferredDone = true
            if (!PrivatePaymentsRecovery.waitForRecheck(snapshot.readiness, attempt) { pauses += it }) break
        }
        assertEquals("it kept refreshing until the restoration completed", 152, refreshes)
        assertTrue(snapshot.allowsSubmission("01"))
        assertEquals("no pause once the payments read restored", 151, pauses.size)
        assertEquals(List(20) { PrivatePaymentsRecovery.FAST_RECHECK_INTERVAL_MS }, pauses.take(20))
        assertEquals(setOf(PrivatePaymentsRecovery.SLOW_RECHECK_INTERVAL_MS), pauses.drop(20).toSet())
    }

    /**
     * The timer stops when the payments read restored, before any read
     * succeeded, and when the screen leaves the composition (its wait is
     * cancelled), however many refreshes came before.
     */
    @Test
    fun shouldStopRefreshingWhenRestoredOrWhenTheScreenGoesAway() = runTest {
        var slept = false
        assertFalse(PrivatePaymentsRecovery.waitForRecheck(readiness(restored = true, storeRead = true), 0) { slept = true })
        assertFalse("nothing is due once restored", slept)
        assertFalse(PrivatePaymentsRecovery.waitForRecheck(null, 0) { slept = true })
        assertFalse(slept)
        var refreshedAfter = false
        try {
            if (PrivatePaymentsRecovery.waitForRecheck(readiness(restored = false, storeRead = true), 500) {
                    throw CancellationException("the screen left the composition")
                }
            ) {
                refreshedAfter = true
            }
        } catch (e: CancellationException) {
            // The screen's effect ends with its cancelled wait.
        }
        assertFalse("a screen that went away refreshes no more", refreshedAfter)
    }

    private fun readiness(
        restored: Boolean,
        storeRead: Boolean,
        unresolved: Boolean = false,
        restoreFailed: Boolean = false,
    ) = Dashpay.PrivateContactReadiness(
        privatePaymentsRestored = restored,
        privateStoreRead = storeRead,
        unresolvedPrivatePayment = unresolved,
        privatePaymentsRestoreFailed = restoreFailed,
    )

    /** A store that cannot protect private payments (code 73) is a configuration error, shown as such. */
    @Test
    fun shouldShowUnsupportedPrivateRecoveryAsAStorageError() {
        assertEquals(
            ContactRequestSubmissionOutcome.Failed(ContactRequestSubmissionOutcome.RECOVERY_UNSUPPORTED_MESSAGE),
            ContactRequestSubmissionOutcome.of(
                DashSdkError.PlatformWallet.PrivateContactRecoveryUnsupported(
                    "no atomic scan state",
                    classed(PaymentDelivery.NOT_SENT, retryable = false),
                ),
            ),
        )
    }

    /** Unrestored private payments (code 72) are their own outcome, apart from a pending request (71). */
    @Test
    fun shouldTellUnrestoredPrivatePaymentsFromAPendingRequest() {
        assertEquals(
            ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored,
            ContactRequestSubmissionOutcome.of(
                DashSdkError.PlatformWallet.PrivateContactPaymentsNotRestored("not restored"),
            ),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
            ContactRequestSubmissionOutcome.rowMessage(pending = true, restoring = true, error = null),
        )
    }

    /**
     * Code 72 after a failed restoration shows why it failed, read with the
     * readiness, until a readiness says restored; a shielded store that did
     * not open is shown over both.
     */
    @Test
    fun shouldShowWhyARestorationFailedUntilTheReadinessSaysRestored() {
        var snapshot = PrivateRepliesPendingSnapshot()
            .recorded(privatelyHeld(), listOf("01"))
            .withReadiness(
                readiness(restored = false, storeRead = false, restoreFailed = true),
                "the journal does not read",
            )
        assertTrue(snapshot.isRestoringPrivatePayments)
        assertEquals("the journal does not read", snapshot.restoreFailure)
        assertEquals(
            ContactRequestSubmissionOutcome.restoreFailedMessage("the journal does not read"),
            ContactRequestSubmissionOutcome.rowMessage(
                pending = false,
                restoring = snapshot.isRestoringPrivatePayments,
                restoreFailure = snapshot.restoreFailure,
                error = null,
            ),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.shieldedStoreFailedMessage("disk full"),
            ContactRequestSubmissionOutcome.rowMessage(
                pending = false,
                restoring = true,
                restoreFailure = snapshot.restoreFailure,
                shieldedStoreFailure = "disk full",
                error = null,
            ),
        )

        // A readiness that no longer flags a failure drops the reason.
        snapshot = snapshot.withReadiness(readiness(restored = false, storeRead = false), "stale")
        assertNull(snapshot.restoreFailure)

        snapshot = snapshot.withReadiness(readiness(restored = true, storeRead = false))
        assertFalse(snapshot.isRestoringPrivatePayments)
        assertTrue(snapshot.allowsSubmission("01"))
    }

    /**
     * A code 72 hold survives a successful pending read that finds nothing,
     * and a readiness read after a private sync that still says not
     * restored; only a readiness read that says restored lifts it.
     */
    @Test
    fun shouldHoldOnCode72UntilTheReadinessSaysRestored() {
        var snapshot = PrivateRepliesPendingSnapshot().withRestoringRefusal().recorded(privatelyHeld(), listOf("01"))
        assertTrue(snapshot.isRestoringPrivatePayments)
        assertFalse(snapshot.allowsSubmission("01"))

        // A private sync read the store to its end; the payments are still not restored.
        snapshot = snapshot.withReadiness(readiness(restored = false, storeRead = true, unresolved = true))
        assertTrue(snapshot.isRestoringPrivatePayments)
        assertFalse(snapshot.allowsSubmission("01"))

        // A failed readiness read keeps what the last one said.
        snapshot = snapshot.withReadiness(null)
        assertTrue(snapshot.isRestoringPrivatePayments)

        snapshot = snapshot.withReadiness(readiness(restored = true, storeRead = true))
        assertFalse(snapshot.isRestoringPrivatePayments)
        assertTrue(snapshot.allowsSubmission("01"))
    }

    /** A readiness that says not restored holds every contact without any refusal. */
    @Test
    fun shouldShowRestoringFromTheReadinessAlone() {
        val snapshot = PrivateRepliesPendingSnapshot()
            .recorded(privatelyHeld(), listOf("01"))
            .withReadiness(readiness(restored = false, storeRead = false))
        assertTrue(snapshot.isRestoringPrivatePayments)
        assertFalse(snapshot.allowsSubmission("01"))
    }

    /**
     * A successful read that found nothing pending offers every contact it
     * covered, and nothing it did not.
     */
    @Test
    fun shouldOfferEveryContactASuccessfulEmptyReadCovered() {
        val snapshot = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))
        assertFalse(snapshot.isUnavailable)
        assertFalse(snapshot.isPending("01"))
        assertTrue(snapshot.allowsSubmission("01"))
        assertFalse(
            "a contact the read did not cover is not offered yet",
            snapshot.allowsSubmission("02"),
        )
    }

    @Test
    fun shouldOfferARetryForAnOrdinaryFailure() {
        val error = DashSdkError.PlatformWallet.ShieldedBroadcastFailed(
            "rejected by the relay",
            classed(PaymentDelivery.NOT_SENT),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.Failed("rejected by the relay"),
            ContactRequestSubmissionOutcome.of(error),
        )
    }

    @Test
    fun shouldStayQuietWhenTheNetworkDoesNotServeThePrivateStoreYet() {
        assertNull(
            PrivateContactRefreshNotice.notice(
                DashSdkError.PlatformWallet.ProtocolVersionNotActive("needs protocol version 15"),
            ),
        )
    }

    @Test
    fun shouldShowAPrivateRefreshThatFailed() {
        assertEquals(
            "Private requests could not be read: no node answered",
            PrivateContactRefreshNotice.notice(DashSdkError.PlatformWallet.WalletOperation("no node answered")),
        )
        // A list says it in its own words, with the wallet's text.
        for (unread in listOf(
            PrivateContactRefreshNotice.unread(DashSdkError.PlatformWallet.WalletOperation("no node answered")),
            KeyExchangeContactRefreshNotice.unread(DashSdkError.PlatformWallet.WalletOperation("no node answered")),
        )) {
            assertEquals("no node answered", unread?.failure)
        }
        for (known in listOf(
            DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion("pinned"),
            DashSdkError.PlatformWallet.SigningKeyUnavailable("signer_error:key_unavailable: x"),
        )) {
            assertNull("$known", PrivateContactRefreshNotice.unread(known)!!.failure)
            assertNull("$known", KeyExchangeContactRefreshNotice.unread(known)!!.failure)
        }
    }

    @Test
    fun shouldShowRequestsThatWereReadButNotSaved() {
        assertNull(PrivateContactRefreshNotice.notice(unpersistedIdentityCount = 0, isComplete = true))
        assertEquals(
            KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE,
            PrivateContactRefreshNotice.notice(unpersistedIdentityCount = 0, isComplete = false),
        )
        assertEquals(
            "Private requests for 2 identities were read but not saved. Pull to refresh again.",
            PrivateContactRefreshNotice.notice(unpersistedIdentityCount = 2, isComplete = false),
        )
    }

    @Test
    fun shouldSayWhatAKeyExchangeReadLeftAndTheReasonTheUserCanActOnFirst() {
        fun notice(disposition: KeyExchangeReadDisposition, isLocked: Boolean = false, unsaved: Long = 0) =
            KeyExchangeContactRefreshNotice.notice(keyExchangeRead(disposition, isLocked, unsaved))
        assertNull(notice(KeyExchangeReadDisposition.COMPLETE))
        assertNull("the wallet says it, not the counts", notice(KeyExchangeReadDisposition.COMPLETE, isLocked = true, unsaved = 1))
        assertEquals(
            "Not every contact request could be read yet, so some may be missing. Try again in a moment.",
            notice(KeyExchangeReadDisposition.READ_AGAIN),
        )
        assertEquals(
            "Not every contact request could be read, so some may be missing. Reading again right now does not " +
                "help. Try again later.",
            notice(KeyExchangeReadDisposition.BLOCKED),
        )
        assertEquals(
            "Contact requests for 1 identity were read but not saved. Pull to refresh again.",
            notice(KeyExchangeReadDisposition.READ_AGAIN, unsaved = 1),
        )
        assertEquals(
            KeyExchangeContactRefreshNotice.SECURE_STORE_LOCKED_MESSAGE,
            notice(KeyExchangeReadDisposition.BLOCKED, isLocked = true, unsaved = 1),
        )
    }

    /** The words of all three apps. Nothing is left out where a report does not say that it is complete. */
    @Test
    fun shouldSayForWhichIdentitiesAPublicReadLeftSome() {
        val ids = (1..3).map { id -> ByteArray(32) { id.toByte() } }
        fun unread(isComplete: Boolean = false, reachedNone: Boolean = false, failed: Int? = null, degraded: Int? = null, unsaved: Int? = null) =
            PublicContactRefreshNotice.unread(
                Dashpay.ContactSyncReport(
                    attemptedCount = 3,
                    isComplete = isComplete,
                    reachedNone = reachedNone,
                    failedIdentities = listOfNotNull(failed).map(ids::get),
                    degradedIdentities = listOfNotNull(degraded).map(ids::get),
                    unpersistedIdentities = listOfNotNull(unsaved).map(ids::get),
                ),
            )
        fun said(unread: UnreadContactRequests) = ContactRequestReadState.Incomplete.of(listOf(unread))?.reason
        val hex = ids.map { it.toHex() }
        assertTrue(unread(isComplete = true).isEmpty())
        assertEquals("it names nobody", KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE, said(unread().single()))

        val none = unread(reachedNone = true, failed = 0).single()
        assertNull("no identity counts as read", none.identities)
        assertEquals(
            "Contact requests could not be read, so this list may be incomplete. Platform answered for none of this " +
                "wallet's identities. Try again in a moment.",
            said(none),
        )
        val (missed, unsaved) = unread(failed = 0, degraded = 1, unsaved = 2)
        assertEquals(setOf(hex[0], hex[1]), missed.identities)
        assertEquals(
            "Contact requests could not be read, so this list may be incomplete. Platform did not answer for this " +
                "identity. Try again in a moment.",
            said(missed),
        )
        assertEquals(setOf(hex[2]), unsaved.identities)
        assertEquals("Contact requests for this identity were read but not saved. Pull to refresh again.", said(unsaved))
    }

    @Test
    fun shouldSayWhyAKeyExchangeReadFailedAndStayQuietBelowProtocolVersion16() {
        assertNull(
            KeyExchangeContactRefreshNotice.notice(
                DashSdkError.PlatformWallet.ProtocolVersionNotActive("needs protocol version 16"),
            ),
        )
        assertEquals(
            ContactRequestSubmissionOutcome.SDK_PINNED_MESSAGE,
            KeyExchangeContactRefreshNotice.notice(
                DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion("pinned"),
            ),
        )
        assertEquals(
            "Contact requests could not be read: no node answered",
            KeyExchangeContactRefreshNotice.notice(
                DashSdkError.PlatformWallet.WalletOperation("no node answered"),
            ),
        )
    }

    /**
     * Code 76: an earlier public request to the pair awaits its outcome, so
     * the wallet signed nothing. Not a failure to retry: the contact shows
     * "being checked" and no submission is offered.
     */
    @Test
    fun shouldShowARefusedUnconfirmedPublicRequestAsBeingChecked() {
        val outcome = ContactRequestSubmissionOutcome.of(
            DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed("an earlier request awaits its outcome"),
        )
        assertEquals(ContactRequestSubmissionOutcome.PublicRequestUnconfirmed, outcome)
        val snapshot = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))
            .withOutcome(outcome, "01")
        assertTrue(snapshot.isAwaitingOutcome("01"))
        assertFalse("not a private request pending", snapshot.isPending("01"))
        assertFalse(snapshot.allowsSubmission("01"))
        assertEquals(
            ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            rowMessage(snapshot, "01"),
        )
    }

    /**
     * Code 20 on a public accept, followed by an empty private-pending read
     * and a public sync that did not settle it: an unsuccessful one (the read
     * after it fails) or an incomplete one (the wallet's public hold still
     * stands). The row stays held through both; a second accept is not
     * offered, and one made anyway is refused (76) with no error to retry;
     * once the sync settles the hold the read frees the pair and the accept
     * comes back.
     */
    @Test
    fun shouldKeepAPublicAcceptHeldAfterCode20ThroughAnEmptyPrivateReadAndAnUnsettledSync() = runTest {
        val wallet = FakeContactRequestHolds()
        var snapshot = PrivateRepliesPendingSnapshot().recorded(wallet.read(), listOf("01"))
        assertTrue("the accept is offered", snapshot.allowsSubmission("01"))

        // The accept broadcasts and its result cannot be confirmed: the
        // wallet holds the pair, the signed transition kept.
        wallet.publicUnconfirmed = setOf("01")
        val accepted = ContactRequestSubmissionOutcome.of(
            DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed(
                "result could not be confirmed",
                classed(PaymentDelivery.MAYBE_SENT),
            ),
        )
        assertEquals(ContactRequestSubmissionOutcome.MayHaveGoneThrough, accepted)
        snapshot = snapshot.withOutcome(accepted, "01")
        assertFalse(snapshot.allowsSubmission("01"))
        assertEquals(ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE, rowMessage(snapshot, "01"))

        // An unsuccessful sync: the read after it fails, and the row stays
        // held as the last read left it.
        wallet.failure = DashSdkError.PlatformWallet.WalletOperation("no node answered")
        snapshot = snapshot.recorded(wallet.read(), listOf("01"))
        assertTrue(snapshot.isUnavailable)
        assertFalse(snapshot.allowsSubmission("01"))
        assertEquals(ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE, rowMessage(snapshot, "01"))

        // An incomplete sync: the private-pending read is empty, the public
        // hold stands, and the row stays held.
        wallet.failure = null
        val reload = wallet.read()
        assertEquals("the private-pending read is empty", emptySet<String>(), reload?.privatelyHeld)
        snapshot = snapshot.recorded(reload, listOf("01"))
        assertTrue(snapshot.isAwaitingOutcome("01"))
        assertFalse("a second accept is not offered", snapshot.allowsSubmission("01"))
        assertEquals(ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE, rowMessage(snapshot, "01"))

        // A second accept made anyway is refused before anything is signed.
        val retried = ContactRequestSubmissionOutcome.of(
            DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed("an earlier request awaits its outcome"),
        )
        snapshot = snapshot.withOutcome(retried, "01").recorded(wallet.read(), listOf("01"))
        assertFalse(snapshot.allowsSubmission("01"))
        assertEquals(
            "a refusal while held is not an error to retry",
            ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            rowMessage(snapshot, "01"),
        )

        // The sync settles the hold (a proved-used nonce frees the pair; a
        // request found is recorded as sent and the row leaves the list): the
        // next read says free and the accept comes back.
        wallet.publicUnconfirmed = emptySet()
        snapshot = snapshot.recorded(wallet.read(), listOf("01"))
        assertFalse(snapshot.isAwaitingOutcome("01"))
        assertTrue(snapshot.allowsSubmission("01"))
        assertNull(rowMessage(snapshot, "01"))
    }

    /**
     * With "Send privately" on, Add Contact's collision dialog accepts with a
     * private reply, paid from the shielded balance, and says so.
     */
    @Test
    fun shouldAcceptACollisionPrivatelyWhenSendPrivatelyIsOn() {
        val accept = CollisionAccept.of(CLASSICAL, repliesPrivately = false, sendPrivately = true)
        assertEquals(CollisionAccept.PrivateReply, accept)
        assertEquals("Accept privately", accept.buttonTitle)
        assertEquals(
            "This person already sent you a request. Accept it with a private reply instead? " +
                "The reply is paid from this wallet's shielded balance, and no public request " +
                "names you as its sender.",
            accept.message,
        )
    }

    /** With it off, a request that came privately is answered privately all the same, and the dialog says that it costs. */
    @Test
    fun shouldSayThatTheAnswerToAPrivateRequestIsPaidWhenSendPrivatelyIsOff() {
        val private = CollisionAccept.of(CLASSICAL, repliesPrivately = true, sendPrivately = false)
        assertEquals(CollisionAccept.of(CLASSICAL, repliesPrivately = false, sendPrivately = true), private)
        assertEquals(CollisionAccept.PrivateReply, private)
    }

    /**
     * The wallet found a private request only during a public accept, about which nobody
     * was asked: it sends and pays nothing, and the next tap asks.
     */
    @Test
    fun shouldSayWhyAPublicAcceptOfAPrivateRequestSentNothing() {
        val refused = DashSdkError.PlatformWallet.PrivateContactRequestNeedsPrivateReply(
            "raw",
            DashSDKException(1068, "raw", null, paymentDelivery = PaymentDelivery.NOT_SENT),
        )
        assertEquals(
            "Nothing was sent. ${ContactRequestSubmissionOutcome.NEEDS_PRIVATE_REPLY_MESSAGE}",
            ContactRequestSubmissionOutcome.of(refused, sentOn = CLASSICAL).text(refused),
        )
    }

    /**
     * A private send that found the earlier public request delivered sent and paid
     * nothing: the app says the connection is public already, not that it failed.
     */
    @Test
    fun shouldSayThatTheEarlierPublicRequestArrivedWhenAPrivateSendIsRefusedForIt() {
        val refused = DashSdkError.PlatformWallet.PublicContactRequestAlreadyDelivered(
            "raw",
            DashSDKException(1131, "raw", null, paymentDelivery = PaymentDelivery.NOT_SENT),
        )
        assertEquals(
            "Nothing was sent. ${ContactRequestSubmissionOutcome.PUBLIC_REQUEST_DELIVERED_MESSAGE}",
            ContactRequestSubmissionOutcome.of(refused, sentOn = CLASSICAL).text(refused),
        )
    }

    /** A public request answered publicly costs an ordinary document fee, so nothing is said of one. */
    @Test
    fun shouldAcceptACollisionPubliclyWhenTheRequestIsPublicAndSendPrivatelyIsOff() {
        val accept = CollisionAccept.of(CLASSICAL, repliesPrivately = false)
        assertEquals(CollisionAccept.PublicReply, accept)
        assertFalse(accept.isPaidFromShieldedBalance)
        assertEquals("Accept", accept.buttonTitle)
        assertEquals("This person already sent you a request. Accept it instead?", accept.message)
    }

    /**
     * Add Contact fixes the submission at the tap: turning "Send privately"
     * off, editing the label or picking another name afterwards does not
     * change the request, the collision accept or the notice.
     */
    @Test
    fun shouldKeepTheChoicesMadeAtTheTapThroughLaterEdits() {
        val recipient = byteArrayOf(1, 2, 3)
        var sendPrivately = true
        var label = "  Main wallet "
        var dpns: String? = "alice"
        val submission = ContactRequestSubmission.of(recipient, CLASSICAL, sendPrivately, label, dpns)
        sendPrivately = false
        label = "Other"
        dpns = "bob"
        recipient[0] = 9

        assertTrue(submission.sendPrivately)
        assertEquals("Main wallet", submission.accountLabel)
        assertEquals("alice", submission.dpnsLabel)
        assertEquals(1.toByte(), submission.recipient[0])
        assertEquals(CollisionAccept.PrivateReply, submission.collisionAccept)
        assertFalse(sendPrivately)
        assertEquals("Other", label)
        assertEquals("bob", dpns)
    }

    /** A private submission that may have gone through names the read that shows it; a public one the next sync. */
    @Test
    fun shouldNameThePrivateReadForAPrivateSubmissionThatMayHaveGoneThrough() {
        val private = submission(CLASSICAL, sendPrivately = true)
        assertNull(private.accountLabel)
        assertEquals(
            "This may have gone through. It shows up once private requests are read: pull to refresh " +
                "on Requests, or tap Sync private requests on Add Contact. Do not submit it again.",
            private.mayHaveGoneThroughMessage,
        )
        val public = submission(CLASSICAL, sendPrivately = false)
        assertEquals(ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE, public.mayHaveGoneThroughMessage)
        assertEquals(CollisionAccept.PublicReply, public.collisionAccept)
    }

    /** An accept that may have gone through names the read that shows the reply it was. */
    @Test
    fun shouldPointAnAcceptThatMayHaveGoneThroughAtTheReadThatShowsIt() {
        val public = submission(CLASSICAL, sendPrivately = false)
        assertEquals(
            ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE,
            public.acceptMayHaveGoneThroughMessage,
        )
        for (private in listOf(submission(CLASSICAL, sendPrivately = true), public.answering(privately = true))) {
            assertEquals(
                ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
                private.acceptMayHaveGoneThroughMessage,
            )
        }
    }

    /** An unconfirmed submission marks only its own contact, and a read that does not cover it leaves the mark. */
    @Test
    fun shouldKeepAnUnconfirmedSubmissionAReadDidNotCover() {
        val snapshot = PrivateRepliesPendingSnapshot()
            .withOutcome(ContactRequestSubmissionOutcome.MayHaveGoneThrough, "01")
            .recorded(privatelyHeld(), listOf("02"))
        assertTrue(snapshot.isAwaitingOutcome("01"))
        assertTrue(snapshot.allowsSubmission("02"))
    }

    /**
     * The screens' read covers every hold: the private one, which of those are
     * through a key exchange, and the public one. A failed read is null, never "nothing held"; a cancelled one is
     * not swallowed.
     */
    @Test
    fun shouldReadEveryHoldAndTellAFailedReadFromNothingHeld() = runTest {
        val wallet = FakeContactRequestHolds()
        wallet.privatelyHeld = setOf("01", "03")
        wallet.throughKeyExchange = setOf("03", "04")
        wallet.publicUnconfirmed = setOf("02")
        assertEquals(
            "a pair that settled between two reads is not held",
            ContactRequestHolds(
                privatelyHeld = setOf("01", "03"),
                throughKeyExchange = setOf("03"),
                publicUnconfirmed = setOf("02"),
            ),
            wallet.read(),
        )

        wallet.failure = DashSdkError.PlatformWallet.WalletOperation("read failed")
        assertNull(wallet.read())

        wallet.failure = CancellationException("left the screen")
        var cancelled = false
        try {
            wallet.read()
        } catch (e: CancellationException) {
            cancelled = true
        }
        assertTrue(cancelled)
    }

    /**
     * Code 71 has two meanings, and the class says which: an earlier request
     * blocks this one, which sent nothing, or this one is paid for and not read
     * back yet, which must not be sent again.
     */
    @Test
    fun shouldTellARequestPaidForAndNotReadBackFromOneBlockedByAnother() {
        fun outcome(delivery: PaymentDelivery) = ContactRequestSubmissionOutcome.of(pending(delivery), KEY_EXCHANGE)
        assertEquals(ContactRequestSubmissionOutcome.PaidNotReadBack, outcome(PaymentDelivery.MAYBE_SENT))
        assertEquals(ContactRequestSubmissionOutcome.PrivateRequestPending, outcome(PaymentDelivery.NOT_SENT))

        assertEquals(
            ContactRequestClosingNotice("Submitted", ContactRequestSubmissionOutcome.PAID_NOT_READ_BACK_MESSAGE),
            closingNotice(pending(PaymentDelivery.MAYBE_SENT)),
        )
        assertNull("nothing was sent: the screen stays open", closingNotice(pending(PaymentDelivery.NOT_SENT)))
    }

    /** The refusals before the payment each say what to do, and none of them holds the contact. */
    @Test
    fun shouldSayWhatStoppedARequestThroughAKeyExchange() {
        fun refusal(error: (Throwable) -> DashSdkError, retryable: Boolean = false) =
            ContactRequestSubmissionOutcome.of(error(classed(PaymentDelivery.NOT_SENT, retryable)), KEY_EXCHANGE)
        val messages = mapOf(
            refusal({ DashSdkError.PlatformWallet.ShieldedBalanceHeld("130", it) }) to "held by an earlier payment",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeNoShieldedFunds("120", it) }) to "no shielded funds",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeShieldedBalanceNotKnown("121", it) }) to "shielded sync",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeSigningKeyMissing("122", it) }) to
                "\"Get ready for private key exchanges\" on the DashPay tab",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeRecipientUnavailable("123", it) }) to "They have to add it",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeReadNotSettled("126", it) }, true) to "Try again in a moment.",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeSigningTurnedOff("127", it) }) to "turned off",
            refusal({ DashSdkError.PlatformWallet.KeyExchangeRequestsUsedUp("128", it) }) to "no more can be sent",
            refusal({ DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch("86", it) }) to "Scan the code again",
        )
        val contact = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))
        for ((outcome, text) in messages) {
            val message = (outcome as ContactRequestSubmissionOutcome.Failed).message
            assertTrue("$message says $text", message.contains(text))
            assertTrue(contact.withOutcome(outcome, "01").allowsSubmission("01"))
        }
        assertFalse(
            "a read that calling again does not settle offers no retry",
            (refusal({ DashSdkError.PlatformWallet.KeyExchangeReadNotSettled("126", it) }) as
                ContactRequestSubmissionOutcome.Failed).message.contains("Try again"),
        )
    }

    /**
     * A call through a key exchange pays, so once it was called only the wallet's
     * class says that nothing was sent. The older calls keep their reading, and
     * the same failure before any call sent nothing.
     */
    @Test
    fun shouldHoldAfterAnUnclassifiedFailureOfACallThatPays() {
        val native = DashSDKException(1006, "no class")
        for (unclassified in listOf(
            DashSdkError.PlatformWallet.WalletOperation("no class", native),
            DashSdkError.PlatformWallet.PrivateContactRequestPending("no class", native),
            DashSdkError.InvalidParameter("no class", DashSDKException(1, "no class")),
            DashSdkError.InvalidState("no class"),
            RuntimeException("no class"),
            OutOfMemoryError("no class"),
        )) {
            assertEquals(
                "$unclassified",
                ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                ContactRequestSubmissionOutcome.of(unclassified, KEY_EXCHANGE),
            )
        }
        for (unclassified in listOf(
            DashSdkError.PlatformWallet.WalletOperation("no class", native),
            DashSdkError.InvalidState("no class"),
            RuntimeException("no class"),
        )) {
            assertEquals(
                "$unclassified",
                ContactRequestSubmissionOutcome.Failed("no class", sentNothing = false),
                ContactRequestSubmissionOutcome.of(unclassified, CLASSICAL),
            )
            assertEquals(
                "$unclassified, before any call",
                ContactRequestSubmissionOutcome.Failed("no class"),
                ContactRequestSubmissionOutcome.of(unclassified, sentOn = null),
            )
        }
    }

    /**
     * Where nothing was sent the text says so first, once, and the wallet's own
     * text never stands alone. An older call that failed with no class is not
     * known to have sent nothing, so its text does not say it, whatever raised it.
     */
    @Test
    fun shouldSayFirstThatNothingWasSentWhereThatIsKnown() {
        val raw = "transport error: grpc error"
        fun wallet(delivery: PaymentDelivery?) = DashSdkError.PlatformWallet.WalletOperation(
            raw,
            DashSDKException(1006, raw, null, paymentDelivery = delivery),
        )
        val plain = "Nothing was sent. $raw"
        for ((error, route) in listOf(
            wallet(PaymentDelivery.NOT_SENT) to CLASSICAL,
            wallet(PaymentDelivery.NOT_SENT) to KEY_EXCHANGE,
            IllegalStateException(raw) to null,
        )) {
            val outcome = ContactRequestSubmissionOutcome.of(error, route)
            assertEquals("$route, $error", plain, outcome.text(error))
            assertEquals("for a sentence that says it itself", raw, outcome.reason(error))
        }
        val read = wallet(PaymentDelivery.MAYBE_SENT)
        assertEquals("nothing was called", plain, ContactRequestSubmissionOutcome.of(read, sentOn = null).text(read))
        for (unclassified in listOf(wallet(null), IllegalStateException(raw))) {
            assertEquals(raw, ContactRequestSubmissionOutcome.of(unclassified, CLASSICAL).text(unclassified))
        }

        for (said in listOf(
            "It was closed, so nothing was sent.",
            "DashPay takes no new requests. Nothing was signed or sent.",
            ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
        )) {
            assertEquals("not twice", said, ContactRequestSubmissionOutcome.nothingSent(said))
        }
        for ((said, new) in mapOf(
            "Nothing was sent. no node" to "Nothing new was sent. no node",
            "It was closed, so nothing was sent." to "It was closed, so nothing new was sent.",
            "Nothing was signed or sent." to "Nothing new was signed or sent.",
        )) {
            assertEquals(new, ContactRequestSubmissionOutcome.nothingNewSent(said))
            assertEquals("not twice", new, ContactRequestSubmissionOutcome.nothingNewSent(new))
        }
    }

    /**
     * Code 71 as not sent: another request may be settling, or, for a rotation,
     * another send or accept to the contact is still running. Swift's words.
     */
    @Test
    fun shouldSayThatAnotherRequestMayStillBeRunning() {
        val refused = pending(PaymentDelivery.NOT_SENT)
        assertEquals(
            "Another private request to this contact is still being sent, or may already be paid for, so nothing " +
                "new was sent. Sync requests before you try again.",
            ContactRequestSubmissionOutcome.of(refused, KEY_EXCHANGE).text(refused),
        )
    }

    /** A possibly sent request Platform refused says so in the notice, and still closes the screen. */
    @Test
    fun shouldSayThatPlatformRefusedAPossiblySentRequest() {
        val refused = DashSdkError.PlatformWallet.WalletOperation(
            "the entry is not valid",
            DashSDKException(
                code = 0,
                message = "the entry is not valid",
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
                platformRefusal = true,
            ),
        )
        assertEquals(
            ContactRequestClosingNotice(
                "Submitted",
                "Platform refused this. Check before trying again.\nthe entry is not valid",
            ),
            closingNotice(refused),
        )
    }

    /**
     * dashpay/platform#7711: the pending mark of a request through a key
     * exchange is the wallet's. A sync that merely ended does not lift it, and
     * a failed read does not either; the wallet's next read does.
     */
    @Test
    fun shouldKeepARequestThroughAKeyExchangePendingUntilTheWalletSaysItSettled() = runTest {
        val wallet = FakeContactRequestHolds()
        var snapshot = PrivateRepliesPendingSnapshot()
            .withOutcome(ContactRequestSubmissionOutcome.PaidNotReadBack, "01")
        assertFalse(snapshot.allowsSubmission("01"))

        wallet.privatelyHeld = setOf("01")
        wallet.throughKeyExchange = setOf("01")
        repeat(2) {
            // Each sync that ends reads the holds again.
            snapshot = snapshot.recorded(wallet.read(), listOf("01"))
            assertFalse(snapshot.allowsSubmission("01"))
            assertEquals(
                ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                rowMessage(snapshot, "01"),
            )
        }
        snapshot = snapshot.recorded(null, listOf("01"))
        assertTrue(snapshot.isKeyExchangePending("01"))
        assertFalse(snapshot.allowsSubmission("01"))

        wallet.privatelyHeld = emptySet()
        wallet.throughKeyExchange = emptySet()
        snapshot = snapshot.recorded(wallet.read(), listOf("01"))
        assertTrue(snapshot.allowsSubmission("01"))
        assertNull(rowMessage(snapshot, "01"))
    }

    /**
     * After a restart the wallet refuses a request as pending (71, 124) from
     * its saved payment while its read holds nothing: the screen says why
     * instead of showing nothing at all.
     */
    @Test
    fun shouldSayWhyAContactReadAsFreeWasRefusedAsPending() {
        for (outcome in listOf(
            ContactRequestSubmissionOutcome.PrivateRequestPending,
            ContactRequestSubmissionOutcome.KeyExchangePending,
        )) {
            val refused = PrivateRepliesPendingSnapshot().withOutcome(outcome, "01")
            assertNull("the mark says it until the next read", refused.unheldNotice(outcome, "01"))
            assertNull(refused.recorded(privatelyHeld("01"), listOf("01")).unheldNotice(outcome, "01"))
            assertNull(refused.recorded(null, listOf("01")).unheldNotice(outcome, "01"))
            assertEquals(
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
                refused.recorded(privatelyHeld(), listOf("01")).unheldNotice(outcome, "01"),
            )
        }
        val free = PrivateRepliesPendingSnapshot().recorded(privatelyHeld(), listOf("01"))
        assertNull(free.unheldNotice(ContactRequestSubmissionOutcome.PaidNotReadBack, "01"))
        assertNull(free.unheldNotice(null, "01"))
    }

    /** Through a key exchange a reply is private and paid for, whatever "Send privately" was left on. */
    @Test
    fun shouldAcceptACollisionPrivatelyWhereTheContactIsReachedThroughAKeyExchange() {
        for (sendPrivately in listOf(true, false)) {
            val submission = submission(KEY_EXCHANGE, sendPrivately)
            assertEquals(CollisionAccept.ThroughKeyExchange, submission.collisionAccept)
            assertEquals("Accept privately", submission.collisionAccept.buttonTitle)
            assertEquals(CollisionAccept.PrivateReply.message, submission.collisionAccept.message)
            for (notice in listOf(submission.mayHaveGoneThroughMessage, submission.acceptMayHaveGoneThroughMessage)) {
                assertEquals(ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE, notice)
            }
        }
    }

    /**
     * Offered only for a first request, or a reply, that is held for a key
     * exchange. A rotation would be paid for again.
     */
    @Test
    fun shouldOfferTheRetryOnlyForAHeldFirstRequest() {
        fun offers(snapshot: PrivateRepliesPendingSnapshot, isRotation: Boolean = false) =
            snapshot.offersKeyExchangeRetry("01", isRotation)
        val unread = PrivateRepliesPendingSnapshot()
        assertFalse("nothing is held", offers(unread.recorded(privatelyHeld(), listOf("01"))))
        assertFalse("the older kind", offers(unread.recorded(privatelyHeld("01"), listOf("01"))))

        val held = unread.recorded(heldForAKeyExchange("01"), listOf("01", "02"))
        assertTrue(offers(held))
        assertFalse(offers(held, isRotation = true))
        assertFalse("another contact is not held", held.offersKeyExchangeRetry("02", isRotation = false))
        assertFalse("an ordinary send stays off", held.allowsSubmission("01"))
        assertFalse("it would be refused", offers(held.withRestoringRefusal()))
        assertFalse("the read failed", offers(held.recorded(null, listOf("01"))))
    }

    /** For a request that is only found, with no hold of this wallet behind it. */
    @Test
    fun shouldSayOfARequestThatIsOnlyFoundThatNothingWasPaid() {
        assertEquals("Already sent", ContactRequestClosingNotice.ALREADY_SENT.title)
        assertTrue(ContactRequestClosingNotice.ALREADY_SENT.message.contains("nothing was paid"))
    }

    /** The earlier payment may still land: refused, said so, and the mark and the retry stay. */
    @Test
    fun shouldKeepAHeldRequestPendingWhenTheWalletStillWaits() {
        val scanBehind = DashSdkError.PlatformWallet.KeyExchangeReadNotSettled("126", classed(PaymentDelivery.NOT_SENT))
        for ((error, answer) in mapOf(
            pending(PaymentDelivery.NOT_SENT) to
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
            DashSdkError.PlatformWallet.KeyExchangePending("124", classed(PaymentDelivery.NOT_SENT, retryable = false)) to
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
            // Settled in a block the wallet has not read the requests up to.
            scanBehind to
                "Nothing was sent. ${ContactRequestSubmissionOutcome.KEY_EXCHANGE_READ_NOT_SETTLED_MESSAGE} " +
                "Try again in a moment.",
        )) {
            val outcome = ContactRequestSubmissionOutcome.of(error, KEY_EXCHANGE)
            assertNull("nothing was sent", closingNotice(error))
            assertEquals(answer, outcome.text(error))

            val snapshot = retried(outcome)
            assertEquals(
                ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                rowMessage(snapshot, "01"),
            )
            assertFalse(snapshot.allowsSubmission("01"))
            assertTrue(snapshot.offersKeyExchangeRetry("01", isRotation = false))
        }
    }

    /**
     * The wallet sent it again and is not sure of the result: the hold stays,
     * and the screen only closes.
     */
    @Test
    fun shouldKeepTheHoldOfARetryThatMayHaveBeenSent() {
        for (error in listOf(
            DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed("18", classed(PaymentDelivery.MAYBE_SENT)),
            pending(PaymentDelivery.MAYBE_SENT),
            DashSdkError.PlatformWallet.WalletOperation("no class", DashSDKException(1006, "no class")),
        )) {
            assertEquals("Submitted", closingNotice(error)?.title)
            val outcome = ContactRequestSubmissionOutcome.of(error, KEY_EXCHANGE)
            assertFalse("held before the next read", heldForAKeyExchangeSnapshot().withOutcome(outcome, "01").allowsSubmission("01"))
            assertFalse(retried(outcome).allowsSubmission("01"))
        }
    }

    /**
     * Only a send that was called can be possibly sent. A read that comes first
     * and fails carries a class too: Rust's for a failed name lookup is maybe
     * sent, and a failed look at the request carries none.
     */
    @Test
    fun shouldNotTakeAFailedReadForAPossiblySentRequest() = runTest {
        for (error in listOf(
            DashSdkError.PlatformWallet.WalletOperation("read failed", classed(PaymentDelivery.MAYBE_SENT)),
            DashSdkError.PlatformWallet.WalletOperation("read failed", DashSDKException(1006, "read failed")),
            DashSdkError.StateTransitionResultUnconfirmed("read failed"),
            DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed("read failed", classed(PaymentDelivery.MAYBE_SENT)),
            OutOfMemoryError("read failed"),
        )) {
            val before = ContactRequestSubmissionOutcome.of(error, sentOn = null)
            val message = error.message!!
            assertEquals(ContactRequestSubmissionOutcome.Failed(message), before)
            assertNull("the screen stays open", ContactRequestClosingNotice.after(before, error, "may have gone"))

            assertEquals(
                "the same failure of the send itself",
                ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                ContactRequestSubmissionOutcome.of(error, sentOn = KEY_EXCHANGE),
            )
        }
        assertEquals(
            "a refusal before the send keeps its own text",
            ContactRequestSubmissionOutcome.PrivateStoreNotRead,
            ContactRequestSubmissionOutcome.of(
                DashSdkError.PlatformWallet.PrivateContactStoreNotRead("74", classed(PaymentDelivery.NOT_SENT)),
                sentOn = null,
            ),
        )
    }
}

/** A read that found [contact] held for a request through a key exchange. */
private fun heldForAKeyExchange(contact: String) =
    ContactRequestHolds(privatelyHeld = setOf(contact), throughKeyExchange = setOf(contact))

private fun heldForAKeyExchangeSnapshot() =
    PrivateRepliesPendingSnapshot().recorded(heldForAKeyExchange("01"), listOf("01"))

/** A contact that was held, after a retry that ended in [outcome] and the read that follows, which finds it held still. */
private fun retried(outcome: ContactRequestSubmissionOutcome): PrivateRepliesPendingSnapshot =
    heldForAKeyExchangeSnapshot().withOutcome(outcome, "01").recorded(heldForAKeyExchange("01"), listOf("01"))

/** How an older send or accept that was called ended. */
private fun ContactRequestSubmissionOutcome.Companion.of(error: Throwable): ContactRequestSubmissionOutcome =
    of(error, sentOn = CLASSICAL)

/** Code 71 with the class that says which of its two meanings it has. */
private fun pending(delivery: PaymentDelivery) =
    DashSdkError.PlatformWallet.PrivateContactRequestPending("pending", classed(delivery, retryable = false))

/** The notice a send through a key exchange that threw [error] closes with, or null when it stays open. */
private fun closingNotice(error: DashSdkError): ContactRequestClosingNotice? = ContactRequestClosingNotice.after(
    ContactRequestSubmissionOutcome.of(error, KEY_EXCHANGE),
    error,
    ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
)

/** The native exception a wallet failure carries, with the payment class the wallet gave it. */
private fun classed(
    delivery: PaymentDelivery,
    retryable: Boolean = delivery == PaymentDelivery.NOT_SENT,
): DashSDKException =
    DashSDKException(
        code = 0,
        message = "classed",
        consensusError = null,
        paymentDelivery = delivery,
        retryable = retryable,
    )

/** A read of both holds that found [contacts] held for a private request and none awaiting a public request's outcome. */
private fun privatelyHeld(vararg contacts: String): ContactRequestHolds =
    ContactRequestHolds(privatelyHeld = contacts.toSet())

/** The message the screens show for [contact], from [snapshot]. */
private fun rowMessage(snapshot: PrivateRepliesPendingSnapshot, contact: String): String? =
    ContactRequestSubmissionOutcome.rowMessage(
        pending = snapshot.isPending(contact),
        awaitingOutcome = snapshot.isAwaitingOutcome(contact),
        restoring = snapshot.isRestoringPrivatePayments,
        restoreFailure = snapshot.restoreFailure,
        unavailable = snapshot.isUnavailable(contact),
        keyExchangePending = snapshot.isKeyExchangePending(contact),
        error = null,
    )

/** What Add Contact submits on [route], with an empty label. */
private fun submission(route: Dashpay.ContactRequestRoute, sendPrivately: Boolean): ContactRequestSubmission =
    ContactRequestSubmission.of(byteArrayOf(1), route, sendPrivately, accountLabel = "", dpnsLabel = null)

/** The wallet's per-contact holds, read through the screens' helper ([contactRequestHolds]) as the wallet answers them. */
private class FakeContactRequestHolds {
    var privatelyHeld: Set<String> = emptySet()
    var throughKeyExchange: Set<String> = emptySet()
    var publicUnconfirmed: Set<String> = emptySet()

    /** Thrown by every read when set. */
    var failure: Exception? = null

    suspend fun read(): ContactRequestHolds? = contactRequestHolds(
        readPrivatelyHeld = {
            failure?.let { throw it }
            privatelyHeld
        },
        readThroughKeyExchange = {
            failure?.let { throw it }
            throughKeyExchange
        },
        readPublicUnconfirmed = {
            failure?.let { throw it }
            publicUnconfirmed
        },
    )
}
