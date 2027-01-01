import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// Pins how the DashPay views read a failed contact request submission and a
/// private-store refresh, code by code: an unconfirmed private send or reply
/// (18) stays pending with no fresh submission offered, a held pair (71) is
/// pending until the per-contact read says free, unrestored payments (72)
/// show "setting up" or why the restoration failed, an unsupported store (73)
/// and a pinned SDK (75) are configuration messages, an unfinished private
/// store read (74) is a retry with no pending row, and a network that does
/// not serve the private store yet is quiet while real failures are shown.
/// A public request or accept that may have gone through (20), or one the
/// wallet refuses while an earlier one awaits its outcome (76), shows
/// "being checked" with no submission offered until the wallet's read of
/// the pair says settled.
final class ContactRequestOutcomesTests: XCTestCase {

    /// Code 18: a note spend whose broadcast may have reached a node, a
    /// verdict included, may still land; nothing is offered again.
    func testShouldKeepAnUnconfirmedPrivateSubmissionPending() {
        let outcome = ContactRequestSubmissionOutcome.of(
            PlatformWalletError.shieldedSpendUnconfirmed(
                "result could not be confirmed", payment: .maybeSent)
        )
        XCTAssertEqual(outcome, .mayHaveGoneThrough)
    }

    /// Code 20: a state transition the SDK could not confirm after it may
    /// have been accepted, which a private send or accept can now return
    /// through the spend contract, and a public one through the blanket
    /// conversion. It may have executed: nothing is offered again.
    func testShouldKeepAnUnconfirmedStateTransitionPending() {
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.transactionBroadcastUnconfirmed(
                    "result could not be confirmed", payment: .maybeSent)),
            .mayHaveGoneThrough)
    }

    /// A shielded send treats code 20 as it treats 18: it may have gone
    /// through, so no retry is offered; an ordinary failure is not.
    func testShouldNotOfferARetryForAShieldedOperationThatMayHaveGoneThrough() {
        XCTAssertTrue(SendViewModel.mayHaveGoneThrough(
            .shieldedSpendUnconfirmed("not proved", payment: .maybeSent)))
        XCTAssertTrue(SendViewModel.mayHaveGoneThrough(
            .transactionBroadcastUnconfirmed("not confirmed", payment: .maybeSent)))
        XCTAssertFalse(SendViewModel.mayHaveGoneThrough(
            .shieldedBroadcastFailed("never sent", payment: notSent)))
    }

    /// The send reads Rust's payment class, not the error's case: any case
    /// Rust classed as maybe sent or holding a lock may have gone through,
    /// and an unconfirmed case Rust classed as not sent does not.
    func testShouldReadAShieldedOperationsPaymentClassNotItsCase() {
        XCTAssertTrue(SendViewModel.mayHaveGoneThrough(
            .addressNonceMismatch("verdict after a dispatch", payment: .maybeSent)))
        XCTAssertTrue(SendViewModel.mayHaveGoneThrough(
            .walletOperation("lock held", payment: lockHeld)))
        XCTAssertFalse(SendViewModel.mayHaveGoneThrough(
            .shieldedSpendUnconfirmed("never sent", payment: notSent)))
    }

    /// A contact request reads Rust's payment class, not the error's case:
    /// a failure Rust classed as maybe sent or holding a lock may have gone
    /// through whatever its case, and one classed as not sent is a failure that
    /// sent nothing.
    func testShouldReadAContactRequestsPaymentClassNotItsCase() {
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.addressNonceMismatch(
                    "verdict after a dispatch", payment: .maybeSent)),
            .mayHaveGoneThrough)
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.walletOperation("lock held", payment: lockHeld)),
            .mayHaveGoneThrough)
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.shieldedSpendUnconfirmed("never sent", payment: notSent)),
            .failed("Nothing was sent. " + PlatformWalletError.shieldedSpendUnconfirmed(
                "never sent", payment: notSent).localizedDescription))
    }

    /// Both contact-request holds keep their own outcome so the views mark
    /// the contact pending, whatever their class: Rust classes the private
    /// hold as not sent and not retryable (an earlier request blocks it) and
    /// the public one as maybe sent.
    func testShouldKeepAHoldsOutcomeOverItsPaymentClass() {
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.privateContactRequestPending(
                    "held", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))),
            .privateRequestPending)
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.publicContactRequestUnconfirmed("held", payment: .maybeSent)),
            .publicRequestUnconfirmed)
    }

    private var notSent: PlatformPaymentClass {
        PlatformPaymentClass(delivery: .notSent, isRetryable: true)
    }

    private var lockHeld: PlatformPaymentClass {
        let outPoint = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 3, count: 36))!
        return PlatformPaymentClass(delivery: .lockHeld(outPoint), isRetryable: false)
    }

    /// A pending private request (code 71), which a public send or accept
    /// can meet too, sent nothing: it is shown as pending rather than as a
    /// submission that may have gone through.
    func testShouldKeepAPendingPrivateRequestPending() {
        let outcome = ContactRequestSubmissionOutcome.of(
            PlatformWalletError.privateContactRequestPending("not yet read back from the store")
        )
        XCTAssertEqual(outcome, .privateRequestPending)
    }

    /// Code 74: the private store read every contact request runs first did
    /// not finish. Nothing was sent and nothing is pending: its own outcome,
    /// with a retry message, and no pending row.
    func testShouldOfferARetryForAnUnfinishedPrivateStoreRead() {
        let outcome = ContactRequestSubmissionOutcome.of(
            PlatformWalletError.privateContactStoreNotRead("not read to its end"))
        XCTAssertEqual(outcome, .privateStoreNotRead)
        XCTAssertEqual(outcome.mark, .failed)
        XCTAssertNotEqual(
            ContactRequestSubmissionOutcome.privateStoreNotReadMessage,
            ContactRequestSubmissionOutcome.privateRequestPendingMessage)
    }

    /// Code 75 is the developer's setting, shown as such, on a send and on a
    /// refresh alike.
    func testShouldShowAPinnedSdkAsADeveloperMessage() {
        let error = PlatformWalletError.sdkPinnedBelowProtocolVersion("pinned at 14")
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(error),
            .failed(ContactRequestSubmissionOutcome.sdkPinnedMessage))
        XCTAssertEqual(
            ContactRequestReadIssue(error, reading: "Private requests"),
            .known(ContactRequestSubmissionOutcome.sdkPinnedMessage))
    }

    /// Unrestored private payments (code 72) are their own outcome, apart
    /// from a pending request (71), with their own message.
    func testShouldTellUnrestoredPrivatePaymentsFromAPendingRequest() {
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.privateContactPaymentsNotRestored("not restored")),
            .privatePaymentsNotRestored)
        XCTAssertNotEqual(
            ContactRequestSubmissionOutcome.settingUpPrivatePaymentsMessage,
            ContactRequestSubmissionOutcome.privateRequestPendingMessage)
    }

    /// A store that cannot protect private payments (code 73) is a
    /// configuration error, shown as such.
    func testShouldShowUnsupportedPrivateRecoveryAsAStorageError() {
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.privateContactRecoveryUnsupported("no atomic scan state")),
            .failed(ContactRequestSubmissionOutcome.recoveryUnsupportedMessage))
    }

    private func readiness(restored: Bool, failed: Bool = false) -> PrivateContactReadiness {
        PrivateContactReadiness(
            privatePaymentsRestored: restored, privateStoreRead: true,
            unresolvedPrivatePayment: false, privatePaymentsRestoreFailed: failed)
    }

    /// The store opened, but the wallet's journal restoration failed for a
    /// transient reason. A DashPay refresh asks the wallet to retry even
    /// though no store-open failure is recorded, reads the readiness after
    /// the attempt, and once the retry restores the payments the gate lifts:
    /// no bind, no restart and no submitted request.
    @MainActor
    func testShouldRetryARestorationThatFailedAfterTheStoreOpenedOnARefresh() {
        var restorationFails = true
        var configures = 0
        var payments = PrivatePaymentsStanding()
        let read = { () -> (readiness: PrivateContactReadiness?, restoreFailure: String?) in
            restorationFails
                ? (self.readiness(restored: false, failed: true), "the journal could not be read")
                : (self.readiness(restored: true), nil)
        }

        // The first refresh: the store opened, the restoration failed, and
        // the retry it asks for fails too.
        var refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: payments.readiness, storeFailure: nil, readReadiness: read,
            configureAgain: { configures += 1; return nil })
        (payments.readiness, payments.restoreFailure) = (refreshed.readiness, refreshed.restoreFailure)
        XCTAssertEqual(configures, 1, "not restored asks the wallet to retry with no store failure recorded")
        XCTAssertNil(refreshed.storeFailure)
        XCTAssertEqual(
            payments.restoringText,
            ContactRequestSubmissionOutcome.restoreFailedMessage("the journal could not be read"))
        XCTAssertNotNil(PrivatePaymentsRecovery.recheckDelay(after: payments.readiness, attempt: 0))

        // The failure was transient: the next refresh asks first, the retry
        // restores, and the readiness shown is the one read after it.
        refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: payments.readiness, storeFailure: nil, readReadiness: read,
            configureAgain: { configures += 1; restorationFails = false; return nil })
        (payments.readiness, payments.restoreFailure) = (refreshed.readiness, refreshed.restoreFailure)
        XCTAssertEqual(configures, 2)
        XCTAssertNil(payments.restoringText, "the gate lifts on the refresh alone")
        XCTAssertNil(PrivatePaymentsRecovery.recheckDelay(after: payments.readiness, attempt: 1))
    }

    /// A refresh asks for the retry before it reads the readiness it shows:
    /// a view that last showed "not restored" asks first and shows only the
    /// read made after it.
    @MainActor
    func testShouldShowTheReadinessReadAfterTheRetry() {
        var events: [String] = []
        var restored = false
        let refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: readiness(restored: false), storeFailure: nil,
            readReadiness: {
                events.append("read")
                return (self.readiness(restored: restored), nil)
            },
            configureAgain: {
                events.append("configure")
                restored = true
                return nil
            })
        XCTAssertEqual(events, ["configure", "read"])
        XCTAssertEqual(refreshed.readiness?.privatePaymentsRestored, true)
    }

    /// Restored payments and an open store need no retry: one read.
    @MainActor
    func testShouldNotAskTheWalletToRetryWhenThePaymentsAreRestored() {
        var configures = 0
        var reads = 0
        let refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: readiness(restored: true), storeFailure: nil,
            readReadiness: { reads += 1; return (self.readiness(restored: true), nil) },
            configureAgain: { configures += 1; return nil })
        XCTAssertEqual(configures, 0)
        XCTAssertEqual(reads, 1)
        XCTAssertEqual(refreshed.readiness?.privatePaymentsRestored, true)
    }

    /// A store that did not open is opened again on a refresh, whatever the
    /// readiness says, and its failure clears once it opens.
    @MainActor
    func testShouldOpenTheStoreAgainWhileAStoreFailureIsRecorded() {
        var configures = 0
        let refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: nil, storeFailure: "disk full",
            readReadiness: { (nil, nil) },
            configureAgain: { configures += 1; return nil })
        XCTAssertEqual(configures, 1)
        XCTAssertNil(refreshed.storeFailure)
    }

    /// A restoration the wallet deferred behind a scan that holds the store
    /// for minutes: the view keeps refreshing past the first minute (every
    /// 3 s for 20 refreshes, then every 15 s, with no last one), and the
    /// refresh after the deferred restoration completes re-enables submission
    /// and schedules no more.
    @MainActor
    func testShouldKeepRefreshingWhileARestorationStaysDeferred() async {
        var deferredDone = false
        var payments = PrivatePaymentsStanding()
        let read = { () -> (readiness: PrivateContactReadiness?, restoreFailure: String?) in
            (self.readiness(restored: deferredDone), nil)
        }
        var pauses: [Duration] = []
        var refreshes = 0
        // Well past the first minute: 200 automatic refreshes, about 46 minutes.
        for attempt in 0..<200 {
            let refreshed = PrivatePaymentsRecovery.refresh(
                lastReadiness: payments.readiness, storeFailure: nil, readReadiness: read,
                configureAgain: { nil })
            (payments.readiness, payments.restoreFailure) = (refreshed.readiness, refreshed.restoreFailure)
            refreshes += 1
            if attempt == 150 { deferredDone = true }
            let due = await PrivatePaymentsRecovery.waitForRecheck(
                after: payments.readiness, attempt: attempt, sleep: { pauses.append($0) })
            if !due { break }
        }
        XCTAssertEqual(refreshes, 152, "it kept refreshing until the restoration completed")
        XCTAssertNil(payments.restoringText)
        XCTAssertEqual(pauses.count, 151, "no pause once the payments read restored")
        XCTAssertEqual(Array(pauses.prefix(20)), Array(repeating: .seconds(3), count: 20))
        XCTAssertEqual(Set(pauses.dropFirst(20)), [.seconds(15)])
    }

    /// The timer stops when the payments read restored, before any read
    /// succeeded, and when the view goes away (its task's sleep is cut
    /// short), however many refreshes came before.
    @MainActor
    func testShouldStopRefreshingWhenRestoredOrWhenTheViewGoesAway() async {
        var slept = false
        let restored = await PrivatePaymentsRecovery.waitForRecheck(
            after: readiness(restored: true), attempt: 0, sleep: { _ in slept = true })
        XCTAssertFalse(restored)
        XCTAssertFalse(slept, "nothing is due once restored")
        let unread = await PrivatePaymentsRecovery.waitForRecheck(
            after: nil, attempt: 0, sleep: { _ in slept = true })
        XCTAssertFalse(unread)
        XCTAssertFalse(slept)
        let dismissed = await PrivatePaymentsRecovery.waitForRecheck(
            after: readiness(restored: false), attempt: 500,
            sleep: { _ in throw CancellationError() })
        XCTAssertFalse(dismissed, "a view that went away refreshes no more")
    }

    func testShouldAcceptACollisionPrivatelyWhenSendPrivatelyIsOn() {
        let accept = CollisionAccept.of(route: .classical, repliesPrivately: false, sendPrivately: true)
        XCTAssertEqual(accept, .privateReply)
        XCTAssertEqual(accept.buttonTitle, "Accept privately")
        XCTAssertEqual(
            accept.message,
            "This person already sent you a request. Accept it with a private reply instead? "
                + "The reply is paid from this wallet's shielded balance, and no public request "
                + "names you as its sender."
        )
    }

    /// A request that came privately is answered privately all the same, and the
    /// alert says that it costs.
    func testShouldSayThatTheAnswerToAPrivateRequestIsPaidWhenSendPrivatelyIsOff() {
        XCTAssertEqual(CollisionAccept.of(route: .classical, repliesPrivately: true), .privateReply)
    }

    func testShouldAcceptACollisionPubliclyWhenTheRequestIsPublicAndSendPrivatelyIsOff() {
        let accept = CollisionAccept.of(route: .classical, repliesPrivately: false)
        XCTAssertEqual(accept, .publicReply)
        XCTAssertFalse(accept.isPaidFromShieldedBalance)
        XCTAssertEqual(accept.buttonTitle, "Accept")
        XCTAssertEqual(accept.message, "This person already sent you a request. Accept it instead?")
    }

    func testShouldOfferARetryForAnOrdinaryFailure() {
        let error = PlatformWalletError.shieldedBroadcastFailed("rejected by the relay")
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(error),
            .failed(error.localizedDescription)
        )
    }

    func testShouldStayQuietWhenTheNetworkDoesNotServeThePrivateStoreYet() {
        XCTAssertNil(ContactRequestReadIssue(
            PlatformWalletError.protocolVersionNotActive("needs protocol version 15"),
            reading: "Private requests"
        ))
    }

    func testShouldShowRequestsThatWereReadButNotSaved() {
        XCTAssertNil(PrivateContactRefreshNotice.notice(unpersistedIdentityCount: 0, isComplete: true))
        XCTAssertEqual(
            PrivateContactRefreshNotice.notice(unpersistedIdentityCount: 2, isComplete: false),
            "Private requests for 2 identities were read but not saved. Pull to refresh again."
        )
    }

    /// Code 76: an earlier public request to the pair awaits its outcome, so
    /// the wallet signed nothing. Not a failure to retry: the contact shows
    /// "being checked" and no submission is offered.
    func testShouldShowARefusedUnconfirmedPublicRequestAsBeingChecked() {
        let outcome = ContactRequestSubmissionOutcome.of(
            PlatformWalletError.publicContactRequestUnconfirmed("an earlier request awaits its outcome"))
        XCTAssertEqual(outcome, .publicRequestUnconfirmed)
        XCTAssertEqual(outcome.mark, .unsettled)
        XCTAssertFalse(outcome.mayHaveBeenSent, "this one was not")
    }

}

extension ContactRequestSubmissionOutcome {
    /// How an older send or accept that was called ended.
    static func of(_ error: Error) -> ContactRequestSubmissionOutcome {
        of(error, sentOn: .classical)
    }
}
