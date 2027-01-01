import SwiftUI
import SwiftData
import SwiftDashSDK

struct DocumentsView: View {
    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var transitionState: TransitionState
    @Environment(\.modelContext) private var modelContext
    @Query(sort: \PersistentDocument.createdAt, order: .reverse)
    private var documents: [PersistentDocument]

    @State private var showingCreateDocument = false
    @State private var selectedDocument: PersistentDocument?
    /// Hoisted to the stable `DocumentsView` container (rather than the
    /// detail sheet) so a background-sync `@Query` re-render of the
    /// detail view can't tear down the action sheet mid-flow — the
    /// known nav-churn self-dismiss. See
    /// `reference_swiftexampleapp_nav_churn`.
    @State private var documentActionMode: DocumentActionMode?

    var body: some View {
        NavigationView {
            List {
                if documents.isEmpty {
                    EmptyStateView(
                        systemImage: "doc.text",
                        title: "No Documents",
                        message: "Create documents to see them here"
                    )
                    .listRowBackground(Color.clear)
                } else {
                    ForEach(documents) { document in
                        DocumentRow(document: document) {
                            selectedDocument = document
                        }
                    }
                    .onDelete { indexSet in
                        deleteDocuments(at: indexSet)
                    }
                }
            }
            .navigationTitle("Documents")
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button(action: { showingCreateDocument = true }) {
                        Image(systemName: "plus")
                    }
                }
            }
            .sheet(isPresented: $showingCreateDocument) {
                CreateDocumentView()
                    .environmentObject(appState)
                    .environmentObject(walletManager)
            }
            .sheet(item: $selectedDocument) { document in
                DocumentDetailView(document: document) { mode in
                    // Close the detail sheet, then present the action
                    // sheet from the stable container on the next runloop
                    // tick (two sheets can't be presented from the same
                    // anchor simultaneously).
                    selectedDocument = nil
                    DispatchQueue.main.async {
                        documentActionMode = mode
                    }
                }
                .environmentObject(appState)
                .environmentObject(walletManager)
            }
            // Action sheets hoisted here so they outlive detail-view churn.
            .sheet(item: $documentActionMode) { mode in
                DocumentActionSheet(mode: mode)
                    .environmentObject(appState)
                    .environmentObject(walletManager)
                    .environmentObject(transitionState)
            }
        }
    }

    private func deleteDocuments(at offsets: IndexSet) {
        for index in offsets where index < documents.count {
            let document = documents[index]
            document.markAsDeleted()
        }
        try? modelContext.save()
    }
}

/// The six ownership-gated document state-transition actions, carrying
/// the document they operate on. `Identifiable` so it can drive a single
/// hoisted `sheet(item:)` on `DocumentsView`.
enum DocumentActionMode: Identifiable {
    case replace(PersistentDocument)
    case delete(PersistentDocument)
    case erase(PersistentDocument)
    case transfer(PersistentDocument)
    case setPrice(PersistentDocument)
    case purchase(PersistentDocument)

    var id: String {
        switch self {
        case .replace(let d): return "replace-\(d.documentId)"
        case .delete(let d): return "delete-\(d.documentId)"
        case .erase(let d): return "erase-\(d.documentId)"
        case .transfer(let d): return "transfer-\(d.documentId)"
        case .setPrice(let d): return "setPrice-\(d.documentId)"
        case .purchase(let d): return "purchase-\(d.documentId)"
        }
    }

    var document: PersistentDocument {
        switch self {
        case .replace(let d), .delete(let d), .erase(let d), .transfer(let d),
             .setPrice(let d), .purchase(let d):
            return d
        }
    }
}

struct DocumentRow: View {
    let document: PersistentDocument
    let onTap: () -> Void

    var body: some View {
        Button(action: onTap) {
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(document.documentType)
                        .font(.headline)
                        .foregroundColor(.primary)
                    Spacer()
                    Text(document.contractIdBase58)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(maxWidth: 100)
                }

                Text("Owner: \(document.ownerIdBase58)")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)

                Text("Created: \(document.createdAt, formatter: dateFormatter)")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            .padding(.vertical, 4)
        }
        .buttonStyle(PlainButtonStyle())
    }
}

struct DocumentDetailView: View {
    let document: PersistentDocument
    /// Invoked when the user picks one of the gated actions; the parent
    /// (`DocumentsView`) dismisses this detail sheet and presents the
    /// action sheet from its stable container.
    var onAction: (DocumentActionMode) -> Void = { _ in }

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    /// Identities the wallet controls on the active network (own a
    /// `KeychainSigner` for signing). Used to gate the owner-only and
    /// purchaser actions.
    @Query private var identities: [PersistentIdentity]

    var body: some View {
        NavigationView {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Section {
                        VStack(alignment: .leading, spacing: 8) {
                            DetailRow(label: "Document Type", value: document.documentType)
                            DetailRow(label: "Document ID", value: document.documentId)
                            DetailRow(label: "Contract ID", value: document.contractIdBase58)
                            DetailRow(label: "Owner ID", value: document.ownerIdBase58)
                            DetailRow(label: "Revision", value: "\(document.revision)")
                            DetailRow(label: "Created", value: AppDate.formatted(document.createdAt))
                            DetailRow(label: "Updated", value: AppDate.formatted(document.updatedAt))
                        }
                        .padding()
                        .background(Color.gray.opacity(0.1))
                        .cornerRadius(10)
                    }

                    Section {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Document Data")
                                .font(.headline)

                            Text(formattedProperties(document.properties))
                                .font(.system(.caption, design: .monospaced))
                                .padding()
                                .background(Color.gray.opacity(0.1))
                                .cornerRadius(8)
                        }
                        .padding()
                    }
                }
            }
            .navigationTitle("Document Details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Done") {
                        dismiss()
                    }
                }
                if !availableActions.isEmpty {
                    ToolbarItem(placement: .navigationBarLeading) {
                        actionMenu
                    }
                }
            }
        }
    }

    // MARK: - Action menu + gating

    @ViewBuilder
    private var actionMenu: some View {
        Menu {
            ForEach(availableActions) { action in
                Button {
                    onAction(action.mode(for: document))
                } label: {
                    Label(action.title, systemImage: action.systemImage)
                }
                .accessibilityIdentifier("documentAction.\(action.rawValue)")
            }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        .accessibilityIdentifier("documentAction.menu")
    }

    /// True when the document's owner is an identity this wallet controls
    /// (held locally with a wallet, so a `KeychainSigner` can sign).
    private var ownerIsControlled: Bool {
        controlledIdentities.contains { $0.identityIdBase58 == document.ownerIdBase58 }
    }

    /// Controlled identities on the active network that differ from the
    /// current owner — the eligible purchasers (buyer ≠ owner).
    private var nonOwnerControlledIdentities: [PersistentIdentity] {
        controlledIdentities.filter { $0.identityIdBase58 != document.ownerIdBase58 }
    }

    private var controlledIdentities: [PersistentIdentity] {
        identities.filter { $0.network == appState.currentNetwork && $0.wallet != nil }
    }

    /// Whether the on-chain document carries a `$price` is fetched
    /// asynchronously inside the Purchase sheet (reusing the
    /// `DocumentWithPriceView` read). For the menu we surface Purchase
    /// whenever a different controlled identity exists and the doc type
    /// supports a trade mode — the sheet then resolves the actual price /
    /// for-sale state and disables the button if it isn't for sale.
    private var availableActions: [DocumentAction] {
        var actions: [DocumentAction] = []
        let docType = document.documentTypeRow
        // `tradeMode == 1` is DirectPurchase — the only mode that supports
        // listing/buying — matching the marketplace gating in
        // TransitionInputView (`$0.tradeMode == 1`).
        let tradeable = (docType?.tradeMode ?? 0) == 1

        if ownerIsControlled {
            actions.append(.replace)
            actions.append(.delete)
            // Erase applies to a keep-history document that has already
            // been deleted, on a type whose schema sets `canBeErased` (off
            // by default); the sheet spells out the precondition.
            if (docType?.schema?["canBeErased"] as? Bool) == true {
                actions.append(.erase)
            }
            if docType?.documentsTransferable == true {
                actions.append(.transfer)
            }
            if tradeable {
                actions.append(.setPrice)
            }
        }
        // Surface Purchase whenever the doc type is tradeable and the wallet
        // holds a controlled identity that isn't the owner (the buyer ≠
        // owner, and the buyer signs). This intentionally also covers a doc
        // owned by another *controlled* identity — the two-identities-in-one
        // -app flow — not just externally-owned docs, matching the doc
        // comment above. The Purchase sheet resolves the real on-chain price
        // / for-sale state and disables the button when it isn't for sale.
        if tradeable && !nonOwnerControlledIdentities.isEmpty {
            actions.append(.purchase)
        }
        return actions
    }

    private func formattedProperties(_ properties: [String: Any]?) -> String {
        guard let properties = properties else { return "No data" }
        guard let jsonData = try? JSONSerialization.data(
            withJSONObject: properties,
            options: .prettyPrinted
        ), let text = String(data: jsonData, encoding: .utf8) else {
            return properties.map { "\($0.key): \($0.value)" }.joined(separator: "\n")
        }
        return text
    }
}

