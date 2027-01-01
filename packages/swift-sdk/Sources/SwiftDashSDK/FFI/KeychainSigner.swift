import DashSDKFFI
import Foundation
import SwiftData

// MARK: - KeychainSigner

/// Production `Signer` implementation backed by `PersistentPublicKey` rows
/// in SwiftData and the `KeychainManager` private-key store.
///
/// # How a signing request flows
///
/// 1. Rust calls the C-ABI `sign_async` trampoline with the **raw**
///    public-key bytes, the [`KeyType`] discriminant byte, and the data
///    to sign (see `SignAsyncCallback` in `rs-sdk-ffi/src/signer.rs`).
/// 2. The trampoline locates the matching `PersistentPublicKey` row by
///    `publicKeyData == receivedPubkeyBytes` on a private background
///    `ModelContext`.
/// 3. It reads the row's `privateKeyKeychainIdentifier` and fetches the
///    private key stored for the key from the iOS Keychain via
///    `KeychainManager.retrieveKeyData(identifier:)`: a 32-byte secp256k1
///    scalar for an ECDSA secp256k1 key, the 48-byte scalar for an ECDSA
///    P-384 key, the 32-byte seed for a post-quantum signature key, the
///    80-byte ML-DSA-65 seed and P-384 scalar for an ML-DSA-65 ECDSA P-384
///    key. Swift assumes no size; Rust checks it.
/// 4. It hands those bytes, the key type byte and the received public-key
///    bytes to `dash_sdk_sign_with_identity_private_key`, which checks the
///    private key belongs to the key and signs in the key's own scheme
///    (ECDSA secp256k1, ECDSA P-384, ML-DSA-44, ML-DSA-65,
///    SLH-DSA-SHA2-128s or the ML-DSA-65 ECDSA P-384 composite), then
///    zeroes the local key buffer.
/// 5. The signature is shipped back to Rust through the
///    `SignCompletionCallback`.
///
/// Rust also decides which key types a stored private key signs
/// (`dash_sdk_identity_private_key_signs_key_type`): the two ECDSA
/// secp256k1 types, ECDSA P-384 and the post-quantum signature types,
/// ML-DSA-65 ECDSA P-384 among them. A key of any other type (BLS, EdDSA,
/// BIP13 script hash, ML-KEM, ML-KEM-768 ECDH P-384) is refused before its
/// private key is read.
///
/// # Why Swift holds the key for one sign call
///
/// The `swift-sdk/CLAUDE.md` rule forbids *pipelines*
/// (mnemonic → seed → path → derive → sign) on the Swift side, **not**
/// "Swift briefly holds a key for a single sign call." Every signing path
/// — Rust-side, hardware-backed, anywhere — has to materialise the key
/// in process memory at some point. We keep the window narrow:
/// retrieve → sign → zero, with the signing itself, in whichever scheme
/// the key's type uses, done by one Rust call.
///
/// # Threading
///
/// `SignAsyncCallback` may fire from any Tokio worker thread. The
/// trampolines run synchronously to completion (the async-callback
/// model is for slow biometric prompts; one Rust sign call is fast enough
/// to invoke the completion before returning). The private background
/// `ModelContext` is created in `init` and pinned to this instance —
/// SwiftData `ModelContext` is not `Sendable` but we serialise access
/// to it through a single internal queue.
///
/// # Lifetime contract
///
/// `init` allocates a `*mut SignerHandle` via
/// `dash_sdk_signer_create_with_ctx` and registers `self` as the
/// opaque ctx via `Unmanaged.passUnretained(self).toOpaque()` —
/// a non-owning pointer. ARC alone controls when this object
/// deallocates; the destroy trampoline is a no-op (no extra
/// retain to balance) and `deinit` calls
/// `dash_sdk_signer_destroy` to free the Rust handle/vtable.
///
/// **Caller responsibility:** the `KeychainSigner` instance
/// MUST stay alive for the duration of any in-flight FFI call
/// that captured the handle. Async wallet APIs that take
/// `signer: KeychainSigner` perform the FFI work inside
/// `Task.detached`; the function parameter holds a strong
/// reference for the whole `await`, but each `Task.detached`
/// closure must additionally do `_ = signer` so the strong
/// reference is captured into the task and survives every
/// possible Swift compiler optimization of "unused after this
/// point". See the `_ = signer` keepalive lines in
/// `ManagedPlatformWallet.swift` call sites for examples.
///
/// Earlier revisions of this file used `passRetained`, which
/// created a circular ownership: Rust held a +1 retain on `self`,
/// the destroy trampoline only released it when the destroy FFI
/// fired, and the destroy FFI was only invoked from `deinit` —
/// which ARC could never enter while the +1 retain was alive.
/// Result: every `KeychainSigner` instance leaked forever. The
/// current `passUnretained` shape removes the leak at the cost
/// of the explicit keepalive contract above.
public final class KeychainSigner: Signer, @unchecked Sendable {
    final class AdditionalSigningKeyEntry: @unchecked Sendable {
        let publicKey: Data
        let isStoredVotingKey: Bool
        private var privateKeyBytes: [UInt8]

        init(publicKey: Data, privateKey: Data, isStoredVotingKey: Bool = false) {
            self.publicKey = publicKey
            self.isStoredVotingKey = isStoredVotingKey
            self.privateKeyBytes = Array(privateKey)
        }

        deinit {
            zeroPrivateKey()
        }

        /// Signs `data` with this entry's key for the request the trampoline
        /// received: `keyType` and `publicKey` are its key type byte and
        /// public-key bytes (the registry is keyed by those bytes, so
        /// `publicKey` equals ``publicKey``).
        func sign(
            data: Data,
            keyType: UInt8,
            publicKey: Data,
            network: Network
        ) -> Result<Data, KeychainSigner.Error> {
            privateKeyBytes.withUnsafeBufferPointer { buffer in
                // The platform-address tag is no identity key type, so Rust's
                // identity-key signer refuses it. A scoped key registered
                // under a platform-address hash keeps today's ECDSA signature.
                if keyType == KeychainSigner.platformAddressHashKeyType {
                    return KeychainSigner.rawKeySignResult {
                        try RawKeySigner.sign(data: data, privateKeyBuffer: buffer, network: network)
                    }
                }
                return KeychainSigner.identityKeySignResult(keyType: keyType) {
                    try IdentityPrivateKeySigner.sign(
                        data: data,
                        keyType: keyType,
                        publicKey: publicKey,
                        privateKeyBuffer: buffer,
                        network: network
                    )
                }
            }
        }

        func zeroPrivateKey() {
            privateKeyBytes.withUnsafeMutableBufferPointer { ptr in
                if let base = ptr.baseAddress {
                    memset_s(UnsafeMutableRawPointer(base), ptr.count, 0, ptr.count)
                }
            }
        }

        var isZeroedForTesting: Bool {
            privateKeyBytes.allSatisfy { $0 == 0 }
        }
    }

    // MARK: Public surface

    /// FFI signer handle. Pass to any `*_with_signer` entry point;
    /// the underlying pointer is the C-imported
    /// `OpaquePointer` from `platform-wallet-ffi.h`
    /// (and equivalently `rs-sdk-ffi.h`). Owned by this object —
    /// freed in `deinit` via `dash_sdk_signer_destroy`. Caller must
    /// keep the `KeychainSigner` alive for the duration of any FFI
    /// call that captured this pointer (see the keepalive contract
    /// above).
    public var handle: OpaquePointer {
        handlePtr
    }

    // MARK: Errors

    public enum Error: Swift.Error, LocalizedError {
        case publicKeyNotFound
        case privateKeyMissingFromKeychain(account: String)
        case ffiSignerCreationFailed(message: String)
        case ffiSignFailed(message: String)
        case modelContainerUnavailable
        /// `key_type == 0xFF` (platform-address) branch: no
        /// `PersistentPlatformAddress` row matched the supplied
        /// 20-byte address hash. Either the wallet hasn't synced
        /// the address pool yet or the row was deleted.
        case platformAddressNotFound(addressHashHex: String)
        /// `key_type == 0xFF` branch: the matched
        /// `PersistentPlatformAddress` row has no derivation path.
        /// Indicates a corrupt persister write — every row should
        /// carry a non-empty DIP-17 path.
        case derivationPathMissing(addressHashHex: String)
        /// `key_type == 0xFF` branch: the wallet-mnemonic Keychain
        /// item is missing for the wallet that owns this address.
        case mnemonicMissing(walletIdHex: String)
        /// `key_type == 0xFF` branch: the resolved
        /// `PersistentPlatformAddress.walletId` was not the
        /// expected 32-byte length. Indicates a corrupt persister
        /// write — every row should carry a wallet id matching
        /// the wallet's `walletId` field exactly.
        case walletIdInvalidLength(actual: Int, expected: Int)
        /// `dash_sdk_sign_with_mnemonic_and_path` returned a
        /// non-zero error tag. The tag is the byte written to
        /// `out_error` (see `SIGN_WITH_MNEMONIC_ERR_*` constants in
        /// `signer_simple.rs`).
        case signWithMnemonicFailed(tag: UInt8)
        /// ``KeychainSigner/withStoredMasternodeVotingKey(identityId:isolation:perform:)``:
        /// the Keychain holds no voting key for this masternode or
        /// evonode identity. Load the identity again with its voting key.
        case votingKeyNotStored(identityIdHex: String)
        /// ``KeychainSigner/withStoredMasternodeVotingKey(identityId:isolation:perform:)``:
        /// the Keychain refused the read with `status` (for example
        /// `errSecInteractionNotAllowed` while the device is locked), so
        /// whether a voting key is stored is unknown.
        case votingKeyUnreadable(status: Int32)
        /// ``KeychainSigner/withStoredMasternodeVotingKey(identityId:isolation:perform:)``:
        /// the stored voting key is unusable or has not been cleared to vote.
        case invalidVotingKey(message: String)
        /// The key's type is one Rust does not sign with a stored private key
        /// (`dash_sdk_identity_private_key_signs_key_type`): a BLS key, an
        /// EdDSA or BIP13 script hash key (Platform checks no signature by
        /// either), or an ML-KEM or ML-KEM-768 ECDH P-384 key, an
        /// encryption key that signs nothing. Refused before any private
        /// key is read.
        case unsupportedKeyType(keyType: UInt8)
        /// Rust refused to sign with the private key stored for this key
        /// (`dash_sdk_sign_with_identity_private_key` returned `NotFound`):
        /// it is not the key's private key, or not of the size its type
        /// takes. Completes with `SigningKeyUnavailable`, so key selection
        /// treats the key as one this signer cannot use rather than signing
        /// something Platform would refuse. A failed signature with the
        /// key's own private key is `ffiSignFailed` instead.
        case storedPrivateKeyUnusable(keyType: UInt8, message: String)
        /// The key the wallet derives at the key's derivation breadcrumb is not
        /// this key (`dash_sdk_sign_with_identity_key_at_path_with_resolver`
        /// returned `NotFound`): the stored path is not the identity path of
        /// the key's type, or the key derived there is another key. Nothing
        /// was signed; the signer falls back to the key's stored private key.
        case derivedKeyNotTheKey(keyType: UInt8, message: String)
        /// The signer was asked to sign for a key of `requestedKeyType`, but
        /// the row stored for the key's data, whose derivation breadcrumb the
        /// wallet would derive at, holds a key of `storedKeyType`. The wallet
        /// signs at a breadcrumb only for the key type it was asked for, so
        /// nothing was signed; the signer falls back to the key's stored
        /// private key, which Rust checks against the requested key type and
        /// data. Completes with `SigningKeyUnavailable`.
        case breadcrumbKeyTypeDiffers(requestedKeyType: UInt8, storedKeyType: UInt8)
        /// The key's derivation breadcrumb did not sign (`derivationFailure`:
        /// the resolver's error, or the breadcrumb's refusal), and the
        /// stored-key lookup found no private key for it either. Completes with
        /// `SigningKeyUnavailable`, as the lookup's `publicKeyNotFound` does.
        /// Its description names the failure by case only
        /// (`diagnosticName`): the associated values can carry a wallet id or
        /// Rust's message, which stay out of the completion message.
        indirect case noPrivateKeyAfterDerivationFailed(derivationFailure: Error)

