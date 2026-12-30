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
    /// What the wallet says of the latest requests between the two, which the page
    /// reads.
    let latest: LatestRequestsRead
    /// Whether the wallet holds the pair for an earlier request, as it was
    /// last read (`contactRequestHolds`). The page keeps it, to scroll to what
    /// this section says (`bringsRotationAnswerIntoView`).
    @Binding var holds: PrivateRepliesPendingSnapshot

    @EnvironmentObject private var walletManager: PlatformWalletManager

    /// How far the requests were read, which **Pay privately** on this page goes by too.
    @ObservedObject private var reads = ContactRequestReads.shared

    /// What runs and what the last rotation left to say. Not state of this
    /// view: a rotation takes a minute and goes on when the page is left, and
    /// one tapped twice is paid for twice.
    @ObservedObject private var activity = ContactRequestActivity.shared

    static func warning(contactName: String) -> String {
        "\(contactName) gets another private request, with a new shielded address to pay you at. "
            + "It is paid from this wallet's shielded balance, and paid again each time you send one. "
            + "Only a limited number can be sent to a contact."
    }

    private var pair: ContactRequestPair {
        ContactRequestPair(identityId: identity.identityId, contactId: contactId)
    }

    private var state: KeyExchangeRotationState {
        KeyExchangeRotationState(of: pair, activity: activity, holds: holds, latest: latest)
    }

    private func say(_ text: String?, isOfRead: Bool = false) {
        activity.keep(
            text.map { .init(text: $0, isOfRead: isOfRead) },
            of: pair, at: .contactPage)
    }

    var body: some View {
        Section {
            KeyExchangeRotationRows(
                state: state, lastSent: lastSent, warning: Self.warning(contactName: contactName),
                isSyncing: reads.state(of: identity.persistentModelID) == .reading,
                onRotate: rotate, onSync: syncRequests)
        } header: {
            Text("Private address")
        } footer: {
            if latest.last(of: pair) != nil {
                Text("This contact pays you at a shielded address made for them. You can give them a new one.")
            }
        }
        .task { reloadHolds() }
        // One started before this page was left ends here
        .onChange(of: activity.running) { _, _ in reloadHolds() }
        // Whichever control started the read
        .onChange(of: reads.state(of: identity.persistentModelID)) { _, state in
            if state != .reading { reloadHolds() }
        }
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

    /// Reads the requests, which ends the hold of one that landed. The same read as
    /// **Read now** on this page and the refresh of the lists, so whichever of them ran,
    /// this section and **Pay privately** go by it. This one needs the private requests
    /// alone, and says nothing of a public read that failed.
    private func syncRequests() {
        Task { @MainActor in
            let start = activity.moment
            let failure = await refreshContactRequests(of: identity, walletManager: walletManager)
            activity.keep(
                failure.map { .init(text: $0, asksForSync: true, isOfRead: true) },
                of: pair, at: .contactPage, readAt: start)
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
                activity.keepRefusal(outcome, error: error, of: pair, holds: now, isRotation: true)
                holds.recordOutcome(outcome, for: contactId)
                reloadHolds()
                // A hold the wallet reads speaks for itself, and must not
                // leave this text behind once it ends. So does a refusal that is
                // kept, or a rotation that may be paid for.
                let isHeld = now.isPending(contactId) || now.isAwaitingOutcome(contactId)
                    || outcome == .privatePaymentsNotRestored
                if isHeld || now.unheldNotice(of: outcome, for: contactId) != nil {
                    say(nil)
                } else {
                    say(outcome.text(for: error), isOfRead: outcome.isFailedRead(error))
                }
            }
        }
    }
}

/// What the section shows, from the top (`KeyExchangeRotationState.rows`).
struct KeyExchangeRotationRows: View {
    let state: KeyExchangeRotationState
    let lastSent: String?
    let warning: String
    let isSyncing: Bool
    let onRotate: () -> Void
    let onSync: () -> Void

    @State private var isConfirming = false

    var body: some View {
        ForEach(state.rows(hasLastSent: lastSent != nil), id: \.self) { row in
            switch row {
            case .lastSent:
                Text(lastSent ?? "")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.lastSent")
            case .answer:
                Text(state.text ?? "")
                    .font(.caption)
                    .foregroundColor(state.mark?.tint ?? .secondary)
                    .accessibilityIdentifier("dashpay.detail.rotate.\(state.kind.rawValue)")
            case .sync:
                Button(action: onSync) {
                    if isSyncing {
                        ProgressView()
                    } else {
                        Text("Sync private requests")
                    }
                }
                .font(.caption)
                .disabled(isSyncing)
                .accessibilityIdentifier("dashpay.detail.rotate.sync")
            case .rotate:
                rotateButton
            }
        }
    }

    private var rotateButton: some View {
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
            Button("Send and pay", action: onRotate)
                .accessibilityIdentifier("dashpay.detail.rotate.confirm")
            Button("Cancel", role: .cancel) {}
                .accessibilityIdentifier("dashpay.detail.rotate.cancel")
        } message: {
            Text(warning)
        }
    }
}

extension View {
    /// Scrolls the list this is applied to when a rotation has a new answer, by
    /// no more than it takes to have the answer and the button in view.
    func bringsRotationAnswerIntoView(_ state: KeyExchangeRotationState) -> some View {
        ScrollViewReader { proxy in
            onChange(of: state) { old, new in
                guard new.hasNewAnswer(after: old) else { return }
                Task { @MainActor in
                    // Once the rows have their new height: a scroll that starts
                    // while one grows moves the page by that much too
                    try? await Task.sleep(for: .milliseconds(100))
                    withAnimation { proxy.scrollTo(KeyExchangeRotationRow.rotate) }
                    // A second scroll replaces one that still runs. The answer
                    // comes last: it matters more, should both not fit.
                    try? await Task.sleep(for: .milliseconds(500))
                    withAnimation { proxy.scrollTo(KeyExchangeRotationRow.answer) }
                }
            }
        }
    }
}
