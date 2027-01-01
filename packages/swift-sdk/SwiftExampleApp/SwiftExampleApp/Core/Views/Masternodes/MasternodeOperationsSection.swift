import SwiftData
import SwiftDashSDK
import SwiftUI

/// The transactions that change a masternode: unban it (CORE-30), rotate its
/// keys and reactivate it after that (CORE-31). Shown on the detail screen of
/// a wallet's masternode and of a tracked one.
struct MasternodeOperationsSection: View {
    let masternode: OperatedMasternode
    @ObservedObject private var operations: MasternodeOperations
    @State private var sheet: Sheet?

    enum Sheet: String, Identifiable {
        case updateService, rotateKeys, reactivate
        var id: String { rawValue }
    }

    init(masternode: OperatedMasternode) {
        self.masternode = masternode
        operations = MasternodeOperations.of(masternode.proTxHash)
    }

    var body: some View {
        Section {
            button("Unban or Update Service", icon: "arrow.clockwise.heart", opens: .updateService)
                .disabled(!operations.canSend || !masternode.canUpdateService)
            button("Rotate Keys", icon: "arrow.triangle.2.circlepath", opens: .rotateKeys)
                .disabled(!operations.canSend || !masternode.canRotateKeys)
            button("Reactivate After Rotation", icon: "power", opens: .reactivate)
                .disabled(!operations.canSend)
            outcome
        } header: {
            Text("Masternode Transactions")
        } footer: {
            Text(footer)
        }
        .sheet(item: $sheet) { sheet in
            switch sheet {
            case .updateService: MasternodeServiceSheet(masternode: masternode)
            case .rotateKeys: MasternodeRotationSheet(masternode: masternode)
            case .reactivate: MasternodeReactivationSheet(masternode: masternode)
            }
        }
    }

    private var footer: String {
        if case .typed = masternode.keys {
            return "Each is a Core transaction. Its fee is paid by a wallet you pick, and it is signed with a key you type."
        }
        return "Each is a Core transaction this wallet pays for. An unban needs the operator key in this wallet, and a rotation the owner key."
    }

    private func button(_ title: String, icon: String, opens target: Sheet) -> some View {
        Button { sheet = target } label: { Label(title, systemImage: icon) }
            .accessibilityIdentifier("masternodeOperations.\(target.rawValue)")
    }

    @ViewBuilder
    private var outcome: some View {
        if let sending = operations.sending {
            HStack {
                Text("\(sending.rawValue): signing and sending…")
                Spacer()
                ProgressView()
            }
            .accessibilityIdentifier("masternodeOperations.sending")
        }
        if let last = operations.last, let txid = operations.txid {
            Text("\(last.rawValue) sent. It takes effect once a block holds it.")
                .font(.caption)
                .foregroundColor(.green)
                .accessibilityIdentifier("masternodeOperations.sent")
            MasternodeCopyRow(label: "Transaction id", value: txid)
                .accessibilityIdentifier("masternodeOperations.txid")
        }
        if let last = operations.last, let failure = operations.failure {
            Text("\(last.rawValue): \(failure.message)")
                .font(.caption)
                .foregroundColor(failure.mark.tint)
                .accessibilityIdentifier("masternodeOperations.error")
            ReleasePaymentHoldButton(failure: failure) { operations.releaseHold() }
        }
    }
}

// MARK: - Shared form parts

/// Lets the person pick the wallet that pays for a tracked masternode's
/// transaction. A wallet's own masternode is paid for by that wallet.
private struct PayingWalletSection: View {
    let masternode: OperatedMasternode
    @Binding var walletId: Data?

    @EnvironmentObject private var platformState: AppState
    @Query(sort: \PersistentWallet.createdAt) private var wallets: [PersistentWallet]

    private var choices: [PersistentWallet] {
        wallets.filter { $0.networkRaw == platformState.currentNetwork.rawValue }
    }

    var body: some View {
        switch masternode.keys {
        case .wallet:
            EmptyView()
        case .typed:
            Section("Paid By") {
                if choices.isEmpty {
                    Text("There is no wallet on this network to pay the fee.")
                        .foregroundColor(.secondary)
                } else {
                    Picker("Wallet", selection: $walletId) {
                        ForEach(choices) { Text($0.label).tag(Optional($0.walletId)) }
                    }
                    .accessibilityIdentifier("masternodeOperations.wallet")
                }
            }
            .onAppear { if walletId == nil { walletId = choices.first?.walletId } }
        }
    }
}

