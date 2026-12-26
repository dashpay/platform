import Combine
import Foundation

/// One of the wallet's identities and a contact of it.
struct ContactRequestPair: Hashable {
    let identityId: Data
    let contactId: Data
}

/// The contact requests being sent or accepted now, for as long as each runs,
/// and what those left to say whose screen can be left meanwhile.
///
/// A send goes on when its screen is left, and takes a minute or more. For the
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
    }

    private struct Attempt: Hashable {
        let pair: ContactRequestPair
        let place: Place
    }

    @Published private(set) var running: Set<ContactRequestPair> = []
    @Published private var endings: [Attempt: Ending] = [:]
    /// Rotations that may be paid for while the wallet holds nothing for them,
    /// so that nothing will say when they are settled.
    @Published private var unsettledRotations: Set<ContactRequestPair> = []

    static let runningNote = "A request to this contact is being sent right now. Wait for its result."

    /// For an attempt refused because of it.
    static let refusedMessage = runningNote + " Nothing new was sent."

    func isRunning(_ pair: ContactRequestPair) -> Bool { running.contains(pair) }

    /// Starts an attempt; false while another one for `pair` runs. Call `end`
    /// once it is over, whatever became of it.
    func begin(_ pair: ContactRequestPair) -> Bool {
        running.insert(pair).inserted
    }

    func end(_ pair: ContactRequestPair) {
        running.remove(pair)
    }

    /// What the last attempt made at `place` left to say.
    func ending(of pair: ContactRequestPair, at place: Place) -> Ending? {
        endings[Attempt(pair: pair, place: place)]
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

    func isRotationUnsettled(_ pair: ContactRequestPair) -> Bool { unsettledRotations.contains(pair) }

    /// Offers no other rotation to `pair` until the app restarts.
    func holdRotation(_ pair: ContactRequestPair) { unsettledRotations.insert(pair) }
}
