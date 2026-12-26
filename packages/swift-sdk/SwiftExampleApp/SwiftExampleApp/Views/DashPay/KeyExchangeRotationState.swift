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
    /// earlier, that may be paid for. Nil for what runs, and for what was sent.
    let mark: FailureMark?
    /// Whether the sync that the text asks for is offered beside it.
    let offersSync: Bool
    /// Whether the wallet was asked yet what it holds.
    let isRead: Bool

    @MainActor
    init(
        of pair: ContactRequestPair, activity: ContactRequestActivity, holds: PrivateRepliesPendingSnapshot,
        lastSentAt: UInt64 = 0
    ) {
        isRead = holds.covered.contains(pair.contactId) || holds.isUnavailable
        let isUnsettled = activity.isRotationUnsettled(pair, lastSentAt: lastSentAt)
        let usedUp = activity.usedUpText(of: pair)
        offersRotation = !isUnsettled && usedUp == nil
            && activity.offers(pair, holds: holds, sentThroughKeyExchange: true).submit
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
        // The wallet's hold when there is one, else how the last sync ended, that
        // the last rotation may be paid for, or what it was told of an earlier one
        var refusal = ending.flatMap { $0.asksForSync ? $0.text : nil }
            ?? (isUnsettled ? ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage : nil)
        if refusal == nil, case .inFlight(let text)? = activity.notice(
            of: pair, holds: holds, sentThroughKeyExchange: true) {
            refusal = text
        }
        if let wait = holds.wait(of: pair.contactId, isSubmitting: false, refusal: refusal) {
            (kind, text, offersSync) = (.message, wait.text, wait.control == .syncPrivate)
            // The text is the wallet's hold, unless only the last rotation says it
            mark = wait.text == ending?.text ? ending?.mark : .unsettled
        } else {
            (kind, text, offersSync) = (ending?.isSuccess == true ? .sent : .message, ending?.text ?? usedUp, false)
            mark = ending == nil && usedUp != nil ? .failed : ending?.mark
        }
    }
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

/// The time Platform gave this identity's latest request to the contact, by the
/// one stored in `rows`, the pair's. 0 without one.
func lastRequestSentAt(rows: [PersistentDashpayContactRequest]) -> UInt64 {
    rows.first(where: \.isOutgoing)?.createdAtMillis ?? 0
}

/// The same as it is stored at this moment, right before a rotation goes out: the
/// read before it can have found an earlier one. The latest time there is where
/// the store cannot say, so that nothing passes for newer.
@MainActor
func storedLastRequestSentAt(in container: ModelContainer, _ pair: ContactRequestPair) -> UInt64 {
    let (ownerId, contactId) = (pair.identityId, pair.contactId)
    let descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
        predicate: #Predicate { $0.ownerIdentityId == ownerId && $0.contactIdentityId == contactId })
    guard let rows = try? ModelContext(container).fetch(descriptor) else { return .max }
    return lastRequestSentAt(rows: rows)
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
    guard sentThroughKeyExchange,
          let sentAt = rows.first(where: \.isOutgoing)?.createdAtMillis, sentAt > 0 else {
        return nil
    }
    let date = Date(timeIntervalSince1970: TimeInterval(sentAt) / 1000)
    return "Last private address sent to this contact: \(AppDate.formatted(date))."
}