private struct PortField: View {
    let title: String
    @Binding var text: String
    let identifier: String

    var body: some View {
        TextField(title, text: $text)
            .keyboardType(.numberPad)
            .accessibilityIdentifier(identifier)
    }
}

/// The frame of the three sheets: a form, Cancel, and a submit that asks for
/// confirmation and names the effect.
private struct MasternodeOperationSheet<Content: View>: View {
    let title: String
    let submitTitle: String
    let identifier: String
    let canSubmit: Bool
    let confirmation: String
    let submit: () -> Void
    @ViewBuilder let content: Content

    @Environment(\.dismiss) private var dismiss
    @State private var confirming = false

    var body: some View {
        NavigationStack {
            Form {
                content
                Section {
                    Button(submitTitle, role: .destructive) {
                        Keyboard.close()
                        confirming = true
                    }
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("\(identifier).submit")
                    .confirmationDialog(title, isPresented: $confirming, titleVisibility: .visible) {
                        Button(submitTitle, role: .destructive) {
                            submit()
                            dismiss()
                        }
                        .accessibilityIdentifier("\(identifier).confirm")
                        Button("Cancel", role: .cancel) {}
                    } message: {
                        Text(confirmation)
                    }
                }
            }
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("\(identifier).cancel")
                }
            }
        }
    }
}

private func operatorPayout(_ text: String) -> String? {
    OptionalEntry(text) { $0 }.value
}

/// The operator reward address field the two service forms share.
private struct OperatorPayoutSection: View {
    @Binding var text: String
    let identifier: String

    var body: some View {
        Section {
            TextField("Operator payout address (optional)", text: $text)
                .machineTextEntry()
                .accessibilityIdentifier(identifier)
        } footer: {
            Text("Only for a masternode registered with an operator reward, and required for one: the transaction replaces the address the reward is paid to.")
        }
    }
}

// MARK: - Unban

private struct MasternodeServiceSheet: View {
    let masternode: OperatedMasternode

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @State private var walletId: Data?
    @State private var operatorKey = ""
    @State private var p2pPort = ""
    @State private var payout = ""

    init(masternode: OperatedMasternode) {
        self.masternode = masternode
        _walletId = State(initialValue: masternode.ownWalletId)
    }

    private var port: OptionalEntry<UInt16> { OptionalEntry(p2pPort) { UInt16($0) } }

    private var canSubmit: Bool {
        guard walletId != nil, !port.isInvalid else { return false }
        return masternode.keys != .typed || !operatorKey.isEmpty
    }

    var body: some View {
        MasternodeOperationSheet(
            title: "Unban or Update Service",
            submitTitle: "Send Update",
            identifier: "masternodeService",
            canSubmit: canSubmit,
            confirmation: "This sends a transaction that states the masternode's current service values again. It lifts a PoSe ban, and the wallet pays the network fee.",
            submit: submit
        ) {
            PayingWalletSection(masternode: masternode, walletId: $walletId)
            if case .typed = masternode.keys {
                Section {
                    SecureField("Operator key (hex or base64)", text: $operatorKey)
                        .secretTextEntry()
                        .accessibilityIdentifier("masternodeService.operatorKey")
                } footer: {
                    Text("Used for this one transaction and never stored.")
                }
            }
            if masternode.isEvonode {
                Section {
                    PortField(title: "Platform P2P port", text: $p2pPort, identifier: "masternodeService.p2pPort")
                } footer: {
                    Text("The masternode list may not carry it. Enter the port the evonode is configured with.")
                }
            }
            OperatorPayoutSection(text: $payout, identifier: "masternodeService.operatorPayout")
        }
        .onDisappear { operatorKey = "" }
    }

