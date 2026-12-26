import CoreFoundation
import Foundation

/// A failure of the module's own glue: an unknown manager id, an argument
/// from JavaScript that does not convert (see `DashSdkArguments`), or an SDK
/// call this version cannot make. Reported with domain `bridge` and no code.
struct DashSdkBridgeError: Error {
    let message: String

    init(_ message: String) {
        self.message = message
    }
}

/// Reads and type-checks the values JavaScript passed to a method, before
/// anything else runs.
///
/// React Native does not check an argument's type against the spec. An
/// object argument arrives as whatever JavaScript passed (an `NSDictionary`
/// for an object, an `NSNumber`, `NSString` or `NSArray` otherwise, `nil` for
/// `undefined`), and so does every field in it, except that a field whose
/// value is `null` is left out (see `nullFieldsKey`). Here:
///
/// - an object must be an `NSDictionary`;
/// - a required field must be present and of its type; an optional field is
///   absent, `NSNull` (both mean not given) or of its type;
/// - a number must be an `NSNumber` that is not a boolean, finite, integral
///   and in range for the Swift type it becomes;
/// - a string must be an `NSString`, and a hex or decimal string must then
///   be valid hex of the length its type has, or decimal digits of an
///   unsigned 64-bit integer.
///
/// A refusal is a `bridge` error whose message names the argument and field,
/// never its value: an options object can hold the mnemonic.
///
/// Foundation only, no SDK type, so it can be exercised on its own.
enum DashSdkArguments {
    /// `WalletId` and `IdentityId`.
    static let idLength = 32
    /// `ShieldedAddress`: a raw Orchard address.
    static let shieldedAddressLength = 43
    /// `Txid`: a Core transaction id.
    static let txidLength = 32

    // MARK: - Values

    static func string(_ value: Any?, _ name: String) throws -> String {
        guard let given = given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        return try string(of: given, name)
    }

    static func optionalString(_ value: Any?, _ name: String) throws -> String? {
        guard let given = given(value) else { return nil }
        return try string(of: given, name)
    }

    /// A number the Swift SDK takes as `UInt32`.
    static func number(_ value: Any?, _ name: String) throws -> UInt32 {
        guard let given = given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        return try number(of: given, name)
    }

    static func optionalNumber(_ value: Any?, _ name: String) throws -> UInt32? {
        guard let given = given(value) else { return nil }
        return try number(of: given, name)
    }

    /// An optional boolean. React Native passes JavaScript's booleans as
    /// `NSNumber`s of the boolean type; any other number is refused.
    static func optionalBoolean(_ value: Any?, _ name: String) throws -> Bool? {
        guard let given = given(value) else { return nil }
        guard let number = given as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name) must be a boolean")
        }
        return number.boolValue
    }

    /// An array whose elements are all numbers the Swift SDK takes as
    /// `UInt32`.
    static func numbers(_ value: Any?, _ name: String) throws -> [UInt32] {
        guard let given = given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            guard let present = Self.given(element) else {
                throw DashSdkBridgeError("\(name)[\(index)] is required")
            }
            return try number(of: present, "\(name)[\(index)]")
        }
    }

    static func object(_ value: Any?, _ name: String) throws -> DashSdkObject {
        guard let given = given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let fields = given as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        return DashSdkObject(name: name, fields: fields)
    }

    /// `value` unless it is absent: `nil` or `NSNull`.
    static func given(_ value: Any?) -> Any? {
        guard let value, !(value is NSNull) else { return nil }
        return value
    }

    private static func string(of value: Any, _ name: String) throws -> String {
        guard let string = value as? NSString else {
            throw DashSdkBridgeError("\(name) must be a string")
        }
        return string as String
    }

    private static func number(of value: Any, _ name: String) throws -> UInt32 {
        guard let number = value as? NSNumber else {
            throw DashSdkBridgeError("\(name) must be a number")
        }
        // `NSNumber` also wraps JavaScript's booleans.
        guard CFGetTypeID(number) != CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name) must be a number, not a boolean")
        }
        // `exactly:` refuses NaN, infinities, fractions, negatives and values
        // above `UInt32.max`.
        guard let integer = UInt32(exactly: number.doubleValue) else {
            throw DashSdkBridgeError("\(name) must be an integer from 0 to \(UInt32.max)")
        }
        return integer
    }

    // MARK: - Fields

    /// The field naming an object's `null` fields: `NULL_FIELDS` in
    /// `src/internal/null-fields.ts`. React Native on iOS leaves a field
    /// whose value is `null` out of the object it passes, unless the host
    /// turns on `enableModuleArgumentNSNullConversionIOS`, which makes it
    /// `NSNull`. So a `null` field cannot be told from a missing one, and
    /// JavaScript adds this list to the objects where the two differ.
    static let nullFieldsKey = "$nullFields"

    /// Whether `key` is in the object at all, `null` included: it holds a
    /// value or `NSNull`, or its `nullFieldsKey` list names it. A list that
    /// is not an array, and an element that is not a string, are ignored.
    static func has(_ fields: NSDictionary, _ key: String) -> Bool {
        if fields[key] != nil {
            return true
        }
        guard let names = fields[nullFieldsKey] as? NSArray else { return false }
        return names.contains { ($0 as? String) == key }
    }

    // MARK: - Encodings of strings

    /// Decodes a hex string, in either letter case, of exactly `length`
    /// bytes.
    static func bytes(_ hex: String, length: Int, _ name: String) throws -> Data {
        let data = try bytes(hex, name)
        guard data.count == length else {
            throw DashSdkBridgeError(
                "\(name) must be \(length) bytes (\(length * 2) hex characters), got \(data.count) bytes")
        }
        return data
    }

    /// Decodes a hex string, in either letter case, of any length.
    static func bytes(_ hex: String, _ name: String) throws -> Data {
        let digits = Array(hex.utf8)
        guard digits.count % 2 == 0 else {
            throw DashSdkBridgeError("\(name) is not hex: odd number of characters")
        }
        var data = Data(capacity: digits.count / 2)
        var index = 0
        while index < digits.count {
            guard let high = nibble(digits[index]), let low = nibble(digits[index + 1]) else {
                throw DashSdkBridgeError("\(name) is not hex")
            }
            data.append(high << 4 | low)
            index += 2
        }
        return data
    }

    static func id(_ hex: String, _ name: String) throws -> Data {
        try bytes(hex, length: idLength, name)
    }

    static func shieldedAddress(_ hex: String, _ name: String) throws -> Data {
        try bytes(hex, length: shieldedAddressLength, name)
    }

    /// The wire-order bytes the Swift SDK takes for the txid `hex`, given in
    /// display order as `DashSdkMarshal.displayHex` writes it: exactly 32
    /// bytes (the refusal of any other length is `bytes(_:length:_:)`'s),
    /// reversed.
    static func txid(_ hex: String, _ name: String) throws -> Data {
        Data(try bytes(hex, length: txidLength, name).reversed())
    }

    /// An unsigned 64-bit integer written as decimal digits only.
    static func uint64(_ text: String, _ name: String) throws -> UInt64 {
        guard !text.isEmpty, text.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }) else {
            throw DashSdkBridgeError("\(name) must be a decimal string of an unsigned 64-bit integer")
        }
        guard let value = UInt64(text, radix: 10) else {
            throw DashSdkBridgeError("\(name) does not fit in an unsigned 64-bit integer")
        }
        return value
    }

    private static func nibble(_ character: UInt8) -> UInt8? {
        switch character {
        case 0x30...0x39: return character - 0x30
        case 0x61...0x66: return character - 0x61 + 10
        case 0x41...0x46: return character - 0x41 + 10
        default: return nil
        }
    }
}

