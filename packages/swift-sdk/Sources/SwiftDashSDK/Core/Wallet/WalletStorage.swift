import Foundation
import LocalAuthentication
import Security

// MARK: - Wallet Storage

/// Keychain-backed storage for wallet secrets.
///
/// The type used to carry three legacy storage modes — a
/// PIN-encrypted seed at `wallet.seed`, a single-wallet mnemonic at
/// `wallet.mnemonic`, and a PIN hash at `wallet.pin`. None of those
/// had live callers, the PIN flow was never surfaced in the UI, and
/// mixing single-wallet and per-wallet storage in the same type
/// muddied the data model. They've all been removed; the
/// [`cleanupLegacyItems`](x-source-tag://cleanupLegacyItems) helper
/// wipes any residue from prior installs.
///
/// Current responsibilities:
///
/// * Per-wallet mnemonic storage at
///   `wallet.mnemonic.<64-char-hex-walletId>`.
/// * Per-wallet BIP-39 passphrase (the "25th word") at
///   `wallet.passphrase.<64-char-hex-walletId>`, for a wallet created with
///   one. The mnemonic item of such a wallet carries a flag, so a wallet
///   whose passphrase item went missing is told apart from a wallet that
///   never had one: see `retrievePassphraseUTF8Bytes(for:)`.
/// * Per-wallet user-facing metadata (display name + free-form
///   description) at `wallet.metadata.<64-char-hex-walletId>`,
///   carried as a JSON-encoded `WalletKeychainMetadata` blob so the
///   orphan-mnemonic recovery flow can repopulate the SwiftData row
///   with the original name/description after a reinstall.
/// * Enumeration of stored wallet ids (used by the orphan-mnemonic
///   recovery flow in `ContentView`).
/// * Biometric-protected seed stash at `wallet.biometric` — not yet
///   wired to a caller but kept because it's a different category
///   (hardware-protected rather than a legacy PIN construct).
/// * Host-held mnemonics: for a host wallet that keeps the mnemonic in its
///   own encrypted store, the phrase is held in this process's memory
///   instead of a Keychain item. Only `PlatformWalletManager` holds one
///   (`createWallet(holdMnemonic: true)`, `unlockWallet(_:mnemonic:)`).
///   Every mnemonic read finds a held phrase first, without touching the
///   Keychain. See "Host-held mnemonics" below.
///
/// What the mnemonic's protection actually is: the items are
/// `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` with no
/// `SecAccessControl` on the read path, and the biometric stash above is
/// unused. So "user present" means "device unlocked": any code in the
/// process can drive the mnemonic resolver while the device is unlocked.
/// Android's default auth-gated Keystore policy is stricter. Each
/// resolver-backed operation rebuilds the full BIP-39 seed and master
/// xprv inside the FFI crate's Rust and wipes them afterwards, so the gain
/// over a resident wallet is a short per-operation window, not "the seed
/// never enters memory".
public class WalletStorage {
    /// Unified keychain service name for the app. Everything the
    /// SDK writes — per-wallet mnemonics (here), identity private
    /// keys, special keys (in `KeychainManager`) — is filed under
    /// this single service so the keychain explorer + future
    /// cross-item queries see one namespace. Legacy services are
    /// scrubbed on launch by `cleanupLegacyItems`.
    public static let keychainService =
        ProcessInfo.processInfo.environment["DASH_KEYCHAIN_SERVICE"]
        ?? "org.dashfoundation.wallet"

    /// The service this instance files its items under:
    /// `Self.keychainService`, the one external callers should reach for,
    /// unless a test gave the instance a service of its own.
    private let keychainService: String
    /// Base account string used to build per-wallet mnemonic
    /// accounts via `perWalletMnemonicAccount(for:)`. The legacy
    /// single-mnemonic row at the bare `"wallet.mnemonic"` account
    /// is no longer stored — see `cleanupLegacyItems`.
    private let mnemonicKeychainAccount = "wallet.mnemonic"
    /// Base account string used to build per-wallet metadata
    /// accounts via `perWalletMetadataAccount(for:)`. Read by the
    /// orphan-mnemonic recovery flow so reinstalls can restore the
    /// user-facing wallet name and description from the keychain
    /// even though SwiftData was wiped.
    public static let metadataAccountPrefix = "wallet.metadata"
    private let biometricKeychainAccount = "wallet.biometric"
    /// Base account string of the per-wallet BIP-39 passphrase items, built
    /// by `perWalletPassphraseAccount(for:)`.
    private let passphraseKeychainAccount = "wallet.passphrase"
    /// Prefix of `kSecAttrGeneric` on the mnemonic item of a wallet that has
    /// a BIP-39 passphrase; a random value written with the pair follows it.
    /// The passphrase item carries the same attribute, and the two are a
    /// pair only while they are equal. An attribute, not a secret: it is
    /// readable without materializing the mnemonic.
    private static let passphraseFlag = Data("bip39-passphrase:".utf8)

    /// The mnemonic item's link to its passphrase item, from the mnemonic
    /// item's attributes: `nil` for a wallet stored without a passphrase.
    private static func passphraseLink(ofMnemonic attributes: [String: Any]) -> Data? {
        guard let generic = attributes[kSecAttrGeneric as String] as? Data,
            generic.starts(with: passphraseFlag.dropLast())
        else {
            return nil
        }
        return generic
    }

