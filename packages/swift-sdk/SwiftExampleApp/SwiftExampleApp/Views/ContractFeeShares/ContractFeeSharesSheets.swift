import SwiftUI
import SwiftDashSDK

/// The form a fee share action opens.
enum FeeShareForm: Identifiable, Hashable {
    case transfer
    case offer
    /// Buy from this offer, as it was read.
    case purchase(ContractFeeShareOpenOffer)

    var id: String {
        switch self {
        case .transfer: return "transfer"
        case .offer: return "offer"
        case .purchase(let offer): return "purchase.\(offer.sellerId)"
        }
    }

    static func == (lhs: FeeShareForm, rhs: FeeShareForm) -> Bool { lhs.id == rhs.id }
    func hash(into hasher: inout Hasher) { hasher.combine(id) }
}

/// Collects the numbers of a transfer, an offer or a purchase and hands the
/// request to the screen that opened it, which sends it and shows the result.
///
/// The form only turns text into numbers (``FeeShareAmounts``). Whether the
/// numbers are allowed is Rust's and Platform's to say.
struct FeeShareFormSheet: View {
    @Environment(\.dismiss) private var dismiss
    let form: FeeShareForm
    /// The acting identity, as the screen labels it.
    let actorLabel: String
    let onSend: (FeeShareRequest) -> Void

    @State private var sharesText = ""
    @State private var recipientText = ""
    @State private var priceText = ""
    @State private var totalText = ""
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ModerationFieldRow(label: "Act as", value: actorLabel, monospaced: true)
                        .accessibilityIdentifier("contractFeeShares.form.actor")
                }
                switch form {
                case .transfer: transferFields
                case .offer: offerFields
                case .purchase(let offer): purchaseFields(offer)
                }
                if let problem {
                    ModerationMessageRow(
                        kind: .error, text: problem, identifier: "contractFeeShares.form.problem")
                }
                Section {
                    Button(sendTitle) { send() }
                        .frame(maxWidth: .infinity)
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("contractFeeShares.form.send")
                }
            }
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("contractFeeShares.form.cancel")
                }
            }
        }
    }

    private var title: String {
        switch form {
        case .transfer: return "Transfer Fee Shares"
        case .offer: return "Offer Fee Shares"
        case .purchase: return "Buy Fee Shares"
        }
    }

    private var sendTitle: String {
        switch form {
        case .transfer: return "Transfer"
        case .offer: return "Set Offer"
        case .purchase: return "Buy"
        }
    }

    private var sharesField: some View {
        TextField("Shares", text: $sharesText)
            .keyboardType(.numberPad)
            .accessibilityIdentifier("contractFeeShares.form.shares")
    }

    @ViewBuilder
    private var transferFields: some View {
        Section {
            TextField("Recipient identity id (base58)", text: $recipientText)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.system(.body, design: .monospaced))
                .accessibilityIdentifier("contractFeeShares.form.recipient")
            sharesField
        } header: {
            Text("Transfer")
        } footer: {
            Text("The sender keeps what the shares earned until now. Platform refuses, with a fee, more shares than the sender holds or has free, a recipient that is no identity, and a contract that is locked.")
        }
    }

    @ViewBuilder
    private var offerFields: some View {
        Section {
            sharesField
            TextField("Price per share (credits)", text: $priceText)
                .keyboardType(.numberPad)
                .accessibilityIdentifier("contractFeeShares.form.pricePerShare")
        } header: {
            Text("Offer")
        } footer: {
            Text("This replaces the offer the identity has. The offered shares stay in its holding and keep earning until they are sold.")
        }
    }

    @ViewBuilder
    private func purchaseFields(_ offer: ContractFeeShareOpenOffer) -> some View {
        Section("Offer") {
            ModerationFieldRow(label: "Seller", value: offer.sellerId, monospaced: true)
            ModerationFieldRow(label: "Shares offered", value: "\(offer.shares)")
            ModerationFieldRow(label: "Price per share (credits)", value: "\(offer.pricePerShare)")
        }
        .accessibilityIdentifier("contractFeeShares.form.offer")
        Section {
            sharesField
            TextField("Most you pay in all (credits)", text: $totalText)
                .keyboardType(.numberPad)
                .accessibilityIdentifier("contractFeeShares.form.totalAgreedPrice")
            if let shares = FeeShareAmounts.shares(sharesText),
               let cost = FeeShareAmounts.cost(shares: shares, pricePerShare: offer.pricePerShare) {
                Button("Use \(cost) credits, the cost at the price shown") {
                    totalText = String(cost)
                }
                .font(.caption)
                .accessibilityIdentifier("contractFeeShares.form.useShownCost")
            }
        } header: {
            Text("Purchase")
        } footer: {
            Text("The total is your own limit. Platform charges the seller's price when it comes to less, and refuses the purchase, with a fee, when it comes to more. A limit above the price shown is room for the seller to raise it.")
        }
    }

    private func send() {
        guard let shares = FeeShareAmounts.shares(sharesText) else {
            problem = "Shares is not a whole number."
            return
        }
        let request: FeeShareRequest
        switch form {
        case .transfer:
            let text = recipientText.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let recipientId = Data.identifier(fromBase58: text), recipientId.count == 32 else {
                problem = "The recipient is not a base58 identity id."
                return
            }
            request = .transfer(recipientId: recipientId, shares: shares)
        case .offer:
            guard let price = FeeShareAmounts.credits(priceText) else {
                problem = "The price is not a whole number of credits."
                return
            }
            request = .offer(shares: shares, pricePerShare: price)
        case .purchase(let offer):
            guard let total = FeeShareAmounts.credits(totalText) else {
                problem = "The total is not a whole number of credits."
                return
            }
            guard let sellerId = Data.identifier(fromBase58: offer.sellerId), sellerId.count == 32 else {
                problem = "The seller is not a base58 identity id."
                return
            }
            request = .purchase(sellerId: sellerId, shares: shares, totalAgreedPrice: total)
        }
        onSend(request)
        dismiss()
    }
}

