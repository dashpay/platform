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
        // Convert key type to FFI representation
        let ffiKeyType: UInt8
        switch keyType {
        case .ecdsaSecp256k1:
            ffiKeyType = 0
        case .bls12_381:
            ffiKeyType = 1
        case .ecdsaHash160:
            ffiKeyType = 2
        case .bip13ScriptHash:
            ffiKeyType = 3
        case .eddsa25519Hash160:
            ffiKeyType = 4
        case .mlDsa65:
            ffiKeyType = 5
        case .mlKem768:
            ffiKeyType = 6
        case .mlKem1024:
            ffiKeyType = 7
        case .slhDsaSha2128s:
            ffiKeyType = 8
        case .mlDsa65Hash256:
            ffiKeyType = 9
        case .ecdsaP384:
            ffiKeyType = 10
        case .mlDsa65EcdsaP384:
            ffiKeyType = 11
        case .mlDsa44:
            ffiKeyType = 12
        }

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

    /// Match a private key to its corresponding public key in a list of public keys
    /// Returns the matching public key or nil if no match found
    public static func matchPrivateKeyToPublicKeys(
        privateKeyData: Data,
        publicKeys: [IdentityPublicKey],
        network: Network = .testnet
    ) -> IdentityPublicKey? {
        let privateKeyHex = privateKeyData.toHexString()

        for publicKey in publicKeys {
            let publicKeyHex = publicKey.data.toHexString()

            if validatePrivateKeyForPublicKey(
                privateKeyHex: privateKeyHex,
                publicKeyHex: publicKeyHex,
                keyType: publicKey.keyType,
                network: network
            ) {
                return publicKey
            }
        }

        return nil
    }
}
