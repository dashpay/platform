import SwiftUI
import SwiftData
import SwiftDashSDK

/// The two fee pots of a contract: the balance of each and its last explicit
/// claim, and, for an identity of a loaded wallet that may claim a pot, a
/// button that pays it out (state transition type 25, protocol version 14).
///
/// Who may claim which pot is Rust's answer
/// (`ManagedPlatformWallet.contractFeeClaimEligibility`), asked of each loaded
/// wallet on the current network; this view shows a claim button for exactly
/// the identities it names. The claim is signed on the Rust side through the
/// `KeychainSigner`. Whether the pot was already paid out this epoch and how
/// it is split are Platform's: a refusal is shown with its consensus code,
/// and a claim that went through shows the proved result Rust returns.
struct ContractFeePotsSection: View {
    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Query private var identities: [PersistentIdentity]
    /// The contract and the connection it was opened on: this screen reads
    /// only through that connection, and the hub hides it once replaced.
    let scope: ModerationScope
    private var contractId: String { scope.contractId }

    @StateObject private var loader = ModerationSingleLoader<ContractFeePots?>()
    private var load: ModerationLoad<ContractFeePots?> { loader.load }

    /// Who may claim, who is picked, and the claim being sent or sent last.
    @State private var claims = FeePotClaims()

    var body: some View {
        Section {
            switch load {
            case .idle, .loading:
                ModerationMessageRow(
                    kind: .loading,
                    text: "Loading fee pots…",
                    identifier: "contractModeration.feePots.loading"
                )
            case .failed(let message):
                ModerationMessageRow(
                    kind: .error,
                    text: message,
                    identifier: "contractModeration.feePots.error"
                )
            case .loaded(nil):
                ModerationMessageRow(
                    kind: .empty,
                    text: "No answer for this contract.",
                    identifier: "contractModeration.feePots.empty"
                )
            case .loaded(let pots?):
                FeePotRow(title: "Owner Pot", pot: pots.owner)
                    .accessibilityIdentifier("contractModeration.feePots.owner")
                claimControls(for: .owner)
                FeePotRow(title: "Moderators Pot", pot: pots.moderators)
                    .accessibilityIdentifier("contractModeration.feePots.moderators")
                if let moderatorsPotTeam = claims.eligibility.moderatorsPotTeam {
                    ModerationFieldRow(label: "Moderators pot team", value: moderatorsPotTeam.title)
                        .accessibilityIdentifier("contractModeration.feePots.moderatorsTeam")
                }
                claimControls(for: .moderators)
            }
            if let eligibilityError = claims.eligibility.errorText {
                ModerationMessageRow(
                    kind: .error,
                    text: "Could not ask who may claim: \(eligibilityError)",
                    identifier: "contractModeration.feePots.eligibilityError"
                )
            }
            if let attemptedAs = claims.attemptedAs {
                ModerationFieldRow(
                    label: "Last claim attempted",
                    value: "\(attemptedAs.pot.title) as \(claimantLabel(attemptedAs, among: claims.claimants(of: attemptedAs.pot)))"
                )
                .accessibilityIdentifier("contractModeration.feePots.attemptedAs")
            }
            if let claimError = claims.errorText {
                ModerationMessageRow(
                    kind: .error,
                    text: claimError,
                    identifier: "contractModeration.feePots.claimError"
                )
            }
            if let claimResult = claims.result {
                FeeClaimResultView(result: claimResult, label: label(forIdentity:))
                    .accessibilityIdentifier("contractModeration.feePots.claimResult")
            }
            Button("Reload") {
                Task { await reloadAll() }
            }
            .disabled(isLoading || claims.sending != nil)
            .accessibilityIdentifier("contractModeration.feePots.reload")
        } header: {
            Text("Fee Pots")
        } footer: {
            Text("Each pot's balance from the contract's document action fees. The last claim is the last explicit claim, at most one per epoch; a membership change of an elected team can also pay out the moderators pot without changing it. A claim button shows for each identity of a loaded wallet that may claim the pot; Platform refuses a pot already paid out this epoch or too small to pay everyone a credit.")
        }
        // Runs again whenever the section appears, as when the "Claim as" list
        // closes: the pots are read again, and only another contract or
        // connection drops the pick and the last claim
        .task(id: scope) {
            claims.show(scope)
            await reloadAll()
        }
        // A replaced SDK: drop what was read through the old one and read
        // nothing through the new one; the hub's gate shows the notice instead
        .onChange(of: appState.sdkGeneration) { _, _ in
            loader.clear()
            claims.clear()
        }
    }

