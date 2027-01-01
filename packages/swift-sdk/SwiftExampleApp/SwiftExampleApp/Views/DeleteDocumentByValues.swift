import Foundation

/// The values that identify an index-only document when it is deleted
/// (DOC-26): its own properties as it was created, and its creation time.
enum DeleteDocumentByValues {
    /// The text the form starts from, out of the stored document. No other
    /// `$` field may be sent; whether the time is needed is Rust's answer.
    static func seed(from properties: [String: Any]?) -> String {
        var values = (properties ?? [:]).filter { !$0.key.hasPrefix("$") }
        if let createdAt = properties?["$createdAt"] as? NSNumber { values["$createdAt"] = createdAt }
        guard let data = try? JSONSerialization.data(withJSONObject: values, options: [.prettyPrinted, .sortedKeys]),
              let text = String(data: data, encoding: .utf8)
        else { return "{}" }
        return text
    }

    /// Whether `text` is a JSON object, which is all the form checks.
    static func isObject(_ text: String) -> Bool {
        (try? JSONSerialization.jsonObject(with: Data(text.utf8))) is [String: Any]
    }
}

/// The deletes by values that may have been sent, by document id. Kept outside
/// the sheet, for as long as the app runs: the document is still listed after
/// such a delete, and a reopened sheet must not send a second one until the
/// person checked what became of the first.
@MainActor
final class DocumentDeleteHolds: ObservableObject {
    static let shared = DocumentDeleteHolds()

    @Published private(set) var failures: [String: PaymentFailure] = [:]

    /// Hold `documentId` when `error` leaves open whether the delete was sent.
    /// - Returns: whether it holds now.
    func hold(_ documentId: String, after error: Error) -> Bool {
        let failure = PaymentFailure(error)
        guard failure.holdsSlot else { return false }
        failures[documentId] = failure
        return true
    }

    /// What the form says while `failure` holds the document: Platform's
    /// refusal where Rust marked it as one, else that it may have gone through.
    static func text(_ failure: PaymentFailure) -> String {
        let note = failure.platformRefusal
            ? PlatformRefusalText.platformRefusalNote
            : "The delete may have gone through. Search for the document before you delete it again."
        return "\(note)\n\n\(failure.detail)"
    }

    /// The person checked the document and confirmed it.
    func release(_ documentId: String) { failures[documentId] = nil }
}
