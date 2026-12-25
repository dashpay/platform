import Foundation
import DashSDKFFI

/// Key derivation utilities
public class KeyDerivation {

    /// Get identity authentication path
    /// - Parameters:
    ///   - network: The network type
    ///   - identityIndex: The identity index
    ///   - keyIndex: The key index
    /// - Returns: The derivation path string
    public static func getIdentityAuthenticationPath(network: Network = .mainnet,
                                                    identityIndex: UInt32,
                                                    keyIndex: UInt32) throws -> String {
        try ownedString("platform_wallet_identity_authentication_path") { out in
            try platform_wallet_identity_authentication_path(
                network.ffiValue, identityIndex, keyIndex, &out
            ).check()
        }
    }

    /// The derivation path of the identity key of `keyType` at
    /// `(identityIndex, keyIndex)`, as the wallet derives that key type
    /// (`platform_wallet_identity_key_derivation_path`): the ECDSA identity
    /// path for `ECDSA_SECP256K1`, `ECDSA_HASH160` and `EDDSA_25519_HASH160`
    /// (the path
    /// ``getIdentityAuthenticationPath(network:identityIndex:keyIndex:)``
    /// gives), the hardened tree's path for a post-quantum, ML-KEM or
    /// composite type, and the P-384 tree's path for `ECDSA_P384`. A key's
    /// derivation breadcrumb is this path.
    ///
    /// - Parameter keyType: the key's DPP key type byte, passed through.
    /// - Throws: `PlatformWalletError.invalidParameter` for a byte that is no
    ///   key type or a type the wallet does not derive (BLS, a script hash),
    ///   and for an index at `2^31` or above.
    public static func identityKeyDerivationPath(
        network: Network,
        keyType: UInt8,
        identityIndex: UInt32,
        keyIndex: UInt32
    ) throws -> String {
        try ownedString("platform_wallet_identity_key_derivation_path") { out in
            try platform_wallet_identity_key_derivation_path(
                network.ffiValue, keyType, identityIndex, keyIndex, &out
            ).check()
        }
    }

    /// Throws when `value` contains a NUL. The C string would end there, so
    /// the FFI would answer for the prefix.
    static func requireNoNUL(_ value: String, _ name: String) throws {
        guard !value.utf8.contains(0) else {
            throw PlatformWalletError.invalidParameter("\(name) must not contain NUL")
        }
    }

    /// Runs `body` with `value` as a C string, or with a null pointer when
    /// `value` is `nil`.
    static func withOptionalCString<R>(
        _ value: String?,
        _ body: (UnsafePointer<CChar>?) throws -> R
    ) rethrows -> R {
        guard let value else { return try body(nil) }
        return try value.withCString { try body($0) }
    }

    /// Runs `call` and returns the string it wrote to its out pointer, freed
    /// with `free`.
    static func ownedString(
        _ function: String,
        free: (UnsafeMutablePointer<CChar>?) -> Void = platform_wallet_free_string,
        _ call: (inout UnsafeMutablePointer<CChar>?) throws -> Void
    ) throws -> String {
        var outPtr: UnsafeMutablePointer<CChar>? = nil
        try call(&outPtr)
        guard let ptr = outPtr else {
            throw PlatformWalletError.nullPointer("\(function) returned a NULL string pointer")
        }
        defer { free(ptr) }
        return String(cString: ptr)
    }
}