    /// `true` for the storage `holdMnemonicOnceVerified` shows Rust: it
    /// answers with its held phrase and never reads the Keychain, so the check
    /// sees that phrase and nothing else.
    private let heldOnly: Bool

    public init() {
        self.keychainService = Self.keychainService
        self.heldOnly = false
    }

    /// A storage that files its items under `keychainService`, so a test can
    /// write real Keychain items without touching the app's.
    init(keychainService: String) {
        self.keychainService = keychainService
        self.heldOnly = false
    }

    private init(keychainService: String, heldOnly: Bool) {
        self.keychainService = keychainService
        self.heldOnly = heldOnly
    }

    // MARK: - Per-Wallet Mnemonic Storage
    //
    // Multi-wallet variant keyed by the 32-byte walletId. Stores each
    // mnemonic at account `wallet.mnemonic.<hex-walletId>` so any
    // number of wallets can coexist.

    private func perWalletMnemonicAccount(for walletId: Data) -> String {
        let hex = walletId.map { String(format: "%02x", $0) }.joined()
        return "\(mnemonicKeychainAccount).\(hex)"
    }

    /// Store a mnemonic keyed by wallet id, for a wallet without a BIP-39
    /// passphrase. A wallet that has one is stored with
    /// `storeMnemonic(_:passphrase:for:)`.
    ///
    /// A passphrase item left under this id is deleted once the mnemonic is
    /// written. If that deletion fails, the leftover passphrase is beside a
    /// mnemonic that does not claim it, which resolves to an error and never
    /// to that passphrase.
    public func storeMnemonic(_ mnemonic: String, for walletId: Data) throws {
        try replaceItem(
            account: perWalletMnemonicAccount(for: walletId),
            data: Data(mnemonic.utf8),
            generic: nil
        )
        try deletePassphrase(for: walletId)
    }

    /// Delete-then-add of one item, so its dates and its
    /// `kSecAttrAccessible` value are rewritten on every store. `generic`
    /// is the item's `kSecAttrGeneric` attribute, absent when `nil`.
    private func replaceItem(account: String, data: Data, generic: Data?) throws {
        let deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account
        ]
        let deleteStatus = SecItemDelete(deleteQuery as CFDictionary)
        guard deleteStatus == errSecSuccess || deleteStatus == errSecItemNotFound else {
            throw WalletStorageError.keychainError(deleteStatus)
        }

