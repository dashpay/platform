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
/// `ECDSA_HASH160`, 96 bytes for `ECDSA_P384` (from its 48 byte scalar),
/// 2,420 bytes for `ML_DSA_44`, 3,309 bytes for `ML_DSA_65`,
/// 3,405 bytes for `ML_DSA_65_ECDSA_P384` (from its 80 byte private key, the
/// ML-DSA-65 seed then the P-384 scalar), 5,261 bytes for `ML_DSA_65_HASH256`,
/// 5,406 bytes for `ML_DSA_65_ECDSA_P384_HASH256` (from the same 80 bytes)
/// and 7,856 bytes for `SLH_DSA_SHA2_128S`. This type only marshals the bytes
/// in and the signature or Rust's error out.
enum IdentityPrivateKeySigner {
    /// Whether ``sign(data:keyType:publicKey:privateKeyBuffer:network:)``
    /// signs for an identity key of the DPP `keyType` byte, answered by Rust
    /// without any private key, so it can be asked before a secret is read.
    /// A byte that names no key type, the platform-address tag `0xFF` among
    /// them, is `false`.
    static func signsKeyType(_ keyType: UInt8) -> Bool {
        dash_sdk_identity_private_key_signs_key_type(keyType)
    }

    /// Rust's answer to whether a private key is an identity key's
    /// (``match(keyType:publicKey:privateKey:network:)``).
    enum Match: Equatable, Sendable {
        /// The private key is the key's.
        case matches
        /// The private key is not the key's: another key's, or not of the
        /// size the key type takes.
        case doesNotMatch
        /// Whether it is the key's could not be decided (a script hash key, a
        /// byte that is no key type, an empty buffer). Never a mismatch.
        case cannotCheck
    }

    /// Whether `privateKey` is the private key of the identity key of the DPP
    /// `keyType` byte whose data is `publicKey`, answered by Rust without
    /// signing anything (`dash_sdk_identity_private_key_match`, the wallet's
    /// one rule), for every key type a private key can belong to: the types
    /// ``sign(data:keyType:publicKey:privateKey:network:)`` signs for (an
    /// ECDSA P-384 key's 48 byte scalar and an ML-DSA-65 ECDSA P-384 key's
    /// 80 byte private key among them) are checked as it checks them, and
    /// EdDSA, BLS, ML-KEM and ML-KEM-768 ECDH P-384 keys by computing the
    /// key from the private key (of 32, 64 or 112 bytes, as the type
    /// takes). Rust reads
    /// `privateKey` in place and keeps no copy; the caller resets it.
    static func match(
        keyType: UInt8,
        publicKey: Data,
        privateKey: Data,
        network: Network
    ) -> Match {
        // An empty buffer has no address to hand over; Rust answers a null
        // pointer the same way.
        guard !publicKey.isEmpty, !privateKey.isEmpty else { return .cannotCheck }
        let answer = publicKey.withUnsafeBytes { publicKeyRaw -> IdentityPrivateKeyMatchFFI in
            privateKey.withUnsafeBytes { privateKeyRaw -> IdentityPrivateKeyMatchFFI in
                let publicKeyBytes = publicKeyRaw.bindMemory(to: UInt8.self)
                let privateKeyBytes = privateKeyRaw.bindMemory(to: UInt8.self)
                return dash_sdk_identity_private_key_match(
                    keyType,
                    publicKeyBytes.baseAddress,
                    UInt(publicKeyBytes.count),
                    privateKeyBytes.baseAddress,
                    UInt(privateKeyBytes.count),
                    network.ffiValue
                )
            }
        }
        switch answer {
        case IDENTITY_PRIVATE_KEY_MATCH_FFI_MATCHES:
            return .matches
        case IDENTITY_PRIVATE_KEY_MATCH_FFI_DOES_NOT_MATCH:
            return .doesNotMatch
        default:
            return .cannotCheck
        }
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
