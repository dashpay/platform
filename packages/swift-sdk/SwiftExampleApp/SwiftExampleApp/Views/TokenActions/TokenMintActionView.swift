import SwiftUI
import SwiftData
import SwiftDashSDK

/// Form for minting tokens.
///
/// Inputs: amount, optional recipient (defaults to self), optional
/// public note. Validates `amount > 0` and — when the token has a
/// `maxSupply` configured — that `amount <= maxSupply`. The screen
/// surfaces a group-action banner whenever the caller's authorization
/// to mint is gated on a `MainGroup` / `Group:<position>` rule, in
/// which case the submission is sent as a group-action proposal
/// (`GroupActionMode.propose`).
///
/// **Destination.** When Rust reports the token has a shielded pool, the
/// form offers a second destination: **Shielded pool** mints the amount
/// straight into the pool as a note to this wallet's own shielded address
/// (`walletManager.shieldedTokenMintToPoolFromIdentity`, a batch carrying
/// `TokenTransition::MintToPool`), leaving every identity's token balance as
/// it was. Rust checks that this identity may mint into the pool by itself,
/// picks the key, checks the credits and keeps the record of a mint whose
/// outcome is unknown; this view only passes the amount and the note on. The
/// choice is not offered for a mint that takes a group action or goes to a
/// fixed destination, which the pool mint does not cover.
struct TokenMintActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var appState: AppState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @State private var amountText: String = ""
    @State private var publicNote: String = ""
    @State private var mintToSelf: Bool = true
    @State private var recipient: RecipientSelection?
    @State private var isSubmitting: Bool = false
    @State private var formAlert: AlertMessage?
    /// Generation counter so a late `MainActor.run` from a previous
    /// `submit()` Task can't write back to a re-entered view instance
    /// after the user pops + repushes mid-broadcast.
    @State private var submitGeneration: Int = 0

    /// Where the minted tokens go.
    private enum MintDestination: String, CaseIterable, Identifiable {
        case identityBalance = "Identity balance"
        case shieldedPool = "Shielded pool"

        var id: String { rawValue }
    }

    @State private var destination: MintDestination = .identityBalance

    /// Rust's answer on whether the token has a shielded pool, read from its
    /// verified configuration; `failed` when the query itself threw.
    private enum PoolState: Equatable {
        case loading
        case loaded(PlatformWalletManager.ShieldedTokenPurchaseAvailability)
        case failed
    }

    @State private var poolState: PoolState = .loading

    /// The form's one alert. A refusal ("Mint failed") leaves the form open;
    /// the outcome of a mint into the pool closes it on OK. One state and one
    /// `.alert`: of two `.alert(item:)` on the same view only the last
    /// presents.
    private struct AlertMessage: Identifiable {
        let id = UUID()
        var title = "Mint failed"
        let message: String
        var closesForm = false

        static func poolOutcome(_ message: String) -> AlertMessage {
            AlertMessage(title: "Mint to shielded pool", message: message, closesForm: true)
        }
    }

    var body: some View {
        Form {
            Section("Token") {
                LabeledContent("Token", value: token.displayName)
                if let maxSupplyRaw = parsedMaxSupply {
                    LabeledContent(
                        "Max supply",
                        value: formatTokenAmount(maxSupplyRaw, decimals: token.decimals)
                    )
                }
            }

            if !token.mintingAllowChoosingDestination {
                Section {
                    Label(
                        "This token does not allow choosing a mint destination — tokens are issued to the configured recipient.",
                        systemImage: "info.circle"
                    )
                    .font(.subheadline)
                    .foregroundColor(.secondary)
                }
            }

            if destination == .identityBalance, let groupPosition = inferredGroupPosition {
                Section("Group action") {
                    Label(
                        "This mint requires a group action.",
                        systemImage: "person.3.fill"
                    )
                    .font(.subheadline)
                    LabeledContent("Group position", value: "\(groupPosition)")
                    Text(
                        "Submitting will propose a new group action. Other group members "
                        + "must sign before it broadcasts."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                }
            }

            Section("Destination") {
                if poolChoiceOffered {
                    Picker("Destination", selection: $destination) {
                        ForEach(MintDestination.allCases) { choice in
                            Text(choice.rawValue).tag(choice)
                        }
                    }
                    .pickerStyle(.segmented)
                    .disabled(isSubmitting)
                    .accessibilityIdentifier("tokenMint.destination")
                    if destination == .shieldedPool {
                        Text("The new tokens go to this wallet's own address in the token's shielded pool, not to an identity's token balance. This identity pays the fee in credits. They appear in Wallet > Shielded Tokens after a shielded sync.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("tokenMint.toPoolNote")
                        if inferredGroupPosition != nil {
                            Text("This token's mint rule names a group. A mint into the pool is sent by this identity alone, with no group action, so it goes out only if this identity's power meets the group's threshold by itself.")
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .accessibilityIdentifier("tokenMint.toPoolGroupNote")
                        }
                    }
                } else {
                    LabeledContent("Destination", value: MintDestination.identityBalance.rawValue)
                    poolUnavailableNote
                }
            }

            if destination == .identityBalance {
                Section("Recipient") {
                    // Label tracks what the toggle actually does:
                    // - When the contract permits a runtime destination,
                    //   "Mint to self" is honest (toggle off → pick recipient).
                    // - When it doesn't, the toggle is force-on/disabled and
                    //   tokens go to the contract's `newTokensDestinationIdentity`,
                    //   not the caller — the literal "Mint to self" lies.
                    Toggle(
                        token.mintingAllowChoosingDestination
                            ? "Mint to self"
                            : "Use configured destination",
                        isOn: $mintToSelf
                    )
                    .disabled(!token.mintingAllowChoosingDestination)
                    if !mintToSelf {
                        if let wallet = managedWallet {
                            RecipientPickerView(
                                selection: $recipient,
                                wallet: wallet,
                                network: identity.network,
                                exclude: nil
                            )
                        } else {
                            Text("The wallet that owns this identity isn't loaded.")
                                .font(.subheadline)
                                .foregroundColor(.red)
                        }
                    }
                }
            }

            Section("Amount") {
                TextField("Amount", text: $amountText)
                    .keyboardType(.decimalPad)
                    .accessibilityIdentifier("tokenMint.amount")
                if let amountValue = parsedAmount,
                   let maxSupplyValue = parsedMaxSupply,
                   amountValue > maxSupplyValue {
                    Text("Amount exceeds the configured max supply.")
                        .font(.caption)
                        .foregroundColor(.red)
                }
            }

            Section("Public note (optional)") {
                TextField("Note", text: $publicNote, axis: .vertical)
                    .lineLimit(1...3)
            }

            Section {
                Button {
                    submit()
                } label: {
                    HStack {
                        if isSubmitting {
                            ProgressView().controlSize(.small)
                            Text(destination == .shieldedPool
                                ? "Proving and submitting…"
                                : "Submitting…")
                        } else {
                            Text("Mint")
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(!canSubmit || isSubmitting)
                .accessibilityIdentifier("tokenMint.submit")
            }
        }
        .navigationTitle("Mint")
        .navigationBarTitleDisplayMode(.inline)
        .task { await loadPoolState() }
        .alert(item: $formAlert) { msg in
            Alert(
                title: Text(msg.title),
                message: Text(msg.message),
                dismissButton: .default(Text("OK")) {
                    if msg.closesForm { dismiss() }
                }
            )
        }
        .onAppear {
            // Token forbids choosing the destination -> force mint-to-self.
            if !token.mintingAllowChoosingDestination {
                mintToSelf = true
            }
        }
    }

    // MARK: - Derived state

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = identity.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    /// User input is in display units; scale to raw on-chain units so
    /// the `amount > maxSupply` check (both raw u64) is meaningful.
    private var parsedAmount: UInt64? {
        parseTokenAmount(amountText, decimals: token.decimals)
    }

    /// `token.maxSupply` is a string-encoded raw u64.
    private var parsedMaxSupply: UInt64? {
        guard let raw = token.maxSupply else { return nil }
        return UInt64(raw)
    }

    private var canSubmit: Bool {
        guard let amount = parsedAmount, amount > 0 else { return false }
        if let maxSupply = parsedMaxSupply, amount > maxSupply {
            return false
        }
        if destination == .shieldedPool {
            // Offered only on Rust's answer that the token has a shielded
            // pool. Whether this identity may mint into it, and whether its
            // credits cover the fee, is Rust's call.
            return poolChoiceOffered && identity.wallet?.walletId != nil
        }
        if !mintToSelf, recipient == nil { return false }
        return managedWallet != nil
    }

    /// Whether the form offers the shielded pool as a destination: Rust says
    /// the token has a pool, and the token's own flag lets a mint choose its
    /// destination. Whether this identity may make the mint alone (a group
    /// member whose power meets the threshold may) is Rust's call when the
    /// mint is submitted; its refusal is local and costs nothing.
    private var poolChoiceOffered: Bool {
        poolState == .loaded(.available)
            && token.mintingAllowChoosingDestination
    }

    /// Why the shielded pool is not offered as a destination.
    @ViewBuilder
    private var poolUnavailableNote: some View {
        switch poolState {
        case .loading:
            Text("Checking whether this token has a shielded pool…")
                .font(.caption)
                .foregroundColor(.secondary)
        case .loaded(.noShieldedPool):
            Text("This token has no shielded pool, so it can only be minted to an identity.")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("tokenMint.poolUnavailable")
        case .loaded(.configurationUnreadable), .failed:
            Text("Couldn't read this token's configuration, so minting into its shielded pool isn't offered.")
                .font(.caption)
                .foregroundColor(.red)
                .accessibilityIdentifier("tokenMint.poolUnavailable")
            Button("Retry") {
                Task { await loadPoolState() }
            }
            .font(.caption)
        case .loaded(.available):
            Text("This token mints to a fixed destination, so it can't be minted into its shielded pool.")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("tokenMint.poolUnavailable")
        }
    }

    /// Ask Rust whether the token has a shielded pool. Anything but a yes
    /// leaves the identity balance as the only destination.
    private func loadPoolState() async {
        poolState = .loading
        guard let position = UInt16(exactly: token.position) else {
            poolState = .loaded(.configurationUnreadable)
            destination = .identityBalance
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
        if !poolChoiceOffered {
            destination = .identityBalance
        }
    }

    /// If the mint rule on this token is gated on a group, return the
    /// group position the caller should propose under. Otherwise nil
    /// (single-signer mint). Mirrors Wave 1's burn evaluator.
    private var inferredGroupPosition: Int? {
        guard let rule = token.manualMintingRules else { return nil }
        let authorized = rule.authorizedToMakeChange

        if authorized == AuthorizedActionTakers.mainGroup.rawValue {
            guard let main = token.mainControlGroupPosition,
                  UInt16(exactly: main) != nil
            else { return nil }
            return main
        }
        if authorized.hasPrefix("Group:"),
           let pos = Int(authorized.dropFirst("Group:".count)),
           UInt16(exactly: pos) != nil {
            return pos
        }
        return nil
    }

    // MARK: - Submit

    private func submit() {
        if destination == .shieldedPool {
            submitToPool()
            return
        }
        guard
            let wallet = managedWallet,
            let amount = parsedAmount,
            amount > 0
        else {
            formAlert = .init(message: "Amount is invalid.")
            return
        }

        let recipientId: Data?
        if mintToSelf {
            if token.mintingAllowChoosingDestination {
                // The contract permits a caller-supplied destination,
                // so be explicit: pass our own identity id. Passing nil
                // would defer to `newTokensDestinationIdentity`, which
                // may be unset — the FFI then surfaces "Destination
                // identity for minting not set" instead of minting to
                // self.
                recipientId = identity.identityId
            } else {
                // The contract forbids overriding the destination; any
                // non-nil recipient would be rejected. Defer to the
                // configured `newTokensDestinationIdentity` via nil.
                recipientId = nil
            }
        } else {
            guard let chosen = recipient else {
                formAlert = .init(message: "Pick a recipient or enable mint-to-self.")
                return
            }
            recipientId = chosen.identityId
        }

        guard let position = UInt16(exactly: token.position) else {
            formAlert = .init(message: "Invalid token position.")
            return
        }

        let groupAction: GroupActionMode
        if let rawGroupPosition = inferredGroupPosition {
            guard let groupPosition = UInt16(exactly: rawGroupPosition) else {
                formAlert = .init(message: "Group position is out of range.")
                return
            }
            groupAction = .propose(position: groupPosition)
        } else {
            groupAction = .none
        }

        isSubmitting = true
        submitGeneration &+= 1
        let gen = submitGeneration
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        let identityId = identity.identityId
        let contractId = token.contractId
        let note = publicNote.trimmingCharacters(in: .whitespacesAndNewlines)
        let publicNoteOrNil: String? = note.isEmpty ? nil : note
        // Grab the token relationship key while still on the main actor so
        // the post-mint persist doesn't read a SwiftData model from inside
        // the Task. (`contractId` above is already `token.contractId`.)
        let tokenRelationshipKey = token.id

        Task {
            do {
                // The mint's broadcast result already carries the
                // proof-verified post-mint balance of the recipient —
                // persist it straight into the local row the UI observes so
                // a mint-to-self shows up (and Transfer / Burn unlock)
                // immediately, without waiting for the next periodic sync
                // and with no extra round-trip.
                let balances = try await wallet.tokenMint(
                    identityId: identityId,
                    contractId: contractId,
                    tokenPosition: position,
                    recipient: recipientId,
                    amount: amount,
                    publicNote: publicNoteOrNil,
                    groupAction: groupAction,
                    signer: signer
                )
                await self.persistBalancesAfterMint(
                    balances: balances,
                    contractId: contractId,
                    tokenPosition: position,
                    tokenRelationshipKey: tokenRelationshipKey
                )
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    self.dismiss()
                }
            } catch {
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.formAlert = .init(message: error.localizedDescription)
                    self.isSubmitting = false
                }
            }
        }
    }

    /// Mint the amount into the token's shielded pool (the identity's
    /// wallet's shielded account 0). Rust checks that the token has a pool
    /// and that this identity may mint into it, picks the signing key, checks
    /// the credits, proves, broadcasts and requests the shielded sync. No
    /// token balance changes, so nothing is persisted here.
    private func submitToPool() {
        guard let walletId = identity.wallet?.walletId else {
            formAlert = .init(message: "This identity is not linked to a loaded wallet.")
            return
        }
        guard let amount = parsedAmount, amount > 0 else {
            formAlert = .init(message: "Amount is invalid.")
            return
        }
        guard let position = UInt16(exactly: token.position) else {
            formAlert = .init(message: "Invalid token position.")
            return
        }

        isSubmitting = true
        submitGeneration &+= 1
        let gen = submitGeneration
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        let identityId = identity.identityId
        let contractId = token.contractId
        let note = publicNote.trimmingCharacters(in: .whitespacesAndNewlines)
        let publicNoteOrNil: String? = note.isEmpty ? nil : note
        let manager = walletManager

        Task {
            do {
                try await manager.shieldedTokenMintToPoolFromIdentity(
                    walletId: walletId,
                    shieldedAccount: 0,
                    identityId: identityId,
                    dataContractId: contractId,
                    tokenContractPosition: position,
                    amount: amount,
                    publicNote: publicNoteOrNil,
                    identitySigner: signer
                )
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    self.formAlert = .poolOutcome("Mint submitted. The tokens go to this wallet's shielded token pool; Wallet > Shielded Tokens shows them after a shielded sync.")
                }
            } catch let unconfirmed as PlatformWalletError
                where SendViewModel.mayHaveGoneThrough(unconfirmed) {
                // Platform may have minted, or refused the mint after it was
                // sent: Rust cannot tell yet, and a second mint now could
                // mint twice.
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    self.formAlert = .poolOutcome("The mint may have gone through. Run a shielded sync and check Wallet > Shielded Tokens before minting again.\n\n\(unconfirmed.localizedDescription)")
                }
            } catch {
                // Every other refusal, an identity that may not mint into the
                // pool and an earlier deposit still unsettled included,
                // carries Rust's reason.
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.formAlert = .init(message: error.localizedDescription)
                    self.isSubmitting = false
                }
            }
        }
    }

    /// Persist the proof-verified post-mint balance the mint returned into
    /// the local `PersistentTokenBalance` row. Keyed by the recipient the
    /// FFI reports, so a mint-to-self updates the holder's row (and the
    /// Transfer / Burn forms, which gate on the local balance, immediately
    /// see it). A group-action proposal / history-tracking token returns an
    /// empty map and nothing is written. Best-effort — any failure is
    /// logged and swallowed; the periodic sync is the backstop.
    ///
    /// `@MainActor`-isolated: writes the main-context `modelContext` via the
    /// SDK's `@MainActor` persist helper. No network round-trip.
    @MainActor
    private func persistBalancesAfterMint(
        balances: [Data: UInt64],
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
                balances: balances,
                in: modelContext
            )
        } catch {
            print("⚠️ Post-mint balance persist failed: \(error)")
        }
    }
}