        var addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        ]
        if let generic {
            addQuery[kSecAttrGeneric as String] = generic
        }
        let status = SecItemAdd(addQuery as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
    }

    /// Attributes of the item at `account`, without its data: `nil` when the
    /// Keychain answers that there is no such item, a throw for any other
    /// failure.
    private func itemAttributes(account: String) throws -> [String: Any]? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnAttributes as String: true
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess, let attributes = result as? [String: Any] else {
            throw WalletStorageError.keychainError(status == errSecSuccess ? errSecDecode : status)
        }
        return attributes
    }

    /// The identity stamp of an item with `attributes`: its creation and
    /// modification dates, which change whenever the item is written.
    private static func stamp(of attributes: [String: Any]) -> String? {
        guard let modified = attributes[kSecAttrModificationDate as String] as? Date else {
            return nil
        }
        let created = attributes[kSecAttrCreationDate as String] as? Date ?? modified
        // Millisecond precision; both dates so delete-then-add and in-place
        // update are each guaranteed to change the stamp.
        return "c\(Int64(created.timeIntervalSince1970 * 1000))"
            + "-m\(Int64(modified.timeIntervalSince1970 * 1000))"
    }

    /// Retrieve the mnemonic UTF-8 bytes keyed by wallet id.
    ///
    /// Returning raw bytes lets security-sensitive call sites avoid
    /// materializing a Swift `String` unless they truly need one.
    public func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
        // A held phrase is read from memory and comes first, so a wallet
        // that has both reads the held one, and no device-lock state can
        // deny it.
        if let held = Self.held.mnemonic(heldKey(for: walletId)) {
            guard !held.isEmpty else { throw WalletStorageError.mnemonicNotFound }
            return held
        }
        if heldOnly { throw WalletStorageError.mnemonicNotFound }
        let account = perWalletMnemonicAccount(for: walletId)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true
        ]

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)

        if status == errSecItemNotFound {
            throw WalletStorageError.mnemonicNotFound
        }
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
        guard let data = result as? Data, !data.isEmpty else {
            throw WalletStorageError.mnemonicNotFound
        }
        return data
    }

    /// Retrieve a mnemonic keyed by wallet id.
    public func retrieveMnemonic(for walletId: Data) throws -> String {
        let data = try retrieveMnemonicUTF8Bytes(for: walletId)
        guard let mnemonic = String(data: data, encoding: .utf8), !mnemonic.isEmpty else {
            throw WalletStorageError.mnemonicNotFound
        }
        return mnemonic
    }

    /// Three-way answer to "can this wallet's mnemonic be read right now?".
    ///
    /// [`hasMnemonic(for:)`] collapses the last two cases into `false`, which
    /// is fine where the question is "is this watch-only?" but wrong wherever
    /// the caller has to decide between giving up and trying again later.
    public enum MnemonicAvailability: Sendable, Equatable {
        /// The item exists and its attributes were readable, or the host
        /// holds the mnemonic in memory (`holdsMnemonic(for:)`).
        case present
        /// The Keychain answered definitively that there is no such item —
        /// a genuine watch-only wallet.
        case absent
        /// The lookup failed for another reason: the device is locked, access
        /// was denied, the daemon was unavailable. Says nothing about whether
        /// a mnemonic exists, so callers should retry rather than conclude.
        case unavailable(OSStatus)
    }

    /// Whether the wallet's mnemonic is readable, keeping "no such item" apart
    /// from "could not tell". Attribute-only; no secret is materialized.
    public func mnemonicAvailability(for walletId: Data) -> MnemonicAvailability {
        if holdsMnemonic(for: walletId) { return .present }
        if heldOnly { return .absent }
        let account = perWalletMnemonicAccount(for: walletId)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnAttributes as String: true
        ]
        var result: AnyObject?
        switch SecItemCopyMatching(query as CFDictionary, &result) {
        case errSecSuccess: return .present
        case errSecItemNotFound: return .absent
        case let status: return .unavailable(status)
        }
    }

    /// Cheap existence check used by signer preflight paths.
    ///
    /// Unlike `retrieveMnemonic(...)`, this does not materialize the
    /// mnemonic bytes into Swift heap objects.
    ///
    /// Answers `false` both for "no such item" and for "could not tell",
    /// which is what a preflight wants. A caller that has to choose between
    /// giving up and retrying needs `mnemonicAvailability(for:)` instead.
    public func hasMnemonic(for walletId: Data) -> Bool {
        mnemonicAvailability(for: walletId) == .present
    }

    /// Attribute-only identity stamp of the wallet's mnemonic Keychain
    /// item, or `nil` when no item exists (or attributes are unreadable).
    ///
    /// Built from the item's creation + modification dates, which change
    /// whenever the item is written: `storeMnemonic` is delete-then-add
    /// (fresh dates every call) and any in-place `SecItemUpdate` bumps
    /// the modification date. The seed-binding verification cache binds
    /// its marker to this stamp so a rewritten or re-created mnemonic
    /// item invalidates the cached verification and forces a full
    /// re-verify — without this, a marker verified against an older
    /// mnemonic would keep passing after the item changed.
    ///
    /// Like `hasMnemonic`, this queries attributes only — the secret is
    /// never materialized.
    ///
    /// For a held mnemonic it is the stamp of the hold instead: a random
    /// value drawn on every `holdMnemonic`, so a marker cached for one held
    /// phrase (in this process or a previous one) never matches another.
    public func mnemonicKeychainStamp(for walletId: Data) -> String? {
        if let stamp = Self.held.stamp(heldKey(for: walletId)) { return stamp }
        if heldOnly { return nil }
        let account = perWalletMnemonicAccount(for: walletId)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnAttributes as String: true
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let attrs = result as? [String: Any] else {
            return nil
        }
        return Self.stamp(of: attrs)
    }

    /// Delete every copy of the mnemonic keyed by wallet id: the Keychain item
    /// and a held one. Idempotent.
    public func deleteMnemonic(for walletId: Data) throws {
        forgetHeldMnemonic(for: walletId)
        let account = perWalletMnemonicAccount(for: walletId)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw WalletStorageError.keychainError(status)
        }
    }

    // MARK: - Per-Wallet BIP-39 Passphrase Storage
    //
    // A wallet created with a BIP-39 passphrase (the "25th word") needs it
    // beside the mnemonic for every derivation: it is part of the seed. It
    // has its own item at `wallet.passphrase.<hex-walletId>`, and the
    // wallet's mnemonic item is flagged. Rust reads it through the
    // `MnemonicResolver`'s passphrase callback.

    private func perWalletPassphraseAccount(for walletId: Data) -> String {
        let hex = walletId.map { String(format: "%02x", $0) }.joined()
        return "\(passphraseKeychainAccount).\(hex)"
    }

    /// Store the mnemonic and the BIP-39 passphrase of a wallet created with
    /// one, keyed by wallet id: the id `Mnemonic.walletId(for:passphrase:network:)`
    /// gives for the two.
    ///
    /// The passphrase is stored as typed (BIP-39's normalization is applied
    /// in Rust while deriving). Which passphrases a wallet may have is Rust's
    /// rule, applied where the wallet is created; nothing is judged here.
    ///
    /// Both items are written with the same fresh random link (their
    /// `kSecAttrGeneric`), the passphrase first. They are a pair only while
    /// the links are equal, so a store that stops between the two writes
    /// leaves nothing that resolves: a passphrase without a mnemonic, or one
    /// beside an older mnemonic that carries no link or another one. The
    /// wallet then fails closed until it is stored again. An empty passphrase
    /// is no passphrase: the mnemonic is stored without a link and the
    /// passphrase item deleted.
    ///
    /// `seedKeychainStamp(for:)` reads the link too: Keychain dates can be
    /// whole seconds, so they alone would not tell two writes in the same
    /// second apart.
    public func storeMnemonic(_ mnemonic: String, passphrase: String, for walletId: Data) throws {
        guard !passphrase.isEmpty else {
            try storeMnemonic(mnemonic, for: walletId)
            return
        }
        let link = Self.passphraseFlag + Data(UUID().uuidString.utf8)
        try replaceItem(
            account: perWalletPassphraseAccount(for: walletId),
            data: Data(passphrase.utf8),
            generic: link
        )
        try replaceItem(
            account: perWalletMnemonicAccount(for: walletId),
            data: Data(mnemonic.utf8),
            generic: link
        )
    }

    /// The UTF-8 bytes of the wallet's BIP-39 passphrase, or `nil` when the
    /// wallet has none.
    ///
    /// `nil` is an answer, not a failure: the wallet's mnemonic item is not
    /// flagged and there is no passphrase item, which is also the state of
    /// every wallet stored before passphrases existed. Everything else that
    /// is not "here are the bytes" throws, because deriving without a
    /// passphrase the wallet has yields the keys of another wallet:
    ///
    /// - the mnemonic item has a link and the passphrase item is missing:
    ///   `keychainError(errSecItemNotFound)`;
    /// - there is a passphrase item and the mnemonic item has no link or
    ///   another one (a store that stopped half way):
    ///   `keychainError(errSecDecode)`. The passphrase is the wallet's only
    ///   when the mnemonic item's link names it;
    /// - the wallet has no mnemonic item: `mnemonicNotFound`;
    /// - either read failed (device locked, access denied): `keychainError`.
    ///
    /// Bytes rather than a `String` so the resolver can hand them to Rust and
    /// wipe its copy without a Swift string of the secret existing.
    ///
    /// For a held mnemonic the answer is the held entry's alone: its
    /// passphrase when one was held with it, otherwise `nil`. A Keychain
    /// passphrase item is never read then, so a held phrase is never paired
    /// with a stored passphrase.
    public func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? {
        if let held = Self.held.passphrase(heldKey(for: walletId)) {
            return held.passphrase
        }
        if heldOnly { throw WalletStorageError.mnemonicNotFound }
        // Whether the wallet has a passphrase, and which one, is the
        // mnemonic item's link to say; the passphrase item alone proves
        // nothing.
        guard let mnemonicAttributes = try itemAttributes(
            account: perWalletMnemonicAccount(for: walletId)
        ) else {
            throw WalletStorageError.mnemonicNotFound
        }
        let link = Self.passphraseLink(ofMnemonic: mnemonicAttributes)

        // Data and attributes in one read, so the bytes returned are those
        // of the item whose link was compared.
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: perWalletPassphraseAccount(for: walletId),
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnAttributes as String: true,
            kSecReturnData as String: true
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            guard link == nil else {
                throw WalletStorageError.keychainError(errSecItemNotFound)
            }
            return nil
        }
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
        let item = result as? [String: Any]
        var data = item?[kSecValueData as String] as? Data ?? Data()
        // An item this type wrote is never empty, so an empty or unreadable
        // one is a failed read, not "no passphrase". Neither is a passphrase
        // the mnemonic item does not name.
        guard let link, item?[kSecAttrGeneric as String] as? Data == link, !data.isEmpty else {
            data.resetBytes(in: 0..<data.count)
            throw WalletStorageError.keychainError(errSecDecode)
        }
        return data
    }

    /// Delete the wallet's BIP-39 passphrase item. Idempotent.
    ///
    /// The mnemonic item keeps its flag, so a wallet that had a passphrase
    /// stops resolving until its mnemonic is deleted or stored again.
    public func deletePassphrase(for walletId: Data) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: perWalletPassphraseAccount(for: walletId)
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw WalletStorageError.keychainError(status)
        }
    }

    /// Attribute-only identity stamp of everything the wallet's seed is made
    /// of in the Keychain: the mnemonic item and, when there is one, the
    /// BIP-39 passphrase item. The seed-binding verification cache binds its
    /// marker to this stamp, so a rewrite of either item forces a full
    /// re-verify.
    ///
    /// Without a passphrase item it is exactly `mnemonicKeychainStamp(for:)`,
    /// so the markers of wallets verified before passphrases existed stay
    /// valid. With one, the passphrase item's dates and the random link of
    /// the pair's last write are appended: storing, replacing or deleting the
    /// passphrase changes the stamp even within one second, and a wallet with
    /// a passphrase never shares a stamp with one without.
    ///
    /// `nil` when there is no mnemonic item, when the state of either item
    /// could not be read, or when the two are not a pair: a mnemonic with a
    /// link and no passphrase item, or a passphrase item whose link is not
    /// the mnemonic's. Rust then runs the full check and caches nothing.
    ///
    /// For a held mnemonic it is the hold's stamp (`mnemonicKeychainStamp`):
    /// the held entry carries its passphrase, so one stamp covers both, and a
    /// new hold of either draws a new one.
    public func seedKeychainStamp(for walletId: Data) -> String? {
        if let stamp = Self.held.stamp(heldKey(for: walletId)) { return stamp }
        if heldOnly { return nil }
        let mnemonicAttributes: [String: Any]?
        let passphraseAttributes: [String: Any]?
        do {
            mnemonicAttributes = try itemAttributes(
                account: perWalletMnemonicAccount(for: walletId)
            )
            passphraseAttributes = try itemAttributes(
                account: perWalletPassphraseAccount(for: walletId)
            )
        } catch {
            return nil
        }
        guard let mnemonicAttributes, let mnemonicStamp = Self.stamp(of: mnemonicAttributes) else {
            return nil
        }
        let link = Self.passphraseLink(ofMnemonic: mnemonicAttributes)
        guard let passphraseAttributes else {
            return link == nil ? mnemonicStamp : nil
        }
        guard let link,
            passphraseAttributes[kSecAttrGeneric as String] as? Data == link,
            let passphraseStamp = Self.stamp(of: passphraseAttributes)
        else {
            return nil
        }
        let linkHex = link.dropFirst(Self.passphraseFlag.count)
            .map { String(format: "%02x", $0) }.joined()
        return "\(mnemonicStamp)+p\(passphraseStamp)-g\(linkHex)"
    }

    /// Enumerate all wallet ids with a stored mnemonic.
    ///
    /// Reads every `kSecClassGenericPassword` entry under
    /// `org.dash.wallet`, keeps those whose account starts with
    /// `wallet.mnemonic.` followed by a 64-character lowercase hex
    /// string, and decodes the suffix back into 32-byte wallet ids.
    /// Returns an empty array if the keychain has none.
    ///
    /// Stored mnemonics only: a mnemonic the host only holds in memory is not
    /// listed. The list drives orphan detection of stored items, and a held
    /// phrase is not one.
    public func listWalletIdsWithMnemonic() throws -> [Data] {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return []
        }
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
        guard let items = result as? [[String: Any]] else { return [] }

        let prefix = "\(mnemonicKeychainAccount)."
        var walletIds: [Data] = []
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String,
                  account.hasPrefix(prefix) else { continue }
            let hex = String(account.dropFirst(prefix.count))
            guard hex.count == 64, let walletId = Self.dataFromHex(hex) else { continue }
            walletIds.append(walletId)
        }
        return walletIds
    }

    // MARK: - Host-held mnemonics
    //
    // A host wallet that keeps the mnemonic in its own encrypted store can
    // leave it out of the Keychain: the phrase is then held here, in memory,
    // for this process only, and handed over again after each start
    // (`PlatformWalletManager.unlockWallet(_:mnemonic:)`). Nothing in this
    // section reads or writes the Keychain.
    //
    // Holding is the manager's alone: the hold methods are internal. Every
    // resolver reads a held phrase before the Keychain, so a phrase held here
    // is the one every signing call for the wallet derives from. The manager
    // holds only a phrase Rust has shown is the wallet's: the one its id was
    // derived from (`createWallet(holdMnemonic: true)`) or one that passed
    // the seed-binding check (`unlockWallet`). A public hold would let any
    // caller put an unchecked phrase there. Forgetting and asking whether a
    // phrase is held stay public, since neither can introduce a phrase.
    //
    // `WalletStorage` instances are made ad hoc all over the SDK (every
    // `MnemonicResolver()` makes one), so the held phrases live in one
    // process-wide store, keyed by the instance's Keychain service and the
    // wallet id: every instance of a service sees the same held phrases, and
    // a test storage with a service of its own sees only its own.
    //
    // So a held phrase belongs to the process and the wallet id, not to one
    // manager: every manager that loads the wallet reads it, and the first
    // of them to shut down, lock or delete the wallet forgets it for all;
    // the others then need `unlockWallet` again. A wallet id is tied to its
    // network and a host runs one manager per network, so in practice one
    // manager holds a given wallet's phrase. On deinit, a manager forgets
    // only the holds it made that are still current.

    /// Identifies one hold in its original storage namespace.
    struct HeldMnemonicToken: Sendable {
        fileprivate let key: String
        fileprivate let stamp: String

        func forgetIfCurrent() {
            WalletStorage.held.forget(key, matching: stamp)
        }
    }

    /// The key of `walletId`'s held phrase for this instance's service.
    private func heldKey(for walletId: Data) -> String {
        let hex = walletId.map { String(format: "%02x", $0) }.joined()
        return "\(keychainService)\n\(hex)"
    }

    /// Hold `mnemonic` and its BIP-39 `passphrase` in memory for `walletId`,
    /// replacing and wiping the previous entry. An empty passphrase means
    /// no passphrase. Returns a token for this specific hold.
    /// No Keychain item is written; a stored mnemonic is untouched, and the
    /// held one is read before it until `forgetHeldMnemonic(for:)`.
    ///
    /// Internal: nothing here checks that the phrase is the wallet's, so only
    /// a path where Rust has shown it is may call it, as
    /// `PlatformWalletManager.createWallet` (`holdMnemonic: true`; the id was
    /// derived from it) and `holdMnemonicOnceVerified` (the seed-binding
    /// check, for `unlockWallet(_:mnemonic:)`) do. The manager also refuses
    /// both once its shutdown has begun and forgets what it held on
    /// `lockWallet`, `deleteWallet` and `shutdown()`.
    ///
    /// After an app start a held phrase is handed over again with
    /// `PlatformWalletManager.unlockWallet(_:mnemonic:)`, whose check compares
    /// it with the wallet's BIP44 account 0: a wallet created without default
    /// accounts can never be unlocked that way, so a host-held wallet needs
    /// its BIP44 account 0.
    @discardableResult
    func holdMnemonic(_ mnemonic: String, passphrase: String = "", for walletId: Data) -> HeldMnemonicToken {
        let key = heldKey(for: walletId)
        let stamp = Self.held.hold(
            key,
            mnemonic: Array(mnemonic.utf8),
            passphrase: passphrase.isEmpty ? nil : Array(passphrase.utf8)
        )
        return HeldMnemonicToken(key: key, stamp: stamp)
    }

    /// Wipe and drop the mnemonic (and passphrase) held for `walletId`. A
    /// stored mnemonic is untouched. A read that already copied the phrase
    /// finishes with its copy. Returns whether one was held.
    ///
    /// Held phrases are per process and wallet id, so this forgets the
    /// phrase for every manager that has loaded the wallet; each of them then
    /// needs `PlatformWalletManager.unlockWallet(_:mnemonic:)` again.
    @discardableResult
    public func forgetHeldMnemonic(for walletId: Data) -> Bool {
        Self.held.forget(heldKey(for: walletId))
    }

    /// Whether a mnemonic is held in memory for `walletId`.
    public func holdsMnemonic(for walletId: Data) -> Bool {
        Self.held.contains(heldKey(for: walletId))
    }

    /// Hold `mnemonic` (and `passphrase`) for `walletId`, but only once
    /// `verify` has returned for it.
    ///
    /// `verify` gets a storage that answers for `walletId` with this phrase
    /// alone: held under a Keychain service no other instance has, and never
    /// reading the Keychain. It runs Rust's check that the phrase reproduces
    /// the wallet's key material through a resolver over that storage. When
    /// it throws, the refused phrase is not held; a phrase already held for
    /// the wallet stays (`forgetHeldMnemonic(for:)` drops it), and the error
    /// propagates.
    ///
    /// The order is the contract: no other call can read a phrase that has
    /// not passed the check, so a host that hands over another wallet's
    /// mnemonic gets a refusal and never that wallet's keys under this
    /// wallet's id. Separate from the manager so a test pins it without a
    /// native wallet.
    @discardableResult
    func holdMnemonicOnceVerified(
        _ mnemonic: String,
        passphrase: String?,
        for walletId: Data,
        verify: (WalletStorage) throws -> Void
    ) throws -> HeldMnemonicToken {
        let candidate = WalletStorage(
            keychainService: "\(keychainService).candidate.\(UUID().uuidString)",
            heldOnly: true
        )
        candidate.holdMnemonic(mnemonic, passphrase: passphrase ?? "", for: walletId)
        defer { candidate.forgetHeldMnemonic(for: walletId) }
        try verify(candidate)
        return holdMnemonic(mnemonic, passphrase: passphrase ?? "", for: walletId)
    }

    /// The process-wide held phrases.
    private static let held = HeldMnemonicStore()

    // MARK: - Per-Wallet Metadata Storage
    //
    // User-facing display strings (name + description) carried in
    // the keychain so reinstalls / orphan-mnemonic recovery can
    // repopulate the corresponding `PersistentWallet` row. The blob
    // is intentionally tiny — only fields the user typed should
    // live here, not derived/cached state like sync heights.

    private func perWalletMetadataAccount(for walletId: Data) -> String {
        let hex = walletId.map { String(format: "%02x", $0) }.joined()
        return "\(Self.metadataAccountPrefix).\(hex)"
    }

    /// Write (or replace) the metadata blob for `walletId`. Uses the
    /// delete-then-add pattern matching `storeMnemonic` so the
    /// `kSecAttrAccessible` value is rewritten on every save.
    public func setMetadata(_ metadata: WalletKeychainMetadata, for walletId: Data) throws {
        let data = try JSONEncoder().encode(metadata)
        let account = perWalletMetadataAccount(for: walletId)

        let deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account
        ]
        let deleteStatus = SecItemDelete(deleteQuery as CFDictionary)
        guard deleteStatus == errSecSuccess || deleteStatus == errSecItemNotFound else {
            throw WalletStorageError.keychainError(deleteStatus)
        }

        let addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        ]
        let status = SecItemAdd(addQuery as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
    }

    /// Read back the metadata blob for `walletId`. Returns `nil` on
    /// `errSecItemNotFound` so the orphan-recovery flow can
    /// distinguish "no metadata stored" from a hard keychain error.
    public func metadata(for walletId: Data) throws -> WalletKeychainMetadata? {
        let account = perWalletMetadataAccount(for: walletId)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
        guard let data = result as? Data, !data.isEmpty else {
            return nil
        }
        // Decode failures here mean a corrupted blob — treat as
        // "no metadata available" rather than a hard error so the
        // wallet can still be recovered. The caller logs and falls
        // back to the placeholder name.
        return try? JSONDecoder().decode(WalletKeychainMetadata.self, from: data)
    }

    /// Delete the metadata blob keyed by `walletId`. Idempotent.
    public func deleteMetadata(for walletId: Data) throws {
        let account = perWalletMetadataAccount(for: walletId)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw WalletStorageError.keychainError(status)
        }
    }

    /// Decode a lowercase hex string into bytes. Returns nil on any
    /// non-hex character or an odd length.
    private static func dataFromHex(_ hex: String) -> Data? {
        guard hex.count % 2 == 0 else { return nil }
        var data = Data(capacity: hex.count / 2)
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else { return nil }
            data.append(byte)
            index = next
        }
        return data
    }

    // MARK: - Biometric Protection

    public func enableBiometricProtection(for seed: Data) throws {
        var error: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil,
            kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            .biometryCurrentSet,
            &error
        ) else {
            throw WalletStorageError.biometricSetupFailed
        }

        let deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: biometricKeychainAccount
        ]

        let deleteStatus = SecItemDelete(deleteQuery as CFDictionary)
        guard deleteStatus == errSecSuccess || deleteStatus == errSecItemNotFound else {
            throw WalletStorageError.keychainError(deleteStatus)
        }

        let addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: biometricKeychainAccount,
            kSecValueData as String: seed,
            kSecAttrAccessControl as String: access
        ]

        let status = SecItemAdd(addQuery as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw WalletStorageError.keychainError(status)
        }
    }

    public func retrieveSeedWithBiometric() throws -> Data {
        let context = LAContext()
        context.localizedReason = "Authenticate to access your wallet"
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: biometricKeychainAccount,
            kSecReturnData as String: true,
            kSecUseAuthenticationContext as String: context
        ]

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)

        guard status == errSecSuccess,
              let seed = result as? Data else {
            throw WalletStorageError.biometricAuthenticationFailed
        }

        return seed
    }

    // MARK: - Legacy Cleanup

    /// Best-effort scrub of keychain residue from prior app
    /// architectures. Two kinds of cleanup:
    ///
    /// 1. **Whole-service wipe** of the legacy namespaces we've now
    ///    consolidated under `keychainService` (currently
    ///    `org.dashfoundation.wallet`): `org.dash.wallet` (old
    ///    WalletStorage service), `com.dash.sdk.keys` (old SDK
    ///    `KeychainManager` default), and
    ///    `com.dash.swiftexampleapp.keys` (old app-level
    ///    `KeychainManager` wrapper). Everything filed under those
    ///    services is deleted — on this dev example app it's
    ///    acceptable to lose key material rather than carry
    ///    migration code for every shape.
    /// 2. **Legacy account wipe** of the three pre-per-wallet items
    ///    (`wallet.seed` / `wallet.mnemonic` / `wallet.pin`) under
    ///    the **current** service, in case they ever leaked into
    ///    the new namespace.
    ///
    /// Safe to call on a fresh install — each `SecItemDelete`
    /// returns `errSecItemNotFound` and the method ignores every
    /// status. Per-wallet rows under the current service
    /// (`wallet.mnemonic.<hex-walletId>` and the matching
    /// `wallet.metadata.<hex-walletId>` blobs written by
    /// `setMetadata`) are unaffected because the per-account
    /// deletions match on the full account string, not a prefix.
    ///
    /// Called once per launch from `SwiftExampleAppApp.bootstrap`.
    ///
    /// - Tag: cleanupLegacyItems
    public static func cleanupLegacyItems() {
        // (1) Whole-service wipes for renamed / retired services.
        let legacyServices = [
            "org.dash.wallet",
            "com.dash.sdk.keys",
            "com.dash.swiftexampleapp.keys",
        ]
        for service in legacyServices {
            let query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: service,
            ]
            _ = SecItemDelete(query as CFDictionary)
        }

        // (2) Targeted legacy-account wipes under the current
        // consolidated service. Defensive — if anything ever wrote
        // these accounts into the new namespace we clear them here.
        let legacyAccounts = ["wallet.seed", "wallet.mnemonic", "wallet.pin"]
        for account in legacyAccounts {
            let query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: keychainService,
                kSecAttrAccount as String: account,
            ]
            _ = SecItemDelete(query as CFDictionary)
        }
    }
}

