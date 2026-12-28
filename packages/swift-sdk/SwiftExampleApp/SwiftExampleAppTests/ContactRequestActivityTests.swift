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
    private let first = ContactRequestActivity.Submission(
        kind: .request, way: .privately, contactName: "alice")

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
        activity.ask(about: pair, .privateReply)
        activity.forgetEndings(of: pair.identityId, at: .requests)
        XCTAssertTrue(activity.begin(other, .preparing))
        XCTAssertEqual(activity.question, .init(pair: pair, accept: .privateReply))
        XCTAssertTrue(activity.begin(pair, .sending(reply)))
        XCTAssertNil(activity.question)

        activity.ask(about: pair, .privateReply)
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

    /// The page's sync can still run when a rotation ends, one that was already
    /// sent within seconds. What the rotation said stays.
    func testShouldNotReplaceWhatARotationSaidByASyncThatStartedBefore() {
        let activity = ContactRequestActivity()
        let notRead = ContactRequestActivity.Ending(text: "could not be read", asksForSync: true)
        for found in [nil, notRead] {
            let before = activity.moment
            XCTAssertTrue(activity.begin(pair, .sending(first)))
            let during = activity.moment
            activity.keep(.rotationAlreadySent, of: pair, at: .contactPage)
            activity.end(pair)
            for start in [before, during] {
                activity.keep(found, of: pair, at: .contactPage, readAt: start)
                XCTAssertEqual(activity.ending(of: pair, at: .contactPage), .rotationAlreadySent)
            }

            let after = activity.moment
            XCTAssertTrue(activity.begin(other, .sending(first)), "another contact's")
            activity.end(other)
            activity.keep(found, of: pair, at: .contactPage, readAt: after)
            XCTAssertEqual(activity.ending(of: pair, at: .contactPage), found)
        }
    }

    /// Neither does it end a refusal that came while it ran: it says nothing
    /// about that request.
    func testShouldKeepARefusalToldSinceTheReadStarted() async {
        for error in Self.refusedAsPending {
            let activity = ContactRequestActivity()
            let start = activity.moment
            await attempt(first, on: activity, throwing: error, isHeld: false)
            activity.endRefusals(of: pair.identityId, readAt: start)
            XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(notice: .inFlight(settling)))
            activity.endRefusals(of: pair.identityId, readAt: activity.moment)
            XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(submit: true))
        }
    }

    // MARK: - The older kinds

    private typealias Submission = ContactRequestActivity.Submission

    private var olderSubmissions: [Submission] {
        [
            Submission(kind: .request, way: .publicly, contactName: "alice"),
            Submission(kind: .request, way: .privately, contactName: "alice"),
            Submission(kind: .reply, way: .publicly, contactName: "alice"),
            Submission(kind: .reply, way: .privately, contactName: "alice"),
        ]
    }

    /// The words KotlinExampleApp uses: only a request that is paid for is
    /// called private.
    func testShouldNameEachOlderKind() {
        XCTAssertEqual(
            olderSubmissions.map { $0.runningText(canLeave: true) },
            [
                "Sending your request to alice. This can take a minute",
                "Sending your private request to alice. This takes a minute or two",
                "Sending your reply to alice. This can take a minute",
                "Sending your private reply to alice. This takes a minute or two",
            ].map { $0 + ", and goes on if you leave this page." })
        XCTAssertEqual(olderSubmissions[0].runningText(canLeave: false), "Sending your request to alice. This can take a minute.")
        XCTAssertEqual(olderSubmissions[0].sentText, "Your request to alice was sent.")
        XCTAssertEqual(olderSubmissions[2].sentText, "Your reply to alice was sent.")
        XCTAssertEqual(CollisionAccept.privateReply.way, .privately)
        XCTAssertEqual(CollisionAccept.throughKeyExchange.way, .privately)
        XCTAssertEqual(CollisionAccept.publicReply.way, .publicly)
    }

    private func row(
        _ activity: ContactRequestActivity, _ holds: PrivateRepliesPendingSnapshot
    ) -> IncomingRequestState {
        IncomingRequestState(of: pair, activity: activity, holds: holds)
    }

    /// What Requests does with an accept that threw.
    private func endAccept(
        with error: PlatformWalletError, on route: ContactRequestRoute, isRetry: Bool = false,
        holds: PrivateRepliesPendingSnapshot, on activity: ContactRequestActivity
    ) {
        let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: route)
        activity.keepRefusal(outcome, error: error, of: pair, holds: holds, isRetry: isRetry)
        activity.keep(
            .ofAccept(outcome: outcome, error: error, wasCalled: true, isRetry: isRetry), of: pair, at: .requests)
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
            endAccept(with: error, on: .classical, holds: read(holds), on: activity)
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
        func ending(wasCalled: Bool) -> ContactRequestActivity.Ending? {
            .ofAccept(
                outcome: .of(error, sentOn: wasCalled ? .classical : nil), error: error,
                wasCalled: wasCalled, isRetry: false)
        }
        let activity = ContactRequestActivity()
        activity.keep(ending(wasCalled: true), of: pair, at: .requests)
        let reopened = row(activity, read(ContactRequestHolds()))
        XCTAssertFalse(reopened.isBusy)
        XCTAssertEqual(
            reopened.message?.hasPrefix("Accept failed: Nothing was sent. "), true, reopened.message ?? "nil")
        XCTAssertNil(reopened.retryAnswer)
        XCTAssertEqual(
            ending(wasCalled: false)?.text.hasPrefix("Nothing was sent. "), true)

        // It may have gone through and nothing is known to hold it: said, and no
        // other one is offered until the requests were read
        let unconfirmed = PlatformWalletError.shieldedSpendUnconfirmed("no answer", payment: .maybeSent)
        for holds in [ContactRequestHolds(), nil] {
            endAccept(with: unconfirmed, on: .classical, holds: read(holds), on: activity)
            let waiting = row(activity, read(ContactRequestHolds()))
            XCTAssertEqual(waiting.message, ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage)
            XCTAssertEqual(waiting.mark, .unsettled)
            XCTAssertTrue(waiting.isBusy)
            activity.endRefusals(of: pair.identityId)
            XCTAssertFalse(row(activity, read(ContactRequestHolds())).isBusy)
            XCTAssertNil(row(activity, read(ContactRequestHolds())).message)
        }
    }

    /// Of a held request through a key exchange the wallet was asked again: the
    /// answer stands beside the hold. An ending of another kind does not.
    func testShouldShowOnlyAnAnswerBesideAHold() async {
        let held = read(ContactRequestHolds(privatelyHeld: [pair.contactId], keyExchangeHeld: [pair.contactId]))
        let activity = ContactRequestActivity()
        await attempt(reply, on: activity, throwing: unconfirmed, isHeld: true)
        activity.keep(.init(text: "Accept failed: x"), of: pair, at: .requests)
        XCTAssertTrue(row(activity, held).offersRetry)
        XCTAssertNil(row(activity, held).retryAnswer)
        activity.keep(.init(text: "not settled", isAnswer: true), of: pair, at: .requests)
        XCTAssertEqual(row(activity, held).retryAnswer, "not settled")
        XCTAssertEqual(row(activity, held).message, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
        let ignoring = IncomingRequestState(of: pair, activity: activity, holds: held, isIgnoring: true)
        XCTAssertFalse(ignoring.offersRetry)
    }

    // MARK: - A first request or a reply that may be paid for

    private static let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)

    /// How a second look can end with nothing sent; nil: stopped before the call.
    private let sentNothing: [PlatformWalletError?] = [
        nil,
        .walletOperation("transport error", payment: notSent),
        .keyExchangeReadNotSettled("x", payment: notSent),
        .privateContactRequestPending("x", payment: notSent),
        .invalidHandle("manager shutdown is in progress"),
    ]
    private let unconfirmed = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)

    /// What the wallet's read says of the contact: that it holds them for a
    /// request through a key exchange, or for nothing.
    private func holds(_ isHeld: Bool) -> PrivateRepliesPendingSnapshot {
        let contacts: Set<Data> = isHeld ? [pair.contactId] : []
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(
            ContactRequestHolds(privatelyHeld: contacts, keyExchangeHeld: contacts), for: [pair.contactId])
        return snapshot
    }

    /// Runs a paid call as a screen does. It throws `error`, or goes through.
    private func call(
        _ submission: ContactRequestActivity.Submission, on activity: ContactRequestActivity, throwing error: Error?
    ) async {
        XCTAssertTrue(activity.begin(pair, .sending(submission)))
        try? await activity.tracking(pair) { if let error { throw error } }
        activity.end(pair)
    }

    /// The first one may be on chain, whatever became of a second attempt that
    /// sent nothing, and also where the wallet holds nothing for the contact any
    /// more. So neither a plain send nor a plain accept comes back, only another
    /// look, until the contact is known to have it.
    func testShouldOfferOnlyAnotherLookUntilTheRequestArrived() async {
        let onlyRetry = ContactRequestOffers(submit: false, retry: true)
        for submission in [first, reply] {
            for (index, error) in sentNothing.enumerated() {
                let label = "\(submission.kind) \(index)"
                let activity = ContactRequestActivity()
                func offers(_ isHeld: Bool, sent: Bool? = false) -> ContactRequestOffers {
                    activity.offers(pair, holds: holds(isHeld), sentThroughKeyExchange: sent)
                }
                XCTAssertEqual(offers(false), ContactRequestOffers(submit: true, retry: false), label)
                await call(submission, on: activity, throwing: unconfirmed)
                XCTAssertEqual(offers(true), onlyRetry, label)
                XCTAssertEqual(offers(false), onlyRetry, "\(label): the wallet holds nothing")

                for _ in 0..<2 {
                    XCTAssertTrue(activity.begin(pair, .sending(submission)))
                    XCTAssertEqual(offers(false), ContactRequestOffers(), "\(label): it runs")
                    activity.end(pair)
                    if let error { await call(submission, on: activity, throwing: error) }
                    activity.forgetEndings(of: pair.identityId, at: .requests) // the screen is left
                    XCTAssertEqual(offers(true), onlyRetry, label)
                    XCTAssertEqual(offers(false), onlyRetry, "\(label): the wallet holds nothing")
                    XCTAssertNotNil(activity.refusalOfFirstRequest(
                        to: pair, on: .keyExchange, holds: holds(false), sentThroughKeyExchange: false), label)
                }
                XCTAssertEqual(
                    activity.offers(
                        pair, holds: PrivateRepliesPendingSnapshot(), sentThroughKeyExchange: false),
                    ContactRequestOffers(), "\(label): the holds could not be read")
                XCTAssertEqual(offers(false, sent: nil), ContactRequestOffers(), "\(label): or not whose it is")
                XCTAssertEqual(
                    offers(false, sent: true), ContactRequestOffers(submit: true, retry: false),
                    "\(label): the wallet read it back")
                await call(submission, on: activity, throwing: nil)
                XCTAssertEqual(
                    offers(false), ContactRequestOffers(submit: true, retry: false), "\(label): it arrived")
            }
        }
    }

    /// The row of a reply that may be paid for, where the wallet holds nothing
    /// for the contact any more, also on a row made anew.
    func testShouldOfferOnlyAnotherLookOnTheRowOfAReplyThatMayBePaidFor() async throws {
        let mayHave = ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage
        let error = try XCTUnwrap(sentNothing[1])
        let activity = ContactRequestActivity()
        for (thrown, isRetry) in [(unconfirmed, false), (error, true)] {
            await call(reply, on: activity, throwing: thrown)
            endAccept(
                with: thrown, on: .keyExchange, isRetry: isRetry, holds: holds(false), on: activity)
            let row = IncomingRequestState(of: pair, activity: activity, holds: holds(false))
            XCTAssertTrue(row.isBusy, "no Accept")
            XCTAssertTrue(row.offersRetry)
            XCTAssertEqual(row.message, mayHave)
            XCTAssertEqual(row.mark, .unsettled)
            XCTAssertEqual(
                row.retryAnswer, isRetry ? "Nothing new was sent. \(error.localizedDescription)" : nil)
            XCTAssertEqual(row.retryMark, .failed)
            XCTAssertFalse(
                IncomingRequestState(of: pair, activity: activity, holds: holds(false), isIgnoring: true).offersRetry)
        }
        activity.settle(pair)
        XCTAssertFalse(IncomingRequestState(of: pair, activity: activity, holds: holds(false)).isBusy)
    }

    /// Why the button is off, and what the second look came to: neither takes
    /// the other's place.
    func testShouldGoOnSayingThatTheFirstOneMayHaveGoneThrough() async {
        let activity = ContactRequestActivity()
        func said(_ isHeld: Bool = false, sent: Bool? = false) -> String? {
            guard case .inFlight(let text)? = shown(activity, isHeld: isHeld, sent: sent).notice else { return nil }
            return text
        }
        /// On a screen that does not show it, the QR sheet
        func elsewhere(_ outcome: ContactRequestSubmissionOutcome) -> String {
            activity.text(
                of: outcome, error: unconfirmed, for: pair, holds: holds(false), sentThroughKeyExchange: false)
        }
        let nothing = ContactRequestSubmissionOutcome.failed("Nothing was sent. x")
        await call(first, on: activity, throwing: sentNothing[1])
        XCTAssertNil(said(), "nothing was sent")
        XCTAssertEqual(elsewhere(nothing), "Nothing was sent. x")

        for (error, text) in [
            (unconfirmed, ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage),
            (.privateContactRequestPending("x", payment: .maybeSent),
             ContactRequestSubmissionOutcome.paidNotReadBackMessage),
        ] as [(PlatformWalletError, String)] {
            await call(first, on: activity, throwing: error)
            XCTAssertEqual(said(), text)
            await call(first, on: activity, throwing: sentNothing[1])
            XCTAssertEqual(said(), text, "the second look sent nothing")
            XCTAssertNil(said(true), "the wallet's hold says it")
            XCTAssertNil(said(sent: true), "the wallet has it")
            XCTAssertEqual(elsewhere(nothing), "\(text)\nNothing new was sent. x", "the earlier one first")
            XCTAssertEqual(
                elsewhere(.privateRequestPending),
                ContactRequestSubmissionOutcome.earlierRequestSettlingMessage, "that text says it already")
        }
        XCTAssertTrue(activity.begin(pair, .sending(first)))
        XCTAssertNil(said(), "one runs")
        activity.end(pair)
        activity.settle(pair)
        XCTAssertNil(said(), "it had arrived")
    }

    /// What is held for a contact who has a request of ours is a rotation: it is
    /// never tried again, neither before nor after an attempt that sent nothing.
    func testShouldOfferNoOtherLookForARotation() async {
        let activity = ContactRequestActivity()
        for error in [nil] + sentNothing {
            if let error { await call(first, on: activity, throwing: error) }
            for isHeld in [true, false] {
                for sent in [true, nil] as [Bool?] {
                    let offers = activity.offers(pair, holds: holds(isHeld), sentThroughKeyExchange: sent)
                    XCTAssertFalse(offers.retry)
                }
            }
        }
    }

    /// One of the older kinds that may have gone through stands in the way of a
    /// request to the owner of a code whichever way that goes. Where keys are
    /// missing none goes, and the sheet says that.
    func testShouldRefuseAnotherRequestToTheOwnerOfACodeOnEitherRoute() {
        let activity = ContactRequestActivity()
        let error = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        activity.keepRefusal(.of(error, sentOn: .classical), error: error, of: pair, holds: holds(false))
        for (route, isRefused) in [
            (ContactRequestRoute.classical, true), (.keyExchange, true),
            (.classicalKeysMissing, false), (.keyExchangeKeysMissing, false),
        ] {
            XCTAssertEqual(
                activity.refusalOfFirstRequest(
                    to: pair, on: route, holds: holds(false), sentThroughKeyExchange: false) != nil,
                isRefused, "\(route)")
        }
    }

    /// A code names a contact no form or row stands for. The sheet offers no
    /// first request to one that is held, or that may be, and says why.
    func testShouldOfferNoFirstRequestToAHeldContactOfACode() async {
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .preparing), "the sheet's own attempt runs")
        func refusal(_ holds: PrivateRepliesPendingSnapshot, sent: Bool? = false) -> String? {
            activity.refusalOfFirstRequest(to: pair, on: .keyExchange, holds: holds, sentThroughKeyExchange: sent)
        }
        XCTAssertNil(refusal(holds(false)))
        XCTAssertEqual(refusal(holds(true)), ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
        var unread = holds(true)
        unread.record(nil, for: [pair.contactId])
        XCTAssertNotNil(refusal(unread), "a failed read frees nothing")
        XCTAssertEqual(
            refusal(PrivateRepliesPendingSnapshot()), PrivateRepliesPendingSnapshot.unavailableMessage)

        activity.end(pair)
        await call(first, on: activity, throwing: unconfirmed)
        XCTAssertEqual(refusal(holds(false)), ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage)
        XCTAssertNil(refusal(holds(false), sent: true), "the wallet finds it and pays nothing")
    }

    // MARK: - A text about a request in flight, and a control that sends

    private let settling = ContactRequestSubmissionOutcome.earlierRequestSettlingMessage

    /// The wallet refuses an attempt for an earlier request to the contact.
    private static let refusedAsPending: [PlatformWalletError] = [
        .privateContactRequestPending("x", payment: notSent), .keyExchangePending("x", payment: notSent),
    ]

    /// The text and the controls of one screen for the contact, which are read
    /// from the same store whichever screen the attempt was made on.
    private struct Shown: Equatable {
        var notice: EarlierRequestNotice?
        var submit = false
        var retry = false
    }

    private func shown(_ activity: ContactRequestActivity, isHeld: Bool, sent: Bool?) -> Shown {
        let offers = activity.offers(pair, holds: holds(isHeld), sentThroughKeyExchange: sent)
        return Shown(
            notice: activity.notice(of: pair, holds: holds(isHeld), sentThroughKeyExchange: sent),
            submit: offers.submit, retry: offers.retry)
    }

    /// An attempt as a screen makes it, that ends with `error`. The wallet's holds
    /// are read right after it.
    private func attempt(
        _ submission: ContactRequestActivity.Submission, on activity: ContactRequestActivity,
        throwing error: PlatformWalletError, isHeld: Bool, isRotation: Bool = false, isRetry: Bool = false
    ) async {
        XCTAssertTrue(activity.begin(pair, .sending(submission)))
        if !isRotation { try? await activity.tracking(pair) { () -> Void in throw error } }
        activity.keepRefusal(
            .of(error, sentOn: .keyExchange), error: error, of: pair, holds: holds(isHeld),
            isRotation: isRotation, isRetry: isRetry)
        XCTAssertNil(activity.notice(of: pair, holds: holds(isHeld), sentThroughKeyExchange: false), "it runs")
        activity.end(pair)
    }

    /// Held, asked again, landed (form 1). While the wallet holds the contact its
    /// answer stands beside the hold; once it has the request, that is said, and
    /// only then a send is offered.
    func testShouldSayThatTheRequestWasSentOnceTheWalletHasIt() async {
        for submission in [first, reply] {
            for error in Self.refusedAsPending {
                for wasHeldAfter in [true, false] {
                    let activity = ContactRequestActivity()
                    await attempt(submission, on: activity, throwing: unconfirmed, isHeld: true)
                    XCTAssertEqual(shown(activity, isHeld: true, sent: false), Shown(retry: true))
                    await attempt(submission, on: activity, throwing: error, isHeld: wasHeldAfter, isRetry: true)
                    XCTAssertEqual(
                        shown(activity, isHeld: true, sent: false), Shown(notice: .answer(settling), retry: true))
                    let landed = Shown(notice: .arrived(submission.sentText), submit: true)
                    XCTAssertEqual(shown(activity, isHeld: false, sent: true), landed)
                    activity.endRefusals(of: pair.identityId)
                    XCTAssertEqual(shown(activity, isHeld: false, sent: true), landed, "a sync found it")
                }
            }
        }
    }

    /// The same where this app does not remember the first one, as after a
    /// restart: its hold is all there is, and the text goes with it.
    func testShouldDropTheRefusalWithTheHoldItIsAbout() async {
        for error in Self.refusedAsPending {
            let activity = ContactRequestActivity()
            await attempt(first, on: activity, throwing: error, isHeld: true)
            XCTAssertEqual(
                shown(activity, isHeld: true, sent: false), Shown(), "the hold is said, and nothing is offered")
            XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(submit: true))
            XCTAssertEqual(
                shown(activity, isHeld: false, sent: true),
                Shown(notice: .arrived(first.sentText), submit: true))
        }
    }

    /// The wallet can be asked again only about what this app sent. After a restart
    /// it knows of nothing: a request built anew from the lists and the form could be
    /// a reply where a first request is held, or carry another label.
    func testShouldAskAgainOnlyAboutARequestTheAppKnows() async {
        let restarted = ContactRequestActivity()
        XCTAssertEqual(shown(restarted, isHeld: true, sent: false), Shown())
        XCTAssertNil(restarted.heldSubmission(of: pair))
        let waiting = holds(true).wait(of: pair.contactId, isSubmitting: false)
        XCTAssertEqual(waiting?.text, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
        XCTAssertEqual(waiting?.control, .syncPrivate)

        // A tap that the wallet refused for an earlier one sent nothing
        await attempt(first, on: restarted, throwing: Self.refusedAsPending[0], isHeld: true)
        XCTAssertFalse(shown(restarted, isHeld: true, sent: false).retry)
        XCTAssertNil(restarted.heldSubmission(of: pair))
    }

    /// What is repeated is what went out, its label included, also after a look
    /// that sent nothing, and whatever came from the contact meanwhile.
    func testShouldRepeatTheRequestThatMayHaveBeenSent() async {
        let labeled = ContactRequestActivity.Submission(
            kind: .request, way: .privately, contactName: "alice", accountLabel: "work")
        for submission in [labeled, reply] {
            let activity = ContactRequestActivity()
            await attempt(submission, on: activity, throwing: unconfirmed, isHeld: true)
            XCTAssertEqual(activity.heldSubmission(of: pair), submission)
            XCTAssertTrue(shown(activity, isHeld: true, sent: false).retry)
            await attempt(submission, on: activity, throwing: Self.refusedAsPending[0], isHeld: true, isRetry: true)
            XCTAssertEqual(activity.heldSubmission(of: pair), submission)
            activity.endRefusals(of: pair.identityId)
            XCTAssertEqual(activity.heldSubmission(of: pair), submission, "a read that did not find it")
            XCTAssertNil(activity.heldSubmission(of: other))
            activity.settle(pair)
            XCTAssertNil(activity.heldSubmission(of: pair), "it had arrived")
        }
        XCTAssertEqual(
            ContactRequestClosingNotice.sent(labeled),
            ContactRequestClosingNotice(title: "Sent", message: "Your private request to alice was sent."),
            "this app may have paid for it, so nothing is said of that")
    }

    /// Refused as pending while the wallet's read holds nothing (form 2): every
    /// screen says so and offers nothing that sends, until the requests were read
    /// to the end. Form 3 is the same: the row's Accept after a refusal that Add
    /// Contact, the QR sheet or a claim was told.
    func testShouldOfferNothingThatSendsBesideARequestInFlight() async {
        for error in Self.refusedAsPending {
            let activity = ContactRequestActivity()
            await attempt(first, on: activity, throwing: error, isHeld: false)
            for sent in [false, nil] as [Bool?] {
                XCTAssertEqual(shown(activity, isHeld: false, sent: sent), Shown(notice: .inFlight(settling)))
            }
            XCTAssertEqual(
                activity.refusalOfFirstRequest(to: pair, on: .keyExchange, holds: holds(false), sentThroughKeyExchange: false),
                settling, "Add via QR")

            // The QR sheet asked for the route again, with no connection
            XCTAssertTrue(activity.begin(pair, .preparing))
            activity.keepRefusal(
                .failed("x"), error: unconfirmed, of: pair, holds: PrivateRepliesPendingSnapshot())
            activity.end(pair)
            XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(notice: .inFlight(settling)))

            activity.endRefusals(of: other.contactId)
            XCTAssertFalse(shown(activity, isHeld: false, sent: false).submit, "another identity's were read")
            activity.endRefusals(of: pair.identityId)
            XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(submit: true))
            XCTAssertNil(
                activity.refusalOfFirstRequest(to: pair, on: .keyExchange, holds: holds(false), sentThroughKeyExchange: false))
        }
    }

    /// A rotation refused so: that the contact has an earlier request of ours says
    /// nothing about the one in flight. No other screen sends meanwhile either.
    func testShouldOfferNoRotationBesideARequestInFlight() async {
        for error in Self.refusedAsPending {
            let activity = ContactRequestActivity()
            func page(_ isHeld: Bool, isSettled: Bool = false) -> KeyExchangeRotationState {
                KeyExchangeRotationState(
                    of: pair, activity: activity, holds: holds(isHeld),
                    latest: .answer(isSettled ? .possible : .earlierUnsettled, of: pair, activity))
            }
            /// The requests are read to the end, and the wallet is asked again.
            func settleByWallet() {
                activity.endRefusals(of: pair.identityId)
                activity.acceptAnswer(
                    LatestContactRequests(sent: .throughKeyExchange, received: .none, rotation: .possible),
                    of: pair, askedAt: activity.moment)
            }
            XCTAssertTrue(page(false, isSettled: true).offersRotation)
            await attempt(first, on: activity, throwing: error, isHeld: false, isRotation: true)
            XCTAssertEqual(page(false).text, settling)
            XCTAssertEqual(page(false).mark, .unsettled)
            XCTAssertTrue(page(false).offersSync)
            XCTAssertFalse(page(false).offersRotation)
            XCTAssertEqual(shown(activity, isHeld: false, sent: true), Shown(notice: .inFlight(settling)))

            settleByWallet()
            XCTAssertNil(page(false, isSettled: true).text)
            XCTAssertTrue(page(false, isSettled: true).offersRotation)

            await attempt(first, on: activity, throwing: error, isHeld: true, isRotation: true)
            XCTAssertEqual(page(true).text, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
            XCTAssertFalse(page(true).offersRotation)
            XCTAssertEqual(page(false, isSettled: true).text, settling, "until the wallet was asked again")
            XCTAssertFalse(page(false, isSettled: true).offersRotation)
            settleByWallet()
            XCTAssertNil(page(false, isSettled: true).text)
            XCTAssertTrue(page(false, isSettled: true).offersRotation)
        }
    }

    /// A row of Requests, also after a refusal that another screen was told
    /// (forms 2 and 3), and one whose request the wallet was asked about again.
    func testShouldOfferNoAcceptOnARowBesideARequestInFlight() async {
        for error in Self.refusedAsPending {
            let activity = ContactRequestActivity()
            await attempt(first, on: activity, throwing: error, isHeld: false)
            let refused = row(activity, holds(false))
            XCTAssertTrue(refused.isBusy, "neither Accept nor Ignore")
            XCTAssertEqual(refused.message, settling)
            XCTAssertEqual(refused.mark, .unsettled)
            activity.endRefusals(of: pair.identityId) // the pull the text asks for
            XCTAssertFalse(row(activity, holds(false)).isBusy)
            XCTAssertNil(row(activity, holds(false)).message)

            await attempt(reply, on: activity, throwing: unconfirmed, isHeld: true)
            endAccept(with: error, on: .keyExchange, isRetry: true, holds: holds(true), on: activity)
            let held = row(activity, holds(true))
            XCTAssertTrue(held.isBusy)
            XCTAssertEqual(held.message, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
            XCTAssertEqual(held.retryAnswer, settling)
            XCTAssertEqual(held.retryMark, .unsettled)
            let freed = row(activity, holds(false))
            XCTAssertTrue(freed.isBusy, "the reply may still be paid for")
            XCTAssertEqual(freed.message, ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage)
            XCTAssertTrue(freed.offersRetry)
            XCTAssertNil(freed.retryAnswer, "that text goes with the hold")
        }
    }

    /// One of the older kinds that may have gone through, with nothing known to
    /// hold the contact: no other one until a sync. A public one the wallet holds
    /// itself until it is settled.
    func testShouldNotOfferAnotherOlderRequestBesideOneInFlight() {
        for (error, isKept) in [
            (PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent), true),
            (.privateContactRequestPending("x", payment: .maybeSent), true),
            (.publicContactRequestUnconfirmed("x"), false),
            (.walletOperation("transport error", payment: Self.notSent), false),
        ] {
            let activity = ContactRequestActivity()
            activity.keepRefusal(
                .of(error, sentOn: .classical), error: error, of: pair, holds: holds(false))
            let now = shown(activity, isHeld: false, sent: false)
            XCTAssertEqual(now.submit, !isKept, "\(error)")
            XCTAssertEqual(now.notice != nil, isKept, "\(error)")
            activity.endRefusals(of: pair.identityId)
            XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(submit: true))
        }
    }

    /// This device's own payment is not ended by a sync that did not find it.
    func testShouldKeepWhatMayBePaidForAfterASyncThatDidNotFindIt() async {
        let activity = ContactRequestActivity()
        await attempt(first, on: activity, throwing: unconfirmed, isHeld: true)
        await attempt(first, on: activity, throwing: Self.refusedAsPending[0], isHeld: false, isRetry: true)
        XCTAssertEqual(shown(activity, isHeld: false, sent: false), Shown(notice: .inFlight(settling), retry: true))
        activity.endRefusals(of: pair.identityId)
        XCTAssertEqual(
            shown(activity, isHeld: false, sent: false),
            Shown(notice: .inFlight(ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage), retry: true))
    }

    /// Neither by a sync that failed, whatever the wallet answers after it, nor by a
    /// question that it could not answer: nothing that sends stands beside the text.
    func testShouldKeepWhatMayBePaidForAfterASyncThatFailed() async {
        let mayBePaid = EarlierRequestNotice.inFlight(ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage)
        for submission in [first, reply] {
            let activity = ContactRequestActivity()
            await attempt(submission, on: activity, throwing: unconfirmed, isHeld: false)
            activity.noteCheck(of: pair, readAt: activity.moment)
            for rotation in [KeyExchangeRotationReadiness.possible, .nothingToFollow, .earlierUnsettled, .notReadYet] {
                activity.acceptAnswer(
                    LatestContactRequests(sent: .none, received: .none, rotation: rotation),
                    of: pair, askedAt: activity.moment)
                XCTAssertEqual(
                    shown(activity, isHeld: false, sent: false), Shown(notice: mayBePaid, retry: true))
            }
            XCTAssertEqual(shown(activity, isHeld: false, sent: nil), Shown(notice: mayBePaid))
            XCTAssertEqual(shown(activity, isHeld: true, sent: false), Shown(retry: true), "beside the hold's text")
        }
    }

    /// The QR sheet has one place for its text: what is known of an earlier request
    /// comes first there too, also where only the wallet holds the contact.
    func testShouldSayWhatIsKnownOfAnEarlierRequestFirstOnTheQRSheet() async {
        let notRead = ContactReadError(problem: "Your contact requests could not be read", rest: "Try again. x")
        let outcome = ContactRequestSubmissionOutcome.of(notRead, sentOn: nil)
        func text(_ activity: ContactRequestActivity, _ holds: PrivateRepliesPendingSnapshot) -> String {
            activity.text(of: outcome, error: notRead, for: pair, holds: holds, sentThroughKeyExchange: false)
        }
        func earlier(_ activity: ContactRequestActivity, _ holds: PrivateRepliesPendingSnapshot) -> String? {
            activity.earlierRequest(to: pair, holds: holds, sentThroughKeyExchange: false)
        }
        let nothingNew = "\nYour contact requests could not be read, so nothing new was sent. Try again. x"
        var unread = PrivateRepliesPendingSnapshot()
        unread.record(nil, for: [pair.contactId])

        let activity = ContactRequestActivity()
        for holds in [holds(false), unread] {
            XCTAssertNil(earlier(activity, holds), "holds that could not be read name no request")
            XCTAssertEqual(text(activity, holds), notRead.message)
        }
        let held = ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage
        XCTAssertEqual(earlier(activity, holds(true)), held)
        XCTAssertEqual(text(activity, holds(true)), held + nothingNew)

        await call(first, on: activity, throwing: unconfirmed)
        let mayHave = ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage
        for holds in [holds(false), unread] {
            XCTAssertEqual(earlier(activity, holds), mayHave)
            XCTAssertEqual(text(activity, holds), mayHave + nothingNew)
        }
    }

    /// A row's Accept, or the wallet asked again, could not read the requests. A
    /// pull that read them to the end takes that text away, and no other one.
    func testShouldDropAReadErrorOfARowOnceTheRequestsWereRead() async {
        let notRead = ContactReadError(problem: "Your contact requests could not be read", rest: "Try again. x")
        let refused = PlatformWalletError.walletOperation("No funds", payment: Self.notSent)
        for isRetry in [false, true] {
            for (error, isOfRead) in [(notRead, true), (refused, false)] as [(Error, Bool)] {
                let activity = ContactRequestActivity()
                if isRetry { await attempt(reply, on: activity, throwing: unconfirmed, isHeld: true) }
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: isOfRead ? nil : .keyExchange)
                let start = activity.moment
                XCTAssertTrue(activity.begin(pair, .preparing))
                activity.keep(
                    .ofAccept(outcome: outcome, error: error, wasCalled: !isOfRead, isRetry: isRetry),
                    of: pair, at: .requests)
                activity.end(pair)
                func shown() -> String? {
                    let state = row(activity, holds(isRetry))
                    return isRetry ? state.retryAnswer : state.message
                }
                XCTAssertEqual(shown()?.contains("othing new was sent"), isRetry, "\(error)")
                activity.endRefusals(of: other.contactId)
                XCTAssertNotNil(shown(), "another identity's requests were read")
                activity.endRefusals(of: pair.identityId, readAt: start)
                XCTAssertNotNil(shown(), "a read that started before it")
                activity.endRefusals(of: pair.identityId)
                XCTAssertEqual(shown() == nil, isOfRead, "\(error)")
            }
        }
    }
}