/// One object argument, or an object nested in one, read field by field.
/// Field names in errors are `argument.field`, for example `args.account`.
struct DashSdkObject {
    let name: String
    private let fields: NSDictionary

    init(name: String, fields: NSDictionary) {
        self.name = name
        self.fields = fields
    }

    private func field(_ key: String) -> Any? {
        fields[key]
    }

    private func path(_ key: String) -> String {
        "\(name).\(key)"
    }

    func string(_ key: String) throws -> String {
        try DashSdkArguments.string(field(key), path(key))
    }

    func optionalString(_ key: String) throws -> String? {
        try DashSdkArguments.optionalString(field(key), path(key))
    }

    func number(_ key: String) throws -> UInt32 {
        try DashSdkArguments.number(field(key), path(key))
    }

    func optionalNumber(_ key: String) throws -> UInt32? {
        try DashSdkArguments.optionalNumber(field(key), path(key))
    }

    func optionalBoolean(_ key: String) throws -> Bool? {
        try DashSdkArguments.optionalBoolean(field(key), path(key))
    }

    func object(_ key: String) throws -> DashSdkObject {
        try DashSdkArguments.object(field(key), path(key))
    }

    /// An optional object; `nil` when absent or `null`.
    func optionalObject(_ key: String) throws -> DashSdkObject? {
        guard DashSdkArguments.given(field(key)) != nil else { return nil }
        return try object(key)
    }

    /// A required 32-byte id, as hex.
    func id(_ key: String) throws -> Data {
        try DashSdkArguments.id(string(key), path(key))
    }

    /// A required txid in display order, as the wire-order bytes the Swift
    /// SDK takes (`DashSdkArguments.txid`).
    func txid(_ key: String) throws -> Data {
        try DashSdkArguments.txid(string(key), path(key))
    }

    /// An optional 32-byte id, as hex.
    func optionalId(_ key: String) throws -> Data? {
        try optionalString(key).map { try DashSdkArguments.id($0, path(key)) }
    }

    /// A required 43-byte shielded address, as hex.
    func shieldedAddress(_ key: String) throws -> Data {
        try DashSdkArguments.shieldedAddress(string(key), path(key))
    }

    /// Optional bytes of any length, as hex.
    func optionalBytes(_ key: String) throws -> Data? {
        try optionalString(key).map { try DashSdkArguments.bytes($0, path(key)) }
    }

    /// A required unsigned 64-bit integer, as a decimal string.
    func uint64(_ key: String) throws -> UInt64 {
        try DashSdkArguments.uint64(string(key), path(key))
    }
}
