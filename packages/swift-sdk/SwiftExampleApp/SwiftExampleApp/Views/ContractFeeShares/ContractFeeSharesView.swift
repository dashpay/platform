import SwiftUI
import SwiftData
import SwiftDashSDK

/// The fee shares of one contract (protocol version 16): who holds them, the
/// open offers of shares for sale, and, for an identity of a loaded wallet,
/// its holding with what a claim would pay it, and the five actions: claim,
/// transfer, offer, withdraw the offer, and buy from an offer.
///
/// Everything shown is the SDK's answer. The holders and the offers come a
/// page at a time in the node's order (identity id order; offers are not
/// sorted by price). What a holding is owed is Rust's number
/// (`ManagedPlatformWallet.contractFeeClaimEligibility`), and so is who may
/// claim. The forms pass their numbers on as they are: Rust and Platform say
/// what is allowed, and a refusal is shown with its consensus code.
struct ContractFeeSharesView: View {
    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Query private var identities: [PersistentIdentity]
    /// The contract and the connection it was opened on: this screen reads
    /// only through that connection, and the hub hides it once replaced.
    let scope: ModerationScope
    private var contractId: String { scope.contractId }

    /// Rows per page.
    private static let pageSize: UInt32 = 20

    @StateObject private var holders = ModerationPagedLoader<ContractFeeShareHolder, String>()
    @StateObject private var offers = ModerationPagedLoader<ContractFeeShareOpenOffer, String>()
    @StateObject private var holding = ModerationSingleLoader<ContractFeeShareHoldingState?>()
    @StateObject private var ownOffer = ModerationSingleLoader<ContractFeeShareOpenOffer?>()

    /// The acting identity picked (``FeeShareActor/id``).
    @State private var actorSelection = ""
    /// What Rust answered the acting identity's wallet about the owner pot.
    @State private var eligibility: ContractFeeClaimEligibility?
    @State private var eligibilityError: String?
    @State private var form: FeeShareForm?
    /// The request being sent, `nil` when none is.
    @State private var sending: FeeShareRequest?
    /// The identity the last request was sent as, base58: another one may be
    /// picked while its outcome or failure is still shown.
    @State private var sentAs: String?
    @State private var outcome: FeeShareOutcome?
    @State private var errorText: String?

    /// The identities of the loaded wallets on the current network.
    private var actors: [FeeShareActor] {
        let network = appState.currentNetwork
        return identities
            .filter { $0.network == network }
            .compactMap { identity -> FeeShareActor? in
                guard let walletId = identity.wallet?.walletId,
                      walletManager.wallet(for: walletId) != nil else { return nil }
                return FeeShareActor(identityIdBase58: identity.identityIdBase58, walletId: walletId)
            }
            .sorted { $0.id < $1.id }
    }

    private var actor: FeeShareActor? {
        actors.first { $0.id == actorSelection } ?? actors.first
    }

    var body: some View {
        List {
            actorSection
            if let actor {
                FeeShareHoldingSection(
                    load: holding.load,
                    ownOffer: ownOffer.load,
                    owed: owed(of: actor),
                    eligibilityError: eligibilityError,
                    isSending: sending != nil,
                    onClaim: { send(.claim) },
                    onTransfer: { form = .transfer },
                    onOffer: { form = .offer },
                    onWithdraw: { send(.withdrawOffer) }
                )
            }
            resultSection
            FeeShareHoldersSection(loader: holders, label: label(forIdentity:))
            FeeShareOffersSection(
                loader: offers,
                label: label(forIdentity:),
                canBuy: actor != nil && sending == nil,
                onBuy: { form = .purchase($0) }
            )
        }
        .navigationTitle("Fee Shares")
        .navigationBarTitleDisplayMode(.inline)
        // A request in flight keeps the screen open: what became of it is shown
        // here and nowhere else, and the screen opened again would offer a second
        // purchase without a word about the first.
        .navigationBarBackButtonHidden(sending != nil)
        .refreshable { await reloadAll() }
        .task(id: actor?.id) { await reloadAll() }
        .sheet(item: $form) { form in
            FeeShareFormSheet(
                form: form,
                actorLabel: actor.map { label(forIdentity: $0.identityIdBase58) } ?? "",
                onSend: send
            )
        }
        // Another acting identity: what was read for the one before (its
        // holding, its offer, what it is owed) and a form opened for it are
        // dropped at once, so no action of the new identity is offered on the
        // old one's state while the new reads run.
        .onChange(of: actor?.id) { _, _ in
            holding.clear()
            ownOffer.clear()
            eligibility = nil
            eligibilityError = nil
            form = nil
        }
        // A replaced SDK: drop what was read through the old one and read
        // nothing through the new one; the hub's gate shows the notice instead
        .onChange(of: appState.sdkGeneration) { _, _ in
            holders.clear()
            offers.clear()
            holding.clear()
            ownOffer.clear()
            eligibility = nil
            eligibilityError = nil
            outcome = nil
            errorText = nil
        }
    }

