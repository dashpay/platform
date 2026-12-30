import Combine
import Foundation
import SwiftDashSDK

/// One of the wallet's identities and a contact of it.
struct ContactRequestPair: Hashable {
    let identityId: Data
    let contactId: Data
}

/// The contact requests of every kind being sent or accepted now, for as long as
/// each runs, and what those left to say whose screen can be left meanwhile.
///
/// One goes on when its screen is left, and can take a minute or more. For the
/// first part of it, while the requests are read and Rust is asked for the
/// route, the wallet holds nothing for the contact, and after that a hold looks
/// like one that outlived its send. So every place that offers a send, an
/// accept, a rotation or another look at a held request (`HeldRequestRetryButton`)
/// reads this one store, whichever screen started what runs, and offers nothing
/// for that contact until it ended. Whether a payment is settled is the wallet's
/// to say (`PrivateRepliesPendingSnapshot`). This store only remembers that one
/// may have gone out, where the wallet's hold does not say so any more.
@MainActor
final class ContactRequestActivity: ObservableObject {
    static let shared = ContactRequestActivity()

    /// A contact request, as the texts name it.
    struct Submission: Equatable {
        enum Kind: String {
            /// A first request or a rotation
            case request
            case reply
        }

        enum Way {
            /// Paid from the shielded balance: through a key exchange, or as a
            /// `privateContactRequest`
            case privately
            /// As a `contactRequest` document
            case publicly
        }

        let kind: Kind
        var way: Way
        /// The contact's name, else its short identity id.
        let contactName: String
        /// The account label that goes out with a first request.
        var accountLabel: String?
        /// The scanned text of the contact code a first request through a key
        /// exchange is sent from. The wallet makes the proof that it came from the
        /// code with it, so it is sent again from it too.
        var contactCode: String?

        private var noun: String {
            "\(way == .privately ? "private " : "")\(kind.rawValue) to \(contactName)"
        }

        var sentText: String { "Your \(noun) was sent." }

        var arrivedBeforeText: String {
            "Your \(noun) had arrived before. Nothing new was sent, and nothing was paid."
        }

        /// `canLeave`: whether the screen that says it can be left meanwhile.
        func runningText(canLeave: Bool) -> String {
            "Sending your \(noun). This \(way == .publicly ? "can take a minute" : "takes a minute or two")"
                + (canLeave ? ", and goes on if you leave this page." : ".")
        }
    }

    enum Run: Equatable {
        /// It is not known yet how it goes out, or the user is still to be
        /// asked.
        case preparing
        case sending(Submission)
    }

    /// A screen that can be left while its request runs.
    enum Place: Hashable {
        case requests
        case contactPage
    }

    /// How an attempt ended, in words.
    struct Ending: Equatable {
        let text: String
        /// Whether it went through, for the text's color.
        var isSuccess = false
        /// Whether the text asks for a sync, which is then offered beside it.
        var asksForSync = false
        /// Whether the wallet was asked again about a request it holds
        /// (`HeldRequestRetryButton`): the text then stands beside that hold,
        /// which alone would not say that it was asked.
        var isAnswer = false
        /// Whether a rotation found that the contact has a newer address already.
        var isAlreadySent = false
        /// Whether it is about a read that failed. A read to the end ends it.
        var isOfRead = false

        /// How the text is marked, nil for one that is no failure. One that a
        /// request in flight is told by is not kept here (`keepRefusal`).
        var mark: FailureMark? { isSuccess || isAlreadySent ? nil : .failed }

        static let rotationSent = Ending(
            text: "Sent. Once they read it, this contact pays you at the new address.", isSuccess: true)

        /// The wallet took the rotation for an earlier one it had not read back,
        /// of this device or of another with the same recovery phrase.
        static let rotationAlreadySent = Ending(
            text: "This contact already has a newer private address from this identity. Nothing new was "
                + "sent, and nothing was paid. Once requests are synced, asking again sends another "
                + "one, which is paid for.",
            asksForSync: true, isAlreadySent: true)
    }

    private struct Attempt: Hashable {
        let pair: ContactRequestPair
        let place: Place
    }