        public var errorDescription: String? {
            switch self {
            case .publicKeyNotFound:
                return "No private key was found for the supplied public-key bytes."
            case .privateKeyMissingFromKeychain(let account):
                return "Keychain has no entry for account '\(account)'."
            case .ffiSignerCreationFailed(let message):
                return "Failed to construct FFI signer: \(message)"
            case .ffiSignFailed(let message):
                return "FFI sign call failed: \(message)"
            case .modelContainerUnavailable:
                return "ModelContainer is no longer available."
            case .platformAddressNotFound(let hashHex):
                return "No PersistentPlatformAddress row matches address hash \(hashHex)."
            case .derivationPathMissing(let hashHex):
                return "PersistentPlatformAddress row for \(hashHex) has no derivation path."
            case .mnemonicMissing(let walletIdHex):
                return "No Keychain mnemonic stored for wallet \(walletIdHex)."
            case .walletIdInvalidLength(let actual, let expected):
                return "PersistentPlatformAddress.walletId is \(actual) bytes; expected \(expected)."
            case .signWithMnemonicFailed(let tag):
                return "dash_sdk_sign_with_mnemonic_and_path failed with error tag \(tag)."
            case .votingKeyNotStored(let identityIdHex):
                return "No voting key is stored for masternode identity \(identityIdHex). "
                    + "Load the masternode or evonode identity again with its voting private key."
            case .votingKeyUnreadable(let status):
                return "The Keychain could not be read (status \(status)), for example because the device is locked. "
                    + "Unlock the device and try again."
            case .invalidVotingKey(let message):
                return "The stored voting key is not usable: \(message)"
            case .unsupportedKeyType(let keyType):
                let name = KeyType(rawValue: keyType)?.name ?? "type \(keyType)"
                return "This wallet cannot sign with a \(name) key."
            case .storedPrivateKeyUnusable(let keyType, let message):
                let name = KeyType(rawValue: keyType)?.name ?? "type \(keyType)"
                return "The private key stored for this \(name) key cannot sign for it: \(message)"
            case .derivedKeyNotTheKey(let keyType, let message):
                let name = KeyType(rawValue: keyType)?.name ?? "type \(keyType)"
                return "The wallet derives no private key of this \(name) key at its stored path: \(message)"
            case .breadcrumbKeyTypeDiffers(let requestedKeyType, let storedKeyType):
                let requested = KeyType(rawValue: requestedKeyType)?.name ?? "type \(requestedKeyType)"
                let stored = KeyType(rawValue: storedKeyType)?.name ?? "type \(storedKeyType)"
                return "The signer was asked to sign for a key of type \(requested), but the key stored "
                    + "with these bytes is of type \(stored), so the wallet does not sign for it at its stored path."
            case .noPrivateKeyAfterDerivationFailed(let derivationFailure):
                return "No signature for this key: its derivation breadcrumb did not sign "
                    + "(\(derivationFailure.diagnosticName)), and no private key was found for it."
            }
        }
    }

    // MARK: Storage

    let modelContainer: ModelContainer
    let keychain: KeychainManager
    /// The network this signer signs identity-key breadcrumbs for, passed to
    /// the Rust sign calls (the stored-key check and the mnemonic resolver's
    /// derivation).
    let network: Network
    /// Background `ModelContext` pinned to this signer. Created lazily
    /// per-trampoline-call (see `lookupPrivateKey`) — SwiftData
    /// `ModelContext` instances are cheap and let us stay off the
    /// `@MainActor` even though the parent `ModelContainer` was
    /// constructed there.
    let queue: DispatchQueue

    /// Resolver handle the platform-address signing path uses to
    /// fetch the wallet's mnemonic out of Keychain. The mnemonic
    /// flows IN to a Rust-owned `Zeroizing` buffer through the
    /// resolver's `resolve` callback; it never lives in a Swift
    /// `String` outside the trampoline's stack frame. Per
    /// swift-sdk/CLAUDE.md "no mnemonic round-tripping".
    private let mnemonicResolver: MnemonicResolver

    /// The same `WalletStorage` handed to `mnemonicResolver`. The
    /// `canSign` preflights consult it for `hasMnemonic` so preflight
    /// and sign always answer from the same store — constructing a
    /// fresh `WalletStorage()` there would desync the two when an
    /// alternative storage is injected.
    let mnemonicStorage: WalletStorage

    /// Raw pointer to the FFI signer handle. Boxed by Rust and freed
    /// in `deinit`.
    private var handlePtr: OpaquePointer!
    private var additionalSigningKeys: [Data: [AdditionalSigningKeyEntry]] = [:]

    // MARK: Init

    /// - Parameters:
    ///   - modelContainer: the SwiftData container holding
    ///     `PersistentPublicKey` rows. We store a strong reference and
    ///     spawn ad-hoc background `ModelContext`s against it from
    ///     trampoline callbacks.
    ///   - network: the network of the wallets whose keys this signer
    ///     signs with. An identity key's derivation breadcrumb signs only
    ///     when its path is that network's identity path. Mainnet has its
    ///     own identity path and testnet, devnet and regtest share one, so a
    ///     mainnet signer cannot sign a key of the others (or the reverse)
    ///     when it has no stored private key for it. A Platform address signs
    ///     only with the wallet that holds it on this network.
    ///   - keychain: defaults to `KeychainManager.shared`.
    ///   - storage: mnemonic source for the resolver-based signing
    ///     paths. Defaults to a fresh `WalletStorage()` — overridable
    ///     for tests.
    public init(
        modelContainer: ModelContainer,
        network: Network,
        keychain: KeychainManager = .shared,
        storage: WalletStorage = WalletStorage()
    ) {
        self.modelContainer = modelContainer
        self.network = network
        self.keychain = keychain
        self.queue = DispatchQueue(label: "org.dashfoundation.swiftdashsdk.KeychainSigner")
        // One resolver per signer instance. Cheap to keep around —
        // it's just an opaque handle + a Swift-side `WalletStorage`
        // reference. Used by the platform-address signing branch.
        self.mnemonicStorage = storage
        self.mnemonicResolver = MnemonicResolver(storage: storage)

        // Hand Rust an opaque NON-owning pointer to self. The
        // Swift owner is responsible for keeping `self` alive
        // for the duration of any in-flight FFI call that
        // captured the handle (the natural pattern: `let signer
        // = KeychainSigner(...)` followed by an `await
        // ...registerIdentity(...signer:)` keeps the local
        // `signer` alive until the await completes). See the
        // type-level "Lifetime" note for why `passRetained`
        // would leak.
        let ctx = Unmanaged.passUnretained(self).toOpaque()

        let handlePtr = dash_sdk_signer_create_with_ctx(
            ctx,
            keychainSignerSignAsyncTrampoline,
            keychainSignerCanSignTrampoline,
            keychainSignerDestroyTrampoline
        )
        precondition(
            handlePtr != nil,
            "dash_sdk_signer_create_with_ctx returned NULL"
        )
        self.handlePtr = handlePtr
    }

    deinit {
        clearAdditionalSigningKeys()
        // `dash_sdk_signer_destroy` drops the Rust handle box +
        // vtable allocation. The destroy trampoline is a no-op
        // (init used `passUnretained`, so there's nothing to
        // release). Caller must ensure no in-flight FFI calls
        // still reference `handlePtr` at the moment ARC fires
        // this `deinit`.
        if let handlePtr {
            dash_sdk_signer_destroy(handlePtr)
        }
    }

    /// Makes each of `keys` signable for the duration of `body`, for requests
    /// whose public-key bytes are exactly its `publicKey` (the key's data as
    /// the identity holds it, e.g. a 20-byte HASH160). A request is signed
    /// through `dash_sdk_sign_with_identity_private_key` in the scheme of the
    /// key type Rust asks with; Rust refuses a private key that is not that
    /// key's, which completes as `SigningKeyUnavailable`. A request with the
    /// platform-address tag (`0xFF`) is signed ECDSA, unchecked, as before.
    ///
    /// `isolation` keeps `body` running in the caller's actor context, so a
    /// caller isolated to an actor (e.g. `@MainActor`) does not have to send a
    /// non-`Sendable` closure across an isolation boundary to use the scope.
    /// `T` is `Sendable` because the result still leaves `body`'s context: the
    /// SwiftExampleApp target compiles these sources without region-based
    /// isolation, where returning a non-`Sendable` value is rejected outright.
    public func withAdditionalSigningKeys<T: Sendable>(
        _ keys: [(publicKey: Data, privateKey: Data)],
        isolation: isolated (any Actor)? = #isolation,
        perform body: () async throws -> T
    ) async rethrows -> T {
        try await withAdditionalSigningKeys(
            makeAdditionalSigningKeyEntries(keys),
            isolation: isolation,
            perform: body
        )
    }

    func withAdditionalSigningKeys<T: Sendable>(
        _ entries: [AdditionalSigningKeyEntry],
        isolation: isolated (any Actor)? = #isolation,
        perform body: () async throws -> T
    ) async rethrows -> T {
        pushAdditionalSigningKeys(entries)
        defer { popAdditionalSigningKeys(entries) }
        return try await body()
    }

    // MARK: Trampoline-callable internals

    func makeAdditionalSigningKeyEntries(
        _ keys: [(publicKey: Data, privateKey: Data)]
    ) -> [AdditionalSigningKeyEntry] {
        keys.map { AdditionalSigningKeyEntry(publicKey: $0.publicKey, privateKey: $0.privateKey) }
    }

    func pushAdditionalSigningKeys(_ entries: [AdditionalSigningKeyEntry]) {
        queue.sync {
            for entry in entries {
                additionalSigningKeys[entry.publicKey, default: []].append(entry)
            }
        }
    }

    func popAdditionalSigningKeys(_ entries: [AdditionalSigningKeyEntry]) {
        queue.sync {
            for entry in entries.reversed() {
                guard var stack = additionalSigningKeys[entry.publicKey] else {
                    entry.zeroPrivateKey()
                    continue
                }

                if let last = stack.last, last === entry {
                    stack.removeLast()
                } else {
                    stack.removeAll { $0 === entry }
                }

                if stack.isEmpty {
                    additionalSigningKeys.removeValue(forKey: entry.publicKey)
                } else {
                    additionalSigningKeys[entry.publicKey] = stack
                }

                entry.zeroPrivateKey()
            }
        }
    }

    func clearAdditionalSigningKeys() {
        queue.sync {
            for entries in additionalSigningKeys.values {
                for entry in entries {
                    entry.zeroPrivateKey()
                }
            }
            additionalSigningKeys.removeAll()
        }
    }

    func additionalSigningKey(publicKey: Data) -> AdditionalSigningKeyEntry? {
        var entry: AdditionalSigningKeyEntry?
        queue.sync {
            // HASH160 identity keys can be requested by their 20-byte hash160
            // rather than the 33-byte compressed secp256k1 public key. The
            // registry is therefore keyed by the exact bytes the FFI asks for.
            entry = additionalSigningKeys[publicKey]?.last
        }
        return entry
    }

    /// Looks the scoped key up and signs with it inside one critical section.
    /// `popAdditionalSigningKeys` / `clearAdditionalSigningKeys` zero an
    /// entry's bytes while holding `queue`, so releasing the lock between the
    /// lookup and the signature would let a scope ending on another thread
    /// zero the key mid-read and yield a garbage signature instead of a clean
    /// failure. Returns `nil` when no scoped key matches.
    func signWithScopedKey(publicKey: Data, keyType: UInt8, data: Data) -> Result<Data, Error>? {
        queue.sync {
            guard let entry = additionalSigningKeys[publicKey]?.last else {
                return nil
            }
            return entry.sign(data: data, keyType: keyType, publicKey: publicKey, network: network)
        }
    }

