import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// From the wallet's answer about a contact to what every screen offers and says
/// (TEST_PLAN DP-24, DP-25, DP-27, DP-29, DP-63, DP-65). The app has no rule of its own
/// but that nothing is offered while a call of this session runs.
@MainActor
final class ContactStandingTests: XCTestCase {
    private typealias Outcome = ContactRequestSubmissionOutcome
    private typealias Submission = ContactRequestActivity.Submission

    private let pair = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 2, count: 32))
    private let other = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 3, count: 32))
    private let first = Submission(kind: .request, way: .privately, contactName: "alice")
    private let reply = Submission(kind: .reply, way: .privately, contactName: "alice")
    private let rotation = Submission(kind: .request, way: .privately, contactName: "alice", isAnother: true)
    private let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
    private let everyReadiness: [KeyExchangeRotationReadiness] = [
        .possible, .nothingToFollow, .earlierUnsettled, .referencesUsedUp, .notReadYet,
    ]

    private func latest(
        _ rotation: KeyExchangeRotationReadiness, sent: LatestContactRequest = .none
    ) -> LatestContactRequests {
        LatestContactRequests(sent: sent, received: .none, rotation: rotation)
    }

    private func readiness(restored: Bool, failed: Bool = false) -> PrivateContactReadiness {
        PrivateContactReadiness(
            privatePaymentsRestored: restored, privateStoreRead: true, unresolvedPrivatePayment: false,
            privatePaymentsRestoreFailed: failed)
    }

    /// The wallet, as a screen asks it.
    private final class Wallet {
        var answer: LatestContactRequests?
        var unsettled = UnsettledContactRequest.notNamed
        var payments = PrivatePaymentsStanding()
        var asked: [ContactRequestPair] = []
        var questions = 0
        /// What it says of a contact in place of `answer`.
        var special: [ContactRequestPair: LatestContactRequests] = [:]
        /// Runs while the wallet is asked.
        var meanwhile: @MainActor () async -> Void = {}

        @MainActor
        var calls: ContactRequestAnswers.Calls {
            .init(
                payments: { _ in self.payments },
                latest: { pairs in
                    self.asked += pairs
                    self.questions += 1
                    await self.meanwhile()
                    guard let answer = self.answer else { throw PlatformWalletError.walletOperation("store closed") }
                    return pairs.map { self.special[$0] ?? answer }
                },
                unsettled: { _ in self.unsettled })
        }
    }

    private func standing(
        _ answer: LatestContactRequests?, _ unsettled: UnsettledContactRequest = .notNamed, restoring: String? = nil
    ) -> ContactStanding {
        ContactStanding(answer, restoring: restoring) { unsettled }
    }

    private func page(_ activity: ContactRequestActivity, _ standing: ContactStanding) -> KeyExchangeRotationState {
        KeyExchangeRotationState(of: pair, activity: activity, standing: standing, isRead: true)
    }

    private func row(_ activity: ContactRequestActivity, _ standing: ContactStanding) -> IncomingRequestState {
        IncomingRequestState(of: pair, activity: activity, standing: standing)
    }

    private func form(_ activity: ContactRequestActivity, _ standing: ContactStanding) -> AddContactNotes {
        AddContactNotes(
            standing: standing, isRunning: activity.isRunning(pair),
            ending: activity.ending(of: pair, at: .addContact))
    }

    /// An attempt that threw `error`, told on every screen.
    private func end(
        _ submission: Submission, with error: Error, on route: ContactRequestRoute = .keyExchange,
        _ activity: ContactRequestActivity
    ) {
        XCTAssertTrue(activity.begin(pair, .sending(submission)))
        for place in [ContactRequestActivity.Place.addContact, .contactCode, .requests, .contactPage] {
            activity.keep(
                .of(.of(error, sentOn: route), error: error, submission, on: route), of: pair, at: place)
        }
        activity.end(pair)
    }

    // MARK: - The controls

    /// Each answer of the wallet, and what it lets the user do.
    func testShouldOfferOnlyWhatTheWalletsAnswerAllows() {
        for (rotation, submits, rotates) in [
            (.possible, true, true),
            (.nothingToFollow, true, false),
            (.referencesUsedUp, true, false),
            // A send and an accept read on before they decide
            (.notReadYet, true, false),
            (.earlierUnsettled, false, false),
        ] as [(KeyExchangeRotationReadiness, Bool, Bool)] {
            for sent in [LatestContactRequest.none, .olderType, .throughKeyExchange] {
                let standing = standing(latest(rotation, sent: sent))
                XCTAssertEqual(standing.offersSubmission, submits, "\(rotation)")
                XCTAssertEqual(standing.offersRotation, rotates, "\(rotation)")
            }
        }
        for standing in [ContactStanding.notAsked, .unknown, .restoring("x")] {
            XCTAssertFalse(standing.offersSubmission || standing.offersRotation, "\(standing)")
        }
    }

    /// While a call runs the wallet waits for that one: nothing is offered, on whatever
    /// screen, and only what runs is said.
    func testShouldOfferNothingWhileACallRunsWhateverTheWalletAnswers() {
        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(first)))
        for rotation in everyReadiness {
            let standing = standing(latest(rotation, sent: .throughKeyExchange))
            XCTAssertFalse(page(activity, standing).offersRotation)
            XCTAssertEqual(page(activity, standing).kind, .running)
            XCTAssertFalse(page(activity, standing).offersSync)
            XCTAssertFalse(row(activity, standing).offersAnswer)
            XCTAssertTrue(row(activity, standing).isBusy)
            XCTAssertNil(row(activity, standing).message)
            XCTAssertNil(row(activity, standing).sync)
            XCTAssertEqual(form(activity, standing).rows, [])
        }
    }

    /// An answer from before a call began or ended says nothing of what it left.
    func testShouldCountOnlyAnAnswerAskedForSinceTheLastCall() async {
        let activity = ContactRequestActivity()
        let answers = ContactRequestAnswers()
        let wallet = Wallet()
        wallet.answer = latest(.possible, sent: .throughKeyExchange)
        XCTAssertEqual(answers.standing(of: pair, activity), .notAsked)

        await answers.ask(about: [pair], activity, wallet.calls)
        XCTAssertTrue(answers.standing(of: pair, activity).offersRotation)
        XCTAssertTrue(activity.begin(other, .preparing))
        activity.end(other)
        XCTAssertTrue(answers.standing(of: pair, activity).offersRotation, "another contact's")

        XCTAssertTrue(activity.begin(pair, .preparing))
        XCTAssertEqual(answers.standing(of: pair, activity), .notAsked)
        await answers.ask(about: [pair], activity, wallet.calls)
        activity.end(pair)
        XCTAssertEqual(answers.standing(of: pair, activity), .notAsked, "asked while it ran")
        XCTAssertEqual(answers.lastKnown(of: pair)?.sent, .throughKeyExchange, "the page keeps its section")

        // It ended while the wallet was asked
        XCTAssertTrue(activity.begin(pair, .preparing))
        wallet.meanwhile = { [pair] in activity.end(pair) }
        await answers.ask(about: [pair], activity, wallet.calls)
        XCTAssertEqual(answers.standing(of: pair, activity), .notAsked)

        wallet.meanwhile = {}
        await answers.ask(about: [pair], activity, wallet.calls)
        XCTAssertTrue(answers.standing(of: pair, activity).offersRotation)
    }

    /// Syncs end every few seconds and the wallet can wait for its store: no answer is
    /// lost, and what came meanwhile is asked once more.
    func testShouldAskOnceMoreForWhatCameWhileTheWalletWasAsked() async {
        let activity = ContactRequestActivity()
        let answers = ContactRequestAnswers()
        let wallet = Wallet()
        wallet.answer = latest(.earlierUnsettled)
        wallet.meanwhile = { [pair] in
            guard wallet.asked.count == 1 else { return }
            for _ in 0..<3 { await answers.ask(about: [pair], activity, wallet.calls) }
            wallet.answer = self.latest(.nothingToFollow)
        }
        await answers.ask(about: [pair], activity, wallet.calls)
        XCTAssertEqual(wallet.asked, [pair, pair])
        XCTAssertTrue(answers.standing(of: pair, activity).offersSubmission)

        await answers.ask(about: [other], activity, wallet.calls)
        XCTAssertFalse(answers.isAsked(about: pair), "nothing of one contact is kept for another")
    }

    /// A list asks once. Each contact gets its own answer, and a question that failed is none for any.
    @MainActor
    func testShouldAskOnceForAllContactsOfAList() async {
        let activity = ContactRequestActivity()
        let answers = ContactRequestAnswers()
        let wallet = Wallet()
        wallet.answer = latest(.nothingToFollow)
        wallet.special = [pair: latest(.earlierUnsettled)]
        await answers.ask(about: [other, pair], activity, wallet.calls)
        XCTAssertEqual(wallet.questions, 1)
        XCTAssertEqual(wallet.asked, [other, pair])
        XCTAssertTrue(answers.standing(of: pair, activity).isUnsettled)
        XCTAssertTrue(answers.standing(of: other, activity).offersSubmission)

        wallet.special = [:]
        wallet.answer = nil
        await answers.ask(about: [other, pair], activity, wallet.calls)
        for contact in [pair, other] {
            XCTAssertEqual(answers.standing(of: contact, activity), .unknown)
        }
    }

    /// A question that failed is no answer: nothing is offered, and the text says so.
    func testShouldOfferNothingWhereTheWalletCouldNotSay() async {
        let activity = ContactRequestActivity()
        let answers = ContactRequestAnswers()
        let wallet = Wallet()
        XCTAssertFalse(answers.showsRotation(of: pair, hasSentRequest: true), "not asked yet")
        await answers.ask(about: [pair], activity, wallet.calls)
        let unknown = answers.standing(of: pair, activity)
        XCTAssertEqual(unknown, .unknown)
        XCTAssertEqual(unknown.wait, ContactRequestWait(text: ContactStanding.unknownMessage, control: .syncPrivate))
        XCTAssertTrue(answers.showsRotation(of: pair, hasSentRequest: true), "the section says it")
        XCTAssertFalse(answers.showsRotation(of: pair, hasSentRequest: false), "nothing of ours to follow")

        for (sent, isShown) in [(LatestContactRequest.throughKeyExchange, true), (.olderType, false), (.none, false)] {
            wallet.answer = latest(.nothingToFollow, sent: sent)
            await answers.ask(about: [pair], activity, wallet.calls)
            wallet.answer = nil
            await answers.ask(about: [pair], activity, wallet.calls)
            XCTAssertEqual(answers.standing(of: pair, activity), .unknown)
            XCTAssertEqual(answers.showsRotation(of: pair, hasSentRequest: true), isShown, "what it said before")
        }
    }

    // MARK: - The sentence beside them

    /// Every text that asks for a sync has the control for it. Which request the wallet
    /// waits for words the text, and decides nothing.
    func testShouldSayWhatTheContactWaitsForWithTheSyncThatSettlesIt() {
        for (unsettled, text, control) in [
            (.publicRequest, Outcome.publicRequestUnconfirmedMessage, .checkPublic),
            (.olderPrivate, Outcome.privateRequestPendingMessage, .syncPrivate),
            (.throughKeyExchange, Outcome.keyExchangeRequestPendingMessage, .syncPrivate),
            (.notNamed, ContactStanding.unsettledMessage, .syncPrivate),
        ] as [(UnsettledContactRequest, String, ContactRequestWait.Control)] {
            let standing = standing(latest(.earlierUnsettled, sent: .throughKeyExchange), unsettled)
            XCTAssertEqual(standing.wait, ContactRequestWait(text: text, control: control))
            XCTAssertFalse(standing.offersSubmission || standing.offersRotation)

            let activity = ContactRequestActivity()
            XCTAssertEqual(row(activity, standing).message, text)
            XCTAssertEqual(row(activity, standing).mark, .unsettled)
            XCTAssertEqual(row(activity, standing).sync, control)
            XCTAssertFalse(row(activity, standing).isBusy, "the sync stands in place of the buttons")
            XCTAssertEqual(page(activity, standing).text, text)
            XCTAssertTrue(page(activity, standing).offersSync)
            XCTAssertEqual(form(activity, standing).rows, [.wait])
        }
        for rotation in everyReadiness where rotation != .earlierUnsettled {
            XCTAssertNil(standing(latest(rotation), .throughKeyExchange).wait, "nothing is unsettled")
        }
    }

    func testShouldAskWhichRequestIsUnsettledOnlyToWordTheText() {
        let read = { (isPublic: Bool, isThroughKeyExchange: Bool, isPrivate: Bool) in
            unsettledContactRequest(
                publicUnconfirmed: { isPublic }, keyExchangePending: { isThroughKeyExchange },
                privatePairHeld: { isPrivate })
        }
        XCTAssertEqual(read(true, true, true), .publicRequest)
        XCTAssertEqual(read(false, true, true), .throughKeyExchange)
        XCTAssertEqual(read(false, false, true), .olderPrivate)
        XCTAssertEqual(read(false, false, false), .notNamed)
        func closed() throws -> Bool { throw PlatformWalletError.walletOperation("x") }
        XCTAssertEqual(
            unsettledContactRequest(
                publicUnconfirmed: { false }, keyExchangePending: closed, privatePairHeld: { true }), .notNamed)
    }

    /// Code 72 holds the wallet, not one contact, and no sync lifts it.
    func testShouldSayHowTheRestorationOfPrivatePaymentsGoes() async {
        let activity = ContactRequestActivity()
        let answers = ContactRequestAnswers()
        let wallet = Wallet()
        // The wallet says "unsettled" meanwhile, or cannot say without its shielded store
        for answer in [latest(.earlierUnsettled), nil] {
            wallet.answer = answer
            for (payments, text) in [
                (PrivatePaymentsStanding(readiness: readiness(restored: false)),
                 Outcome.settingUpPrivatePaymentsMessage),
                (PrivatePaymentsStanding(readiness: readiness(restored: false, failed: true), restoreFailure: "x"),
                 Outcome.restoreFailedMessage("x")),
                (PrivatePaymentsStanding(
                    readiness: readiness(restored: false), restoreFailure: "x", storeFailure: "disk full"),
                 Outcome.shieldedStoreFailedMessage("disk full")),
            ] {
                wallet.payments = payments
                await answers.ask(about: [pair], activity, wallet.calls)
                let standing = answers.standing(of: pair, activity)
                XCTAssertEqual(standing, .restoring(text))
                XCTAssertNil(standing.wait?.control)
                XCTAssertTrue(row(activity, standing).isBusy)
                XCTAssertFalse(page(activity, standing).offersSync)
            }
        }
        XCTAssertNil(
            PrivatePaymentsStanding(readiness: readiness(restored: true), storeFailure: "x").restoringText,
            "the wallet says that they are restored")
        XCTAssertNotNil(PrivatePaymentsStanding(storeFailure: "x").restoringText)
        // An answer from before the wallet had to restore them again says nothing of now
        for rotation in everyReadiness {
            XCTAssertEqual(standing(latest(rotation), restoring: "x"), .restoring("x"))
        }
        wallet.payments = PrivatePaymentsStanding(readiness: readiness(restored: true))
        wallet.answer = latest(.nothingToFollow)
        await answers.ask(about: [pair], activity, wallet.calls)
        XCTAssertTrue(answers.standing(of: pair, activity).offersSubmission)
    }

    /// After a start: said on the contact's page, whose button follows it. A send and an
    /// accept read the requests themselves.
    func testShouldSayThatNotEveryRequestIsRead() {
        let activity = ContactRequestActivity()
        let notRead = standing(latest(.notReadYet, sent: .throughKeyExchange))
        XCTAssertEqual(page(activity, notRead).text, ContactStanding.notReadYetMessage)
        XCTAssertNil(page(activity, notRead).mark)
        XCTAssertTrue(page(activity, notRead).offersSync)
        XCTAssertNil(row(activity, notRead).message)
        XCTAssertTrue(row(activity, notRead).offersAnswer)
        XCTAssertEqual(form(activity, notRead).rows, [])
    }

    func testShouldSayThatTheContactHasOurRequest() {
        let activity = ContactRequestActivity()
        for sent in [LatestContactRequest.olderType, .throughKeyExchange] {
            let notes = form(activity, standing(latest(.possible, sent: sent)))
            XCTAssertEqual(notes.answer?.text, "This contact already has a request from you.")
            XCTAssertNil(notes.answer?.mark)
        }
        XCTAssertNil(form(activity, standing(latest(.nothingToFollow))).answer)
        XCTAssertNil(form(activity, standing(latest(.earlierUnsettled, sent: .olderType))).answer)
    }

    // MARK: - How the last attempt ended

    private var unsettledErrors: [(error: Error, text: String, mayHaveBeenSent: Bool)] {
        struct Unread: Error {}
        return [
            (PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent),
             Outcome.mayHaveGoneThroughMessage, true),
            (Unread(), Outcome.mayHaveGoneThroughMessage, true),
            (PlatformWalletError.privateContactRequestPending("x", payment: .maybeSent),
             Outcome.paidNotReadBackMessage, true),
            (PlatformWalletError.privateContactRequestPending("x", payment: notSent),
             Outcome.earlierRequestSettlingMessage, false),
            (PlatformWalletError.keyExchangePending("x", payment: notSent),
             Outcome.earlierRequestSettlingMessage, false),
        ]
    }

    /// The text of an attempt that may be paid for stays text. It turns no control off,
    /// and none that sends stands beside it: the wallet's next answer takes it away.
    func testShouldKeepNoTextOfARequestOnItsWayBesideAControlThatSends() async {
        for submission in [first, reply, rotation] {
            for (error, text, _) in unsettledErrors {
                for sent in [LatestContactRequest.none, .olderType, .throughKeyExchange] {
                    for rotation in everyReadiness {
                        let activity = ContactRequestActivity()
                        end(submission, with: error, activity)
                        XCTAssertEqual(page(activity, .notAsked).text, text)
                        XCTAssertEqual(page(activity, .notAsked).mark, .unsettled)
                        XCTAssertFalse(page(activity, .notAsked).offersRotation)
                        XCTAssertFalse(row(activity, .notAsked).offersAnswer)

                        let answers = ContactRequestAnswers()
                        let wallet = Wallet()
                        wallet.answer = latest(rotation, sent: sent)
                        await answers.ask(about: [pair], activity, wallet.calls)
                        let standing = answers.standing(of: pair, activity)
                        let label = "\(error), \(rotation), \(sent)"
                        XCTAssertEqual(row(activity, standing).offersAnswer, standing.offersSubmission, label)
                        XCTAssertEqual(page(activity, standing).offersRotation, standing.offersRotation, label)
                        for said in [
                            row(activity, standing).message, page(activity, standing).text,
                            form(activity, standing).answer?.text,
                        ] {
                            XCTAssertFalse(said?.contains(text) == true, label)
                        }
                    }
                }
            }
        }
    }

    /// The tap is answered all the same: what became of it takes the place of the text.
    func testShouldSayWhatBecameOfAnAttemptOnceTheWalletSettledIt() {
        for (error, _, mayHaveBeenSent) in unsettledErrors {
            for (submission, sent, text) in [
                (first, .none, mayHaveBeenSent
                    ? "Your private request to alice did not arrive, and nothing is on its way any more. You can "
                        + "send it again."
                    : UnsettledAttempt.earlierSettledMessage),
                (first, .olderType, mayHaveBeenSent
                    ? "Your private request to alice did not arrive, and nothing is on its way any more. You can "
                        + "send it again."
                    : UnsettledAttempt.earlierSettledMessage),
                (first, .throughKeyExchange, mayHaveBeenSent ? first.sentText : Outcome.alreadySentMessage),
                (reply, .throughKeyExchange, mayHaveBeenSent ? reply.sentText : Outcome.alreadySentMessage),
                // That the contact has one says nothing of another
                (rotation, .throughKeyExchange, mayHaveBeenSent
                    ? UnsettledAttempt.rotationSettledMessage : UnsettledAttempt.earlierSettledMessage),
            ] as [(Submission, LatestContactRequest, String)] {
                let activity = ContactRequestActivity()
                end(submission, with: error, activity)
                activity.settle(pair, by: latest(.earlierUnsettled, sent: sent))
                XCTAssertNotNil(activity.ending(of: pair, at: .contactPage)?.unsettled, "nothing is settled")
                activity.settle(other, by: latest(.possible, sent: sent))
                XCTAssertNotNil(activity.ending(of: pair, at: .contactPage)?.unsettled, "another contact's")

                activity.settle(pair, by: latest(.possible, sent: sent))
                for place in [ContactRequestActivity.Place.addContact, .contactCode, .requests, .contactPage] {
                    let ending = activity.ending(of: pair, at: place)
                    XCTAssertEqual(ending?.text, text, "\(error)")
                    XCTAssertNil(ending?.mark)
                    XCTAssertEqual(ending?.offersSync, false)
                }
            }
        }
    }

    /// An older request arrived if the wallet has any of ours: it was a first one.
    func testShouldTellAnOlderRequestThatArrived() {
        let older = Submission(kind: .request, way: .publicly, contactName: "alice")
        let error = PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent)
        let activity = ContactRequestActivity()
        end(older, with: error, on: .classical, activity)
        activity.settle(pair, by: latest(.nothingToFollow, sent: .olderType))
        XCTAssertEqual(activity.ending(of: pair, at: .addContact)?.text, "Your request to alice was sent.")
        XCTAssertEqual(activity.ending(of: pair, at: .addContact)?.isSuccess, true)
    }

    /// An ordinary failure stays, whatever the wallet answers, until the next attempt.
    func testShouldKeepWhyAnAttemptFailed() {
        let error = PlatformWalletError.walletOperation("No funds", payment: notSent)
        let activity = ContactRequestActivity()
        end(reply, with: error, activity)
        activity.settle(pair, by: latest(.possible))
        let failed = row(activity, standing(latest(.nothingToFollow)))
        XCTAssertEqual(failed.message?.hasPrefix("Accept failed: Nothing was sent. "), true)
        XCTAssertEqual(failed.mark, .failed)
        XCTAssertTrue(failed.offersAnswer)
        XCTAssertNil(failed.sync)
        XCTAssertEqual(
            row(activity, standing(latest(.earlierUnsettled), .throughKeyExchange)).message,
            Outcome.keyExchangeRequestPendingMessage, "the wallet's hold says enough")

        let restoring = PlatformWalletError.privateContactPaymentsNotRestored("x", payment: notSent)
        XCTAssertNil(ContactRequestActivity.Ending.of(
            .of(restoring, sentOn: .classical), error: restoring, reply, on: .classical), "its answer says that")
    }

    /// The sync that the text asked for failed: why stands below what may be paid for, and
    /// neither hides the other. Once the wallet settled it, only what became of it is left.
    func testShouldSayWhyTheSyncFailedBelowWhatMayBePaidFor() {
        let failure = "no node answered"
        let held = standing(latest(.earlierUnsettled, sent: .throughKeyExchange), .throughKeyExchange)
        for (error, text, _) in unsettledErrors {
            let activity = ContactRequestActivity()
            end(rotation, with: error, activity)
            for place in [ContactRequestActivity.Place.requests, .contactPage] {
                activity.keepSync(failure, of: pair, at: place, startedAt: activity.moment)
            }
            XCTAssertEqual(page(activity, .notAsked).text, "\(text)\n\(failure)")
            XCTAssertEqual(page(activity, .notAsked).mark, .unsettled)
            for said in [page(activity, held).text, row(activity, held).message] {
                XCTAssertEqual(said, "\(Outcome.keyExchangeRequestPendingMessage)\n\(failure)")
            }
            XCTAssertEqual(page(activity, held).mark, .unsettled)
            XCTAssertEqual(row(activity, held).mark, .unsettled)

            activity.settle(pair, by: latest(.possible, sent: .throughKeyExchange))
            let settled = page(activity, standing(latest(.possible, sent: .throughKeyExchange)))
            XCTAssertFalse(settled.text?.contains(failure) == true)
            XCTAssertTrue(settled.offersRotation)
        }
        // What became of an attempt stays beside a later sync that failed, and after it
        let told = ContactRequestActivity()
        end(rotation, with: unsettledErrors[0].error, told)
        told.settle(pair, by: latest(.possible, sent: .throughKeyExchange))
        let settledText = UnsettledAttempt.rotationSettledMessage
        told.keepSync(failure, of: pair, at: .contactPage, startedAt: told.moment)
        let later = page(told, standing(latest(.possible, sent: .throughKeyExchange)))
        XCTAssertEqual(later.text, "\(settledText)\n\(failure)")
        XCTAssertEqual(later.mark, .failed)
        XCTAssertTrue(later.offersSync && later.offersRotation)
        told.endReadFailures(of: pair.identityId)
        XCTAssertEqual(told.ending(of: pair, at: .contactPage)?.wholeText, settledText)
        XCTAssertNil(told.ending(of: pair, at: .contactPage)?.mark)

        // Nothing may be paid for: the button stays, with the sync beside it
        let activity = ContactRequestActivity()
        activity.keepSync(failure, of: pair, at: .contactPage, startedAt: activity.moment)
        let idle = page(activity, standing(latest(.possible, sent: .throughKeyExchange)))
        XCTAssertEqual(idle.text, failure)
        XCTAssertEqual(idle.mark, .failed)
        XCTAssertTrue(idle.offersSync && idle.offersRotation)
    }

    // MARK: - The contact's page

    /// The first one after a tap that sent it: it is said, and why no other follows below.
    func testShouldSayWhyNoOtherRotationFollowsTheOneThatWasSent() {
        let activity = ContactRequestActivity()
        activity.keep(.rotationSent, of: pair, at: .contactPage)
        let sent = ContactRequestActivity.Ending.rotationSent.text
        for (standing, text) in [
            (standing(latest(.possible, sent: .throughKeyExchange)), sent),
            (standing(latest(.notReadYet, sent: .throughKeyExchange)), "\(sent)\n\(ContactStanding.notReadYetMessage)"),
            (standing(latest(.referencesUsedUp, sent: .throughKeyExchange)),
             "\(sent)\nThis identity has used up its private requests to this contact, so no more can be sent. The "
                + "contact stays as it is."),
            (.unknown, "\(sent)\n\(ContactStanding.unknownMessage)"),
        ] {
            XCTAssertEqual(page(activity, standing).text, text)
            XCTAssertEqual(page(activity, standing).kind, .sent)
            XCTAssertNil(page(activity, standing).mark)
        }
        let held = page(activity, standing(latest(.earlierUnsettled, sent: .throughKeyExchange), .throughKeyExchange))
        XCTAssertEqual(held.text, Outcome.keyExchangeRequestPendingMessage, "the wallet's hold comes first")
        XCTAssertEqual(held.kind, .message)
    }

    /// The wallet refused a tap because none is left: red with its text, and the
    /// button stays off when the page is opened again.
    func testShouldSayOnceThatEveryRequestIsUsedUp() {
        let activity = ContactRequestActivity()
        let error = PlatformWalletError.keyExchangeRequestsUsedUp("x", payment: notSent)
        end(rotation, with: error, activity)
        let usedUp = standing(latest(.referencesUsedUp, sent: .throughKeyExchange))
        XCTAssertEqual(page(activity, usedUp).text, Outcome.of(error, sentOn: .keyExchange).text(for: error))
        XCTAssertEqual(page(activity, usedUp).mark, .failed)
        activity.forgetEndings(of: pair.identityId, contactId: pair.contactId, at: .contactPage)
        XCTAssertEqual(page(activity, usedUp).text?.contains("used up"), true)
        XCTAssertNil(page(activity, usedUp).mark, "no tap was refused")
        XCTAssertFalse(page(activity, usedUp).offersRotation)
    }
}

