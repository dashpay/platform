import SwiftData
import SwiftDashSDK
import SwiftUI

/// Developer screen: send a write and show what the proof of its result
/// established (SYS-19). The other screens use the calls that return the
/// value alone.
struct WriteEvidenceView: View {
    @EnvironmentObject private var appState: AppState
    @Query private var identities: [PersistentIdentity]
    @State private var selectedIdentityId: Data?

    private var senders: [PersistentIdentity] {
        identities
            .filter { $0.network == appState.currentNetwork && $0.wallet != nil }
            .sorted { $0.identityIndex < $1.identityIndex }
    }

    private var sender: PersistentIdentity? {
        senders.first { $0.identityId == selectedIdentityId } ?? senders.first
    }

    var body: some View {
        Form {
            if let sender {
                Section("Sent By") {
                    Picker(
                        "Identity",
                        selection: Binding(get: { sender.identityId }, set: { selectedIdentityId = $0 })
                    ) {
                        ForEach(senders, id: \.identityId) { Text($0.displayName).tag($0.identityId) }
                    }
                    .accessibilityIdentifier("writeEvidence.identity")
                }
                WriteEvidenceForm(sender: sender, model: .of(sender.identityId))
                    .id(sender.identityId)
            } else {
                Text("No identity of a wallet is on \(appState.currentNetwork.displayName).")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("writeEvidence.noIdentity")
            }
        }
        .navigationTitle("Write Evidence")
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct WriteEvidenceForm: View {
    let sender: PersistentIdentity
    @ObservedObject var model: WriteEvidenceModel

    enum Write: String, CaseIterable {
        case transfer = "Credit transfer"
        case document = "Document create"
    }

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @State private var write = Write.transfer
    @State private var recipient = ""
    @State private var amount = ""
    @State private var contractId = ""
    @State private var documentType = ""
    @State private var properties = "{}"

    private var wallet: ManagedPlatformWallet? {
        sender.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    var body: some View {
        writeSection
        if let failure = model.failure {
            Section(failure.title) {
                Text(failure.message)
                    .font(.caption)
                    .foregroundColor(failure.mark.tint)
                    .accessibilityIdentifier("writeEvidence.error")
                ReleasePaymentHoldButton(failure: failure) { model.releaseHold() }
            }
        }
        if let written = model.written {
            Section("Result") {
                Text(written.value)
                    .font(.footnote)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("writeEvidence.value")
            }
            ForEach(WaitEvidenceText.steps(written.evidence)) { stepSection($0) }
        }
    }

    private var writeSection: some View {
        Section {
            Picker("Write", selection: $write) {
                ForEach(Write.allCases, id: \.self) { Text($0.rawValue).tag($0) }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("writeEvidence.kind")
            switch write {
            case .transfer:
                TextField("Recipient identity id", text: $recipient)
                    .machineTextEntry()
                    .accessibilityIdentifier("writeEvidence.recipient")
                TextField("Amount (credits)", text: $amount)
                    .keyboardType(.numberPad)
                    .accessibilityIdentifier("writeEvidence.amount")
            case .document:
                TextField("Contract id", text: $contractId)
                    .machineTextEntry()
                    .accessibilityIdentifier("writeEvidence.contractId")
                TextField("Document type", text: $documentType)
                    .machineTextEntry()
                    .accessibilityIdentifier("writeEvidence.documentType")
                PlainTextEditor(
                    text: $properties, textStyle: .footnote,
                    accessibilityIdentifier: "writeEvidence.properties")
                    .frame(minHeight: 80)
            }
            Button(action: send) {
                HStack {
                    Text("Send and Show the Evidence")
                    Spacer()
                    if model.isSending { ProgressView() }
                }
            }
            .disabled(!model.canSend || request == nil || wallet == nil)
            .accessibilityIdentifier("writeEvidence.submit")
        } header: {
            Text("Write")
        } footer: {
            Text("This sends a real write and pays its fee.")
        }
    }

    private func stepSection(_ step: WaitEvidenceText.Step) -> some View {
        Section(step.title) {
            switch step.content {
            case .unavailable(let text):
                Text(text)
                    .accessibilityIdentifier("waitEvidence.unavailable")
            case .waited(let waited):
                row("Guarantee", waited.guarantee, "waitEvidence.guarantee")
                row("Execution proved", waited.executionProved, "waitEvidence.executionProved")
                row("Sender's balance after", waited.ownerBalance, "waitEvidence.ownerBalance")
                row("Block", waited.block, "waitEvidence.block")
                row("Receipt", waited.receipt, "waitEvidence.receipt")
                VStack(alignment: .leading, spacing: 4) {
                    Text("State before the block").foregroundColor(.secondary)
                    ForEach(Array(waited.stateBefore.enumerated()), id: \.offset) { _, line in
                        Text(line).font(.footnote)
                    }
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("waitEvidence.stateBefore")
            }
        }
    }

    private func row(_ label: String, _ value: String, _ identifier: String) -> some View {
        LabeledContent(label, value: value)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(identifier)
    }

    private enum Request {
        case transfer(to: Data, credits: UInt64)
        case document(contract: Data, type: String, json: String)
    }

    private var request: Request? {
        switch write {
        case .transfer:
            guard let id = identifier(recipient), let credits = UInt64(amount), credits > 0 else { return nil }
            return .transfer(to: id, credits: credits)
        case .document:
            guard let id = identifier(contractId), !documentType.isEmpty,
                  DeleteDocumentByValues.isObject(properties) else { return nil }
            return .document(contract: id, type: documentType, json: properties)
        }
    }

    private func identifier(_ text: String) -> Data? {
        Data.identifier(fromBase58: text.trimmingCharacters(in: .whitespacesAndNewlines))
            .flatMap { $0.count == 32 ? $0 : nil }
    }

    private func send() {
        guard let request, let wallet else { return }
        Keyboard.close()
        let senderId = sender.identityId
        let signer = KeychainSigner(modelContainer: modelContext.container, network: sender.network)
        Task {
            await model.send {
                switch request {
                case .transfer(let recipient, let credits):
                    let evidence = try await wallet.transferCreditsWithWaitResult(
                        fromIdentityId: senderId, toIdentityId: recipient, amount: credits, signer: signer)
                    return .init(
                        value: "Transferred \(credits) credits to \(recipient.toBase58String())", evidence: evidence)
                case .document(let contract, let type, let json):
                    let result = try await wallet.createDocumentWithWaitResult(
                        ownerIdentityId: senderId, contractId: contract, documentType: type,
                        propertiesJSON: json, signer: signer)
                    return .init(
                        value: "Created document \(result.value.0.toBase58String())", evidence: result.evidence)
                }
            }
        }
    }
}