// MARK: - Document actions (replace / delete / erase / transfer / set-price / purchase)

/// The menu entries the gated action menu surfaces. Maps to a
/// `DocumentActionMode` once a concrete document is in hand.
enum DocumentAction: String, Identifiable, CaseIterable {
    case replace
    case delete
    case erase
    case transfer
    case setPrice
    case purchase

    var id: String { rawValue }

    var title: String {
        switch self {
        case .replace: return "Replace…"
        case .delete: return "Delete…"
        case .erase: return "Erase History…"
        case .transfer: return "Transfer…"
        case .setPrice: return "Set Price…"
        case .purchase: return "Purchase…"
        }
    }

    var systemImage: String {
        switch self {
        case .replace: return "pencil"
        case .delete: return "trash"
        case .erase: return "trash.slash"
        case .transfer: return "arrow.left.arrow.right"
        case .setPrice: return "tag"
        case .purchase: return "cart"
        }
    }

    func mode(for document: PersistentDocument) -> DocumentActionMode {
        switch self {
        case .replace: return .replace(document)
        case .delete: return .delete(document)
        case .erase: return .erase(document)
        case .transfer: return .transfer(document)
        case .setPrice: return .setPrice(document)
        case .purchase: return .purchase(document)
        }
    }
}

/// Dispatches the hoisted `sheet(item:)` to the per-action editor view.
/// A thin router so `DocumentsView` only presents one sheet type.
struct DocumentActionSheet: View {
    let mode: DocumentActionMode

    var body: some View {
        switch mode {
        case .replace(let doc):
            ReplaceDocumentView(document: doc)
        case .delete(let doc):
            DeleteDocumentView(document: doc)
        case .erase(let doc):
            EraseDocumentView(document: doc)
        case .transfer(let doc):
            TransferDocumentView(document: doc)
        case .setPrice(let doc):
            SetDocumentPriceView(document: doc)
        case .purchase(let doc):
            PurchaseDocumentView(document: doc)
        }
    }
}

/// Shared resolve-wallet → sign → call-wrapper → persist pipeline behind
/// the five document mutate actions.
///
/// Swift resolves only the `ManagedPlatformWallet` that holds the signing
/// identity. The key is chosen in Rust (`rs-platform-wallet`), which picks
/// the identity's AUTHENTICATION key that the document type's security
/// level requires and the `KeychainSigner` can sign with. That covers
/// identities restored from their wallet mnemonic, whose private keys are
/// not stored per public key but derived by the signer on demand. The
/// signature itself is produced by the `KeychainSigner` trampoline, so no
/// private bytes cross into Swift logic here.
@MainActor
enum DocumentActionRunner {
    /// The `ManagedPlatformWallet` that holds `identity`. Throws
    /// `DocumentActionError.noWallet` when no loaded wallet holds it.
    static func resolveWallet(
        for identity: PersistentIdentity,
        walletManager: PlatformWalletManager
    ) throws -> ManagedPlatformWallet {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            throw DocumentActionError.noWallet
        }
        return wallet
    }
}

enum DocumentActionError: LocalizedError {
    case noWallet
    case identityNotFound

    var errorDescription: String? {
        switch self {
        case .noWallet:
            return "The owner identity is not held by a loaded wallet on this device."
        case .identityNotFound:
            return "Could not resolve the controlled identity for this operation."
        }
    }
}

/// Small reusable success/error footer for the action sheets.
private struct ActionStatusView: View {
    let didComplete: Bool
    let confirmedId: String?
    let persistWarning: String?
    let onDone: () -> Void

    var body: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Broadcast confirmed", systemImage: "checkmark.seal.fill")
                    .foregroundColor(.green)
                    .font(.headline)
                if let id = confirmedId {
                    HStack(alignment: .top) {
                        Text("Doc ID:").foregroundColor(.secondary)
                        Text(id)
                            .font(.system(.caption, design: .monospaced))
                            .lineLimit(2)
                            .truncationMode(.middle)
                    }
                }
                if let warning = persistWarning {
                    Label(warning, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundColor(.orange)
                }
                Button {
                    onDone()
                } label: {
                    Text("Done").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("documentAction.doneButton")
                .padding(.top, 4)
            }
        }
    }
}

private struct DocumentActionErrorBox: Identifiable {
    let id = UUID()
    let message: String
}

// MARK: Replace

/// Replace the document's properties. The JSON editor is seeded from the
/// document's current properties; the full object is sent as the
/// replacement (the Rust side schema-sanitizes + bumps the revision).
struct ReplaceDocumentView: View {
    let document: PersistentDocument

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var identities: [PersistentIdentity]

