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
        /// Whether a request, this one or an earlier one, may have gone out.
        var isUnsettled = false

        /// How the text is marked, nil for one that is no failure.
        var mark: FailureMark? {
            if isSuccess || isAlreadySent { return nil }
            return isUnsettled ? .unsettled : .failed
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
    /// The first requests and replies through a key exchange that may be paid
    /// for, each with what was said of it, until one ended as sent or the wallet
    /// has the request (`offers`).
    @Published private var unsettled: [ContactRequestPair: String] = [:]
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
            return .init(text: notice, isAnswer: isRetry, isUnsettled: true)
        }
        if isRetry {
            return .init(
                text: outcome.text(for: error), isAnswer: true, isUnsettled: outcome.mark == .unsettled)
        }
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
        isBusy = isIgnoring || !offers.submit
        running = activity.runningNote(of: pair)
        retryMark = ending?.mark ?? .failed
        let message: String?
        if let waiting = holds.wait(
            of: contactId, isSubmitting: isRunning, shieldedStoreFailure: shieldedStoreFailure)?.text {
            (message, mark) = (waiting, .unsettled)
        } else if isRunning {
            (message, mark) = (nil, .failed)
        } else if let ignoreError {
            (message, mark) = (ignoreError, .failed)
        } else if let unsettled = activity.unsettledMessage(
            of: pair, holds: holds, sentThroughKeyExchange: false) {
            (message, mark) = (unsettled, .unsettled)
        } else {
            (message, mark) = (ending?.text, ending?.mark ?? .failed)
        }
        self.message = message
        offersRetry = !isIgnoring && offers.retry
        retryAnswer = offersRetry && ending?.isAnswer == true && ending?.text != message ? ending?.text : nil
    }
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
            if outcome.mayHaveBeenSent { unsettled[pair] = outcome.text(for: error) }
            throw error
        }
    }

    /// The contact has the request.
    func settle(_ pair: ContactRequestPair) { unsettled[pair] = nil }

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
        guard isHeld || unsettled[pair] != nil else { return ContactRequestOffers(submit: isFree) }
        let isWithContact = sentThroughKeyExchange()
        let waits = unsettled[pair] != nil && isWithContact != true
        return ContactRequestOffers(
            submit: isFree && !waits, retry: isWithContact == false && (isHeld || (waits && isFree)))
    }

    /// What to say of one that may be paid for where the wallet's `holds` say
    /// nothing, nil where there is none. What a later look came to is said
    /// beside it.
    func unsettledMessage(
        of pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot,
        sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> String? {
        guard let text = unsettled[pair], !isRunning(pair), holds.allowsSubmission(to: pair.contactId),
              sentThroughKeyExchange() != true else { return nil }
        return text
    }

    /// The whole text of an attempt that ended in `outcome` with `error`, for a
    /// screen that does not show that the one before it may have gone through.
    func text(
        of outcome: ContactRequestSubmissionOutcome, error: Error, for pair: ContactRequestPair
    ) -> String {
        let text = outcome.text(for: error)
        guard unsettled[pair] != nil else { return text }
        switch outcome {
        case .mayHaveGoneThrough, .paidNotReadBack, .privateRequestPending, .keyExchangePending,
             .publicRequestUnconfirmed:
            return text // It says so itself
        case .privatePaymentsNotRestored, .privateStoreNotRead, .failed:
            return text + "\nAn earlier one may have gone through. Do not send it again."
        }
    }

    /// Why no first request is offered to a contact that no form or row stands
    /// for, nil when one is. The caller's own attempt may run already.
    func refusalOfFirstRequest(
        to pair: ContactRequestPair,
        holds: PrivateRepliesPendingSnapshot,
        sentThroughKeyExchange: @autoclosure () -> Bool?
    ) -> String? {
        guard holds.allowsSubmission(to: pair.contactId) else {
            return holds.wait(of: pair.contactId, isSubmitting: false)?.text
                ?? PrivateRepliesPendingSnapshot.unavailableMessage
        }
        guard let text = unsettled[pair], sentThroughKeyExchange() != true else { return nil }
        return text
    }
}
