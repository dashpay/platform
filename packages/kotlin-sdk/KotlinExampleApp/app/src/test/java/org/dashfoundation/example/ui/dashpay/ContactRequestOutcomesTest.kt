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
 * Port of `ContactRequestOutcomesTests.swift`, code by code: which outcome and
 * text each error of a send or an accept has. What is offered after it is the
 * wallet's to say ([ContactStandingTest]).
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
        assertFalse("nothing is on its way", ContactRequestSubmissionOutcome.PrivateStoreNotRead.isUnsettled)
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
        var standing = PrivatePaymentsStanding()

        // The first refresh: the store opened, the restoration failed, and the
        // retry it asks for fails too.
        var refreshed = PrivatePaymentsRecovery.refresh(standing.readiness, null, read) {
            configures++
            null
        }
        standing = standing.after(refreshed)
        assertEquals("not restored asks the wallet to retry with no store failure recorded", 1, configures)
        assertNull(refreshed.storeFailure)
        assertNotNull(standing.restoringText)
        assertEquals("the journal could not be read", standing.restoreFailure)
        assertNotNull(PrivatePaymentsRecovery.recheckDelayMs(standing.readiness, 0))

        // The failure was transient: the next refresh asks first, the retry
        // restores, and the readiness shown is the one read after it.
        refreshed = PrivatePaymentsRecovery.refresh(standing.readiness, null, read) {
            configures++
            restorationFails = false
            null
        }
        standing = standing.after(refreshed)
        assertEquals(2, configures)
        assertNull(standing.restoreFailure)
        assertNull("the gate lifts on the refresh alone", standing.restoringText)
        assertNull(PrivatePaymentsRecovery.recheckDelayMs(standing.readiness, 1))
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
        val shown = PrivatePaymentsStanding(readiness(restored = false, storeRead = true)).after(refreshed)
        assertNull(shown.restoringText)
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
        var standing = PrivatePaymentsStanding()
        val pauses = mutableListOf<Long>()
        var refreshes = 0
        // Well past the first minute: 200 automatic refreshes, about 46 minutes.
        for (attempt in 0 until 200) {
            val refreshed = PrivatePaymentsRecovery.refresh(standing.readiness, null, read) { null }
            standing = standing.after(refreshed)
            refreshes++
            if (attempt == 150) deferredDone = true
            if (!PrivatePaymentsRecovery.waitForRecheck(standing.readiness, attempt) { pauses += it }) break
        }
        assertEquals("it kept refreshing until the restoration completed", 152, refreshes)
        assertNull(standing.restoringText)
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
        assertFalse(ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored.isUnsettled)
        assertTrue(ContactRequestSubmissionOutcome.PrivateRequestPending.isUnsettled)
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
        assertTrue(outcome.isUnsettled)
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
        for ((outcome, text) in messages) {
            val message = (outcome as ContactRequestSubmissionOutcome.Failed).message
            assertTrue("$message says $text", message.contains(text))
            assertFalse(outcome.isUnsettled)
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

    /** For a request that is only found, with no hold of this wallet behind it. */
    @Test
    fun shouldSayOfARequestThatIsOnlyFoundThatNothingWasPaid() {
        assertEquals("Already sent", ContactRequestClosingNotice.ALREADY_SENT.title)
        assertTrue(ContactRequestClosingNotice.ALREADY_SENT.message.contains("nothing was paid"))
    }

    /** The earlier payment may still land: refused, and said so. */
    @Test
    fun shouldSayThatNothingNewWasSentWhileTheWalletStillWaits() {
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
        }
    }

    /** The wallet is not sure of the result: the screen only closes. */
    @Test
    fun shouldOnlyCloseAfterARequestThatMayHaveBeenSent() {
        for (error in listOf(
            DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed("18", classed(PaymentDelivery.MAYBE_SENT)),
            pending(PaymentDelivery.MAYBE_SENT),
            DashSdkError.PlatformWallet.WalletOperation("no class", DashSDKException(1006, "no class")),
        )) {
            assertEquals("Submitted", closingNotice(error)?.title)
            val outcome = ContactRequestSubmissionOutcome.of(error, KEY_EXCHANGE)
            assertTrue(outcome.isUnsettled)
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

/** What Add Contact submits on [route], with an empty label. */
private fun submission(route: Dashpay.ContactRequestRoute, sendPrivately: Boolean): ContactRequestSubmission =
    ContactRequestSubmission.of(byteArrayOf(1), route, sendPrivately, accountLabel = "", dpnsLabel = null)
