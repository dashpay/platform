import SwiftData
import SwiftDashSDK
import SwiftUI

/// Tops up an identity of anybody from a wallet's Core balance, through a new
/// asset lock that records whom it pays before it is sent. The identity is not
/// added to the wallet. A top-up that is interrupted is finished from Unfinished
/// Top-Ups on the Identities tab, never with a new lock.
struct TopUpExternalIdentityView: View {
    let network: Network

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var appState: AppState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @Query private var wallets: [PersistentWallet]
    @Query private var identities: [PersistentIdentity]

    @StateObject private var model = ExternalIdentityTopUp()
    @State private var source: Source?
    @State private var recipient: RecipientSelection?
    @State private var amount = ""
    @State private var maxFee = ""
    @State private var problem: String?

    /// A Core account that can pay.
    private struct Source: Hashable {
        let walletId: Data
        let accountIndex: UInt32
    }

    init(network: Network) {
        self.network = network
        let raw = network.rawValue
        _wallets = Query(
            filter: #Predicate<PersistentWallet> { $0.networkRaw == raw }, sort: \PersistentWallet.createdAt)
        _identities = Query(filter: PersistentIdentity.predicate(network: network))
    }

    var body: some View {
        NavigationStack {
            Form { content }
                .navigationTitle("Top Up Any Identity")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Close") { dismiss() }
                            .disabled(model.phase == .running)
                            .accessibilityIdentifier("topUpExternal.close")
                    }
                }
                .interactiveDismissDisabled(model.phase == .running)
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.phase {
        case .done(let newBalance):
            doneSection(newBalance)
        case .refused(let request, let refusal):
            Section {
                UnfinishedLockWarningView(
                    refusal: refusal, manager: walletManager, identityLabel: identityLabel,
                    actions: warningActions(request, refusal))
            }
            problemSection
        case .editing, .running, .failed:
            form
        }
    }

    // MARK: - Form

    @ViewBuilder
    private var form: some View {
        Group {
            sourceSection
            if let wallet = sourceWallet {
                Section {
                    RecipientPickerView(
                        selection: $recipient, wallet: wallet, network: network,
                        pasteIdentifier: "topUpExternal.identityId")
                } header: {
                    Text("Identity to Top Up")
                } footer: {
                    Text("Anybody's identity. It is not added to this wallet, and the credits cannot be taken back.")
                }
            }
            amountSection
        }
        .disabled(model.phase == .running)
        if case .failed(let failure) = model.phase {
            failureSection(failure)
        }
        problemSection
        Section {
            Button(action: submit) {
                HStack {
                    if model.phase == .running { ProgressView().controlSize(.small) }
                    Text(model.phase == .running ? "Topping up… This can take a few minutes." : "Top Up")
                }
                .frame(maxWidth: .infinity)
            }
            .disabled(request == nil || !model.canStart)
            .accessibilityIdentifier("topUpExternal.submit")
        }
    }