    @Published private(set) var running: [ContactRequestPair: Run] = [:]
    @Published private var endings: [Attempt: Ending] = [:]
    /// Counts the attempts as they begin and end, for a read to say when it started.
    private(set) var moment = 0
    /// When the last attempt for a contact began or ended.
    private var lastMoments: [ContactRequestPair: Int] = [:]
    /// When the requests were last read again for a contact (`noteCheck`).
    @Published private var checks: [ContactRequestPair: Int] = [:]
    /// The same for all contacts of an identity (`noteRead`): when it was noted, and
    /// when that read started.
    @Published private var identityReads: [Data: (noted: Int, started: Int)] = [:]
    /// The first requests and replies through a key exchange that may be paid
    /// for, until one ended as sent or the wallet has the request (`notice`).
    @Published private var unsettled: [ContactRequestPair: Told] = [:]
    /// The attempts that the wallet refused because of an earlier request to the
    /// contact (`keepRefusal`).
    @Published private var refusals: [ContactRequestPair: Told] = [:]

    /// An incoming request whose accept would be paid for.
    struct Question: Equatable {
        let pair: ContactRequestPair
        /// What the user agrees to.
        let accept: CollisionAccept
    }

    /// Set while the user is to be asked. It takes half a minute to know that, so
    /// Requests may have been left: then it asks once it is back.
    @Published private(set) var question: Question?

    func isRunning(_ pair: ContactRequestPair) -> Bool { running[pair] != nil }

    /// Says what runs for `pair`, nil when nothing does.
    func runningNote(of pair: ContactRequestPair, canLeave: Bool = true) -> String? {
        switch running[pair] {
        case .sending(let submission): return submission.runningText(canLeave: canLeave)
        case .preparing: return "A request to this contact is being prepared."
        case nil: return nil
        }
    }

    /// For an attempt refused because one runs.
    func refusedMessage(of pair: ContactRequestPair) -> String {
        [runningNote(of: pair), "Nothing new was sent."].compactMap { $0 }.joined(separator: " ")
    }

    /// Starts an attempt; false while another one for `pair` runs. Call `end`
    /// once it is over, whatever became of it.
    func begin(_ pair: ContactRequestPair, _ run: Run) -> Bool {
        guard running[pair] == nil else { return false }
        running[pair] = run
        noteMoment(of: pair)
        if question?.pair == pair { question = nil }
        return true
    }

    /// The attempt prepared for `pair` goes out now, as `submission`.
    func send(_ submission: Submission, to pair: ContactRequestPair) {
        guard running[pair] == .preparing else { return }
        running[pair] = .sending(submission)
    }

    func end(_ pair: ContactRequestPair) {
        running[pair] = nil
        noteMoment(of: pair)
    }

    private func noteMoment(of pair: ContactRequestPair) {
        moment += 1
        lastMoments[pair] = moment
    }

    /// Whether an attempt for `pair` began or ended after `moment`: a read that
    /// started then says nothing about it.
    func hasAttempt(for pair: ContactRequestPair, after moment: Int) -> Bool {
        lastMoments[pair].map { $0 > moment } ?? false
    }

    func ask(about pair: ContactRequestPair, _ accept: CollisionAccept) {
        question = Question(pair: pair, accept: accept)
    }

    func endQuestion() { question = nil }

    /// What the last attempt made at `place` left to say.
    func ending(of pair: ContactRequestPair, at place: Place) -> Ending? {
        endings[Attempt(pair: pair, place: place)]
    }

    /// The attempts of `identityId` at `place` that went through, by contact.
    func successes(of identityId: Data, at place: Place) -> [Data: String] {
        var texts: [Data: String] = [:]
        for (attempt, ending) in endings
        where ending.isSuccess && attempt.place == place && attempt.pair.identityId == identityId {
            texts[attempt.pair.contactId] = ending.text
        }
        return texts
    }

    /// Keeps `ending`, nil for nothing to say, until the next attempt or until
    /// it was seen (`forgetEndings`).
    func keep(_ ending: Ending?, of pair: ContactRequestPair, at place: Place) {
        endings[Attempt(pair: pair, place: place)] = ending
    }

    /// Keeps what a read that started at `moment` has to say, nil for nothing. An
    /// attempt since then has the last word.
    func keep(_ found: Ending?, of pair: ContactRequestPair, at place: Place, readAt moment: Int) {
        if !hasAttempt(for: pair, after: moment) { keep(found, of: pair, at: place) }
    }

