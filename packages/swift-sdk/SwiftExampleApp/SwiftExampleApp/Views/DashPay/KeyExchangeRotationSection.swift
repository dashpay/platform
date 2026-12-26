import SwiftUI
import SwiftDashSDK

/// Gives a contact a new shielded address to pay this identity at: another
/// contact request through a key exchange. Shown for a contact this identity's
/// request went to that way. Every one is paid for, so it is sent only on this
/// button, after a warning, and never repeated by the app.
struct KeyExchangeRotationSection: View {
    let identity: PersistentIdentity
    let contactId: Data
    /// The contact's name, else its short identity id.
    let contactName: String

    @EnvironmentObject private var walletManager: PlatformWalletManager

    @State private var isConfirming = false
    @State private var isSyncing = false

    /// What runs and what the last rotation left to say. Not state of this
    /// view: a rotation takes a minute and goes on when the page is left, and
    /// one tapped twice is paid for twice.
    @ObservedObject private var activity = ContactRequestActivity.shared

    /// Whether the wallet holds the pair for an earlier request, as it was
    /// last read (`contactRequestHolds`).
    @State private var holds = PrivateRepliesPendingSnapshot()

    static let sentText = "Sent. Once they read it, this contact pays you at the new address."

    static func warning(contactName: String) -> String {
        "\(contactName) gets another private request, with a new shielded address to pay you at. "
            + "It is paid from this wallet's shielded balance, and paid again each time you send one. "
            + "Only a limited number can be sent to a contact."
    }

    private var pair: ContactRequestPair {
        ContactRequestPair(identityId: identity.identityId, contactId: contactId)
    }

    private var isSending: Bool { activity.isRunning(pair) }

    private var ending: ContactRequestActivity.Ending? {
        activity.ending(of: pair, at: .contactPage)
    }

    private func say(_ text: String?, isSuccess: Bool = false) {
        activity.keep(
            text.map { .init(text: $0, isSuccess: isSuccess) }, of: pair, at: .contactPage)
    }

    private var canSend: Bool {
        !isSending && !activity.isRotationUnsettled(pair) && holds.allowsSubmission(to: contactId)
    }

    /// The wallet's hold when there is one, else what the last attempt left.
    private var message: String? {
        let unsettled = activity.isRotationUnsettled(pair)
            ? ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage : nil
        return ContactRequestSubmissionOutcome.rowMessage(
            isSubmitting: isSending,
            pending: holds.isPending(contactId),
            keyExchangePending: holds.isKeyExchangePending(contactId),
            awaitingOutcome: holds.isAwaitingOutcome(contactId),
            restoring: holds.isRestoringPrivatePayments,
            restoreFailure: holds.restoreFailure,
            unavailable: holds.isUnavailable,
            error: ending?.isSuccess == true ? nil : ending?.text ?? unsettled
        )
    }

    var body: some View {
        Section {
            Button {
                isConfirming = true
            } label: {
                HStack {
                    Label("Send a new private address", systemImage: "arrow.triangle.2.circlepath")
                    if isSending {
                        Spacer()
                        ProgressView()
                    }
                }
            }
            .disabled(!canSend)
            .accessibilityIdentifier("dashpay.detail.rotate")
            .alert("Send a new private address?", isPresented: $isConfirming) {
                Button("Send and pay") { rotate() }
                    .accessibilityIdentifier("dashpay.detail.rotate.confirm")
                Button("Cancel", role: .cancel) {}
                    .accessibilityIdentifier("dashpay.detail.rotate.cancel")
            } message: {
                Text(Self.warning(contactName: contactName))
            }

            if let running = activity.runningNote(of: pair) {
                Text(running)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.running")
            } else if let message {
                Text(message)
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("dashpay.detail.rotate.message")
            } else if let ending, ending.isSuccess {
                Text(ending.text)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.sent")
            }

            if !isSending, holds.isPending(contactId) || holds.isUnavailable {
                Button {
                    syncRequests()
                } label: {
                    if isSyncing {
                        ProgressView()
                    } else {
                        Text("Sync private requests")
                    }
                }
                .font(.caption)
                .disabled(isSyncing)
                .accessibilityIdentifier("dashpay.detail.rotate.sync")
            }
        } header: {
            Text("Private address")
        } footer: {
            Text("This contact pays you at a shielded address made for them. You can give them a new one.")
        }
        .task { reloadHolds() }
        // One started before this page was left ends here
        .onChange(of: activity.running) { _, _ in reloadHolds() }
        .onChange(of: walletManager.dashPaySyncIsSyncing) { _, syncing in
            if !syncing { reloadHolds() }
        }
    }

    private var wallet: ManagedPlatformWallet? {
        identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    /// Read again what the wallet waits for and holds. A DashPay sync ends
    /// every few seconds on this tab, so a wait lifts without a tap.
    private func reloadHolds() {
        let read = privateContactReadiness(wallet: wallet, identityId: identity.identityId)
        holds.recordReadiness(read.readiness, restoreFailure: read.restoreFailure)
        holds.record(
            contactRequestHolds(
                wallet: wallet, identityId: identity.identityId, contactIds: [contactId]),
            for: [contactId]
        )
    }

    /// Read the private stores, which ends the hold of a request that landed.
    private func syncRequests() {
        guard let wallet else { return }
        isSyncing = true
        Task { @MainActor in
            defer { isSyncing = false }
            say(await syncAllPrivateContactRequests(wallet))
            reloadHolds()
        }
    }

    private func rotate() {
        guard canSend else { return }
        guard let wallet else {
            say("No wallet loaded for this identity.")
            return
        }
        guard activity.begin(pair, .sending(.init(kind: .request, contactName: contactName))) else { return }
        say(nil)
        Task { @MainActor in
            defer { activity.end(pair) }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: contactId)
                guard route == .keyExchange else {
                    say(route.note ?? ContactRequestRoute.changedMessage)
                    return
                }
                sendingOn = route
                _ = try await walletManager.sendContactRequestThroughKeyExchange(
                    wallet: wallet, from: identity.identityId, to: contactId, intent: .rotation)
                say(Self.sentText, isSuccess: true)
                reloadHolds()
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                let now = contactHoldsNow(
                    wallet: wallet, identityId: identity.identityId, contactId: contactId)
                if now.isUnsettled(outcome, for: contactId) { activity.holdRotation(pair) }
                holds.recordOutcome(outcome, for: contactId)
                reloadHolds()
                // A hold the wallet reads speaks for itself, and must not
                // leave this text behind once it ends.
                let isHeld = now.isPending(contactId) || now.isAwaitingOutcome(contactId)
                    || outcome == .privatePaymentsNotRestored
                say(isHeld
                    ? nil
                    : now.unheldNotice(of: outcome, for: contactId) ?? outcome.text(for: error))
            }
        }
    }
}