    // MARK: key_type dispatch
    //
    // The Rust signer FFI sends one of two payload shapes through the
    // trampoline, distinguished by the `key_type` discriminant byte:
    //
    //   key_type 0…13  → `Signer<IdentityPublicKey>` flow. Rust decides
    //                    which types a stored private key signs
    //                    (`dash_sdk_identity_private_key_signs_key_type`),
    //                    10 (ECDSA P-384) and 11 (ML-DSA-65 ECDSA
    //                    P-384) among them. Any other type, 13
    //                    (ML-KEM-768 ECDH P-384) among them, is refused
    //                    up front.
    //                    `pubkey_bytes` are the raw IdentityPublicKey
    //                    `data()` bytes (33-byte compressed secp256k1
    //                    for ECDSA, 20-byte hash for ECDSA_HASH160,
    //                    the public key or its hash for the post-quantum
    //                    types). Look up `PersistentPublicKey` →
    //                    `privateKeyKeychainIdentifier` → Keychain
    //                    bytes, then sign through
    //                    `dash_sdk_sign_with_identity_private_key` with
    //                    the key type and those `pubkey_bytes`. The
    //                    identity private key IS persisted in the
    //                    Keychain (primary storage).
    //
    //   key_type 0xFF  → `Signer<PlatformAddress>` flow (the
    //                    `SIGNER_KEY_TYPE_PLATFORM_ADDRESS_HASH`
    //                    constant in `rs-sdk-ffi/src/signer.rs`).
    //                    `pubkey_bytes` are the 20-byte address hash
    //                    of a `PlatformAddress::P2pkh` (or P2SH).
    //                    Platform-address private keys are NOT
    //                    persisted — they are derivation outputs of
    //                    `(mnemonic, derivation_path)` and exist only
    //                    for the duration of one signing call.
    //                    Resolution: SwiftData
    //                    `PersistentPlatformAddress.derivationPath`
    //                    + Keychain `WalletStorage.retrieveMnemonic` →
    //                    one-shot `dash_sdk_sign_with_mnemonic_and_path`
    //                    FFI which derives the key, signs, and zeroes
    //                    the buffers in-place. The derived bytes never
    //                    cross the FFI back to Swift.
    //
    // Picking 0xFF for the platform-address tag keeps the FFI ABI
    // single-byte and outside the standard `KeyType` enum range so
    // future `KeyType` additions can't collide. See the matching
    // `Signer<PlatformAddress>` impl on `VTableSigner` in Rust.

    /// Discriminant byte the Rust FFI uses when shipping a 20-byte
    /// platform-address hash through the trampoline instead of a raw
    /// IdentityPublicKey blob. Mirrors
    /// `SIGNER_KEY_TYPE_PLATFORM_ADDRESS_HASH` in `rs-sdk-ffi/src/signer.rs`.
    fileprivate static let platformAddressHashKeyType: UInt8 = 0xFF

    /// Whether a request with this `keyType` byte is refused before any
    /// lookup: an identity key type that Rust does not sign with a stored
    /// private key (`dash_sdk_identity_private_key_signs_key_type`). The
    /// platform-address tag is not a key type and is never refused here; it
    /// has its own branch.
    fileprivate static func refusesRequestedKeyType(_ keyType: UInt8) -> Bool {
        keyType != platformAddressHashKeyType && !IdentityPrivateKeySigner.signsKeyType(keyType)
    }

    /// The key type byte stored on `row`, when it parses, for which Rust's
    /// predicate refuses a stored private key. The row's type decides as well
    /// as the requested byte: the legacy `canSign(identityPublicKey:)` always
    /// asks with ECDSA secp256k1.
    fileprivate static func storedRowKeyTypeRefused(_ row: PersistentPublicKey) -> UInt8? {
        guard let rowType = UInt8(row.keyType),
            !IdentityPrivateKeySigner.signsKeyType(rowType)
        else {
            return nil
        }
        return rowType
    }

    /// The `(walletId, derivationPath, keyType)` breadcrumb stored on `row`,
    /// or `nil` when it has none, its wallet id is not the 32 bytes the FFI
    /// reads, or its stored type is one Rust does not sign for with a derived
    /// key (`dash_sdk_resolver_signs_identity_key_type`). `keyType` is the
    /// row's stored type byte; it only decides whether the row serves a
    /// request (`resolverContext(rows:requestedKeyType:)`), and is never the
    /// type a signature is made for.
    fileprivate static func resolverBreadcrumb(
        of row: PersistentPublicKey
    ) -> (walletId: Data, derivationPath: String, keyType: UInt8)? {
        guard let rowType = UInt8(row.keyType),
            resolverCanDeriveSign(keyType: rowType),
            let wid = row.walletId,
            wid.count == 32,
            let path = row.identityDerivationPath,
            !path.isEmpty
        else {
            return nil
        }
        return (wid, path, rowType)
    }

    /// What the mnemonic resolver may sign a request with, decided from the
    /// rows stored for the requested key's data.
    enum IdentityKeyResolverContext: Equatable {
        /// A row of the requested key type and data carries a breadcrumb the
        /// resolver signs at: the wallet and the path to sign at. The sign
        /// call takes the requested key type and data, never the row's.
        case breadcrumb(walletId: Data, derivationPath: String)
        /// Rows hold the requested data, and one of them carries such a
        /// breadcrumb, but none is of the requested key type: `storedKeyType`
        /// is that row's type. The resolver path signs nothing.
        case keyTypeDiffers(storedKeyType: UInt8)
    }

    /// The resolver context for a request of `requestedKeyType` among `rows`,
    /// the rows whose public key data is the requested key's, or `nil` when
    /// none carries a breadcrumb the resolver signs at. A row serves the
    /// request only when its stored type is the requested type: the row
    /// supplies the wallet and the path, and the request supplies the key
    /// type and data the signature is made for. Shared by
    /// `resolveIdentityKeyContext` and the `canSign` preflight, so the two
    /// answer alike.
    ///
    /// `requestedKeyType` is `nil` only for the legacy bytes-only preflight
    /// (`canSign(identityPublicKey:)`), which names no key type: there the
    /// first row with such a breadcrumb serves in its own stored type. A
    /// signing request always names its type, and never takes the row's.
    fileprivate static func resolverContext(
        rows: [PersistentPublicKey],
        requestedKeyType: UInt8?
    ) -> IdentityKeyResolverContext? {
        var otherStoredKeyType: UInt8?
        for row in rows {
            guard let breadcrumb = resolverBreadcrumb(of: row) else { continue }
            if breadcrumb.keyType == (requestedKeyType ?? breadcrumb.keyType) {
                return .breadcrumb(walletId: breadcrumb.walletId, derivationPath: breadcrumb.derivationPath)
            }
            otherStoredKeyType = otherStoredKeyType ?? breadcrumb.keyType
        }
        return otherStoredKeyType.map { .keyTypeDiffers(storedKeyType: $0) }
    }

