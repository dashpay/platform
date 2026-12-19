import SwiftData
import SwiftDashSDK
import SwiftUI

/// Composes an atomic batch of document and token items and sends it through
/// the wallet (`ManagedPlatformWallet.executeBatch`), which chooses the
/// signing key, signs the whole list once and keeps a record of the batch
/// until a proof resolves it.
///
/// The screen shows the outcome in its two parts (the final state the proof
/// shows, and the receipt that proves execution, or its absence), or the
/// typed error with the signed batch. Once a batch was signed and may still
/// execute, or executed, its items are not offered for sending again.
///
/// For the chosen identity it lists the batches the wallet's store still
/// holds unresolved (`ManagedPlatformWallet.listPendingBatches`), so a
/// restarted app shows what an earlier run signed, and **Resolve** checks one
/// by proof (`resolvePendingBatch`) without signing or sending anything.
/// Nothing new is signed until that list has been read. Everything here is
/// transient view state: the records live in the wallet's store.
struct BatchTransactionsView: View {
    @EnvironmentObject private var appState: AppState
    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Query private var allIdentities: [PersistentIdentity]

    private enum Outcome {
        case executed(BatchResult)
        case failed(BatchError)
    }

    /// The wallet's unresolved batches for the chosen identity.
    private enum PendingBatches {
        case loading
        case loaded([BatchIntent])
        case failed(String)
    }

    /// What reloads the pending list: another identity, or a new read after
    /// a submit, a resolve or **Refresh**.
    private struct PendingKey: Hashable {
        let identityId: Data?
        let revision: Int
    }

    @State private var signerIdentityId: Data?
    @State private var builder = BatchBuilder()
    @State private var userFeeIncreaseText = ""
    @State private var showingComposer = false
    @State private var isSubmitting = false
    @State private var outcome: Outcome?
    /// The items went out: they executed, or were signed and may still
    /// execute. Sending them again would sign them again.
    @State private var itemsSent = false
    @State private var pending: PendingBatches = .loading
    @State private var pendingRevision = 0
    /// The intent being resolved, while its resolution runs.
    @State private var resolvingIntentId: Data?
    /// What the last resolution left to say: nothing proved yet, or why it
    /// failed.
    @State private var recoveryMessage: String?
    /// Records a resolution settled. They leave the wallet's store, so the
    /// pending list no longer shows them.
    @State private var settledBatches: [BatchIntent] = []

    /// Identities a loaded wallet holds on the current network.
    private var identities: [PersistentIdentity] {
        allIdentities.filter { identity in
            guard let walletId = identity.wallet?.walletId else { return false }
            return identity.network == appState.currentNetwork && walletManager.wallet(for: walletId) != nil
        }
    }

    private var signerIdentity: PersistentIdentity? {
        identities.first { $0.identityId == signerIdentityId }
    }

    private var userFeeIncrease: UInt16? {
        let text = userFeeIncreaseText.trimmingCharacters(in: .whitespaces)
        return text.isEmpty ? 0 : UInt16(text)
    }

    /// A submit or a resolution is running.
    private var isWorking: Bool {
        isSubmitting || resolvingIntentId != nil
    }

    private var pendingRead: Bool {
        if case .loaded = pending { return true }
        return false
    }

    /// The record a resolution settled for `intent`, if any.
    private func settled(_ intent: BatchIntent?) -> BatchIntent? {
        guard let intent else { return nil }
        return settledBatches.first { $0.intentId == intent.intentId }
    }

    var body: some View {
        Form {
            signerSection
            pendingSections
            itemsSection
            submitSection
            switch outcome {
            case .executed(let result):
                BatchResultSections(result: result, settled: settled(result.intent))
            case .failed(let error):
                BatchErrorSections(error: error, settled: settled(error.intent))
            case nil:
                EmptyView()
            }
        }
        .navigationTitle("Batch Transactions")
        .navigationBarTitleDisplayMode(.inline)
        .sheet(isPresented: $showingComposer) {
            BatchItemComposerView { builder.add($0) }
        }
        .task(id: PendingKey(identityId: signerIdentityId, revision: pendingRevision)) {
            await loadPendingBatches()
        }
        .onChange(of: signerIdentityId) { _, _ in
            recoveryMessage = nil
        }
    }

    // MARK: Sections