    /// Drops what `identityId`'s attempts at `place` left to say, those to
    /// `contactId` alone when given, as the screen that showed it is left. One
    /// that still runs says it to the next.
    func forgetEndings(of identityId: Data, contactId: Data? = nil, at place: Place) {
        endings = endings.filter { attempt, _ in
            attempt.place != place || attempt.pair.identityId != identityId
                || (contactId != nil && attempt.pair.contactId != contactId)
        }
    }

    /// Drops what went through for `identityId` at `place`, once it was shown.
    func forgetSuccesses(of identityId: Data, at place: Place) {
        endings = endings.filter { attempt, ending in
            !ending.isSuccess || attempt.place != place || attempt.pair.identityId != identityId
        }
    }
}

extension ContactRequestActivity.Ending {
    /// What an accept that ended in `outcome` with `error` left to say on its row;
    /// nil where a hold or a request in flight is told instead (`keepRefusal`).
    /// `wasCalled`: the accept itself threw, not what is read before it.
    /// `isRetry`: the user had the wallet asked again.
    static func ofAccept(
        outcome: ContactRequestSubmissionOutcome, error: Error, wasCalled: Bool, isRetry: Bool
    ) -> ContactRequestActivity.Ending? {
        // Asked again about a request that may have been sent
        let answer = ContactRequestActivity.Ending(
            text: ContactRequestSubmissionOutcome.sayingNothingNewSent(outcome.text(for: error)), isAnswer: true,
            isOfRead: outcome.isFailedRead(error))
        switch outcome {
        case .privateStoreNotRead, .failed:
            return isRetry ? answer : .init(
                text: outcome.textOfAccept(for: error, wasCalled: wasCalled), isOfRead: outcome.isFailedRead(error))
        case .privatePaymentsNotRestored:
            return isRetry ? answer : nil
        case .mayHaveGoneThrough, .paidNotReadBack, .privateRequestPending, .keyExchangePending,
             .publicRequestUnconfirmed:
            return nil
        }
    }
}

/// What an incoming row of Requests shows and offers, from what runs or ended
/// for its contact (`ContactRequestActivity`) and what the wallet holds. A
/// screen made anew while an accept runs shows the same.
struct IncomingRequestState: Equatable {
    /// A spinner stands in place of **Accept** and **Ignore**.
    let isBusy: Bool
    let running: String?
    let message: String?
    /// How `message` is marked: what the contact waits for may be paid for. Else
    /// it is how the last accept, or Ignore, ended.
    let mark: FailureMark
    let offersRetry: Bool
    /// What the wallet answered when it was last asked again, while that is still
    /// offered.
    let retryAnswer: String?
    let retryMark: FailureMark

    @MainActor
    init(
        of pair: ContactRequestPair,
        activity: ContactRequestActivity,
        holds: PrivateRepliesPendingSnapshot,
        shieldedStoreFailure: String? = nil,
        isIgnoring: Bool = false,
        ignoreError: String? = nil
    ) {
        let contactId = pair.contactId
        let isRunning = activity.isRunning(pair)
        let ending = activity.ending(of: pair, at: .requests)
        // An incoming row has no request of ours read yet, so none is a rotation
        let offers = activity.offers(pair, holds: holds, sentThroughKeyExchange: false)
        let notice = activity.notice(of: pair, holds: holds, sentThroughKeyExchange: false)
        isBusy = isIgnoring || !offers.submit
        running = activity.runningNote(of: pair)
        let message: String?
        if let waiting = holds.wait(
            of: contactId, isSubmitting: isRunning, shieldedStoreFailure: shieldedStoreFailure)?.text {
            (message, mark) = (waiting, .unsettled)
        } else if isRunning {
            (message, mark) = (nil, .failed)
        } else if case .inFlight(let text)? = notice {
            (message, mark) = (text, .unsettled)
        } else if let ignoreError {
            (message, mark) = (ignoreError, .failed)
        } else {
            (message, mark) = (ending?.text, ending?.mark ?? .failed)
        }
        self.message = message
        offersRetry = !isIgnoring && offers.retry
        if offersRetry, case .answer(let text)? = notice {
            (retryAnswer, retryMark) = (text, .unsettled)
        } else {
            retryAnswer = offersRetry && ending?.isAnswer == true ? ending?.text : nil
            retryMark = .failed
        }
    }
}

