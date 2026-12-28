import Foundation

/// The per-property immutability a mutable document type declares
/// (meta-schema v3, protocol version 14).
///
/// `immutableProperties` is the type's `immutable` keyword: top-level
/// properties frozen at document creation while the rest of the document
/// stays replaceable. `immutableAllowSetting` is its `immutableAllowSetting`
/// keyword: the subset a replace may still SET while the stored document has
/// no value for the property, frozen from then on (it can then neither change
/// nor be removed). DPP now refuses a contract with that keyword, so only a
/// schema already stored on the device can carry it, and it is still shown.
/// `conditionallyImmutable` replaces it: the
/// `{ "property": "p", "when": { ... } }` entries of `immutable`, frozen for
/// any replace their condition holds for.
///
/// Every entry names a TOP-LEVEL property: listing an object freezes it
/// whole, nested values included. Consensus enforces them on every replace
/// (`DocumentImmutablePropertyChangedError`, state error code 40128), and a
/// rejected state transition is still paid for, so the UI locks the frozen
/// fields up front. A conditional field is not locked but marked, with its
/// condition: conditions are evaluated in Rust only, never here.
public struct DocumentTypeImmutability: Equatable, Sendable {
    /// Nothing frozen: every pre-v14 document type, and every v14 type that
    /// declares no `immutable` list.
    public static let none = DocumentTypeImmutability(immutable: [], allowSetting: [])

    /// One `immutable` entry that carries a condition.
    public struct ConditionalProperty: Equatable, Sendable {
        /// The top-level property the entry freezes.
        public let property: String

        /// The entry's `when`, as compact JSON with sorted keys. For display
        /// only.
        public let condition: String

        public init(property: String, condition: String) {
            self.property = property
            self.condition = condition
        }

        /// The entry in one line: `code when {"present":"$old.code"}`.
        public var summary: String { "\(property) when \(condition)" }
    }

    /// The properties the `immutable` keyword lists by name, frozen from
    /// creation, deduplicated and sorted for display.
    public let immutableProperties: [String]

    /// The `immutableAllowSetting` keyword, deduplicated and sorted, kept
    /// exactly as authored rather than validated: DPP refuses a contract whose
    /// allowance names a property outside `immutable`, so such an entry can
    /// only reach a client through hand-edited JSON. `lockState(for:hasStoredValue:)`
    /// ignores it instead of unlocking anything.
    public let immutableAllowSetting: [String]

    /// The `immutable` entries that carry a condition, sorted by property.
    /// A property also listed by name is left out: it is frozen whatever the
    /// condition says.
    public let conditionallyImmutable: [ConditionalProperty]

    /// True when the type freezes no property at all, conditionally or not.
    public var isEmpty: Bool {
        immutableProperties.isEmpty && conditionallyImmutable.isEmpty
    }

    public init(
        immutable: [String],
        allowSetting: [String],
        conditional: [ConditionalProperty] = []
    ) {
        let frozen = Set(immutable)
        self.immutableProperties = frozen.sorted()
        self.immutableAllowSetting = Set(allowSetting).sorted()
        self.conditionallyImmutable = conditional
            .filter { !frozen.contains($0.property) }
            .sorted { $0.property < $1.property }
    }

    /// Read the keywords off a document type's schema dictionary, which is
    /// the whole type object as authored in the contract. A missing keyword
    /// freezes nothing, and an entry of neither form is ignored.
    public init(documentTypeSchema: [String: Any]?) {
        self.init(
            immutable: DocumentTypeImmutability.names(
                documentTypeSchema?["immutable"]),
            allowSetting: DocumentTypeImmutability.names(
                documentTypeSchema?["immutableAllowSetting"]),
            conditional: DocumentTypeImmutability.conditionalProperties(
                documentTypeSchema?["immutable"])
        )
    }

    private static func names(_ value: Any?) -> [String] {
        guard let entries = value as? [Any] else { return [] }
        return entries.compactMap { $0 as? String }
    }

    private static func conditionalProperties(_ value: Any?) -> [ConditionalProperty] {
        guard let entries = value as? [Any] else { return [] }
        return entries.compactMap { entry in
            guard let entry = entry as? [String: Any],
                  let property = entry["property"] as? String,
                  let when = entry["when"] as? [String: Any],
                  let data = try? JSONSerialization.data(
                      withJSONObject: when,
                      options: [.sortedKeys, .withoutEscapingSlashes]),
                  let condition = String(data: data, encoding: .utf8)
            else {
                return nil
            }
            return ConditionalProperty(property: property, condition: condition)
        }
    }

    /// How a replace form must treat one property of a document.
    public enum PropertyLock: Equatable, Sendable {
        /// Not immutable: editable as usual.
        case editable

        /// Frozen: any change, addition or removal is rejected by consensus.
        case frozen

        /// Listed under `immutableAllowSetting` and absent from the stored
        /// document: may be set exactly once, and is frozen from then on.
        case settableOnce

        /// Frozen for a replace the `condition` (compact JSON) holds for,
        /// editable for any other. Not evaluated here.
        case conditional(condition: String)
    }

    /// The lock state of `property` for a replace of a document that
    /// `hasStoredValue` for it. A settable-once property that already has a
    /// value is frozen: the allowance covers only the step from absent to
    /// present.
    public func lockState(for property: String, hasStoredValue: Bool) -> PropertyLock {
        guard immutableProperties.contains(property) else {
            return conditionallyImmutable
                .first { $0.property == property }
                .map { .conditional(condition: $0.condition) } ?? .editable
        }
        if !hasStoredValue && immutableAllowSetting.contains(property) {
            return .settableOnce
        }
        return .frozen
    }
}
