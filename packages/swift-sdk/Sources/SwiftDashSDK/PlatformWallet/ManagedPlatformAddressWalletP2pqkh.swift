import DashSDKFFI
import Foundation

/// The wallet's own post-quantum (P2PQKH, `dash1q…`) Platform addresses.
///
/// They stand beside the P2PKH ones: `addressesWithBalances()` leaves them
/// out, `totalCredits()` counts them. A wallet holds such addresses only on a
/// manager configured to store them
/// (`PlatformWalletManager.configure(sdk:modelContainer:storesP2pqkhAddresses:)`).
/// On any other the list is empty, the balance is zero, and the calls that
/// count or derive addresses throw
/// `PlatformWalletError.p2pqkhAddressStorageUnsupported`.
///
/// Every level of their derivation path is hardened, so the wallet cannot
/// extend them without its mnemonic, and it does so in groups. A host
/// therefore tops them up itself, at a moment the Keychain can be read, such
/// as after the user unlocked the app:
///
/// ```swift
/// if try await addresses.p2pqkhAddressesToDerive() > 0 {
///     try await addresses.deriveP2pqkhAddresses()
/// }
/// ```
///
/// Do so once after turning the storage on for a wallet that is already
/// stored, and from time to time after that: receiving at an address makes
/// the wallet want a further one.
///
/// How many addresses, which keys and which address comes next are all
/// `platform-wallet`'s to decide; this file copies values.
extension ManagedPlatformAddressWallet {
    /// One P2PQKH address in each form it is used in. Only Rust makes one, so
    /// the forms always name the same address.
    public struct P2pqkhAddress: Sendable, Hashable {
        /// The 32-byte hash, as `PersistentPlatformP2pqkhAddress.addressHash`
        /// holds it.
        public let hash: Data
        /// The address as the calls that pay to a Platform address take it.
        public let destination: PlatformAddressDestination
        /// The text to show or share: bech32m on the wallet's network
        /// (`dash1q…`, `tdash1q…`), written by Rust.
        public let bech32m: String
    }

    /// One of the wallet's P2PQKH addresses: where its key is derived and
    /// what Platform is proven to hold for it.
    public struct P2pqkhAddressRecord: Sendable, Equatable {
        /// What the last proof the wallet has for an address showed.
        public struct Funds: Sendable, Equatable {
            public let balance: UInt64
            /// `asOfHeight` speaks for the balance, not for this nonce.
            public let nonce: UInt32
            /// Platform block height the balance is current as of.
            public let asOfHeight: UInt64
        }

        public let address: P2pqkhAddress
        /// Platform payment account, the `account'` level of the path.
        public let accountIndex: UInt32
        /// The `key_class'` level of the path.
        public let keyClass: UInt32
        /// The key type of the address (`KeyType` raw value), the
        /// `key_type'` level of the path.
        public let keyType: UInt8
        /// The `index'` level of the path.
        public let addressIndex: UInt32
        /// `nil` until a proof has spoken for the address: not known, which
        /// is not zero.
        public let funds: Funds?
        /// Whether the address is known to have held credits at some time.
        public let isUsed: Bool
    }

    /// The credits of the wallet's P2PQKH addresses as far as proofs have
    /// spoken for them: what the wallet last saw, not a current total.
    public struct P2pqkhBalance: Sendable, Equatable {
        /// The sum of the balances last proven.
        public let proven: UInt64
        /// How many addresses no proof has spoken for yet. They may hold
        /// credits `proven` leaves out.
        public let unprovenAddresses: UInt64
    }

    /// The key type Rust derives P2PQKH addresses with unless asked for
    /// another (`KeyType` raw value).
    public static let defaultP2pqkhKeyType = UInt8(PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE)

    /// The Platform payment account Rust receives in unless asked for another.
    public static let defaultP2pqkhAccountIndex = UInt32(PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT)