    /// Identity-key lookup: walk SwiftData → Keychain identifier →
    /// Keychain bytes. Two-stage to handle both steady-state (after
    /// registration, both the row and the keychain item are in place)
    /// and mid-registration (the keychain item exists but the row is
    /// inserted later by the Rust persister callback).
    ///
    /// Used by the identity-key branch only. The platform-address
    /// branch (`key_type == 0xFF`) takes a different path — see
    /// [`signPlatformAddressOnDemand`] — because platform-address
    /// private keys are NEVER persisted; they're derived per call
    /// from `(mnemonic, path)` inside Rust.
    fileprivate func lookupIdentityPrivateKey(
        publicKey: Data,
        keyType: UInt8
    ) -> Result<Data, Error> {
        var captured: Result<Data, Error> = .failure(.publicKeyNotFound)
        queue.sync {
            let context = ModelContext(self.modelContainer)
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { row in
                    row.publicKeyData == publicKey
                }
            )

            let row = try? context.fetch(descriptor).first
            // A row whose stored type Rust does not sign with a stored
            // private key (BLS, EdDSA, BIP13 script hash, ML-KEM, ML-KEM-768
            // ECDH P-384) is refused whatever key type byte the caller
            // passed.
            // Return before the Keychain fallback below, which would find
            // the same bytes.
            if let row, let rowType = Self.storedRowKeyTypeRefused(row) {
                captured = .failure(.unsupportedKeyType(keyType: rowType))
                return
            }

            if let row,
                let identifier = row.privateKeyKeychainIdentifier,
                let keyData = self.keychain.retrieveKeyData(identifier: identifier)
            {
                captured = .success(keyData)
                return
            }

            // Fallback: scan keychain entries by pubkey hex metadata.
            // Used during identity registration when the SwiftData row
            // hasn't landed yet but the keychain item has. A signing
            // lookup only: the stored-key check and its delete
            // (`storedPrivateKeyMatch`, `deleteStoredPrivateKeyThatDoesNotMatch`)
            // never select an item by these bytes.
            let pubkeyHex = publicKey.map { String(format: "%02x", $0) }.joined()
            if let keyData = self.keychain.retrieveIdentityPrivateKey(publicKeyHex: pubkeyHex) {
                captured = .success(keyData)
                return
            }

            Self.logIdentitySignFailure(
                "identity_sign_stored_key_not_found",
                publicKey: publicKey,
                keyType: keyType,
                fields: [
                    "key_id": row.map { .integer(Int64($0.keyId)) } ?? .publicText("none"),
                    "row_has_keychain_identifier": .boolean(row?.privateKeyKeychainIdentifier != nil),
                ]
            )
            captured = .failure(.publicKeyNotFound)
        }
        return captured
    }

    /// Whether the mnemonic resolver derive-signs an identity `keyType`: the
    /// two secp256k1 ECDSA forms, ECDSA P-384 and the post-quantum
    /// signature types (ML-DSA-44 and ML-DSA-65 ECDSA P-384 among them).
    /// Not the keys the wallet derives but does not sign with (EdDSA,
    /// ML-KEM, ML-KEM-768 ECDH P-384).
    ///
    /// Asked of a row's stored type (`resolverBreadcrumb`), so a row the
    /// resolver does not sign for has no breadcrumb and goes straight to its
    /// stored private key. A row serves a request only when its stored type
    /// is the requested type (`resolverContext(rows:requestedKeyType:)`), so
    /// a request of a type the resolver does not sign for is never
    /// resolver-signable either, in the sign path and the `canSign`
    /// preflight alike.
    ///
    /// Delegates the decision to Rust's predicate
    /// `dash_sdk_resolver_signs_identity_key_type`, which agrees with the
    /// sign call `dash_sdk_sign_with_identity_key_at_path_with_resolver` for
    /// every byte: it refuses exactly the types this answers `false` for.
    static func resolverCanDeriveSign(keyType: UInt8) -> Bool {
        dash_sdk_resolver_signs_identity_key_type(keyType)
    }

    /// True iff this signer can produce a signature for the
    /// supplied `(publicKey, keyType)` pair. Mirrors the dispatch in
    /// [`signOnDemand`].
    ///
    /// For `keyType == 0xFF` we check that both the
    /// `PersistentPlatformAddress.derivationPath` and the
    /// per-wallet mnemonic Keychain item exist — the two inputs the
    /// derive-and-sign FFI requires. We do NOT actually derive a key
    /// here; the check is purely "are the prerequisites in place".
    func canSign(publicKey: Data, keyType: UInt8) -> Bool {
        canSign(publicKey: publicKey, requestedKeyType: keyType)
    }

    /// The `canSign` preflight. `requestedKeyType` is the key type a request
    /// names, matched strictly; `nil` only for the legacy bytes-only
    /// `canSign(identityPublicKey:)`, which names none, so each row holding
    /// the bytes is read in its own stored type. That is a preflight answer
    /// only: every signing request names its type, and signs only as that
    /// type (`signOnDemand`).
    private func canSign(publicKey: Data, requestedKeyType: UInt8?) -> Bool {
        // Before every lookup: a key type Rust does not sign with a stored
        // private key is not signable here, whatever is stored for it (Load
        // Identity and the key detail screen store any private key Rust
        // validates against its public key, an ML-KEM seed too).
        if let keyType = requestedKeyType, Self.refusesRequestedKeyType(keyType) {
            return false
        }

        if additionalSigningKey(publicKey: publicKey) != nil {
            return true
        }

        if requestedKeyType == Self.platformAddressHashKeyType {
            // Resolve the address row first (synchronous lookup);
            // mnemonic check is gated on having the wallet id.
            // For `canSign` purposes, both "no row" and "corrupt
            // row with empty path" mean the same thing: we can't
            // sign for this address. The richer signing path
            // (`signPlatformAddressOnDemand`) distinguishes them
            // for diagnostic reasons.
            guard case .found(let resolved) =
                resolvePlatformAddressContext(addressHash: publicKey)
            else {
                return false
            }
            // Existence check only — do NOT materialize the mnemonic
            // bytes on the preflight path.
            return mnemonicStorage.hasMnemonic(for: resolved.walletId)
        }

        var found = false
        queue.sync {
            let context = ModelContext(self.modelContainer)
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { row in
                    row.publicKeyData == publicKey
                }
            )
            let rows = (try? context.fetch(descriptor)) ?? []
            if let answer = Self.identityKeyPreflight(
                rows: rows,
                requestedKeyType: requestedKeyType,
                hasMnemonic: { self.mnemonicStorage.hasMnemonic(for: $0) },
                hasStoredPrivateKey: { self.keychain.hasKeyData(identifier: $0) }
            ) {
                found = answer
                return
            }
            // Mirror `lookupIdentityPrivateKey`'s fallback: pre-
            // registration the SwiftData row may not exist yet but
            // the keychain item does.
            let pubkeyHex = publicKey.map { String(format: "%02x", $0) }.joined()
            if self.keychain.retrieveIdentityPrivateKey(publicKeyHex: pubkeyHex) != nil {
                found = true
            }
        }
        return found
    }

    /// The `canSign` preflight's answer for an identity key from `rows`, the
    /// rows holding the key's data in the order given (the store's order in
    /// `canSign`): `true` signable, `false` not signable, `nil` when neither
    /// the rows' breadcrumbs nor the first row decide and the metadata lookup
    /// (`retrieveIdentityPrivateKey(publicKeyHex:)`) does.
    /// `hasMnemonic(walletId)` and `hasStoredPrivateKey(account)` are the
    /// existence checks, so a test can name the row order and the stores.
    static func identityKeyPreflight(
        rows: [PersistentPublicKey],
        requestedKeyType: UInt8?,
        hasMnemonic: (Data) -> Bool,
        hasStoredPrivateKey: (String) -> Bool
    ) -> Bool? {
        // Resolver-derivable: a breadcrumb plus a readable mnemonic are the
        // two inputs `signIdentityKeyOnDemand` needs to derive-sign.
        // `resolverContext` is the same decision its
        // `resolveIdentityKeyContext` makes, over every row holding the
        // bytes: a row of the REQUESTED key type (a type the resolver signs
        // for, so a request of any other type is not resolver-signable) with
        // a 32-byte wallet id and a non-empty path. A row stored as another
        // type does not make the request signable here, as it signs nothing
        // at sign time. Asked before, and apart from, the stored-key guard
        // below: an unrelated row that happens to come first (a type Rust
        // refuses) does not veto a breadcrumb the sign path would use.
        if case .breadcrumb(let walletId, _)? =
            resolverContext(rows: rows, requestedKeyType: requestedKeyType),
            hasMnemonic(walletId)
        {
            return true
        }
        guard let row = rows.first else { return nil }
        // The stored-key path reads the first row, as
        // `lookupIdentityPrivateKey` does, and its stored type decides too.
        // Answer before the Keychain fallback, which would find the stored
        // key.
        if storedRowKeyTypeRefused(row) != nil {
            return false
        }
        // Stored scalar present (legacy / not-yet-backfilled key). The row's
        // reference alone is not enough: the Keychain item can be gone (a
        // reset Keychain, a restore onto another device), and reporting the
        // key signable would make Rust pick it and fail at sign time while a
        // later key would work. Existence only; the bytes are not read.
        if let identifier = row.privateKeyKeychainIdentifier, hasStoredPrivateKey(identifier) {
            return true
        }
        return nil
    }

    /// Shared by the sign trampoline and tests: consult any scoped
    /// in-memory registry first, then the existing platform-address /
    /// breadcrumb / persisted-key paths.
    ///
    /// Keep the stored-scalar fallback (`lookupIdentityPrivateKey` +
    /// `ffiSign`) until a per-device migration stamp, persisted at
    /// runtime, records that every identity key row has a derivation path
    /// and the old `identity_privkey.*` Keychain items are purged. A
    /// release-time check is not enough: a user can skip the version that
    /// ran the backfill, so the build that drops the fallback must still
    /// run the Keychain-driven backfill on first launch (the Keychain
    /// survives a SwiftData store rebuild). Wallets without a mnemonic
    /// (watch-only or imported with a bare key) can only sign through the
    /// fallback until a mnemonic is imported. Removing it early locks those
    /// users out of identities that work today.
    func signOnDemand(
        publicKey: Data,
        keyType: UInt8,
        data: Data
    ) -> Result<Data, Error> {
        // Matches `canSign`: a key type Rust does not sign with a stored
        // private key fails here, before any private key is read.
        if Self.refusesRequestedKeyType(keyType) {
            return .failure(.unsupportedKeyType(keyType: keyType))
        }

        if let result = signWithScopedKey(publicKey: publicKey, keyType: keyType, data: data) {
            return result
        }

        if keyType == Self.platformAddressHashKeyType {
            return signPlatformAddressOnDemand(
                addressHash: publicKey,
                keyType: keyType,
                data: data
            )
        }

        let derivedResult = signIdentityKeyOnDemand(
            publicKey: publicKey,
            keyType: keyType,
            data: data
        )
        var breadcrumbFailure: Error?
        switch derivedResult {
        case .success(let sig)?:
            return .success(sig)
        case .failure(let err)?:
            breadcrumbFailure = err
        case nil:
            breadcrumbFailure = nil
        }

        var privateKey: Data
        switch lookupIdentityPrivateKey(publicKey: publicKey, keyType: keyType) {
        case .failure(let err):
            return .failure(Self.reportedLookupFailure(err, breadcrumbFailure: breadcrumbFailure))
        case .success(let priv):
            privateKey = priv
        }
        defer { privateKey.resetBytes(in: 0..<privateKey.count) }

        return ffiSign(keyType: keyType, publicKey: publicKey, privateKey: privateKey, data: data)
    }

    /// The error `signOnDemand` returns when the stored-key lookup fails.
    /// A lookup that found nothing (`publicKeyNotFound`) after the key's
    /// breadcrumb did not sign reports the breadcrumb's failure
    /// (`noPrivateKeyAfterDerivationFailed`), with the same completion code.
    /// Any other lookup failure, a refusal of the key's type among them, is
    /// returned as itself.
    static func reportedLookupFailure(_ lookupFailure: Error, breadcrumbFailure: Error?) -> Error {
        if case .publicKeyNotFound = lookupFailure, let breadcrumbFailure {
            return .noPrivateKeyAfterDerivationFailed(derivationFailure: breadcrumbFailure)
        }
        return lookupFailure
    }

    /// Resolved context for a platform-address signing request:
    /// the matching `PersistentPlatformAddress`'s wallet id +
    /// derivation path. `nil` when no row matches the supplied
    /// 20-byte hash.
    fileprivate struct PlatformAddressContext {
        let walletId: Data
        let derivationPath: String
    }

    /// Result of a `resolvePlatformAddressContext` lookup.
    /// Distinguishes "no row matched" (the caller surfaces this as
    /// `.platformAddressNotFound` — e.g. address pool not yet
    /// synced) from "row exists but its `derivationPath` is empty"
    /// (a corrupt persister write — surfaced as
    /// `.derivationPathMissing` so the failure is diagnosable).
    fileprivate enum PlatformAddressResolution {
        case found(PlatformAddressContext)
        case noMatch
        case rowMatchedButPathEmpty
    }

    /// SwiftData lookup: 20-byte address hash →
    /// `(walletId, derivationPath)`. Pinned to the signer's serial
    /// queue + a per-call private `ModelContext` so the fetch is safe
    /// off the main actor.
    ///
    /// The request names no wallet, and two can hold the address: one phrase
    /// on two test networks. The row is the one of the wallet on the signer's
    /// network, or of a wallet stored without a network. The row of a wallet
    /// on another network is never taken, although it names the same key:
    /// that wallet can be unlocked while the one that signs is locked.
    ///
    /// A wallet is stored with the network of the manager that created it,
    /// so two of them can say the same network when one manager created both.
    /// Which one signs is not known then, and a locked one decides: the
    /// address signs only when none of them is locked.
    fileprivate func resolvePlatformAddressContext(
        addressHash: Data
    ) -> PlatformAddressResolution {
        var resolved: PlatformAddressResolution = .noMatch
        queue.sync {
            let context = ModelContext(self.modelContainer)
            let descriptor = FetchDescriptor<PersistentPlatformAddress>(
                predicate: #Predicate<PersistentPlatformAddress> { row in
                    row.addressHash == addressHash
                }
            )
            let rows = (try? context.fetch(descriptor)) ?? []
            let networkRaw = self.network.rawValue
            var candidates = rows.filter { $0.account?.wallet.networkRaw == networkRaw }
            if candidates.isEmpty {
                candidates = rows.filter { $0.account?.wallet.networkRaw == nil }
            }
            let locked = candidates.count < 2
                ? nil : candidates.first { !mnemonicStorage.hasMnemonic(for: $0.walletId) }
            guard let row = locked ?? candidates.first else {
                resolved = .noMatch
                return
            }
            // Empty path = corrupt persister write
            // (`PersistentPlatformAddress.derivationPath` is
            // non-optional and should always carry a DIP-17 path).
            // Surface as a distinct case so the caller can map to
            // `.derivationPathMissing` rather than a misleading
            // `.platformAddressNotFound`.
            guard !row.derivationPath.isEmpty else {
                resolved = .rowMatchedButPathEmpty
                return
            }
            resolved = .found(PlatformAddressContext(
                walletId: row.walletId,
                derivationPath: row.derivationPath
            ))
        }
        return resolved
    }

    /// One-shot derive-and-sign for the `key_type == 0xFF` branch.
    /// Resolves the SwiftData `(walletId, derivationPath)` row and
    /// hands the Rust `dash_sdk_sign_with_mnemonic_resolver_and_path`
    /// FFI the wallet id + the resolver handle. The Rust side
    /// fires the resolver callback at the moment the mnemonic is
    /// needed — the mnemonic is copied into a Rust-owned
    /// `Zeroizing` buffer and the derived ECDSA key bytes never
    /// cross the FFI back to Swift. Only the signature does.
    ///
    /// Per swift-sdk/CLAUDE.md "no mnemonic round-tripping": the
    /// Swift caller does NOT pull the mnemonic into a `String`
    /// and hand it to a stateless FFI; the resolver callback is
    /// the only place the mnemonic crosses any boundary, and its
    /// lifetime is bounded by the trampoline's stack frame.
    fileprivate func signPlatformAddressOnDemand(
        addressHash: Data,
        keyType: UInt8,
        data: Data
    ) -> Result<Data, Error> {
        let hashHex = addressHash.map { String(format: "%02x", $0) }.joined()

        // 1. Look up `(walletId, derivationPath)` on a private
        //    background ModelContext (off the main actor). Mnemonic
        //    fetch is now Rust's job (via the resolver callback),
        //    not Swift's. The two failure modes — "no row matched"
        //    and "row exists but path is empty" — surface as
        //    distinct typed errors so a corrupt persister write is
        //    diagnosable rather than masquerading as an unsynced
        //    address pool.
        let ctx: PlatformAddressContext
        switch resolvePlatformAddressContext(addressHash: addressHash) {
        case .found(let resolved):
            ctx = resolved
        case .noMatch:
            return .failure(.platformAddressNotFound(addressHashHex: hashHex))
        case .rowMatchedButPathEmpty:
            return .failure(.derivationPathMissing(addressHashHex: hashHex))
        }

        // Validate the wallet-id length BEFORE shipping the
        // pointer across the FFI. Rust's
        // `dash_sdk_sign_with_mnemonic_resolver_and_path` reads
        // exactly 32 bytes from `wallet_id_bytes`; a truncated /
        // corrupt `PersistentPlatformAddress.walletId` row would
        // cause a read past the buffer rather than a clean
        // failure. Surface the precise reason here so the
        // explorer / log makes the corruption obvious.
        let expectedWalletIdLen = 32
        guard ctx.walletId.count == expectedWalletIdLen else {
            return .failure(.walletIdInvalidLength(
                actual: ctx.walletId.count,
                expected: expectedWalletIdLen
            ))
        }

        // Buffer sized generously (128B) — ECDSA compact-recoverable
        // signatures are 65 bytes; the cap leaves room for future
        // signature-shape additions without an ABI change. Defer-
        // scrubbed below regardless of success/failure.
        var sigBuf = [UInt8](repeating: 0, count: 128)
        var sigLen: UInt = 0
        var errTag: UInt8 = 0
        defer {
            sigBuf.withUnsafeMutableBufferPointer { ptr in
                if let base = ptr.baseAddress {
                    memset_s(UnsafeMutableRawPointer(base), ptr.count, 0, ptr.count)
                }
            }
        }

        // Platform addresses are always ECDSA secp256k1 P2PKH. The
        // `0xFF` value the trampoline received is the dispatch tag
        // (`platformAddressHashKeyType`), used only to route to this
        // branch — it is NOT a `KeyType` discriminant. Hardcode the
        // real key type here.
        let ecdsaSecp256k1KeyType: UInt8 = 0
        let rc = ctx.walletId.withUnsafeBytes { walletBytes -> Int32 in
            let walletPtr = walletBytes.bindMemory(to: UInt8.self).baseAddress
            return ctx.derivationPath.withCString { pPtr -> Int32 in
                return data.withUnsafeBytes { dataRaw -> Int32 in
                    return sigBuf.withUnsafeMutableBufferPointer { bufPtr -> Int32 in
                        let dataBase = dataRaw.bindMemory(to: UInt8.self).baseAddress
                        return dash_sdk_sign_with_mnemonic_resolver_and_path(
                            self.mnemonicResolver.handle,
                            walletPtr,
                            pPtr,
                            dataBase,
                            UInt(dataRaw.count),
                            ecdsaSecp256k1KeyType,
                            self.network.ffiValue,
                            // Address keys are bound by their own DIP-17
                            // derivation; no extra pubkey-binding needed.
                            nil,
                            0,
                            bufPtr.baseAddress,
                            UInt(bufPtr.count),
                            &sigLen,
                            &errTag
                        )
                    }
                }
            }
        }

        guard rc == 0 else {
            // `RESOLVER_NOT_FOUND` (9) is the recoverable
            // user-visible case — surface it through the existing
            // typed `mnemonicMissing` error so the UI message
            // stays specific.
            if errTag == SignWithMnemonicResolverError.resolverNotFound.rawValue {
                let walletHex = ctx.walletId.map { String(format: "%02x", $0) }.joined()
                return .failure(.mnemonicMissing(walletIdHex: walletHex))
            }
            return .failure(.signWithMnemonicFailed(tag: errTag))
        }

        // Copy out the leading `sigLen` bytes BEFORE the deferred
        // scrub erases them.
        let signature = Data(sigBuf.prefix(Int(sigLen)))
        return .success(signature)
    }

    /// SwiftData lookup: the resolver context for a request to sign for the
    /// identity key of `keyType` whose data is `publicKey`
    /// (`resolverContext(rows:requestedKeyType:)` over every row holding
    /// those bytes). `nil` when no such row carries a breadcrumb the resolver
    /// signs at (an un-backfilled key, or a row of a type Rust does not sign
    /// for with a derived key: BLS, EdDSA, a script hash, ML-KEM, ML-KEM-768
    /// ECDH P-384); the caller
    /// then goes straight to the stored private key path, which refuses or
    /// signs as Rust decides for a stored key. Pinned to the serial queue + a
    /// per-call `ModelContext`, like the platform-address resolver.
    func resolveIdentityKeyContext(
        publicKey: Data,
        keyType: UInt8
    ) -> IdentityKeyResolverContext? {
        var resolved: IdentityKeyResolverContext?
        queue.sync {
            let context = ModelContext(self.modelContainer)
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { row in
                    row.publicKeyData == publicKey
                }
            )
            // A row of a type Rust does not sign for with a derived key
            // (BLS, EdDSA, a script hash, ML-KEM, ML-KEM-768 ECDH P-384)
            // gives no breadcrumb (`resolverBreadcrumb`): the caller
            // goes straight to the stored private key, which Rust refuses or
            // signs as it decides for a stored key.
            let rows = (try? context.fetch(descriptor)) ?? []
            resolved = Self.resolverContext(rows: rows, requestedKeyType: keyType)
        }
        return resolved
    }

    /// One-shot derive-and-sign for an identity key (not `0xFF`), the
    /// derive-sign-destroy counterpart of [`signPlatformAddressOnDemand`].
    /// Hands Rust's `dash_sdk_sign_with_identity_key_at_path_with_resolver`
    /// the key type and data the signer was asked to sign for (`keyType` and
    /// `publicKey`, the trampoline's `IdentityPublicKey` request) and, from a
    /// row of that key type and data, only the wallet id and the stored path.
    /// Rust reads the slot from the path, derives the key of the requested
    /// type there and signs in that type's scheme only when the derived key
    /// is the requested key; Swift routes nothing by key type and never
    /// substitutes the row's. The seed and the derived key never leave Rust.
    ///
    /// Returns `nil` when no row of the key's data carries a breadcrumb yet:
    /// the trampoline then falls back to the stored private key so an
    /// un-backfilled key still signs. A `.failure` means a breadcrumb was
    /// present but the resolver did not sign: `breadcrumbKeyTypeDiffers` when
    /// the row with the breadcrumb is stored as another key type than the one
    /// requested (nothing is asked of Rust), `derivedKeyNotTheKey` for Rust's
    /// `NotFound` (the path is not the key type's identity path, or the key
    /// derived there is another key), `mnemonicMissing` when the resolver
    /// holds no mnemonic for the wallet (`signingKeyUnavailable`),
    /// `ffiSignFailed` for anything else. Each failure is logged here as
    /// `identity_sign_breadcrumb_failed`; the trampoline still falls back to
    /// the stored private key, which Rust checks against the
    /// requested key type and data before signing.
    func signIdentityKeyOnDemand(
        publicKey: Data,
        keyType: UInt8,
        data: Data
    ) -> Result<Data, Error>? {
        let walletId: Data
        let derivationPath: String
        switch resolveIdentityKeyContext(publicKey: publicKey, keyType: keyType) {
        case nil:
            return nil
        case .keyTypeDiffers(let storedKeyType)?:
            let refusal = Error.breadcrumbKeyTypeDiffers(
                requestedKeyType: keyType,
                storedKeyType: storedKeyType
            )
            Self.logBreadcrumbFailure(refusal, publicKey: publicKey, keyType: keyType)
            return .failure(refusal)
        case .breadcrumb(let breadcrumbWalletId, let breadcrumbPath)?:
            walletId = breadcrumbWalletId
            derivationPath = breadcrumbPath
        }

        var signaturePtr: UnsafeMutablePointer<UInt8>?
        var signatureLen: UInt = 0
        // Rust-owned, `capacity == len`: freed with the byte-buffer free.
        defer {
            if let signaturePtr {
                platform_wallet_bytes_free(signaturePtr, signatureLen)
            }
        }

        // `withExtendedLifetime` keeps the resolver (and its
        // `passUnretained` ctx) alive across the synchronous call.
        let result = withExtendedLifetime(mnemonicResolver) {
            walletId.withUnsafeBytes { walletBytes -> PlatformWalletFFIResult in
                let walletPtr = walletBytes.bindMemory(to: UInt8.self).baseAddress
                return derivationPath.withCString { pathPtr -> PlatformWalletFFIResult in
                    publicKey.withUnsafeBytes { keyRaw -> PlatformWalletFFIResult in
                        data.withUnsafeBytes { dataRaw -> PlatformWalletFFIResult in
                            dash_sdk_sign_with_identity_key_at_path_with_resolver(
                                self.mnemonicResolver.handle,
                                walletPtr,
                                self.network.ffiValue,
                                keyType,
                                pathPtr,
                                keyRaw.bindMemory(to: UInt8.self).baseAddress,
                                UInt(keyRaw.count),
                                dataRaw.bindMemory(to: UInt8.self).baseAddress,
                                UInt(dataRaw.count),
                                &signaturePtr,
                                &signatureLen
                            )
                        }
                    }
                }
            }
        }

        let failure: Error
        do {
            try result.check()
            if let signaturePtr, signatureLen > 0 {
                return .success(Data(bytes: signaturePtr, count: Int(signatureLen)))
            }
            failure = .ffiSignFailed(message: "the resolver returned no signature")
        } catch PlatformWalletError.notFound(let message, _) {
            failure = .derivedKeyNotTheKey(keyType: keyType, message: message)
        } catch PlatformWalletError.signingKeyUnavailable {
            let walletHex = walletId.map { String(format: "%02x", $0) }.joined()
            failure = .mnemonicMissing(walletIdHex: walletHex)
        } catch {
            failure = .ffiSignFailed(message: error.localizedDescription)
        }
        Self.logBreadcrumbFailure(
            failure,
            publicKey: publicKey,
            keyType: keyType,
            fields: [
                "wallet_reference": .reference(walletId),
                "derivation_path": .publicText(derivationPath),
            ]
        )
        return .failure(failure)
    }

    /// Writes the breadcrumb stage's failure: `identity_sign_breadcrumb_failed`,
    /// with the failure's case name as `reason`. The stored private key can
    /// still sign afterwards.
    static func logBreadcrumbFailure(
        _ failure: Error,
        publicKey: Data,
        keyType: UInt8,
        fields extra: [String: SDKLogValue] = [:]
    ) {
        var fields = extra
        fields["reason"] = .publicText(failure.diagnosticName)
        logIdentitySignFailure(
            "identity_sign_breadcrumb_failed",
            publicKey: publicKey,
            keyType: keyType,
            fields: fields
        )
    }

    /// Writes why a stage of signing with an identity key failed to
    /// `swift/run.log`: the derivation breadcrumb, or the stored-key lookup.
    /// A later stage can still sign, so a breadcrumb line does not mean the
    /// signature failed. The key is written as a per-process keyed reference,
    /// never as its bytes: identity public keys are public Platform data, so
    /// a plain digest could be matched to an identity by hashing candidates.
    static func logIdentitySignFailure(
        _ event: String,
        publicKey: Data,
        keyType: UInt8,
        fields extra: [String: SDKLogValue] = [:]
    ) {
        SDKLogger.event(
            event,
            category: .lifecycle,
            severity: .warning,
            fields: identitySignFailureFields(publicKey: publicKey, keyType: keyType, extra: extra)
        )
    }

    /// The fields of a `logIdentitySignFailure` line: the key's keyed
    /// reference and type, then `extra`, which cannot replace either.
    static func identitySignFailureFields(
        publicKey: Data,
        keyType: UInt8,
        extra: [String: SDKLogValue]
    ) -> [String: SDKLogValue] {
        var fields: [String: SDKLogValue] = [
            "key_reference": .keyedReference(publicKey),
            "key_type": .unsignedInteger(UInt64(keyType)),
        ]
        fields.merge(extra) { own, _ in own }
        return fields
    }

    /// Signs with an identity key's stored private key through
    /// `dash_sdk_sign_with_identity_private_key` (the key copy is zeroed in
    /// `IdentityPrivateKeySigner`), passing the key type byte and public-key
    /// bytes the trampoline received, and maps Rust's error onto this
    /// signer's error space.
    fileprivate func ffiSign(
        keyType: UInt8,
        publicKey: Data,
        privateKey: Data,
        data: Data
    ) -> Result<Data, Error> {
        Self.identityKeySignResult(keyType: keyType) {
            try IdentityPrivateKeySigner.sign(
                data: data,
                keyType: keyType,
                publicKey: publicKey,
                privateKey: privateKey,
                network: self.network
            )
        }
    }

    /// Maps an `IdentityPrivateKeySigner` outcome onto this signer's errors.
    /// Rust's `NotFound` (`SDKError.notFound`: the stored private key is not
    /// the key's, or not of the size its type takes) becomes
    /// `storedPrivateKeyUnusable`, which completes as `SigningKeyUnavailable`.
    /// Every other code becomes `ffiSignFailed`, which completes as generic:
    /// `CryptoError`, a failed signature with the key's own private key, and
    /// `InvalidParameter`, which can only be an empty buffer here, a
    /// marshalling fault, since an unsupported key type is refused before the
    /// call by the same Rust predicate.
    static func identityKeySignResult(
        keyType: UInt8,
        _ sign: () throws -> Data
    ) -> Result<Data, Error> {
        do {
            return .success(try sign())
        } catch SDKError.notFound(let message) {
            return .failure(.storedPrivateKeyUnusable(keyType: keyType, message: message))
        } catch {
            return .failure(.ffiSignFailed(message: error.localizedDescription))
        }
    }

    /// Maps a `RawKeySigner` outcome onto this signer's errors, for the one
    /// path that still signs through it: a scoped key asked for with the
    /// platform-address tag.
    fileprivate static func rawKeySignResult(_ sign: () throws -> Data) -> Result<Data, Error> {
        do {
            return .success(try sign())
        } catch KeyManagerError.signerCreationFailed(let message) {
            return .failure(.ffiSignerCreationFailed(message: message))
        } catch KeyManagerError.invalidKeyFormat(let message) {
            return .failure(.ffiSignerCreationFailed(message: "invalid key format: \(message)"))
        } catch KeyManagerError.signingFailed(let message) {
            return .failure(.ffiSignFailed(message: message))
        } catch {
            return .failure(.ffiSignFailed(message: String(describing: error)))
        }
    }

    /// What ``storedPrivateKeyMatch(identityId:keyId:publicKey:keyType:walletId:)``
    /// found for the private key stored on this device for one identity key.
    public enum StoredPrivateKeyMatch: Equatable, Sendable {
        /// No private key is stored for the key: its row names no Keychain
        /// item that exists, and no item names the key, neither an identity
        /// private key item nor the key's import account
        /// (`privkey_<identity hex>_<key id>`). The Keychain answered, so this
        /// is known, not assumed.
        case absent
        /// The key's own stored copy is its private key, Rust finds.
        case matches
        /// The key's own stored copy is not its private key, Rust finds:
        /// another key's private key, or one of the wrong size for the type.
        case doesNotMatch
        /// The key's own stored copy is there, but Rust cannot decide whether
        /// it is the key's (a script hash key, a byte that is no key type).
        /// Never a mismatch: nothing may be dropped on it.
        case cannotCheck
        /// The Keychain or the store of key rows could not be read (a locked
        /// device's `errSecInteractionNotAllowed`, any other Security error, a
        /// failed SwiftData fetch), so whether a private key is stored for the
        /// key is unknown. Never an absence: nothing may be dropped or
        /// re-created on it.
        case unreadable
        /// No stored copy can be confirmed as this key's own: the item the
        /// key's row points to names another identity, key or wallet, or no
        /// owner; the row's account is held in more than one access group;
        /// more than one item names the key; or the key's row is gone, or
        /// holds other data or another type than the caller checked. Nothing
        /// was checked, and nothing may be dropped on it.
        case ownerUnconfirmed
    }

    /// Whether the private key stored on this device for one identity key is
    /// that key's, answered by Rust without signing anything
    /// (`dash_sdk_identity_private_key_match`).
    ///
    /// The key is named by its row: identity `identityId` (its 32 bytes)
    /// holds it as key `keyId`, of the DPP `keyType`, with data `publicKey`,
    /// the values the caller saw. The stored copy is that row's own Keychain
    /// item: the item the row's Keychain reference names, else (no reference,
    /// or nothing stored under it) the one item that names this key, an
    /// identity private key item or the key's import account
    /// (`privkey_<identity hex>_<key id>`, where Key Detail stores an imported
    /// key without setting the reference); two such items are ambiguous and
    /// neither is checked. An item is the key's own only by its metadata
    /// (``storedKeyItem(_:belongsTo:identityId:among:walletId:)``), never by
    /// the bytes it holds, and the signing lookup (the first row, or the first
    /// item labelled with these bytes) never chooses it. With `walletId`, an
    /// item that names another wallet is not the key's either.
    ///
    /// Answers for every type a private key can belong to: a key type the
    /// signer does not sign with (EdDSA, BLS, ML-KEM, ML-KEM-768 ECDH P-384)
    /// is checked, not refused, whatever the size of its private key.
    /// Reads neither the recovery phrase nor the derivation breadcrumb, so it
    /// answers for a key the recovery phrase cannot recreate, such as one
    /// imported with its private key.
    ///
    /// Reads the private key once (copied out of the Keychain and reset before
    /// returning). Synchronous; the key health check calls it from a
    /// background task.
    public func storedPrivateKeyMatch(
        identityId: Data,
        keyId: UInt32,
        publicKey: Data,
        keyType: UInt8,
        walletId: Data? = nil
    ) -> StoredPrivateKeyMatch {
        var verdict = StoredPrivateKeyMatch.absent
        queue.sync {
            let lookup = self.storedCopyOnQueue(
                identityId: identityId,
                keyId: keyId,
                publicKey: publicKey,
                keyType: keyType,
                walletId: walletId
            )
            guard case .found(_, _, let item) = lookup else {
                if case .verdict(let found) = lookup { verdict = found }
                return
            }
            switch self.keychain.readStoredKeyItem(item) {
            case .failure:
                verdict = .unreadable
            case .success(nil):
                // Deleted since it was listed.
                verdict = .absent
            case .success(var privateKey?):
                defer { privateKey.resetBytes(in: 0..<privateKey.count) }
                verdict = Self.storedPrivateKeyMatch(
                    IdentityPrivateKeySigner.match(
                        keyType: keyType,
                        publicKey: publicKey,
                        privateKey: privateKey,
                        network: self.network
                    )
                )
            }
        }
        return verdict
    }

    /// Deletes the private key stored on this device for one identity key,
    /// and only that one Keychain item, when Rust finds it is not the key's
    /// (``StoredPrivateKeyMatch/doesNotMatch``).
    ///
    /// Bound to the key: the row of identity `identityId`, key `keyId`, of
    /// `keyType` with data `publicKey` (the values the caller checked), which
    /// must carry `walletId` (the wallet the caller offers the delete for),
    /// and that row's own item, found and confirmed as
    /// ``storedPrivateKeyMatch(identityId:keyId:publicKey:keyType:walletId:)``
    /// does with `walletId`. An item whose owner is stale, shared or ambiguous
    /// is kept, and the signing lookup never chooses the item.
    ///
    /// A compare-and-delete: the item is read and checked by Rust now, then
    /// deleted by its own persistent reference only while it still holds the
    /// bytes Rust refused and still names this key
    /// (`KeychainManager.deleteStoredKeyItem`, which reads and deletes under
    /// the lock this process's Keychain writers take). A copy replaced in the
    /// meantime, such as a valid key imported during the check, is kept. No
    /// row is touched; whether a deletion is offered at all is the caller's
    /// policy (the key health sheet offers it only for a slot this wallet
    /// claimed).
    ///
    /// - Returns: `true` when the refused copy was deleted; `false` when
    ///   nothing was stored, the row or the item could not be confirmed as
    ///   this key's, the copy matches, cannot be checked or could not be read,
    ///   it changed before the delete, or the Keychain refused the delete.
    @discardableResult
    public func deleteStoredPrivateKeyThatDoesNotMatch(
        identityId: Data,
        keyId: UInt32,
        publicKey: Data,
        keyType: UInt8,
        walletId: Data
    ) -> Bool {
        var deleted = false
        queue.sync {
            guard
                case .found(let row, let rows, let item) = self.storedCopyOnQueue(
                    identityId: identityId,
                    keyId: keyId,
                    publicKey: publicKey,
                    keyType: keyType,
                    walletId: walletId
                ),
                row.walletId == walletId,
                case .success(var privateKey?) = self.keychain.readStoredKeyItem(item)
            else {
                return
            }
            defer { privateKey.resetBytes(in: 0..<privateKey.count) }
            let match = IdentityPrivateKeySigner.match(
                keyType: keyType,
                publicKey: publicKey,
                privateKey: privateKey,
                network: self.network
            )
            guard match == .doesNotMatch else { return }
            deleted = self.keychain.deleteStoredKeyItem(
                item,
                ifItStillHolds: privateKey,
                andStillBelongs: { current in
                    Self.storedKeyItem(
                        current, belongsTo: row, identityId: identityId, among: rows, walletId: walletId)
                }
            )
        }
        return deleted
    }

    /// Where one key's own stored copy is, as `storedCopyOnQueue` found it.
    private enum StoredCopyLookup {
        /// The key's row, every row holding its data, and its own item.
        case found(row: PersistentPublicKey, rows: [PersistentPublicKey], item: KeychainManager.StoredKeyItem)
        /// No item to check: absent, unreadable or owner unconfirmed.
        case verdict(StoredPrivateKeyMatch)
    }

    /// The key's row and its own stored item, for
    /// ``storedPrivateKeyMatch(identityId:keyId:publicKey:keyType:walletId:)``
    /// and ``deleteStoredPrivateKeyThatDoesNotMatch(identityId:keyId:publicKey:keyType:walletId:)``.
    /// A read the store or the Keychain refused is `unreadable`, never
    /// `absent`. Must run on `queue`.
    private func storedCopyOnQueue(
        identityId: Data,
        keyId: UInt32,
        publicKey: Data,
        keyType: UInt8,
        walletId: Data?
    ) -> StoredCopyLookup {
        let context = ModelContext(modelContainer)
        let descriptor = FetchDescriptor<PersistentPublicKey>(
            predicate: #Predicate<PersistentPublicKey> { row in
                row.publicKeyData == publicKey
            }
        )
        let rows: [PersistentPublicKey]
        do {
            rows = try context.fetch(descriptor)
        } catch {
            return .verdict(.unreadable)
        }
        // The key's row, by its identity and key id, still holding the data
        // and the type the caller checked. Two rows for one key are not
        // resolved: neither is chosen.
        let identityIdBase58 = identityId.toBase58String()
        let keyRows = rows.filter { row in
            UInt32(bitPattern: row.keyId) == keyId
                && (row.identityId == identityIdBase58 || row.identity?.identityId == identityId)
        }
        guard keyRows.count == 1, let row = keyRows.first, row.keyType == String(keyType) else {
            return .verdict(.ownerUnconfirmed)
        }
        func belongsToTheKey(_ item: KeychainManager.StoredKeyItem) -> Bool {
            Self.storedKeyItem(item, belongsTo: row, identityId: identityId, among: rows, walletId: walletId)
        }
        // The item the row's own reference names, which signing reads first.
        // Its account in more than one access group is shared: kept.
        if let account = row.privateKeyKeychainIdentifier {
            switch keychain.storedKeyItems(account: account) {
            case .failure:
                return .verdict(.unreadable)
            case .success(let items) where items.count > 1:
                return .verdict(.ownerUnconfirmed)
            case .success(let items):
                if let item = items.first {
                    return belongsToTheKey(item)
                        ? .found(row: row, rows: rows, item: item)
                        : .verdict(.ownerUnconfirmed)
                }
            }
        }
        // No reference, or nothing stored under it: the one item that names
        // this key, found by owner, not by its bytes, in both account schemes
        // a private key is stored under: an identity private key item, or the
        // key's import account (`privkey_<identity hex>_<key id>`, which Key
        // Detail's import writes without setting the row's reference). One
        // read: a refused one is unreadable, and two candidates in either or
        // both schemes are ambiguous, kept.
        switch keychain.storedIdentityKeyItems(identityId: identityId, keyIndex: row.keyId) {
        case .failure:
            return .verdict(.unreadable)
        case .success(let items):
            let owned = items.filter(belongsToTheKey)
            switch owned.count {
            case 0: return .verdict(.absent)
            case 1: return .found(row: row, rows: rows, item: owned[0])
            default: return .verdict(.ownerUnconfirmed)
            }
        }
    }

    /// Whether `item` is `row`'s own stored private key, decided from the
    /// item's metadata alone, whatever bytes it holds, so Rust's match is
    /// never what makes an item a key's. `rows` are the rows holding `row`'s
    /// data, `identityId` the 32 bytes of `row`'s identity.
    ///
    /// - An identity private key item (`identity_privkey.*` with
    ///   `KeychainManager.IdentityPrivateKeyMetadata`, legacy path-only
    ///   accounts and the older metadata shape included) is the row's when its
    ///   metadata names the row's data and picks the row among `rows` as the
    ///   breadcrumb backfill picks one
    ///   (`PlatformWalletPersistenceHandler.backfillRow(for:among:)`): the row
    ///   of the identity it names (Base58 or hex) with its key id, or, for an
    ///   item that names no identity (registration's `pending`), the only row
    ///   holding the data with its key id; and, given `walletId`, when it
    ///   names that wallet. A legacy path-only account another wallet's write
    ///   took over names that wallet and its identity, so it is not the row's.
    /// - An item `KeychainManager.storePrivateKey` wrote
    ///   (`privkey_<identity hex>_<key id>`, whose metadata names the identity
    ///   in hex and the key index) is the row's when it is the row's account
    ///   and names the row's identity and key id.
    ///
    /// Any other item (no metadata, metadata that does not decode, another
    /// account scheme) cannot be shown to be the row's, so it is not.
    static func storedKeyItem(
        _ item: KeychainManager.StoredKeyItem,
        belongsTo row: PersistentPublicKey,
        identityId: Data,
        among rows: [PersistentPublicKey],
        walletId: Data?
    ) -> Bool {
        guard let metadata = item.metadata else { return false }
        if item.account.hasPrefix("identity_privkey.") {
            guard
                let named = try? JSONDecoder().decode(
                    KeychainManager.IdentityPrivateKeyMetadata.self, from: metadata),
                named.publicKey.caseInsensitiveCompare(row.publicKeyData.toHexString()) == .orderedSame
            else {
                return false
            }
            if let walletId,
                named.walletId.caseInsensitiveCompare(walletId.toHexString()) != .orderedSame
            {
                return false
            }
            return PlatformWalletPersistenceHandler.backfillRow(for: named, among: rows) === row
        }
        if item.account == KeychainManager.privateKeyAccount(identityId: identityId, keyIndex: row.keyId) {
            guard
                let fields = (try? JSONSerialization.jsonObject(with: metadata)) as? [String: Any],
                let namedIdentityHex = fields["identityId"] as? String,
                let namedKeyIndex = fields["keyIndex"] as? Int
            else {
                return false
            }
            return Data(hexString: namedIdentityHex) == identityId && namedKeyIndex == Int(row.keyId)
        }
        return false
    }

    /// The verdict for a stored copy Rust answered `match` for.
    private static func storedPrivateKeyMatch(
        _ match: IdentityPrivateKeySigner.Match
    ) -> StoredPrivateKeyMatch {
        switch match {
        case .matches: return .matches
        case .doesNotMatch: return .doesNotMatch
        case .cannotCheck: return .cannotCheck
        }
    }

    // MARK: - Signer protocol conformance (legacy)

    /// The legacy bytes-only capability query, which names no key type: a
    /// row holding the bytes is read in its own stored type (a restored
    /// `ECDSA_HASH160` or post-quantum key with a breadcrumb and no stored
    /// private key reports signable). A preflight only: the signer signs
    /// every request as the type the request names, never the row's.
    public func canSign(identityPublicKey: Data) -> Bool {
        canSign(publicKey: identityPublicKey, requestedKeyType: nil)
    }

    /// The rows of `rows` whose key the signer can derive from its wallet's
    /// recovery phrase, whether or not a private key is stored for it too: the
    /// row carries the derivation breadcrumb of a key type Rust derives and
    /// signs with, and the phrase is on this device, with the wallet's BIP-39
    /// passphrase when it has one. A key the wallet does not derive (a watched
    /// identity's, one another client added) has no breadcrumb.
    ///
    /// Cheap enough for the keys of a list: each wallet is looked up once, by
    /// the attributes of its Keychain items, so no secret is read and no
    /// prompt shown. It says nothing about whether Platform still takes the
    /// key's signature (`PersistentPublicKey.isDisabled`).
    public static func derivableFromRecoveryPhrase(
        _ rows: [PersistentPublicKey],
        storage: WalletStorage = WalletStorage()
    ) -> [PersistentPublicKey] {
        var hasSeed: [Data: Bool] = [:]
        return rows.filter { row in
            guard let walletId = resolverBreadcrumb(of: row)?.walletId else { return false }
            if let known = hasSeed[walletId] { return known }
            let found = storage.seedKeychainStamp(for: walletId) != nil
            hasSeed[walletId] = found
            return found
        }
    }
}

