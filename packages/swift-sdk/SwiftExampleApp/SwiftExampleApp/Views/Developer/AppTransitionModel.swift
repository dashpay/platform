import Foundation
import SwiftDashSDK

/// The bytes of a transition another app built, as typed or pasted.
enum AppTransitionInput {
    /// Hex first: a hex text also reads as base64, as other bytes.
    static func bytes(_ text: String) -> Data? {
        let compact = text.filter { !$0.isWhitespace }
        guard !compact.isEmpty else { return nil }
        if let hex = Data(hexString: compact), !hex.isEmpty { return hex }
        var base64 = compact
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        base64 += String(repeating: "=", count: (4 - base64.count % 4) % 4)
        guard let data = Data(base64Encoded: base64), !data.isEmpty else { return nil }
        return data
    }
}

/// The lines a review shows before anything is signed.
enum AppTransitionSummary {
    static func lines(_ transition: ManagedPlatformWallet.ParsedStateTransition) -> [String] {
        var lines = ["Kind: \(transition.kindName)"]
        switch transition.kind {
        case .creditTransfer(let transfer):
            lines.append("Pays \(KeyLimitsFormatting.dash(transfer.amount)) to \(transfer.recipientId.toBase58String())")
        case .identityUpdate(let update):
            lines.append("Adds \(update.addPublicKeys.count) keys")
            for key in update.addPublicKeys { lines += keyLines(key) }
            if !update.disablePublicKeyIds.isEmpty {
                lines.append("Disables keys " + update.disablePublicKeyIds.map { "#\($0)" }.joined(separator: ", "))
            }
        case .batch(let batch):
            for (index, row) in batch.transitions.enumerated() {
                lines.append("\(index + 1). \(batchLine(row))")
                if !row.complete, let details = row.details { lines.append(details) }
            }
        case .dataContractCreate(let contract), .dataContractUpdate(let contract):
            lines.append("Contract \(contract.contractId.toBase58String())")
            lines.append("Document types: " + contract.documentTypeNames.joined(separator: ", "))
        case .other:
            break
        }
        if transition.userFeeIncrease > 0 {
            lines.append("Raises the processing fee by \(transition.userFeeIncrease)%")
        }
        // Rust says when the fields above leave something out.
        if !transition.complete {
            lines.append(transition.details ?? "Not every field of this transition is shown above.")
        }
        return lines
    }

    /// Everything an added key may do, and every limit it does not have: the
    /// app that asks for the key may hold it.
    static func keyLines(_ key: ManagedPlatformWallet.IdentityPubkey) -> [String] {
        let bounds: String
        switch key.contractBounds {
        case nil:
            bounds = "Not limited to a contract"
        case .singleContract(let id):
            bounds = "Only for contract \(id.toBase58String())"
        case .singleContractDocumentType(let id, let documentTypeName):
            bounds = "Only for documents of type \(documentTypeName) of contract \(id.toBase58String())"
        case .contractGroup(let id):
            bounds = "Only for contract group \(id.toBase58String())"
        }
        let expiry = key.expiresAt.map {
            "Expires \(AppDate.formatted(Date(timeIntervalSince1970: TimeInterval($0) / 1000)))"
        }
        return [
            "Adds key #\(key.keyId): \(key.purpose.name), \(key.securityLevel.name), \(key.keyType.name)",
            "Key data: \(key.pubkeyBytes.toHexString())",
            bounds,
            key.totalBudget.map { "May spend \(KeyLimitsFormatting.dash($0)) in total" } ?? "No spending budget",
            expiry ?? "Never expires",
            key.readOnly ? "Read only" : "Not read only",
        ]
    }

    /// What the identity of a token transition is to it: paid, or acted on.
    static func counterparty(ofTokenAction action: String, _ identityId: Data) -> String {
        let id = identityId.toBase58String()
        switch action {
        case "Transfer", "Mint": return "to \(id)"
        case "Freeze", "Unfreeze", "DestroyFrozenFunds": return "tokens of \(id)"
        default: return "identity \(id)"
        }
    }

