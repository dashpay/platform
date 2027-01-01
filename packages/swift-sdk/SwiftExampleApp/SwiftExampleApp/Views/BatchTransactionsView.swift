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
/// typed error with the signed batch. A batch that went out and whose outcome
/// could not be read is a state of its own, not an error. Once a batch was
/// signed and may still execute, or executed, its items are not offered for
/// sending again.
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
        /// The batch went out and nothing refused it, with no outcome this SDK
        /// can read, and why.
        case unreadable(WaitEvidenceError)
        case failed(BatchError)
    }

    @State private var builder = BatchBuilder()
    @State private var userFeeIncreaseText = ""
    @State private var showingComposer = false
    @State private var isSubmitting = false
    @State private var outcome: Outcome?
    /// The items went out: they executed, or were signed and may still
    /// execute. Sending them again would sign them again.
    @State private var itemsSent = false
    /// The chosen identity, the pending list read for it, and the number of
    /// the read it needs.
    @State private var pendingList = BatchTransactionsUI.PendingList()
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

    private var signerIdentityId: Data? { pendingList.identityId }

    private var signerIdentity: PersistentIdentity? {
        identities.first { $0.identityId == signerIdentityId }
    }

    /// The loaded wallet that holds the chosen identity.
    private var signerWallet: ManagedPlatformWallet? {
        signerIdentity?.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    /// The read of the pending list the screen needs now: another identity,
    /// another loaded wallet or a new read asks for another one.
    private var pendingRead: BatchTransactionsUI.PendingRead {
        pendingList.read(wallet: signerWallet.map(ObjectIdentifier.init))
    }

    private var userFeeIncrease: UInt16? {
        let text = userFeeIncreaseText.trimmingCharacters(in: .whitespaces)
        return text.isEmpty ? 0 : UInt16(text)
    }

    /// A submit or a resolution is running.
    private var isWorking: Bool {
        isSubmitting || resolvingIntentId != nil
    }

    /// A new batch may be signed only once the pending list was read for
    /// the identity, wallet and read shown now.
    private var canSign: Bool {
        pendingList.allowsSigning(for: pendingRead)
    }

    /// The record a resolution settled for `intent`, if any.
    private func settled(_ intent: BatchIntent?) -> BatchIntent? {
        guard let intent else { return nil }
        return settledBatches.first { $0.intentId == intent.intentId }
    }

    var body: some View {
        let read = pendingRead
        Form {
            signerSection
            pendingSections
            itemsSection
            submitSection
            switch outcome {
            case .executed(let result):
                BatchResultSections(result: result, settled: settled(result.intent))
            case .unreadable(let reason):
                BatchUnreadableOutcomeSection(reason: reason)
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
        .task(id: read) {
            await loadPendingBatches(for: read)
        }
        .onChange(of: signerIdentityId) { _, _ in
            recoveryMessage = nil
        }
    }

    // MARK: Sections

    private var signerSection: some View {
        Section {
            Picker("Identity", selection: Binding(
                get: { pendingList.identityId },
                set: { pendingList.select($0) }
            )) {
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
            let shown = pendingList.batches.shown(for: pendingRead)
            Section {
                if case .failed(let message, _) = shown {
                    Text("Pending batches unavailable, so nothing new is signed. \(message)")
                        .foregroundColor(.red)
                        .accessibilityIdentifier("batch.pending.error")
                } else if case .loaded(let records, _) = shown {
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
                Button("Refresh") { pendingList.readAgain() }
                    .disabled(isWorking)
                    .accessibilityIdentifier("batch.pending.refresh")
            } header: {
                Text("Pending batches")
            } footer: {
                Text("Batches this identity signed that no proof has resolved yet, read from the wallet's store, also after a restart. Resolve checks proofs only: it signs and sends nothing.")
            }
            if case .loaded(let records, _) = shown {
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
                BatchIntentSection(
                    intent: record,
                    title: "Resolved batch",
                    idPrefix: "batch.resolved.\(BatchTransactionsUI.tag(record))"
                )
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
                        || !canSign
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

    private func loadPendingBatches(for read: BatchTransactionsUI.PendingRead) async {
        guard read.identityId != nil else { return }
        guard let identity = signerIdentity, let wallet = signerWallet else {
            pendingList.finish(.failed("The wallet that holds this identity is not loaded.", for: read))
            return
        }
        do {
            let records = try await wallet.listPendingBatches(identityId: identity.identityId)
            // Another identity, wallet or read replaced this one.
            guard !Task.isCancelled else { return }
            pendingList.finish(.loaded(records, for: read))
        } catch {
            guard !Task.isCancelled else { return }
            pendingList.finish(.failed(error.localizedDescription, for: read))
        }
    }

    private func resolve(_ record: BatchIntent) async {
        // The check and the flag run before the first suspension, so a second
        // tap never starts a second resolution or a submit beside it.
        guard !isWorking, let identity = signerIdentity, let wallet = signerWallet else { return }
        resolvingIntentId = record.intentId
        recoveryMessage = nil
        defer {
            resolvingIntentId = nil
            pendingList.readAgain()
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
        guard !isWorking, !itemsSent, canSign else { return }
        guard let identity = signerIdentity,
              let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId),
              let feeIncrease = userFeeIncrease else { return }
        isSubmitting = true
        outcome = nil
        defer {
            isSubmitting = false
            // A signed batch the call kept is listed with the others.
            pendingList.readAgain()
        }
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        do {
            let result = try await wallet.executeBatch(
                builder.items,
                identityId: identity.identityId,
                userFeeIncrease: feeIncrease,
                signer: signer
            )
            switch result {
            case .success(let result): outcome = .executed(result)
            case .failure(let reason): outcome = .unreadable(reason)
            }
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

// MARK: - Decisions

/// What the batch screen decides from its state, kept out of the views so
/// that tests pin it.
enum BatchTransactionsUI {
    /// One read of the pending list: the identity, the loaded wallet
    /// instance that holds it, and the read's number. Another identity, a
    /// wallet unloaded or loaded again, or a new read is another key.
    struct PendingRead: Hashable {
        let identityId: Data?
        let wallet: ObjectIdentifier?
        let revision: Int
    }

    /// The chosen identity, the pending list as the screen last read it,
    /// and the number the next read takes.
    struct PendingList: Equatable {
        private(set) var identityId: Data?
        private(set) var batches: PendingBatches = .loading
        private(set) var revision = 0

        /// The read for the chosen identity, held by `wallet`, under the
        /// current number.
        func read(wallet: ObjectIdentifier?) -> PendingRead {
            PendingRead(identityId: identityId, wallet: wallet, revision: revision)
        }

        /// Whether a new batch may be signed under `read`.
        func allowsSigning(for read: PendingRead) -> Bool {
            batches.allowsSigning(for: read)
        }

        /// Another identity was chosen. It needs a read of its own: one that
        /// ended for it before (choosing B, then A again) belongs to an
        /// earlier read, so a new batch is not signed for it until the new
        /// read ends.
        mutating func select(_ identityId: Data?) {
            guard identityId != self.identityId else { return }
            self.identityId = identityId
            readAgain()
        }

        /// The list must be read again: a refresh, or a submit or a
        /// resolution that may have changed it. The next read takes a number
        /// no earlier read had, and what earlier reads left is dropped.
        mutating func readAgain() {
            revision += 1
            batches = .loading
        }

        /// A read ended with `result`.
        mutating func finish(_ result: PendingBatches) {
            batches = result
        }
    }

    /// The pending list as the screen last read it, with the read it
    /// belongs to.
    enum PendingBatches: Equatable {
        case loading
        case loaded([BatchIntent], for: PendingRead)
        case failed(String, for: PendingRead)

        /// What to show for `read`: the result of an earlier read (another
        /// identity, wallet or read) is shown as still loading.
        func shown(for read: PendingRead) -> PendingBatches {
            switch self {
            case .loaded(_, let readFor), .failed(_, let readFor):
                return readFor == read ? self : .loading
            case .loading:
                return .loading
            }
        }

        /// Whether a new batch may be signed under `read`: only once the
        /// pending list was read for that same identity, wallet and read.
        func allowsSigning(for read: PendingRead) -> Bool {
            guard read.identityId != nil, case .loaded(_, let readFor) = self else { return false }
            return readFor == read
        }
    }

    /// Whether an outcome warns not to sign its items again: its error says
    /// the batch may still execute, and no later resolution settled it.
    static func warnsNotToSignAgain(_ error: BatchError, settled: BatchIntent?) -> Bool {
        error.mayStillExecute && settled?.mayStillExecute != false
    }

    /// The first 16 hex characters of a record's intent, which tell its rows
    /// apart in accessibility identifiers.
    static func tag(_ record: BatchIntent) -> String {
        String(record.intentId.toHexString().prefix(16))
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

/// A batch that went out and whose outcome could not be read here. The wallet's
/// record is not handed out with it, so the pending list is where to look.
private struct BatchUnreadableOutcomeSection: View {
    let reason: WaitEvidenceError

    var body: some View {
        Section("Sent, outcome not readable") {
            Text("The batch was sent and Platform did not refuse it. Only its outcome could not be read.")
            Text(reason.displayText)
                .font(.caption)
                .foregroundColor(.secondary)
            Label(
                "Do not sign these items again, together or one by one.",
                systemImage: "exclamationmark.triangle.fill"
            )
            .foregroundColor(.orange)
            Text("The pending batches above show whether the wallet still holds it as unresolved.")
                .font(.caption)
                .foregroundColor(.secondary)
        }
        .accessibilityIdentifier("batch.result.unreadable")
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
        if BatchTransactionsUI.warnsNotToSignAgain(error, settled: settled) {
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
            case let .missingDetail(code, message, itemIndex, receipt, provedIncludedPaid, _, _):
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

    private var tag: String { BatchTransactionsUI.tag(record) }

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
        case let .documentCreate(contractId, documentType, _, _, _, _, _):
            return "\(documentType) on \(contractId.toBase58())"
        case let .documentReplace(contractId, documentType, documentId, _, _, _),
             let .documentDelete(contractId, documentType, documentId, _, _),
             let .documentTransfer(contractId, documentType, documentId, _, _, _),
             let .documentUpdatePrice(contractId, documentType, documentId, _, _, _),
             let .documentPurchase(contractId, documentType, documentId, _, _, _):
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

private extension WaitEvidenceError {
    var displayText: String {
        switch self {
        case .notWritten: return "The call returned no outcome."
        case .unreadable(let what): return "What did not read: \(what)"
        }
    }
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
        case let .identityRevision(identityId):
            return "Revision of \(identityId.toBase58().prefix(8))…"
        case let .addressBalance(address):
            return "Funds of address \(address.toHexString().prefix(10))…"
        case let .creditPoolNullifier(nullifier):
            return "Credit pool nullifier \(nullifier.toHexString().prefix(8))…"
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
        case .revision(let revision): return "revision \(revision)"
        case let .addressFunds(nonce, balance): return "\(balance) credits, nonce \(nonce)"
        case .other(let other): return other.displayText
        }
    }
}

private extension BatchIntent.State {
    var displayText: String {
        switch self {
        case .unresolved: return "unresolved"
        case let .included(_, receipt): return "included in block \(receipt.blockHeight), code \(receipt.code)"
        case .firstNonceConsumed: return "first nonce consumed; past execution unknown"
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