// MARK: - Held mnemonic store

/// The process-wide store behind `WalletStorage`'s host-held mnemonics: UTF-8
/// bytes by key, guarded by a lock. Readers get copies made under the lock,
/// so a concurrent forget never hands out a half-wiped phrase; the store's
/// own bytes are wiped when they are replaced or forgotten.
private final class HeldMnemonicStore: @unchecked Sendable {
    private struct Entry {
        var mnemonic: [UInt8]
        var passphrase: [UInt8]?
        /// Drawn on every hold: the seed-binding cache binds its marker to
        /// it, so it must never repeat, in this process or a later one.
        let stamp: String

        mutating func wipe() {
            mnemonic.withUnsafeMutableBufferPointer(Self.wipeBytes)
            passphrase?.withUnsafeMutableBufferPointer(Self.wipeBytes)
        }

        private static func wipeBytes(_ buffer: inout UnsafeMutableBufferPointer<UInt8>) {
            guard let base = buffer.baseAddress else { return }
            memset_s(base, buffer.count, 0, buffer.count)
        }
    }

    /// What a held entry says about the wallet's passphrase: `passphrase` is
    /// `nil` when the phrase was held without one.
    struct HeldPassphrase {
        let passphrase: Data?
    }

    private let lock = NSLock()
    private var entries: [String: Entry] = [:]