/// The shielded sync that settles a request which was read back (TEST_PLAN DP-25): the
/// wallet drops the record of its payment as a pass begins.
@MainActor
final class ShieldedSettlingPassTests: XCTestCase {
    /// The wallet's shielded sync: a call made while a pass runs starts none.
    @MainActor
    private final class Syncs {
        /// How many more times the pass that runs is seen running.
        var left = 0
        var begun = 0
        var error: Error?
        /// Runs right before the call.
        var before: () -> Void = {}

        var pass: ShieldedSettlingPass {
            ShieldedSettlingPass(
                isSyncing: { self.left > 0 },
                sync: {
                    self.before()
                    if let error = self.error { throw error }
                    if self.left == 0 { self.begun += 1 }
                },
                pause: { self.left -= 1 })
        }
    }

    func testShouldBeginAPassAfterTheOneThatRuns() async {
        let syncs = Syncs()
        syncs.left = 5
        let failure = await syncs.pass.run()
        XCTAssertNil(failure)
        XCTAssertEqual(syncs.begun, 1, "the one that ran began before the request was read")
    }

    /// Another pass began in between: it began after the read too, so it is waited for.
    func testShouldWaitForAPassThatBeganInBetween() async {
        let syncs = Syncs()
        syncs.before = { syncs.left = 3 }
        let failure = await syncs.pass.run()
        XCTAssertNil(failure)
        XCTAssertEqual(syncs.begun, 0)
        XCTAssertEqual(syncs.left, 0)
    }

    func testShouldSayThatThePassDidNotEnd() async {
        let syncs = Syncs()
        syncs.left = syncPolls * 2
        let running = await syncs.pass.run()
        XCTAssertEqual(running, ShieldedSettlingPass.stillRunningMessage)
        XCTAssertEqual(syncs.begun, 0)

        syncs.left = 0
        syncs.error = PlatformWalletError.walletOperation("no node answered")
        let failed = await syncs.pass.run()
        XCTAssertEqual(failed?.hasPrefix("The shielded sync failed: "), true, failed ?? "nil")
    }
}