// MARK: - Masternode voting key

extension KeychainSigner {
    /// Makes the voting key stored for a loaded masternode or evonode
    /// identity signable for the duration of `body`, and hands `body` the
    /// masternode's 20-byte voting address.
    ///
    /// This form requires a recorded key that Rust allows without a check.
    /// For keys requiring a Platform check use
    /// ``withStoredMasternodeVotingKey(identityId:proTxHash:sdk:isolation:perform:)``.
    ///
    /// A masternode vote is signed with the voting key Rust builds from the
    /// voting address (`ECDSA_HASH160`, data = the address), so the sign
    /// trampoline is asked for exactly those 20 bytes. This reads the private
    /// key the identity was loaded with (`storeSpecialKey(_:identityId:keyType:)`
    /// with `.voting`) from this signer's Keychain, asks Rust for its voting
    /// address (`dash_sdk_masternode_voting_address_from_private_key`), and
    /// registers the key in the scoped registry under that address through
    /// ``withAdditionalSigningKeys(_:isolation:perform:)``, which zeroes it
    /// when the scope ends, whether `body` returns or throws. Pass the
    /// address to a `_with_signer` vote, for example
    /// ``SDK/castDecisionProposalVote(proposalId:choice:proTxHash:votingAddress:signer:)``,
    /// together with this signer.
    ///
    /// - Parameters:
    ///   - identityId: The loaded identity's id, the bytes it was stored
    ///     under (`PersistentIdentity.identityId`).
    ///   - isolation: Keeps `body` in the caller's actor context, as for
    ///     ``withAdditionalSigningKeys(_:isolation:perform:)``.
    ///   - body: Runs with the key signable; receives the voting address.
    /// - Throws: ``Error/votingKeyNotStored(identityIdHex:)`` when no voting
    ///   key is stored for `identityId`, ``Error/votingKeyUnreadable(status:)``
    ///   when the Keychain could not be read (for example while the device
    ///   is locked), ``Error/invalidVotingKey(message:)`` when the stored
    ///   key cannot vote without a check, and whatever `body` throws.
    public func withStoredMasternodeVotingKey<T: Sendable>(
        identityId: Data,
        isolation: isolated (any Actor)? = #isolation,
        perform body: (_ votingAddress: Data) async throws -> T
    ) async throws -> T {
        try await withStoredMasternodeVotingKey(
            identityId: identityId, proTxHash: nil, check: nil, isolation: isolation, perform: body
        )
    }

