import Foundation

/// A document permission refusal. Both identifiers are base58 strings.
public struct DocumentActionNotPermitted: Equatable, Sendable {
    public enum Reason: String, Equatable, Sendable, Decodable {
        case fieldsNotGranted = "FieldsNotGranted"
        case notPermitted = "NotPermitted"
    }

    public let documentId: String
    public let documentTypeName: String
    public let action: String
    public let actorId: String
    public let reason: Reason

    static let consensusCode: UInt32 = 40156

    private struct Detail: Decodable {
        let type: String
        let documentId: String
        let documentTypeName: String
        let action: String
        let actorId: String
        let reason: Reason
    }

    init?(json: Data) {
        guard let detail = try? JSONDecoder().decode(Detail.self, from: json),
              detail.type == "documentActionNotPermitted" else { return nil }
        documentId = detail.documentId
        documentTypeName = detail.documentTypeName
        action = detail.action
        actorId = detail.actorId
        reason = detail.reason
    }

    init?(detail: UnsafePointer<CChar>?) {
        guard let detail else { return nil }
        self.init(json: Data(bytes: detail, count: strlen(detail)))
    }
}
