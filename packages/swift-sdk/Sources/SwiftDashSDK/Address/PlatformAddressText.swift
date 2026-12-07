import DashSDKFFI
import Foundation

/// The text form of a Platform address, read by Rust.
public enum PlatformAddressText {
    /// The storage bytes of the Platform address `address` spells in bech32m
    /// (DIP-18), of any type: the storage type byte then the hash, 21 bytes
    /// for P2PKH or P2SH and 33 for P2PQKH or P2PQSH, as the address queries
    /// take them. Bridges `dash_sdk_decode_platform_address`, which parses
    /// with rs-dpp's `PlatformAddress::from_bech32m_string`: the HRP, the
    /// checksum, the type byte and the hash length are Rust's to judge.
    ///
    /// Either HRP (`dash1…`, `tdash1…`) is accepted whatever the SDK's
    /// network. The string is passed as it is; trim it first if it may carry
    /// whitespace. No network call is made.
    ///
    /// - Throws: `SDKError.invalidParameter` for a string holding a NUL
    ///   character, and `SDKError` with Rust's reason for a string that is
    ///   not a Platform address.
    public static func storageBytes(fromBech32m address: String) throws -> Data {
        // A C string ends at its first NUL, so Rust would read only the text
        // before it and the rest would go unseen.
        guard !address.utf8.contains(0) else {
            throw SDKError.invalidParameter("The address contains a NUL character")
        }
        var result = address.withCString { dash_sdk_decode_platform_address($0) }
        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }
        defer { dash_sdk_result_free(&result) }
        guard let data = result.data, result.data_type == DashSDKFFI.BinaryData else {
            throw SDKError.internalError("Decoding the platform address returned an unexpected result")
        }
        let binary = data.assumingMemoryBound(to: DashSDKBinaryData.self).pointee
        guard let bytes = binary.data, binary.len > 0 else { return Data() }
        return Data(bytes: bytes, count: Int(binary.len))
    }
}