/// What a fee share write returned: the state its proof shows.
enum FeeShareOutcome {
    case claim(ClaimedContractFees)
    case transfer(ContractFeeShareTransferState)
    case offer(ContractFeeShareOfferState)
    case purchase(ContractFeeSharePurchaseState)
}

/// The state a write's proof shows, field by field. It says so: the state is
/// not evidence that the transition executed.
struct FeeShareOutcomeView: View {
    let outcome: FeeShareOutcome
    let label: (String) -> String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Label(title, systemImage: "checkmark.seal.fill")
                .foregroundColor(.green)
                .font(.headline)
            switch outcome {
            case .claim(let claimed): claimRows(claimed)
            case .transfer(let state):
                holdingRows("Sender \(label(state.senderId))", state.senderHolding)
                offerRows("Sender's offer", state.senderOffer)
                holdingRows("Recipient \(label(state.recipientId))", state.recipientHolding)
            case .offer(let state):
                offerRows("Offer of \(label(state.sellerId))", state.offer)
            case .purchase(let state):
                holdingRows("Buyer \(label(state.buyerId))", state.buyerHolding)
                ModerationFieldRow(label: "Buyer's balance (credits)", value: "\(state.buyerBalance)")
                holdingRows("Seller \(label(state.sellerId))", state.sellerHolding)
                offerRows("Seller's offer", state.sellerOffer)
                if let sellerBalance = state.sellerBalance {
                    ModerationFieldRow(label: "Seller's balance (credits)", value: "\(sellerBalance)")
                }
            }
            Text("This is the state the proof shows at its block. It is not evidence that the transition executed, and it names no amount paid.")
                .font(.caption2)
                .foregroundColor(.secondary)
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    private var title: String {
        switch outcome {
        case .claim: return "Claim proved"
        case .transfer: return "Transfer proved"
        case .offer: return "Offer proved"
        case .purchase: return "Purchase proved"
        }
    }

    @ViewBuilder
    private func claimRows(_ claimed: ClaimedContractFees) -> some View {
        ModerationFieldRow(label: "Owner pot (credits)", value: "\(claimed.potAfterClaim.credits)")
        ForEach(claimed.balances, id: \.identityId) { entry in
            ModerationFieldRow(
                label: "Balance of \(label(entry.identityId))", value: "\(entry.balance)", monospaced: true)
        }
        if let shared = claimed.sharedOwnerPot {
            ModerationFieldRow(label: "Payout", value: shared.payout.title)
            holdingRows("Claimant \(label(shared.claimantId))", shared.holding)
            ModerationFieldRow(label: "Owed now (credits)", value: "\(shared.owed)")
            ModerationFieldRow(label: "Paid out to holders, ever (credits)", value: "\(shared.paidOut)")
        } else {
            Text("The pot was paid out whole: this contract shared no owner pot when the claim was taken.")
                .font(.caption)
        }
    }

    @ViewBuilder
    private func holdingRows(_ who: String, _ holding: ContractFeeShareHolding?) -> some View {
        if let holding {
            ModerationFieldRow(label: "\(who): shares", value: "\(holding.shares)")
            ModerationFieldRow(label: "\(who): unclaimed (credits)", value: "\(holding.unclaimed)")
        } else {
            ModerationFieldRow(label: who, value: "no holding")
        }
    }

    @ViewBuilder
    private func offerRows(_ what: String, _ offer: ContractFeeShareOffer?) -> some View {
        if let offer {
            ModerationFieldRow(
                label: what, value: "\(offer.shares) shares at \(offer.pricePerShare) credits each")
        } else {
            ModerationFieldRow(label: what, value: "none")
        }
    }
}

extension ContractSharedOwnerPotPayout {
    /// What the wait established, in words.
    var title: String {
        switch self {
        case .holding: return "The holding was paid"
        case .wholePotOrHolding: return "The whole pot or the holding (not told apart)"
        case .notEstablished: return "Not established"
        }
    }
}
