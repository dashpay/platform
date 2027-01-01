import Foundation
import SwiftDashSDK
import SwiftData

/// What a contact's page says and offers of a rotation, from what runs or ended
/// for the contact (`ContactRequestActivity`) and how the wallet says that its requests
/// stand.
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
    /// Whether the wallet was asked yet how the requests stand.
    let isRead: Bool

    /// `standing` alone says whether a rotation can follow, except while an attempt of this
    /// session runs.
    @MainActor
    init(of pair: ContactRequestPair, activity: ContactRequestActivity, standing: ContactStanding, isRead: Bool) {
        self.isRead = isRead
        offersRotation = standing.offersRotation && !activity.isRunning(pair)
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
        // A button that is off never stands without a word
        let note = Self.note(of: standing)
        let answer = ending?.shown(beside: standing)
        offersSync = note?.control != nil || answer?.offersSync == true
        let isSent = answer?.isSuccess == true && !standing.speaksForEarlierRequest
        kind = isSent ? .sent : .message
        let lines: [String?]
        if let note, note.mark == .unsettled, !isSent, answer?.unsettled == nil {
            // One that may be paid for comes before everything else. A hold says
            // enough beside a rotation that sent nothing
            mark = .unsettled
            let isAnswered = !standing.speaksForEarlierRequest || answer?.offersSync == true
            lines = [note.text, isAnswered ? answer?.wholeText : nil]
        } else {
            mark = answer?.mark
            // The answer to a tap can say it already
            let isSaid = note.map { answer?.text.contains($0.text) == true } ?? true
            lines = [answer?.wholeText, isSaid ? nil : note?.text]
        }
        text = lines.contains { $0 != nil } ? lines.compactMap { $0 }.joined(separator: "\n") : nil
    }

    /// What the contact waits for, or why the wallet says that no rotation can
    /// follow.
    private static func note(of standing: ContactStanding) -> ContactRequestWait? {
        switch standing {
        case .notReadYet:
            return ContactRequestWait(text: ContactStanding.notReadYetMessage, control: .syncPrivate, mark: nil)
        case .settled(let latest) where latest.rotation == .referencesUsedUp:
            return ContactRequestWait(
                text: PlatformRefusalText.message(for: .keyExchangeRequestsUsedUp, sentNothing: false),
                control: nil, mark: nil)
        case .notAsked, .unknown, .restoring, .unsettled, .settled:
            return standing.wait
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

/// When this identity last sent the contact a private address, by the time
/// Platform gave the request: the one stored in `rows`, the pair's. Nil unless
/// the wallet says that this latest request went through a key exchange, or
/// where the row has no time.
///
/// So it also tells that an interrupted rotation was sent, before the next tap,
/// which the wallet then answers as already sent.
func lastPrivateAddressSentText(
    rows: [PersistentDashpayContactRequest], sentThroughKeyExchange: Bool
) -> String? {
    let sentAt = rows.filter(\.isOutgoing).map(\.createdAtMillis).max() ?? 0
    guard sentThroughKeyExchange, sentAt > 0 else { return nil }
    let date = Date(timeIntervalSince1970: TimeInterval(sentAt) / 1000)
    return "Last private address sent to this contact: \(AppDate.formatted(date))."
}