    // MARK: - Claim controls

    @ViewBuilder
    private func claimControls(for pot: ContractFeePot) -> some View {
        let claimants = claims.claimants(of: pot)
        // The button's text, the amount owed and the signer are this one
        // claimant's, also when the list changes before the tap
        if let claimant = claims.claimant(of: pot) {
            if claimants.count > 1 {
                Picker("Claim as", selection: claimantBinding(for: pot, shown: claimant)) {
                    ForEach(claimants) { claimant in
                        Text(claimantLabel(claimant, among: claimants))
                            .tag(claimant.id)
                    }
                }
                .accessibleFormPicker("contractModeration.feePots.claimant.\(pot.rawValue)")
                .disabled(claims.sending != nil)
            }
            Button {
                claim(as: claimant)
            } label: {
                HStack {
                    if claims.sending == claimant {
                        ProgressView()
                            .controlSize(.small)
                        Text("Claiming…")
                    } else {
                        Text("Claim \(pot.title) as \(claimantLabel(claimant, among: claimants))")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .disabled(claims.sending != nil)
            .accessibilityIdentifier("contractModeration.feePots.claim.\(pot.rawValue)")
            // A contract with fee shares: the claim pays the claimant's own
            // holding, and Rust says how much that is now.
            if let owed = claimant.feeShareOwed {
                ModerationFieldRow(label: "The claimant's holding is owed (credits)", value: "\(owed)")
                    .accessibilityIdentifier("contractModeration.feePots.feeShareOwed")
            }
        }
    }

    private func claimantBinding(for pot: ContractFeePot, shown: FeePotClaimant) -> Binding<String> {
        Binding(get: { shown.id }, set: { claims.pick($0, for: pot) })
    }

    /// A claimant's label in the picker and on the button: the identity, and
    /// the wallet it is claimed through when another wallet also holds it.
    private func claimantLabel(_ claimant: FeePotClaimant, among potClaimants: [FeePotClaimant]) -> String {
        let name = label(forIdentity: claimant.identityIdBase58)
        let heldTwice = potClaimants.contains {
            $0.identityIdBase58 == claimant.identityIdBase58 && $0.walletId != claimant.walletId
        }
        guard heldTwice else { return name }
        return "\(name) (wallet \(claimant.walletId.prefix(4).map { String(format: "%02x", $0) }.joined()))"
    }

    /// The alias of a local identity, or its base58 id.
    private func label(forIdentity base58: String) -> String {
        identities.first { $0.identityIdBase58 == base58 }?.alias ?? base58
    }

    private var isLoading: Bool {
        if case .loading = load { return true }
        return false
    }

    // MARK: - Reads

    private func reloadAll() async {
        await reload()
        await reloadEligibility()
    }

    private func reload() async {
        guard let connection = appState.moderationConnection(in: scope) else {
            loader.fail("SDK not initialized")
            return
        }
        let sdk = connection.sdk
        let appState = appState
        let contractId = contractId
        await loader.reload(
            { try await sdk.contractFeePots(contractId: contractId) },
            connectionIsCurrent: { appState.isCurrent(connection) }
        )
    }

    /// Ask every loaded wallet on the current network which of its
    /// identities may claim which pot, and keep the identities named. A
    /// wallet whose answer fails is skipped and its error shown; the others'
    /// answers stand. When every wallet fails nothing is offered.
    private func reloadEligibility() async {
        guard let question = claims.ask(about: scope) else { return }
        guard appState.moderationConnection(in: scope) != nil,
              let contractIdBytes = Data.identifier(fromBase58: contractId) else {
            claims.answer(question, FeePotEligibility())
            return
        }
        let network = appState.currentNetwork
        let walletIds = Set(
            identities
                .filter { $0.network == network }
                .compactMap { $0.wallet?.walletId }
        )
        var eligibility = FeePotEligibility()
        var failures: [String] = []
        for walletId in walletIds.sorted(by: { $0.lexicographicallyPrecedes($1) }) {
            // A wallet that is not loaded is not asked. The Moderate section
            // shows the note for it, so this only logs the skip.
            guard let wallet = walletManager.wallet(for: walletId) else {
                SDKLogger.event(
                    "contract_fee_claim_eligibility_wallet_not_loaded",
                    category: .lifecycle,
                    severity: .warning,
                    fields: [
                        "wallet_reference": .reference(walletId),
                        "contract_reference": .keyedReference(contractIdBytes),
                    ]
                )
                continue
            }
            do {
                eligibility.add(
                    try await wallet.contractFeeClaimEligibility(contractId: contractIdBytes),
                    of: walletId
                )
            } catch {
                failures.append(error.localizedDescription)
            }
        }
        if !failures.isEmpty {
            eligibility.errorText = Array(Set(failures)).sorted().joined(separator: "; ")
        }
        claims.answer(question, eligibility)
    }

    // MARK: - Claim

    private func claim(as claimant: FeePotClaimant) {
        guard let wallet = walletManager.wallet(for: claimant.walletId),
              let claimantId = Data.identifier(fromBase58: claimant.identityIdBase58),
              let contractIdBytes = Data.identifier(fromBase58: contractId) else {
            claims.refuse(claimant, DocumentActionError.noWallet.localizedDescription)
            return
        }
        guard let claim = claims.begin(claimant) else { return }
        // Fresh `KeychainSigner` per claim, as `CreateDocumentView` does.
        let signer = KeychainSigner(modelContainer: modelContext.container, network: appState.currentNetwork)
        Task {
            var result: ClaimedContractFees?
            var errorText: String?
            do {
                result = try await wallet.claimContractFees(
                    claimantIdentityId: claimantId,
                    contractId: contractIdBytes,
                    pot: claimant.pot,
                    signer: signer
                )
            } catch let error as PlatformWalletError {
                if let consensus = error.consensusError {
                    errorText = "Platform refused the claim (consensus code \(consensus.code)): \(error.localizedDescription)"
                } else {
                    errorText = error.localizedDescription
                }
            } catch {
                errorText = error.localizedDescription
            }
            guard claims.finish(claim, result: result, errorText: errorText) else { return }
            await reloadAll()
        }
    }
}

private extension ContractFeePot {
    var title: String {
        switch self {
        case .owner: return "Owner Pot"
        case .moderators: return "Moderators Pot"
        }
    }
}

private extension ContractModeratorsPotTeam {
    var title: String {
        switch self {
        case .noModeration: return "None (no moderation declared)"
        case .declared: return "The declared team"
        case .electedInterim: return "The interim team (no charter seated)"
        case .electedSeated: return "The seated team (leader and active members)"
        }
    }
}

/// One pot: its balance and, once it was claimed, the last explicit claim.
private struct FeePotRow: View {
    let title: String
    let pot: ContractFeePotState

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .font(.headline)
            ModerationFieldRow(label: "Balance (credits)", value: "\(pot.credits)")
            if let epoch = pot.lastClaimEpoch {
                ModerationFieldRow(label: "Last claim epoch", value: "\(epoch)")
                if let timeMs = pot.lastClaimTimeMs {
                    ModerationFieldRow(label: "Last claim time", value: moderationDate(ms: timeMs))
                }
                if let claimant = pot.lastClaimantId {
                    ModerationFieldRow(label: "Last claimant", value: claimant, monospaced: true)
                }
            } else {
                Text("Never claimed")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}

/// A claim as its proof showed it: the pot it left and the balances it paid.
private struct FeeClaimResultView: View {
    let result: ClaimedContractFees
    let label: (String) -> String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            // A shared owner pot: the proof shows the state, and `payout`
            // below says what the wait established about a payment.
            Label(
                result.sharedOwnerPot == nil ? "\(result.pot.title) claimed" : "Claim proved",
                systemImage: "checkmark.seal.fill"
            )
                .foregroundColor(.green)
                .font(.headline)
            ModerationFieldRow(label: "Left in the pot (credits)", value: "\(result.potAfterClaim.credits)")
            if let epoch = result.potAfterClaim.lastClaimEpoch {
                ModerationFieldRow(label: "Last claim epoch", value: "\(epoch)")
            }
            if let claimant = result.potAfterClaim.lastClaimantId {
                ModerationFieldRow(label: "Last claimant", value: label(claimant), monospaced: true)
            }
            ForEach(result.balances, id: \.identityId) { entry in
                ModerationFieldRow(
                    label: "Balance of \(label(entry.identityId))",
                    value: "\(entry.balance)",
                    monospaced: true
                )
            }
            // The owner pot of a contract with fee shares: the claim paid the
            // claimant's holding, and the proof names no amount paid.
            if let shared = result.sharedOwnerPot {
                ModerationFieldRow(label: "Payout", value: shared.payout.title)
                if let holding = shared.holding {
                    ModerationFieldRow(label: "Claimant's shares", value: "\(holding.shares)")
                } else {
                    ModerationFieldRow(label: "Claimant's holding", value: "none")
                }
                ModerationFieldRow(label: "Owed now (credits)", value: "\(shared.owed)")
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}