    private func submit() {
        guard let walletId else { return }
        let proTxHash = masternode.proTxHash
        let port = port.value
        let payout = operatorPayout(payout)
        let manager = walletManager
        switch masternode.keys {
        case .wallet(_, _, let operatorKeyIndex):
            guard let operatorKeyIndex else { return }
            MasternodeOperations.of(proTxHash).send(.updateService) {
                try await manager.masternodeUpdateService(
                    walletId: walletId, proTxHash: proTxHash, operatorKeyIndex: operatorKeyIndex,
                    platformP2PPort: port, operatorPayoutAddress: payout)
            }
        case .typed:
            let key = operatorKey.trimmingCharacters(in: .whitespacesAndNewlines)
            MasternodeOperations.of(proTxHash).send(.updateService) {
                try await manager.trackedMasternodeUpdateService(
                    walletId: walletId, proTxHash: proTxHash, operatorKey: key,
                    platformP2PPort: port, operatorPayoutAddress: payout)
            }
        }
    }
}

// MARK: - Key rotation

private struct MasternodeRotationSheet: View {
    let masternode: OperatedMasternode

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @State private var walletId: Data?
    @State private var ownerKey = ""
    @State private var payout = ""
    @State private var operatorCandidates: [ProviderKeyCandidate] = []
    @State private var votingCandidates: [ProviderKeyCandidate] = []
    @State private var loading = false
    @State private var loadError: String?
    /// `nil` keeps the current key.
    @State private var newOperatorKey: UInt32?
    @State private var newVotingKey: UInt32?

    init(masternode: OperatedMasternode) {
        self.masternode = masternode
        _walletId = State(initialValue: masternode.ownWalletId)
    }

    private var canSubmit: Bool {
        guard walletId != nil, newOperatorKey != nil || newVotingKey != nil,
              OptionalEntry(payout, parse: { $0 }).value != nil
        else { return false }
        return masternode.keys != .typed || !ownerKey.isEmpty
    }

    var body: some View {
        MasternodeOperationSheet(
            title: "Rotate Keys",
            submitTitle: "Rotate Keys",
            identifier: "masternodeRotation",
            canSubmit: canSubmit,
            confirmation: MasternodeRotationText.confirmation(
                rotatesOperator: newOperatorKey != nil, rotatesVoting: newVotingKey != nil,
                payoutAddress: payout.trimmingCharacters(in: .whitespacesAndNewlines)),
            submit: submit
        ) {
            PayingWalletSection(masternode: masternode, walletId: $walletId)
            if case .typed = masternode.keys {
                Section {
                    SecureField("Owner key (WIF or 64 hex characters)", text: $ownerKey)
                        .secretTextEntry()
                        .accessibilityIdentifier("masternodeRotation.ownerKey")
                } footer: {
                    Text("Used for this one transaction and never stored.")
                }
            }
            candidatesSection
            Section {
                TextField("Payout address", text: $payout)
                    .machineTextEntry()
                    .accessibilityIdentifier("masternodeRotation.payoutAddress")
            } footer: {
                Text("The transaction replaces the payout address, so it always states one. The address filled in is the last one this device knows and may be out of date: compare it with the masternode's current one before you send.")
                    .accessibilityIdentifier("masternodeRotation.payoutNote")
            }
            if newOperatorKey != nil {
                Section {
                    Label(MasternodeRotationText.operatorWarning, systemImage: "exclamationmark.triangle.fill")
                        .font(.footnote)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("masternodeRotation.operatorWarning")
                }
            }
        }
        .onAppear { if payout.isEmpty { payout = masternode.payoutAddress ?? "" } }
        .onDisappear { ownerKey = "" }
        .task(id: walletId) { await loadCandidates() }
    }

    private var candidatesSection: some View {
        Section {
            if loading { ProgressView() }
            if let loadError {
                Text(loadError)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("masternodeRotation.loadError")
            }
            picker("New operator key", operatorCandidates, $newOperatorKey, "masternodeRotation.operator")
            picker("New voting key", votingCandidates, $newVotingKey, "masternodeRotation.voting")
        } header: {
            Text("New Keys")
        } footer: {
            Text("Keys of the paying wallet. The network refuses an operator key another masternode uses.")
        }
    }

    private func picker(
        _ title: String, _ candidates: [ProviderKeyCandidate], _ selection: Binding<UInt32?>, _ identifier: String
    ) -> some View {
        Picker(title, selection: selection) {
            Text("Keep current").tag(UInt32?.none)
            ForEach(candidates, id: \.index) { candidate in
                Text(MasternodeRotationText.candidate(candidate)).tag(Optional(candidate.index))
            }
        }
        .accessibilityIdentifier(identifier)
    }