    private var signerSection: some View {
        Section {
            Picker("Identity", selection: $signerIdentityId) {
                Text("Choose an identity").tag(Data?.none)
                ForEach(identities, id: \.identityId) { identity in
                    Text(identity.displayName).tag(Data?.some(identity.identityId))
                }
            }
            .accessibilityIdentifier("batch.signerPicker")
            TextField("Fee increase (optional)", text: $userFeeIncreaseText)
                .keyboardType(.numberPad)
                .accessibilityIdentifier("batch.userFeeIncrease")
        } header: {
            Text("Signer")
        } footer: {
            Text("The wallet chooses the signing key: an authentication key at the highest level any item demands. The fee increase applies to the whole batch.")
        }
        .disabled(isWorking)
    }

    @ViewBuilder
    private var pendingSections: some View {
        if signerIdentity != nil {
            Section {
                if case .failed(let message) = pending {
                    Text("Pending batches unavailable, so nothing new is signed. \(message)")
                        .foregroundColor(.red)
                        .accessibilityIdentifier("batch.pending.error")
                } else if case .loaded(let records) = pending {
                    if records.isEmpty {
                        Text("No pending batches for this identity.")
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("batch.pending.empty")
                    }
                } else {
                    HStack {
                        ProgressView().controlSize(.small)
                        Text("Reading pending batches…")
                    }
                }
                if let recoveryMessage {
                    Text(recoveryMessage)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("batch.pending.recoveryMessage")
                }
                Button("Refresh") { pendingRevision += 1 }
                    .disabled(isWorking)
                    .accessibilityIdentifier("batch.pending.refresh")
            } header: {
                Text("Pending batches")
            } footer: {
                Text("Batches this identity signed that no proof has resolved yet, read from the wallet's store, also after a restart. Resolve checks proofs only: it signs and sends nothing.")
            }
            if case .loaded(let records) = pending {
                ForEach(records, id: \.intentId) { record in
                    PendingBatchSection(
                        record: record,
                        isResolving: resolvingIntentId == record.intentId,
                        canResolve: !isWorking
                    ) {
                        Task { await resolve(record) }
                    }
                }
            }
            ForEach(settledBatches.filter { $0.wallet?.identityId == signerIdentityId }, id: \.intentId) { record in
                BatchIntentSection(intent: record, title: "Resolved batch", idPrefix: "batch.resolved")
            }
        }
    }

    private var itemsSection: some View {
        Section {
            if builder.items.isEmpty {
                Text("No items yet")
                    .foregroundColor(.secondary)
            }
            ForEach(Array(builder.items.enumerated()), id: \.offset) { index, item in
                VStack(alignment: .leading, spacing: 2) {
                    Text("#\(index) \(item.title)")
                        .font(.subheadline.weight(.semibold))
                    Text(item.detail)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .lineLimit(2)
                }
                .accessibilityIdentifier("batch.item.\(index)")
            }
            .onDelete { offsets in
                for index in offsets.sorted(by: >) { builder.remove(at: index) }
            }
            .deleteDisabled(itemsSent || isSubmitting)
            Button {
                showingComposer = true
            } label: {
                Label("Add Item", systemImage: "plus.circle")
            }
            .disabled(itemsSent || isSubmitting)
            .accessibilityIdentifier("batch.addItem")
        } header: {
            Text("Items (wire order)")
        } footer: {
            Text("All items are signed once and execute all or nothing. Nothing is ever sent item by item.")
        }
    }

    @ViewBuilder
    private var submitSection: some View {
        Section {
            if itemsSent {
                Button("Start a New Batch", role: .destructive) {
                    builder = BatchBuilder()
                    outcome = nil
                    itemsSent = false
                }
                .accessibilityIdentifier("batch.newBatch")
            } else {
                Button {
                    Task { await submit() }
                } label: {
                    HStack {
                        Text("Sign and Send Batch")
                        if isSubmitting {
                            Spacer()
                            ProgressView().controlSize(.small)
                        }
                    }
                }
                .disabled(
                    signerIdentity == nil || builder.items.isEmpty || userFeeIncrease == nil || isWorking
                        || !pendingRead
                )
                .accessibilityIdentifier("batch.submit")
            }
        } footer: {
            if userFeeIncrease == nil {
                Text("The fee increase is a whole number from 0 to 65535.")
                    .foregroundColor(.red)
            }
        }
    }

