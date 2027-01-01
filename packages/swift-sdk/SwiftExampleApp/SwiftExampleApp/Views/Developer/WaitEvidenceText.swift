import Foundation
import SwiftDashSDK

/// What the proof of a write established, as rows to show (SYS-19).
enum WaitEvidenceText {
    struct Step: Equatable, Identifiable {
        let id: Int
        let title: String
        let content: Content
    }

    enum Content: Equatable {
        case waited(Waited)
        /// The write went through and there is no evidence of its wait.
        case unavailable(String)
    }

    struct Waited: Equatable {
        let guarantee: String
        let executionProved: String
        let ownerBalance: String
        let block: String
        let receipt: String
        let stateBefore: [String]
    }

    static func steps(_ evidence: Result<WalletWriteEvidence, WalletWriteEvidenceError>) -> [Step] {
        switch evidence {
        case .failure(.notWritten):
            return [Step(id: 0, title: "Evidence", content: .unavailable("The write went through. The call wrote no evidence."))]
        case .failure(.unreadable(let reason)):
            return [Step(id: 0, title: "Evidence", content: .unavailable(
                "The write went through. Its evidence cannot be read: \(reason)"))]
        case .success(let evidence) where evidence.steps.isEmpty:
            return [Step(id: 0, title: "Evidence", content: .unavailable("This call waited for no result."))]
        case .success(let evidence):
            return evidence.steps.enumerated().map { index, step in
                let title = EmergencySwitchUI.displayName("\(step.step)")
                switch step.wait {
                case .waited(let evidence):
                    return Step(id: index, title: title, content: .waited(waited(evidence)))
                case .absent(let reason):
                    return Step(id: index, title: title, content: .unavailable(
                        "The write went through without a wait of this call: \(reason)"))
                }
            }
        }
    }

    static func waited(_ evidence: WaitEvidence) -> Waited {
        let metadata = evidence.metadata
        return Waited(
            guarantee: guarantee(evidence.guarantee),
            executionProved: evidence.executionProved ? "Yes" : "No",
            ownerBalance: evidence.ownerBalance.map(credits) ?? "Not in the proof",
            block: "\(metadata.height), \(AppDate.formatted(Date(timeIntervalSince1970: Double(metadata.timeMs) / 1000), timeStyle: .standard)), protocol version \(metadata.protocolVersion)",
            receipt: evidence.receipt.map { "Block \($0.blockHeight), code \($0.code), fee \($0.gasUsed)" } ?? "None sent",
            stateBefore: stateBefore(evidence.stateBeforeBlock))
    }

    private static func guarantee(_ guarantee: ProofGuarantee) -> String {
        switch guarantee {
        case .executionProved: return "Execution proved"
        case .affectedState: return "Affected state"
        case .other(let other): return other.type
        }
    }

    static func stateBefore(_ state: StateBeforeBlockVerification) -> [String] {
        switch state {
        case .notInResponse:
            return ["The node did not prove it"]
        case .notReadable:
            return ["This build cannot read the proof"]
        case .verified(let batch):
            return batch.items.flatMap(\.entries).map(entry) + batch.batchEntries.map(entry)
        case .verifiedBalanceTransfer(let sender, let recipient, _, _):
            return ["Sender: \(balance(sender))", "Recipient: \(balance(recipient))"]
        case .verifiedIdentity(let identity, _, _):
            return ["Identity: \(balance(identity))"]
        case .verifiedEntries(let entries, _, _):
            return entries.map(entry)
        case .other(let other):
            return [other.type]
        }
    }

    private static func balance(_ identity: IdentityStateBeforeBlock) -> String {
        identity.balance.map(credits) ?? "no balance yet"
    }

    private static func entry(_ entry: StateEntry) -> String {
        let key: String
        switch entry.key {
        case .document(_, let documentType, let documentId, _):
            key = "Document \(documentType) \(KeyLimitsFormatting.shortId(documentId))"
        case .indexOnly(_, let documentType, _, _):
            key = "Index entry of \(documentType)"
        case .identityCreditBalance(let identityId):
            key = "Balance of \(KeyLimitsFormatting.shortId(identityId))"
        case .identityRevision(let identityId):
            key = "Revision of \(KeyLimitsFormatting.shortId(identityId))"
        default:
            key = "\(entry.key)"
        }
        switch entry.state {
        case .absent: return "\(key): absent"
        case .value(.credits(let amount)): return "\(key): \(credits(amount))"
        case .value(.document): return "\(key): present"
        case .value(let value): return "\(key): \(value)"
        case .commitment(_, let matchesItem):
            return "\(key): stored commitment \(matchesItem ? "matches" : "differs")"
        case .other(let other): return "\(key): \(other.type)"
        }
    }

    private static func credits(_ amount: UInt64) -> String { "\(amount) credits" }
}
