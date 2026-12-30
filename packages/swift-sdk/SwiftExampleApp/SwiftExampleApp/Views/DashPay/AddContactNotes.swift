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

/// What Add Contact says above its button, from the top. A request that may be
/// paid for comes first: under a text about a failed read, it was taken for the
/// one that text is about. Why the route could not be read stands under the
/// button.
struct AddContactNotes: Equatable {
    enum Row: Hashable {
        /// What the contact waits for, with the sync that settles it
        case wait
        case arrived
        case error
        /// What the wallet answered when it was asked again
        case answer
    }

    let wait: ContactRequestWait?
    let arrived: String?
    let error: String?
    let answer: String?

    /// `hasEarlierRequest`: whether one to the contact may be paid for
    /// (`ContactRequestActivity.earlierRequest`). Then nothing new was sent.
    init(
        wait: ContactRequestWait?, hasEarlierRequest: Bool, notice: EarlierRequestNotice?, error: AddContactError?
    ) {
        self.wait = wait
        self.error = error.map {
            hasEarlierRequest ? ContactRequestSubmissionOutcome.sayingNothingNewSent($0.text) : $0.text
        }
        if case .arrived(let text)? = notice { arrived = text } else { arrived = nil }
        if case .answer(let text)? = notice, error == nil { answer = text } else { answer = nil }
    }

    var rows: [Row] {
        (wait == nil ? [] : [.wait]) + (arrived == nil ? [] : [.arrived])
            + (error == nil ? [] : [.error]) + (answer == nil ? [] : [.answer])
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

    /// Whether the contact is known to have the request now, and was not before:
    /// what failed until then is over.
    func hasArrived(since old: AddContactNotes) -> Bool { arrived != nil && old.arrived == nil }
}

/// The sections of `AddContactNotes`.
struct AddContactNoteSections: View {
    let notes: AddContactNotes
    let isSyncing: Bool
    let isChecking: Bool
    let onSync: () -> Void
    let onCheck: () -> Void
    /// Asks the wallet again about the held request; nil when it is not offered.
    let onRetry: (() -> Void)?

    var body: some View {
        ForEach(notes.rows, id: \.self) { row in
            Section {
                switch row {
                case .wait: waitRows
                case .arrived: text(notes.arrived, .secondary, "arrived")
                case .error: text(notes.error, FailureMark.failed.tint, "error")
                case .answer: text(notes.answer, FailureMark.unsettled.tint, "error")
                }
            }
        }
    }

    private func text(_ text: String?, _ color: Color, _ identifier: String) -> some View {
        Text(text ?? "")
            .font(.caption)
            .foregroundColor(color)
            .accessibilityIdentifier("dashpay.addContact.\(identifier)")
            .id(identifier) // `bringsWaitIntoView`
    }

    @ViewBuilder
    private var waitRows: some View {
        text(notes.wait?.text, FailureMark.unsettled.tint, "pending")
        switch notes.wait?.control {
        case nil:
            EmptyView()
        case .checkPublic:
            button("Check again", isRunning: isChecking, "checkPublic", action: onCheck)
        case .syncPrivate:
            button("Sync private requests", isRunning: isSyncing, "syncPrivate", action: onSync)
            if let onRetry {
                HeldRequestRetryButton(identifier: "dashpay.addContact.retryHeld", onConfirm: onRetry)
                    .font(.caption)
                    .disabled(isSyncing)
            }
        }
    }

    private func button(
        _ title: String, isRunning: Bool, _ identifier: String, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            if isRunning {
                ProgressView()
            } else {
                Text(title)
            }
        }
        .font(.caption)
        .disabled(isRunning)
        .accessibilityIdentifier("dashpay.addContact.\(identifier)")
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
                    if new.error != nil || new.answer != nil {
                        withAnimation { proxy.scrollTo("error") }
                        try? await Task.sleep(for: .milliseconds(500))
                    }
                    withAnimation { proxy.scrollTo("pending") }
                }
            }
        }
    }
}
