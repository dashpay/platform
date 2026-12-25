import SwiftUI
import SwiftDashSDK
import SwiftData
import UIKit

/// Read-only detail page for one aggregated masternode. Pushed from the
/// Identities → Masternodes list via value-based navigation.
///
/// All fields are pre-aggregated in Rust and mirrored on
/// `PersistentMasternode`; this view only renders them. The key-ownership,
/// Core-payout, and (evonode) claimable-balance panels are layered on top
/// of the same Rust-sourced data.
struct MasternodeDetailView: View {
    let masternode: PersistentMasternode
    /// Platform SDK access for the evonode claimable-balance fetch.
    @EnvironmentObject var platformState: AppState
    /// Drives the owner-key claim (withdrawal) FFI.
    @EnvironmentObject var walletManager: PlatformWalletManager

    // Claim (masternode credit withdrawal) UI state.
    @State private var showClaimSheet = false
    @State private var claimAmountText = ""
    @State private var claimDestinationText = ""
    @State private var claiming = false
    @State private var claimError: String?
    /// Set when a claim's outcome is ambiguous (its failure holds the slot):
    /// it may have executed and the nonce was consumed, so no claim is
    /// submitted, from this sheet or a reopened one, until a balance read
    /// succeeds (which clears it).
    @State private var claimOutcomeUnconfirmed = false
    /// Counts the holds `claimOutcomeUnconfirmed` has been set for, so a
    /// balance read releases only the hold it saw start before it.
    @State private var claimHoldGeneration = 0

    /// Which withdrawal signing keys this wallet holds (SDK preflight —
    /// the same seedless resolution the claim signs with). `nil` until
    /// resolved, or when the preflight failed (`withdrawalKeysError`).
    @State private var withdrawalKeys: MasternodeWithdrawalKeys?
    @State private var withdrawalKeysError: String?

    /// proTxHashes (display hex) of the masternodes that vote with this
    /// node's voting key, as the SDK lookup returned them. `nil` until asked.
    @State private var votingKeyMasternodes: [String]?
    @State private var votingKeyMasternodesError: String?
    @State private var loadingVotingKeyMasternodes = false

    /// ~0.005 DASH fee headroom kept back from a max claim, in credits.
    private static let claimFeeHeadroomCredits: UInt64 = 500_000_000

    /// Core payout coinbase TXOs paid to this node's payout address, if
    /// that address belongs to this wallet. Sourced from persisted
    /// `PersistentTxo` (not a Rust in-memory scan): coinbase payout txs
    /// aren't provider txs, so they're evicted from the wallet's in-memory
    /// set — the durable record is the TXO the payout created here.
    @Query private var payoutTxos: [PersistentTxo]

    /// Evonode claimable balance = the masternode identity's credit balance
    /// (identity id == proTxHash, no hashing — see dash-evo-tool). `nil`
    /// until fetched / when the identity isn't found.
    @State private var claimableCredits: UInt64?
    @State private var balanceLoading = false
    @State private var balanceError: String?

