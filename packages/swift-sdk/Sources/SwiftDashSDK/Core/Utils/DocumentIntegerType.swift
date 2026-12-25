import Foundation

/// The integer type a document schema property names (protocol version 16).
///
/// ```json
/// "count": { "type": "u8", "minimum": 0, "maximum": 100, "position": 1 }
/// ```
///
/// The name is the type the value is stored as. The elements of a typed
/// array name their type the same way (`"items": { "type": "u16" }`).
///
/// A contract kept as a JSON schema from before protocol version 16 still
/// writes `"type": "integer"`, which names no type: `init?(schemaType:)` is
/// `nil` for it, and `isInteger(schemaType:)` takes both spellings.
///
/// This type only reads the name back, so a client can show it and
/// recognise an integer field. DPP validated the declaration when the
/// contract was registered, and DPP holds every value to the type's range;
/// the SDK does not check that range itself.
public enum DocumentIntegerType: String, CaseIterable, Hashable, Sendable {
    case u8, u16, u32, u64, i8, i16, i32, i64

    /// The type a schema's `type` keyword names, or `nil` for any other
    /// type, the unsized `"integer"` included.
    public init?(schemaType: String?) {
        guard let schemaType, let type = Self(rawValue: schemaType) else { return nil }
        self = type
    }

    /// Whether a schema's `type` keyword is an integer: one of the eight
    /// names, or `"integer"` as contracts kept from before protocol version
    /// 16 write it.
    public static func isInteger(schemaType: String?) -> Bool {
        schemaType == "integer" || Self(schemaType: schemaType) != nil
    }

    /// The name as a schema writes it: `"u8"`, `"i64"` and so on.
    public var name: String { rawValue }
}
