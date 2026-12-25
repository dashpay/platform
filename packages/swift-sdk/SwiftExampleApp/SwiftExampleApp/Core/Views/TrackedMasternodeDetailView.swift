import SwiftDashSDK
import SwiftUI

/// One tracked masternode: its record, its label, and a withdrawal of its
/// Platform credits signed with a key the user types in.
struct TrackedMasternodeDetailView: View {
    /// 32 wire-order bytes.
    let proTxHash: Data

    @EnvironmentObject var platformState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss

    /// `nil` when the active network does not track this masternode.
    @State private var record: PlatformMasternode?
    @State private var refreshing = false
    @State private var refreshError: String?

    @State private var labelText = ""
    @State private var labelError: String?
    @State private var showStopConfirmation = false
    @State private var stopError: String?

    @State private var claimableCredits: UInt64?
    @State private var balanceLoading = false
    @State private var balanceError: String?

    // The withdrawal's outcome lives here and not in the sheet, so closing
    // and reopening the sheet cannot lose it.
    @State private var showWithdrawSheet = false
    @State private var withdrawing = false
    @State private var withdrawError: String?
    @State private var withdrawResult: String?
    /// Set when a withdrawal's outcome is unknown: it may have executed, so
    /// none is submitted until a balance read succeeds, which clears it. A
    /// balance read never overlaps a withdrawal, so any read that succeeds
    /// started after it.
    @State private var outcomeUnconfirmed = false

    var body: some View {
        List {
            if let record {
                summarySection(record)
                labelSection(record)
                identitySection(record)
                keysSection(record)
                // Only evonodes take part in Platform and earn credits.
                if record.isEvonode {
                    balanceSection
                }
                stopSection
            } else {
                Text("This masternode is not tracked on the active network.")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("trackedMasternode.notTracked")
            }
        }
        .navigationTitle(record?.label ?? MasternodeDisplay.proTxHashShort(proTxHash))
        .navigationBarTitleDisplayMode(.inline)
        .task {
            // Runs again when the tab comes back: keep a label being typed.
            if record == nil {
                loadRecord()
                labelText = record?.label ?? ""
            }
            await refresh()
            await fetchBalance()
        }
        .onChange(of: ObjectIdentifier(walletManager)) { _, _ in
            loadRecord()
        }
        .sheet(isPresented: $showWithdrawSheet) {
            TrackedMasternodeWithdrawSheet(
                claimableCredits: claimableCredits ?? 0,
                payoutAddress: record?.payoutAddress,
                submitting: withdrawing,
                blocked: outcomeUnconfirmed || balanceLoading,
                errorText: withdrawError,
                submit: withdraw
            )
        }
    }

    // MARK: - Sections

    private func summarySection(_ record: PlatformMasternode) -> some View {
        Section {
            HStack {
                Label(record.typeName, systemImage: "server.rack")
                    .font(.headline)
                Spacer()
                Text(record.statusKind.displayName)
                    .font(.subheadline)
                    .fontWeight(.medium)
                    .foregroundColor(MasternodeDisplay.color(of: record.statusKind))
                    .accessibilityIdentifier("trackedMasternode.status")
            }
            MasternodeDetailRow(label: "Service", value: record.serviceAddress ?? "Unknown")
            Button {
                Task { await refresh() }
            } label: {
                HStack {
                    Label("Refresh", systemImage: "arrow.clockwise")
                    Spacer()
                    if refreshing { ProgressView() }
                }
            }
            .disabled(refreshing)
            .accessibilityIdentifier("trackedMasternode.refresh")
            if let refreshError {
                errorText(refreshError, identifier: "trackedMasternode.refreshError")
            }
        }
    }

    private func labelSection(_ record: PlatformMasternode) -> some View {
        Section("Label") {
            TextField("No label", text: $labelText)
                .accessibilityIdentifier("trackedMasternode.labelField")
            Button("Rename") { rename() }
                .disabled(labelText == (record.label ?? ""))
                .accessibilityIdentifier("trackedMasternode.rename")
            if let labelError {
                errorText(labelError, identifier: "trackedMasternode.renameError")
            }
        }
    }

    private func identitySection(_ record: PlatformMasternode) -> some View {
        Section("Identity") {
            MasternodeCopyRow(label: "proTxHash", value: record.proTxHashHex)
            MasternodeDetailRow(
                label: "Registration",
                value: record.hasRegistration ? "Height \(record.registrationHeight)" : "Not fetched"
            )
            if let collateralTxid = record.collateralTxid {
                MasternodeCopyRow(
                    label: "Collateral",
                    value: "\(MasternodeDisplay.proTxHashHex(collateralTxid)):\(record.collateralVout)"
                )
            }
            if let port = record.platformHTTPPort {
                MasternodeDetailRow(label: "Platform HTTP Port", value: String(port))
            }
        }
    }

