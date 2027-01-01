import SwiftDashSDK
import SwiftUI

/// Send a shielded tip to a username from `identity`'s own shielded account.
/// From a contact, `username` is its name and `contactIdentityId` its
/// identity id, passed to the review and the send so the wallet refuses a
/// name that now belongs to another identity; without them the user types a
/// name. The wallet parses the amount, reviews the recipient, refuses
/// what it must and sends; `ShieldedTipFlow` maps its answers to this sheet.
struct ShieldedTipSheet: View {
    let identity: PersistentIdentity
    let username: String?
    var contactIdentityId: Data? = nil

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        if let walletId = identity.wallet?.walletId {
            ShieldedTipSheetContent(
                identity: identity,
                flow: Self.makeFlow(
                    walletManager: walletManager,
                    walletId: walletId,
                    identityId: identity.identityId,
                    username: username,
                    contactIdentityId: contactIdentityId
                )
            )
        } else {
            NavigationStack {
                Text("This identity has no wallet on this device, so it cannot send a tip.")
                    .foregroundColor(.secondary)
                    .padding()
                    .accessibilityIdentifier("dashpay.tip.noWallet")
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Done") { dismiss() }
                                .accessibilityIdentifier("dashpay.tip.done")
                        }
                    }
            }
        }
    }

    /// The flow's wallet calls: parse, review and send from the identity the
    /// user acts as (`.identity`), sending to the recipient they reviewed.
    @MainActor
    static func makeFlow(
        walletManager: PlatformWalletManager,
        walletId: Data,
        identityId: Data,
        username: String?,
        contactIdentityId: Data?
    ) -> ShieldedTipFlow {
        ShieldedTipFlow(
            username: username,
            contactIdentityId: contactIdentityId,
            actions: ShieldedTipFlow.Actions(
                parseAmount: { try PlatformWalletManager.parseShieldedTipAmount($0) },
                review: { name, contactId in
                    try await walletManager.reviewShieldedTip(
                        walletId: walletId, source: .identity(identityId), username: name,
                        contactIdentityId: contactId)
                },
                send: { tip in
                    guard let plan = tip.plan else {
                        return try await walletManager.sendShieldedTip(
                            walletId: walletId,
                            source: .identity(identityId),
                            username: tip.username,
                            expectedRecipient: tip.review.recipient,
                            contactIdentityId: tip.contactIdentityId,
                            amount: tip.amount,
                            memo: tip.memo,
                            resolver: MnemonicResolver()
                        )
                    }
                    try await walletManager.sendShieldedTip(
                        walletId: walletId,
                        source: .identity(identityId),
                        username: tip.username,
                        expectedRecipient: tip.review.recipient,
                        contactIdentityId: tip.contactIdentityId,
                        amount: plan.amount,
                        memo: tip.memo,
                        resolver: MnemonicResolver(),
                        plan: plan
                    )
                },
                plan: { amount in
                    guard case .available(let account, _) = try await walletManager.shieldedIdentityBalance(
                        walletId: walletId, identityId: identityId)
                    else {
                        throw PlatformWalletError.walletOperation(
                            "This identity's shielded balance is not known right now.")
                    }
                    return try await walletManager.shieldedPlanSpend(
                        walletId: walletId, account: account, kind: .transfer, amount: .exact(amount))
                }
            )
        )
    }
}

private struct ShieldedTipSheetContent: View {
    let identity: PersistentIdentity
    @StateObject private var flow: ShieldedTipFlow

    @EnvironmentObject private var shieldedService: ShieldedService
    @Environment(\.dismiss) private var dismiss

    @State private var syncStatus: ShieldedCheckNowStatus = .idle
    /// Bumped after each send so the balance is read again.
    @State private var balanceReload = 0

    init(identity: PersistentIdentity, flow: @autoclosure @escaping () -> ShieldedTipFlow) {
        self.identity = identity
        _flow = StateObject(wrappedValue: flow())
    }

    private var senderName: String {
        identity.ownedMainDpnsName ?? identity.dpnsName
            ?? String(identity.identityIdBase58.prefix(12)) + "…"
    }

