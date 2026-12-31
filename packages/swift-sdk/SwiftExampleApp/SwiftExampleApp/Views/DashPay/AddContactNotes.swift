import SwiftDashSDK
import SwiftUI

/// Why Add Contact did not do something.
struct AddContactError: Equatable {
    let text: String
    /// Whether a read failed: one that succeeds later ends it.
    var isOfRead = false

    /// What is left of it after a read that succeeded.
    func afterRead() -> AddContactError? { isOfRead ? nil : self }
}

/// What Add Contact and Add via QR say above their button, from the top. A request that may
/// be paid for comes first: under a text about a failed read, it was taken for the
/// one that text is about. Why the route could not be read stands under the
/// button.
struct AddContactNotes: Equatable {
    enum Row: Hashable {
        /// What the contact waits for, with the sync that settles it
        case wait
        /// How the last attempt for the contact ended
        case answer
        case error
    }

    let wait: ContactRequestWait?
    let answer: ContactRequestActivity.Ending?
    let error: String?

    /// `standing`: how the wallet says that the requests of the two stand. `ending`: of the
    /// last attempt for them. `error`: why anything else was not done.
    init(
        standing: ContactStanding = .notAsked, isRunning: Bool = false,
        ending: ContactRequestActivity.Ending? = nil, error: AddContactError? = nil
    ) {
        wait = isRunning ? nil : standing.wait
        let hasOurRequest = standing.hasOurRequest
            ? ContactRequestActivity.Ending(text: ContactStanding.hasOurRequestMessage, isSettled: true) : nil
        answer = isRunning ? nil : ending?.shown(beside: standing) ?? hasOurRequest
        self.error = error.map {
            standing.isUnsettled ? ContactRequestSubmissionOutcome.sayingNothingNewSent($0.text) : $0.text
        }
    }

    var rows: [Row] {
        (wait == nil ? [] : [.wait]) + (answer == nil ? [] : [.answer]) + (error == nil ? [] : [.error])
    }

    /// What stands under **Send privately**, by its position: how the request that
    /// is about to go out shows on chain.
    static func ofSwitch(sendPrivately: Bool) -> String {
        sendPrivately
            ? "Paid from this wallet's shielded balance, so nothing on chain names either of you."
            : "This request is public: anybody can see on chain which two identities it connects."
    }

    /// What stands under **Don't allow shielded payments**. `isAlwaysGiven`: it is on for a
    /// contact whose request always gives an address.
    static func ofSwitch(noShieldedAddress: Bool, isAlwaysGiven: Bool = false) -> String {
        if isAlwaysGiven {
            return "A request to this contact always gives them a shielded address, as that is how they pay "
                + "you. Turn this off to send it."
        }
        return noShieldedAddress
            ? "This request gives them no shielded address. They can still pay one that they have from you, or "
                + "that is on your profile."
            : "This request gives them a shielded address of their own to pay you at privately."
    }
}

/// The sections of `AddContactNotes`.
struct AddContactNoteSections: View {
    let notes: AddContactNotes
    let identifierPrefix: String
    let isSyncing: Bool
    let onSync: () -> Void

    var body: some View {
        ForEach(notes.rows, id: \.self) { row in
            Section {
                switch row {
                case .wait:
                    if let wait = notes.wait {
                        text(wait.text, wait.mark, "pending").id(AddContactNotes.Row.wait)
                        if let control = wait.control {
                            ContactRequestSyncButton(
                                control: control, identifierPrefix: identifierPrefix, isSyncing: isSyncing,
                                action: onSync)
                        }
                    }
                case .answer:
                    if let answer = notes.answer {
                        text(answer.wholeText, answer.mark, answer.mark == nil ? "arrived" : "error")
                            .id(AddContactNotes.Row.answer)
                        if answer.offersSync, notes.wait?.control == nil {
                            ContactRequestSyncButton(
                                control: .syncPrivate, identifierPrefix: identifierPrefix, isSyncing: isSyncing,
                                action: onSync)
                        }
                    }
                case .error:
                    text(notes.error ?? "", .failed, "error").id(AddContactNotes.Row.error)
                }
            }
        }
    }

    private func text(_ text: String, _ mark: FailureMark?, _ identifier: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundColor(mark?.tint ?? .secondary)
            .accessibilityIdentifier("\(identifierPrefix).\(identifier)")
    }
}

/// The sync that a text about an earlier request asks for (`settleContactRequests`).
struct ContactRequestSyncButton: View {
    let control: ContactRequestWait.Control
    let identifierPrefix: String
    let isSyncing: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            if isSyncing {
                ProgressView()
            } else {
                Text(control.title)
            }
        }
        .font(.caption)
        .disabled(isSyncing)
        .accessibilityIdentifier("\(identifierPrefix).\(control == .checkPublic ? "checkPublic" : "syncPrivate")")
    }
}

extension View {
    /// Scrolls the form this is applied to when what it says changes while the
    /// contact waits for something, by no more than it takes to have that in view,
    /// with the answer to the last tap below it. As `bringsRotationAnswerIntoView`.
    func bringsWaitIntoView(_ notes: AddContactNotes) -> some View {
        ScrollViewReader { proxy in
            onChange(of: notes) { _, new in
                guard new.wait != nil else { return }
                Task { @MainActor in
                    try? await Task.sleep(for: .milliseconds(100))
                    if let last = new.rows.last, last != .wait {
                        withAnimation { proxy.scrollTo(last) }
                        try? await Task.sleep(for: .milliseconds(500))
                    }
                    withAnimation { proxy.scrollTo(AddContactNotes.Row.wait) }
                }
            }
        }
    }
}