    @ViewBuilder
    private func keysSection(_ record: PlatformMasternode) -> some View {
        Section("Keys") {
            if let owner = record.ownerAddress {
                MasternodeCopyRow(label: "Owner Address", value: owner)
            }
            if let voting = record.votingAddress {
                MasternodeCopyRow(label: "Voting Address", value: voting)
            }
            if let operatorKey = record.operatorPublicKey {
                MasternodeCopyRow(label: "Operator Key (BLS)", value: Self.hex(operatorKey))
            }
            if let nodeId = record.platformNodeId {
                MasternodeCopyRow(label: "Platform Node ID", value: Self.hex(nodeId))
            }
            if let payout = record.payoutAddress {
                MasternodeCopyRow(label: "Payout Address", value: payout)
            }
        }
    }

    private var balanceSection: some View {
        Section("Claimable Balance") {
            if balanceLoading {
                HStack(spacing: 8) {
                    ProgressView().scaleEffect(0.8)
                    Text("Fetching…").foregroundColor(.secondary)
                }
            } else if let credits = claimableCredits {
                MasternodeDetailRow(label: "Claimable", value: "\(credits) credits")
                    .accessibilityIdentifier("trackedMasternode.balance")
                MasternodeDetailRow(label: "≈ DASH", value: KeyLimitsFormatting.dash(credits))
            } else if let balanceError {
                Text(balanceError)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("trackedMasternode.balanceError")
            }

            Button {
                Task { await fetchBalance() }
            } label: {
                Label("Refresh Balance", systemImage: "arrow.clockwise")
            }
            .disabled(balanceLoading || withdrawing)
            .accessibilityIdentifier("trackedMasternode.refreshBalance")

            if (claimableCredits ?? 0) > 0 {
                Button {
                    prepareWithdrawal()
                } label: {
                    HStack {
                        Label("Withdraw", systemImage: "arrow.down.circle")
                        Spacer()
                        if withdrawing { ProgressView() }
                    }
                }
                .accessibilityIdentifier("trackedMasternode.withdrawButton")
            }
            if let withdrawResult {
                Text(withdrawResult)
                    .font(.caption)
                    .foregroundColor(.green)
                    .accessibilityIdentifier("trackedMasternode.withdraw.result")
            }
            // Also here: an unknown outcome outlives the sheet.
            if let withdrawError, !showWithdrawSheet {
                errorText(withdrawError, identifier: "trackedMasternode.withdraw.lastError")
            }
        }
    }

    private var stopSection: some View {
        Section {
            Button("Stop Tracking", role: .destructive) { showStopConfirmation = true }
                .disabled(withdrawing)
                .accessibilityIdentifier("trackedMasternode.stopTracking")
                .confirmationDialog(
                    "Stop tracking this masternode?",
                    isPresented: $showStopConfirmation,
                    titleVisibility: .visible
                ) {
                    Button("Stop Tracking", role: .destructive) { stopTracking() }
                        .accessibilityIdentifier("trackedMasternode.stopTracking.confirm")
                    Button("Cancel", role: .cancel) {}
                        .accessibilityIdentifier("trackedMasternode.stopTracking.cancel")
                } message: {
                    Text("It is removed from this device only. The masternode itself is not changed.")
                }
            if let stopError {
                errorText(stopError, identifier: "trackedMasternode.stopTrackingError")
            }
        }
    }

    private func errorText(_ text: String, identifier: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundColor(.red)
            .accessibilityIdentifier(identifier)
    }

    private static func hex(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    // MARK: - Record

    private func loadRecord() {
        record = walletManager.trackedMasternodes().first { $0.proTxHash == proTxHash }
    }

    private func refresh() async {
        guard record != nil, !refreshing else { return }
        refreshing = true
        refreshError = nil
        do {
            try await walletManager.refreshTrackedMasternode(proTxHash: proTxHash)
        } catch {
            refreshError = PlatformRefusalText.describe(error)
        }
        // After a failure too: the SDK keeps what it learned before it.
        loadRecord()
        refreshing = false
    }

    private func rename() {
        Keyboard.close()
        do {
            try walletManager.setTrackedMasternodeLabel(proTxHash: proTxHash, label: labelText)
            labelError = nil
            loadRecord()
            labelText = record?.label ?? ""
        } catch {
            labelError = PlatformRefusalText.describe(error)
        }
    }

    private func stopTracking() {
        do {
            try walletManager.untrackMasternode(proTxHash: proTxHash)
            dismiss()
        } catch {
            stopError = PlatformRefusalText.describe(error)
        }
    }

    // MARK: - Balance and withdrawal

    private func fetchBalance() async {
        guard record?.isEvonode == true, !balanceLoading, !withdrawing else { return }
        guard let sdk = platformState.sdk else {
            balanceError = "Platform SDK not ready"
            return
        }
        balanceLoading = true
        balanceError = nil
        do {
            claimableCredits = try await MasternodeCredits.claimable(proTxHash: proTxHash, sdk: sdk)
            if outcomeUnconfirmed {
                outcomeUnconfirmed = false
                withdrawError = nil
            }
        } catch {
            claimableCredits = nil
            balanceError = MasternodeCredits.balanceErrorText(for: error)
        }
        balanceLoading = false
    }

    private func prepareWithdrawal() {
        // An unknown outcome keeps its hold and its text: reopening the
        // sheet does not settle it.
        if !outcomeUnconfirmed, !withdrawing { withdrawError = nil }
        withdrawResult = nil
        showWithdrawSheet = true
    }

    private func withdraw(
        amountCredits: UInt64,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String?
    ) async {
        guard !withdrawing, !outcomeUnconfirmed, !balanceLoading else { return }
        withdrawing = true
        withdrawError = nil
        do {
            let newBalance = try await walletManager.trackedMasternodeWithdraw(
                proTxHash: proTxHash,
                amountCredits: amountCredits,
                role: role,
                key: key,
                destinationAddress: destinationAddress
            )
            claimableCredits = newBalance
            withdrawResult = "Withdrawal submitted. New balance: \(KeyLimitsFormatting.dash(newBalance))"
            showWithdrawSheet = false
        } catch let error where PaymentFailure.holdsSubmission(after: error) {
            outcomeUnconfirmed = true
            withdrawError = MasternodeCredits.unconfirmedText(for: error)
        } catch {
            withdrawError = PlatformRefusalText.describe(error)
        }
        withdrawing = false
    }
}

// MARK: - Withdraw sheet

/// The withdrawal form. The typed key exists only in this view's state: it is
/// handed to the one call, and cleared when that returns and when the sheet
/// goes away.
private struct TrackedMasternodeWithdrawSheet: View {
    let claimableCredits: UInt64
    let payoutAddress: String?
    let submitting: Bool
    /// An unknown outcome or a running balance read blocks a submission.
    let blocked: Bool
    let errorText: String?
    let submit: (
        _ amountCredits: UInt64, _ role: MasternodeKeyRole, _ key: String,
        _ destinationAddress: String?
    ) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var amountText = ""
    @State private var role: MasternodeKeyRole = .owner
    @State private var destinationText = ""
    @State private var keyText = ""

