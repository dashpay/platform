import Foundation

/// A JSON value as the batch calls exchange it: the properties of a document an
/// item writes, a document a result cell holds, and the fields of a value this
/// SDK does not model (`BatchOtherValue`).
///
/// Integers keep their exact value: a number Foundation's `JSONDecoder`
/// reads as an integer decodes as `.int` when it fits `Int64` and as `.uint`
/// when only `UInt64` holds it. That includes an integral value written with
/// a fraction or an exponent (`1.0` and `1e0` are `.int(1)`); only a number
/// with no integral value, or one no 64-bit integer holds, becomes `.double`.
public enum BatchJSONValue: Sendable, Equatable, Hashable {
    case null
    case bool(Bool)
    case int(Int64)
    case uint(UInt64)
    case double(Double)
    case string(String)
    case array([BatchJSONValue])
    case object([String: BatchJSONValue])

    /// The value `json` spells.
    public init(json: String) throws {
        self = try JSONDecoder().decode(BatchJSONValue.self, from: Data(json.utf8))
    }

    /// The object `json` spells, the shape a document's properties take.
    /// Throws for text that is not one JSON object.
    public static func object(json: String) throws -> [String: BatchJSONValue] {
        guard case .object(let object) = try BatchJSONValue(json: json) else {
            throw DecodingError.typeMismatch(
                [Swift.String: BatchJSONValue].self,
                DecodingError.Context(codingPath: [], debugDescription: "expected one JSON object")
            )
        }
        return object
    }

    /// The JSON text of this value, keys sorted.
    public func jsonString() throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return String(decoding: try encoder.encode(self), as: UTF8.self)
    }
}

extension BatchJSONValue: Codable {
    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let value = try? container.decode(Bool.self) {
            self = .bool(value)
        } else if let value = try? container.decode(Int64.self) {
            self = .int(value)
        } else if let value = try? container.decode(UInt64.self) {
            self = .uint(value)
        } else if let value = try? container.decode(Double.self) {
            self = .double(value)
        } else if let value = try? container.decode(String.self) {
            self = .string(value)
        } else if let value = try? container.decode([BatchJSONValue].self) {
            self = .array(value)
        } else {
            self = .object(try container.decode([Swift.String: BatchJSONValue].self))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null: try container.encodeNil()
        case .bool(let value): try container.encode(value)
        case .int(let value): try container.encode(value)
        case .uint(let value): try container.encode(value)
        case .double(let value): try container.encode(value)
        case .string(let value): try container.encode(value)
        case .array(let value): try container.encode(value)
        case .object(let value): try container.encode(value)
        }
    }
}

extension BatchJSONValue: ExpressibleByNilLiteral, ExpressibleByBooleanLiteral,
    ExpressibleByIntegerLiteral, ExpressibleByFloatLiteral, ExpressibleByStringLiteral,
    ExpressibleByArrayLiteral, ExpressibleByDictionaryLiteral {
    public init(nilLiteral: ()) { self = .null }
    public init(booleanLiteral value: Bool) { self = .bool(value) }
    public init(integerLiteral value: Int64) { self = .int(value) }
    public init(floatLiteral value: Double) { self = .double(value) }
    public init(stringLiteral value: String) { self = .string(value) }
    public init(arrayLiteral elements: BatchJSONValue...) { self = .array(elements) }
    public init(dictionaryLiteral elements: (String, BatchJSONValue)...) {
        self = .object(Dictionary(elements, uniquingKeysWith: { _, last in last }))
    }
}

/// The batch JSON a native call returned was not what this SDK reads.
struct BatchJSONShapeError: Error, CustomStringConvertible {
    let description: String
}

/// Reads the fields of one JSON object the batch calls return, naming the
/// field in every refusal so an unreadable answer says where it broke.
struct BatchJSONObject {
    let fields: [String: BatchJSONValue]
    let path: String

    init(_ value: BatchJSONValue, path: String) throws {
        guard case .object(let fields) = value else {
            throw BatchJSONShapeError(description: "\(path): expected an object")
        }
        self.fields = fields
        self.path = path
    }

    private func shape(_ key: String, _ expected: String) -> BatchJSONShapeError {
        BatchJSONShapeError(description: "\(path).\(key): expected \(expected)")
    }

    /// The field's value; a missing field reads as null.
    func value(_ key: String) -> BatchJSONValue {
        fields[key] ?? .null
    }

    func isNull(_ key: String) -> Bool {
        value(key) == .null
    }

    /// Refuses an object missing any of `keys`; an explicit null is present.
    func requirePresent(_ keys: String...) throws {
        for key in keys where fields[key] == nil {
            throw BatchJSONShapeError(description: "\(path).\(key): missing")
        }
    }

    func object(_ key: String) throws -> BatchJSONObject {
        try BatchJSONObject(value(key), path: "\(path).\(key)")
    }

    func optionalObject(_ key: String) throws -> BatchJSONObject? {
        isNull(key) ? nil : try object(key)
    }

    func array(_ key: String) throws -> [BatchJSONValue] {
        guard case .array(let elements) = value(key) else { throw shape(key, "an array") }
        return elements
    }

    func objects(_ key: String) throws -> [BatchJSONObject] {
        try array(key).enumerated().map { index, element in
            try BatchJSONObject(element, path: "\(path).\(key)[\(index)]")
        }
    }

    func string(_ key: String) throws -> String {
        guard case .string(let text) = value(key) else { throw shape(key, "a string") }
        return text
    }

    func optionalString(_ key: String) throws -> String? {
        isNull(key) ? nil : try string(key)
    }

    func bool(_ key: String) throws -> Bool {
        guard case .bool(let flag) = value(key) else { throw shape(key, "a boolean") }
        return flag
    }

    func uint64(_ key: String) throws -> UInt64 {
        switch value(key) {
        case .int(let number) where number >= 0: return UInt64(number)
        case .uint(let number): return number
        default: throw shape(key, "an unsigned integer")
        }
    }

    func optionalUInt64(_ key: String) throws -> UInt64? {
        isNull(key) ? nil : try uint64(key)
    }

    func int64(_ key: String) throws -> Int64 {
        guard case .int(let number) = value(key) else { throw shape(key, "an integer") }
        return number
    }

    func uint32(_ key: String) throws -> UInt32 {
        guard let number = UInt32(exactly: try uint64(key)) else { throw shape(key, "a 32-bit unsigned integer") }
        return number
    }

    func optionalUInt32(_ key: String) throws -> UInt32? {
        isNull(key) ? nil : try uint32(key)
    }

    func uint16(_ key: String) throws -> UInt16 {
        guard let number = UInt16(exactly: try uint64(key)) else { throw shape(key, "a 16-bit unsigned integer") }
        return number
    }

    /// A base58 identifier.
    func identifier(_ key: String) throws -> Identifier {
        guard let bytes = Data.identifier(fromBase58: try string(key)) else {
            throw shape(key, "a base58 identifier")
        }
        return bytes
    }

    /// Bytes written as hex.
    func hex(_ key: String) throws -> Data {
        guard let bytes = Data(hexString: try string(key)) else { throw shape(key, "hex bytes") }
        return bytes
    }

    /// The fields other than `excluded`, as they came.
    func fields(excluding excluded: Set<String>) -> [String: BatchJSONValue] {
        fields.filter { !excluded.contains($0.key) }
    }
}
