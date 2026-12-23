import SwiftUI
import SwiftData
import SwiftDashSDK

/// Form for moving part of an identity's token balance into the token's
/// shielded pool (`PlatformWalletManager.shieldedTokenShieldFromIdentity`).
///
/// Rust decides everything: whether the token has a shielded pool (asked up
/// front with `shieldedTokenPurchaseAvailability`, which reads the same token
/// configuration the shield checks), which key signs, whether the identity
/// holds the credits for the fee, and whether an earlier shield is still
/// unsettled. This view only collects the amount, calls the wrapper and
/// shows what came back. The note always goes to the default address of the
/// identity's wallet's shielded account 0.
struct TokenShieldActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity
    /// Balance the parent screen already fetched for this token, when it
    /// has one; the `PersistentTokenBalance` row otherwise.
    var initialBalance: UInt64? = nil

    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var appState: AppState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    /// Rust's answer to whether this token has a shielded pool. `.failed`
    /// when the question itself could not be asked.
    private enum PoolState: Equatable {
        case loading
        case loaded(PlatformWalletManager.ShieldedTokenPurchaseAvailability)
        case failed
    }

    @State private var poolState: PoolState = .loading
    @State private var amountText: String = ""
    @State private var isSubmitting: Bool = false
    @State private var submitError: AlertMessage?
    /// Message shown after a shield returns without a refusal; dismissing
    /// it closes the form.
    @State private var outcome: AlertMessage?
    /// Generation counter so a late result from a previous `submit()` can't
    /// write back to a re-entered view instance.
    @State private var submitGeneration: Int = 0

    private struct AlertMessage: Identifiable {
        let id = UUID()
        let message: String
    }

    var body: some View {
        Form {
            Section("Token") {
                LabeledContent("Token", value: token.displayName)
                LabeledContent("Balance", value: balanceDisplay)
            }

            switch poolState {
            case .loading:
                Section {
                    Text("Checking whether this token has a shielded pool…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .loaded(.noShieldedPool):
                Section {
                    Text("This token has no shielded pool, so its balance can't be shielded.")
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                        .accessibilityIdentifier("tokenShield.unavailable")
                }
            case .loaded(.configurationUnreadable), .failed:
                Section {
                    Text("Couldn't read this token's configuration, so shielding isn't offered.")
                        .font(.subheadline)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("tokenShield.unavailable")
                    Button("Retry") {
                        Task { await loadPoolState() }
                    }
                }
            case .loaded(.available):
                shieldForm
            }
        }
        .navigationTitle("Shield")
        .navigationBarTitleDisplayMode(.inline)
        .task { await loadPoolState() }
        .alert(item: $submitError) { msg in
            Alert(
                title: Text("Shield failed"),
                message: Text(msg.message),
                dismissButton: .default(Text("OK"))
            )
        }
        .alert(item: $outcome) { msg in
            Alert(
                title: Text("Shield"),
                message: Text(msg.message),
                dismissButton: .default(Text("OK")) { dismiss() }
            )
        }
    }

    @ViewBuilder
    private var shieldForm: some View {
        Section {
            Text("Moves tokens from this identity's balance into the token's shielded pool, as a note to this wallet's own shielded address. The identity pays the fee in credits.")
                .font(.subheadline)
        }

        Section("Amount") {
            TextField("Amount", text: $amountText)
                .keyboardType(.decimalPad)
                .accessibilityIdentifier("tokenShield.amount")
            if let amount = parsedAmount, let balance = knownBalance, amount > balance {
                Text("Amount exceeds your balance.")
                    .font(.caption)
                    .foregroundColor(.red)
            }
            if knownBalance == nil {
                Text("This identity's balance of the token isn't known here, so the amount isn't checked against it. Platform refuses a shield above the balance.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }

        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView().controlSize(.small)
                        Text("Proving and submitting…")
                    } else {
                        Text("Shield")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .disabled(!canSubmit || isSubmitting)
            .accessibilityIdentifier("tokenShield.submit")
        }
    }

    // MARK: - Derived state

    /// The identity's balance of the token as this screen knows it: `nil`
    /// when the parent fetched none and no local row holds one, which is
    /// not a balance of zero.
    private var knownBalance: UInt64? {
        initialBalance ?? matchingBalance?.unsignedBalance
    }

    private var balanceDisplay: String {
        if let initialBalance {
            return formatTokenAmount(initialBalance, decimals: token.decimals)
        }
        return matchingBalance?.displayBalance ?? "Unavailable"
    }

    /// Whether `amount` may be sent: positive, and within the balance when
    /// one is known. Platform decides for an unknown balance.
    private func isWithinBalance(_ amount: UInt64) -> Bool {
        guard amount > 0 else { return false }
        guard let balance = knownBalance else { return true }
        return amount <= balance
    }

    private var matchingBalance: PersistentTokenBalance? {
        identity.tokenBalances.first { $0.token?.id == token.id }
    }

    /// The typed amount scaled from display units to the token's smallest
    /// unit.
    private var parsedAmount: UInt64? {
        parseTokenAmount(amountText, decimals: token.decimals)
    }

    private var canSubmit: Bool {
        guard let amount = parsedAmount, isWithinBalance(amount) else {
            return false
        }
        return identity.wallet?.walletId != nil
    }

    // MARK: - Pool availability

    /// Ask Rust whether this token has a shielded pool.
    private func loadPoolState() async {
        poolState = .loading
        guard let position = UInt16(exactly: token.position) else {
            poolState = .loaded(.configurationUnreadable)
            return
        }
        do {
            let availability = try await walletManager.shieldedTokenPurchaseAvailability(
                contractId: token.contractId,
                tokenPosition: position
            )
            poolState = .loaded(availability)
        } catch {
            poolState = .failed
        }
    }

    // MARK: - Submit

    private func submit() {
        guard let walletId = identity.wallet?.walletId else {
            submitError = .init(message: "This identity is not linked to a loaded wallet.")
            return
        }
        guard let amount = parsedAmount, isWithinBalance(amount) else {
            submitError = .init(message: "Amount is invalid or exceeds your balance.")
            return
        }
        guard let position = UInt16(exactly: token.position) else {
            submitError = .init(message: "Invalid token position.")
            return
        }

        isSubmitting = true
        submitGeneration &+= 1
        let gen = submitGeneration
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        let identityId = identity.identityId
        let contractId = token.contractId
        let tokenRelationshipKey = token.id
        let manager = walletManager

        Task {
            do {
                let newBalance = try await manager.shieldedTokenShieldFromIdentity(
                    walletId: walletId,
                    shieldedAccount: 0,
                    identityId: identityId,
                    dataContractId: contractId,
                    tokenContractPosition: position,
                    amount: amount,
                    identitySigner: signer
                )
                await self.persistBalance(
                    newBalance,
                    identityId: identityId,
                    contractId: contractId,
                    tokenPosition: position,
                    tokenRelationshipKey: tokenRelationshipKey
                )
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    self.outcome = .init(message: "Shield submitted. Wallet > Shielded Tokens shows the note after a shielded sync.")
                }
            } catch let unconfirmed as PlatformWalletError
                where SendViewModel.mayHaveGoneThrough(unconfirmed) {
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    self.outcome = .init(message: "The shield may have gone through. Run a shielded sync and check the token's balances before shielding again.")
                }
            } catch {
                // Every other refusal, an earlier shield still unsettled
                // included, carries Rust's reason.
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.submitError = .init(message: error.localizedDescription)
                    self.isSubmitting = false
                }
            }
        }
    }

    /// Persist the identity's token balance the shield's result proof
    /// showed, so the balance surfaces update without a follow-up query.
    /// Best-effort: the periodic balance sync is the backstop.
    @MainActor
    private func persistBalance(
        _ balance: UInt64,
        identityId: Data,
        contractId: Data,
        tokenPosition: UInt16,
        tokenRelationshipKey: Data
    ) async {
        guard let sdk = appState.sdk else { return }
        do {
            try sdk.persistProvenTokenBalances(
                contractId: contractId,
                tokenPosition: tokenPosition,
                tokenRelationshipKey: tokenRelationshipKey,
                balances: [identityId: balance],
                in: modelContext
            )
        } catch {
            print("⚠️ Post-shield balance persist failed: \(error)")
        }
    }
}