    private var sourceSection: some View {
        Section {
            let sources = sources
            if sources.isEmpty {
                Text("No wallet on this network has a spendable Core balance.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("topUpExternal.noSource")
            } else {
                Picker("Pay from", selection: $source) {
                    Text("Select…").tag(Source?.none)
                    ForEach(sources, id: \.source) { option in
                        Text(option.label).tag(Optional(option.source))
                    }
                }
                .accessibilityIdentifier("topUpExternal.source")
                .onAppear { if source == nil { source = sources.first?.source } }
            }
        } header: {
            Text("Core Balance")
        }
    }

    private var amountSection: some View {
        Section {
            field("Amount", text: $amount, identifier: "topUpExternal.amount")
            field("Highest Core fee (optional)", text: $maxFee, identifier: "topUpExternal.maxFee")
        } header: {
            Text("Amount")
        } footer: {
            Text("The amount is locked on Core and becomes credits, less Platform's fee. The Core fee is paid on "
                + "top. With a highest Core fee, a lock that would pay more is refused before it is sent.")
        }
    }

    private func field(_ title: String, text: Binding<String>, identifier: String) -> some View {
        HStack {
            TextField(title, text: text)
                .keyboardType(.decimalPad)
                .accessibilityIdentifier(identifier)
            Text("DASH")
                .foregroundColor(.secondary)
        }
    }

    // MARK: - Results

    private func doneSection(_ newBalance: UInt64) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 6) {
                Label("Top-up complete", systemImage: "checkmark.seal.fill")
                    .foregroundColor(.green)
                    .font(.headline)
                Text("The identity's balance is now \(formatCreditsAsDash(newBalance)).")
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("topUpExternal.result")
        }
    }

    private func failureSection(_ failure: PaymentFailure) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 6) {
                Label(failure.title, systemImage: failure.mark.icon)
                    .foregroundColor(failure.mark.tint)
                    .font(.headline)
                Text(failure.message)
                    .font(.callout)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("topUpExternal.result")
            if failure.heldLock != nil {
                Text("Finish it under Unfinished Top-Ups on the Identities tab.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            ReleasePaymentHoldButton(failure: failure) { model.release() }
        }
    }

    @ViewBuilder
    private var problemSection: some View {
        if let problem {
            Section {
                Text(problem)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("topUpExternal.problem")
            }
        }
    }

    // MARK: - Derived

    /// Every BIP44 account with a confirmed balance, over the network's wallets.
    private var sources: [(source: Source, label: String)] {
        wallets.flatMap { wallet in
            walletManager.accountBalances(for: wallet.walletId)
                .filter { $0.typeTag == 0 && $0.standardTag == 0 && $0.confirmed > 0 }
                .sorted { $0.index < $1.index }
                .map { account in
                    (Source(walletId: wallet.walletId, accountIndex: account.index),
                     "\(wallet.label) #\(account.index): \(formatTokenAmount(account.confirmed, decimals: 8)) DASH")
                }
        }
    }

    private var sourceWallet: ManagedPlatformWallet? {
        source.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    private var request: ExternalTopUpRequest? {
        ExternalTopUpRequest(
            identityId: recipient?.identityId, amount: amount, accountIndex: source?.accountIndex, maxFee: maxFee)
    }

    private func identityLabel(for identityId: Data) -> String {
        identities.first { $0.identityId == identityId }?.displayName ?? shortIdentityId(identityId)
    }

    // MARK: - Actions

    private func submit() {
        Keyboard.close()
        problem = nil
        guard let request, let wallet = sourceWallet else { return }
        // A voter identity holds only a voting key: what it gets could not be spent.
        do {
            if try PersistentIdentity.isKnownVotingOnlyIdentity(
                request.identityId, on: network, in: modelContext) {
                problem = PersistentIdentity.votingOnlyRecipientMessage
                return
            }
        } catch {
            problem = "The recipient could not be checked: \(error.localizedDescription)"
            return
        }
        Task { await topUp(request, from: wallet) }
    }

    private func topUp(_ request: ExternalTopUpRequest, from wallet: ManagedPlatformWallet) async {
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: appState.isRebuildingSdk) {
            problem = refusal
            return
        }
        let topUps = walletManager.identityTopUpCoordinator
        await model.topUp(request, walletId: wallet.walletId) {
            // Listed as running, so the Identities tab does not offer to resume
            // the lock this builds meanwhile.
            try await topUps.run(.newLock(walletId: wallet.walletId, identityId: request.identityId)) {
                try await wallet.topUpExternalIdentityWithFunding(
                    identityId: request.identityId,
                    amountDuffs: request.amountDuffs,
                    accountIndex: request.accountIndex,
                    maxFeeDuffs: request.maxFeeDuffs,
                    // The wallet stores the lock with its recipient, and the
                    // Identities tab lists it: nothing else is kept here.
                    onAssetLockBuilt: { _ in })
            }
        }
    }

    private func warningActions(
        _ request: ExternalTopUpRequest, _ refusal: UnfinishedLockRefusal
    ) -> UnfinishedLockWarningView.Actions? {
        guard let wallet = walletManager.wallet(for: refusal.walletId) else { return nil }
        let topUps = walletManager.identityTopUpCoordinator
        return .init(
            resume: { row in
                Task {
                    if let refusal = AppState.fundingRefusal(isRebuildingSdk: appState.isRebuildingSdk) {
                        problem = refusal
                        return
                    }
                    problem = await model.resume {
                        try await topUps.run(.resume(row.id)) {
                            try await wallet.resumeTopUpToRecordedRecipient(
                                outPointTxid: row.lock.outPoint.txid, outPointVout: row.lock.outPoint.vout)
                        }.newBalance
                    }
                }
            },
            payAnyway: { shownAsFinished in
                try await UnfinishedLockRefusal.acknowledge(
                    refusal.outPoints, shownAsFinished: shownAsFinished,
                    with: wallet.acknowledgeUnfinishedAssetLock(outPoint:))
                problem = nil
                await topUp(request, from: wallet)
            })
    }
}
