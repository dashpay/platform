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
/// route, the wallet waits for nothing yet, and after that the request that runs
/// looks like one that outlived its send. So every place that offers a send, an
/// accept or a rotation reads this one store, whichever screen started what runs,
/// and offers nothing for that contact until it ended. That is the only thing the
/// app holds a contact for: whether a request is settled is the wallet's to say
/// (`ContactStanding`). How the last attempt ended is kept as text alone.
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
        /// code with it.
        var contactCode: String?
        /// Whether it follows a request that the contact has: a rotation, or an older
        /// one sent again. That the contact has a request says nothing of this one.
        var isAnother = false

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

    /// A screen that says how an attempt ended.
    enum Place: Hashable {
        case addContact
        /// Add via QR
        case contactCode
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
        /// Whether a rotation found that the contact has a newer address already.
        var isAlreadySent = false
        /// Whether it is about a read that failed. A read to the end ends it.
        var isOfRead = false
        /// The attempt, where the text says that a request may be on its way. Once the
        /// wallet says that none is, another text takes its place (`settle`).
        var unsettled: UnsettledAttempt?
        /// Whether it took the place of such a text.
        var isSettled = false
        /// Why the last sync that was asked for beside an `unsettled` one, or since it was
        /// settled, failed.
        var syncFailure: String?

        /// How the text is marked, nil for one that is no failure.
        var mark: FailureMark? {
            if unsettled != nil { return .unsettled }
            if syncFailure != nil { return .failed }
            return isSuccess || isAlreadySent || isSettled ? nil : .failed
        }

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
    /// Counts the syncs that ended and can have changed what the wallet answers, whoever
    /// started them and however they ended (`noteSync`).
    @Published private(set) var syncs = 0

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

    /// Keeps what came of a sync that the user asked for beside the ending, and that started
    /// at `moment`: why it failed, nil when it did not. An attempt since then has the last
    /// word, and what became of a request that may be on its way stays.
    func keepSync(_ failure: String?, of pair: ContactRequestPair, at place: Place, startedAt moment: Int) {
        guard !hasAttempt(for: pair, after: moment) else { return }
        if var before = ending(of: pair, at: place), before.unsettled != nil || before.isSettled {
            before.syncFailure = failure
            keep(before, of: pair, at: place)
        } else {
            keep(failure.map { .init(text: $0, asksForSync: true, isOfRead: true) }, of: pair, at: place)
        }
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

extension ContactRequestActivity {
    /// A sync that can settle a request, or read one, ended: every screen asks the wallet
    /// again (`asksWallet`).
    func noteSync() { syncs += 1 }

    /// The requests of `identityId` were read to the end by a refresh that started at
    /// `moment`: what was said of a read that failed is over. What came of an attempt
    /// since then stands.
    func endReadFailures(of identityId: Data, readAt moment: Int = .max) {
        for (attempt, ending) in endings
        where attempt.pair.identityId == identityId && !hasAttempt(for: attempt.pair, after: moment) {
            if ending.isOfRead {
                endings[attempt] = nil
            } else if ending.syncFailure != nil {
                endings[attempt]?.syncFailure = nil
            }
        }
    }

    /// The wallet, asked since the last attempt for `pair` ended, answered `latest`. Where
    /// that says that nothing is on its way any more, no text may go on saying that
    /// something is: what became of the attempt takes its place, on every screen.
    func settle(_ pair: ContactRequestPair, by latest: LatestContactRequests) {
        guard latest.isSettled else { return }
        for (attempt, ending) in endings where attempt.pair == pair {
            if let unsettled = ending.unsettled { endings[attempt] = unsettled.ending(by: latest) }
        }
    }
}

/// An attempt that may have been sent, or that the wallet refused because an earlier
/// request was not settled.
struct UnsettledAttempt: Equatable {
    let submission: ContactRequestActivity.Submission
    /// How it went out, or was to.
    let route: ContactRequestRoute
    /// Whether this one may have been sent, and not only the one before it.
    let mayHaveBeenSent: Bool

    /// What there is to say once the wallet answered `latest`, which says that nothing is
    /// on its way.
    func ending(by latest: LatestContactRequests) -> ContactRequestActivity.Ending {
        // An older request from before says nothing of one through a key exchange
        let arrived = !submission.isAnother
            && (route == .keyExchange ? latest.sent == .throughKeyExchange : latest.sent != .none)
        switch (mayHaveBeenSent, arrived) {
        case (true, true):
            return .init(text: submission.sentText, isSuccess: true, isSettled: true)
        case (true, false):
            guard submission.isAnother else { return .init(text: submission.notFoundText, isSettled: true) }
            return .init(
                text: route == .keyExchange ? Self.rotationSettledMessage : Self.nothingOnItsWayMessage,
                isSettled: true)
        case (false, true):
            return .init(text: ContactRequestSubmissionOutcome.alreadySentMessage, isSettled: true)
        case (false, false):
            return .init(text: Self.earlierSettledMessage, isSettled: true)
        }
    }

    static let nothingOnItsWayMessage = "Nothing is on its way to this contact any more."

    /// Of a rotation. The page says above it when the last one was sent.
    static let rotationSettledMessage = nothingOnItsWayMessage + " Check when the last private address was sent "
        + "before you send another: each one sent is paid for."

    static let earlierSettledMessage = "Nothing new was sent, because an earlier request to this contact was not "
        + "settled. It is now, so you can try again."
}

extension ContactRequestActivity.Submission {
    fileprivate var notFoundText: String {
        "Your \(noun) did not arrive, and nothing is on its way any more. You can send it again."
    }
}

extension ContactRequestActivity.Ending {
    /// What `submission`, which ended in `outcome` with `error`, left to say. `route` is the
    /// one the send or the accept was called on, nil where what is read before it threw.
    /// Nil while the wallet's private payments are not restored: its answer says that.
    static func of(
        _ outcome: ContactRequestSubmissionOutcome, error: Error,
        _ submission: ContactRequestActivity.Submission, on route: ContactRequestRoute?
    ) -> ContactRequestActivity.Ending? {
        guard outcome != .privatePaymentsNotRestored else { return nil }
        let text = submission.kind == .reply
            ? outcome.textOfAccept(for: error, wasCalled: route != nil) : outcome.text(for: error)
        return .init(
            text: text, isOfRead: outcome.isFailedRead(error),
            unsettled: outcome.mark == .unsettled
                ? route.map { .init(submission: submission, route: $0, mayHaveBeenSent: outcome.mayHaveBeenSent) }
                : nil)
    }

    /// The text, with why the last sync beside it failed.
    var wholeText: String { [text, syncFailure].compactMap { $0 }.joined(separator: "\n") }

    /// Whether the text asks for a sync, which is then offered beside it.
    var offersSync: Bool { asksForSync || unsettled != nil || syncFailure != nil }

    /// What is left to say beside how the wallet says that the requests stand. A text that a
    /// request may be on its way never stands beside a wallet that knows better:
    /// where the wallet tells of an earlier request itself, only why the last sync failed is
    /// left, and where it knows of none and has not read everything, that is said.
    func shown(beside standing: ContactStanding) -> ContactRequestActivity.Ending? {
        guard unsettled != nil else { return self }
        switch standing {
        case .notAsked, .unknown, .settled:
            return self
        case .restoring, .unsettled:
            return syncFailure.map { .init(text: $0, asksForSync: true, isOfRead: true) }
        case .notReadYet:
            return .init(
                text: ContactStanding.notReadYetMessage, asksForSync: true, isSettled: true,
                syncFailure: syncFailure)
        }
    }
}

/// What an incoming row of Requests shows and offers, from what runs or ended
/// for its contact (`ContactRequestActivity`) and how the wallet says that its requests
/// stand. A screen made anew while an accept runs shows the same.
struct IncomingRequestState: Equatable {
    /// **Accept** and **Ignore** stand on the row.
    let offersAnswer: Bool
    /// A spinner stands in their place.
    let isBusy: Bool
    let running: String?
    let message: String?
    /// How `message` is marked: unsettled where a request may be on its way, failed where
    /// the last accept, or Ignore, failed.
    let mark: FailureMark?
    /// The sync that `message` asks for.
    let sync: ContactRequestWait.Control?

    @MainActor
    init(
        of pair: ContactRequestPair,
        activity: ContactRequestActivity,
        standing: ContactStanding,
        isIgnoring: Bool = false,
        ignoreError: String? = nil
    ) {
        let isRunning = activity.isRunning(pair)
        let isWorking = isRunning || isIgnoring
        let wait = isRunning ? nil : standing.wait
        let ending = activity.ending(of: pair, at: .requests)?.shown(beside: standing)
        running = activity.runningNote(of: pair)
        offersAnswer = !isWorking && standing.offersSubmission
        sync = isWorking ? nil : wait?.control ?? (ending?.offersSync == true ? .syncPrivate : nil)
        isBusy = !offersAnswer && sync == nil
        guard !isRunning else {
            (message, mark) = (nil, nil)
            return
        }
        // What may be paid for comes first, with why the last sync failed below it. Beside
        // anything else the last tap is answered first.
        let isHeld = standing.speaksForEarlierRequest
        let answer = isHeld && ending?.offersSync != true ? nil : ignoreError ?? ending?.wholeText
        let lines = (isHeld ? [wait?.text, answer] : [answer, wait?.text]).compactMap { $0 }
        message = lines.isEmpty ? nil : lines.joined(separator: "\n")
        mark = isHeld || answer == nil ? wait?.mark : ignoreError == nil ? ending?.mark : .failed
    }
}