    @State private var propertiesText: String = ""
    @State private var isSubmitting = false
    @State private var didComplete = false
    @State private var confirmedId: String?
    @State private var persistWarning: String?
    @State private var actionError: DocumentActionErrorBox?

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    ActionStatusView(
                        didComplete: didComplete,
                        confirmedId: confirmedId,
                        persistWarning: persistWarning,
                        onDone: { dismiss() }
                    )
                } else {
                    Section {
                        DetailRow(label: "Document ID", value: document.documentId)
                        DetailRow(label: "Type", value: document.documentType)
                    }
                    immutabilitySection
                    Section {
                        PlainTextEditor(
                            text: $propertiesText,
                            accessibilityIdentifier: "documentReplace.jsonEditor"
                        )
                        .frame(minHeight: 200)
                        .disabled(isSubmitting)
                    } header: {
                        Text("Properties (JSON)")
                    } footer: {
                        Text("Full replacement property object. Byte-array fields as hex, identifier fields as base58.")
                    }
                    submitSection
                }
            }
            .navigationTitle("Replace Document")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }.disabled(isSubmitting)
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .alert(item: $actionError) { err in
                Alert(title: Text("Replace failed"), message: Text(err.message), dismissButton: .default(Text("OK")))
            }
            .onAppear { seedProperties() }
        }
    }

    /// The protocol-version-14 freeze declared by this document's type. The
    /// editor is one free-form JSON object rather than per-property fields, so
    /// there is nothing to disable: name the frozen properties instead, which
    /// the seeded text already carries at their stored values. Consensus
    /// refuses a replace that changes, adds or removes one
    /// (`DocumentImmutablePropertyChangedError`, code 40128), and the rejected
    /// transition is still paid for. This surface knows the stored document,
    /// so a settable-once property is listed as still open only while the
    /// document really has no value for it. A property frozen under a
    /// condition is listed with the condition, which only Rust evaluates.
    @ViewBuilder
    private var immutabilitySection: some View {
        let immutability = document.documentTypeRow?.immutability
            ?? DocumentTypeImmutability.none
        if !immutability.isEmpty {
            let storedNames = Set((document.properties ?? [:]).keys)
            let settableNow = immutability.immutableProperties.filter {
                immutability.lockState(
                    for: $0, hasStoredValue: storedNames.contains($0)) == .settableOnce
            }
            let frozen = immutability.immutableProperties.filter { !settableNow.contains($0) }
            Section {
                if !frozen.isEmpty {
                    Label(
                        "Immutable: \(frozen.joined(separator: ", "))",
                        systemImage: "lock.fill"
                    )
                    .font(.caption)
                    .foregroundColor(.orange)
                }
                if !settableNow.isEmpty {
                    Label(
                        "Settable once: \(settableNow.joined(separator: ", "))",
                        systemImage: "lock.open"
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                }
                ForEach(immutability.conditionallyImmutable, id: \.property) { entry in
                    Label(
                        "Immutable under a condition: \(entry.summary)",
                        systemImage: "lock.trianglebadge.exclamationmark"
                    )
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("documentReplace.conditional.\(entry.property)")
                }
            } header: {
                Text("Immutable Properties")
            } footer: {
                Text(immutabilityFooter(
                    hasFrozen: !frozen.isEmpty,
                    hasSettable: !settableNow.isEmpty,
                    hasConditional: !immutability.conditionallyImmutable.isEmpty
                ))
            }
        }
    }

    /// One sentence per kind of entry the section lists.
    private func immutabilityFooter(
        hasFrozen: Bool, hasSettable: Bool, hasConditional: Bool
    ) -> String {
        var sentences: [String] = []
        if hasFrozen {
            sentences.append("Keep the immutable values exactly as seeded.")
        }
        if hasSettable {
            sentences.append("A settable-once property may still be given a value while the document has none.")
        }
        if hasConditional {
            sentences.append("Platform refuses a replace that changes, adds or removes a property while its condition holds, and still charges for it.")
        }
        return sentences.joined(separator: " ")
    }

    private var submitSection: some View {
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView().controlSize(.small)
                        Text("Broadcasting…")
                    } else {
                        Text("Replace / Broadcast")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .accessibilityIdentifier("documentReplace.submitButton")
            .disabled(isSubmitting || propertiesText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
    }

    private func seedProperties() {
        // Seed from the persisted document data (its canonical JSON),
        // stripping the system fields so only mutable properties remain.
        guard let props = document.properties else {
            propertiesText = "{}"
            return
        }
        let mutableProps = props.filter { !$0.key.hasPrefix("$") }
        if let data = try? JSONSerialization.data(withJSONObject: mutableProps, options: [.prettyPrinted, .sortedKeys]),
           let text = String(data: data, encoding: .utf8) {
            propertiesText = text
        } else {
            propertiesText = "{}"
        }
    }

    private func ownerIdentity() -> PersistentIdentity? {
        identities.first {
            $0.network == appState.currentNetwork
                && $0.wallet != nil
                && $0.identityIdBase58 == document.ownerIdBase58
        }
    }

    private func submit() {
        guard let owner = ownerIdentity() else {
            actionError = .init(message: DocumentActionError.identityNotFound.localizedDescription)
            return
        }
        // Validate the JSON up front.
        let trimmed = propertiesText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let jsonData = trimmed.data(using: .utf8),
              (try? JSONSerialization.jsonObject(with: jsonData)) is [String: Any] else {
            actionError = .init(message: "Properties must be a valid JSON object.")
            return
        }

        let wallet: ManagedPlatformWallet
        do {
            wallet = try DocumentActionRunner.resolveWallet(
                for: owner, walletManager: walletManager
            )
        } catch {
            actionError = .init(message: error.localizedDescription)
            return
        }

        isSubmitting = true
        let signer = KeychainSigner(modelContainer: modelContext.container, network: owner.network)
        let ownerId = owner.identityId
        let contractId = document.contractIdData
        let typeName = document.documentType
        let docId = document.id

        Task {
            do {
                let (confirmedDocId, canonicalJSON) = try await wallet.replaceDocument(
                    ownerIdentityId: ownerId,
                    contractId: contractId,
                    documentType: typeName,
                    documentId: docId,
                    propertiesJSON: trimmed,
                    signer: signer
                )
                _ = signer
                await MainActor.run {
                    persistWarning = DocumentPersistence.applyUpdate(
                        document: document,
                        canonicalJSON: canonicalJSON,
                        modelContext: modelContext
                    )
                    confirmedId = confirmedDocId.toBase58String()
                    isSubmitting = false
                    didComplete = true
                }
            } catch {
                await MainActor.run {
                    actionError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    isSubmitting = false
                }
            }
        }
    }
}

// MARK: Delete

struct DeleteDocumentView: View {
    let document: PersistentDocument

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var identities: [PersistentIdentity]

    @State private var isSubmitting = false
    @State private var didComplete = false
    @State private var confirmedId: String?
    @State private var persistWarning: String?
    @State private var actionError: DocumentActionErrorBox?
    /// What the delete of an index-only document is sent with.
    @State private var valuesText = ""
    @ObservedObject private var holds = DocumentDeleteHolds.shared

    /// Platform keeps no row for a document of such a type, so its delete
    /// carries the document's values and not only its id.
    private var deletesByValues: Bool { document.documentTypeRow?.indexOnly == true }

    /// An earlier delete of this document that may have been sent.
    private var held: PaymentFailure? { holds.failures[document.documentId] }

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    ActionStatusView(
                        didComplete: didComplete,
                        confirmedId: confirmedId,
                        persistWarning: persistWarning,
                        onDone: { dismiss() }
                    )
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier(
                        deletesByValues ? "documentDeleteByValues.result" : "documentDelete.result")
                } else {
                    Section {
                        DetailRow(label: "Document ID", value: document.documentId)
                        DetailRow(label: "Type", value: document.documentType)
                    } footer: {
                        Text("This permanently deletes the document on Platform. This cannot be undone.")
                    }
                    if deletesByValues {
                        Section {
                            PlainTextEditor(
                                text: $valuesText, textStyle: .footnote,
                                accessibilityIdentifier: "documentDeleteByValues.values")
                                .frame(minHeight: 140)
                        } header: {
                            Text("Values")
                        } footer: {
                            Text("An index-only document is found by its values. These are the ones stored on this device. Platform finds nothing to delete when they differ from the ones it was created with.")
                        }
                    }
                    Section {
                        if let held {
                            Text("The delete may have gone through. Search for the document before you delete it again. \(held.detail)")
                                .font(.caption)
                                .foregroundColor(.orange)
                                .accessibilityIdentifier("documentDeleteByValues.result")
                            ReleasePaymentHoldButton(failure: held) { holds.release(document.documentId) }
                        }
                        Button(role: .destructive) {
                            submit()
                        } label: {
                            HStack {
                                if isSubmitting {
                                    ProgressView().controlSize(.small)
                                    Text("Broadcasting…")
                                } else {
                                    Text("Delete / Broadcast")
                                }
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier(
                            deletesByValues ? "documentDeleteByValues.submit" : "documentDelete.submitButton")
                        .disabled(
                            isSubmitting || held != nil
                                || (deletesByValues && !DeleteDocumentByValues.isObject(valuesText)))
                    }
                }
            }
            .navigationTitle("Delete Document")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }.disabled(isSubmitting)
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .onAppear {
                if valuesText.isEmpty { valuesText = DeleteDocumentByValues.seed(from: document.properties) }
            }
            .alert(item: $actionError) { err in
                Alert(title: Text("Delete failed"), message: Text(err.message), dismissButton: .default(Text("OK")))
            }
        }
    }

    private func ownerIdentity() -> PersistentIdentity? {
        identities.first {
            $0.network == appState.currentNetwork
                && $0.wallet != nil
                && $0.identityIdBase58 == document.ownerIdBase58
        }
    }

    private func submit() {
        guard let owner = ownerIdentity() else {
            actionError = .init(message: DocumentActionError.identityNotFound.localizedDescription)
            return
        }
        let wallet: ManagedPlatformWallet
        do {
            wallet = try DocumentActionRunner.resolveWallet(
                for: owner, walletManager: walletManager
            )
        } catch {
            actionError = .init(message: error.localizedDescription)
            return
        }

        isSubmitting = true
        let signer = KeychainSigner(modelContainer: modelContext.container, network: owner.network)
        let ownerId = owner.identityId
        let contractId = document.contractIdData
        let typeName = document.documentType
        let docId = document.id
        let values = deletesByValues ? valuesText : nil
        let documentId = document.documentId

        Task {
            do {
                let deletedId: Identifier
                if let values {
                    deletedId = try await wallet.deleteDocument(
                        ownerIdentityId: ownerId,
                        contractId: contractId,
                        documentType: typeName,
                        documentId: docId,
                        propertiesJSON: values,
                        signer: signer
                    )
                } else {
                    deletedId = try await wallet.deleteDocument(
                        ownerIdentityId: ownerId,
                        contractId: contractId,
                        documentType: typeName,
                        documentId: docId,
                        signer: signer
                    )
                }
                _ = signer
                await MainActor.run {
                    persistWarning = DocumentPersistence.applyDelete(
                        document: document,
                        modelContext: modelContext
                    )
                    confirmedId = deletedId.toBase58String()
                    isSubmitting = false
                    didComplete = true
                }
            } catch {
                await MainActor.run {
                    if values == nil || !holds.hold(documentId, after: error) {
                        actionError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    }
                    isSubmitting = false
                }
            }
        }
    }
}

// MARK: Erase

/// Display the Rust operation's decision and observations without deciding eligibility.
func describeDocumentEraseOutcome(_ outcome: DocumentEraseOutcome) -> String {
    switch outcome {
    case .notSubmitted(let reason, _):
        let explanation: String
        switch reason {
        case .active: explanation = "The document is active."
        case .absent: explanation = "No retained revisions exist."
        case .notNewestOwner(let owner):
            explanation = "The newest retained revision belongs to \(owner.toBase58String()). Erase from that identity (Settings → Document Erase)."
        case .preflightUnavailable:
            explanation = "Lifecycle or ownership could not be read; read history before retrying."
        }
        return "Erase not submitted. " + explanation
    case .submitted(let before, let after):
        return "Erase submitted; document absence observed. " + (after.map {
            DocumentHistoryLifecycle.describeEraseProgress(before: before, after: $0)
        } ?? "Lifecycle not read; query the document history to see what remains.")
    }
}

/// Displays one erase attempt at a time and removes the local row only after
/// a proved observation reports the document absent.
struct EraseDocumentView: View {
    let document: PersistentDocument
    private let documentIdText: String
    private let documentTypeName: String
    private let contractIdBase58: String

    init(document: PersistentDocument) {
        self.document = document
        self.documentIdText = document.documentId
        self.documentTypeName = document.documentType
        self.contractIdBase58 = document.contractIdBase58
    }

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var identities: [PersistentIdentity]