    init(masternode: PersistentMasternode) {
        self.masternode = masternode
        // Every TXO paid to the (dedicated) masternode payout address in
        // this wallet is a payout. We deliberately do NOT filter on
        // `isCoinbase` — masternode payouts arrive via coinbase, but the
        // SPV persister doesn't reliably flag it, so requiring it would
        // hide real payouts. When `payoutAddress` is nil the empty-string
        // key matches nothing (correct: no payouts to show).
        let addr = masternode.payoutAddress ?? ""
        let wid = masternode.walletId
        _payoutTxos = Query(
            filter: #Predicate<PersistentTxo> { txo in
                txo.address == addr && txo.walletId == wid
            },
            sort: [SortDescriptor(\PersistentTxo.height, order: .reverse)]
        )
    }

    private var statusColor: Color {
        switch masternode.status {
        case .active: return .green
        case .inactive: return .orange
        case .retired: return .red
        case .unknown: return .secondary
        }
    }

    var body: some View {
        List {
            Section {
                HStack {
                    Label(masternode.typeName, systemImage: "server.rack")
                        .font(.headline)
                    Spacer()
                    Text(masternode.statusName)
                        .font(.subheadline)
                        .fontWeight(.medium)
                        .foregroundColor(statusColor)
                }
                MasternodeDetailRow(label: "Service", value: masternode.serviceAddress ?? "—")
            }

            Section("Identity") {
                MasternodeCopyRow(label: "proTxHash", value: masternode.proTxHashHex)
                MasternodeDetailRow(
                    label: "Registration",
                    value: masternode.hasRegistration
                        ? "Height \(masternode.registrationHeight)"
                        : "Not in wallet history"
                )
                MasternodeDetailRow(label: "Provider TXs", value: "\(masternode.txCount)")
            }

            Section("Keys") {
                if let owner = masternode.ownerAddress {
                    MasternodeCopyRow(label: "Owner Address", value: owner)
                }
                if let ownerHash = masternode.ownerKeyHashHex {
                    MasternodeCopyRow(label: "Owner Key Hash", value: ownerHash)
                }
                if let voting = masternode.votingAddress {
                    MasternodeCopyRow(label: "Voting Address", value: voting)
                }
                if let votingHash = masternode.votingKeyHashHex {
                    MasternodeCopyRow(label: "Voting Key Hash", value: votingHash)
                }
                if let votingKeyId = masternode.votingKeyHash {
                    Button {
                        Task { await loadVotingKeyMasternodes(votingKeyId) }
                    } label: {
                        HStack {
                            Text("Masternodes Using This Voting Key")
                            Spacer()
                            if loadingVotingKeyMasternodes {
                                ProgressView()
                            } else if let found = votingKeyMasternodes {
                                Text("\(found.count)")
                                    .foregroundColor(.secondary)
                            }
                        }
                    }
                    .disabled(loadingVotingKeyMasternodes)
                    .accessibilityIdentifier("masternodeDetail.votingKeyMasternodes")
                    if let found = votingKeyMasternodes {
                        ForEach(found, id: \.self) { proTxHashHex in
                            MasternodeCopyRow(label: "ProTxHash", value: proTxHashHex)
                        }
                        .accessibilityIdentifier("masternodeDetail.votingKeyMasternodes.result")
                        if found.isEmpty {
                            // The SDK call returns an empty list for both.
                            Text("No matches in the local masternode list, or the list is not available yet.")
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .accessibilityIdentifier("masternodeDetail.votingKeyMasternodes.empty")
                        }
                    }
                    if let err = votingKeyMasternodesError {
                        Text(err)
                            .font(.caption)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("masternodeDetail.votingKeyMasternodes.error")
                    }
                }
                if let operatorKey = masternode.operatorPublicKeyHex {
                    MasternodeCopyRow(label: "Operator Key (BLS)", value: operatorKey)
                }
                if let nodeId = masternode.platformNodeIdHex {
                    MasternodeCopyRow(label: "Platform Node ID", value: nodeId)
                }
                if let payout = masternode.payoutAddress {
                    MasternodeCopyRow(label: "Payout Address", value: payout)
                }
            }

            Section("Key Ownership") {
                MasternodeDetailRow(
                    label: "Owner",
                    value: PersistentMasternode.keyOwnershipLabel(
                        inWallet: masternode.ownerInWallet,
                        accountType: masternode.ownerAccountType,
                        index: masternode.ownerKeyIndex
                    )
                )
                MasternodeDetailRow(
                    label: "Voting",
                    value: PersistentMasternode.keyOwnershipLabel(
                        inWallet: masternode.votingInWallet,
                        accountType: masternode.votingAccountType,
                        index: masternode.votingKeyIndex
                    )
                )
                if masternode.operatorPublicKey != nil {
                    MasternodeDetailRow(
                        label: "Operator",
                        value: PersistentMasternode.keyOwnershipLabel(
                            inWallet: masternode.operatorInWallet,
                            accountType: masternode.operatorAccountType,
                            index: masternode.operatorKeyIndex
                        )
                    )
                }
                if masternode.platformNodeId != nil {
                    MasternodeDetailRow(
                        label: "Platform Node",
                        value: PersistentMasternode.keyOwnershipLabel(
                            inWallet: masternode.platformInWallet,
                            accountType: masternode.platformAccountType,
                            index: masternode.platformKeyIndex
                        )
                    )
                }
            }

            if let collateral = masternode.collateralDisplay {
                Section("Collateral") {
                    MasternodeCopyRow(label: "Outpoint", value: collateral)
                }
            }

            Section("Core Payouts") {
                if payoutTxos.isEmpty {
                    Text("No payouts in this wallet's history")
                        .font(.caption)
                        .foregroundColor(.secondary)
                } else {
                    ForEach(payoutTxos) { txo in
                        MasternodeDetailRow(
                            label: "Height \(txo.height)",
                            value: Self.duffsAsDash(txo.amount)
                        )
                    }
                }
            }

            if masternode.revoked {
                Section("Revocation") {
                    MasternodeDetailRow(
                        label: "Reason",
                        value: "\(masternode.revocationReason)"
                    )
                }
            }

            // Platform credits accrue on the masternode's Platform identity
            // (evonodes only participate in Platform). Read-only display;
            // "claiming" (identity credit withdrawal) is a separate flow.
            if masternode.isEvonode {
                Section("Claimable Balance") {
                    if balanceLoading {
                        HStack(spacing: 8) {
                            ProgressView().scaleEffect(0.8)
                            Text("Fetching…").foregroundColor(.secondary)
                        }
                    } else if let credits = claimableCredits {
                        MasternodeDetailRow(
                            label: "Claimable",
                            value: "\(credits) credits"
                        )
                        MasternodeDetailRow(
                            label: "≈ DASH",
                            value: Self.creditsAsDash(credits)
                        )
                    } else if let err = balanceError {
                        Text(err)
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }

                    Button {
                        Task { await fetchClaimableBalance() }
                    } label: {
                        Label("Refresh", systemImage: "arrow.clockwise")
                    }
                    .disabled(balanceLoading)
                    .accessibilityIdentifier("masternode.refreshBalance")

                    // Claim is offered when there's a balance AND the SDK
                    // preflight says this wallet holds a key that can sign
                    // it: the payout (transfer) key — any destination — or
                    // the owner key — registered payout address only.
                    if canClaim {
                        Button {
                            prepareClaim()
                        } label: {
                            Label("Claim", systemImage: "arrow.down.circle")
                        }
                        .accessibilityIdentifier("masternode.claimButton")
                    }
                    if let keys = withdrawalKeys {
                        Text(keys.canChooseDestination
                            ? "Payout address key in this wallet — withdraw to any address."
                            : keys.ownerKeyInWallet
                                ? "Owner key in this wallet — withdrawals pay the registered payout address."
                                : "Neither the owner key nor the payout address key is in this wallet.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("masternode.withdrawalKeysNote")
                    } else if let err = withdrawalKeysError {
                        Text(err).font(.caption).foregroundColor(.secondary)
                    }
                }
            }
        }
        .navigationTitle(masternode.displayTitle)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if masternode.isEvonode {
                loadWithdrawalKeys()
                await fetchClaimableBalance()
            }
        }
        .sheet(isPresented: $showClaimSheet) {
            claimConfirmationSheet
        }
    }

    /// Ask the SDK which masternodes on the current list vote with
    /// `votingKeyId`, and show their proTxHashes in display order.
    private func loadVotingKeyMasternodes(_ votingKeyId: Data) async {
        loadingVotingKeyMasternodes = true
        defer { loadingVotingKeyMasternodes = false }
        do {
            let hashes = try await walletManager.masternodeProTxHashes(votingKeyId: votingKeyId)
            votingKeyMasternodes = hashes.map { hash in
                hash.reversed().map { String(format: "%02x", $0) }.joined()
            }
            votingKeyMasternodesError = nil
        } catch {
            votingKeyMasternodes = nil
            votingKeyMasternodesError = "Lookup failed: \(error.localizedDescription)"
        }
    }

    /// Claim is enabled only with a positive balance and a wallet-held
    /// signing key per the SDK preflight (never the persisted
    /// `ownerInWallet`, which can be stale).
    private var canClaim: Bool {
        (claimableCredits ?? 0) > 0 && (withdrawalKeys?.canWithdraw ?? false)
    }

    /// SDK preflight: which keys this wallet holds for this masternode.
    /// Local + seedless. The persisted owner index is passed as a VERIFIED
    /// hint so a restored wallet whose in-memory pool has no watermark still
    /// resolves an owner key above the default scan window.
    private func loadWithdrawalKeys() {
        do {
            withdrawalKeys = try walletManager.masternodeWithdrawalKeys(
                walletId: masternode.walletId,
                proTxHash: masternode.proTxHash,
                ownerKeyIndexHint: masternode.ownerInWallet ? masternode.ownerKeyIndex : nil
            )
            withdrawalKeysError = nil
        } catch {
            withdrawalKeys = nil
            withdrawalKeysError = "Couldn't resolve withdrawal keys: \(error.localizedDescription)"
        }
    }

    /// Default claim amount = full balance minus the fee headroom.
    private var defaultClaimCredits: UInt64 {
        let credits = claimableCredits ?? 0
        return credits > Self.claimFeeHeadroomCredits
            ? credits - Self.claimFeeHeadroomCredits
            : 0
    }

    private func prepareClaim() {
        // An unconfirmed claim keeps its hold and its warning: reopening the
        // sheet is not a reconciliation.
        if !claimOutcomeUnconfirmed { claimError = nil }
        claimAmountText = Self.creditsAsDash(defaultClaimCredits)
            .replacingOccurrences(of: " DASH", with: "")
        claimDestinationText = withdrawalKeys?.payoutAddress ?? ""
        showClaimSheet = true
    }

    /// The key the claim signs with: the transfer key when held (it allows
    /// any destination), else the owner key.
    private var claimSigningKey: MasternodeWithdrawalSigningKey? {
        withdrawalKeys?.preferredSigningKey
    }

    private var claimSigningKeyLabel: String {
        switch claimSigningKey {
        case .transfer: return "Payout address key (TRANSFER)"
        case .owner:
            return "Owner key (" + PersistentMasternode.keyOwnershipLabel(
                inWallet: true,
                accountType: 9,
                index: withdrawalKeys?.ownerKeyIndex ?? masternode.ownerKeyIndex) + ")"
        case nil: return "not in this wallet"
        }
    }

    /// Parsed claim amount (DASH text ⇒ credits), or nil if unparseable / 0.
    private var parsedClaimCredits: UInt64? {
        guard let dash = Double(claimAmountText.trimmingCharacters(in: .whitespaces)),
            dash > 0
        else { return nil }
        let credits = (dash * 100_000_000_000.0).rounded()
        guard credits >= 1, credits <= Double(claimableCredits ?? 0) else { return nil }
        return UInt64(credits)
    }

    @ViewBuilder
    private var claimConfirmationSheet: some View {
        NavigationView {
            Form {
                Section("Amount") {
                    TextField("Amount (DASH)", text: $claimAmountText)
                        .keyboardType(.decimalPad)
                        .accessibilityIdentifier("masternode.claim.amountField")
                    if let credits = parsedClaimCredits {
                        MasternodeDetailRow(label: "Credits", value: "\(credits)")
                    } else {
                        Text("Enter an amount up to the claimable balance.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                }

                Section("Destination") {
                    if withdrawalKeys?.canChooseDestination == true {
                        TextField("Dash address", text: $claimDestinationText)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            .accessibilityIdentifier("masternode.claim.destinationField")
                        Text("This wallet holds the payout address key, so the credits "
                            + "can be withdrawn to any address (default: the payout address).")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    } else {
                        MasternodeDetailRow(
                            label: "Payout Address",
                            value: withdrawalKeys?.payoutAddress
                                ?? masternode.payoutAddress
                                ?? "registered payout address"
                        )
                        Text("Withdrawals with the owner key pay to the registered "
                            + "payout address — the destination can't be changed.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                }

                Section("Signing Key") {
                    MasternodeDetailRow(label: "Key", value: claimSigningKeyLabel)
                }

                if let err = claimError {
                    Section {
                        Text(err).font(.caption).foregroundColor(.red)
                    }
                }
            }
            .navigationTitle("Claim Credits")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { showClaimSheet = false }
                        .accessibilityIdentifier("masternode.claim.cancel")
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Confirm") { Task { await submitClaim() } }
                        .disabled(claiming || claimOutcomeUnconfirmed || balanceLoading
                            || parsedClaimCredits == nil || claimSigningKey == nil)
                        .accessibilityIdentifier("masternode.claim.confirm")
                }
            }
        }
    }

    @MainActor
    private func submitClaim() async {
        guard !claimOutcomeUnconfirmed, !balanceLoading,
              let credits = parsedClaimCredits, let signingKey = claimSigningKey else { return }
        claiming = true
        claimError = nil
        do {
            // The whole orchestration (masternode lookup, identity fetch,
            // owner-key selection, resolver-backed sign, broadcast) runs in
            // Rust behind this one call; the wrapper hops off the main actor
            // for the network round-trip.
            _ = try await walletManager.masternodeWithdraw(
                walletId: masternode.walletId,
                proTxHash: masternode.proTxHash,
                amountCredits: credits,
                signingKey: signingKey,
                destinationAddress: signingKey == .transfer
                    ? claimDestinationText.trimmingCharacters(in: .whitespacesAndNewlines)
                    : nil,
                ownerKeyIndexHint: masternode.ownerInWallet ? masternode.ownerKeyIndex : nil
            )
            claiming = false
            showClaimSheet = false
            // Reflect the new (reduced) balance.
            await fetchClaimableBalance()
        } catch let error where PaymentFailure.holdsSubmission(after: error) {
            // Ambiguous: the claim may have executed and its nonce may have
            // been taken, so never re-submit blindly. Confirm stays disabled
            // until the balance is refreshed.
            claiming = false
            claimHoldGeneration += 1
            claimOutcomeUnconfirmed = true
            claimError = PlatformRefusalText.maybeSentMessage(
                "The withdrawal may have reached the network, but its result couldn't be "
                    + "confirmed: it may have gone through. Refresh the balance before trying again.",
                for: error
            )
        } catch {
            claiming = false
            claimError = PlatformRefusalText.describe(error)
        }
    }

    /// Fetch the masternode identity's credit balance. The identity id IS
    /// the proTxHash, but in **display (reversed) byte order** — the same
    /// orientation `proTxHashHex` decodes to and that dash-evo-tool feeds
    /// `Identifier::from_string` from the pasted block-explorer hex. Our
    /// stored `proTxHash` is raw wire order (`Txid::as_ref()`), so we
    /// reverse it before keying the balance fetch. The FFI call is
    /// blocking, so it runs off the main actor (matching `loadPreviewKeys`).
    @MainActor
    private func fetchClaimableBalance() async {
        guard let sdk = platformState.sdk else {
            balanceError = "Platform SDK not ready"
            return
        }
        // Identity id = display-order proTxHash (reverse of the stored wire
        // bytes).
        let identityId = Data(masternode.proTxHash.reversed())
        balanceLoading = true
        balanceError = nil
        // Only a read that starts after a claim went unconfirmed can release
        // that claim's hold, and only that hold: one already running when a
        // hold was set may return the balance from before its withdrawal.
        let heldGeneration: Int? = claimOutcomeUnconfirmed ? claimHoldGeneration : nil
        do {
            let credits = try await Task.detached(priority: .userInitiated) {
                try sdk.identities.getBalance(id: identityId)
            }.value
            claimableCredits = credits
            // A balance read that succeeded is the reconciliation an
            // ambiguous claim waits for; a started or failed one is not.
            if let heldGeneration, claimHoldGeneration == heldGeneration {
                claimOutcomeUnconfirmed = false
            }
        } catch {
            claimableCredits = nil
            // Distinguish "no identity registered" from a transport failure
            // so the copy isn't misleading on a transient network error.
            let message = error.localizedDescription.lowercased()
            if message.contains("not found") || message.contains("no identity")
                || message.contains("does not exist")
            {
                balanceError = "This masternode has no Platform identity yet."
            } else {
                balanceError = "Couldn't fetch balance (network error). Try Refresh."
            }
        }
        balanceLoading = false
    }

    /// 1 DASH = 100,000,000,000 credits.
    private static func creditsAsDash(_ credits: UInt64) -> String {
        let dash = Double(credits) / 100_000_000_000.0
        return String(format: "%.8f DASH", dash)
    }

    /// 1 DASH = 100,000,000 duffs (Core amounts).
    private static func duffsAsDash(_ duffs: UInt64) -> String {
        let dash = Double(duffs) / 100_000_000.0
        return String(format: "%.8f DASH", dash)
    }
}

// MARK: - Rows

/// Label + value row, matching the app's detail-row convention.
struct MasternodeDetailRow: View {
    let label: String
    let value: String

    var body: some View {
        HStack {
            Text(label)
                .font(.subheadline)
                .foregroundColor(.secondary)
            Spacer()
            Text(value)
                .font(.subheadline)
                .fontWeight(.medium)
                .multilineTextAlignment(.trailing)
        }
    }
}

/// Caption + monospaced, tap-to-copy value block for hashes / addresses.
struct MasternodeCopyRow: View {
    let label: String
    let value: String
    @State private var copied = false

    var body: some View {
        Button {
            UIPasteboard.general.string = value
            withAnimation { copied = true }
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                withAnimation { copied = false }
            }
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(label)
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Spacer()
                    Image(systemName: copied ? "checkmark" : "doc.on.doc")
                        .font(.caption)
                        .foregroundColor(copied ? .green : .blue)
                }
                Text(value)
                    .font(.system(.footnote, design: .monospaced))
                    .foregroundColor(.primary)
                    .lineLimit(nil)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .buttonStyle(.plain)
    }
}