/// What the user was told of a request that was not settled.
private struct Told {
    let text: String
    /// The attempt that was told so, nil for one of the older kinds.
    let submission: ContactRequestActivity.Submission?
    /// Whether it was a rotation: that the contact has a request of ours says
    /// nothing about it.
    var isRotation = false
    /// Whether the user had the wallet asked again about a request it holds: the
    /// hold alone would not say that it was asked.
    var isAnswer = false
    /// Whether the text is about a hold that the wallet showed, or the requests
    /// were read since. It then goes with the hold.
    var endsWithHold = false
    /// Whether the requests were read to the end since a rotation was told so: only
    /// then can the wallet's answer retire it.
    var isRead = false
}

/// What there is to say of an earlier request beside the wallet's holds, or where
/// they say nothing (`ContactRequestActivity.notice`).
enum EarlierRequestNotice: Equatable {
    /// What the wallet answered about the request it holds the contact for.
    case answer(String)
    /// It may be on its way or paid for: nothing that sends stands beside this.
    case inFlight(String)
    /// The contact has it.
    case arrived(String)
}

/// What a screen may offer for a contact (`ContactRequestActivity.offers`).
struct ContactRequestOffers: Equatable {
    /// A send or an accept.
    var submit = false
    /// `HeldRequestRetryButton`.
    var retry = false
}

