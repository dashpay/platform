import SwiftUI
import SwiftData
import SwiftDashSDK

/// Form for configuring the direct-purchase price of a token.
///
/// Inputs: either a single flat `pricePerToken` (credits-per-token,
/// `0` disables direct purchase) or a list of price tiers (a
/// `SetPrices` schedule: "from this amount up, this price per token"),
/// plus an optional public note.
///
/// Set Price is group-capable. When the rule that governs pricing
/// changes (`distributionChangeRules.changeDirectPurchasePricingRules`)
/// is gated on a `MainGroup` / `Group:<position>`, the submission is
/// sent as a group-action proposal — same banner shape as Burn /
/// Mint / Freeze.
///
/// TODO: PersistentToken doesn't yet carry the *current* configured
/// price for the token; once it does, surface it as helper text and
/// pre-fill the field.
/// TODO: a tiered proposal can't be co-signed from this app yet — the
/// pending-proposal query reports it without its tiers. Until it can,
/// Tiers is not submittable on a group-gated token.
struct TokenSetPriceActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @State private var pricingMode: PricingMode = .flat
    @State private var priceText: String = ""
    /// Every `@State` default here must be the same value on each
    /// creation of this struct; see `TokenPriceTierInput.initialRows`.
    @State private var tierRows: [TokenPriceTierInput] = TokenPriceTierInput.initialRows
    @State private var publicNote: String = ""
    @State private var isSubmitting: Bool = false
    @State private var submitError: AlertMessage?
    /// Generation counter so a late `MainActor.run` from a previous
    /// `submit()` Task can't write back to a re-entered view instance
    /// after the user pops + repushes mid-broadcast.
    @State private var submitGeneration: Int = 0

    private struct AlertMessage: Identifiable {
        let id = UUID()
        let message: String
    }

    private enum PricingMode: Hashable {
        case flat
        case tiers
    }

    var body: some View {
        Form {
            Section("Token") {
                LabeledContent("Token", value: token.displayName)
            }

            Section {
                Text(introText)
                    .font(.subheadline)
                Picker("Pricing", selection: $pricingMode) {
                    Text("Flat price").tag(PricingMode.flat)
                    Text("Tiers").tag(PricingMode.tiers)
                }
                .pickerStyle(.segmented)
                .accessibilityIdentifier("tokenSetPrice.modePicker")
            }

            if let groupPosition = inferredGroupPosition {
                Section("Group action") {
                    Label(
                        "This price change requires a group action.",
                        systemImage: "person.3.fill"
                    )
                    .font(.subheadline)
                    LabeledContent("Group position", value: "\(groupPosition)")
                    if tiersBlockedByGroup {
                        Text(
                            "A tiered price can't be proposed for this token from this app yet: "
                            + "the proposal is paid for when it is submitted, and other members "
                            + "could not co-sign it here. Use Flat price."
                        )
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("tokenSetPrice.tiersGroupNotice")
                    } else {
                        Text(
                            "Submitting will propose a new group action. Other group members "
                            + "must sign before it broadcasts."
                        )
                        .font(.caption)
                        .foregroundColor(.secondary)
                    }
                }
            }

            switch pricingMode {
            case .flat:
                Section("Price per token") {
                    TextField("Credits per token", text: $priceText)
                        .keyboardType(.numberPad)
                        .accessibilityIdentifier("tokenSetPrice.priceField")
                    Text("Credits per token. Enter 0 to disable direct purchase.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .tiers:
                tiersSection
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
                            Text("Submitting…")
                        } else {
                            Text("Set Price")
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(!canSubmit || isSubmitting)
                .accessibilityIdentifier("tokenSetPrice.submitButton")
            }
        }
        .navigationTitle("Set Price")
        .navigationBarTitleDisplayMode(.inline)
        .alert(item: $submitError) { msg in
            Alert(
                title: Text("Set price failed"),
                message: Text(msg.message),
                dismissButton: .default(Text("OK"))
            )
        }
    }

    // MARK: - Tiers

    private var tiersSection: some View {
        Section("Price tiers") {
            ForEach($tierRows) { $row in
                let index = tierRows.firstIndex { $0.id == row.id } ?? 0
                HStack {
                    TextField("From amount", text: $row.amountText)
                        .keyboardType(.numberPad)
                        .accessibilityIdentifier("tokenSetPrice.tier.\(index).amountField")
                    TextField("Credits per token", text: $row.priceText)
                        .keyboardType(.numberPad)
                        .accessibilityIdentifier("tokenSetPrice.tier.\(index).priceField")
                    if tierRows.count > 1 {
                        Button(role: .destructive) {
                            tierRows.removeAll { $0.id == row.id }
                        } label: {
                            Image(systemName: "minus.circle")
                        }
                        .buttonStyle(.borderless)
                        .accessibilityIdentifier("tokenSetPrice.tier.\(index).removeButton")
                    }
                }
            }
            Button {
                tierRows = TokenPriceTierInput.appendingEmptyRow(to: tierRows)
            } label: {
                Label("Add tier", systemImage: "plus.circle")
            }
            .accessibilityIdentifier("tokenSetPrice.addTierButton")
            Text(
                "Each tier sets the price per token for purchases of at least its amount "
                + "(raw token units). The smallest amount is the minimum purchase. "
                + "A price of 0 is sent as zero credits per token; it does not disable "
                + "direct purchase."
            )
            .font(.caption)
            .foregroundColor(.secondary)
        }
    }

    // MARK: - Derived state

    /// The "enter 0 to disable" instruction holds only for the flat
    /// price: a tier priced 0 is a schedule entry, not a cleared schedule.
    private var introText: String {
        switch pricingMode {
        case .flat:
            return "Set the per-token price for direct purchase. Buyers pay credits at this price; enter 0 to disable direct purchase."
        case .tiers:
            return "Set the per-token price for direct purchase by purchase size. To disable direct purchase, switch to Flat price and enter 0."
        }
    }

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = identity.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    /// `0` is a valid value (disables direct purchase). Treat empty
    /// or non-numeric input as invalid; everything else parses.
    private var parsedPrice: UInt64? {
        let trimmed = priceText.trimmingCharacters(in: .whitespacesAndNewlines)
        return UInt64(trimmed)
    }

    private var parsedTiers: [TokenPriceTier]? {
        TokenPriceTierInput.tiers(from: tierRows)
    }

    private var canSubmit: Bool {
        switch pricingMode {
        case .flat:
            guard parsedPrice != nil else { return false }
        case .tiers:
            guard parsedTiers != nil, !tiersBlockedByGroup else { return false }
        }
        return managedWallet != nil
    }

    /// A tiered price on a group-gated token would be a paid proposal that
    /// nobody could co-sign in this app (the pending-proposal query reports
    /// it without its tiers), so the form does not submit one. Tiers are
    /// therefore only ever sent as a single-signer change.
    private var tiersBlockedByGroup: Bool {
        pricingMode == .tiers && inferredGroupPosition != nil
    }

    /// If the change-direct-purchase-pricing rule is gated on a
    /// group, return the group position the caller should propose
    /// under. Otherwise nil (single-signer set-price). Mirrors the
    /// Burn / Pause resolver but reads the pricing-change rule.
    private var inferredGroupPosition: Int? {
        guard let rule = token.distributionChangeRules?.changeDirectPurchasePricingRules else {
            return nil
        }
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

    private enum SubmittedPricing: Sendable {
        case flat(UInt64)
        case tiers([TokenPriceTier])
    }

    private func submit() {
        guard let wallet = managedWallet else {
            submitError = .init(message: "The wallet that owns this identity isn't loaded.")
            return
        }
        let pricing: SubmittedPricing
        switch pricingMode {
        case .flat:
            guard let price = parsedPrice else {
                submitError = .init(message: "Price is invalid.")
                return
            }
            pricing = .flat(price)
        case .tiers:
            guard !tiersBlockedByGroup else {
                submitError = .init(
                    message: "A tiered price can't be proposed for a group-gated token from this app yet."
                )
                return
            }
            guard let tiers = parsedTiers else {
                submitError = .init(message: "A tier amount or price is invalid.")
                return
            }
            pricing = .tiers(tiers)
        }

        guard let position = UInt16(exactly: token.position) else {
            submitError = .init(message: "Invalid token position.")
            return
        }

        let groupAction: GroupActionMode
        if let rawGroupPosition = inferredGroupPosition {
            guard let groupPosition = UInt16(exactly: rawGroupPosition) else {
                submitError = .init(message: "Group position is out of range.")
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

        Task {
            do {
                switch pricing {
                case .flat(let price):
                    try await wallet.tokenSetPrice(
                        identityId: identityId,
                        contractId: contractId,
                        tokenPosition: position,
                        pricePerToken: price,
                        publicNote: publicNoteOrNil,
                        groupAction: groupAction,
                        signer: signer
                    )
                case .tiers(let tiers):
                    try await wallet.tokenSetPriceTiers(
                        identityId: identityId,
                        contractId: contractId,
                        tokenPosition: position,
                        tiers: tiers,
                        publicNote: publicNoteOrNil,
                        groupAction: groupAction,
                        signer: signer
                    )
                }
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    self.dismiss()
                }
            } catch {
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.submitError = .init(message: PlatformRefusalText.describe(error))
                    self.isSubmitting = false
                }
            }
        }
    }
}
