import Foundation
import SwiftDashSDK
import SwiftData

/// What a contact's page says and offers of a rotation, from what runs or ended
/// for the contact (`ContactRequestActivity`) and what the wallet holds.
struct KeyExchangeRotationState: Equatable {
    /// The kind of `text`, by which a test finds it on the page.
    enum Kind: String {
        case running
        case sent
        case alreadySent
        /// What the contact waits for, or why the last rotation sent nothing
        case message
    }

    let offersRotation: Bool
    let kind: Kind
    let text: String?
    /// How the text is marked: a rotation that sent nothing, or one, this or an
    /// earlier, that may be paid for. Nil for what runs, for what was sent, and
    /// where no rotation was tried.
    let mark: FailureMark?
    /// Whether the sync that the text asks for is offered beside it.
    let offersSync: Bool
    /// Whether the wallet was asked yet what it holds.
    let isRead: Bool

    /// `latest`: what the wallet says of the requests between the two. It alone
    /// says whether a rotation can follow, except while one of this session runs.
    /// The holds, and what the last rotation was told, say what the contact waits for.
    @MainActor
    init(
        of pair: ContactRequestPair, activity: ContactRequestActivity, holds: PrivateRepliesPendingSnapshot,
        latest: LatestRequestsRead
    ) {
        isRead = (holds.covered.contains(pair.contactId) || holds.isUnavailable) && latest.isAsked(about: pair)
        let readiness = latest.current(of: pair, activity)?.rotation
        let isPossible = readiness == .possible
        offersRotation = isPossible && !activity.isRunning(pair)
        if let running = activity.runningNote(of: pair) {
            (kind, text, mark, offersSync) = (.running, running, nil, false)
            return
        }
        let ending = activity.ending(of: pair, at: .contactPage)
        // Before a hold: that would only say that the earlier one is settling
        if let ending, ending.isAlreadySent {
            (kind, text, mark, offersSync) = (.alreadySent, ending.text, nil, true)
            return
        }
        // The wallet holds the contact for a payment that never landed too, and
        // that one is in the way of none. So beside "possible" neither its hold nor
        // the last rotation has anything to say of a request in flight
        let wait = isPossible ? nil : holds.wait(of: pair.contactId, isSubmitting: false)
        let told = isPossible ? nil : activity.unsettledRotationText(of: pair)
        // A button that is off never stands without a word
        let note = wait.map { Note(text: $0.text, mark: .unsettled, offersSync: $0.control == .syncPrivate) }
            ?? told.map { Note(text: $0, mark: .unsettled) }
            ?? (latest.hasFailed(for: pair)
                ? Note(text: PrivateRepliesPendingSnapshot.unavailableMessage, mark: .unsettled)
                : readiness.flatMap(Note.init))
        // How the last sync failed, which another one is offered for
        let isFailedSync = ending?.asksForSync == true
        offersSync = note?.offersSync == true || isFailedSync
        let isSent = ending?.isSuccess == true && wait == nil
        kind = isSent ? .sent : .message
        let lines: [String?]
        if let note, note.mark == .unsettled, !isSent {
            // One that may be paid for comes before everything else. A hold says
            // enough beside a rotation that sent nothing
            mark = .unsettled
            lines = [note.text, wait == nil || isFailedSync ? ending?.text : nil]
        } else {
            mark = ending?.mark
            // The answer to a tap can say it already
            let isSaid = note.map { ending?.text.contains($0.text) == true } ?? true
            lines = [ending?.text, isSaid ? nil : note?.text]
        }
        text = lines.contains { $0 != nil } ? lines.compactMap { $0 }.joined(separator: "\n") : nil
    }

    /// What the contact waits for, or why the wallet says that no rotation can
    /// follow.
    private struct Note {
        let text: String
        let mark: FailureMark?
        let offersSync: Bool

        init(text: String, mark: FailureMark?, offersSync: Bool = true) {
            (self.text, self.mark, self.offersSync) = (text, mark, offersSync)
        }

        init?(_ readiness: KeyExchangeRotationReadiness) {
            switch readiness {
            case .possible, .nothingToFollow:
                return nil
            case .earlierUnsettled:
                self.init(text: KeyExchangeRotationState.earlierUnsettledMessage, mark: .unsettled)
            case .referencesUsedUp:
                self.init(
                    text: PlatformRefusalText.message(for: .keyExchangeRequestsUsedUp, sentNothing: false),
                    mark: nil, offersSync: false)
            case .notReadYet:
                self.init(text: KeyExchangeRotationState.notReadYetMessage, mark: nil)
            }
        }
    }

    static let notReadYetMessage = "The wallet has not read all requests to this contact yet. Sync private "
        + "requests first."

    static let earlierUnsettledMessage = "An earlier request to this contact is not settled yet. Sync private "
        + "requests to check."
}

/// A row of the contact page's rotation section, by which the page scrolls to it.
enum KeyExchangeRotationRow: Hashable {
    case lastSent
    /// The state's text
    case answer
    /// The sync the answer asks for
    case sync
    case rotate
}

extension KeyExchangeRotationState {
    /// The rows from the top. The button is the last one: a tap on it pays, so
    /// whatever came of the one before has to be in view with it.
    func rows(hasLastSent: Bool) -> [KeyExchangeRotationRow] {
        (hasLastSent ? [.lastSent] : []) + (text == nil ? [] : [.answer]) + (offersSync ? [.sync] : [])
            + [.rotate]
    }

    /// Whether the page brings the answer into view after `old`: a new one came.
    /// What the wallet's first read says was there before the page was opened,
    /// and does not move it.
    func hasNewAnswer(after old: KeyExchangeRotationState) -> Bool {
        text != nil && old.isRead && (text != old.text || offersSync != old.offersSync)
    }
}

/// When this identity last sent the contact a private address, by the time
/// Platform gave the request: the one stored in `rows`, the pair's. Nil unless
/// the wallet says that this latest request went through a key exchange, or
/// where the row has no time.
///
/// The wallet forgets an interrupted rotation when the app ends, so after two
/// starts this line is what still tells that it was sent.
func lastPrivateAddressSentText(
    rows: [PersistentDashpayContactRequest], sentThroughKeyExchange: Bool
) -> String? {
    let sentAt = rows.filter(\.isOutgoing).map(\.createdAtMillis).max() ?? 0
    guard sentThroughKeyExchange, sentAt > 0 else { return nil }
    let date = Date(timeIntervalSince1970: TimeInterval(sentAt) / 1000)
    return "Last private address sent to this contact: \(AppDate.formatted(date))."
}