    // MARK: - Sections

    @ViewBuilder
    private var actorSection: some View {
        Section {
            if actors.isEmpty {
                ModerationMessageRow(
                    kind: .empty,
                    text: "No identity of a loaded wallet on this network. The holders and the offers can still be read.",
                    identifier: "contractFeeShares.actor.none"
                )
            } else if actors.count > 1 {
                Picker("Act as", selection: actorBinding) {
                    ForEach(actors) { actor in
                        Text(label(forIdentity: actor.identityIdBase58)).tag(actor.id)
                    }
                }
                .accessibleFormPicker("contractFeeShares.actor")
                .disabled(sending != nil)
            } else if let only = actors.first {
                ModerationFieldRow(
                    label: "Act as", value: label(forIdentity: only.identityIdBase58), monospaced: true)
                    .accessibilityIdentifier("contractFeeShares.actor")
            }
        } header: {
            Text("Identity")
        }
    }

    @ViewBuilder
    private var resultSection: some View {
        if sending != nil || errorText != nil || outcome != nil {
            Section("Last Action") {
                if let sentAs {
                    ModerationFieldRow(label: "Sent as", value: label(forIdentity: sentAs), monospaced: true)
                        .accessibilityIdentifier("contractFeeShares.sentAs")
                }
                if let sending {
                    ModerationMessageRow(
                        kind: .loading,
                        text: "Sending: \(sending.title)…",
                        identifier: "contractFeeShares.sending"
                    )
                }
                if let errorText {
                    ModerationMessageRow(
                        kind: .error, text: errorText, identifier: "contractFeeShares.error")
                }
                if let outcome {
                    FeeShareOutcomeView(outcome: outcome, label: label(forIdentity:))
                        .accessibilityIdentifier("contractFeeShares.result")
                }
            }
        }
    }

    private var actorBinding: Binding<String> {
        Binding(get: { actor?.id ?? "" }, set: { actorSelection = $0 })
    }

    /// What Rust says a claim would pay `actor`, `nil` when it named none.
    private func owed(of actor: FeeShareActor) -> UInt64? {
        eligibility?.feeShareOwed.first { $0.identityId == actor.identityIdBase58 }?.owed
    }

    /// The alias of a local identity, or its base58 id.
    private func label(forIdentity base58: String) -> String {
        identities.first { $0.identityIdBase58 == base58 }?.alias ?? base58
    }

    // MARK: - Reads

    private func reloadAll() async {
        guard let connection = appState.moderationConnection(in: scope) else {
            holders.fail("SDK not initialized")
            offers.fail("SDK not initialized")
            return
        }
        let sdk = connection.sdk
        let appState = appState
        let contractId = contractId
        let pageSize = Self.pageSize
        let isCurrent: @MainActor () -> Bool = { appState.isCurrent(connection) }
        await holders.reload({ startAfter in
            try await sdk.contractFeeShareHolders(
                contractId: contractId, startAfter: startAfter, limit: pageSize
            )
            .map { ModerationPage(items: $0.holders, nextCursor: $0.nextStartAfter) }
        }, connectionIsCurrent: isCurrent)
        await offers.reload({ startAfter in
            try await sdk.contractFeeShareOffers(
                contractId: contractId, startAfter: startAfter, limit: pageSize
            )
            .map { ModerationPage(items: $0.offers, nextCursor: $0.nextStartAfter) }
        }, connectionIsCurrent: isCurrent)
        guard let actor else {
            holding.clear()
            ownOffer.clear()
            eligibility = nil
            eligibilityError = nil
            return
        }
        let actorId = actor.identityIdBase58
        // Another acting identity may be picked while one of these runs, and its
        // own reload is under way then: this one starts no further read, which
        // would show the state of the identity before.
        await holding.reload(
            { try await sdk.contractFeeShareHolding(contractId: contractId, identityId: actorId) },
            connectionIsCurrent: isCurrent
        )
        guard self.actor == actor else { return }
        await ownOffer.reload(
            { try await sdk.contractFeeShareOffer(contractId: contractId, sellerId: actorId) },
            connectionIsCurrent: isCurrent
        )
        guard self.actor == actor else { return }
        await reloadEligibility(for: actor)
    }

