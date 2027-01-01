import SwiftDashSDK
import SwiftUI

/// Describes one batch item from the direct inputs of its kind and hands it
/// to the batch. It composes what one identity signs alone at one price: no
/// group action (`BatchItem.GroupActionInfo`), no price tiers
/// (`BatchItem.TokenPricing.setPrices`), and no token payment, entropy or
/// contest fund for a document; `BatchItem` itself takes all of them. Only
/// the typed text is read here (identifiers, numbers, JSON); whether the item
/// is valid is Rust's and Platform's to say when the batch is sent.
struct BatchItemComposerView: View {
    let onAdd: (BatchItem) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var draft = BatchItemDraft()
    @State private var inputError: String?

    var body: some View {
        NavigationStack {
            Form {
                Section("Kind") {
                    Picker("Kind", selection: $draft.kind) {
                        ForEach(BatchItemDraft.Kind.allCases) { kind in
                            Text(kind.title).tag(kind)
                        }
                    }
                    .accessibilityIdentifier("batch.composer.kind")
                }
                Section {
                    TextField("Contract id (base58)", text: $draft.contractId)
                        .accessibilityIdentifier("batch.composer.contractId")
                    if draft.kind.isDocument {
                        TextField("Document type", text: $draft.documentType)
                            .accessibilityIdentifier("batch.composer.documentType")
                        if draft.kind != .documentCreate {
                            TextField("Document id (base58)", text: $draft.documentId)
                                .accessibilityIdentifier("batch.composer.documentId")
                        }
                    } else {
                        TextField("Token position", text: $draft.tokenPosition)
                            .keyboardType(.numberPad)
                            .accessibilityIdentifier("batch.composer.tokenPosition")
                    }
                    if let label = draft.kind.identityLabel {
                        TextField(label, text: $draft.identityId)
                            .accessibilityIdentifier("batch.composer.identityId")
                    }
                    if let label = draft.kind.amountLabel {
                        TextField(label, text: $draft.amount)
                            .keyboardType(.numberPad)
                            .accessibilityIdentifier("batch.composer.amount")
                    }
                    if let label = draft.kind.priceLabel {
                        TextField(label, text: $draft.price)
                            .keyboardType(.numberPad)
                            .accessibilityIdentifier("batch.composer.price")
                        if draft.kind == .documentUpdatePrice, DocumentPriceOffer.isZero(draft.price) {
                            Text(DocumentPriceOffer.zeroPriceWarning)
                                .font(.caption)
                                .foregroundColor(.red)
                                .accessibilityIdentifier("batch.composer.zeroPriceWarning")
                        }
                    }
                    if draft.kind.takesProperties {
                        TextField("Properties (JSON object)", text: $draft.propertiesJSON, axis: .vertical)
                            .font(.system(.footnote, design: .monospaced))
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            .accessibilityIdentifier("batch.composer.properties")
                    }
                    if draft.kind == .tokenClaim {
                        Picker("Distribution", selection: $draft.distribution) {
                            Text("Pre-programmed").tag(TokenDistributionType.preProgrammed)
                            Text("Perpetual").tag(TokenDistributionType.perpetual)
                            Text("Once per identity").tag(TokenDistributionType.oncePerIdentity)
                        }
                    }
                    if draft.kind == .tokenEmergencyAction {
                        Picker("Action", selection: $draft.pauses) {
                            Text("Pause").tag(true)
                            Text("Resume").tag(false)
                        }
                    }
                    if draft.kind.takesPublicNote {
                        TextField("Public note (optional)", text: $draft.publicNote)
                            .accessibilityIdentifier("batch.composer.publicNote")
                    }
                } header: {
                    Text("Inputs")
                } footer: {
                    Text("Items signed by one identity alone, at one price. Group actions, price tiers and token payments are not composed here.")
                }
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                if let inputError {
                    Section {
                        Text(inputError)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("batch.composer.error")
                    }
                }
            }
            .navigationTitle("Add Item")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        do {
                            onAdd(try draft.item())
                            dismiss()
                        } catch {
                            inputError = error.localizedDescription
                        }
                    }
                    .accessibilityIdentifier("batch.composer.add")
                }
            }
        }
    }
}