    // MARK: Pending batches

    private func loadPendingBatches() async {
        pending = .loading
        guard let identity = signerIdentity,
              let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else { return }
        do {
            let records = try await wallet.listPendingBatches(identityId: identity.identityId)
            // Another identity or a newer read replaced this one.
            guard !Task.isCancelled else { return }
            pending = .loaded(records)
        } catch {
            guard !Task.isCancelled else { return }
            pending = .failed(error.localizedDescription)
        }
    }

    private func resolve(_ record: BatchIntent) async {
        // The check and the flag run before the first suspension, so a second
        // tap never starts a second resolution or a submit beside it.
        guard !isWorking,
              let identity = signerIdentity,
              let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else { return }
        resolvingIntentId = record.intentId
        recoveryMessage = nil
        defer {
            resolvingIntentId = nil
            pendingRevision += 1
        }
        do {
            let updated = try await wallet.resolvePendingBatch(
                identityId: identity.identityId, intentId: record.intentId)
            if updated.mayStillExecute {
                recoveryMessage = "No proof has settled this batch yet. Its nonces stay held; resolve it again later."
            } else {
                settledBatches.removeAll { $0.intentId == updated.intentId }
                settledBatches.append(updated)
            }
        } catch let error as BatchError {
            recoveryMessage = error.localizedDescription
        } catch {
            // The wrapper throws only `BatchError`; anything else is read as
            // a batch that may still execute.
            recoveryMessage = "The batch could not be resolved and may still execute: \(error.localizedDescription)"
        }
    }

    // MARK: Submit

    private func submit() async {
        // A second tap can queue another submit before the button disables;
        // the check and the flag below run before the first suspension, so
        // it never signs the same items while the first is in flight.
        guard !isWorking, !itemsSent, pendingRead else { return }
        guard let identity = signerIdentity,
              let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId),
              let feeIncrease = userFeeIncrease else { return }
        isSubmitting = true
        outcome = nil
        defer {
            isSubmitting = false
            // A signed batch the call kept is listed with the others.
            pendingRevision += 1
        }
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        do {
            let result = try await wallet.executeBatch(
                builder.items,
                identityId: identity.identityId,
                userFeeIncrease: feeIncrease,
                signer: signer
            )
            outcome = .executed(result)
            itemsSent = true
        } catch let error as BatchError {
            outcome = .failed(error)
            if case .signedNotSent(_, _, let isRetryable) = error {
                // Never sent, so it cannot execute: the wallet says whether
                // the same items may be signed again.
                itemsSent = !isRetryable
            } else {
                itemsSent = error.mayStillExecute || error.intent != nil
            }
        } catch {
            // The wrapper throws only `BatchError`; anything else is read as
            // an outcome that may have executed, never as one that did not.
            outcome = .failed(.unreadableOutcome(error.localizedDescription))
            itemsSent = true
        }
        _ = signer  // keepalive: see KeychainSigner lifetime contract.
    }
}

// MARK: - Outcome

private struct BatchResultSections: View {
    let result: BatchResult
    /// The record a later resolution settled for this batch.
    let settled: BatchIntent?

    var body: some View {
        Section("Execution") {
            if let receipt = result.receipt {
                LabeledContent("Block", value: "\(receipt.blockHeight)")
                LabeledContent("Result code", value: "\(receipt.code)")
                LabeledContent("Gas used", value: "\(receipt.gasUsed)")
                Text(receipt.code == 0
                     ? "The receipt proves the batch executed, every item of it."
                     : "The receipt proves a refusal that was included and paid.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                Text("No receipt: this answer does not prove execution.")
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("batch.result.noReceipt")
            }
        }
        Section {
            LabeledContent("Guarantee", value: result.guarantee.displayText)
            LabeledContent("Signer balance", value: result.ownerBalance.map { "\($0) credits" } ?? "not shown")
            ForEach(Array(result.batchEntries.enumerated()), id: \.offset) { _, entry in
                BatchEntryRow(entry: entry)
            }
        } header: {
            Text("Final state at height \(result.metadata.height)")
        }
        ForEach(Array(result.items.enumerated()), id: \.offset) { _, item in
            Section("Item #\(item.itemIndex): \(item.kind.displayText)") {
                if item.entries.isEmpty {
                    Text("No entries").foregroundColor(.secondary)
                }
                ForEach(Array(item.entries.enumerated()), id: \.offset) { _, entry in
                    BatchEntryRow(entry: entry)
                }
            }
        }
        if let intent = settled ?? result.intent {
            BatchIntentSection(intent: intent)
        }
    }
}

private struct BatchEntryRow: View {
    let entry: StateEntry

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(entry.key.displayText)
                .font(.caption.weight(.semibold))
            Text(entry.state.displayText)
                .font(.caption)
                .foregroundColor(.secondary)
        }
    }
}

