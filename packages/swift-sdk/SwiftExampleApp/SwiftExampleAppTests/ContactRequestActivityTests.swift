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
    private let reply = ContactRequestActivity.Submission(kind: .reply, contactName: "alice")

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

        let request = ContactRequestActivity.Submission(kind: .request, contactName: "bob")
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
}
