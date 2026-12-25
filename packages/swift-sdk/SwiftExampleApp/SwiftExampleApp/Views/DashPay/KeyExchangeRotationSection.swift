import SwiftUI
import SwiftDashSDK

/// Gives a contact a new shielded address to pay this identity at: another
/// contact request through a key exchange. Shown for a contact this identity's
/// request went to that way. Every one is paid for, so it is sent only on this
/// button, after a warning, and never repeated by the app.
struct KeyExchangeRotationSection: View {
    let identity: PersistentIdentity
    let contactId: Data
    let displayName: String

    @EnvironmentObject private var walletManager: PlatformWalletManager

    @State private var isConfirming = false
    @State private var isSending = false
    @State private var isSyncing = false
    @State private var sentMessage: String?
    @State private var errorMessage: String?

    /// Whether the wallet holds the pair for an earlier request, as it was
    /// last read (`contactRequestHolds`).
    @State private var holds = PrivateRepliesPendingSnapshot()

    /// The last attempt may have been paid for and the wallet holds nothing
    /// for it, so nothing says when it is settled. No other one is offered on
    /// this page.
    @State private var isUnsettled = false

    static let sentText = "Sent. Once they read it, this contact pays you at the new address."

    static func warning(displayName: String) -> String {
        "\(displayName) gets another private request, with a new shielded address to pay you at. "
            + "It is paid from this wallet's shielded balance, and paid again each time you send one. "
            + "Only a limited number can be sent to a contact."
    }

    private var canSend: Bool {
        !isSending && !isUnsettled && holds.allowsSubmission(to: contactId)
    }

    /// The wallet's hold when there is one, else what the last attempt left.
    private var message: String? {
        ContactRequestSubmissionOutcome.rowMessage(
            pending: holds.isPending(contactId),
            keyExchangePending: holds.isKeyExchangePending(contactId),
            awaitingOutcome: holds.isAwaitingOutcome(contactId),
            restoring: holds.isRestoringPrivatePayments,
            restoreFailure: holds.restoreFailure,
            unavailable: holds.isUnavailable,
            error: errorMessage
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
                Text(Self.warning(displayName: displayName))
            }

            if let message {
                Text(message)
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("dashpay.detail.rotate.message")
            } else if let sentMessage {
                Text(sentMessage)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.sent")
            }

            if holds.isPending(contactId) || holds.isUnavailable {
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
            errorMessage = await syncAllPrivateContactRequests(wallet)
            reloadHolds()
        }
    }

    private func rotate() {
        guard canSend else { return }
        guard let wallet else {
            errorMessage = "No wallet loaded for this identity."
            return
        }
        isSending = true
        sentMessage = nil
        errorMessage = nil
        Task { @MainActor in
            defer { isSending = false }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: contactId)
                guard route == .keyExchange else {
                    errorMessage = route.note ?? ContactRequestRoute.changedMessage
                    return
                }
                sendingOn = route
                _ = try await walletManager.sendContactRequestThroughKeyExchange(
                    wallet: wallet, from: identity.identityId, to: contactId, intent: .rotation)
                sentMessage = Self.sentText
                reloadHolds()
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                holds.recordOutcome(outcome, for: contactId)
                reloadHolds()
                isUnsettled = holds.isUnsettled(outcome, for: contactId)
                // A hold the wallet reads speaks for itself, and must not
                // leave this text behind once it ends.
                let isHeld = holds.isPending(contactId) || holds.isAwaitingOutcome(contactId)
                    || holds.isRestoringPrivatePayments
                errorMessage = isHeld
                    ? nil
                    : holds.unheldNotice(of: outcome, for: contactId) ?? outcome.text(for: error)
            }
        }
    }
}