    @State private var isSubmitting = false
    @State private var submissions = 0
    @State private var lifecycle: DocumentHistoryLifecycle?
    @State private var progress: String?
    @State private var persistWarning: String?
    @State private var actionError: DocumentActionErrorBox?
    /// Network of a read that observed ABSENT without an erase being
    /// submitted (the opening read, or a skipped erase's preflight). The
    /// local copy is then removed only on an explicit tap: the network code
    /// alone does not tell two devnets apart, so the row may belong to
    /// another chain than the one just read.
    @State private var openingAbsentNetworkRaw: UInt32?
    @State private var localCopyRemoved = false
    /// An erase whose outcome is unknown (it may have executed) holds this
    /// sheet: no further erase until it is reopened, whose opening read
    /// observes the lifecycle again.
    @State private var eraseOutcomeUnconfirmed = false
    /// Why the latest lifecycle read failed, shown next to the read-only
    /// retry that replaces Erase; nil once a read succeeds.
    @State private var lifecycleReadError: String?
    @State private var isReadingLifecycle = false

    // This hides a button for presentation; Rust re-decides eligibility on every call.
    // An erase is offered only after a lifecycle read succeeded, so the
    // operator sees what remains before paying for a chunk.
    private var canSubmitAnother: Bool {
        guard let lifecycle else { return false }
        return lifecycle.state == .erasing || lifecycle.state == .deleted
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    DetailRow(label: "Document ID", value: documentIdText)
                    DetailRow(label: "Type", value: documentTypeName)
                    if let lifecycle {
                        DetailRow(label: "Lifecycle", value: lifecycle.state.rawValue)
                        DetailRow(label: "Revisions retained", value: String(lifecycle.remainingRevisions))
                    }
                } footer: {
                    Text("Removes up to 100 retained revisions of a document that has already been deleted on Platform. The document type must allow erasure, and only the owner may start it. The lifecycle and initial ownership must be read before an erase can be submitted. If either read is unavailable, read history before retrying. A broadcast only observes that the document is absent from ordinary reads; the lifecycle read after it says what remains. This cannot be undone.")
                }
                if submissions > 0 || progress != nil {
                    Section {
                        VStack(alignment: .leading, spacing: 8) {
                            if submissions > 0 {
                                Label("Erase submitted; lifecycle read below", systemImage: "info.circle")
                                    .foregroundColor(.secondary)
                                    .font(.headline)
                            }
                            if let progress {
                                Text(progress)
                                    .font(.caption)
                                    .accessibilityIdentifier("documentErase.progress")
                            }
                        }
                    }
                }
                if let warning = persistWarning {
                    // Shown on every path, including the opening read, which
                    // changes neither `submissions` nor `progress`.
                    Section {
                        Label(warning, systemImage: "exclamationmark.triangle.fill")
                            .foregroundColor(.orange)
                            .font(.caption)
                            .accessibilityIdentifier("documentErase.localCopyWarning")
                    }
                }
                // Follows the latest observation, not how many chunks this
                // sheet submitted: an erase finished by another caller
                // after an earlier chunk here also offers the removal.
                if let networkRaw = openingAbsentNetworkRaw, !localCopyRemoved {
                    Section {
                        Button("Remove Local Copy") {
                            persistWarning = removeLocalCopy(networkRaw: networkRaw)
                            localCopyRemoved = persistWarning == nil
                        }
                        .frame(maxWidth: .infinity)
                        .accessibilityIdentifier("documentErase.removeLocalCopy")
                    } footer: {
                        Text("Platform reports no retained revisions of this document on the network the app is connected to. If this copy was saved from that network, it is stale and can be removed from this device. Nothing is broadcast.")
                    }
                }
                Section {
                    if canSubmitAnother {
                        Button(role: .destructive) {
                            submit()
                        } label: {
                            HStack {
                                if isSubmitting {
                                    ProgressView().controlSize(.small)
                                    Text("Broadcasting…")
                                } else {
                                    Text(submissions == 0 ? "Erase / Broadcast" : "Erase next chunk")
                                }
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("documentErase.submitButton")
                        .disabled(isSubmitting || eraseOutcomeUnconfirmed)
                    }
                    if lifecycle == nil, let readError = lifecycleReadError {
                        Text(readError)
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("documentErase.readLifecycleError")
                        // Read-only: nothing is signed or broadcast.
                        Button("Read Lifecycle Again") {
                            Task { await readLifecycle(opening: false) }
                        }
                        .frame(maxWidth: .infinity)
                        .accessibilityIdentifier("documentErase.readLifecycle")
                        .disabled(isSubmitting || isReadingLifecycle)
                    }
                    if submissions > 0 {
                        Button("Done") { dismiss() }
                            .frame(maxWidth: .infinity)
                            .accessibilityIdentifier("documentErase.doneButton")
                            .disabled(isSubmitting)
                    }
                }
            }
            .navigationTitle("Erase Document History")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }.disabled(isSubmitting)
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .task {
                await readLifecycle(opening: true)
            }
            .alert(item: $actionError) { err in
                Alert(title: Text("Erase status"), message: Text(err.message), dismissButton: .default(Text("OK")))
            }
        }
    }

    /// Read the document's lifecycle. The opening read yields to a
    /// submission that started meanwhile (it has a newer observation); a
    /// retry runs only while no lifecycle is shown, so it is the newest.
    private func readLifecycle(opening: Bool) async {
        isReadingLifecycle = true
        defer { isReadingLifecycle = false }
        // The network the read goes to, captured before awaiting it.
        let readNetworkRaw = (appState.sdk?.network ?? appState.currentNetwork).rawValue
        var observed: DocumentHistoryLifecycle?
        var readError: String?
        if let sdk = appState.sdk {
            do {
                observed = try await sdk.documentGetLifecycle(
                    dataContractId: contractIdBase58,
                    documentType: documentTypeName,
                    documentId: documentIdText
                )
            } catch {
                readError = "The lifecycle could not be read: \(error.localizedDescription)"
            }
        } else {
            readError = "The SDK is not initialized, so the lifecycle cannot be read."
        }
        if opening {
            // A skipped submission also has a newer lifecycle observation.
            guard !isSubmitting, submissions == 0, progress == nil else { return }
        } else {
            guard !isSubmitting, lifecycle == nil else { return }
        }
        lifecycle = observed
        lifecycleReadError = readError
        // Already ABSENT (an earlier erase whose closing read failed):
        // the submit button is hidden, so offer the local cleanup.
        if observed?.state == .absent {
            openingAbsentNetworkRaw = readNetworkRaw
        }
    }

    private func ownerIdentity() -> PersistentIdentity? {
        identities.first {
            $0.network == appState.currentNetwork
                && $0.wallet != nil
                && $0.identityIdBase58 == document.ownerIdBase58
        }
    }

    /// Remove the local row for this document on the network that observed
    /// it ABSENT; a row saved from another network with the same ids stays.
    private func removeLocalCopy(networkRaw: UInt32) -> String? {
        DocumentPersistence.removeErasedLocalCopy(
            networkRaw: networkRaw,
            contractId: contractIdBase58,
            documentType: documentTypeName,
            documentId: documentIdText,
            modelContext: modelContext
        )
    }

    private func submit() {
        guard !eraseOutcomeUnconfirmed, canSubmitAnother else { return }
        guard let owner = ownerIdentity() else {
            actionError = .init(message: DocumentActionError.identityNotFound.localizedDescription)
            return
        }
        guard let walletId = owner.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            actionError = .init(message: DocumentActionError.noWallet.localizedDescription)
            return
        }

        isSubmitting = true
        let signer = KeychainSigner(modelContainer: modelContext.container, network: owner.network)
        let ownerId = owner.identityId
        // The erase runs on the owner's network; captured before awaiting it.
        let eraseNetworkRaw = owner.networkRaw
        let contractId = document.contractIdData
        let typeName = document.documentType
        let docId = document.id

        Task {
            do {
                let outcome = try await wallet.eraseDocumentAndObserve(
                    submittingIdentityId: ownerId,
                    contractId: contractId,
                    documentType: typeName,
                    documentId: docId,
                    signer: signer
                )
                await MainActor.run {
                    progress = describeDocumentEraseOutcome(outcome)
                    switch outcome {
                    case .notSubmitted(_, let before):
                        lifecycle = before
                        lifecycleReadError = before == nil ? "The lifecycle could not be read before the erase; nothing was submitted." : nil
                        // Nothing was submitted: offer the removal on a tap,
                        // as for the opening read (the row may belong to
                        // another devnet with the same network code).
                        if before?.state == .absent {
                            openingAbsentNetworkRaw = eraseNetworkRaw
                        }
                    case .submitted(_, let after):
                        submissions += 1
                        lifecycle = after
                        lifecycleReadError = after == nil ? "The lifecycle could not be read after this erase." : nil
                        // The latest observation comes from a submission.
                        openingAbsentNetworkRaw = nil
                        // ABSENT after this submission: nothing is left to
                        // show, so drop the local copy at once.
                        if after?.state == .absent {
                            persistWarning = removeLocalCopy(networkRaw: eraseNetworkRaw)
                        }
                    }
                    isSubmitting = false
                }
            } catch let error where PaymentFailure.holdsSubmission(after: error) {
                await MainActor.run {
                    // The erase may have executed: hold the sheet until the
                    // lifecycle is read again on reopening it.
                    eraseOutcomeUnconfirmed = true
                    actionError = .init(message: PlatformRefusalText.instruction(
                        "Erase outcome unknown; do not resubmit automatically. Close and reopen this sheet to read the document's lifecycle before erasing again.",
                        withRefusalOf: error
                    ))
                    isSubmitting = false
                }
            } catch {
                await MainActor.run {
                    actionError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    isSubmitting = false
                }
            }
        }
    }
}

