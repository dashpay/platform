import Foundation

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
    /// Whether the sync that the text asks for is offered beside it.
    let offersSync: Bool

    @MainActor
    init(
        of pair: ContactRequestPair, activity: ContactRequestActivity, holds: PrivateRepliesPendingSnapshot
    ) {
        let isUnsettled = activity.isRotationUnsettled(pair)
        offersRotation = !activity.isRunning(pair) && !isUnsettled && holds.allowsSubmission(to: pair.contactId)
        if let running = activity.runningNote(of: pair) {
            (kind, text, offersSync) = (.running, running, false)
            return
        }
        let ending = activity.ending(of: pair, at: .contactPage)
        // Before a hold: that would only say that the earlier one is settling
        if let ending, ending.isAlreadySent {
            (kind, text, offersSync) = (.alreadySent, ending.text, true)
            return
        }
        // The wallet's hold when there is one, else what the last rotation was
        // told of an earlier request, or that it may be paid for
        let refusal = ending.flatMap { $0.asksForSync ? $0.text : nil }
            ?? (isUnsettled ? ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage : nil)
        if let wait = holds.wait(of: pair.contactId, isSubmitting: false, refusal: refusal) {
            (kind, text, offersSync) = (.message, wait.text, wait.control == .syncPrivate)
        } else {
            (kind, text, offersSync) = (ending?.isSuccess == true ? .sent : .message, ending?.text, false)
        }
    }
}
