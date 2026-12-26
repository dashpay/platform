import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What the DashPay screens offer for a contact while a request to it runs,
/// also one started by a screen that was left since, and how that one's end
/// reaches the next screen.
@MainActor
final class ContactRequestActivityTests: XCTestCase {
    private let pair = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 2, count: 32))
    private let other = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 3, count: 32))
    private let reply = ContactRequestActivity.Submission(
        kind: .reply, way: .privately, contactName: "alice")

    func testShouldRunOneRequestToAContactAtATime() {
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(reply)))
        XCTAssertFalse(activity.begin(pair, .preparing), "another screen may not start a second one")
        XCTAssertEqual(activity.running[pair], .sending(reply), "the refused one changes nothing")
        XCTAssertTrue(activity.begin(other, .preparing), "another contact is free")
        activity.end(pair)
        XCTAssertFalse(activity.isRunning(pair))
        XCTAssertTrue(activity.isRunning(other))
        XCTAssertTrue(activity.begin(pair, .preparing))
    }

    /// The words KotlinExampleApp uses for the same.
    func testShouldSayWhatRunsAndHowItEnded() {
        let activity = ContactRequestActivity()
        XCTAssertNil(activity.runningNote(of: pair))
        XCTAssertTrue(activity.begin(pair, .sending(reply)))
        XCTAssertEqual(
            activity.runningNote(of: pair),
            "Sending your private reply to alice. This takes a minute or two, and goes on if you leave this page.")
        XCTAssertEqual(
            activity.runningNote(of: pair, canLeave: false),
            "Sending your private reply to alice. This takes a minute or two.",
            "Add Contact stays open while it sends")
        XCTAssertTrue(activity.refusedMessage(of: pair).hasSuffix(" Nothing new was sent."))

        let request = ContactRequestActivity.Submission(kind: .request, way: .privately, contactName: "bob")
        XCTAssertEqual(request.sentText, "Your private request to bob was sent.")
        XCTAssertEqual(
            reply.arrivedBeforeText,
            "Your private reply to alice had arrived before. Nothing new was sent, and nothing was paid.")

        // Half a minute passes before it is known whether anything is sent
        XCTAssertTrue(activity.begin(other, .preparing))
        XCTAssertEqual(activity.runningNote(of: other), "A request to this contact is being prepared.")
    }

    /// Requests was left while it was read how the sender is reached: it asks
    /// once it is back, unless they were answered from another screen since.
    func testShouldKeepTheQuestionUntilItIsAnswered() {
        let activity = ContactRequestActivity()
        activity.ask(about: pair)
        activity.forgetEndings(of: pair.identityId, at: .requests)
        XCTAssertTrue(activity.begin(other, .preparing))
        XCTAssertEqual(activity.question, pair)
        XCTAssertTrue(activity.begin(pair, .sending(reply)))
        XCTAssertNil(activity.question)

        activity.ask(about: pair)
        activity.endQuestion()
        XCTAssertNil(activity.question)
    }

    /// The row of a reply that was sent is hidden also on a screen opened since,
    /// which says that it was sent instead.
    func testShouldTellTheRepliesThatWereSent() {
        let activity = ContactRequestActivity()
        activity.keep(.init(text: reply.sentText, isSuccess: true), of: pair, at: .requests)
        activity.keep(.init(text: "Accept failed: x"), of: other, at: .requests)
        XCTAssertEqual(
            activity.successes(of: pair.identityId, at: .requests), [pair.contactId: reply.sentText])
        XCTAssertTrue(activity.successes(of: pair.identityId, at: .contactPage).isEmpty)
        XCTAssertTrue(activity.successes(of: pair.contactId, at: .requests).isEmpty, "another identity")
        activity.forgetSuccesses(of: pair.identityId, at: .requests)
        XCTAssertTrue(activity.successes(of: pair.identityId, at: .requests).isEmpty)
        XCTAssertNotNil(activity.ending(of: other, at: .requests), "a failure stays until the screen is left")
    }

    /// The screen is left while its accept runs and opened again: it starts
    /// with nothing of its own, reads that the wallet holds the contact, and
    /// must not take that for a hold that outlived its send.
    func testShouldOfferNothingOnAScreenOpenedWhileARequestRuns() {
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(reply)))
        var reopened = PrivateRepliesPendingSnapshot()

        func offers() -> (send: Bool, retry: Bool, hold: Bool, text: String?) {
            let running = activity.isRunning(pair)
            let contact = pair.contactId
            return (
                !running && reopened.allowsSubmission(to: contact),
                reopened.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: running),
                reopened.wait(of: contact, isSubmitting: running) != nil,
                ContactRequestSubmissionOutcome.rowMessage(
                    isSubmitting: running, pending: reopened.isPending(contact),
                    keyExchangePending: reopened.isKeyExchangePending(contact), error: nil))
        }

        // First the wallet holds nothing yet: a send would look free
        for holds in [
            ContactRequestHolds(),
            ContactRequestHolds(privatelyHeld: [pair.contactId], keyExchangeHeld: [pair.contactId]),
        ] {
            reopened.record(holds, for: [pair.contactId])
            let now = offers()
            XCTAssertFalse(now.send || now.retry || now.hold)
            XCTAssertNil(now.text)
        }

        // It ended and the wallet still holds the contact
        activity.end(pair)
        let after = offers()
        XCTAssertFalse(after.send)
        XCTAssertTrue(after.retry && after.hold)
        XCTAssertEqual(after.text, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)

        reopened.record(ContactRequestHolds(), for: [pair.contactId])
        XCTAssertTrue(offers().send)
    }

    /// What an attempt left to say waits for a screen that shows it, and goes
    /// once that one is left.
    func testShouldKeepHowAnAttemptEndedForTheNextScreen() {
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(reply)))
        activity.forgetEndings(of: pair.identityId, at: .requests) // the screen is left
        activity.keep(.init(text: "Accept failed: x"), of: pair, at: .requests)
        activity.end(pair)
        XCTAssertEqual(activity.ending(of: pair, at: .requests)?.text, "Accept failed: x")
        XCTAssertNil(activity.ending(of: pair, at: .contactPage), "each screen shows its own")

        activity.forgetEndings(of: other.identityId, contactId: other.contactId, at: .requests)
        XCTAssertNotNil(activity.ending(of: pair, at: .requests), "another contact's page was left")
        activity.forgetEndings(of: pair.identityId, at: .requests)
        XCTAssertNil(activity.ending(of: pair, at: .requests))
    }

    /// A rotation that may be paid for stays held also after its page was left.
    func testShouldKeepAnUnsettledRotationHeld() {
        let activity = ContactRequestActivity()
        activity.holdRotation(pair)
        activity.forgetEndings(of: pair.identityId, contactId: pair.contactId, at: .contactPage)
        XCTAssertTrue(activity.isRotationUnsettled(pair))
        XCTAssertFalse(activity.isRotationUnsettled(other))
    }

    // MARK: - The older kinds

    private typealias Submission = ContactRequestActivity.Submission

    private var olderSubmissions: [Submission] {
        [
            Submission(kind: .request, way: .publicly, contactName: "alice"),
            Submission(kind: .request, way: .privately, contactName: "alice"),
            Submission(kind: .reply, way: .inKind, contactName: "alice"),
            Submission(kind: .reply, way: .privately, contactName: "alice"),
        ]
    }

    /// The words KotlinExampleApp uses: only a request that is paid for is
    /// called private, and the wallet decides which one a reply in kind is.
    func testShouldNameEachOlderKind() {
        XCTAssertEqual(
            olderSubmissions.map { $0.runningText(canLeave: true) },
            [
                "Sending your request to alice. This can take a minute",
                "Sending your private request to alice. This takes a minute or two",
                "Sending your reply to alice. This takes a minute or two",
                "Sending your private reply to alice. This takes a minute or two",
            ].map { $0 + ", and goes on if you leave this page." })
        XCTAssertEqual(olderSubmissions[0].runningText(canLeave: false), "Sending your request to alice. This can take a minute.")
        XCTAssertEqual(olderSubmissions[0].sentText, "Your request to alice was sent.")
        XCTAssertEqual(olderSubmissions[2].sentText, "Your reply to alice was sent.")
        XCTAssertEqual(CollisionAccept.privateReply.way, .privately)
        XCTAssertEqual(CollisionAccept.replyInKind.way, .inKind)
    }

    private func row(
        _ activity: ContactRequestActivity, _ holds: PrivateRepliesPendingSnapshot
    ) -> IncomingRequestState {
        IncomingRequestState(of: pair, activity: activity, holds: holds)
    }

    private func read(_ holds: ContactRequestHolds?) -> PrivateRepliesPendingSnapshot {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(holds, for: [pair.contactId])
        return snapshot
    }

    /// Whichever older kind runs, from its start and with what the wallet holds
    /// for it meanwhile: a row made anew says that it runs and offers nothing.
    func testShouldOfferNothingWhileAnOlderRequestRuns() {
        for submission in olderSubmissions {
            let activity = ContactRequestActivity()
            XCTAssertTrue(activity.begin(pair, .preparing))
            XCTAssertTrue(row(activity, read(ContactRequestHolds())).isBusy)
            activity.send(submission, to: pair)
            XCTAssertFalse(activity.begin(pair, .preparing), "no second one, whatever its kind")
            for holds in [
                ContactRequestHolds(),
                ContactRequestHolds(privatelyHeld: [pair.contactId]),
                ContactRequestHolds(publicUnconfirmed: [pair.contactId]),
                nil,
            ] {
                let reopened = row(activity, read(holds))
                XCTAssertTrue(reopened.isBusy)
                XCTAssertEqual(reopened.running, submission.runningText(canLeave: true))
                XCTAssertNil(reopened.message, "a hold of a running request is not told as one that outlived it")
                XCTAssertFalse(reopened.offersRetry)
                XCTAssertNil(
                    read(holds).wait(of: pair.contactId, isSubmitting: activity.isRunning(pair)), "Add Contact")
            }
            activity.end(pair)
            XCTAssertFalse(row(activity, read(ContactRequestHolds())).isBusy)
        }
    }

    /// It ended while the user was elsewhere and may have gone through: the
    /// wallet's hold says so on the row made anew, until a read ends it, and the
    /// wallet is not asked again.
    func testShouldLeaveAnUnconfirmedOlderAcceptToTheWalletsHold() {
        for (error, holds, text) in [
            (
                PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent),
                ContactRequestHolds(publicUnconfirmed: [pair.contactId]),
                ContactRequestSubmissionOutcome.publicRequestUnconfirmedMessage
            ),
            (
                .shieldedSpendUnconfirmed("no answer", payment: .maybeSent),
                ContactRequestHolds(privatelyHeld: [pair.contactId]),
                ContactRequestSubmissionOutcome.privateRequestPendingMessage
            ),
            (
                .publicContactRequestUnconfirmed("an earlier one"),
                ContactRequestHolds(publicUnconfirmed: [pair.contactId]),
                ContactRequestSubmissionOutcome.publicRequestUnconfirmedMessage
            ),
        ] {
            let activity = ContactRequestActivity()
            XCTAssertTrue(activity.begin(pair, .preparing))
            activity.send(olderSubmissions[2], to: pair)
            activity.keep(
                .ofAccept(
                    from: pair.contactId, outcome: .of(error, sentOn: .classical), error: error,
                    wasCalled: true, isRetry: false, holds: read(holds)),
                of: pair, at: .requests)
            activity.end(pair)

            let reopened = row(activity, read(holds))
            XCTAssertTrue(reopened.isBusy)
            XCTAssertEqual(reopened.message, text)
            XCTAssertFalse(reopened.offersRetry, "only for one through a key exchange")
            XCTAssertTrue(row(activity, read(nil)).isBusy, "a failed read ends no hold")
            let settled = row(activity, read(ContactRequestHolds()))
            XCTAssertFalse(settled.isBusy)
            XCTAssertNil(settled.message, "its text ends with the hold")
        }
    }

    /// It failed while the user was elsewhere: the row made anew says why and
    /// offers the accept again.
    func testShouldTellAFailedOlderAcceptOnARowMadeAnew() {
        let error = PlatformWalletError.walletOperation(
            "no credits", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: true))
        func ending(wasCalled: Bool, holds: ContactRequestHolds?) -> ContactRequestActivity.Ending? {
            .ofAccept(
                from: pair.contactId, outcome: .of(error, sentOn: wasCalled ? .classical : nil), error: error,
                wasCalled: wasCalled, isRetry: false, holds: read(holds))
        }
        let activity = ContactRequestActivity()
        activity.keep(ending(wasCalled: true, holds: ContactRequestHolds()), of: pair, at: .requests)
        let reopened = row(activity, read(ContactRequestHolds()))
        XCTAssertFalse(reopened.isBusy)
        XCTAssertEqual(
            reopened.message?.hasPrefix("Accept failed: Nothing was sent. "), true, reopened.message ?? "nil")
        XCTAssertNil(reopened.retryAnswer)
        XCTAssertEqual(
            ending(wasCalled: false, holds: ContactRequestHolds())?.text.hasPrefix("Nothing was sent. "), true)

        // It may have gone through and nothing is known to hold it: said
        let unconfirmed = PlatformWalletError.shieldedSpendUnconfirmed("no answer", payment: .maybeSent)
        for holds in [ContactRequestHolds(), nil] {
            XCTAssertEqual(
                ContactRequestActivity.Ending.ofAccept(
                    from: pair.contactId, outcome: .of(unconfirmed, sentOn: .classical), error: unconfirmed,
                    wasCalled: true, isRetry: false, holds: read(holds))?.text,
                ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage)
        }
    }

    /// Of a held request through a key exchange the wallet was asked again: the
    /// answer stands beside the hold. An ending of another kind does not.
    func testShouldShowOnlyAnAnswerBesideAHold() {
        let held = read(ContactRequestHolds(privatelyHeld: [pair.contactId], keyExchangeHeld: [pair.contactId]))
        let activity = ContactRequestActivity()
        activity.keep(.init(text: "Accept failed: x"), of: pair, at: .requests)
        XCTAssertTrue(row(activity, held).offersRetry)
        XCTAssertNil(row(activity, held).retryAnswer)
        activity.keep(.init(text: "not settled", isAnswer: true), of: pair, at: .requests)
        XCTAssertEqual(row(activity, held).retryAnswer, "not settled")
        XCTAssertEqual(row(activity, held).message, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
        let ignoring = IncomingRequestState(of: pair, activity: activity, holds: held, isIgnoring: true)
        XCTAssertFalse(ignoring.offersRetry)
    }
}