    func hold(_ key: String, mnemonic: [UInt8], passphrase: [UInt8]?) -> String {
        let stamp = "held-\(UUID().uuidString)"
        let entry = Entry(mnemonic: mnemonic, passphrase: passphrase, stamp: stamp)
        var replaced = lock.withLock { entries.updateValue(entry, forKey: key) }
        // Wiped outside the lock: the dictionary no longer shares the arrays.
        replaced?.wipe()
        return stamp
    }

    @discardableResult
    func forget(_ key: String, matching stamp: String? = nil) -> Bool {
        // Match and remove in one critical section so a replacement cannot
        // be inserted between the two.
        var removed = lock.withLock { () -> Entry? in
            guard stamp == nil || entries[key]?.stamp == stamp else { return nil }
            return entries.removeValue(forKey: key)
        }
        guard removed != nil else { return false }
        removed?.wipe()
        return true
    }

    func contains(_ key: String) -> Bool {
        lock.withLock { entries[key] != nil }
    }

    func mnemonic(_ key: String) -> Data? {
        lock.withLock { entries[key].map { Data($0.mnemonic) } }
    }

    func passphrase(_ key: String) -> HeldPassphrase? {
        lock.withLock { entries[key].map { HeldPassphrase(passphrase: $0.passphrase.map { Data($0) }) } }
    }