/// The text a person typed for one item, read into a `BatchItem`.
struct BatchItemDraft {
    enum Kind: String, CaseIterable, Identifiable {
        case documentCreate, documentReplace, documentDelete, documentTransfer
        case documentUpdatePrice, documentPurchase
        case tokenMint, tokenBurn, tokenTransfer, tokenFreeze, tokenUnfreeze
        case tokenDestroyFrozenFunds, tokenClaim, tokenEmergencyAction, tokenSetPrice
        case tokenDirectPurchase

        var id: String { rawValue }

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

        var isDocument: Bool { rawValue.hasPrefix("document") }

        var takesProperties: Bool { self == .documentCreate || self == .documentReplace }

        var takesPublicNote: Bool { !isDocument && self != .tokenDirectPurchase }

        var identityLabel: String? {
            switch self {
            case .documentTransfer, .tokenTransfer: return "Recipient id (base58)"
            case .tokenMint: return "Recipient id (base58)"
            case .tokenFreeze, .tokenUnfreeze, .tokenDestroyFrozenFunds: return "Identity id (base58)"
            default: return nil
            }
        }

        var amountLabel: String? {
            switch self {
            case .tokenMint, .tokenBurn, .tokenTransfer, .tokenDirectPurchase: return "Amount"
            default: return nil
            }
        }

        var priceLabel: String? {
            switch self {
            case .documentUpdatePrice, .documentPurchase: return "Price (credits)"
            case .tokenSetPrice: return "Price per token (credits; empty stops direct purchases)"
            case .tokenDirectPurchase: return "Total agreed price (credits)"
            default: return nil
            }
        }
    }

    struct InputError: LocalizedError {
        let errorDescription: String?
        init(_ message: String) { errorDescription = message }
    }

    var kind: Kind = .tokenTransfer
    var contractId = ""
    var documentType = ""
    var documentId = ""
    // Each meaning keeps its own text, so switching kinds never carries a
    // value into a field that means something else: a recipient never becomes
    // the identity a freeze acts on, and a total price never becomes a price
    // per token.
    var recipientId = ""
    var targetIdentityId = ""
    var tokenPosition = "0"
    var amount = ""
    var documentPrice = ""
    var pricePerToken = ""
    var totalAgreedPrice = ""
    var propertiesJSON = "{}"
    var publicNote = ""
    var distribution: TokenDistributionType = .perpetual
    var pauses = true

    /// The identity field the current kind shows.
    var identityId: String {
        get { self[keyPath: identityField] }
        set { self[keyPath: identityField] = newValue }
    }

    /// The price field the current kind shows.
    var price: String {
        get { self[keyPath: priceField] }
        set { self[keyPath: priceField] = newValue }
    }

    private var identityField: WritableKeyPath<BatchItemDraft, String> {
        switch kind {
        case .tokenFreeze, .tokenUnfreeze, .tokenDestroyFrozenFunds: return \.targetIdentityId
        default: return \.recipientId
        }
    }

    private var priceField: WritableKeyPath<BatchItemDraft, String> {
        switch kind {
        case .tokenSetPrice: return \.pricePerToken
        case .tokenDirectPurchase: return \.totalAgreedPrice
        default: return \.documentPrice
        }
    }

    /// A 32-byte identifier written in base58. Base58 decodes text of any
    /// length, so the length is checked here.
    private func identifier(_ text: String, _ field: String) throws -> Identifier {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let bytes = Data.identifier(fromBase58: trimmed), bytes.count == 32 else {
            throw InputError("\(field) is not a base58 identifier of 32 bytes")
        }
        return bytes
    }

    private func number(_ text: String, _ field: String) throws -> UInt64 {
        guard let value = UInt64(text.trimmingCharacters(in: .whitespaces)) else {
            throw InputError("\(field) is not a whole number")
        }
        return value
    }