    /// Runs the calls that wait (on the network, the Keychain or the store)
    /// off Swift's cooperative pool: each parks a GCD thread instead.
    private static let p2pqkhQueue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.platform-address-p2pqkh",
        qos: .userInitiated,
        attributes: .concurrent)

    private func runP2pqkhCall<T: Sendable>(
        _ call: @escaping @Sendable (ManagedPlatformAddressWallet) throws -> T
    ) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            Self.p2pqkhQueue.async { [self] in
                // `deinit` destroys the handle, so the wallet must outlive
                // the call.
                continuation.resume(with: Result { try withExtendedLifetime(self) { try call(self) } })
            }
        }
    }

    // MARK: - Reading the wallet's memory

    /// Every P2PQKH address the wallet holds, with what Platform is proven to
    /// hold for each. No network call and no mnemonic.
    public func p2pqkhAddresses() throws -> [P2pqkhAddressRecord] {
        try p2pqkhRecords { platform_address_wallet_p2pqkh_addresses(handle, $0, $1) }
    }

    /// The credits of the wallet's P2PQKH addresses as far as proofs have
    /// spoken for them. No network call and no mnemonic.
    public func p2pqkhBalance() throws -> P2pqkhBalance {
        var balance = P2pqkhBalanceFFI()
        try platform_address_wallet_p2pqkh_balance(handle, &balance).check()
        return P2pqkhBalance(
            proven: balance.proven, unprovenAddresses: balance.unproven_addresses)
    }

    /// The addresses whose proven state or used marker the wallet holds and
    /// the store does not, because a write of it failed.
    /// `refreshP2pqkhAddresses(_:)` writes their rows again. Empty after a
    /// restart. No network call and no mnemonic.
    public func p2pqkhAddressesAwaitingStorage() throws -> [P2pqkhAddress] {
        var hashes: UnsafeMutablePointer<FFIByteTuple32>?
        var count: UInt = 0
        try platform_address_wallet_p2pqkh_addresses_awaiting_storage(handle, &hashes, &count).check()
        defer { platform_address_wallet_free_p2pqkh_hashes(hashes, count) }
        return try UnsafeBufferPointer(start: hashes, count: Int(count)).map {
            try p2pqkhAddress(hash: hashData($0))
        }
    }

    // MARK: - Receiving

    /// The address to receive at next in Platform payment account
    /// `accountIndex`: the lowest derived one not known to have held credits.
    /// Show its `bech32m`, or fund its `destination`.
    ///
    /// Nothing is derived, so no mnemonic is read. Throws when the wallet
    /// holds no unused address of the key type in the account
    /// (`deriveP2pqkhAddresses(keyType:storage:)`, then ask again), and when
    /// the wallet was removed from its manager.
    ///
    /// P2PQKH addresses exist from protocol version 16. On a network shown to
    /// run an earlier one no address is offered, as credits could not arrive
    /// at it: Rust refuses and says so in the error's message. Deriving more
    /// does not lift that. Rust may have to ask the network for its version,
    /// so this can also throw a network error.
    public func p2pqkhReceiveAddress(
        accountIndex: UInt32 = ManagedPlatformAddressWallet.defaultP2pqkhAccountIndex,
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType
    ) async throws -> P2pqkhAddress {
        try await runP2pqkhCall { wallet in
            var hash = [UInt8](repeating: 0, count: 32)
            try platform_address_wallet_p2pqkh_receive_address(
                wallet.handle, accountIndex, keyType, &hash
            ).check()
            return try wallet.p2pqkhAddress(hash: Data(hash))
        }
    }

    // MARK: - Deriving

    /// How many P2PQKH addresses the wallet should hold and does not: those of
    /// `keyType`, and those missing from its addresses of other key types.
    /// Above zero, `deriveP2pqkhAddresses(keyType:storage:)` is due: see the
    /// extension's own documentation for when to ask.
    ///
    /// No mnemonic is read and no network call is made, so a locked device
    /// can answer it. Throws `.p2pqkhAddressStorageUnsupported` on a manager
    /// that does not store these addresses.
    public func p2pqkhAddressesToDerive(
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType
    ) async throws -> UInt64 {
        try await runP2pqkhCall { wallet in
            var count: UInt64 = 0
            try platform_address_wallet_p2pqkh_addresses_to_derive(
                wallet.handle, keyType, &count
            ).check()
            return count
        }
    }

    /// Derive the P2PQKH addresses the wallet should hold and does not, store
    /// them, and return the new ones: those of `keyType`, and those missing
    /// from its addresses of other key types. Each record names its `keyType`.
    ///
    /// Needs the mnemonic: Rust reads it from `storage` for this call through
    /// a `MnemonicResolver` and wipes it, so call it while the Keychain can
    /// be read. When nothing is missing, or the manager does not store these
    /// addresses, the mnemonic is not read; the first returns an empty list
    /// and the second throws `.p2pqkhAddressStorageUnsupported`.
    ///
    /// A failure to store the addresses fails the call, and the same call
    /// derives them again. The next Platform address sync looks for what the
    /// new addresses hold.
    @discardableResult
    public func deriveP2pqkhAddresses(
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [P2pqkhAddressRecord] {
        let resolver = MnemonicResolver(storage: storage)
        return try await runP2pqkhCall { wallet in
            // Rust calls back into `resolver`, which its handle does not
            // retain.
            try withExtendedLifetime(resolver) {
                try wallet.p2pqkhRecords {
                    platform_address_wallet_derive_p2pqkh_addresses(
                        wallet.handle, keyType, resolver.handle, $0, $1)
                }
            }
        }
    }

    // MARK: - Asking Platform

    /// Ask Platform, with a proof, what `addresses` hold now, store the
    /// answer, and return the rows that were recorded.
    ///
    /// For a host that does not want to wait for the next Platform address
    /// sync, which covers these addresses too. The node asked learns that the
    /// named addresses belong together.
    ///
    /// The rows are in no given order and need not be one per address: find
    /// one by its `address`. After an error the wallet may still hold what an
    /// earlier lookup of the call recorded, so read `p2pqkhAddresses()` and
    /// `p2pqkhAddressesAwaitingStorage()` again.
    ///
    /// Throws, naming no address to the network, when the wallet does not
    /// hold one of `addresses`, and on a network shown to run a protocol
    /// version before 16, which has no such addresses.
    @discardableResult
    public func refreshP2pqkhAddresses(
        _ addresses: [P2pqkhAddress]
    ) async throws -> [P2pqkhAddressRecord] {
        try await runP2pqkhCall { wallet in
            try Self.withP2pqkhHashes(addresses) { hashes in
                try wallet.p2pqkhRecords {
                    platform_address_wallet_refresh_p2pqkh_addresses(
                        wallet.handle, hashes.baseAddress, UInt(hashes.count), $0, $1)
                }
            }
        }
    }

    // MARK: - Marshalling

    /// Run an export that hands out an address array, copy the rows, and free
    /// the array on every path.
    private func p2pqkhRecords(
        _ call: (
            UnsafeMutablePointer<UnsafeMutablePointer<P2pqkhAddressEntryFFI>?>,
            UnsafeMutablePointer<UInt>
        ) -> PlatformWalletFFIResult
    ) throws -> [P2pqkhAddressRecord] {
        var entries: UnsafeMutablePointer<P2pqkhAddressEntryFFI>?
        var count: UInt = 0
        try call(&entries, &count).check()
        defer { platform_address_wallet_free_p2pqkh_addresses(entries, count) }
        return try UnsafeBufferPointer(start: entries, count: Int(count)).map { entry in
            Self.p2pqkhRecord(entry, address: try p2pqkhAddress(hash: hashData(entry.hash)))
        }
    }

    static func p2pqkhRecord(
        _ entry: P2pqkhAddressEntryFFI, address: P2pqkhAddress
    ) -> P2pqkhAddressRecord {
        P2pqkhAddressRecord(
            address: address,
            accountIndex: entry.account_index,
            keyClass: entry.key_class,
            keyType: entry.key_type,
            addressIndex: entry.address_index,
            funds: entry.has_funds
                ? .init(balance: entry.balance, nonce: entry.nonce, asOfHeight: entry.as_of_height)
                : nil,
            isUsed: entry.used)
    }

    /// The address with this 32-byte hash, written out by Rust.
    private func p2pqkhAddress(hash: Data) throws -> P2pqkhAddress {
        var storageBytes = [UInt8](
            repeating: 0, count: Int(PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN))
        var text: UnsafeMutablePointer<CChar>?
        try [UInt8](hash).withUnsafeBufferPointer {
            platform_address_wallet_p2pqkh_address_forms(
                handle, $0.baseAddress, &storageBytes, &text)
        }.check()
        defer { platform_wallet_string_free(text) }
        guard let text else {
            throw PlatformWalletError.deserialization("A P2PQKH address without its text form")
        }
        return P2pqkhAddress(
            hash: hash,
            destination: PlatformAddressDestination(storageBytes: Data(storageBytes)),
            bech32m: String(cString: text))
    }

    /// Run `body` with the hashes of `addresses` end to end, valid for the
    /// duration of `body` only.
    static func withP2pqkhHashes<R>(
        _ addresses: [P2pqkhAddress],
        _ body: (UnsafeBufferPointer<FFIByteTuple32>) throws -> R
    ) rethrows -> R {
        try addresses.flatMap { [UInt8]($0.hash) }.withUnsafeBytes {
            try body($0.bindMemory(to: FFIByteTuple32.self))
        }
    }
}
