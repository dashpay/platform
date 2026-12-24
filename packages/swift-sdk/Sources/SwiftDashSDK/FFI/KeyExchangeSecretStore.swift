import DashSDKFFI
import Foundation
import Security

// MARK: - Wrapping key storage

/// What a store answers when Rust reads a wallet's key exchange wrapping key.
public enum KeyExchangeWrappingKeyRead: Equatable, Sendable {
    /// The key: 32 bytes.
    case found(Data)
    /// The store holds no key for the wallet. Rust makes one and has the
    /// store keep it.
    case notFound
    /// The store cannot be read now (a locked device). Rust wraps and
    /// unwraps nothing, and leaves the exchanges it would keep for a later
    /// sync.
    case locked
    /// Any other failure of the store. Rust ends the call with an error.
    case failed
}

/// What a store answers when Rust has it keep a new wrapping key.
public enum KeyExchangeWrappingKeyWrite: Equatable, Sendable {
    /// The store keeps the key.
    case stored
    /// The store cannot be written now (a locked device). The key was not
    /// kept, and Rust wraps nothing with it.
    case locked
    /// Any other failure. The key was not kept, and Rust wraps nothing with
    /// it.
    case failed
}

/// Where a wallet's key exchange wrapping key is kept: the one random 32-byte
/// key the secrets of the wallet's key exchanges are wrapped under. Rust makes
/// the key and does the wrapping; a store only keeps the bytes and gives them
/// back. The key is never derived from the mnemonic.
///
/// Both calls are synchronous and may arrive on any thread, for different
/// wallets at once.
public protocol KeyExchangeWrappingKeyStorage: AnyObject, Sendable {
    func readWrappingKey(walletId: Data) -> KeyExchangeWrappingKeyRead
    func storeWrappingKey(_ key: Data, walletId: Data) -> KeyExchangeWrappingKeyWrite
}

/// The Keychain as the store of key exchange wrapping keys: one generic
/// password item per wallet at `wallet.keyexchange.wrappingkey.<hex-walletId>`,
/// under the service the mnemonic is filed under, readable only while the
/// device is unlocked and never synced or restored to another device
/// (`kSecAttrAccessibleWhenUnlockedThisDeviceOnly`).
///
/// A wrapping key lost with the device is not a lost exchange: Rust reads the
/// exchange's entry again and opens it with the seed.
public final class KeychainKeyExchangeWrappingKeyStorage: KeyExchangeWrappingKeyStorage {
    private let keychainService: String

    public init() {
        self.keychainService = WalletStorage.keychainService
    }

    /// A storage that files its items under `keychainService`, so a test can
    /// write real Keychain items without touching the app's.
    init(keychainService: String) {
        self.keychainService = keychainService
    }

    private func account(for walletId: Data) -> String {
        let hex = walletId.map { String(format: "%02x", $0) }.joined()
        return "wallet.keyexchange.wrappingkey.\(hex)"
    }

    public func readWrappingKey(walletId: Data) -> KeyExchangeWrappingKeyRead {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account(for: walletId),
            kSecReturnData as String: true
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let key = result as? Data else { return .failed }
            return .found(key)
        case errSecItemNotFound:
            return .notFound
        case errSecInteractionNotAllowed:
            return .locked
        default:
            return .failed
        }
    }

    /// Adds the item and never replaces one: Rust asks for a new key to be
    /// kept only after a read answered that there is none, so an item already
    /// there was written by another caller since, and overwriting it would
    /// drop the key that caller wraps with.
    public func storeWrappingKey(_ key: Data, walletId: Data) -> KeyExchangeWrappingKeyWrite {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account(for: walletId),
            kSecValueData as String: key,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        ]
        switch SecItemAdd(query as CFDictionary, nil) {
        case errSecSuccess:
            return .stored
        case errSecInteractionNotAllowed:
            return .locked
        default:
            return .failed
        }
    }

    /// Delete the wallet's wrapping key. `PlatformWalletManager.deleteWallet`
    /// calls this for the default storage. Idempotent.
    public func deleteWrappingKey(walletId: Data) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account(for: walletId)
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw WalletStorageError.keychainError(status)
        }
    }
}

// MARK: - KeyExchangeSecretStore

