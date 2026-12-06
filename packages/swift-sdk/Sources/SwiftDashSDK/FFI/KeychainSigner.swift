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
/// 3. It reads the row's `privateKeyKeychainIdentifier`, fetches the
///    32-byte ECDSA scalar from the iOS Keychain via
///    `KeychainManager.retrieveKeyData(identifier:)`.
/// 4. It hands those bytes to `dash_sdk_signer_create_from_private_key`
///    + `dash_sdk_signer_sign` to produce a signature, then immediately
///    destroys the per-call signer and zeroes the local key buffer.
/// 5. The signature is shipped back to Rust through the
///    `SignCompletionCallback`.
///
/// # Why round-trip through `dash_sdk_signer_*` (v1)
///
/// The `swift-sdk/CLAUDE.md` rule forbids *pipelines*
/// (mnemonic → seed → path → derive → sign) on the Swift side, **not**
/// "Swift briefly holds a key for a single sign call." Every signing path
/// — Rust-side, hardware-backed, anywhere — has to materialise the key
/// in process memory at some point. We keep the window narrow:
/// retrieve → sign → zero. v1 reuses the existing
/// `dash_sdk_signer_create_from_private_key` round-trip rather than
/// pulling in a Swift-native secp256k1 dependency just to start; v2 will
/// add `swift-secp256k1` so we can sign without ever building an FFI
/// signer per call.
///
/// TODO(KeychainSigner v2): replace the
/// `dash_sdk_signer_create_from_private_key` + `dash_sdk_signer_sign`
/// + `dash_sdk_signer_destroy` round-trip with a native-Swift
/// `secp256k1` sign, removing one allocation + one `Vec` copy per
/// signature and shrinking the key-material window further.
///
/// # Threading
///
/// `SignAsyncCallback` may fire from any Tokio worker thread. The
/// trampolines run synchronously to completion (the async-callback
/// model is for slow biometric prompts; v1 round-trip is fast enough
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
        private var privateKeyBytes: [UInt8]

        init(publicKey: Data, privateKey: Data) {
            self.publicKey = publicKey
            self.privateKeyBytes = Array(privateKey)
        }

        deinit {
            zeroPrivateKey()
        }

        func sign(data: Data, network: Network) -> Result<Data, KeychainSigner.Error> {
            do {
                return .success(
                    try privateKeyBytes.withUnsafeBufferPointer { buffer in
                        try RawKeySigner.sign(
                            data: data,
                            privateKeyBuffer: buffer,
                            network: network
                        )
                    }
                )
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
        /// the stored voting key is not a usable secp256k1 secret key, so
        /// no voting address could be formed from it.
        case invalidVotingKey(message: String)
        /// The key's type is one this signer cannot produce a signature
        /// for: every path here signs ECDSA secp256k1, so signing an
        /// ML-DSA-65, ML-DSA-65 Hash256, SLH-DSA-SHA2-128s or ML-DSA-65
        /// ECDSA P-384 key with its stored seed would yield a signature of
        /// the wrong scheme, an ECDSA P-384 key is on another curve, and an
        /// ML-KEM key is an encryption key that signs nothing.
        case unsupportedKeyType(keyType: UInt8)

        public var errorDescription: String? {
            switch self {
            case .publicKeyNotFound:
                return "No PersistentPublicKey row matches the supplied public-key bytes."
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
            }
        }
    }

    // MARK: Storage

    private let modelContainer: ModelContainer
    private let keychain: KeychainManager
    /// Network is only used for `dash_sdk_signer_create_from_private_key`,
    /// which uses it for WIF / address derivation but not for signing
    /// itself. Stored here so the trampoline doesn't have to plumb it.
    private let network: Network
    /// Background `ModelContext` pinned to this signer. Created lazily
    /// per-trampoline-call (see `lookupPrivateKey`) — SwiftData
    /// `ModelContext` instances are cheap and let us stay off the
    /// `@MainActor` even though the parent `ModelContainer` was
    /// constructed there.
    private let queue: DispatchQueue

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
    private let mnemonicStorage: WalletStorage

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
    ///   - network: forwarded to `dash_sdk_signer_create_from_private_key`
    ///     for WIF address derivation; does not affect signature output.
    ///   - keychain: defaults to `KeychainManager.shared`.
    ///   - storage: mnemonic source for the resolver-based signing
    ///     paths. Defaults to a fresh `WalletStorage()` — overridable
    ///     for tests.
    public init(
        modelContainer: ModelContainer,
        network: Network = .testnet,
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
    func signWithScopedKey(publicKey: Data, data: Data) -> Result<Data, Error>? {
        queue.sync {
            guard let entry = additionalSigningKeys[publicKey]?.last else {
                return nil
            }
            return entry.sign(data: data, network: network)
        }
    }

    // MARK: key_type dispatch
    //
    // The Rust signer FFI sends one of two payload shapes through the
    // trampoline, distinguished by the `key_type` discriminant byte:
    //
    //   key_type 0…11  → `Signer<IdentityPublicKey>` flow (5,
    //                    ML-DSA-65, 8, SLH-DSA-SHA2-128s, 9, ML-DSA-65
    //                    Hash256, 10, ECDSA P-384, and 11, ML-DSA-65
    //                    ECDSA P-384, are refused up front: nothing
    //                    here signs those schemes or that curve; 6
    //                    and 7, ML-KEM, are refused too: they are
    //                    encryption keys).
    //                    `pubkey_bytes` are the raw IdentityPublicKey
    //                    `data()` bytes (33-byte compressed secp256k1
    //                    for ECDSA, 20-byte hash for ECDSA_HASH160,
    //                    etc.). Look up `PersistentPublicKey` →
    //                    `privateKeyKeychainIdentifier` → Keychain
    //                    bytes. The identity private key IS persisted
    //                    in the Keychain (primary storage).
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

    /// Identity key types no path in this signer signs: ML-DSA-65,
    /// ML-DSA-65 Hash256, SLH-DSA-SHA2-128s, ECDSA P-384 and ML-DSA-65
    /// ECDSA P-384 (every path here signs ECDSA secp256k1) and ML-KEM-768 /
    /// ML-KEM-1024 (encryption keys, which never sign).
    static func refusesKeyType(_ keyType: UInt8) -> Bool {
        switch KeyType(rawValue: keyType) {
        case .mlDsa65?, .mlKem768?, .mlKem1024?, .slhDsaSha2128s?, .mlDsa65Hash256?, .ecdsaP384?,
            .mlDsa65EcdsaP384?:
            return true
        case .ecdsaSecp256k1?, .bls12_381?, .ecdsaHash160?, .bip13ScriptHash?,
            .eddsa25519Hash160?, nil:
            return false
        }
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
            // A stored ML-DSA-65 (either form) or SLH-DSA-SHA2-128s seed
            // (or an ECDSA P-384 scalar, an ML-DSA-65 ECDSA P-384 seed and
            // scalar, or an ML-KEM private key) must never reach the ECDSA
            // secp256k1 signer, whatever key type byte the caller passed.
            // Return before the Keychain fallback below, which would find
            // the same bytes.
            if let row, let rowType = row.keyTypeEnum, Self.refusesKeyType(rowType.rawValue) {
                captured = .failure(.unsupportedKeyType(keyType: rowType.rawValue))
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
            // hasn't landed yet but the keychain item has.
            let pubkeyHex = publicKey.map { String(format: "%02x", $0) }.joined()
            if let keyData = self.keychain.retrieveIdentityPrivateKey(publicKeyHex: pubkeyHex) {
                captured = .success(keyData)
                return
            }

            print(
                "⚠️ KEYCHAIN_SIGNER_PUBLIC_KEY_MISS keyType=\(keyType) requestedBytes=\(pubkeyHex)"
            )
            captured = .failure(.publicKeyNotFound)
        }
        return captured
    }

    /// Whether the mnemonic resolver derive-signs an identity `keyType`.
    ///
    /// Preflight-only. The sign trampoline itself does NOT consult this — it
    /// attempts the resolver unconditionally and lets Rust decide via the
    /// `UNSUPPORTED_KEY_TYPE` tag. But `canSign` has no data to sign and no
    /// data-free way to ask Rust the same question, so it approximates the
    /// resolver's supported set here to stay consistent with sign-time routing:
    /// a breadcrumb-only row (no stored scalar) is only reported signable when
    /// its type is one the resolver handles.
    ///
    /// Delegates the supported-set decision to the resolver's own FFI
    /// predicate `dash_sdk_resolver_supports_key_type`, so this preflight
    /// answer can never drift from the sign path's `UNSUPPORTED_KEY_TYPE`
    /// rejection — both read the one Rust source of truth.
    static func resolverCanDeriveSign(keyType: UInt8) -> Bool {
        dash_sdk_resolver_supports_key_type(keyType)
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
        // Before every lookup: a stored ML-DSA-65 (either form) or
        // SLH-DSA-SHA2-128s seed, an ECDSA P-384 scalar, or an ML-DSA-65
        // ECDSA P-384 seed and scalar (Load Identity and the key detail
        // screen store any private key Rust validates against its public
        // key), would otherwise preflight as signable through the
        // stored-scalar branch, which signs ECDSA secp256k1. ML-KEM keys
        // never sign.
        if Self.refusesKeyType(keyType) {
            return false
        }

        if additionalSigningKey(publicKey: publicKey) != nil {
            return true
        }

        if keyType == Self.platformAddressHashKeyType {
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
            if let row = try? context.fetch(descriptor).first {
                // The caller's key type byte can be wrong (the legacy
                // `canSign(identityPublicKey:)` always passes ECDSA), so the
                // stored row's own type decides too. Return before the
                // Keychain fallback below, which would find the stored seed.
                if let rowType = row.keyTypeEnum, Self.refusesKeyType(rowType.rawValue) {
                    return
                }
                // Stored scalar present (legacy / not-yet-backfilled key).
                // The row's reference alone is not enough: the Keychain
                // item can be gone (a reset Keychain, a restore onto
                // another device), and reporting the key signable would
                // make Rust pick it and fail at sign time while a later
                // key would work. Existence only; the bytes are not read.
                if let identifier = row.privateKeyKeychainIdentifier,
                    self.keychain.hasKeyData(identifier: identifier)
                {
                    found = true
                    return
                }
                // Resolver-derivable: a breadcrumb plus a readable mnemonic are
                // the two inputs `signIdentityKeyOnDemand` needs to derive-sign.
                // Match its `wid.count == 32` precondition so this preflight
                // doesn't report a corrupt-walletId row as signable. The key
                // type must also be one the resolver actually derive-signs — a
                // breadcrumb-only row (no stored scalar) whose type the resolver
                // rejects would pass preflight but fail at sign time with
                // `publicKeyNotFound` (the sign path routes an unsupported type
                // to the — here absent — stored scalar).
                if Self.resolverCanDeriveSign(keyType: keyType),
                    let wid = row.walletId,
                    wid.count == 32,
                    let path = row.identityDerivationPath,
                    !path.isEmpty,
                    self.mnemonicStorage.hasMnemonic(for: wid)
                {
                    found = true
                    return
                }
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
        // Matches `canSign`: every path below signs ECDSA secp256k1, so an
        // ML-DSA-65, ML-DSA-65 Hash256, SLH-DSA-SHA2-128s, ECDSA P-384 or
        // ML-DSA-65 ECDSA P-384 key fails here instead of being signed with
        // the wrong scheme or curve, and an ML-KEM key, which never signs,
        // fails too.
        if Self.refusesKeyType(keyType) {
            return .failure(.unsupportedKeyType(keyType: keyType))
        }

        if let result = signWithScopedKey(publicKey: publicKey, data: data) {
            return result
        }

        if keyType == Self.platformAddressHashKeyType {
            return signPlatformAddressOnDemand(
                addressHash: publicKey,
                keyType: keyType,
                data: data
            )
        }

        switch signIdentityKeyOnDemand(
            publicKey: publicKey,
            keyType: keyType,
            data: data
        ) {
        case .success(let sig)?:
            return .success(sig)
        case .failure(.signWithMnemonicFailed(let tag))?
        where tag == SignWithMnemonicResolverError.unsupportedKeyType.rawValue:
            break
        case .failure(let err)?:
            print("⚠️ IDENTITY_SIGN_FALLBACK resolver-failed: \(err.localizedDescription)")
        case nil:
            print("⚠️ IDENTITY_SIGN_FALLBACK no-breadcrumb")
        }

        let privateKey: Data
        switch lookupIdentityPrivateKey(publicKey: publicKey, keyType: keyType) {
        case .failure(let err):
            return .failure(err)
        case .success(let priv):
            privateKey = priv
        }

        return ffiSign(privateKey: privateKey, data: data)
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
            guard let row = try? context.fetch(descriptor).first else {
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

    /// SwiftData lookup: identity public-key bytes →
    /// `(walletId, identityDerivationPath)` breadcrumb. `nil` when the row
    /// is absent or carries no breadcrumb yet (an un-backfilled key) — the
    /// caller then falls back to the stored scalar. Pinned to the serial
    /// queue + a per-call `ModelContext`, like the platform-address resolver.
    func resolveIdentityKeyContext(
        publicKey: Data
    ) -> (walletId: Data, derivationPath: String)? {
        var resolved: (walletId: Data, derivationPath: String)?
        queue.sync {
            let context = ModelContext(self.modelContainer)
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { row in
                    row.publicKeyData == publicKey
                }
            )
            // No breadcrumb for an ML-DSA-65, ML-DSA-65 Hash256,
            // SLH-DSA-SHA2-128s, ECDSA P-384, ML-DSA-65 ECDSA P-384 or
            // ML-KEM row: the resolver derive-signs ECDSA secp256k1, so the
            // caller falls through to the stored-key lookup, which refuses
            // the key with `unsupportedKeyType`.
            guard let row = try? context.fetch(descriptor).first,
                !(row.keyTypeEnum.map { Self.refusesKeyType($0.rawValue) } ?? false),
                let wid = row.walletId,
                let path = row.identityDerivationPath,
                !path.isEmpty,
                wid.count == 32
            else {
                return
            }
            resolved = (wid, path)
        }
        return resolved
    }

    /// One-shot derive-and-sign for an identity key (not `0xFF`), the
    /// derive-sign-destroy counterpart of [`signPlatformAddressOnDemand`].
    /// Resolves the key's `(walletId, derivationPath)` breadcrumb and signs
    /// via the resolver, passing the on-chain key bytes as the binding so the
    /// FFI rejects (before signing) if the key derived at the path doesn't
    /// reproduce this exact key.
    ///
    /// Returns `nil` when the key carries no breadcrumb yet — the trampoline
    /// then falls back to the stored scalar so an un-backfilled key still
    /// signs. A `.failure` means a breadcrumb was present but the resolver
    /// couldn't sign (mnemonic missing, binding mismatch); the trampoline
    /// logs it and still falls back to the verified stored scalar.
    func signIdentityKeyOnDemand(
        publicKey: Data,
        keyType: UInt8,
        data: Data
    ) -> Result<Data, Error>? {
        guard let ctx = resolveIdentityKeyContext(publicKey: publicKey) else {
            return nil
        }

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

        let rc = ctx.walletId.withUnsafeBytes { walletBytes -> Int32 in
            let walletPtr = walletBytes.bindMemory(to: UInt8.self).baseAddress
            return ctx.derivationPath.withCString { pPtr -> Int32 in
                return data.withUnsafeBytes { dataRaw -> Int32 in
                    return publicKey.withUnsafeBytes { expRaw -> Int32 in
                        return sigBuf.withUnsafeMutableBufferPointer { bufPtr -> Int32 in
                            let dataBase = dataRaw.bindMemory(to: UInt8.self).baseAddress
                            let expBase = expRaw.bindMemory(to: UInt8.self).baseAddress
                            return dash_sdk_sign_with_mnemonic_resolver_and_path(
                                self.mnemonicResolver.handle,
                                walletPtr,
                                pPtr,
                                dataBase,
                                UInt(dataRaw.count),
                                keyType,
                                self.network.ffiValue,
                                expBase,
                                UInt(expRaw.count),
                                bufPtr.baseAddress,
                                UInt(bufPtr.count),
                                &sigLen,
                                &errTag
                            )
                        }
                    }
                }
            }
        }

        guard rc == 0 else {
            if errTag == SignWithMnemonicResolverError.resolverNotFound.rawValue {
                let walletHex = ctx.walletId.map { String(format: "%02x", $0) }.joined()
                return .failure(.mnemonicMissing(walletIdHex: walletHex))
            }
            return .failure(.signWithMnemonicFailed(tag: errTag))
        }

        let signature = Data(sigBuf.prefix(Int(sigLen)))
        return .success(signature)
    }

    /// v1 sign primitive. Delegates to `RawKeySigner.sign` (the shared
    /// create-signer → sign → destroy round-trip; the key copy is zeroed
    /// there), mapping its typed errors onto this signer's error space.
    ///
    /// TODO(KeychainSigner v2): replace `RawKeySigner`'s FFI round-trip
    /// with a native-Swift `secp256k1` invocation once we add the
    /// `swift-secp256k1` SPM dep.
    fileprivate func ffiSign(
        privateKey: Data,
        data: Data
    ) -> Result<Data, Error> {
        do {
            return .success(
                try RawKeySigner.sign(data: data, privateKey: privateKey, network: self.network))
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

    // MARK: - Signer protocol conformance (legacy)

    public func canSign(identityPublicKey: Data) -> Bool {
        canSign(publicKey: identityPublicKey, keyType: KeyType.ecdsaSecp256k1.rawValue)
    }
}

// MARK: - Masternode voting key

extension KeychainSigner {
    /// Makes the voting key stored for a loaded masternode or evonode
    /// identity signable for the duration of `body`, and hands `body` the
    /// masternode's 20-byte voting address.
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
    ///   bytes are not a secret key, and whatever `body` throws.
    public func withStoredMasternodeVotingKey<T: Sendable>(
        identityId: Data,
        isolation: isolated (any Actor)? = #isolation,
        perform body: (_ votingAddress: Data) async throws -> T
    ) async throws -> T {
        // Read the key and build the registry entry on a worker:
        // `SecItemCopyMatching` is synchronous and the caller is often the
        // main actor. Only the voting address and the entry come back, so
        // no copy of the read buffer stays in this frame through the vote.
        // The read keeps its status: `retrieveSpecialKey` returns `nil` for
        // a locked Keychain too, which would read as a key never stored.
        let prepared = await Task.detached { [self] () -> Result<(Data, [AdditionalSigningKeyEntry]), Swift.Error> in
            Result { try self.prepareStoredVotingKey(identityId: identityId) }
        }.value
        let (votingAddress, entries) = try prepared.get()
        return try await withAdditionalSigningKeys(entries, isolation: isolation) {
            try await body(votingAddress)
        }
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
        let entries = makeAdditionalSigningKeyEntries([
            (publicKey: votingAddress, privateKey: privateKey),
        ])
        return (votingAddress, entries)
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
/// designed for slow biometric prompts. v1 sign is fast enough that
/// dragging a thread back to a Tokio worker via `oneshot` is wasted
/// motion.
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
/// `error_code`: the "no stored key" outcomes — missing row/scalar or a
/// keychain entry the identifier no longer resolves — are
/// `signingKeyUnavailable`; everything else stays `generic`.
func keychainSignerCompletionErrorCode(for error: KeychainSigner.Error) -> Int32 {
    switch error {
    case .publicKeyNotFound, .privateKeyMissingFromKeychain:
        return KeychainSignerCompletionErrorCode.signingKeyUnavailable
    default:
        return KeychainSignerCompletionErrorCode.generic
    }
}