    func stamp(_ key: String) -> String? {
        lock.withLock { entries[key]?.stamp }
    }
}

// MARK: - Wallet Keychain Metadata

/// User-facing / user-intent wallet metadata persisted in the
/// keychain so it can be carried across SwiftData wipes (orphan
/// recovery, app reinstalls). Intentionally minimal — only fields
/// the user explicitly chose (name, description, networks) plus
/// values the user can't recompute cheaply (`birthHeight`, which
/// the SPV tip at creation locks in for the lifetime of the
/// wallet). Derived / cached state like `syncedHeight` belongs in
/// SwiftData, not here.
public struct WalletKeychainMetadata: Codable, Equatable {
    /// Display name the user assigned to the wallet, if any.
    public var name: String?
    /// Optional free-form description the user typed alongside the
    /// name. Currently no UI to set this — the field is wired
    /// through so future write paths can populate it without a
    /// schema migration.
    public var walletDescription: String?
    /// Networks the user explicitly enabled on this wallet, as
    /// stable string codes (`Network.networkName` —
    /// `"mainnet"` / `"testnet"` / `"devnet"` / `"regtest"`).
    /// Strings rather than raw `UInt32`s so a future enum addition
    /// doesn't crash old clients reading new blobs — unknown codes
    /// just get filtered out at decode time. `nil` on rows written
    /// before this field landed; recovery falls back to its old
    /// testnet default.
    public var networks: [String]?
    /// SPV chain tip at the moment the wallet was originally
    /// created. The first SPV scan starts from this height instead
    /// of genesis, so preserving it across a reinstall avoids
    /// re-scanning years of irrelevant history. `nil` for blobs
    /// written before this field landed (or for imported wallets
    /// where we don't yet capture a genesis-distance estimate);
    /// callers fall back to the live SPV tip in that case.
    public var birthHeight: UInt32?