    private static func batchLine(_ row: ManagedPlatformWallet.ParsedBatchedTransition) -> String {
        switch row {
        case .document(let document):
            return joined([
                "Document \(document.action)", document.documentType,
                document.documentId.toBase58String(),
                "of contract \(document.dataContractId.toBase58String())",
                document.amount.map { "amount \($0)" },
                document.recipientId.map { "to \($0.toBase58String())" },
            ])
        case .token(let token):
            return joined([
                "Token \(token.action)", token.tokenId.toBase58String(),
                "of contract \(token.dataContractId.toBase58String())",
                token.amount.map { "amount \($0)" },
                token.recipientId.map { counterparty(ofTokenAction: token.action, $0) },
                token.tokenCount.map { "count \($0)" },
            ])
        case .feeShares(let shares):
            return joined([
                "Fee shares \(shares.action)", "of contract \(shares.dataContractId.toBase58String())",
                shares.shares.map { "\($0) shares" },
                shares.credits.map { "\($0) credits" },
                shares.counterpartyId.map { "with \($0.toBase58String())" },
            ])
        }
    }

    private static func joined(_ parts: [String?]) -> String {
        parts.compactMap { $0 }.joined(separator: ", ")
    }
}

/// A transition that was signed here, as it is kept on this device. It has to
/// outlive the app: once it may have been sent, only submitting the same
/// bytes again can tell what became of it.
struct KeptAppTransition: Codable, Equatable {
    let signedBytes: Data
    let transactionId: Data
    /// The identity to read again once an update of it is confirmed.
    let updatedIdentityId: Data?
    /// A copy may have reached a node.
    var mayHaveBeenSent = false

    private static func key(_ walletId: Data) -> String { "appTransition.\(walletId.toHexString())" }

    static func stored(for walletId: Data, in defaults: UserDefaults) -> KeptAppTransition? {
        defaults.data(forKey: key(walletId)).flatMap { try? JSONDecoder().decode(Self.self, from: $0) }
    }

    static func store(_ kept: KeptAppTransition?, for walletId: Data, in defaults: UserDefaults) {
        defaults.set(kept.flatMap { try? JSONEncoder().encode($0) }, forKey: key(walletId))
    }
}

/// Review, sign and submit a transition another app built (ID-44), for one
/// wallet. Every check is Rust's: what the bytes ask for, whether this wallet
/// may sign them, with which key, and what became of them.
@MainActor
final class AppTransitionModel: ObservableObject {
    enum Work: Equatable { case reviewing, signing, submitting }

    @Published private(set) var work: Work?
    @Published private(set) var review: AppTransitionReview?
    @Published private(set) var kept: KeptAppTransition?
    @Published private(set) var outcome: AppTransitionOutcome?
    @Published private(set) var errorText: String?

    private let walletId: Data
    private let defaults: UserDefaults
    /// The bytes `review` was made of: what is signed is what was shown.
    private var reviewed: Data?
    /// Counts the edits of the input: a review that ends after one is not of
    /// the bytes on screen, and is dropped.
    private var inputGeneration = 0

    private static var byWallet: [Data: AppTransitionModel] = [:]

    /// The model of a wallet, the same object each time the screen is opened.
    static func of(_ walletId: Data) -> AppTransitionModel {
        if let model = byWallet[walletId] { return model }
        let model = AppTransitionModel(walletId: walletId)
        byWallet[walletId] = model
        return model
    }

    init(walletId: Data, defaults: UserDefaults = .standard) {
        self.walletId = walletId
        self.defaults = defaults
        kept = KeptAppTransition.stored(for: walletId, in: defaults)
    }

    /// A signed transition is settled or discarded before the next review.
    var canReview: Bool { work == nil && kept == nil }
    var canSign: Bool { work == nil && kept == nil && review != nil }
    var canSubmit: Bool { work == nil && kept != nil }

