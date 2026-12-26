import Combine
import Foundation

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
/// for that contact until it ended. It says nothing about the payment: that is
/// the wallet's (`PrivateRepliesPendingSnapshot`).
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
            /// A reply the way the request came: the wallet decides
            case inKind
        }

        let kind: Kind
        var way: Way
        /// The contact's name, else its short identity id.
        let contactName: String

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
    /// Rotations that may be paid for while the wallet holds nothing for them,
    /// so that nothing will say when they are settled.
    @Published private var unsettledRotations: Set<ContactRequestPair> = []

    /// The incoming request whose accept would be paid for, while the user is
    /// to be asked. It takes half a minute to know that, so Requests may have
    /// been left: then it asks once it is back.
    @Published private(set) var question: ContactRequestPair?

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
        if question == pair { question = nil }
        return true
    }

    /// The attempt prepared for `pair` goes out now, as `submission`.
    func send(_ submission: Submission, to pair: ContactRequestPair) {
        guard running[pair] == .preparing else { return }
        running[pair] = .sending(submission)
    }

    func end(_ pair: ContactRequestPair) {
        running[pair] = nil
    }

    func ask(about pair: ContactRequestPair) { question = pair }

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

    func isRotationUnsettled(_ pair: ContactRequestPair) -> Bool { unsettledRotations.contains(pair) }

    /// Offers no other rotation to `pair` until the app restarts.
    func holdRotation(_ pair: ContactRequestPair) { unsettledRotations.insert(pair) }
}

extension ContactRequestActivity.Ending {
    /// What an accept that ended in `outcome` with `error` left to say on its
    /// row; nil where the wallet's hold says it, and ends with it. `wasCalled`:
    /// the accept itself threw, not what is read before it. `holds` were read
    /// since. `isRetry`: the user had the wallet asked again.
    static func ofAccept(
        from contactId: Data,
        outcome: ContactRequestSubmissionOutcome,
        error: Error,
        wasCalled: Bool,
        isRetry: Bool,
        holds: PrivateRepliesPendingSnapshot
    ) -> ContactRequestActivity.Ending? {
        if let notice = holds.unheldNotice(of: outcome, for: contactId) {
            return .init(text: notice, isAnswer: isRetry)
        }
        if isRetry { return .init(text: outcome.text(for: error), isAnswer: true) }
        switch outcome {
        case .privateStoreNotRead, .failed:
            return .init(text: outcome.textOfAccept(for: error, wasCalled: wasCalled))
        case .mayHaveGoneThrough, .paidNotReadBack, .privateRequestPending, .keyExchangePending,
             .publicRequestUnconfirmed, .privatePaymentsNotRestored:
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
    let offersRetry: Bool
    /// What the wallet answered when it was last asked again, while it still
    /// holds the contact.
    let retryAnswer: String?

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
        isBusy = isRunning || isIgnoring || !holds.allowsSubmission(to: contactId)
        running = activity.runningNote(of: pair)
        message = holds.wait(
            of: contactId, isSubmitting: isRunning, shieldedStoreFailure: shieldedStoreFailure)?.text
            ?? (isRunning ? nil : ignoreError ?? ending?.text)
        // An incoming row has no request of ours read yet, so none is a rotation
        offersRetry = holds.offersKeyExchangeRetry(
            to: contactId, isRotation: false, isSubmitting: isRunning || isIgnoring)
        retryAnswer = offersRetry && ending?.isAnswer == true ? ending?.text : nil
    }
}