// MARK: Transfer

struct TransferDocumentView: View {
    let document: PersistentDocument

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var identities: [PersistentIdentity]

    @State private var recipientId: String = ""
    @State private var isSubmitting = false
    @State private var didComplete = false
    @State private var confirmedId: String?
    @State private var persistWarning: String?
    @State private var actionError: DocumentActionErrorBox?

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    ActionStatusView(
                        didComplete: didComplete,
                        confirmedId: confirmedId,
                        persistWarning: persistWarning,
                        onDone: { dismiss() }
                    )
                } else {
                    Section {
                        DetailRow(label: "Document ID", value: document.documentId)
                        DetailRow(label: "Type", value: document.documentType)
                    }
                    Section {
                        TextField("Recipient identity ID (base58)", text: $recipientId)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .disabled(isSubmitting)
                            .accessibilityIdentifier("documentTransfer.recipientField")
                    } header: {
                        Text("Recipient Identity")
                    } footer: {
                        Text("The identity that will become the new owner.")
                    }
                    submitSection
                }
            }
            .navigationTitle("Transfer Document")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }.disabled(isSubmitting)
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .alert(item: $actionError) { err in
                Alert(title: Text("Transfer failed"), message: Text(err.message), dismissButton: .default(Text("OK")))
            }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView().controlSize(.small)
                        Text("Broadcasting…")
                    } else {
                        Text("Transfer / Broadcast")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .accessibilityIdentifier("documentTransfer.submitButton")
            .disabled(isSubmitting || normalizedRecipient == nil)
        }
    }

    /// Recipient normalized to a 32-byte `Identifier`, or nil if the
    /// entered string isn't a valid base58/hex identifier.
    private var normalizedRecipient: Identifier? {
        let trimmed = recipientId.trimmingCharacters(in: .whitespacesAndNewlines)
        if let data = Data.identifier(fromBase58: trimmed), data.count == 32 {
            return data
        }
        if let data = Data(hexString: trimmed), data.count == 32 {
            return data
        }
        return nil
    }

    private func ownerIdentity() -> PersistentIdentity? {
        identities.first {
            $0.network == appState.currentNetwork
                && $0.wallet != nil
                && $0.identityIdBase58 == document.ownerIdBase58
        }
    }

    private func submit() {
        guard let owner = ownerIdentity() else {
            actionError = .init(message: DocumentActionError.identityNotFound.localizedDescription)
            return
        }
        guard let recipient = normalizedRecipient else {
            actionError = .init(message: "Enter a valid recipient identity ID.")
            return
        }
        let wallet: ManagedPlatformWallet
        do {
            wallet = try DocumentActionRunner.resolveWallet(
                for: owner, walletManager: walletManager
            )
        } catch {
            actionError = .init(message: error.localizedDescription)
            return
        }

        isSubmitting = true
        let signer = KeychainSigner(modelContainer: modelContext.container, network: owner.network)
        let ownerId = owner.identityId
        let contractId = document.contractIdData
        let typeName = document.documentType
        let docId = document.id

        Task {
            do {
                let (confirmedDocId, canonicalJSON) = try await wallet.transferDocument(
                    ownerIdentityId: ownerId,
                    contractId: contractId,
                    documentType: typeName,
                    documentId: docId,
                    recipientId: recipient,
                    signer: signer
                )
                _ = signer
                await MainActor.run {
                    persistWarning = DocumentPersistence.applyOwnerChange(
                        document: document,
                        newOwnerId: recipient,
                        canonicalJSON: canonicalJSON,
                        modelContext: modelContext
                    )
                    confirmedId = confirmedDocId.toBase58String()
                    isSubmitting = false
                    didComplete = true
                }
            } catch {
                await MainActor.run {
                    actionError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    isSubmitting = false
                }
            }
        }
    }
}

// MARK: Set price

struct SetDocumentPriceView: View {
    let document: PersistentDocument

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var identities: [PersistentIdentity]

    @State private var priceText: String = ""
    @State private var isSubmitting = false
    @State private var didComplete = false
    @State private var confirmedId: String?
    @State private var persistWarning: String?
    @State private var actionError: DocumentActionErrorBox?

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    ActionStatusView(
                        didComplete: didComplete,
                        confirmedId: confirmedId,
                        persistWarning: persistWarning,
                        onDone: { dismiss() }
                    )
                } else {
                    Section {
                        DetailRow(label: "Document ID", value: document.documentId)
                        DetailRow(label: "Type", value: document.documentType)
                    }
                    Section {
                        TextField("Price (credits)", text: $priceText)
                            .keyboardType(.numberPad)
                            .disabled(isSubmitting)
                            .accessibilityIdentifier("documentSetPrice.priceField")
                    } header: {
                        Text("Price in credits")
                    } footer: {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Listing price for the document. 1 DASH = 100,000,000,000 credits. 0 does not take the document off sale: transfer it to its current owner for that.")
                            if DocumentPriceOffer.isZero(priceText) {
                                Text(DocumentPriceOffer.zeroPriceWarning)
                                    .foregroundColor(.red)
                                    .accessibilityIdentifier("documentSetPrice.zeroPriceWarning")
                            }
                        }
                    }
                    submitSection
                }
            }
            .navigationTitle("Set Document Price")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }.disabled(isSubmitting)
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .alert(item: $actionError) { err in
                Alert(title: Text("Set price failed"), message: Text(err.message), dismissButton: .default(Text("OK")))
            }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView().controlSize(.small)
                        Text("Broadcasting…")
                    } else {
                        Text("Set Price / Broadcast")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .accessibilityIdentifier("documentSetPrice.submitButton")
            .disabled(isSubmitting || UInt64(priceText.trimmingCharacters(in: .whitespaces)) == nil)
        }
    }

    private func ownerIdentity() -> PersistentIdentity? {
        identities.first {
            $0.network == appState.currentNetwork
                && $0.wallet != nil
                && $0.identityIdBase58 == document.ownerIdBase58
        }
    }

    private func submit() {
        guard let owner = ownerIdentity() else {
            actionError = .init(message: DocumentActionError.identityNotFound.localizedDescription)
            return
        }
        guard let price = UInt64(priceText.trimmingCharacters(in: .whitespaces)) else {
            actionError = .init(message: "Enter a valid price in credits.")
            return
        }
        let wallet: ManagedPlatformWallet
        do {
            wallet = try DocumentActionRunner.resolveWallet(
                for: owner, walletManager: walletManager
            )
        } catch {
            actionError = .init(message: error.localizedDescription)
            return
        }

        isSubmitting = true
        let signer = KeychainSigner(modelContainer: modelContext.container, network: owner.network)
        let ownerId = owner.identityId
        let contractId = document.contractIdData
        let typeName = document.documentType
        let docId = document.id

        Task {
            do {
                let (confirmedDocId, canonicalJSON) = try await wallet.setDocumentPrice(
                    ownerIdentityId: ownerId,
                    contractId: contractId,
                    documentType: typeName,
                    documentId: docId,
                    price: price,
                    signer: signer
                )
                _ = signer
                await MainActor.run {
                    persistWarning = DocumentPersistence.applyUpdate(
                        document: document,
                        canonicalJSON: canonicalJSON,
                        modelContext: modelContext
                    )
                    confirmedId = confirmedDocId.toBase58String()
                    isSubmitting = false
                    didComplete = true
                }
            } catch {
                await MainActor.run {
                    actionError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    isSubmitting = false
                }
            }
        }
    }
}

// MARK: Purchase

/// Purchase a for-sale document with one of the wallet's controlled
/// identities that is NOT the current owner. Reuses
/// `DocumentWithPriceView`'s read to auto-fetch the on-chain price and
/// for-sale state, then signs the purchase with the chosen purchaser.
struct PurchaseDocumentView: View {
    let document: PersistentDocument

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var transitionState: TransitionState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var identities: [PersistentIdentity]

