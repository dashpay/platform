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
    /// `lastPrivateAddressSentText` of the pair's stored rows.
    let lastSent: String?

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

    static func warning(contactName: String) -> String {
        "\(contactName) gets another private request, with a new shielded address to pay you at. "
            + "It is paid from this wallet's shielded balance, and paid again each time you send one. "
            + "Only a limited number can be sent to a contact."
    }

    private var pair: ContactRequestPair {
        ContactRequestPair(identityId: identity.identityId, contactId: contactId)
    }

    private var state: KeyExchangeRotationState {
        KeyExchangeRotationState(of: pair, activity: activity, holds: holds)
    }

    private func say(_ text: String?, asksForSync: Bool = false) {
        activity.keep(text.map { .init(text: $0, asksForSync: asksForSync) }, of: pair, at: .contactPage)
    }

    var body: some View {
        Section {
            if let lastSent {
                Text(lastSent)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.lastSent")
            }

            Button {
                isConfirming = true
            } label: {
                HStack {
                    Label("Send a new private address", systemImage: "arrow.triangle.2.circlepath")
                    if state.kind == .running {
                        Spacer()
                        ProgressView()
                    }
                }
            }
            .disabled(!state.offersRotation)
            .accessibilityIdentifier("dashpay.detail.rotate")
            .alert("Send a new private address?", isPresented: $isConfirming) {
                Button("Send and pay") { rotate() }
                    .accessibilityIdentifier("dashpay.detail.rotate.confirm")
                Button("Cancel", role: .cancel) {}
                    .accessibilityIdentifier("dashpay.detail.rotate.cancel")
            } message: {
                Text(Self.warning(contactName: contactName))
            }

            if let text = state.text {
                Text(text)
                    .font(.caption)
                    .foregroundColor(state.kind == .message ? .orange : .secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.\(state.kind.rawValue)")
            }

            if state.offersSync {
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
            say(await syncAllPrivateContactRequests(wallet), asksForSync: true)
            reloadHolds()
        }
    }

    private func rotate() {
        guard state.offersRotation else { return }
        guard let wallet else {
            say("No wallet loaded for this identity.")
            return
        }
        let rotation = ContactRequestActivity.Submission(
            kind: .request, way: .privately, contactName: contactName)
        guard activity.begin(pair, .sending(rotation)) else { return }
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
                let sent = try await walletManager.sendContactRequestThroughKeyExchange(
                    wallet: wallet, from: identity.identityId, to: contactId, intent: .rotation)
                let ending: ContactRequestActivity.Ending
                switch sent {
                case .sent: ending = .rotationSent
                case .alreadySent: ending = .rotationAlreadySent
                }
                activity.keep(ending, of: pair, at: .contactPage)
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
                if isHeld {
                    say(nil)
                } else if let notice = now.unheldNotice(of: outcome, for: contactId) {
                    say(notice, asksForSync: true)
                } else {
                    say(outcome.text(for: error))
                }
            }
        }
    }
}