    var body: some View {
        NavigationStack {
            Form {
                fromSection
                toSection
                amountSection
                if let tip = flow.reviewed {
                    reviewSection(tip)
                }
                actionSection
            }
            .navigationTitle("Shielded tip")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                        .disabled(flow.isBusy)
                        .accessibilityIdentifier("dashpay.tip.done")
                }
            }
            .interactiveDismissDisabled(flow.isBusy)
        }
    }

    // MARK: Sections

    private var fromSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 2) {
                Text(senderName)
                    .font(.subheadline)
                    .fontWeight(.medium)
                Text("Paid from this identity's own shielded account.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("dashpay.tip.from")
            ShieldedTipBalanceRow(identity: identity, reloadToken: balanceReload)
        } header: {
            Text("From")
        }
    }

    private var toSection: some View {
        Section {
            if flow.usernameIsFixed {
                Text(flow.username)
                    .accessibilityIdentifier("dashpay.tip.username")
            } else {
                TextField("Username", text: $flow.username)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .disabled(flow.inputsLocked)
                    .accessibilityIdentifier("dashpay.tip.username")
            }
        } header: {
            Text("To")
        } footer: {
            Text("The tip pays the shielded address the name's DashPay profile publishes.")
        }
    }

    private var amountSection: some View {
        Section {
            TextField("Amount in DASH", text: $flow.amountText)
                .keyboardType(.decimalPad)
                .disabled(flow.inputsLocked)
                .accessibilityIdentifier("dashpay.tip.amount")
            switch flow.amount {
            case .empty:
                EmptyView()
            case .parsed(let credits):
                Text("Sends \(formatCreditsAsDash(credits))")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.tip.amount.parsed")
            case .refused(let reason):
                Text(reason)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("dashpay.tip.amount.error")
            }
            TextField("Memo (optional)", text: $flow.memo)
                .disabled(flow.inputsLocked)
                .accessibilityIdentifier("dashpay.tip.memo")
        } header: {
            Text("Amount")
        } footer: {
            Text("The memo is shown to the recipient. The wallet checks it when the tip is sent.")
        }
    }

    @ViewBuilder
    private func reviewSection(_ tip: ShieldedTipReviewed) -> some View {
        let review = tip.review
        Section {
            labeled("Recipient identity", review.recipient.identityId.toBase58String())
                .accessibilityIdentifier("dashpay.tip.recipient.identity")
            labeled("Shielded address", addressText(review.recipient.address))
                .accessibilityIdentifier("dashpay.tip.recipient.address")
            labeled("Amount", formatCreditsAsDash(tip.amount))
                .accessibilityIdentifier("dashpay.tip.review.amount")
            if let memo = tip.memo {
                labeled("Memo", memo)
                    .accessibilityIdentifier("dashpay.tip.review.memo")
            }
            if !review.unresolved {
                planRows(tip)
            }

            let warning = ShieldedTipPresentation.changeIsWarning(review.change)
            Label(
                ShieldedTipPresentation.changeText(review.change),
                systemImage: warning ? "exclamationmark.triangle.fill" : "checkmark.circle"
            )
            .font(.caption)
            .foregroundColor(warning ? .orange : .secondary)
            .accessibilityIdentifier("dashpay.tip.change")

            if let previous = ShieldedTipPresentation.previousRecipient(review.change) {
                labeled("Previously identity", previous.identityId.toBase58String())
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("dashpay.tip.change.previous.identity")
                labeled("Previously address", addressText(previous.address))
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("dashpay.tip.change.previous.address")
            }

            if review.unresolved {
                Label(ShieldedTipPresentation.unresolvedMessage, systemImage: "hourglass")
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("dashpay.tip.unresolved")
            }
        } header: {
            Text("Review")
        }
    }

    /// The exact fee the tip is sent at, or that the wallet chooses it.
    @ViewBuilder
    private func planRows(_ tip: ShieldedTipReviewed) -> some View {
        if case .failed(let reason) = flow.planning {
            Text("The exact fee could not be worked out: \(reason) You can still send the tip; the wallet then "
                + "chooses the fee.")
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("shieldedPlan.error")
        }
        ShieldedSpendPlanRows(
            plan: tip.plan,
            isPlanning: flow.planning == .running,
            problem: nil,
            onRefresh: { Task { await flow.plan() } })
            .disabled(flow.inputsLocked)
    }

    @ViewBuilder
    private var actionSection: some View {
        Section {
            if case .reviewFailed(let reason) = flow.phase {
                Text(reason)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("dashpay.tip.review.error")
            }

            if case .finished(let outcome) = flow.phase {
                outcomeView(outcome)
            }

            if flow.reviewed != nil, !flow.inputsLocked {
                Button {
                    Task {
                        await flow.send()
                        balanceReload += 1
                    }
                } label: {
                    Label("Send tip", systemImage: "paperplane.fill")
                        .fontWeight(.medium)
                }
                .disabled(!flow.canSend)
                .accessibilityIdentifier("dashpay.tip.send")
            } else if !flow.inputsLocked {
                Button {
                    Task { await flow.review() }
                } label: {
                    Label("Review", systemImage: "magnifyingglass")
                }
                .disabled(!flow.canReview)
                .accessibilityIdentifier("dashpay.tip.review")
            }

            if flow.offersShieldedSync {
                Button {
                    Task { await syncShielded() }
                } label: {
                    Label("Sync shielded now", systemImage: "arrow.triangle.2.circlepath")
                }
                .disabled(syncStatus == .checking || shieldedService.isSyncing)
                .accessibilityIdentifier("dashpay.tip.sync")
                if let text = syncStatus.text {
                    Text(text)
                        .font(.caption)
                        .foregroundColor(syncStatus.isFailure ? .red : .secondary)
                        .accessibilityIdentifier("dashpay.tip.sync.status")
                }
            }

            if flow.offersTipAgain {
                Button("Send another tip") { flow.tipAgain() }
                    .accessibilityIdentifier("dashpay.tip.tipAgain")
            }

            if flow.isBusy {
                HStack(spacing: 8) {
                    ProgressView()
                    Text(flow.phase == .reviewing ? "Reviewing…" : "Sending…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                .accessibilityIdentifier("dashpay.tip.busy")
            }
        }
    }

    @ViewBuilder
    private func outcomeView(_ outcome: ShieldedTipSendOutcome) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Label(outcome.title, systemImage: outcomeIcon(outcome))
                .font(.subheadline)
                .fontWeight(.medium)
                .foregroundColor(outcomeColor(outcome))
            Text(outcome.message)
                .font(.caption)
            if let detail = outcome.detail {
                Text(detail)
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier(outcome.identifier)
    }

    // MARK: Helpers

    private func labeled(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
                .font(.caption2)
                .foregroundColor(.secondary)
            Text(value)
                .font(.caption.monospaced())
                .textSelection(.enabled)
        }
        .accessibilityElement(children: .combine)
    }

    /// The address as the wallet renders it for the identity's network, or
    /// its hex when the wallet cannot render it there.
    private func addressText(_ address: Data) -> String {
        DashPayProfile.paymentAddressString(kind: .shielded, bytes: address, network: identity.network)
            ?? "\(address.toHexString()) (raw; not a shielded address on \(identity.network.displayName))"
    }

    private func outcomeIcon(_ outcome: ShieldedTipSendOutcome) -> String {
        switch outcome {
        case .submitted: return "checkmark.circle.fill"
        case .mayHaveGoneThrough: return "questionmark.circle.fill"
        case .earlierTipPending: return "hourglass"
        case .recipientMismatch: return "person.crop.circle.badge.exclamationmark"
        case .notSent: return "xmark.octagon.fill"
        }
    }

    private func outcomeColor(_ outcome: ShieldedTipSendOutcome) -> Color {
        switch outcome {
        case .submitted: return .green
        case .mayHaveGoneThrough, .earlierTipPending: return .orange
        case .recipientMismatch, .notSent: return .red
        }
    }

    /// The app's manual shielded sync; it syncs every bound wallet.
    private func syncShielded() async {
        syncStatus = .checking
        let outcome = await shieldedService.manualSync()
        syncStatus = .after(outcome)
    }
}