    private var note: String? {
        let trimmed = publicNote.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    func item() throws -> BatchItem {
        let contract = try identifier(contractId, "Contract id")
        let type = documentType.trimmingCharacters(in: .whitespaces)
        func properties() throws -> [String: BatchJSONValue] {
            do {
                return try BatchJSONValue.object(json: propertiesJSON)
            } catch {
                throw InputError("Properties are not a JSON object")
            }
        }
        func position() throws -> UInt16 {
            guard let value = UInt16(tokenPosition.trimmingCharacters(in: .whitespaces)) else {
                throw InputError("Token position is not a whole number from 0 to 65535")
            }
            return value
        }
        switch kind {
        case .documentCreate:
            return .documentCreate(contractId: contract, documentType: type, properties: try properties())
        case .documentReplace:
            return .documentReplace(
                contractId: contract, documentType: type,
                documentId: try identifier(documentId, "Document id"), properties: try properties())
        case .documentDelete:
            return .documentDelete(
                contractId: contract, documentType: type, documentId: try identifier(documentId, "Document id"))
        case .documentTransfer:
            return .documentTransfer(
                contractId: contract, documentType: type,
                documentId: try identifier(documentId, "Document id"),
                recipientId: try identifier(recipientId, "Recipient id"))
        case .documentUpdatePrice:
            return .documentUpdatePrice(
                contractId: contract, documentType: type,
                documentId: try identifier(documentId, "Document id"), price: try number(documentPrice, "Price"))
        case .documentPurchase:
            return .documentPurchase(
                contractId: contract, documentType: type,
                documentId: try identifier(documentId, "Document id"), price: try number(documentPrice, "Price"))
        case .tokenMint:
            let recipient = recipientId.trimmingCharacters(in: .whitespaces).isEmpty
                ? nil : try identifier(recipientId, "Recipient id")
            return .tokenMint(
                contractId: contract, tokenPosition: try position(), amount: try number(amount, "Amount"),
                recipientId: recipient, publicNote: note)
        case .tokenBurn:
            return .tokenBurn(
                contractId: contract, tokenPosition: try position(), amount: try number(amount, "Amount"),
                publicNote: note)
        case .tokenTransfer:
            return .tokenTransfer(
                contractId: contract, tokenPosition: try position(), amount: try number(amount, "Amount"),
                recipientId: try identifier(recipientId, "Recipient id"), publicNote: note)
        case .tokenFreeze:
            return .tokenFreeze(
                contractId: contract, tokenPosition: try position(),
                identityId: try identifier(targetIdentityId, "Identity id"), publicNote: note)
        case .tokenUnfreeze:
            return .tokenUnfreeze(
                contractId: contract, tokenPosition: try position(),
                identityId: try identifier(targetIdentityId, "Identity id"), publicNote: note)
        case .tokenDestroyFrozenFunds:
            return .tokenDestroyFrozenFunds(
                contractId: contract, tokenPosition: try position(),
                identityId: try identifier(targetIdentityId, "Identity id"), publicNote: note)
        case .tokenClaim:
            return .tokenClaim(
                contractId: contract, tokenPosition: try position(), distribution: distribution, publicNote: note)
        case .tokenEmergencyAction:
            return .tokenEmergencyAction(
                contractId: contract, tokenPosition: try position(), action: pauses ? .pause : .resume,
                publicNote: note)
        case .tokenSetPrice:
            let pricing: BatchItem.TokenPricing? = pricePerToken.trimmingCharacters(in: .whitespaces).isEmpty
                ? nil : .singlePrice(try number(pricePerToken, "Price"))
            return .tokenSetPrice(contractId: contract, tokenPosition: try position(), pricing: pricing, publicNote: note)
        case .tokenDirectPurchase:
            return .tokenDirectPurchase(
                contractId: contract, tokenPosition: try position(), amount: try number(amount, "Amount"),
                totalAgreedPrice: try number(totalAgreedPrice, "Total agreed price"))
        }
    }
}