    public init(
        name: String? = nil,
        walletDescription: String? = nil,
        networks: [String]? = nil,
        birthHeight: UInt32? = nil
    ) {
        self.name = name
        self.walletDescription = walletDescription
        self.networks = networks
        self.birthHeight = birthHeight
    }

    /// Decoded `networks` array as `Network` values, dropping any
    /// strings that don't match a known case so unknown future
    /// codes don't blow up recovery on an older client.
    public var resolvedNetworks: [Network] {
        guard let networks else { return [] }
        return networks.compactMap { code in
            switch code.lowercased() {
            case "mainnet": return .mainnet
            case "testnet": return .testnet
            case "devnet": return .devnet
            case "regtest": return .regtest
            default: return nil
            }
        }
    }

    /// JSON keys are stable and short — `description` collides with
    /// `CustomStringConvertible.description` on the Swift side but
    /// is the natural name on disk, so we do the rename in the
    /// `CodingKeys`. `birthHeight` is camel-cased to match the JS /
    /// SwiftData side, both of which already use that spelling.
    private enum CodingKeys: String, CodingKey {
        case name
        case walletDescription = "description"
        case networks
        case birthHeight
    }
}

// MARK: - Wallet Storage Errors

public enum WalletStorageError: LocalizedError {
    case keychainError(OSStatus)
    case mnemonicNotFound
    case biometricSetupFailed
    case biometricAuthenticationFailed

    public var errorDescription: String? {
        switch self {
        case .keychainError(let status):
            return "Keychain error: \(status)"
        case .mnemonicNotFound:
            return "Mnemonic not found"
        case .biometricSetupFailed:
            return "Failed to setup biometric protection"
        case .biometricAuthenticationFailed:
            return "Biometric authentication failed"
        }
    }
}
