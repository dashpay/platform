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
        for failure in [nil, "could not be read"] {
            let before = activity.moment
            XCTAssertTrue(activity.begin(pair, .sending(first)))
            let during = activity.moment
            activity.keep(.rotationAlreadySent, of: pair, at: .contactPage)
            activity.end(pair)
            for start in [before, during] {
                activity.keepSync(failure, of: pair, at: .contactPage, startedAt: start)
                XCTAssertEqual(activity.ending(of: pair, at: .contactPage), .rotationAlreadySent)
            }

            let after = activity.moment
            XCTAssertTrue(activity.begin(other, .sending(first)), "another contact's")
            activity.end(other)
            activity.keepSync(failure, of: pair, at: .contactPage, startedAt: after)
            XCTAssertEqual(activity.ending(of: pair, at: .contactPage)?.text, failure)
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

    // MARK: - A read that failed

    /// A row's Accept could not read the requests. A pull that read them to the end takes
    /// that text away, and no other one.
    func testShouldDropAReadErrorOnceTheRequestsWereRead() {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let notRead = ContactReadError(problem: "Your contact requests could not be read", rest: "Try again. x")
        let refused = PlatformWalletError.walletOperation("No funds", payment: notSent)
        for (error, isOfRead) in [(notRead, true), (refused, false)] as [(Error, Bool)] {
            let route: ContactRequestRoute? = isOfRead ? nil : .keyExchange
            let activity = ContactRequestActivity()
            let start = activity.moment
            XCTAssertTrue(activity.begin(pair, .preparing))
            activity.keep(
                .of(.of(error, sentOn: route), error: error, reply, on: route), of: pair, at: .requests)
            activity.end(pair)
            func isSaid() -> Bool { activity.ending(of: pair, at: .requests) != nil }
            activity.endReadFailures(of: other.contactId)
            XCTAssertTrue(isSaid(), "another identity's requests were read")
            activity.endReadFailures(of: pair.identityId, readAt: start)
            XCTAssertTrue(isSaid(), "a read that started before it")
            activity.endReadFailures(of: pair.identityId)
            XCTAssertEqual(isSaid(), !isOfRead, "\(error)")
        }
    }

    /// Why a sync failed goes with one that did not. What may be paid for stays: that is the
    /// wallet's to end.
    func testShouldDropWhyASyncFailedOnceTheRequestsWereRead() {
        let error = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        let activity = ContactRequestActivity()
        let ending = ContactRequestActivity.Ending.of(.mayHaveGoneThrough, error: error, first, on: .keyExchange)
        activity.keep(ending, of: pair, at: .contactPage)
        activity.keepSync("no node answered", of: pair, at: .contactPage, startedAt: activity.moment)
        XCTAssertEqual(activity.ending(of: pair, at: .contactPage)?.syncFailure, "no node answered")
        activity.endReadFailures(of: pair.identityId)
        XCTAssertEqual(activity.ending(of: pair, at: .contactPage), ending)
    }

    /// Every screen asks the wallet again after each sync that ended.
    func testShouldCountEverySyncThatEnded() {
        let activity = ContactRequestActivity()
        let before = activity.syncs
        activity.noteSync()
        activity.noteSync()
        XCTAssertEqual(activity.syncs, before + 2)
    }
}