    /// Checks the key against Platform when Rust requires it, then makes only
    /// that key signable for the vote. Pass the vote's wire-order pro_tx_hash.
    /// A refused key or a check that could not be saved never enters the scope.
    public func withStoredMasternodeVotingKey<T: Sendable>(
        identityId: Data,
        proTxHash: Data,
        sdk: SDK,
        isolation: isolated (any Actor)? = #isolation,
        perform body: (_ votingAddress: Data) async throws -> T
    ) async throws -> T {
        guard sdk.network == network else {
            throw Error.invalidVotingKey(message: "The SDK and voting key belong to different networks.")
        }
        return try await withStoredMasternodeVotingKey(
            identityId: identityId, proTxHash: proTxHash,
            check: { try await sdk.checkMasternodeVotingKey(proTxHash: $0, votingAddress: $1) },
            isolation: isolation, perform: body
        )
    }

    private struct CheckedVotingScope: Sendable {
        let proTxHash: Data?
        let votingAddress: Data
    }

    // Concurrent votes can share a signer. Nested scopes on other signers
    // must also leave the enclosing vote's binding in force.
    @TaskLocal private static var votingScopes: [ObjectIdentifier: CheckedVotingScope] = [:]

    func verifyCheckedVotingScope(network: Network, proTxHash: Data, votingAddress: Data) throws {
        guard let scope = Self.votingScopes[ObjectIdentifier(self)] else {
            // A detached task sees the signer's key registry but does not inherit the checked scope.
            if additionalSigningKey(publicKey: votingAddress)?.isStoredVotingKey == true {
                throw Error.invalidVotingKey(message: "Cast the vote within the stored voting key's scope.")
            }
            return
        }
        guard network == self.network, votingAddress == scope.votingAddress,
              scope.proTxHash == nil || proTxHash == scope.proTxHash else {
            throw Error.invalidVotingKey(message: "The vote does not match the checked network, masternode or voting address.")
        }
    }

