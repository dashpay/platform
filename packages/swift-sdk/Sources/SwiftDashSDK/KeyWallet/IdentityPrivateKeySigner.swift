import DashSDKFFI
import Foundation

// MARK: - Signing for an identity key with its stored private key

/// One-shot signing for an identity key with the private key stored for it,
/// in the scheme of the key's type.
///
/// A thin wrapper over `dash_sdk_sign_with_identity_private_key` and its
/// preflight `dash_sdk_identity_private_key_signs_key_type`. Rust decides
/// which key types sign this way, checks that the private key is the key's,
/// and signs: a 65 byte ECDSA signature for `ECDSA_SECP256K1` and
/// `ECDSA_HASH160`, 3,309 bytes for `ML_DSA_65`, 5,261 bytes for
/// `ML_DSA_65_HASH256`, 7,856 bytes for `SLH_DSA_SHA2_128S` and 2,420 bytes
/// for `ML_DSA_44`. This type only
/// marshals the bytes in and the signature or Rust's error out.
enum IdentityPrivateKeySigner {
    /// Whether ``sign(data:keyType:publicKey:privateKeyBuffer:network:)``
    /// signs for an identity key of the DPP `keyType` byte, answered by Rust
    /// without any private key, so it can be asked before a secret is read.
    /// A byte that names no key type, the platform-address tag `0xFF` among
    /// them, is `false`.
    static func signsKeyType(_ keyType: UInt8) -> Bool {
        dash_sdk_identity_private_key_signs_key_type(keyType)
    }

    /// Signs `data` for the identity key of type `keyType` whose data is
    /// `publicKey`, with `privateKeyBuffer`, the private key stored for it.
    ///
    /// - Parameters:
    ///   - data: The bytes to sign. Rust hashes them as the key's scheme
    ///     requires; pass the full message, never a digest.
    ///   - keyType: The DPP `KeyType` byte of the key.
    ///   - publicKey: The key's data as the identity holds it: exactly the
    ///     bytes the signer callback received (20 bytes for an
    ///     `ECDSA_HASH160` key such as a masternode voting address).
    ///   - privateKeyBuffer: The private key, borrowed from the caller. A
    ///     local copy, the only one Rust reads (it does not copy the key), is
    ///     zeroed before returning.
    ///   - network: Passed to Rust's private key check; it does not change a
    ///     signature.
    /// - Returns: The signature.
    /// - Throws: `SDKError` carrying Rust's error code:
    ///   `SDKError.notFound` when the private key is not the key's or not of
    ///   the size its type takes; `SDKError.cryptoError` when signing failed;
    ///   `SDKError.invalidParameter` for a key type ``signsKeyType(_:)``
    ///   refuses or an empty buffer.
    static func sign(
        data: Data,
        keyType: UInt8,
        publicKey: Data,
        privateKeyBuffer: UnsafeBufferPointer<UInt8>,
        network: Network
    ) throws -> Data {
        // Defensive copy into a buffer this function owns and zeroes on exit,
        // as `RawKeySigner.sign` does.
        var keyCopy = Array(privateKeyBuffer)
        defer {
            keyCopy.withUnsafeMutableBufferPointer { buffer in
                if let base = buffer.baseAddress {
                    memset_s(UnsafeMutableRawPointer(base), buffer.count, 0, buffer.count)
                }
            }
        }

        let result = keyCopy.withUnsafeBufferPointer { keyBuffer -> DashSDKResult in
            publicKey.withUnsafeBytes { publicKeyRaw -> DashSDKResult in
                data.withUnsafeBytes { dataRaw -> DashSDKResult in
                    let publicKeyBytes = publicKeyRaw.bindMemory(to: UInt8.self)
                    let dataBytes = dataRaw.bindMemory(to: UInt8.self)
                    return dash_sdk_sign_with_identity_private_key(
                        keyType,
                        publicKeyBytes.baseAddress,
                        UInt(publicKeyBytes.count),
                        keyBuffer.baseAddress,
                        UInt(keyBuffer.count),
                        dataBytes.baseAddress,
                        UInt(dataBytes.count),
                        network.ffiValue
                    )
                }
            }
        }

        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }
        guard let payload = result.data else {
            throw SDKError.internalError("dash_sdk_sign_with_identity_private_key returned no signature")
        }
        let signature = payload.assumingMemoryBound(to: DashSDKSignature.self)
        defer { dash_sdk_signature_free(signature) }
        guard let bytes = signature.pointee.signature else {
            throw SDKError.internalError("dash_sdk_sign_with_identity_private_key returned an empty signature")
        }
        return Data(bytes: bytes, count: Int(signature.pointee.signature_len))
    }

    /// ``sign(data:keyType:publicKey:privateKeyBuffer:network:)`` with the
    /// private key in a `Data`. A local copy is zeroed before returning; the
    /// caller resets `privateKey` itself.
    static func sign(
        data: Data,
        keyType: UInt8,
        publicKey: Data,
        privateKey: Data,
        network: Network
    ) throws -> Data {
        try privateKey.withUnsafeBytes { rawBuffer in
            try sign(
                data: data,
                keyType: keyType,
                publicKey: publicKey,
                privateKeyBuffer: rawBuffer.bindMemory(to: UInt8.self),
                network: network
            )
        }
    }
}