private struct BatchErrorSections: View {
    let error: BatchError
    /// The record a later resolution settled for this batch: a proof that it
    /// can no longer execute lifts the warning below.
    let settled: BatchIntent?

    var body: some View {
        if error.mayStillExecute && settled?.mayStillExecute != false {
            Section {
                Label(
                    "This batch was signed and may still execute. Do not sign these items again, together or one by one, until a proof resolves it.",
                    systemImage: "exclamationmark.triangle.fill"
                )
                .foregroundColor(.red)
                .accessibilityIdentifier("batch.error.doNotResign")
            }
        }
        Section("Error") {
            switch error {
            case let .insufficientBalance(required, found, _):
                Text("Insufficient balance")
                LabeledContent("Required", value: "\(required) credits")
                LabeledContent("Found", value: "\(found) credits")
            case let .refused(refusal, _):
                Text("Refused")
                LabeledContent("Proved included and paid", value: refusal.provedIncludedPaid ? "yes" : "no")
                if let receipt = refusal.receipt {
                    LabeledContent("Receipt", value: "block \(receipt.blockHeight), code \(receipt.code)")
                }
                LabeledContent("Item (unproved)", value: refusal.hint.itemIndex.map { "#\($0)" } ?? "the whole batch")
                    .accessibilityIdentifier("batch.error.itemIndex")
                LabeledContent("Code (unproved)", value: "\(refusal.hint.consensusCode)")
                Text(refusal.hint.message)
                    .font(.caption)
                    .foregroundColor(.secondary)
            case let .missingDetail(code, message, itemIndex, receipt, provedIncludedPaid, _):
                Text("Refused with code \(code)")
                LabeledContent("Proved included and paid", value: provedIncludedPaid ? "yes" : "no")
                if let receipt {
                    LabeledContent("Receipt", value: "block \(receipt.blockHeight), code \(receipt.code)")
                }
                LabeledContent("Item (unproved)", value: itemIndex.map { "#\($0)" } ?? "the whole batch")
                Text(message).font(.caption).foregroundColor(.secondary)
            case let .executionNotProved(message, _):
                Text("Execution not proved")
                Text(message).font(.caption).foregroundColor(.secondary)
            case let .unresolvedAfterSigning(message, _):
                Text("Signed, then the call failed")
                Text(message).font(.caption).foregroundColor(.secondary)
            case let .signedNotSent(message, _, isRetryable):
                Text("Signed, never sent")
                Text(isRetryable
                     ? "The wallet could not keep the signed batch, so nothing was sent and it cannot execute. These items can be sent again."
                     : "The wallet could not keep the signed batch, so nothing was sent and it cannot execute.")
                    .font(.caption)
                Text(message).font(.caption).foregroundColor(.secondary)
            case .sdkError(let message):
                Text("Not sent")
                Text(message).font(.caption).foregroundColor(.secondary)
            case .unreadableOutcome(let message):
                Text("Outcome unreadable")
                Text(message).font(.caption).foregroundColor(.secondary)
            case .resolutionFailed(let underlying, _):
                Text("Not resolved")
                Text(underlying.localizedDescription).font(.caption).foregroundColor(.secondary)
            }
        }
        .accessibilityIdentifier("batch.error")
        if let intent = settled ?? error.intent {
            BatchIntentSection(intent: intent)
        }
    }
}

private struct BatchIntentSection: View {
    let intent: BatchIntent
    var title = "Signed batch"
    var idPrefix = "batch.intent"

    var body: some View {
        Section(title) {
            BatchIntentRows(intent: intent, idPrefix: idPrefix)
        }
    }
}