    /// Whether discarding the signed transition could lead to the same change
    /// being made twice.
    var discardNeedsWarning: Bool {
        guard let kept, kept.mayHaveBeenSent else { return false }
        switch outcome {
        case .confirmed, .stale, .insufficientCredits, .rejected: return false
        case .pending, .notSent, nil: return true
        }
    }

    /// The typed bytes changed: an earlier review is not of them.
    func inputChanged() {
        inputGeneration += 1
        review = nil
        reviewed = nil
        errorText = nil
    }

    func review(_ bytes: Data, perform: (Data) async throws -> AppTransitionReview) async {
        guard canReview else { return }
        work = .reviewing
        defer { work = nil }
        review = nil
        reviewed = nil
        outcome = nil
        errorText = nil
        let generation = inputGeneration
        do {
            let answer = try await perform(bytes)
            guard generation == inputGeneration else { return }
            review = answer
            reviewed = bytes
        } catch {
            guard generation == inputGeneration else { return }
            errorText = "Nothing was signed. \(error.localizedDescription)"
        }
    }

    func sign(perform: (Data, AppTransitionReview) async throws -> SignedAppTransition) async {
        guard canSign, let review, let reviewed else { return }
        work = .signing
        defer { work = nil }
        errorText = nil
        do {
            let signed = try await perform(reviewed, review)
            var updated: Data?
            if case .identityUpdate(let update) = review.summary.kind { updated = update.identityId }
            keep(KeptAppTransition(
                signedBytes: signed.signedBytes, transactionId: signed.transactionId, updatedIdentityId: updated))
        } catch {
            errorText = "Nothing was sent. \(error.localizedDescription)"
        }
    }

    /// Submit the kept bytes, never new ones. That a copy may be out is
    /// stored before the call, so a closed app does not forget it.
    func submit(
        perform: (Data, _ mayHaveBeenSent: Bool) async throws -> AppTransitionOutcome,
        refreshIdentity: (Data) async -> Void = { _ in }
    ) async {
        guard canSubmit, var current = kept else { return }
        work = .submitting
        defer { work = nil }
        errorText = nil
        outcome = nil
        let sentBefore = current.mayHaveBeenSent
        current.mayHaveBeenSent = true
        keep(current)
        do {
            let result = try await perform(current.signedBytes, sentBefore)
            outcome = result
            if result == .notSent { restore(sentBefore) }
            if result == .confirmed, let identityId = current.updatedIdentityId {
                await refreshIdentity(identityId)
            }
        } catch {
            if PaymentFailure.holdsSubmission(after: error) {
                outcome = .pending
            } else {
                restore(sentBefore)
                errorText = "Nothing was sent. \(error.localizedDescription)"
            }
        }
    }

    /// The signed bytes, to hand to someone else. Whoever has them can submit
    /// them, so from here on they may have been sent, which is stored first.
    func export() -> Data? {
        guard work == nil, var current = kept else { return nil }
        current.mayHaveBeenSent = true
        keep(current)
        // An earlier refusal says nothing about the copy that is out now.
        if outcome != .confirmed {
            outcome = .pending
            errorText = nil
        }
        return current.signedBytes
    }

    func discard() {
        guard work == nil else { return }
        keep(nil)
        review = nil
        reviewed = nil
        outcome = nil
        errorText = nil
    }

    private func restore(_ mayHaveBeenSent: Bool) {
        guard var current = kept else { return }
        current.mayHaveBeenSent = mayHaveBeenSent
        keep(current)
    }

    private func keep(_ transition: KeptAppTransition?) {
        kept = transition
        KeptAppTransition.store(transition, for: walletId, in: defaults)
    }

    static func text(_ outcome: AppTransitionOutcome) -> String {
        switch outcome {
        case .confirmed: return "Confirmed: it executed on Platform."
        case .pending: return "Pending: it may have been sent and its result is not known. Submit the same bytes again to find out."
        case .notSent: return "Not sent: no node took it. You can submit it again."
        case .stale: return "Stale: its nonce or revision is out of date. The app has to build it again."
        case .insufficientCredits: return "The identity cannot pay for it."
        case .rejected(let message): return "Platform refused it. \(message)"
        }
    }
}