    /// Bound to `DocumentWithPriceView`, which fetches + publishes the
    /// price into `transitionState`. Seeded with the document id so the
    /// read fires immediately.
    @State private var documentIdField: String = ""
    @State private var selectedPurchaserId: String = ""
    @State private var isSubmitting = false
    @State private var didComplete = false
    @State private var confirmedId: String?
    @State private var persistWarning: String?
    @State private var actionError: DocumentActionErrorBox?

    /// Controlled identities on the active network that are not the
    /// current owner — eligible purchasers (buyer ≠ owner).
    private var eligiblePurchasers: [PersistentIdentity] {
        identities.filter {
            $0.network == appState.currentNetwork
                && $0.wallet != nil
                && $0.identityIdBase58 != document.ownerIdBase58
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    ActionStatusView(
                        didComplete: didComplete,
                        confirmedId: confirmedId,
                        persistWarning: persistWarning,
                        onDone: { dismiss() }
                    )
                } else {
                    Section {
                        DetailRow(label: "Document ID", value: document.documentId)
                        DetailRow(label: "Type", value: document.documentType)
                        DetailRow(label: "Current Owner", value: document.ownerIdBase58)
                    }
                    Section {
                        // Read-only price probe; user does not edit the id.
                        DocumentWithPriceView(
                            documentId: $documentIdField,
                            contractId: document.contractIdBase58,
                            documentType: document.documentType,
                            currentIdentityId: selectedPurchaserId.isEmpty ? nil : selectedPurchaserId
                        )
                        .disabled(true)
                    } header: {
                        Text("Price")
                    }
                    Section {
                        Picker("Purchaser", selection: $selectedPurchaserId) {
                            Text("Select purchaser").tag("")
                            ForEach(eligiblePurchasers) { identity in
                                Text(identity.alias ?? identity.identityIdBase58)
                                    .tag(identity.identityIdBase58)
                                    .accessibilityIdentifier("documentPurchase.buyer.\(identity.identityIdBase58)")
                            }
                        }
                        .accessibleFormPicker("documentPurchase.buyerPicker")
                        .disabled(isSubmitting)
                    } header: {
                        Text("Purchaser Identity")
                    } footer: {
                        Text("The identity that buys and becomes the new owner. Must differ from the current owner.")
                    }
                    submitSection
                }
            }
            .navigationTitle("Purchase Document")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }.disabled(isSubmitting)
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .alert(item: $actionError) { err in
                Alert(title: Text("Purchase failed"), message: Text(err.message), dismissButton: .default(Text("OK")))
            }
            .onAppear {
                documentIdField = document.documentId
                // Clear the shared price state on entry so a stale value
                // from a prior probe (this `transitionState` is app-wide)
                // can't enable Purchase before the disabled
                // `DocumentWithPriceView` above republishes *this*
                // document's price. submit() also re-reads it, so a stale
                // price could otherwise be broadcast.
                transitionState.documentOffer = nil
            }
            .onDisappear { transitionState.documentOffer = nil }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView().controlSize(.small)
                        Text("Broadcasting…")
                    } else {
                        Text(transitionState.documentOffer?.purchaseTitle ?? "Purchase")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .accessibilityIdentifier("documentPurchase.submitButton")
            .disabled(isSubmitting || selectedPurchaserId.isEmpty || transitionState.documentOffer?.purchasePrice == nil)
        } footer: {
            if let refusal = transitionState.documentOffer?.refusal {
                Text(refusal)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("documentPurchase.refusal")
            }
        }
    }

    private func submit() {
        guard let purchaser = eligiblePurchasers.first(where: { $0.identityIdBase58 == selectedPurchaserId }) else {
            actionError = .init(message: "Select a purchaser identity held by a loaded wallet.")
            return
        }
        guard let price = transitionState.documentOffer?.purchasePrice else {
            actionError = .init(message: transitionState.documentOffer?.refusal ?? "The document's price is not known yet.")
            return
        }
        let wallet: ManagedPlatformWallet
        do {
            // The purchaser signs (and becomes the new owner), so resolve
            // the purchaser's wallet; Rust picks the purchaser's key.
            wallet = try DocumentActionRunner.resolveWallet(
                for: purchaser, walletManager: walletManager
            )
        } catch {
            actionError = .init(message: error.localizedDescription)
            return
        }

        isSubmitting = true
        let signer = KeychainSigner(modelContainer: modelContext.container, network: purchaser.network)
        let purchaserId = purchaser.identityId
        let contractId = document.contractIdData
        let typeName = document.documentType
        let docId = document.id

        Task {
            do {
                let (confirmedDocId, canonicalJSON) = try await wallet.purchaseDocument(
                    purchaserId: purchaserId,
                    contractId: contractId,
                    documentType: typeName,
                    documentId: docId,
                    price: price,
                    signer: signer
                )
                _ = signer
                await MainActor.run {
                    persistWarning = DocumentPersistence.applyOwnerChange(
                        document: document,
                        newOwnerId: purchaserId,
                        canonicalJSON: canonicalJSON,
                        modelContext: modelContext
                    )
                    confirmedId = confirmedDocId.toBase58String()
                    isSubmitting = false
                    didComplete = true
                }
            } catch {
                await MainActor.run {
                    actionError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    isSubmitting = false
                }
            }
        }
    }
}

// MARK: - Local persistence for confirmed mutations

/// Apply a confirmed document mutation to the local `PersistentDocument`
/// cache. Persistence stays in Swift per `swift-sdk/CLAUDE.md`; the
/// broadcast already happened in Rust. Each helper returns a non-nil
/// warning string if the local save failed (the broadcast is on-chain
/// regardless), or nil on success.
@MainActor
enum DocumentPersistence {
    /// Create: insert the confirmed document so it shows up in the Documents
    /// list (DOC-01).
    ///
    /// `canonicalJSON` is the confirmed document's query-side JSON (system
    /// fields + DPP-normalized properties as returned by the Rust side), not
    /// the user's raw form input, so the local cache matches what a DOC-01
    /// query would return.
    ///
    /// The contract is looked up by id in `modelContext`: the form may hold
    /// the row of a contract preview, which is in another store. A document
    /// of a contract that is not saved has no link until the contract is
    /// (`DataContractStore.save`).
    static func insertCreated(
        documentId: Identifier,
        documentType: String,
        contractId: Data,
        ownerId: Identifier,
        canonicalJSON: String,
        network: Network,
        modelContext: ModelContext
    ) throws {
        let networkRaw = network.rawValue
        let contract = try modelContext.fetch(
            FetchDescriptor<PersistentDataContract>(
                predicate: #Predicate { $0.id == contractId && $0.networkRaw == networkRaw }
            )
        ).first
        let document = PersistentDocument(
            documentId: documentId.toBase58String(),
            documentType: documentType,
            revision: 1,
            data: canonicalJSON.data(using: .utf8) ?? Data(),
            contractId: contractId.toBase58String(),
            ownerId: ownerId.toBase58String(),
            network: network
        )
        // Link to the parent contract so cascading cleanup works and the
        // contract-scoped document list picks it up, and to its type's row.
        document.dataContract = contract
        document.documentType_relation = document.documentTypeRow
        modelContext.insert(document)
        document.linkToLocalIdentityIfNeeded(in: modelContext)
        do {
            try modelContext.save()
        } catch {
            // Save failed — detach the row we just inserted so a later
            // save from elsewhere can't silently flush it, which would
            // contradict the "not saved locally" warning we surface.
            modelContext.delete(document)
            throw error
        }
    }

    /// Replace / set-price: refresh `data` from the confirmed canonical
    /// JSON and bump the revision.
    static func applyUpdate(
        document: PersistentDocument,
        canonicalJSON: String,
        modelContext: ModelContext
    ) -> String? {
        let blob = canonicalJSON.data(using: .utf8) ?? document.data
        document.updateProperties(blob)
        document.revision = nextRevision(from: canonicalJSON, fallback: document.revision)
        return save(modelContext)
    }

    /// Transfer / purchase: change the owner and refresh from canonical
    /// JSON (which now reflects the new owner + bumped revision).
    static func applyOwnerChange(
        document: PersistentDocument,
        newOwnerId: Identifier,
        canonicalJSON: String,
        modelContext: ModelContext
    ) -> String? {
        let blob = canonicalJSON.data(using: .utf8) ?? document.data
        document.updateProperties(blob)
        document.ownerId = newOwnerId.toBase58String()
        document.ownerIdData = newOwnerId
        document.revision = nextRevision(from: canonicalJSON, fallback: document.revision)
        // Re-link the owner relationship if the new owner is local.
        document.ownerIdentity = nil
        document.linkToLocalIdentityIfNeeded(in: modelContext)
        return save(modelContext)
    }

    /// Delete: remove the row.
    static func applyDelete(
        document: PersistentDocument,
        modelContext: ModelContext
    ) -> String? {
        modelContext.delete(document)
        return save(modelContext)
    }