    private func loadCandidates() async {
        operatorCandidates = []
        votingCandidates = []
        newOperatorKey = nil
        newVotingKey = nil
        loadError = nil
        guard let walletId else { return }
        loading = true
        do {
            let operators = try await walletManager.providerKeyCandidates(walletId: walletId, kind: .operatorBLS)
            let voting = try await walletManager.providerKeyCandidates(walletId: walletId, kind: .votingECDSA)
            guard self.walletId == walletId else { return }
            operatorCandidates = operators
            votingCandidates = voting
        } catch {
            guard self.walletId == walletId else { return }
            loadError = "The wallet's keys could not be read: \(error.localizedDescription)"
        }
        loading = false
    }

    private func submit() {
        guard let walletId else { return }
        let proTxHash = masternode.proTxHash
        let operatorIndex = newOperatorKey
        let votingIndex = newVotingKey
        let payout = payout.trimmingCharacters(in: .whitespacesAndNewlines)
        let manager = walletManager
        let operations = MasternodeOperations.of(proTxHash)
        guard operations.canSend else { return }
        let send: @MainActor () async throws -> Data
        switch masternode.keys {
        case .wallet(_, let ownerKeyIndex, _):
            guard let ownerKeyIndex else { return }
            send = {
                try await manager.masternodeUpdateRegistrar(
                    walletId: walletId, proTxHash: proTxHash, ownerKeyIndex: ownerKeyIndex,
                    newOperatorKeyIndex: operatorIndex, newVotingKeyIndex: votingIndex, payoutAddress: payout)
            }
        case .typed:
            let key = ownerKey.trimmingCharacters(in: .whitespacesAndNewlines)
            send = {
                try await manager.trackedMasternodeUpdateRegistrar(
                    walletId: walletId, proTxHash: proTxHash, ownerKey: key,
                    newOperatorKeyIndex: operatorIndex, newVotingKeyIndex: votingIndex, payoutAddress: payout)
            }
        }
        let masternode = masternode
        operations.send(.rotateKeys) {
            guard let operatorIndex else { return try await send() }
            return try await MasternodeServiceValues.rotating(
                masternode, to: .init(walletId: walletId, index: operatorIndex), send: send)
        }
    }
}

/// The words of the rotation form.
enum MasternodeRotationText {
    static let operatorWarning =
        "Rotating the operator key bans the masternode at once. It earns nothing until you configure the node with the new key and send Reactivate After Rotation."

    static func confirmation(rotatesOperator: Bool, rotatesVoting: Bool, payoutAddress: String) -> String {
        var parts: [String] = []
        if rotatesOperator { parts.append(operatorWarning) }
        if rotatesVoting { parts.append("The current voting key can no longer vote for this masternode.") }
        parts.append("The masternode's rewards will be paid to \(payoutAddress).")
        parts.append("The wallet pays the network fee.")
        return parts.joined(separator: " ")
    }

    /// "#3 yXa1…, unused" or "#0 8f2c…, used by a1b2c3…d4e5f6".
    static func candidate(_ candidate: ProviderKeyCandidate) -> String {
        let key = candidate.address ?? candidate.publicKey.toHexString()
        let use = candidate.usedByProTxHash.map { "used by \(MasternodeDisplay.proTxHashShort($0))" } ?? "unused"
        return "#\(candidate.index) \(key.prefix(10))…, \(use)"
    }
}

// MARK: - Reactivation

private struct MasternodeReactivationSheet: View {
    let masternode: OperatedMasternode

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @State private var walletId: Data?
    @State private var operatorKeyIndex = ""
    @State private var service = ""
    @State private var nodeId = ""
    @State private var p2pPort = ""
    @State private var httpPort = ""
    @State private var payout = ""
    @State private var prefilled = false

    init(masternode: OperatedMasternode) {
        self.masternode = masternode
        _walletId = State(initialValue: masternode.ownWalletId)
    }