    /// Ask the acting identity's wallet who of its identities may claim the
    /// owner pot and what each is owed.
    private func reloadEligibility(for actor: FeeShareActor) async {
        eligibility = nil
        eligibilityError = nil
        guard appState.moderationConnection(in: scope) != nil,
              let wallet = walletManager.wallet(for: actor.walletId),
              let contractIdBytes = Data.identifier(fromBase58: contractId) else { return }
        do {
            let answer = try await wallet.contractFeeClaimEligibility(contractId: contractIdBytes)
            guard self.actor == actor else { return }
            eligibility = answer
        } catch {
            guard self.actor == actor else { return }
            eligibilityError = error.localizedDescription
        }
    }

    // MARK: - Writes

    private func send(_ request: FeeShareRequest) {
        guard sending == nil else { return }
        guard let actor,
              let wallet = walletManager.wallet(for: actor.walletId),
              let actorId = Data.identifier(fromBase58: actor.identityIdBase58),
              let contractIdBytes = Data.identifier(fromBase58: contractId) else {
            sentAs = nil
            errorText = DocumentActionError.noWallet.localizedDescription
            return
        }
        // Fresh `KeychainSigner` per action, as `CreateDocumentView` does.
        let signer = KeychainSigner(
            modelContainer: modelContext.container, network: appState.currentNetwork)
        sending = request
        sentAs = actor.identityIdBase58
        errorText = nil
        outcome = nil
        Task {
            do {
                outcome = try await perform(
                    request, wallet: wallet, actorId: actorId, contractId: contractIdBytes, signer: signer)
            } catch {
                errorText = feeShareWriteErrorText(error, what: request.title.lowercased())
            }
            sending = nil
            await reloadAll()
        }
    }

    /// One wallet call for `request`, its numbers passed on as they are.
    private func perform(
        _ request: FeeShareRequest,
        wallet: ManagedPlatformWallet,
        actorId: Data,
        contractId: Data,
        signer: KeychainSigner
    ) async throws -> FeeShareOutcome {
        switch request {
        case .claim:
            return .claim(try await wallet.claimContractFees(
                claimantIdentityId: actorId, contractId: contractId, pot: .owner, signer: signer))
        case .transfer(let recipientId, let shares):
            return .transfer(try await wallet.transferFeeShares(
                senderIdentityId: actorId, contractId: contractId,
                recipientIdentityId: recipientId, shares: shares, signer: signer))
        case .offer(let shares, let pricePerShare):
            return .offer(try await wallet.offerFeeShares(
                sellerIdentityId: actorId, contractId: contractId,
                shares: shares, pricePerShare: pricePerShare, signer: signer))
        case .withdrawOffer:
            return .offer(try await wallet.withdrawFeeShareOffer(
                sellerIdentityId: actorId, contractId: contractId, signer: signer))
        case .purchase(let sellerId, let shares, let totalAgreedPrice):
            return .purchase(try await wallet.purchaseFeeShares(
                buyerIdentityId: actorId, contractId: contractId, sellerIdentityId: sellerId,
                shares: shares, totalAgreedPrice: totalAgreedPrice, signer: signer))
        }
    }
}

/// The text a failed fee share write shows, by the class Rust gave the
/// failure: nothing was sent, it may have gone through, or the error as it
/// is, each with Platform's consensus code when there is one.
func feeShareWriteErrorText(_ error: Error, what: String) -> String {
    if PlatformRefusalText.sentNothing(error) {
        return "Nothing was sent. \(PlatformRefusalText.detail(for: error))"
    }
    if case .maybeSent? = PaymentFailure.paymentClass(of: error)?.delivery {
        return PlatformRefusalText.maybeSentMessage(
            "The \(what) may have gone through. Do not send it again by itself: the holding and the offers read again show their state, not whether this one executed.",
            for: error
        )
    }
    return moderationWriteErrorText(error)
}

