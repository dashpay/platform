import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

extension LatestRequestsRead {
    /// The wallet's answer about `pair`, asked at this moment.
    @MainActor
    static func answer(
        _ rotation: KeyExchangeRotationReadiness, sent: LatestContactRequest = .throughKeyExchange,
        of pair: ContactRequestPair, _ activity: ContactRequestActivity
    ) -> LatestRequestsRead {
        var read = LatestRequestsRead()
        read.record(.init(sent: sent, received: .none, rotation: rotation), of: pair, askedAt: activity.moment)
        return read
    }
}

/// The wallet says which request of two identities is the latest one, and whether
/// a rotation can follow it (TEST_PLAN DP-63). The app has no rule of its own.
@MainActor
final class LatestRequestsReadTests: XCTestCase {
    private let pair = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 2, count: 32))
    private let other = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 3, count: 32))
    private let sentNothing = PlatformPaymentClass(delivery: .notSent, isRetryable: false)

    private func holds(_ isHeld: Bool = false) -> PrivateRepliesPendingSnapshot {
        let contacts: Set<Data> = isHeld ? [pair.contactId] : []
        var holds = PrivateRepliesPendingSnapshot()
        holds.record(
            ContactRequestHolds(privatelyHeld: contacts, keyExchangeHeld: contacts), for: [pair.contactId])
        return holds
    }

    private func page(
        _ latest: LatestRequestsRead, isHeld: Bool = false, _ activity: ContactRequestActivity
    ) -> KeyExchangeRotationState {
        KeyExchangeRotationState(of: pair, activity: activity, holds: holds(isHeld), latest: latest)
    }

    /// Only "possible" offers one. A button that is off never stands without a word.
    func testShouldOfferARotationOnlyWhereTheWalletSaysThatOneCanFollow() {
        let activity = ContactRequestActivity()
        for (readiness, text, mark, offersSync) in [
            (.possible, nil, nil, false),
            (.earlierUnsettled, "An earlier request to this contact is not settled yet. Sync private requests to check.",
             .unsettled, true),
            (.referencesUsedUp, "This identity has used up its private requests to this contact, so no more can be sent. "
                + "The contact stays as it is.", nil, false),
            (.notReadYet, "The wallet has not read all requests to this contact yet. Sync private requests first.",
             nil, true),
        ] as [(KeyExchangeRotationReadiness, String?, FailureMark?, Bool)] {
            let state = page(.answer(readiness, of: pair, activity), activity)
            XCTAssertEqual(state.offersRotation, readiness == .possible, "\(readiness)")
            XCTAssertEqual(state.text, text)
            XCTAssertEqual(state.mark, mark, "\(readiness)")
            XCTAssertEqual(state.offersSync, offersSync, "\(readiness)")
        }
        XCTAssertFalse(page(.answer(.nothingToFollow, sent: .none, of: pair, activity), activity).offersRotation)
        XCTAssertFalse(page(LatestRequestsRead(), activity).offersRotation, "not asked yet")
    }

    /// The wallet holds the contact for a payment that never landed until the next
    /// send, and says that it is in the way of none.
    func testShouldOfferARotationBesideTheHoldOfAPaymentThatNeverLanded() {
        let activity = ContactRequestActivity()
        let free = page(.answer(.possible, of: pair, activity), isHeld: true, activity)
        XCTAssertTrue(free.offersRotation)
        XCTAssertNil(free.text)
        let held = page(.answer(.earlierUnsettled, of: pair, activity), isHeld: true, activity)
        XCTAssertFalse(held.offersRotation)
        XCTAssertEqual(held.text, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
    }

    /// An answer from before an attempt says nothing about what the attempt left.
    func testShouldOfferNoRotationOnAnAnswerFromBeforeTheLastAttempt() {
        let activity = ContactRequestActivity()
        let before = LatestRequestsRead.answer(.possible, of: pair, activity)
        XCTAssertTrue(activity.begin(other, .preparing))
        activity.end(other)
        XCTAssertTrue(page(before, activity).offersRotation, "another contact's")
        XCTAssertTrue(activity.begin(pair, .preparing))
        let during = LatestRequestsRead.answer(.possible, of: pair, activity)
        activity.end(pair)
        for read in [before, during] {
            XCTAssertFalse(page(read, activity).offersRotation)
            XCTAssertNil(read.current(of: pair, activity))
            XCTAssertEqual(read.last(of: pair)?.isSentThroughKeyExchange, true, "the page keeps the section")
        }
        XCTAssertTrue(page(.answer(.possible, of: pair, activity), activity).offersRotation)
    }

    /// A read that failed is no answer: the button goes off and the page says why.
    func testShouldOfferNoRotationWhereTheWalletCouldNotSay() {
        let activity = ContactRequestActivity()
        var read = LatestRequestsRead.answer(.possible, of: pair, activity)
        read.record(nil, of: pair, askedAt: activity.moment)
        let state = page(read, activity)
        XCTAssertFalse(state.offersRotation)
        XCTAssertEqual(state.text, PrivateRepliesPendingSnapshot.unavailableMessage)
        XCTAssertTrue(state.offersSync)
        XCTAssertEqual(read.last(of: pair)?.isSentThroughKeyExchange, true)

        // Nothing of one contact is said of another
        read.record(nil, of: other, askedAt: activity.moment)
        XCTAssertNil(read.last(of: other))
        XCTAssertNil(read.last(of: pair))
        XCTAssertTrue(read.hasFailed(for: other))
        XCTAssertFalse(read.hasFailed(for: pair))
    }

    /// The first read failed: the page cannot know that ours went through a key
    /// exchange, and says that it could not be read instead of nothing.
    func testShouldShowTheSectionWhereTheFirstReadFailed() {
        let activity = ContactRequestActivity()
        var read = LatestRequestsRead()
        XCTAssertFalse(read.showsRotationSection(of: pair, hasSentRequest: true), "not asked yet")
        read.record(nil, of: pair, askedAt: activity.moment)
        XCTAssertTrue(read.showsRotationSection(of: pair, hasSentRequest: true))
        XCTAssertFalse(read.showsRotationSection(of: pair, hasSentRequest: false), "nothing of ours to follow")
        XCTAssertEqual(page(read, activity).text, PrivateRepliesPendingSnapshot.unavailableMessage)
        XCTAssertFalse(page(read, activity).offersRotation)

        for (sent, isShown) in [(LatestContactRequest.throughKeyExchange, true), (.olderType, false)] {
            var read = LatestRequestsRead.answer(.possible, sent: sent, of: pair, activity)
            XCTAssertEqual(read.showsRotationSection(of: pair, hasSentRequest: true), isShown)
            read.record(nil, of: pair, askedAt: activity.moment)
            XCTAssertEqual(read.showsRotationSection(of: pair, hasSentRequest: true), isShown, "what it said before")
        }
    }

    /// One that may be paid for, or was refused for an earlier one, says so with the
    /// button off while the wallet does not say that another can follow, also after
    /// its page was left. Once it does, that text goes and the button is on.
    func testShouldFollowTheWalletsAnswerAfterARotationThatWasNotSettled() {
        struct Unread: Error {}
        for (error, text) in [
            (PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent),
             ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage),
            (Unread(), ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage),
            (PlatformWalletError.privateContactRequestPending("x", payment: sentNothing),
             ContactRequestSubmissionOutcome.earlierRequestSettlingMessage),
        ] as [(Error, String)] {
            for unread in [false, true] {
                let activity = ContactRequestActivity()
                var now = holds()
                if unread { now.record(nil, for: [pair.contactId]) }
                XCTAssertTrue(activity.begin(pair, .preparing))
                activity.keepRefusal(
                    .of(error, sentOn: .keyExchange), error: error, of: pair, holds: now, isRotation: true)
                activity.end(pair)
                activity.forgetEndings(of: pair.identityId, contactId: pair.contactId, at: .contactPage)

                for readiness in [KeyExchangeRotationReadiness.earlierUnsettled, .notReadYet] {
                    let state = page(.answer(readiness, of: pair, activity), activity)
                    XCTAssertFalse(state.offersRotation, "\(error)")
                    XCTAssertEqual(state.text, text)
                    XCTAssertTrue(state.offersSync)
                }
                let free = page(.answer(.possible, of: pair, activity), activity)
                XCTAssertTrue(free.offersRotation, "\(error)")
                XCTAssertNil(free.text, "no text about a request in flight beside a button that sends")
            }
        }
    }

    /// While a rotation of this session runs the button is off and the page says that
    /// it runs, whatever the wallet answers meanwhile.
    func testShouldSayThatARotationRunsWhateverTheWalletAnswers() {
        let activity = ContactRequestActivity()
        let rotation = ContactRequestActivity.Submission(
            kind: .request, way: .privately, contactName: "alice")
        XCTAssertTrue(activity.begin(pair, .sending(rotation)))
        for readiness in [KeyExchangeRotationReadiness.possible, .earlierUnsettled, .notReadYet] {
            for isHeld in [false, true] {
                let state = page(.answer(readiness, of: pair, activity), isHeld: isHeld, activity)
                XCTAssertFalse(state.offersRotation, "\(readiness)")
                XCTAssertEqual(state.kind, .running)
                XCTAssertEqual(state.text, rotation.runningText(canLeave: true))
                XCTAssertFalse(state.offersSync)
            }
        }
        let during = LatestRequestsRead.answer(.possible, of: pair, activity)
        activity.end(pair)
        XCTAssertFalse(page(during, activity).offersRotation, "the wallet is asked again once it ended")
        XCTAssertTrue(page(.answer(.possible, of: pair, activity), activity).offersRotation)
    }

    /// What may be paid for stands above a sync that failed, and neither hides the
    /// other.
    func testShouldSayWhatMayBePaidForBeforeASyncThatFailed() {
        let unconfirmed = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        let failed = ContactRequestActivity.Ending(text: "could not be read", asksForSync: true)
        for (readiness, isHeld, isTold, line) in [
            (.earlierUnsettled, true, false, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage),
            (.earlierUnsettled, false, false, KeyExchangeRotationState.earlierUnsettledMessage),
            (.notReadYet, false, true, ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage),
        ] as [(KeyExchangeRotationReadiness, Bool, Bool, String)] {
            let activity = ContactRequestActivity()
            if isTold {
                activity.keepRefusal(
                    .mayHaveGoneThrough, error: unconfirmed, of: pair, holds: holds(), isRotation: true)
            }
            activity.keep(failed, of: pair, at: .contactPage)
            let state = page(.answer(readiness, of: pair, activity), isHeld: isHeld, activity)
            XCTAssertEqual(state.text, "\(line)\ncould not be read")
            XCTAssertEqual(state.mark, .unsettled)
            XCTAssertTrue(state.offersSync)
            XCTAssertFalse(state.offersRotation)
        }
        // Nothing may be paid for: the button stays, with the sync beside it
        let activity = ContactRequestActivity()
        activity.keep(failed, of: pair, at: .contactPage)
        let state = page(.answer(.possible, of: pair, activity), activity)
        XCTAssertEqual(state.text, "could not be read")
        XCTAssertEqual(state.mark, .failed)
        XCTAssertTrue(state.offersSync)
        XCTAssertTrue(state.offersRotation)
    }

    /// The wallet refused a tap because none is left: red with its text, and the
    /// button stays off when the page is opened again.
    func testShouldSayOnceThatEveryRequestIsUsedUp() {
        let activity = ContactRequestActivity()
        let error = PlatformWalletError.keyExchangeRequestsUsedUp("x", payment: sentNothing)
        let told = ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange).text(for: error)
        activity.keep(.init(text: told), of: pair, at: .contactPage)
        let latest = LatestRequestsRead.answer(.referencesUsedUp, of: pair, activity)
        XCTAssertEqual(page(latest, activity).text, told)
        XCTAssertEqual(page(latest, activity).mark, .failed)
        activity.forgetEndings(of: pair.identityId, contactId: pair.contactId, at: .contactPage)
        XCTAssertEqual(page(latest, activity).text?.contains("used up"), true)
        XCTAssertNil(page(latest, activity).mark, "no tap was refused")
    }

    /// After "Sent." another one can wait for a read, and the page says so too.
    func testShouldSayWhyNoOtherRotationFollowsTheOneThatWasSent() {
        let activity = ContactRequestActivity()
        activity.keep(.rotationSent, of: pair, at: .contactPage)
        let state = page(.answer(.notReadYet, of: pair, activity), activity)
        XCTAssertEqual(state.kind, .sent)
        XCTAssertNil(state.mark)
        XCTAssertEqual(
            state.text,
            ContactRequestActivity.Ending.rotationSent.text + "\n" + KeyExchangeRotationState.notReadYetMessage)
        XCTAssertTrue(state.offersSync)

        // It was the last one there is
        let last = page(.answer(.referencesUsedUp, of: pair, activity), activity)
        XCTAssertEqual(last.kind, .sent)
        XCTAssertEqual(
            last.text,
            ContactRequestActivity.Ending.rotationSent.text + "\nThis identity has used up its private requests to "
                + "this contact, so no more can be sent. The contact stays as it is.")
        XCTAssertFalse(last.offersRotation)

        // The read after it failed: what was paid for is still said first
        var unread = LatestRequestsRead.answer(.possible, of: pair, activity)
        unread.record(nil, of: pair, askedAt: activity.moment)
        XCTAssertEqual(page(unread, activity).kind, .sent)
        XCTAssertEqual(
            page(unread, activity).text,
            ContactRequestActivity.Ending.rotationSent.text + "\n" + PrivateRepliesPendingSnapshot.unavailableMessage)
        XCTAssertFalse(page(unread, activity).offersRotation)
    }
}