/// Swift bridge backing the Rust-side `KeyExchangeSecretStoreHandle`: the
/// host's secure store for a wallet's key exchange wrapping key, which the
/// key exchange sync and send ask through two callbacks.
///
/// # Lifetime contract
///
/// As `MnemonicResolver`: the Rust handle does not retain `self`
/// (`Unmanaged.passUnretained`), so the owner keeps the instance alive for
/// any FFI call that captured `handle`. `deinit` destroys the Rust handle.
public final class KeyExchangeSecretStore: @unchecked Sendable {
    /// Owned for the lifetime of this object. The caller keeps `self` alive
    /// for the duration of any FFI call that captured the handle.
    public var handle: OpaquePointer? { handlePtr }

    private let storage: KeyExchangeWrappingKeyStorage
    private var handlePtr: OpaquePointer?

    /// - Parameter storage: where the wrapping keys are kept. Defaults to the
    ///   Keychain.
    public init(storage: KeyExchangeWrappingKeyStorage = KeychainKeyExchangeWrappingKeyStorage()) {
        self.storage = storage
        let vtable = KeyExchangeSecretStoreVTable(
            context: Unmanaged.passUnretained(self).toOpaque(),
            read_wrapping_key: keyExchangeSecretStoreReadTrampoline,
            write_wrapping_key: keyExchangeSecretStoreWriteTrampoline,
            release: nil
        )
        self.handlePtr = dash_sdk_key_exchange_secret_store_create(vtable)
        precondition(
            handlePtr != nil,
            "dash_sdk_key_exchange_secret_store_create returned NULL"
        )
    }

    deinit {
        if let handlePtr {
            dash_sdk_key_exchange_secret_store_destroy(handlePtr)
        }
    }

    /// Trampoline-callable internals.
    fileprivate func read(walletId: Data, outKey: UnsafeMutablePointer<UInt8>) -> UInt8 {
        switch storage.readWrappingKey(walletId: walletId) {
        case .found(let key):
            // Rust reads exactly 32 bytes from `outKey`: anything else is a
            // store that did not give the key.
            guard key.count == keyExchangeWrappingKeyLength else {
                return UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED)
            }
            key.copyBytes(to: outKey, count: keyExchangeWrappingKeyLength)
            return UInt8(KEY_EXCHANGE_SECRET_STORE_FOUND)
        case .notFound:
            return UInt8(KEY_EXCHANGE_SECRET_STORE_NOT_FOUND)
        case .locked:
            return UInt8(KEY_EXCHANGE_SECRET_STORE_LOCKED)
        case .failed:
            return UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED)
        }
    }

    fileprivate func write(walletId: Data, key: Data) -> UInt8 {
        switch storage.storeWrappingKey(key, walletId: walletId) {
        case .stored:
            return UInt8(KEY_EXCHANGE_SECRET_STORE_STORED)
        case .locked:
            return UInt8(KEY_EXCHANGE_SECRET_STORE_LOCKED)
        case .failed:
            return UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED)
        }
    }
}

/// The length of a wallet id and of a wrapping key, as the callbacks'
/// contract fixes them.
private let keyExchangeWrappingKeyLength = 32

/// `read_wrapping_key`: copies the wallet's key into `outKey`. A null pointer
/// is a failure of the store, never a key.
func keyExchangeSecretStoreReadTrampoline(
    context: UnsafeMutableRawPointer?,
    walletId: UnsafePointer<UInt8>?,
    outKey: UnsafeMutablePointer<UInt8>?
) -> UInt8 {
    guard let context, let walletId, let outKey else {
        return UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED)
    }
    let store = Unmanaged<KeyExchangeSecretStore>.fromOpaque(context).takeUnretainedValue()
    return store.read(
        walletId: Data(bytes: walletId, count: keyExchangeWrappingKeyLength),
        outKey: outKey
    )
}

/// `write_wrapping_key`: has the store keep a copy of `key`.
func keyExchangeSecretStoreWriteTrampoline(
    context: UnsafeMutableRawPointer?,
    walletId: UnsafePointer<UInt8>?,
    key: UnsafePointer<UInt8>?
) -> UInt8 {
    guard let context, let walletId, let key else {
        return UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED)
    }
    let store = Unmanaged<KeyExchangeSecretStore>.fromOpaque(context).takeUnretainedValue()
    return store.write(
        walletId: Data(bytes: walletId, count: keyExchangeWrappingKeyLength),
        key: Data(bytes: key, count: keyExchangeWrappingKeyLength)
    )
}