/// The acting identity's holding, what a claim would pay it, its own offer,
/// and the actions on them.
private struct FeeShareHoldingSection: View {
    let load: ModerationLoad<ContractFeeShareHoldingState?>
    let ownOffer: ModerationLoad<ContractFeeShareOpenOffer?>
    /// What Rust says a claim of the identity's holding would pay; `nil` when
    /// Rust named no holding of it. Rust names one only on a contract that
    /// declares fee shares, so this also says whether a claim from this
    /// screen is the claim of a holding: the owner pot of any other contract
    /// is paid out whole, from the Fee Pots section.
    let owed: UInt64?
    let eligibilityError: String?
    let isSending: Bool
    let onClaim: () -> Void
    let onTransfer: () -> Void
    let onOffer: () -> Void
    let onWithdraw: () -> Void

    var body: some View {
        Section {
            holdingRows
            if let owed {
                ModerationFieldRow(label: "Owed now (credits)", value: "\(owed)")
                    .accessibilityIdentifier("contractFeeShares.holding.owed")
            }
            if let eligibilityError {
                ModerationMessageRow(
                    kind: .error,
                    text: "Could not ask what the holding is owed: \(eligibilityError)",
                    identifier: "contractFeeShares.holding.eligibilityError"
                )
            }
            offerRow
            if owed != nil {
                Button("Claim What the Holding Is Owed", action: onClaim)
                    .accessibilityIdentifier("contractFeeShares.claim")
            }
            Button("Transfer Shares…", action: onTransfer)
                .accessibilityIdentifier("contractFeeShares.transfer")
            Button("Offer Shares for Sale…", action: onOffer)
                .accessibilityIdentifier("contractFeeShares.offer")
        } header: {
            Text("Your Holding")
        } footer: {
            Text("A claim pays the holding what it is owed and costs a fee: it is worth sending when the amount owed is more than that. Shares cannot be moved or offered while the contract locks them; Platform refuses that with a fee.")
        }
        .disabled(isSending)
    }

    @ViewBuilder
    private var holdingRows: some View {
        switch load {
        case .idle, .loading:
            ModerationMessageRow(
                kind: .loading, text: "Loading the holding…",
                identifier: "contractFeeShares.holding.loading")
        case .failed(let message):
            ModerationMessageRow(
                kind: .error, text: message, identifier: "contractFeeShares.holding.error")
        case .loaded(nil):
            ModerationMessageRow(
                kind: .empty, text: "No answer for this identity.",
                identifier: "contractFeeShares.holding.empty")
        case .loaded(let state?):
            if state.paidOut == nil {
                ModerationMessageRow(
                    kind: .empty, text: "This contract declares no fee shares.",
                    identifier: "contractFeeShares.holding.notDeclared")
            } else if let holding = state.holding {
                ModerationFieldRow(label: "Shares", value: "\(holding.shares)")
                    .accessibilityIdentifier("contractFeeShares.holding.shares")
                ModerationFieldRow(label: "Unclaimed when last settled (credits)", value: "\(holding.unclaimed)")
            } else {
                ModerationMessageRow(
                    kind: .empty, text: "This identity holds no fee shares of this contract.",
                    identifier: "contractFeeShares.holding.none")
            }
            ModerationFieldRow(label: "Owner pot (credits)", value: "\(state.potCredits)")
                .accessibilityIdentifier("contractFeeShares.holding.pot")
        }
    }

    @ViewBuilder
    private var offerRow: some View {
        if case .loaded(let offer?) = ownOffer {
            ModerationFieldRow(
                label: "Your offer",
                value: "\(offer.shares) shares at \(offer.pricePerShare) credits each")
                .accessibilityIdentifier("contractFeeShares.ownOffer")
            Button("Withdraw Offer", role: .destructive, action: onWithdraw)
                .accessibilityIdentifier("contractFeeShares.withdrawOffer")
        } else if case .failed(let message) = ownOffer {
            ModerationMessageRow(
                kind: .error, text: message, identifier: "contractFeeShares.ownOffer.error")
        }
    }
}