    private var index: OptionalEntry<UInt32> { OptionalEntry(operatorKeyIndex) { UInt32($0) } }
    private var p2p: OptionalEntry<UInt16> { OptionalEntry(p2pPort) { UInt16($0) } }
    private var http: OptionalEntry<UInt16> { OptionalEntry(httpPort) { UInt16($0) } }
    private var node: OptionalEntry<Data> { OptionalEntry(nodeId) { Data(hexString: $0) } }

    private var canSubmit: Bool {
        guard walletId != nil, index.value != nil, OptionalEntry(service, parse: { $0 }).value != nil else { return false }
        return !masternode.isEvonode || (p2p.value != nil && http.value != nil && node.value != nil)
    }

    var body: some View {
        MasternodeOperationSheet(
            title: "Reactivate After Rotation",
            submitTitle: "Reactivate",
            identifier: "masternodeReactivation",
            canSubmit: canSubmit,
            confirmation: "This sends a transaction that sets the masternode's service values to the ones entered here and lifts its ban. The node must already run with the new operator key. The wallet pays the network fee.",
            submit: submit
        ) {
            PayingWalletSection(masternode: masternode, walletId: $walletId)
            Section {
                TextField("Operator key index", text: $operatorKeyIndex)
                    .keyboardType(.numberPad)
                    .accessibilityIdentifier("masternodeReactivation.operatorKeyIndex")
                if let note = MasternodeServiceValues.stored(for: masternode.proTxHash)?.uncertainKeyNote {
                    Text(note)
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("masternodeReactivation.uncertainKey")
                }
            } footer: {
                Text("The key of the paying wallet that the rotation moved the operator to.")
            }
            Section {
                TextField("Service address (ip:port)", text: $service)
                    .machineTextEntry()
                    .accessibilityIdentifier("masternodeReactivation.service")
                if masternode.isEvonode {
                    TextField("Platform node id (hex)", text: $nodeId)
                        .machineTextEntry()
                        .accessibilityIdentifier("masternodeReactivation.nodeId")
                    PortField(title: "Platform P2P port", text: $p2pPort, identifier: "masternodeReactivation.p2pPort")
                    PortField(title: "Platform HTTP port", text: $httpPort, identifier: "masternodeReactivation.httpPort")
                }
            } header: {
                Text("Service Values")
            } footer: {
                Text("Filled with what the masternode served with before the rotation, where this device knows it.")
            }
            OperatorPayoutSection(text: $payout, identifier: "masternodeReactivation.operatorPayout")
        }
        .onAppear(perform: prefill)
    }

    private func prefill() {
        guard !prefilled else { return }
        prefilled = true
        let kept = MasternodeServiceValues.stored(for: masternode.proTxHash)
        service = kept?.serviceAddress ?? masternode.serviceAddress ?? ""
        nodeId = (kept?.platformNodeId ?? masternode.platformNodeId)?.toHexString() ?? ""
        httpPort = (kept?.platformHTTPPort ?? masternode.platformHTTPPort).map(String.init) ?? ""
        var held: UInt32?
        if case .wallet(_, _, let index) = masternode.keys { held = index }
        operatorKeyIndex = (kept?.reactivationKey?.index ?? held).map(String.init) ?? ""
        // The index is of that wallet's keys, so that wallet has to sign.
        if masternode.ownWalletId == nil, let keyWallet = kept?.reactivationKey?.walletId,
           walletManager.wallet(for: keyWallet) != nil {
            walletId = keyWallet
        }
    }

    private func submit() {
        guard let walletId, let index = index.value else { return }
        let proTxHash = masternode.proTxHash
        let service = service.trimmingCharacters(in: .whitespacesAndNewlines)
        let isEvonode = masternode.isEvonode
        let node = isEvonode ? node.value : nil
        let p2p = isEvonode ? p2p.value : nil
        let http = isEvonode ? http.value : nil
        let payout = operatorPayout(payout)
        let manager = walletManager
        MasternodeOperations.of(proTxHash).send(.reactivate) {
            try await manager.masternodeUpdateServiceWithValues(
                walletId: walletId, proTxHash: proTxHash, operatorKeyIndex: index, serviceAddress: service,
                platformNodeId: node, platformP2PPort: p2p, platformHTTPPort: http,
                operatorPayoutAddress: payout)
        }
    }
}
