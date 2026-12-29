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

    /// While the wallet restores its private payments it answers that an earlier one is
    /// not settled, so the button is off, and the page says what it waits for.
    func testShouldOfferNoRotationWhilePrivatePaymentsAreBeingRestored() {
        let activity = ContactRequestActivity()
        var restoring = holds()
        restoring.recordReadiness(PrivateContactReadiness(
            privatePaymentsRestored: false, privateStoreRead: true, unresolvedPrivatePayment: false,
            privatePaymentsRestoreFailed: false))
        let state = KeyExchangeRotationState(
            of: pair, activity: activity, holds: restoring, latest: .answer(.earlierUnsettled, of: pair, activity))
        XCTAssertFalse(state.offersRotation)
        XCTAssertEqual(state.text, ContactRequestSubmissionOutcome.settingUpPrivatePaymentsMessage)
        XCTAssertFalse(state.offersSync, "no sync ends it")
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

    /// A network without key exchanges, before protocol version 16: whatever went
    /// between the two went an older way. The page has no section for a private
    /// address, and nothing on it waits for requests that cannot be there.
    func testShouldSayNothingOfAPrivateAddressWhereThereAreNoKeyExchanges() {
        let activity = ContactRequestActivity()
        for sent in [LatestContactRequest.olderType, .none] {
            for received in [LatestContactRequest.olderType, .none] {
                var read = LatestRequestsRead()
                read.record(
                    .init(sent: sent, received: received, rotation: .nothingToFollow),
                    of: pair, askedAt: activity.moment)
                for hasSentRequest in [true, false] {
                    XCTAssertFalse(read.showsRotationSection(of: pair, hasSentRequest: hasSentRequest))
                }
                XCTAssertNil(page(read, activity).text)
                XCTAssertFalse(page(read, activity).offersSync)
                XCTAssertFalse(page(read, activity).offersRotation)
            }
        }
    }

    /// The page asks the wallet, as `LatestRequestsReader` does.
    private func ask(
        _ activity: ContactRequestActivity, _ rotation: KeyExchangeRotationReadiness
    ) -> LatestRequestsRead {
        let read = LatestRequestsRead.answer(rotation, of: pair, activity)
        if let answer = read.last(of: pair) { activity.acceptAnswer(answer, of: pair, askedAt: activity.moment) }
        return read
    }

    /// How a rotation can end that may be paid for, or was refused for one that may
    /// be, with its text.
    private var unsettledEnds: [(Error, String)] {
        struct Unread: Error {}
        return [
            (PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent),
             ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage),
            (Unread(), ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage),
            (PlatformWalletError.privateContactRequestPending("x", payment: .maybeSent),
             ContactRequestSubmissionOutcome.paidNotReadBackMessage),
            (PlatformWalletError.privateContactRequestPending("x", payment: sentNothing),
             ContactRequestSubmissionOutcome.earlierRequestSettlingMessage),
        ]
    }

    /// A rotation that ended with `error`, with what the wallet held right after it.
    private func ended(_ error: Error, holding now: PrivateRepliesPendingSnapshot) -> ContactRequestActivity {
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .preparing))
        activity.keepRefusal(.of(error, sentOn: .keyExchange), error: error, of: pair, holds: now, isRotation: true)
        activity.end(pair)
        return activity
    }

    /// The answer to a tap that can pay is seen first: it stands with the button off,
    /// also where the wallet says at once that another one can follow, and after the
    /// page was left. The user has the wallet asked again. Then its answer counts.
    func testShouldSayHowARotationEndedUntilTheWalletWasAskedAgain() {
        var unread = PrivateRepliesPendingSnapshot()
        unread.record(nil, for: [pair.contactId])
        for (error, text) in unsettledEnds {
            for now in [holds(false), holds(true), unread] {
                let activity = ended(error, holding: now)
                activity.forgetEndings(of: pair.identityId, contactId: pair.contactId, at: .contactPage)
                for readiness in [KeyExchangeRotationReadiness.possible, .earlierUnsettled, .notReadYet] {
                    let state = page(ask(activity, readiness), activity)
                    XCTAssertFalse(state.offersRotation, "\(error)")
                    XCTAssertEqual(state.text, text)
                    XCTAssertTrue(state.offersSync)
                }

                activity.endRefusals(of: pair.identityId, readAt: activity.moment)
                XCTAssertFalse(page(ask(activity, .earlierUnsettled), activity).offersRotation)
                let free = page(ask(activity, .possible), activity)
                XCTAssertTrue(free.offersRotation, "\(error)")
                XCTAssertNil(free.text, "no text about a request in flight beside a button that sends")
            }
        }
    }

    /// A sync that read everything and did not find the rotation settles nothing: only
    /// the wallet, asked since, says that it is on its way no more.
    func testShouldKeepWhatARotationWasToldAfterACompleteSync() {
        for (error, text) in unsettledEnds {
            for isHeld in [false, true] {
                let activity = ended(error, holding: holds(isHeld))
                activity.endRefusals(of: pair.identityId, readAt: activity.moment)
                XCTAssertNotNil(activity.lastCheck(of: pair), "the page asks again")
                for readiness in [KeyExchangeRotationReadiness.earlierUnsettled, .notReadYet] {
                    let state = page(ask(activity, readiness), activity)
                    XCTAssertEqual(state.text, text, "\(error)")
                    XCTAssertFalse(state.offersRotation)
                    XCTAssertTrue(state.offersSync)
                }
                XCTAssertEqual(
                    activity.notice(of: pair, holds: holds(), sentThroughKeyExchange: true),
                    isHeld ? nil : .inFlight(text), "Add Contact")

                let free = page(ask(activity, .possible), activity)
                XCTAssertNil(free.text)
                XCTAssertTrue(free.offersRotation, "\(error)")
                XCTAssertNil(activity.notice(of: pair, holds: holds(), sentThroughKeyExchange: true))
            }
        }
    }

    /// A sync that failed is no answer, whatever the wallet says after it: it also says
    /// that another one can follow where only the app could not read how this one ended.
    /// So the text stands, before why the sync failed, and the button that pays is off,
    /// on the page and in Add Contact.
    func testShouldKeepWhatARotationWasToldAfterASyncThatFailed() {
        for (error, text) in unsettledEnds {
            for isHeld in [false, true] {
                let activity = ended(error, holding: holds(isHeld))
                activity.keep(
                    .init(text: "no node answered", asksForSync: true), of: pair, at: .contactPage,
                    readAt: activity.moment)
                activity.noteCheck(of: pair, readAt: activity.moment)
                var unread = LatestRequestsRead()
                unread.record(nil, of: pair, askedAt: activity.moment)
                let answers = [KeyExchangeRotationReadiness.possible, .earlierUnsettled, .notReadYet]
                for read in answers.map({ ask(activity, $0) }) + [unread] {
                    let state = page(read, activity)
                    XCTAssertEqual(state.text, "\(text)\nno node answered", "\(error)")
                    XCTAssertEqual(state.mark, .unsettled)
                    XCTAssertFalse(state.offersRotation, "\(error)")
                    XCTAssertTrue(state.offersSync)
                }
                XCTAssertEqual(
                    activity.notice(of: pair, holds: holds(), sentThroughKeyExchange: true),
                    isHeld ? nil : .inFlight(text), "Add Contact")

                activity.endRefusals(of: pair.identityId, readAt: activity.moment)
                XCTAssertTrue(page(ask(activity, .possible), activity).offersRotation, "a sync that read them")
            }
        }
    }

    /// Once the wallet has settled it, a later answer does not bring its text back.
    func testShouldNotSayAgainWhatTheWalletHasSettled() {
        for (error, _) in unsettledEnds {
            let activity = ended(error, holding: holds())
            activity.endRefusals(of: pair.identityId, readAt: activity.moment)
            var read = ask(activity, .possible)
            read.record(nil, of: pair, askedAt: activity.moment)
            XCTAssertEqual(
                page(read, activity).text,
                "Could not read whether a private request to this contact is pending. Sync private requests to check "
                    + "again.")
            XCTAssertFalse(page(read, activity).offersRotation)
            XCTAssertEqual(
                page(ask(activity, .referencesUsedUp), activity).text,
                "This identity has used up its private requests to this contact, so no more can be sent. The "
                    + "contact stays as it is.")
            XCTAssertEqual(
                page(ask(activity, .earlierUnsettled), activity).text, KeyExchangeRotationState.earlierUnsettledMessage)
        }
    }

    /// What was under way when the rotation ended says nothing about it: neither an
    /// answer of the wallet nor a read of the requests.
    func testShouldNotRetireARotationByWhatRanWhenItEnded() throws {
        let activity = ContactRequestActivity()
        let error = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        XCTAssertTrue(activity.begin(pair, .preparing))
        let during = activity.moment
        activity.keepRefusal(
            .mayHaveGoneThrough, error: error, of: pair, holds: holds(), isRotation: true)
        activity.end(pair)
        activity.endRefusals(of: pair.identityId, readAt: during)
        XCTAssertFalse(page(ask(activity, .possible), activity).offersRotation, "a read that ran already")

        let before = activity.moment
        activity.endRefusals(of: pair.identityId, readAt: before)
        let possible = LatestContactRequests(sent: .throughKeyExchange, received: .none, rotation: .possible)
        for moment in [during, before] {
            activity.acceptAnswer(possible, of: pair, askedAt: moment)
            XCTAssertNotNil(activity.unsettledRotationText(of: pair), "asked before the user had it read")
        }
        activity.acceptAnswer(possible, of: other, askedAt: activity.moment)
        XCTAssertNotNil(activity.unsettledRotationText(of: pair), "another contact's")
        activity.acceptAnswer(possible, of: pair, askedAt: activity.moment)
        XCTAssertNil(activity.unsettledRotationText(of: pair))
    }

    /// What the page was answered before the requests were read again is over with that
    /// read: neither a question that another one replaced nor a complete read turns the
    /// button on by it. Only an answer that was asked for since does.
    func testShouldNotOfferARotationOnAnAnswerFromBeforeTheRequestsWereRead() {
        let possible = LatestContactRequests(sent: .throughKeyExchange, received: .none, rotation: .possible)
        for (error, _) in unsettledEnds {
            for isComplete in [false, true] {
                let activity = ended(error, holding: holds())
                let shown = ask(activity, .possible)
                if isComplete {
                    activity.endRefusals(of: pair.identityId, readAt: activity.moment)
                } else {
                    activity.noteCheck(of: pair, readAt: activity.moment)
                }
                // Of a question that a newer one replaced: the page does not show it
                activity.acceptAnswer(possible, of: pair, askedAt: activity.moment)
                XCTAssertEqual(activity.unsettledRotationText(of: pair) == nil, isComplete)
                XCTAssertNotNil(activity.lastCheck(of: pair), "the page asks again")
                XCTAssertFalse(page(shown, activity).offersRotation, "\(error)")
                XCTAssertEqual(page(ask(activity, .possible), activity).offersRotation, isComplete)
            }
        }
    }

    /// **Read now** beside Pay privately, or a refresh of a list, reads the requests of
    /// every contact. A page that was told "not read" before does not go on saying so: it
    /// asks the wallet again, whether the read went to the end or not.
    func testShouldAskTheWalletAgainOnceTheRequestsOfTheIdentityWereRead() {
        let ofAnotherIdentity = ContactRequestPair(identityId: Data(repeating: 9, count: 32), contactId: pair.contactId)
        for isComplete in [true, false] {
            let activity = ContactRequestActivity()
            let notRead = LatestRequestsRead.answer(.notReadYet, of: pair, activity)
            let notReadElsewhere = LatestRequestsRead.answer(.notReadYet, of: ofAnotherIdentity, activity)
            XCTAssertEqual(page(notRead, activity).text, KeyExchangeRotationState.notReadYetMessage)
            let before = activity.lastCheck(of: pair)

            activity.noteRead(of: pair.identityId, readAt: activity.moment, isComplete: isComplete)
            XCTAssertNotEqual(activity.lastCheck(of: pair), before, "the page asks again")
            XCTAssertNil(page(notRead, activity).text, "said before the read")
            XCTAssertTrue(page(.answer(.possible, of: pair, activity), activity).offersRotation)
            XCTAssertEqual(
                page(.answer(.notReadYet, of: pair, activity), activity).text,
                KeyExchangeRotationState.notReadYetMessage, "the wallet's own word since")
            XCTAssertNil(activity.lastCheck(of: ofAnotherIdentity))
            XCTAssertNotNil(notReadElsewhere.current(of: ofAnotherIdentity, activity))
        }
    }

    /// A read that ran already when an attempt ended says nothing of that attempt.
    func testShouldNotCountAReadThatStartedBeforeTheLastAttempt() {
        let activity = ContactRequestActivity()
        let start = activity.moment
        XCTAssertTrue(activity.begin(pair, .preparing))
        activity.end(pair)
        let asked = LatestRequestsRead.answer(.possible, of: pair, activity)
        activity.noteRead(of: pair.identityId, readAt: start, isComplete: true)
        XCTAssertNil(activity.lastCheck(of: pair))
        XCTAssertNotNil(asked.current(of: pair, activity))
        XCTAssertNotNil(activity.lastCheck(of: other), "no attempt for this one")
    }

    /// Two refreshes can overlap, and the one that started first can end last.
    func testShouldNotLetAnOlderReadUndoANewerOne() {
        let activity = ContactRequestActivity()
        let older = activity.moment
        XCTAssertTrue(activity.begin(pair, .preparing))
        activity.end(pair)
        let asked = LatestRequestsRead.answer(.notReadYet, of: pair, activity)
        activity.noteRead(of: pair.identityId, readAt: activity.moment, isComplete: true)
        XCTAssertNil(asked.current(of: pair, activity))
        activity.noteRead(of: pair.identityId, readAt: older, isComplete: true)
        XCTAssertNil(asked.current(of: pair, activity), "said before the newer read")
        XCTAssertNotNil(LatestRequestsRead.answer(.possible, of: pair, activity).current(of: pair, activity))
    }

    /// The scan of a contact's code is an attempt of its own, and asks the wallet before
    /// it looks for an earlier request. A rotation that is settled does not stop it: the
    /// requests were read to the end since. Without that it does.
    func testShouldNotStopACodeByARotationThatIsSettled() {
        for (error, text) in unsettledEnds {
            for isSettled in [false, true] {
                let activity = ended(error, holding: holds())
                if isSettled { activity.endRefusals(of: pair.identityId, readAt: activity.moment) }
                XCTAssertTrue(activity.begin(pair, .preparing))
                _ = ask(activity, .possible)
                XCTAssertEqual(
                    activity.refusalOfFirstRequest(
                        to: pair, on: .keyExchange, holds: holds(), sentThroughKeyExchange: true),
                    isSettled ? nil : text, "\(error)")
                activity.end(pair)
            }
        }
    }

    /// It ends the text on every screen, and only what was told of a rotation: a first
    /// request that may be paid for is still asked about again.
    func testShouldRetireNothingButTheRotation() async {
        let error = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        let first = ContactRequestActivity.Submission(
            kind: .request, way: .privately, contactName: "alice")
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(first)))
        try? await activity.tracking(pair) { () -> Void in throw error }
        activity.keepRefusal(.mayHaveGoneThrough, error: error, of: pair, holds: holds())
        activity.end(pair)
        activity.endRefusals(of: pair.identityId, readAt: activity.moment)
        _ = ask(activity, .possible)
        XCTAssertEqual(activity.heldSubmission(of: pair), first)
        XCTAssertEqual(
            activity.notice(of: pair, holds: holds(), sentThroughKeyExchange: false),
            .inFlight(ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage))

        let rotated = ended(error, holding: holds())
        XCTAssertNotNil(rotated.notice(of: pair, holds: holds(), sentThroughKeyExchange: true), "Add Contact")
        rotated.endRefusals(of: pair.identityId, readAt: rotated.moment)
        _ = ask(rotated, .possible)
        XCTAssertNil(rotated.notice(of: pair, holds: holds(), sentThroughKeyExchange: true))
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
