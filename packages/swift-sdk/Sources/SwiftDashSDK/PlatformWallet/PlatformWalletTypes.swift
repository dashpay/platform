import Foundation
import DashSDKFFI

let NULL_HANDLE: Handle = 0

extension Identifier {
    /// Run `body` with a `*const u8` to this identifier's 32 bytes, the
    /// length every Rust function that takes an identifier reads.
    ///
    /// `Identifier` is `Data`, so a caller can pass any length. Any length
    /// other than 32 throws `PlatformWalletError.invalidParameter` before
    /// `body` runs, so Rust never reads past the end of a shorter value and
    /// a malformed value from a host does not end the app.
    @inline(__always)
    func withFFIBytes<R>(_ body: (UnsafePointer<UInt8>) throws -> R) throws -> R {
        guard count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identifier must be 32 bytes, got \(count)"
            )
        }
        return try withUnsafeBytes { raw in
            try body(raw.bindMemory(to: UInt8.self).baseAddress!)
        }
    }

    /// This identifier's 32 bytes as an array, for a Rust call that takes
    /// them through `withUnsafeBufferPointer`. Throws as `withFFIBytes` does.
    func toFFIByteArray() throws -> [UInt8] {
        try withFFIBytes { Array(UnsafeBufferPointer(start: $0, count: 32)) }
    }
}

/// Identity lifecycle status as carried on the Rust-side
/// `ManagedIdentity.status`. Mirrors `IdentityStatusFFI` /
/// `platform_wallet::wallet::identity::state::managed_identity::IdentityStatus`.
public enum IdentityStatus: UInt8, Sendable {
    case unknown = 0
    case pendingCreation = 1
    case active = 2
    case failedCreation = 3
    case notFound = 4

    /// Short human-readable label for the explorer UI.
    public var displayName: String {
        switch self {
        case .unknown: return "Unknown"
        case .pendingCreation: return "Pending Creation"
        case .active: return "Active"
        case .failedCreation: return "Failed Creation"
        case .notFound: return "Not Found"
        }
    }
}

// MARK: - Identifier FFI Conversion Helpers

/// Read 32 bytes from `ptr` into an `Identifier` (a `Data` of length 32).
///
/// Replaces the old `identifierFromFFI(_: IdentifierBytes)` helper.
/// `ptr` must point at exactly 32 readable bytes.
@inline(__always)
func identifierFromFFI(_ ptr: UnsafePointer<UInt8>) -> Identifier {
    Data(bytes: ptr, count: 32)
}

/// Read a row from an `IdentifierArray` returned by Rust.
///
/// `array.items` points at a contiguous `[[u8; 32]; count]` buffer;
/// take a `Data` snapshot of the i-th 32-byte row. Swift imports
/// `uint8_t (*)[32]` as a pointer to a 32-tuple, so we rebind to a
/// flat `UInt8` pointer before indexing.
@inline(__always)
func identifierFromFFIArray(_ array: IdentifierArray, at index: Int) -> Identifier {
    precondition(index >= 0 && index < Int(array.count), "index out of range")
    let raw = UnsafeRawPointer(array.items!)
    let base = raw.assumingMemoryBound(to: UInt8.self)
    let row = base.advanced(by: index * 32)
    return Data(bytes: row, count: 32)
}

/// Read the `IdentifierArray` `fetch` fills, then free it with
/// `platform_wallet_identifier_array_free`. Shared by every FFI call that
/// returns that shape, so each caller supplies only the call itself.
func readIdentifierArray(
    _ fetch: (inout IdentifierArray) -> PlatformWalletFFIResult
) throws -> [Identifier] {
    var array = IdentifierArray()
    try fetch(&array).check()
    defer { platform_wallet_identifier_array_free(&array) }
    guard array.items != nil, array.count > 0 else {
        return []
    }
    var ids: [Identifier] = []
    ids.reserveCapacity(Int(array.count))
    for i in 0..<Int(array.count) {
        ids.append(identifierFromFFIArray(array, at: i))
    }
    return ids
}

/// Generate a random identifier via the FFI.
public func generateRandomIdentifier() throws -> Identifier {
    var buf = [UInt8](repeating: 0, count: 32)
    try buf.withUnsafeMutableBufferPointer { bp in
        try platform_wallet_generate_random_identifier(bp.baseAddress!).check()
    }
    return Data(buf)
}

extension Data {
    /// The bytes `hexString` spells, two hex digits (`0-9`, `a-f`, `A-F`) per
    /// byte; an empty string is no bytes. `nil` for an odd number of
    /// characters or any character that is not a hex digit, a sign or
    /// whitespace included: such text is not bytes, and reading part of it
    /// would yield different bytes than the ones written. Trim user input
    /// first.
    public init?(hexString: String) {
        let digits = Array(hexString.utf8)
        guard digits.count % 2 == 0 else { return nil }
        var data = Data(capacity: digits.count / 2)
        var index = 0
        while index < digits.count {
            guard let high = Self.hexDigitValue(digits[index]),
                  let low = Self.hexDigitValue(digits[index + 1]) else {
                return nil
            }
            data.append(high << 4 | low)
            index += 2
        }
        self = data
    }

    /// The value of the ASCII hex digit `byte`, or `nil` for any other byte.
    private static func hexDigitValue(_ byte: UInt8) -> UInt8? {
        switch byte {
        case UInt8(ascii: "0")...UInt8(ascii: "9"): return byte - UInt8(ascii: "0")
        case UInt8(ascii: "a")...UInt8(ascii: "f"): return byte - UInt8(ascii: "a") + 10
        case UInt8(ascii: "A")...UInt8(ascii: "F"): return byte - UInt8(ascii: "A") + 10
        default: return nil
        }
    }
}