    var body: some View {
        NavigationStack {
            Form {
                amountSection
                keySection
                destinationSection
                if let errorText {
                    Section {
                        Text(errorText)
                            .font(.caption)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("trackedMasternode.withdraw.error")
                    }
                }
            }
            .disabled(submitting)
            .navigationTitle("Withdraw Credits")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(submitting)
                        .accessibilityIdentifier("trackedMasternode.withdraw.cancel")
                }
                ToolbarItem(placement: .confirmationAction) {
                    if submitting {
                        ProgressView()
                    } else {
                        Button("Withdraw") { Task { await confirm() } }
                            .disabled(blocked || amountCredits == nil || keyText.isEmpty)
                            .accessibilityIdentifier("trackedMasternode.withdraw.submit")
                    }
                }
            }
        }
        // Leaving the detail screen forgets a running withdrawal, and a second
        // one could then be submitted, so the sheet stays until it returns.
        .interactiveDismissDisabled(submitting)
        .onAppear {
            amountText = KeyLimitsFormatting.dashNumber(
                MasternodeCredits.defaultWithdrawal(ofBalance: claimableCredits))
        }
        .onDisappear { keyText = "" }
    }

    private var amountSection: some View {
        Section("Amount") {
            TextField("Amount (DASH)", text: $amountText)
                .keyboardType(.decimalPad)
                .accessibilityIdentifier("trackedMasternode.withdraw.amountField")
            if let amountCredits {
                MasternodeDetailRow(label: "Credits", value: "\(amountCredits)")
            } else {
                Text("Enter an amount up to the claimable balance.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    private var keySection: some View {
        Section {
            Picker("Key", selection: $role) {
                Text("Owner key").tag(MasternodeKeyRole.owner)
                Text("Payout address key").tag(MasternodeKeyRole.ownerPayout)
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("trackedMasternode.withdraw.rolePicker")
            SecureField("Private key (WIF or 64 hex characters)", text: $keyText)
                .secretTextEntry()
                .accessibilityIdentifier("trackedMasternode.withdraw.keyField")
        } header: {
            Text("Signing Key")
        } footer: {
            Text("The key is used for this one withdrawal and is never stored.")
        }
    }

    private var destinationSection: some View {
        Section("Destination") {
            if role == .ownerPayout {
                TextField("Dash address (optional)", text: $destinationText)
                    .machineTextEntry()
                    .accessibilityIdentifier("trackedMasternode.withdraw.destinationField")
                Text("Leave empty to pay the payout address.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                MasternodeDetailRow(
                    label: "Payout Address",
                    value: payoutAddress ?? "Registered payout address"
                )
                Text("The owner key can only pay the registered payout address.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    /// The typed amount, `nil` when it is not one or is above the balance.
    private var amountCredits: UInt64? {
        guard let credits = KeyLimitsFormatting.credits(fromDash: amountText),
              credits > 0, credits <= claimableCredits
        else { return nil }
        return credits
    }

    private func confirm() async {
        guard let amountCredits else { return }
        Keyboard.close()
        let destination = destinationText.trimmingCharacters(in: .whitespacesAndNewlines)
        await submit(
            amountCredits,
            role,
            keyText,
            role == .ownerPayout && !destination.isEmpty ? destination : nil
        )
        keyText = ""
    }
}
