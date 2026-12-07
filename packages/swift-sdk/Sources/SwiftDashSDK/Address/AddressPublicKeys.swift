import DashSDKFFI
import Foundation

/// A public key a Platform address has stored: the number of its key type
/// (Rust's `KeyType`) and the encoded key.
public struct AddressStoredPublicKey: Sendable, Hashable {
    /// The number of the key type, as Rust sends it.
    public let keyTypeRawValue: UInt8
    /// The encoded public key.
    public let data: Data

    public init(keyTypeRawValue: UInt8, data: Data) {
        self.keyTypeRawValue = keyTypeRawValue
        self.data = data
    }

    /// The key type, or `nil` for a number this SDK has no case for.
    public var keyType: KeyType? { KeyType(rawValue: keyTypeRawValue) }
}

/// One address of the answer of `Addresses.getPublicKeys(addressesBytesList:)`
/// and the key it has stored, or `nil` when it has stored none (always so for
/// an address of a type that cannot store one).
public struct AddressPublicKeyEntry: Sendable, Hashable {
    /// The address in storage form (type byte then the hash).
    public let addressBytes: Data
    public let publicKey: AddressStoredPublicKey?

    public init(addressBytes: Data, publicKey: AddressStoredPublicKey?) {
        self.addressBytes = addressBytes
        self.publicKey = publicKey
    }
}

extension Addresses {
    /// Fetch the public keys some Platform addresses have stored, verified
    /// against a proof (`dash_sdk_addresses_fetch_public_keys`).
    ///
    /// - Parameter addressesBytesList: addresses in storage form, of any type
    ///   (21 or 33 bytes). Rust decodes them and refuses a malformed one.
    /// - Returns: one entry per distinct address, in Rust's order.
    /// - Throws: `SDKError` for a malformed address or a failed query, among
    ///   them a network below protocol version 16 and more addresses than a
    ///   node answers in one request.
    public func getPublicKeys(addressesBytesList: [Data]) throws -> [AddressPublicKeyEntry] {
        guard let sdk = sdk, let handle = sdk.handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        var result = AddressPublicKeysMarshalling.withAddressRows(addressesBytesList) { pointers, lengths, count in
            dash_sdk_addresses_fetch_public_keys(handle, pointers, lengths, count)
        }
        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }
        guard let data = result.data, result.data_type == DashSDKFFI.AddressPublicKeyMap else {
            dash_sdk_result_free(&result)
            throw SDKError.internalError("The address public key query returned an unexpected result")
        }
        let map = data.assumingMemoryBound(to: DashSDKAddressPublicKeyMap.self)
        defer { dash_sdk_address_public_key_map_free(map) }
        return AddressPublicKeysMarshalling.entries(of: map.pointee)
    }
}

/// Marshalling of `dash_sdk_addresses_fetch_public_keys`: the address arrays
/// in, the map out. It reads no type byte and checks no length.
enum AddressPublicKeysMarshalling {
    /// Run `body` with `addresses` as the C arrays of pointers and lengths,
    /// and their count, valid for the duration of `body` only. An empty
    /// address goes as a null pointer with a zero length, which Rust refuses.
    static func withAddressRows<R>(
        _ addresses: [Data],
        _ body: (UnsafePointer<UnsafePointer<UInt8>?>?, UnsafePointer<UInt>?, UInt) throws -> R
    ) rethrows -> R {
        try AddressTransitionMarshalling.withPinnedBytes(addresses) { views in
            let pointers = views.map(\.pointer)
            let lengths = views.map(\.length)
            return try pointers.withUnsafeBufferPointer { pointersBuffer in
                try lengths.withUnsafeBufferPointer { lengthsBuffer in
                    try body(pointersBuffer.baseAddress, lengthsBuffer.baseAddress, UInt(views.count))
                }
            }
        }
    }

    /// Copy the entries of `map` out, in its order. The map stays owned by
    /// the caller, who frees it.
    static func entries(of map: DashSDKAddressPublicKeyMap) -> [AddressPublicKeyEntry] {
        guard let entries = map.entries, map.count > 0 else { return [] }
        return (0..<Int(map.count)).map { index in
            let entry = entries[index]
            let publicKey = entry.has_public_key
                ? AddressStoredPublicKey(
                    keyTypeRawValue: entry.key_type,
                    data: bytes(entry.public_key, entry.public_key_len)
                )
                : nil
            return AddressPublicKeyEntry(
                addressBytes: bytes(entry.address, entry.address_len),
                publicKey: publicKey
            )
        }
    }

    private static func bytes(_ pointer: UnsafeMutablePointer<UInt8>?, _ length: UInt) -> Data {
        guard let pointer, length > 0 else { return Data() }
        return Data(bytes: pointer, count: Int(length))
    }
}