/// The holders of the contract's fee shares, a page at a time, in the node's
/// order.
private struct FeeShareHoldersSection: View {
    @ObservedObject var loader: ModerationPagedLoader<ContractFeeShareHolder, String>
    let label: (String) -> String

    var body: some View {
        Section {
            if let errorMessage = loader.errorMessage {
                ModerationMessageRow(
                    kind: .error, text: errorMessage, identifier: "contractFeeShares.holders.error")
            }
            if loader.items.isEmpty {
                if loader.isLoading {
                    ModerationMessageRow(
                        kind: .loading, text: "Loading holders…",
                        identifier: "contractFeeShares.holders.loading")
                } else if loader.loadedOnce && loader.errorMessage == nil {
                    ModerationMessageRow(
                        kind: .empty, text: "Nobody holds fee shares of this contract.",
                        identifier: "contractFeeShares.holders.empty")
                }
            }
            ForEach(loader.items) { holder in
                VStack(alignment: .leading, spacing: 2) {
                    Text(label(holder.identityId))
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                    ModerationFieldRow(label: "Shares", value: "\(holder.shares)")
                    ModerationFieldRow(label: "Unclaimed when last settled (credits)", value: "\(holder.unclaimed)")
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("contractFeeShares.holders.row.\(holder.identityId)")
            }
            if loader.nextCursor != nil, !loader.items.isEmpty {
                FeeShareLoadMoreButton(isLoading: loader.isLoading, identifier: "contractFeeShares.holders.loadMore") {
                    Task { await loader.loadMore() }
                }
            }
        } header: {
            Text("Holders")
        } footer: {
            Text("In identity id order. A holding with no shares left stays listed until its unclaimed credits are claimed.")
        }
    }
}

/// The open offers of the contract's fee shares, a page at a time, in the
/// node's order: by seller id, never by price.
private struct FeeShareOffersSection: View {
    @ObservedObject var loader: ModerationPagedLoader<ContractFeeShareOpenOffer, String>
    let label: (String) -> String
    let canBuy: Bool
    let onBuy: (ContractFeeShareOpenOffer) -> Void

    var body: some View {
        Section {
            if let errorMessage = loader.errorMessage {
                ModerationMessageRow(
                    kind: .error, text: errorMessage, identifier: "contractFeeShares.offers.error")
            }
            if loader.items.isEmpty {
                if loader.isLoading {
                    ModerationMessageRow(
                        kind: .loading, text: "Loading offers…",
                        identifier: "contractFeeShares.offers.loading")
                } else if loader.loadedOnce && loader.errorMessage == nil {
                    ModerationMessageRow(
                        kind: .empty, text: "Nobody offers fee shares of this contract.",
                        identifier: "contractFeeShares.offers.empty")
                }
            }
            ForEach(loader.items) { offer in
                VStack(alignment: .leading, spacing: 2) {
                    Text(label(offer.sellerId))
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                    ModerationFieldRow(label: "Shares offered", value: "\(offer.shares)")
                    ModerationFieldRow(label: "Price per share (credits)", value: "\(offer.pricePerShare)")
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("contractFeeShares.offers.row.\(offer.sellerId)")
                if canBuy {
                    Button("Buy From This Offer…") { onBuy(offer) }
                        .font(.caption)
                        .accessibilityIdentifier("contractFeeShares.offers.buy.\(offer.sellerId)")
                }
            }
            if loader.nextCursor != nil, !loader.items.isEmpty {
                FeeShareLoadMoreButton(isLoading: loader.isLoading, identifier: "contractFeeShares.offers.loadMore") {
                    Task { await loader.loadMore() }
                }
            }
        } header: {
            Text("Offers")
        } footer: {
            Text("In seller id order, the only order offers are stored in: the list is not sorted by price, so the cheapest offer may be on a later page.")
        }
    }
}

private struct FeeShareLoadMoreButton: View {
    let isLoading: Bool
    let identifier: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack {
                if isLoading { ProgressView().controlSize(.small) }
                Text("Load More")
            }
            .frame(maxWidth: .infinity)
        }
        .disabled(isLoading)
        .accessibilityIdentifier(identifier)
    }
}