    func withStoredMasternodeVotingKey<T: Sendable>(
        identityId: Data,
        proTxHash: Data?,
        check: (@MainActor @Sendable (Data, Data) async throws -> MasternodeVotingKeyCheck)?,
        isolation: isolated (any Actor)? = #isolation,
        perform body: (_ votingAddress: Data) async throws -> T
    ) async throws -> T {
        let (scope, entries) = try await checkedVotingKey(identityId: identityId, proTxHash: proTxHash, check: check)
        try Task.checkCancellation()
        var scopes = Self.votingScopes
        scopes[ObjectIdentifier(self)] = scope
        return try await Self.$votingScopes.withValue(scopes) {
            try await withAdditionalSigningKeys(entries, isolation: isolation) {
                try await body(scope.votingAddress)
            }
        }
    }

    @MainActor
    private func checkedVotingKey(
        identityId: Data,
        proTxHash: Data?,
        check: (@MainActor @Sendable (Data, Data) async throws -> MasternodeVotingKeyCheck)?
    ) async throws -> (CheckedVotingScope, [AdditionalSigningKeyEntry]) {
        let changed = Error.invalidVotingKey(message: "The masternode or its voting key changed. Load it again.")
        let refused = Error.invalidVotingKey(message: "This key cannot vote for this masternode. Load it again with its voting key.")
        let data = try await storedMasternodeVotingAddress(identityId: identityId)
        let context = ModelContext(modelContainer)
        guard let address = MasternodeVotingKeyAddress(data),
              let row = try PersistentIdentity.fetchThrowing(in: context, identityId: identityId),
              row.network == network, let identifier = row.votingPrivateKeyIdentifier else { throw changed }
        let recorded = row.recordedVotingKey
        let use = MasternodeRecordedVotingKeyUse(recorded: recorded, storedVotingAddress: address)
        guard use.canVote else { throw refused }

        let hash = row.masternodeProTxHash
        guard hash == nil || hash?.count == 32, proTxHash == nil || proTxHash == hash else { throw changed }
        let answer: MasternodeVotingKeyCheck?
        let prepared: (Data, [AdditionalSigningKeyEntry])
        if use.checkBeforeUse {
            guard let hash else {
                throw Error.invalidVotingKey(message: "Load this masternode again with its ProTxHash and voting key.")
            }
            guard let check else {
                throw Error.invalidVotingKey(message: "This key needs a Platform check. Pass the SDK and proTxHash to vote.")
            }
            answer = try await check(hash, data)
            try Task.checkCancellation()
            // Keychain replacements keep the same identifier. Read the actual
            // key without suspending between this comparison and the save.
            prepared = try prepareStoredVotingKey(identityId: identityId)
        } else {
            answer = nil
            prepared = try await Task.detached { [self] in
                try prepareStoredVotingKey(identityId: identityId)
            }.value
        }

        // A new context sees any committed refusal or replacement made
        // during the check. Its save cannot commit unrelated caller edits.
        let writer = ModelContext(modelContainer)
        guard prepared.0 == data,
              let current = try PersistentIdentity.fetchThrowing(in: writer, identityId: identityId),
              current.network == network, current.votingPrivateKeyIdentifier == identifier,
              current.masternodeProTxHash == hash else { throw changed }
        let latest = current.recordedVotingKey
        if latest != recorded {
            let latestUse = MasternodeRecordedVotingKeyUse(recorded: latest, storedVotingAddress: address)
            guard latestUse.canVote else { throw refused }
            // A previously cleared key can require a check after the signing key read.
            if latestUse.checkBeforeUse && answer == nil {
                throw Error.invalidVotingKey(message: "The voting key now needs a Platform check. Try voting again.")
            }
        }
        if let answer, let hash {
            let outcome = answer.outcome(votingAddress: address, slot: .sameKey(recorded: latest))
            if let record = outcome.record {
                current.recordedVotingKey = record
                do {
                    try PersistentIdentity.recordSiblingVotingKeyChecks(
                        ofMasternode: hash, except: identityId, network: network,
                        check: answer, votingAddress: address, in: writer
                    )
                    try writer.save()
                } catch {
                    throw Error.invalidVotingKey(message: "The voting key check could not be saved: \(error.localizedDescription)")
                }
            }
            guard MasternodeRecordedVotingKeyUse(
                recorded: current.recordedVotingKey, storedVotingAddress: address
            ).canVote else { throw refused }
        }
        return (CheckedVotingScope(proTxHash: hash, votingAddress: prepared.0), prepared.1)
    }