/// A first request, or a reply, through a key exchange that may be paid for.
///
/// A later attempt that sent nothing says nothing about that payment, and
/// neither does a wallet that holds nothing for the contact: its hold goes with
/// a later attempt that failed before it paid. So until the request is known to
/// have arrived, only another look by the wallet is offered. Kept in memory:
/// after a restart the wallet's saved payment decides.
extension ContactRequestActivity {
    /// Runs `call`, a first request to `pair`'s contact or a reply to theirs
    /// through a key exchange, and remembers one that may be paid for.
    func tracking<T>(_ pair: ContactRequestPair, _ call: () async throws -> T) async throws -> T {
        do {
            let result = try await call()
            settle(pair)
            return result
        } catch {
            let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange)
            if outcome.mayHaveBeenSent {
                unsettled[pair] = Told(text: outcome.text(for: error), submission: submission(of: pair))
            }
            throw error
        }
    }

    private func submission(of pair: ContactRequestPair) -> Submission? {
        if case .sending(let submission)? = running[pair] { return submission }
        return nil
    }

    /// The first request or the reply that "Ask the wallet again" repeats: the one
    /// this app sent that may be paid for, with all that went out with it, whatever
    /// a form or a list shows now. Nil where the app knows of none, as after a
    /// restart: a request built anew could be another one than the wallet holds.
    func heldSubmission(of pair: ContactRequestPair) -> Submission? { unsettled[pair]?.submission }

    /// The contact has the request.
    func settle(_ pair: ContactRequestPair) {
        unsettled[pair] = nil
        refusals[pair] = nil
    }

    /// Keeps what an attempt that ended in `outcome` with `error`, before it is
    /// over (`end`), was told of a request to `pair`'s contact that is not
    /// settled. `holds` were read since. Every screen then offers the contact
    /// nothing that sends while the text stands, whichever one was refused.
    func keepRefusal(
        _ outcome: ContactRequestSubmissionOutcome, error: Error, of pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot, isRotation: Bool = false, isRetry: Bool = false
    ) {
        guard outcome.mark == .unsettled else {
            // It says nothing about the request the last one was refused for
            refusals[pair]?.isAnswer = false
            return
        }
        // Of a public request the wallet always holds the contact, or it is settled
        let endsWithHold = outcome == .publicRequestUnconfirmed || holds.showsHold(of: pair.contactId)
        refusals[pair] = Told(
            text: outcome.text(for: error), submission: submission(of: pair), isRotation: isRotation,
            isAnswer: isRetry, endsWithHold: endsWithHold)
    }

    /// The requests of `identityId` were read to the end: that ends every refusal
    /// no hold was shown for, and what was said of a read that failed. What is left
    /// to say is that a request arrived. What was told since the read started, at
    /// `moment`, stands until the next. What a rotation was told stands too: that it
    /// was not found settles no payment, so the wallet is asked (`acceptAnswer`).
    func endRefusals(of identityId: Data, readAt moment: Int = .max) {
        endings = endings.filter { attempt, ending in
            !ending.isOfRead || attempt.pair.identityId != identityId
                || hasAttempt(for: attempt.pair, after: moment)
        }
        for (pair, told) in refusals
        where pair.identityId == identityId && !hasAttempt(for: pair, after: moment) {
            if told.isRotation {
                refusals[pair]?.isRead = true
                noteCheck(of: pair, readAt: moment)
            } else {
                refusals[pair]?.endsWithHold = true
            }
        }
    }

    /// What there is to say of an earlier request to `pair`'s contact that the
    /// wallet's `holds` do not say. `sentThroughKeyExchange` as in `offers`.
    func notice(
        of pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot,
        sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> EarlierRequestNotice? {
        guard !isRunning(pair) else { return nil }
        guard holds.allowsSubmission(to: pair.contactId) else {
            return refusals[pair].flatMap { $0.isAnswer ? .answer($0.text) : nil }
        }
        return unheldNotice(of: pair, isWithContact: sentThroughKeyExchange())
    }

    /// `notice` where the wallet holds nothing for the contact.
    private func unheldNotice(
        of pair: ContactRequestPair, isWithContact: @autoclosure () -> Bool?
    ) -> EarlierRequestNotice? {
        // What was told last, else what may be paid for
        let told = [refusals[pair], unsettled[pair]].compactMap { $0 }
        if let first = told.first(where: { !$0.isRotation }), isWithContact() == true,
           !told.contains(where: { $0.isRotation && !$0.endsWithHold }) {
            let submission = unsettled[pair]?.submission ?? first.submission
            return .arrived(submission?.sentText ?? ContactRequestSubmissionOutcome.alreadySentMessage)
        }
        return told.first { !$0.endsWithHold }.map { .inFlight($0.text) }
    }

    /// What the last rotation to `pair`'s contact was told, where it, or the request
    /// it was refused for, may be on its way. The answer to a tap that can pay has to
    /// be seen, so it stands whatever the wallet holds and answers meanwhile, until the
    /// requests were read to the end and the wallet, asked since, retires it
    /// (`acceptAnswer`).
    func unsettledRotationText(of pair: ContactRequestPair) -> String? {
        refusals[pair].flatMap { $0.isRotation ? $0.text : nil }
    }

    /// The user had the requests read, whatever came of that, by a read that started
    /// at `moment`: what the wallet answered before is over, and it is asked again. Not
    /// by a read that ran already when the last attempt ended. One that failed settles
    /// nothing of what a rotation was told (`endRefusals`).
    func noteCheck(of pair: ContactRequestPair, readAt moment: Int) {
        guard !hasAttempt(for: pair, after: moment) else { return }
        self.moment += 1
        checks[pair] = self.moment
    }

    /// A refresh for `identities`, the identity id of each stored row, that started at
    /// `moment` came to `outcome`. A public read that failed keeps no page from going on
    /// after a rotation: the private requests say how that ended.
    func noteRead(_ outcome: ContactRequestReads.Outcome, of identities: [AnyHashable: Data], readAt moment: Int) {
        for (row, identityId) in identities {
            noteRead(of: identityId, readAt: moment, isComplete: outcome.readPrivately.contains(row))
        }
    }

    /// The requests of `identityId` were read for all its contacts, by a refresh that
    /// started at `moment`, the private ones to the end (`isComplete`) or not. What the
    /// wallet answered before about any of them is over, as after a check of each
    /// (`noteCheck`): no page goes on saying that they are not read. One that ends after a
    /// newer one says nothing of what that one covered.
    func noteRead(of identityId: Data, readAt moment: Int, isComplete: Bool) {
        if isComplete { endRefusals(of: identityId, readAt: moment) }
        self.moment += 1
        let started = max(moment, identityReads[identityId]?.started ?? moment)
        identityReads[identityId] = (noted: self.moment, started: started)
    }

    /// Changes with each check of `pair`: the wallet has to be asked again then.
    func lastCheck(of pair: ContactRequestPair) -> Int? {
        let read = identityReads[pair.identityId].flatMap { hasAttempt(for: pair, after: $0.started) ? nil : $0.noted }
        return [checks[pair], read].compactMap { $0 }.max()
    }

    /// Whether what the wallet answered about `pair` still holds when it was asked at
    /// `moment`: no attempt began or ended since, and the requests were not read again.
    func isCurrent(for pair: ContactRequestPair, askedAt moment: Int) -> Bool {
        !hasAttempt(for: pair, after: moment) && lastCheck(of: pair).map { moment >= $0 } ?? true
    }

    /// Takes what the wallet answered about `pair` when it was asked at `moment`. Once
    /// the requests were read to the end and it says that a rotation can follow, the
    /// last one is on its way no more: what it was told goes for good, and does not
    /// come back with a later answer. After a sync that failed the user has not seen
    /// yet how it ended, although the wallet may know.
    func acceptAnswer(_ answer: LatestContactRequests, of pair: ContactRequestPair, askedAt moment: Int) {
        guard answer.rotation == .possible, let told = refusals[pair], told.isRotation, told.isRead,
              isCurrent(for: pair, askedAt: moment) else { return }
        refusals[pair] = nil
    }

    /// `sentThroughKeyExchange`: whether the wallet has a request of this
    /// identity to the contact that went this way, nil when it could not say.
    /// What is held then is a rotation, which is never tried again. Read only
    /// where it matters.
    func offers(
        _ pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot,
        sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> ContactRequestOffers {
        guard !isRunning(pair) else { return ContactRequestOffers() }
        let isFree = holds.allowsSubmission(to: pair.contactId)
        let isHeld = holds.offersKeyExchangeRetry(to: pair.contactId, isRotation: false, isSubmitting: false)
        guard isHeld || unsettled[pair] != nil || refusals[pair] != nil else {
            return ContactRequestOffers(submit: isFree)
        }
        let isWithContact = sentThroughKeyExchange()
        var isInFlight = false
        if case .inFlight? = unheldNotice(of: pair, isWithContact: isWithContact) { isInFlight = true }
        return ContactRequestOffers(
            submit: isFree && !isInFlight,
            retry: isWithContact == false && heldSubmission(of: pair) != nil && (isHeld || isFree))
    }

    /// What is known of an earlier request to `pair`'s contact that may be paid
    /// for: the wallet's hold, else what the user was told of it. The caller's own
    /// attempt may still run.
    func earlierRequest(
        to pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot,
        sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> String? {
        if holds.showsHold(of: pair.contactId) { return holds.wait(of: pair.contactId, isSubmitting: false)?.text }
        guard case .inFlight(let text)? = unheldNotice(of: pair, isWithContact: sentThroughKeyExchange()) else {
            return nil
        }
        return text
    }

    /// The whole text of an attempt that ended in `outcome` with `error`, for a
    /// screen with one place for it: what is known of an earlier request first.
    func text(
        of outcome: ContactRequestSubmissionOutcome, error: Error, for pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot, sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> String {
        let text = outcome.text(for: error)
        // An unsettled one names the earlier request itself
        guard outcome.mark == .failed, let earlier = earlierRequest(
            to: pair, holds: holds, sentThroughKeyExchange: sentThroughKeyExchange()) else { return text }
        return "\(earlier)\n\(ContactRequestSubmissionOutcome.sayingNothingNewSent(text))"
    }

    /// Why no first request is offered to a contact that no form or row stands
    /// for, nil when one is. The caller's own attempt may run already.
    /// Where the `route` lacks keys none goes out anyway, for a reason of its own.
    func refusalOfFirstRequest(
        to pair: ContactRequestPair,
        on route: ContactRequestRoute,
        holds: PrivateRepliesPendingSnapshot,
        sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> String? {
        guard route.missingKeys == nil else { return nil }
        guard holds.allowsSubmission(to: pair.contactId) else {
            return holds.wait(of: pair.contactId, isSubmitting: false)?.text
                ?? PrivateRepliesPendingSnapshot.unavailableMessage
        }
        guard case .inFlight(let text)? = unheldNotice(of: pair, isWithContact: sentThroughKeyExchange()) else {
            return nil
        }
        return text
    }
}