/// One batch the wallet's store holds unresolved, with what it reserved and
/// a **Resolve** that checks it by proof.
private struct PendingBatchSection: View {
    let record: BatchIntent
    let isResolving: Bool
    let canResolve: Bool
    let onResolve: () -> Void

    private var tag: String { String(record.intentId.toHexString().prefix(16)) }

    var body: some View {
        Section("Pending batch") {
            BatchIntentRows(intent: record, idPrefix: "batch.pending.\(tag)")
            if record.mayStillExecute {
                Label(
                    "This batch may still execute. Do not sign its items again until a proof resolves it.",
                    systemImage: "exclamationmark.triangle.fill"
                )
                .font(.caption)
                .foregroundColor(.red)
            }
            Button(action: onResolve) {
                HStack {
                    Text("Resolve")
                    if isResolving {
                        Spacer()
                        ProgressView().controlSize(.small)
                    }
                }
            }
            .disabled(!canResolve)
            .accessibilityIdentifier("batch.pending.resolve.\(tag)")
        }
    }
}

/// What a signed batch's record says: its intent, state and attempts, and
/// the wallet's nonces for it.
private struct BatchIntentRows: View {
    let intent: BatchIntent
    let idPrefix: String

    var body: some View {
        LabeledContent("Intent", value: intent.intentId.toHexString().prefix(16) + "…")
        LabeledContent("State", value: intent.state.displayText)
            .accessibilityIdentifier("\(idPrefix).state")
        ForEach(Array(intent.attempts.enumerated()), id: \.offset) { index, attempt in
            LabeledContent("Attempt \(index + 1) (\(attempt.form.displayText))",
                           value: attempt.id.toHexString().prefix(16) + "…")
        }
        if let wallet = intent.wallet {
            LabeledContent("First contract", value: wallet.firstContract.toBase58().prefix(12) + "…")
                .accessibilityIdentifier("\(idPrefix).firstContract")
            ForEach(Array(wallet.nonces.enumerated()), id: \.offset) { _, range in
                LabeledContent("Reserved nonces", value: range.displayText)
            }
            ForEach(Array(wallet.heldNonces.enumerated()), id: \.offset) { _, range in
                LabeledContent("Held nonces", value: range.displayText)
            }
        }
    }
}

// MARK: - Display text

private extension BatchItem {
    var title: String {
        switch self {
        case .documentCreate: return "Document create"
        case .documentReplace: return "Document replace"
        case .documentDelete: return "Document delete"
        case .documentTransfer: return "Document transfer"
        case .documentUpdatePrice: return "Document update price"
        case .documentPurchase: return "Document purchase"
        case .tokenMint: return "Token mint"
        case .tokenBurn: return "Token burn"
        case .tokenTransfer: return "Token transfer"
        case .tokenFreeze: return "Token freeze"
        case .tokenUnfreeze: return "Token unfreeze"
        case .tokenDestroyFrozenFunds: return "Token destroy frozen funds"
        case .tokenClaim: return "Token claim"
        case .tokenEmergencyAction: return "Token emergency action"
        case .tokenSetPrice: return "Token set price"
        case .tokenDirectPurchase: return "Token direct purchase"
        }
    }

    var detail: String {
        switch self {
        case let .documentCreate(contractId, documentType, _, _, _, _):
            return "\(documentType) on \(contractId.toBase58())"
        case let .documentReplace(contractId, documentType, documentId, _, _),
             let .documentDelete(contractId, documentType, documentId, _),
             let .documentTransfer(contractId, documentType, documentId, _, _),
             let .documentUpdatePrice(contractId, documentType, documentId, _, _),
             let .documentPurchase(contractId, documentType, documentId, _, _):
            return "\(documentType) \(documentId.toBase58()) on \(contractId.toBase58())"
        case let .tokenMint(contractId, position, amount, _, _, _),
             let .tokenBurn(contractId, position, amount, _, _),
             let .tokenTransfer(contractId, position, amount, _, _),
             let .tokenDirectPurchase(contractId, position, amount, _):
            return "\(amount) of token \(position) on \(contractId.toBase58())"
        case let .tokenFreeze(contractId, position, identityId, _, _),
             let .tokenUnfreeze(contractId, position, identityId, _, _),
             let .tokenDestroyFrozenFunds(contractId, position, identityId, _, _):
            return "\(identityId.toBase58()) for token \(position) on \(contractId.toBase58())"
        case let .tokenClaim(contractId, position, _, _),
             let .tokenEmergencyAction(contractId, position, _, _, _),
             let .tokenSetPrice(contractId, position, _, _, _):
            return "token \(position) on \(contractId.toBase58())"
        }
    }
}

