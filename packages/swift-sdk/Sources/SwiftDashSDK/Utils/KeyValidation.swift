import Foundation
import DashSDKFFI

/// Helper for validating private keys against public keys
public enum KeyValidation {
    /// Validate that a private key matches a public key
    public static func validatePrivateKeyForPublicKey(
        privateKeyHex: String,
        publicKeyHex: String,
        keyType: KeyType,
        network: Network = .testnet
    ) -> Bool {
        // The key type's FFI value, the dpp `KeyType` number
        let ffiKeyType = keyType.ffiValue

        let result = privateKeyHex.withCString { privateKeyCStr in
            publicKeyHex.withCString { publicKeyCStr in
                dash_sdk_validate_private_key_for_public_key(privateKeyCStr, publicKeyCStr, ffiKeyType, network.ffiValue)
            }
        }

        // Check for errors
        if result.error != nil {
            let error = result.error!.pointee
            defer { dash_sdk_error_free(result.error) }
            let message = error.message != nil ? String(cString: error.message!) : "Unknown"
            print("Validation error: \(message)")
            return false
        }

        guard result.data != nil else {
            print("No validation result data")
            return false
        }

        // The result is a string "true" or "false"
        let resultStr = String(cString: result.data.assumingMemoryBound(to: CChar.self))

        // Free the result data
        dash_sdk_string_free(result.data.assumingMemoryBound(to: CChar.self))

        return resultStr == "true"
    }

    /// The 32 secret bytes of a private key typed as 64 hex characters or in
    /// WIF (`dash_sdk_private_key_bytes_from_text`). Rust reads the text and
    /// decides which form it is.
    ///
    /// - Throws: `SDKError.invalidParameter` carrying Rust's reason when the
    ///   text is neither form, an uncompressed WIF, or not a secp256k1 secret
    ///   key, or when it contains a NUL character. The reason never contains
    ///   the text.
    public static func privateKeyBytes(fromText text: String) throws -> Data {
        // C reads only up to the first NUL, so text with an embedded one
        // would be judged by its prefix alone.
        guard !text.utf8.contains(0) else {
            throw SDKError.invalidParameter(
                "the private key contains a NUL character, which a C string cannot carry"
            )
        }
        var secret = [UInt8](repeating: 0, count: 32)
        defer {
            secret.withUnsafeMutableBufferPointer { ptr in
                if let base = ptr.baseAddress {
                    memset_s(UnsafeMutableRawPointer(base), ptr.count, 0, ptr.count)
                }
            }
        }
        let result = text.withCString { textPtr in
            secret.withUnsafeMutableBufferPointer { out in
                dash_sdk_private_key_bytes_from_text(textPtr, out.baseAddress)
            }
        }
        if let error = result.error {
            defer { dash_sdk_error_free(error) }
            let reason = error.pointee.message.map { String(cString: $0) }
                ?? "the private key was refused"
            throw SDKError.invalidParameter(reason)
        }
        return Data(secret)
    }

    /// The key of `publicKeys` that a private key belongs to, or nil when
    /// none holds it (`dash_sdk_identity_public_key_id_for_private_key`).
    ///
    /// Rust picks the key: of the keys dpp's ownership check matches, an
    /// enabled key first, then the lowest key id. So when an identity holds
    /// one point twice (stored uncompressed and since disabled, beside its
    /// compressed, enabled replacement), the private key is matched to the
    /// enabled key. A key whose type takes no private key of this size
    /// matches nothing. This only marshals the keys in and maps the key id
    /// Rust returns back to its key in `publicKeys`.
    public static func matchPrivateKeyToPublicKeys(
        privateKeyData: Data,
        publicKeys: [IdentityPublicKey],
        network: Network = .testnet
    ) -> IdentityPublicKey? {
        let privateKeyHex = privateKeyData.toHexString()

        // Every key's data in one buffer, so each candidate's pointer into
        // it stays valid for the one call.
        var keyBytes: [UInt8] = []
        var offsets: [Int] = []
        offsets.reserveCapacity(publicKeys.count)
        for publicKey in publicKeys {
            offsets.append(keyBytes.count)
            keyBytes.append(contentsOf: publicKey.data)
        }

        var found = false
        var keyId: KeyID = 0
        let result = privateKeyHex.withCString { privateKeyCStr in
            keyBytes.withUnsafeBufferPointer { bytes in
                let candidates = zip(publicKeys, offsets).map { publicKey, offset in
                    DashSDKIdentityPublicKeyCandidate(
                        id: publicKey.id,
                        key_type: publicKey.keyType.ffiValue,
                        data: publicKey.data.isEmpty ? nil : bytes.baseAddress.map { $0 + offset },
                        data_len: UInt(publicKey.data.count),
                        disabled_at: publicKey.disabledAt ?? 0
                    )
                }
                return candidates.withUnsafeBufferPointer { candidatesPtr in
                    dash_sdk_identity_public_key_id_for_private_key(
                        privateKeyCStr,
                        candidatesPtr.baseAddress,
                        UInt(candidatesPtr.count),
                        network.ffiValue,
                        &found,
                        &keyId
                    )
                }
            }
        }

        // On success the call allocates nothing; only an error is freed.
        if let error = result.error {
            defer { dash_sdk_error_free(error) }
            let message = error.pointee.message.map { String(cString: $0) } ?? "Unknown"
            print("Key match error: \(message)")
            return nil
        }

        guard found else {
            return nil
        }
        return publicKeys.first { $0.id == keyId }
    }
}