    /// The voting address of the voting key stored for a loaded masternode
    /// or evonode identity, without making the key signable: what
    /// ``SDK/checkMasternodeVotingKey(proTxHash:votingAddress:)`` takes to
    /// check a key stored before it was checked. The key is read on a worker
    /// and its buffer reset before this returns; only the address leaves.
    ///
    /// - Parameter identityId: The loaded identity's id, the bytes it was
    ///   stored under (`PersistentIdentity.identityId`).
    /// - Throws: The same errors as
    ///   ``withStoredMasternodeVotingKey(identityId:isolation:perform:)``:
    ///   ``Error/votingKeyNotStored(identityIdHex:)``,
    ///   ``Error/votingKeyUnreadable(status:)`` and
    ///   ``Error/invalidVotingKey(message:)``.
    public func storedMasternodeVotingAddress(identityId: Data) async throws -> Data {
        // `SecItemCopyMatching` is synchronous and the caller is often the
        // main actor, so the read runs on a worker.
        try await Task.detached { [self] () -> Result<Data, Swift.Error> in
            Result { try self.storedMasternodeVotingAddressWithoutSuspending(identityId: identityId) }
        }.value.get()
    }

    /// ``storedMasternodeVotingAddress(identityId:)`` read on the calling
    /// thread, for a caller that must compare the stored key and write
    /// something about it with no suspension point in between. It blocks for
    /// one Keychain read; prefer the async form otherwise.
    ///
    /// - Throws: The same errors as ``storedMasternodeVotingAddress(identityId:)``.
    public func storedMasternodeVotingAddressWithoutSuspending(identityId: Data) throws -> Data {
        var privateKey = try readStoredVotingKey(identityId: identityId)
        defer { privateKey.resetBytes(in: 0..<privateKey.count) }
        return try Self.masternodeVotingAddress(privateKey: privateKey)
    }

    /// The voting private key stored for `identityId`. The caller resets the
    /// returned buffer. The read keeps its status: `retrieveSpecialKey`
    /// returns `nil` for a locked Keychain too, which would read as a key
    /// never stored.
    private func readStoredVotingKey(identityId: Data) throws -> Data {
        switch keychain.readSpecialKey(identityId: identityId, keyType: .voting) {
        case .success(let stored?):
            return stored
        case .success(nil):
            throw Error.votingKeyNotStored(identityIdHex: identityId.toHexString())
        case .failure(.retrieveFailed(let status)):
            throw Error.votingKeyUnreadable(status: status)
        case .failure(let error):
            throw Error.invalidVotingKey(message: error.localizedDescription)
        }
    }

    /// Reads the stored voting key for `identityId` and returns its voting
    /// address and a registry entry holding its own copy of the key. The
    /// read buffer is reset before returning.
    private func prepareStoredVotingKey(
        identityId: Data
    ) throws -> (Data, [AdditionalSigningKeyEntry]) {
        var privateKey = try readStoredVotingKey(identityId: identityId)
        defer { privateKey.resetBytes(in: 0..<privateKey.count) }
        let votingAddress = try Self.masternodeVotingAddress(privateKey: privateKey)
        // The entry copies the key; the signing scope zeroes that copy on exit.
        let entry = AdditionalSigningKeyEntry(publicKey: votingAddress, privateKey: privateKey, isStoredVotingKey: true)
        return (votingAddress, [entry])
    }

    /// The voting address Rust forms from a 32-byte voting private key
    /// (`dash_sdk_masternode_voting_address_from_private_key`): bytes in,
    /// bytes out.
    static func masternodeVotingAddress(privateKey: Data) throws -> Data {
        try MasternodeVotingAddress.of(privateKey: privateKey)
            .mapError { Error.invalidVotingKey(message: $0.message) }
            .get()
    }
}

// MARK: - C-ABI trampolines

/// `SignAsyncCallback` trampoline. Resolves the owning Swift instance
/// from the opaque `ctx` (which holds a `+1`-retained `KeychainSigner`),
/// performs the SwiftData lookup + sign, and invokes the Rust
/// completion synchronously before returning.
///
/// Synchronous completion is fine here — the async-callback model is
/// designed for slow biometric prompts. One Rust sign call is fast enough
/// that dragging a thread back to a Tokio worker via `oneshot` is wasted
/// motion; an SLH-DSA-SHA2-128s signature, the slowest scheme, holds this
/// thread for the length of that one call.
private func keychainSignerSignAsyncTrampoline(
    ctx: UnsafeRawPointer?,
    pubkeyBytes: UnsafePointer<UInt8>?,
    pubkeyLen: UInt,
    keyType: UInt8,
    data: UnsafePointer<UInt8>?,
    dataLen: UInt,
    completionCtx: UnsafeMutableRawPointer?,
    completion: SignCompletionCallback?
) {
    guard let ctx, let completion else { return }
    let signer = Unmanaged<KeychainSigner>.fromOpaque(ctx).takeUnretainedValue()

    let pubkeyData: Data
    if let pubkeyBytes, pubkeyLen > 0 {
        pubkeyData = Data(bytes: pubkeyBytes, count: Int(pubkeyLen))
    } else {
        pubkeyData = Data()
    }
    let dataToSign: Data
    if let data, dataLen > 0 {
        dataToSign = Data(bytes: data, count: Int(dataLen))
    } else {
        dataToSign = Data()
    }

    func reportError(_ message: String, code: Int32 = KeychainSignerCompletionErrorCode.generic) {
        // C strings have to outlive the call. `withCString` does this
        // for us. `code` is the structured DashSDKSignerErrorCode
        // discriminator (dashpay/platform#4060 finding 7).
        message.withCString { errPtr in
            completion(completionCtx, nil, 0, code, errPtr)
        }
    }

    func reportSuccess(_ sig: Data) {
        sig.withUnsafeBytes { sigBuf in
            let base = sigBuf.bindMemory(to: UInt8.self).baseAddress
            completion(completionCtx, base, UInt(sigBuf.count), 0, nil)
        }
    }

    switch signer.signOnDemand(
        publicKey: pubkeyData,
        keyType: keyType,
        data: dataToSign
    ) {
    case .failure(let err):
        // "No stored key" outcomes carry the structured
        // SigningKeyUnavailable code so hosts get the typed
        // PlatformWalletError.signingKeyUnavailable without message
        // sniffing (dashpay/platform#4060 finding 7). The lookup that
        // raises it now lives inside `signOnDemand`, so the mapping is
        // applied here rather than at each call site.
        reportError(
            err.localizedDescription,
            code: keychainSignerCompletionErrorCode(for: err)
        )
    case .success(let sig):
        reportSuccess(sig)
    }
}

private func keychainSignerCanSignTrampoline(
    ctx: UnsafeRawPointer?,
    pubkeyBytes: UnsafePointer<UInt8>?,
    pubkeyLen: UInt,
    keyType: UInt8
) -> Bool {
    guard let ctx else { return false }
    let signer = Unmanaged<KeychainSigner>.fromOpaque(ctx).takeUnretainedValue()
    let pubkey: Data
    if let pubkeyBytes, pubkeyLen > 0 {
        pubkey = Data(bytes: pubkeyBytes, count: Int(pubkeyLen))
    } else {
        pubkey = Data()
    }
    return signer.canSign(publicKey: pubkey, keyType: keyType)
}

/// Vtable destructor — invoked exactly once when the FFI handle is
/// destroyed. No-op now that init uses `passUnretained`: there is
/// no extra retain to balance, and ARC has already deallocated
/// (or is in the process of deallocating) `self` by the time
/// `dash_sdk_signer_destroy` runs from `deinit`. Kept around so
/// the Rust vtable's `destroy` slot is always non-null.
private func keychainSignerDestroyTrampoline(_: UnsafeMutableRawPointer?) {}

/// Mirror of `rs-sdk-ffi`'s `DashSDKSignerErrorCode` — the structured
/// completion-failure discriminator (dashpay/platform#4060 finding 7).
/// Only `generic` and `signingKeyUnavailable` are emitted today.
enum KeychainSignerCompletionErrorCode {
    static let generic: Int32 = 0
    static let signingKeyUnavailable: Int32 = 1
}

/// Classify a `KeychainSigner.Error` for the completion's structured
/// `error_code`: the "no usable key" outcomes (missing row/scalar, a key whose
/// breadcrumb did not sign and that has nothing stored, a keychain entry the
/// identifier no longer resolves, a stored private key Rust found
/// is not the key's or not of its type's size, or a breadcrumb stored for
/// another key type than the one requested) are `signingKeyUnavailable`;
/// everything else, a failed signature (`ffiSignFailed`) included, stays
/// `generic`.
func keychainSignerCompletionErrorCode(for error: KeychainSigner.Error) -> Int32 {
    switch error {
    case .publicKeyNotFound, .privateKeyMissingFromKeychain, .storedPrivateKeyUnusable,
        .breadcrumbKeyTypeDiffers, .noPrivateKeyAfterDerivationFailed:
        return KeychainSignerCompletionErrorCode.signingKeyUnavailable
    default:
        return KeychainSignerCompletionErrorCode.generic
    }
}

extension KeychainSigner.Error {
    /// The case name, for a log line: the associated values can carry a
    /// wallet id, an account or Rust's message, which stay out of the log.
    var diagnosticName: String {
        switch self {
        case .publicKeyNotFound: return "publicKeyNotFound"
        case .privateKeyMissingFromKeychain: return "privateKeyMissingFromKeychain"
        case .ffiSignerCreationFailed: return "ffiSignerCreationFailed"
        case .ffiSignFailed: return "ffiSignFailed"
        case .modelContainerUnavailable: return "modelContainerUnavailable"
        case .platformAddressNotFound: return "platformAddressNotFound"
        case .derivationPathMissing: return "derivationPathMissing"
        case .mnemonicMissing: return "mnemonicMissing"
        case .walletIdInvalidLength: return "walletIdInvalidLength"
        case .signWithMnemonicFailed(let tag): return "signWithMnemonicFailed(tag: \(tag))"
        case .votingKeyNotStored: return "votingKeyNotStored"
        case .votingKeyUnreadable(let status): return "votingKeyUnreadable(status: \(status))"
        case .invalidVotingKey: return "invalidVotingKey"
        case .unsupportedKeyType(let keyType): return "unsupportedKeyType(keyType: \(keyType))"
        case .storedPrivateKeyUnusable: return "storedPrivateKeyUnusable"
        case .derivedKeyNotTheKey: return "derivedKeyNotTheKey"
        case .breadcrumbKeyTypeDiffers(let requested, let stored):
            return "breadcrumbKeyTypeDiffers(requested: \(requested), stored: \(stored))"
        case .noPrivateKeyAfterDerivationFailed(let derivationFailure):
            return "noPrivateKeyAfterDerivationFailed(\(derivationFailure.diagnosticName))"
        }
    }
}