private extension BatchOtherValue {
    var displayText: String { "other (\(type), tag \(tag))" }
}

private extension BatchItemKind {
    var displayText: String {
        if case .other(let other) = self { return other.displayText }
        return String(describing: self)
    }
}

private extension ProofGuarantee {
    var displayText: String {
        switch self {
        case .executionProved: return "execution proved"
        case .affectedState: return "affected state"
        case .other(let other): return other.displayText
        }
    }
}

private extension StateKey {
    var displayText: String {
        switch self {
        case let .document(_, documentType, documentId, contested):
            return "Document \(documentType) \(documentId.toBase58())\(contested ? " (contested)" : "")"
        case let .indexOnly(_, documentType, _, _):
            return "Index entry of \(documentType)"
        case let .tokenBalance(tokenId, identityId):
            return "Token \(tokenId.toBase58().prefix(8))… balance of \(identityId.toBase58().prefix(8))…"
        case let .tokenInfo(tokenId, identityId):
            return "Token \(tokenId.toBase58().prefix(8))… info of \(identityId.toBase58().prefix(8))…"
        case let .tokenHistoryDocument(_, documentType, documentId):
            return "Token history \(documentType) \(documentId.toBase58().prefix(8))…"
        case let .tokenDirectPurchasePrice(tokenId):
            return "Token \(tokenId.toBase58().prefix(8))… price"
        case let .tokenPoolNullifier(tokenId, _):
            return "Token \(tokenId.toBase58().prefix(8))… pool nullifier"
        case let .tokenPoolState(tokenId):
            return "Token \(tokenId.toBase58().prefix(8))… pool state"
        case let .groupActionSigner(_, position, _, _, signerId):
            return "Group \(position) action signer \(signerId.toBase58().prefix(8))…"
        case let .groupActionStatus(_, position, _):
            return "Group \(position) action status"
        case let .identityCreditBalance(identityId):
            return "Credit balance of \(identityId.toBase58().prefix(8))…"
        case .other(let other):
            return other.displayText
        }
    }
}

private extension EntryState {
    var displayText: String {
        switch self {
        case .value(let value): return value.displayText
        case .absent: return "absent"
        case let .commitment(_, matchesItem): return "commitment, \(matchesItem ? "matches" : "differs from") the item"
        case .other(let other): return other.displayText
        }
    }
}

private extension StateValue {
    var displayText: String {
        switch self {
        case .document(let document): return (try? document.jsonString()) ?? "document"
        case .credits(let credits): return "\(credits) credits"
        case .tokenAmount(let amount): return "\(amount) tokens"
        case .tokenInfo(let frozen): return frozen ? "frozen" : "not frozen"
        case .tokenPricingSchedule(let schedule):
            switch schedule {
            case .singlePrice(let price): return "price \(price)"
            case .setPrices(let tiers): return "\(tiers.count) price tiers"
            case .other(let other): return other.displayText
            }
        case let .groupSignerPower(member, total):
            return "power \(member)\(total.map { " of \($0)" } ?? "")"
        case .groupActionStatus(let status):
            switch status {
            case .active: return "active"
            case .closed: return "closed"
            case .other(let other): return other.displayText
            }
        case .rawBytes(let bytes): return "\(bytes.count) bytes"
        case .other(let other): return other.displayText
        }
    }
}

private extension BatchIntent.State {
    var displayText: String {
        switch self {
        case .unresolved: return "unresolved"
        case let .included(_, receipt): return "included in block \(receipt.blockHeight), code \(receipt.code)"
        case .firstNonceConsumed: return "first nonce consumed elsewhere"
        case .other(let other): return other.displayText
        }
    }
}

private extension BatchIntent.NonceRange {
    var displayText: String {
        "\(first)…\(last) on \(contractId.toBase58().prefix(8))…"
    }
}

private extension BatchIntent.Form {
    var displayText: String {
        switch self {
        case .split: return "split"
        case .legacy: return "legacy"
        case .other(let name): return name
        }
    }
}
