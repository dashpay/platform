import Foundation

/// The integer type a document schema property names (protocol version 16).
///
/// ```json
/// "count": { "type": "u8", "minimum": 0, "maximum": 100, "position": 1 }
/// ```
///
/// The name is the type the value is stored as. `minimum`, `maximum`, `enum`
/// and `const` only narrow the values, inside the type's range. The elements
/// of a typed array name their type the same way (`"items": { "type": "u16" }`).
///
/// A contract kept as a JSON schema from before protocol version 16 still
/// writes `"type": "integer"`, which names no type: `init?(schemaType:)` is
/// `nil` for it, and `isInteger(schemaType:)` takes both spellings.
///
/// DPP validated the declaration when the contract was registered; this type
/// only reads the name back, and consensus still checks every value.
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

    /// The least value the type holds.
    public var minimum: Int64 {
        switch self {
        case .u8, .u16, .u32, .u64: return 0
        case .i8: return Int64(Int8.min)
        case .i16: return Int64(Int16.min)
        case .i32: return Int64(Int32.min)
        case .i64: return Int64.min
        }
    }

    /// The greatest value the type holds. `UInt64`, so `u64` is exact.
    public var maximum: UInt64 {
        switch self {
        case .u8: return UInt64(UInt8.max)
        case .u16: return UInt64(UInt16.max)
        case .u32: return UInt64(UInt32.max)
        case .u64: return UInt64.max
        case .i8: return UInt64(Int8.max)
        case .i16: return UInt64(Int16.max)
        case .i32: return UInt64(Int32.max)
        case .i64: return UInt64(Int64.max)
        }
    }

    /// Whether `value` lies inside the type's range.
    public func contains<T: BinaryInteger>(_ value: T) -> Bool {
        if value < 0 {
            return Int64(exactly: value).map { $0 >= minimum } ?? false
        }
        return UInt64(exactly: value).map { $0 <= maximum } ?? false
    }

    /// The declared `minimum` and `maximum` narrowed to the type's range, as
    /// decimal text: a bound that is not declared, or lies outside the type,
    /// is the type's own. `u8` with no bounds is `("0", "255")`, and with
    /// `maximum: 100` is `("0", "100")`.
    public func bounds(minimum declaredMinimum: Int?, maximum declaredMaximum: Int?) -> (minimum: String, maximum: String) {
        let lower = declaredMinimum
            .flatMap { Int64($0) >= minimum ? String($0) : nil } ?? String(minimum)
        let upper = declaredMaximum
            .flatMap { $0 < 0 || UInt64($0) <= maximum ? String($0) : nil } ?? String(maximum)
        return (lower, upper)
    }
}