    /// Erase: once Rust observed the document ABSENT, remove the local row
    /// for it on the erasing identity's network. Matches network, contract,
    /// type and id, so a row saved from another network with the same ids
    /// is kept. Returns a warning if the read or save failed, nil otherwise
    /// (including when no local row exists).
    static func removeErasedLocalCopy(
        networkRaw: UInt32,
        contractId: String,
        documentType: String,
        documentId: String,
        modelContext: ModelContext
    ) -> String? {
        let descriptor = FetchDescriptor<PersistentDocument>(
            predicate: #Predicate {
                $0.networkRaw == networkRaw
                    && $0.contractId == contractId
                    && $0.documentType == documentType
                    && $0.documentId == documentId
            }
        )
        let matches: [PersistentDocument]
        do {
            matches = try modelContext.fetch(descriptor)
        } catch {
            return "Platform reports the document absent, but reading the copy saved on this device failed: \(error.localizedDescription)."
        }
        guard !matches.isEmpty else { return nil }
        for document in matches {
            modelContext.delete(document)
        }
        do {
            try modelContext.save()
            return nil
        } catch {
            return "Platform reports the document absent, but removing the copy saved on this device failed: \(error.localizedDescription)."
        }
    }

    /// Extract `$revision` from the canonical JSON, falling back to the
    /// existing revision when absent / unparseable.
    private static func nextRevision(from canonicalJSON: String, fallback: Int32) -> Int32 {
        guard let data = canonicalJSON.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return fallback
        }
        if let rev = obj["$revision"] as? NSNumber {
            return rev.int32Value
        }
        if let revStr = obj["$revision"] as? String, let rev = Int32(revStr) {
            return rev
        }
        return fallback
    }

    private static func save(_ modelContext: ModelContext) -> String? {
        do {
            try modelContext.save()
            return nil
        } catch {
            return "Broadcast confirmed, but updating the local copy failed: \(error.localizedDescription). The change is on-chain."
        }
    }
}