/// The shielded balance of `identity`'s own account, as the wallet reports
/// it, with a way to prove the account when it is not verified yet. Read
/// again when a shielded sync of the identity's wallet ends, when
/// `reloadToken` changes and after a prepare. Every read goes through
/// `readUntilSettled`, run by the one `.task(id:)`: a newer trigger cancels
/// the task, a cancelled task applies nothing, and only the latest read
/// (`ShieldedTipBalanceState.beginRead`) may apply its result or schedule a
/// retry.
struct ShieldedTipBalanceRow: View {
    let identity: PersistentIdentity
    var reloadToken: Int = 0
    var title = "Shielded balance"
    /// By which a test finds the balance, and the start of what stands with it.
    var identifier = "dashpay.tip.balance"
    /// Called with the balance the row shows, nil while it shows none.
    var onShown: (ShieldedIdentityBalance?) -> Void = { _ in }

    @EnvironmentObject private var walletManager: PlatformWalletManager

    @State private var state = ShieldedTipBalanceState()
    @State private var syncs = 0
    @State private var prepares = 0
    @State private var preparing = false
    @State private var prepareError: String?

    private struct ReadInputs: Equatable {
        let reload: Int
        let syncs: Int
        let prepares: Int
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .font(.caption2)
                .foregroundColor(.secondary)
            Text(state.text)
                .font(.caption)
                .foregroundColor(state.isFailure ? .red : .primary)
                .accessibilityIdentifier(identifier)
            if let busyText = state.busyText {
                Text(busyText)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("\(identifier).busy")
            }
            if state.offersPrepare {
                Button {
                    Task { await prepare() }
                } label: {
                    HStack(spacing: 8) {
                        if preparing { ProgressView() }
                        Text("Prepare this identity's shielded account")
                    }
                }
                .buttonStyle(.borderless)
                .disabled(preparing)
                .accessibilityIdentifier("\(identifier).prepare")
            }
            if let prepareError {
                Text(prepareError)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("\(identifier).prepareError")
            }
        }
        .task(id: ReadInputs(reload: reloadToken, syncs: syncs, prepares: prepares)) {
            await readUntilSettled()
        }
        .onChange(of: state.shown) { _, shown in
            if case .balance(let balance) = shown { onShown(balance) } else { onShown(nil) }
        }
        .onReceive(walletManager.$lastShieldedSyncEvent) { event in
            guard let walletId = identity.wallet?.walletId,
                  ShieldedSyncEventScope.covers(event, walletId: walletId) else { return }
            syncs += 1
        }
    }

    private func fetch() async -> Result<ShieldedIdentityBalance, Error> {
        guard let walletId = identity.wallet?.walletId else {
            return .failure(PlatformWalletError.identityNotFound(
                "This identity has no wallet on this device."))
        }
        do {
            return .success(try await walletManager.shieldedIdentityBalance(
                walletId: walletId, identityId: identity.identityId))
        } catch {
            return .failure(error)
        }
    }

    /// Read, and while the latest read asks for it, read again after its
    /// pause. Stops when the task is cancelled or a newer read started.
    private func readUntilSettled() async {
        while !Task.isCancelled {
            let request = state.beginRead()
            let result = await fetch()
            guard !Task.isCancelled else { return }
            guard state.apply(result, for: request), let delay = state.retryDelay else { return }
            do {
                try await Task.sleep(for: delay)
            } catch {
                return
            }
        }
    }

    /// Prove the identity's shielded account with the seed for this session
    /// (`prepareShieldedIdentityAddress`), then read the balance again
    /// through the row's one read task.
    private func prepare() async {
        guard let walletId = identity.wallet?.walletId else { return }
        preparing = true
        prepareError = nil
        defer { preparing = false }
        do {
            _ = try await walletManager.prepareShieldedIdentityAddress(
                walletId: walletId,
                identityId: identity.identityId,
                resolver: MnemonicResolver()
            )
            // Keeps Prepare off until a fresh read that is not busy applies.
            state.prepareSucceeded()
        } catch {
            prepareError = "Couldn't prepare the shielded account: \(error.localizedDescription)"
        }
        prepares += 1
    }
}
