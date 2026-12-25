import Foundation
import SwiftData

/// One of a wallet's own post-quantum (`P2pqkh`) Platform addresses: where
/// its key is derived, its hash, and what Platform is proven to hold for it.
///
/// Written and read back by the persistence callbacks, and only on a manager
/// configured to store such addresses
/// (`PlatformWalletManager.configure(sdk:modelContainer:storesP2pqkhAddresses:)`).
/// On every other manager the table stays empty.
///
/// The row is what lets a restarted wallet watch the address: every level of
/// its derivation path is hardened, so it cannot be derived again without the
/// mnemonic.
///
/// A model of its own rather than rows of `PersistentPlatformAddress`: that
/// one holds a 20-byte hash, has no key class or key type, and is read by
/// balance totals, receive screens and the signer, none of which can use a
/// post-quantum address.
@Model
public final class PersistentPlatformP2pqkhAddress {
    #Unique<PersistentPlatformP2pqkhAddress>(
        [\.networkRaw, \.walletId, \.accountIndex, \.keyClass, \.keyType, \.addressIndex],
        [\.networkRaw, \.walletId, \.addressHash])

    public var networkRaw: UInt32
    public var walletId: Data
    /// Platform payment account, the `account'` level of the path.
    public var accountIndex: UInt32
    /// The `key_class'` level of the path.
    public var keyClass: UInt32
    /// The key type of the address (`KeyType` raw value), the `key_type'`
    /// level of the path.
    public var keyType: UInt8
    /// The `index'` level of the path.
    public var addressIndex: UInt32
    /// The 32-byte hash of the address.
    public var addressHash: Data
    /// Credits Platform is proven to hold for the address. `nil`, together
    /// with `nonce` and `asOfHeight`, until a proof has spoken for it: not
    /// known, which is not zero.
    public var balance: UInt64?
    public var nonce: UInt32?
    /// Platform block height `balance` is current as of.
    public var asOfHeight: UInt64?
    /// Whether the address is known to have held credits at some time. Only
    /// ever set: an address paid and then emptied must not be offered again.
    public var isUsed: Bool
    public var createdAt: Date
    public var lastUpdated: Date

    public init(
        networkRaw: UInt32,
        walletId: Data,
        accountIndex: UInt32,
        keyClass: UInt32,
        keyType: UInt8,
        addressIndex: UInt32,
        addressHash: Data,
        balance: UInt64? = nil,
        nonce: UInt32? = nil,
        asOfHeight: UInt64? = nil,
        isUsed: Bool = false
    ) {
        self.networkRaw = networkRaw
        self.walletId = walletId
        self.accountIndex = accountIndex
        self.keyClass = keyClass
        self.keyType = keyType
        self.addressIndex = addressIndex
        self.addressHash = addressHash
        self.balance = balance
        self.nonce = nonce
        self.asOfHeight = asOfHeight
        self.isUsed = isUsed
        self.createdAt = Date()
        self.lastUpdated = Date()
    }

    /// Forget what the address holds, after
    /// `PlatformWalletManager.resetPlatformAddressSyncState()`: that reset
    /// reaches no persistence callback, so a host clears its stored rows
    /// itself. The address and its used marker stay.
    public func clearProvenState() {
        balance = nil
        nonce = nil
        asOfHeight = nil
        lastUpdated = Date()
    }
}
