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