/// Production "Create Document" flow.
///
/// Renders the document type's schema fields (via `DocumentFieldsView`),
/// picks an owner identity, and broadcasts a real document state
/// transition through `ManagedPlatformWallet.createDocument(...)` — which
/// routes to `platform_wallet_create_document_with_signer` and the
/// `platform-wallet` library's `create_document_with_signer`. The
/// signing key is selected and used entirely on the Rust side via the
/// wallet's keychain-backed `KeychainSigner`; this view only collects
/// values, marshals them to a properties JSON string, calls the wrapper,
/// and persists the confirmed `PersistentDocument`.
///
/// This is distinct from the Settings builder/test-signer path
/// (`documentCreate(...)` in `StateTransitionExtensions`).
///
/// Launchable two ways:
///   - From `DocumentTypeDetailsView` with `presetDocumentType` set
///     (contract + type fixed, schema already in scope).
///   - From the Documents tab "+" with no preset (the user picks a
///     contract + document type first).
struct CreateDocumentView: View {
    /// When set, the contract + document type are fixed to this row and
    /// the pickers are hidden. When nil, the user selects them. It can be a
    /// row of a contract preview (`ContractPreviewState`): read it, and never
    /// link it to the document that is stored.
    let presetDocumentType: PersistentDocumentType?

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) var dismiss

    @Query private var contracts: [PersistentDataContract]
    @Query private var identities: [PersistentIdentity]

    @State private var selectedContract: PersistentDataContract?
    @State private var selectedDocumentTypeName = ""
    /// Owner identity id (base58). Drives the AccessiblePicker selection.
    @State private var selectedOwnerId: String = ""

    /// Field values produced by `DocumentFieldsView`. Byte-array fields
    /// arrive as `Data`, identifier fields as `Data`, scalars as
    /// `Int`/`Double`/`Bool`/`String`, plain arrays as `[String]`, and typed
    /// arrays as `[Any]` of JSON-native elements (identifier elements as
    /// base58 and byte array elements as hex strings, never `Data`), or as
    /// the `DocumentTypedArray.InputError` refusing the list.
    @State private var fieldValues: [String: Any] = [:]

    @State private var isSubmitting = false
    @State private var submitError: SubmitError?
    @State private var didComplete = false
    @State private var createdDocumentId: String?
    /// Set when the broadcast succeeded but writing the local SwiftData
    /// row failed — the document is on-chain, just not cached locally yet.
    @State private var persistWarning: String?

    init(presetDocumentType: PersistentDocumentType? = nil) {
        self.presetDocumentType = presetDocumentType
    }

    private struct SubmitError: Identifiable {
        let id = UUID()
        var title = "Create failed"
        let message: String
    }

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    successSection
                } else {
                    if presetDocumentType == nil {
                        selectionSection
                    } else {
                        presetSection
                    }
                    ownerSection
                    if let docType = resolvedDocumentType {
                        schemaSection(for: docType)
                    }
                    submitSection
                }
            }
            .navigationTitle("New Document")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSubmitting)
                }
            }
            // Prevent swipe-to-dismiss while the (non-idempotent) broadcast
            // is in flight, so the user can't lose the result/warning.
            .interactiveDismissDisabled(isSubmitting)
            .alert(item: $submitError) { err in
                Alert(
                    title: Text(err.title),
                    message: Text(err.message),
                    dismissButton: .default(Text("OK"))
                )
            }
        }
    }

    // MARK: - Sections

    private var selectionSection: some View {
        Section("Document") {
            Picker("Contract", selection: $selectedContract) {
                Text("Select a contract").tag(nil as PersistentDataContract?)
                ForEach(activeContracts) { contract in
                    Text(contract.name).tag(contract as PersistentDataContract?)
                }
            }
            .accessibleFormPicker("createDocument.contractPicker")
            .disabled(isSubmitting)
            .onChange(of: selectedContract) { _, _ in
                // A new contract may not have the previously-selected type
                // (or could share a name) — clear so the picker isn't stale.
                selectedDocumentTypeName = ""
            }

            if let contract = selectedContract {
                Picker("Document Type", selection: $selectedDocumentTypeName) {
                    Text("Select type").tag("")
                    ForEach(documentTypeNames(for: contract), id: \.self) { type in
                        Text(type)
                            .tag(type)
                            .accessibilityIdentifier("createDocument.docType.\(type)")
                    }
                }
                .accessibleFormPicker("createDocument.docTypePicker")
                .disabled(isSubmitting)
            }
        }
    }

    private var presetSection: some View {
        Section("Document") {
            if let docType = presetDocumentType {
                HStack {
                    Label("Contract", systemImage: "doc.plaintext")
                    Spacer()
                    Text(docType.dataContract?.name ?? docType.contractIdBase58)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                HStack {
                    Label("Document Type", systemImage: "doc.text")
                    Spacer()
                    Text(docType.name)
                        .foregroundColor(.secondary)
                }
            }
        }
    }

    private var ownerSection: some View {
        Section {
            Picker("Owner", selection: $selectedOwnerId) {
                Text("Select owner").tag("")
                ForEach(ownerIdentities) { identity in
                    Text(identity.alias ?? identity.identityIdBase58)
                        .tag(identity.identityIdBase58)
                        .accessibilityIdentifier("createDocument.owner.\(identity.identityIdBase58)")
                }
            }
            .accessibleFormPicker("createDocument.ownerPicker")
            .disabled(isSubmitting)
        } header: {
            Text("Owner Identity")
        } footer: {
            Text("The identity that owns and signs for this document. Signing uses this wallet's keychain-backed signer.")
        }
    }

    @ViewBuilder
    private func schemaSection(for docType: PersistentDocumentType) -> some View {
        Section {
            DocumentFieldsView(documentType: docType, fieldValues: $fieldValues)
                // Re-identify per document type so the field editors reset,
                // and clear the parent values — otherwise switching type in
                // the no-preset flow could submit the previous schema's values.
                .id(docType.id)
                .onChange(of: docType.id) { _, _ in
                    fieldValues = [:]
                }
        } header: {
            Text("Fields")
        } footer: {
            if let required = docType.requiredFields, !required.isEmpty {
                Text("Required: \(required.joined(separator: ", "))")
            }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView()
                            .controlSize(.small)
                        Text("Broadcasting…")
                    } else {
                        Text("Create / Broadcast")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .accessibilityIdentifier("createDocument.submitButton")
            .disabled(!canSubmit || isSubmitting)
        }
    }

    private var successSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Document created", systemImage: "checkmark.seal.fill")
                    .foregroundColor(.green)
                    .font(.headline)
                if let id = createdDocumentId {
                    HStack(alignment: .top) {
                        Text("ID:")
                            .foregroundColor(.secondary)
                        Text(id)
                            .font(.system(.caption, design: .monospaced))
                            .lineLimit(2)
                            .truncationMode(.middle)
                    }
                }
                if let warning = persistWarning {
                    Label(warning, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundColor(.orange)
                }
                Button {
                    dismiss()
                } label: {
                    Text("Done")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("createDocument.doneButton")
                .padding(.top, 4)
            }
        }
    }

    // MARK: - Derived state

    /// The `PersistentDocumentType` row backing the schema form — either
    /// the preset, or the one matching the selected contract + type name.
    private var resolvedDocumentType: PersistentDocumentType? {
        if let preset = presetDocumentType { return preset }
        guard let contract = selectedContract, !selectedDocumentTypeName.isEmpty else {
            return nil
        }
        return contract.documentTypes?.first { $0.name == selectedDocumentTypeName }
    }

    /// Owner identities limited to the active network and to wallets the
    /// app actually holds (so a `KeychainSigner` exists for signing). None
    /// when the network changed under a preset type of another one.
    private var ownerIdentities: [PersistentIdentity] {
        if let preset = presetDocumentType?.dataContract, preset.network != appState.currentNetwork {
            return []
        }
        return identities.filter { $0.network == appState.currentNetwork && $0.wallet != nil }
    }

    /// Contracts limited to the active network — pairing a current-network
    /// owner with a contract from another network would fetch/broadcast
    /// against the wrong SDK network.
    private var activeContracts: [PersistentDataContract] {
        contracts.filter { $0.network == appState.currentNetwork }
    }

    private var selectedOwnerIdentity: PersistentIdentity? {
        ownerIdentities.first { $0.identityIdBase58 == selectedOwnerId }
    }

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = selectedOwnerIdentity?.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    private var canSubmit: Bool {
        resolvedDocumentType != nil
            && selectedOwnerIdentity != nil
            && managedWallet != nil
    }

    private func documentTypeNames(for contract: PersistentDataContract) -> [String] {
        // Prefer the parsed PersistentDocumentType rows (they carry the
        // schema the form needs); fall back to the stored name list.
        if let types = contract.documentTypes, !types.isEmpty {
            // A private type (protocol version 15) takes no ordinary document: its
            // store holds encrypted entries, read from the type's detail
            // screen.
            return types.filter { !$0.isPrivate }.map { $0.name }.sorted()
        }
        return contract.documentTypesList.sorted()
    }

    // MARK: - Submit

    private func submit() {
        guard
            let docType = resolvedDocumentType,
            let ownerIdentity = selectedOwnerIdentity,
            let wallet = managedWallet
        else {
            submitError = .init(message: "Select a document type and an owner identity held by a loaded wallet.")
            return
        }

        let propertiesJSON: String
        do {
            propertiesJSON = try Self.propertiesJSON(from: fieldValues, documentType: docType)
        } catch {
            submitError = .init(message: "Could not encode document fields: \(error.localizedDescription)")
            return
        }

        // Protocol version 14: consensus refuses a document breaking one of
        // its type's propertyConstraints rules (error 10422) and still charges
        // for the transition, so judge it first with the same Rust check.
        if let violation = propertyConstraintViolation(
            of: docType,
            propertiesJSON: propertiesJSON,
            ownerId: ownerIdentity.identityId
        ) {
            submitError = .init(
                title: "Not sent: a property constraint is broken",
                message: "Rule: \(violation.rule)\nViolation: \(violation.violation.name)\nReason: \(violation.message)"
            )
            return
        }

        isSubmitting = true
        // Fresh `KeychainSigner` per submit pass, same as
        // `TransferCreditsView` / `RegisterNameView`: the trampoline
        // derives the signing key on demand — no bytes leave Rust.
        let network = ownerIdentity.network
        let signer = KeychainSigner(modelContainer: modelContext.container, network: network)
        let ownerId = ownerIdentity.identityId
        let contractId = docType.contractId
        let typeName = docType.name

        Task {
            do {
                let (documentId, canonicalJSON) = try await wallet.createDocument(
                    ownerIdentityId: ownerId,
                    contractId: contractId,
                    documentType: typeName,
                    propertiesJSON: propertiesJSON,
                    signer: signer
                )
                _ = signer
                await MainActor.run {
                    // The broadcast is confirmed on-chain at this point.
                    // Persisting the local cache row is best-effort: if it
                    // fails we still report success (the document exists and
                    // is queryable) but flag the local-save failure rather
                    // than swallowing it.
                    do {
                        try DocumentPersistence.insertCreated(
                            documentId: documentId,
                            documentType: typeName,
                            contractId: contractId,
                            ownerId: ownerId,
                            canonicalJSON: canonicalJSON,
                            network: network,
                            modelContext: modelContext
                        )
                    } catch {
                        self.persistWarning = "Broadcast confirmed, but saving the local copy failed: \(error.localizedDescription). The document is on-chain and queryable."
                    }
                    self.createdDocumentId = documentId.toBase58String()
                    self.isSubmitting = false
                    self.didComplete = true
                }
            } catch {
                await MainActor.run {
                    self.submitError = .init(message: PlatformRefusalText.ownDescription(of: error))
                    self.isSubmitting = false
                }
            }
        }
    }

    /// The first propertyConstraints rule the document would break, or `nil`
    /// when it meets every rule judged or has none (the device clock stands in
    /// for the block time, a stored value read through `$old.` reads 0, and a
    /// rule reading a block height the create records, a `countOf` or `sumOf`
    /// total or a value of a referenced document is not judged).
    /// A check that cannot run (no SDK, no stored contract serialization)
    /// blocks nothing: consensus judges the document either way.
    private func propertyConstraintViolation(
        of docType: PersistentDocumentType,
        propertiesJSON: String,
        ownerId: Identifier
    ) -> PropertyConstraintViolation? {
        guard docType.declaresPropertyConstraints, let sdk = appState.sdk else { return nil }
        do {
            return try docType.propertyConstraintViolation(
                propertiesJSON: propertiesJSON,
                ownerId: ownerId,
                using: sdk
            )
        } catch {
            print("⚠️ propertyConstraints pre-check could not run: \(error.localizedDescription)")
            return nil
        }
    }

    // MARK: - Properties JSON

    /// Convert the form's `[String: Any]` into a JSON object string the
    /// Rust side can parse. `Data` values (byte arrays + identifiers)
    /// are encoded as hex strings — the schema-driven sanitize step in
    /// `create_document_with_signer` decodes hex/base64 byte arrays and
    /// hex/base58 identifiers back to native values. `object`-typed
    /// fields arrive as the editor's raw JSON `String`; they are parsed
    /// back into a nested object so they serialize as objects, not as a
    /// JSON string. Other values are JSON-native and pass through,
    /// typed arrays included: their elements are already `Int` (`UInt64`
    /// above `Int.max`) / `Double` / `Bool` / `String`, which the same
    /// sanitize step narrows or decodes
    /// per element.
    ///
    /// Throws, so that nothing is broadcast, when a typed array failed its
    /// client-side check (the field value is then the
    /// `DocumentTypedArray.InputError` itself: a refused transition is still
    /// paid for) and when any value is one JSON cannot carry, such as NaN
    /// from a number field, which `JSONSerialization` would otherwise raise
    /// on as an Objective-C exception. The state-transition builder
    /// (`TransitionDetailView`) encodes its document fields here too.
    static func propertiesJSON(
        from fieldValues: [String: Any],
        documentType: PersistentDocumentType
    ) throws -> String {
        let objectFields = Set(
            documentType.propertiesList?
                .filter { $0.type == "object" }
                .map(\.name) ?? []
        )
        var jsonObject: [String: Any] = [:]
        // Sorted, so the reported refusal does not depend on hash order
        for key in fieldValues.keys.sorted() {
            guard let value = fieldValues[key] else { continue }
            if let refusal = value as? DocumentTypedArray.InputError {
                throw refusal
            }
            if let data = value as? Data {
                jsonObject[key] = data.toHexString()
            } else if objectFields.contains(key), let text = value as? String {
                let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty, let objData = trimmed.data(using: .utf8) else { continue }
                // Throws on invalid JSON → surfaced as an encode error.
                jsonObject[key] = try JSONSerialization.jsonObject(with: objData)
            } else {
                jsonObject[key] = value
            }
            if let encoded = jsonObject[key], !JSONSerialization.isValidJSONObject([encoded]) {
                throw DocumentPropertiesEncodingError.notJSON(property: key)
            }
        }
        let data = try JSONSerialization.data(withJSONObject: jsonObject, options: [])
        return String(data: data, encoding: .utf8) ?? "{}"
    }
}

/// A document field value `JSONSerialization` cannot encode.
enum DocumentPropertiesEncodingError: LocalizedError {
    case notJSON(property: String)

    var errorDescription: String? {
        switch self {
        case let .notJSON(property):
            return "\(property) holds a value JSON cannot carry (a number must be finite)."
        }
    }
}

struct DetailRow: View {
    let label: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .font(.caption)
                .foregroundColor(.secondary)
            Text(value)
                .font(.subheadline)
                .lineLimit(nil)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

private let dateFormatter: DateFormatter = {
    let formatter = DateFormatter.gregorian()
    formatter.dateStyle = .medium
    formatter.timeStyle = .short
    return formatter
}()
