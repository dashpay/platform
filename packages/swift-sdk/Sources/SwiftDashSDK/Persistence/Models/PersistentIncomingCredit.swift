import Foundation
import SwiftData

// Credits other parties transferred to a wallet's identities, as Rust's incoming credit watch
// hands them to the persister. The contract (upsert keys, durability and removal order, hiding
// own senders) is on `IncomingCreditChangeSet`
// (`rs-platform-wallet/src/changeset/incoming_credits.rs`).
//
// All three are keyed by the raw `(walletId, identityId)` pair and have no relationship to
// `PersistentIdentity`: that row is one per identity with one wallet link, while two wallets
// may hold one identity, each with its own rows, heights and gaps. Deleting a wallet or an
// identity deletes them explicitly.
//
// Rust's `u64` values are stored as their `Int64` bit pattern, so no value traps. Compare
// them as `UInt64`, never as the stored `Int64` (and so never in a `#Predicate` or a sort).

/// One credit transfer to one of a wallet's identities. Read it through
/// `PlatformWalletPersistenceHandler.incomingCredits(walletId:identityId:)`, which hides the
/// transfers from the user's own identities.
@Model
public final class PersistentIncomingCredit {
    #Unique<PersistentIncomingCredit>([\.walletId, \.identityId, \.stateTransitionHash])

    public var walletId: Data
    /// The credited identity.
    public var identityId: Data
    /// SHA-256 of the serialized transition.
    public var stateTransitionHash: Data
    /// The identity the credits come from.
    public var senderId: Data
    /// Bit pattern of the `u64` block height.
    public var blockHeightRaw: Int64
    /// Bit pattern of the `u64` block time, in milliseconds since the Unix epoch.
    public var blockTimeMsRaw: Int64
    /// Bit pattern of the `u64` credits received; `nil` when unknown, which is not zero.
    public var amountRaw: Int64?

    public var blockHeight: UInt64 { UInt64(bitPattern: blockHeightRaw) }
    public var blockTimeMs: UInt64 { UInt64(bitPattern: blockTimeMsRaw) }
    public var amount: UInt64? { amountRaw.map { UInt64(bitPattern: $0) } }

    public init(
        walletId: Data,
        identityId: Data,
        stateTransitionHash: Data,
        senderId: Data,
        blockHeight: UInt64,
        blockTimeMs: UInt64,
        amount: UInt64?
    ) {
        self.walletId = walletId
        self.identityId = identityId
        self.stateTransitionHash = stateTransitionHash
        self.senderId = senderId
        self.blockHeightRaw = Int64(bitPattern: blockHeight)
        self.blockTimeMsRaw = Int64(bitPattern: blockTimeMs)
        self.amountRaw = amount.map { Int64(bitPattern: $0) }
    }
}

/// The first block height not yet scanned for one identity of a wallet. Only moves up.
@Model
public final class PersistentIncomingCreditResumeHeight {
    #Unique<PersistentIncomingCreditResumeHeight>([\.walletId, \.identityId])

    public var walletId: Data
    public var identityId: Data
    /// Bit pattern of the `u64` height.
    public var heightRaw: Int64

    public var height: UInt64 { UInt64(bitPattern: heightRaw) }

    public init(walletId: Data, identityId: Data, height: UInt64) {
        self.walletId = walletId
        self.identityId = identityId
        self.heightRaw = Int64(bitPattern: height)
    }
}

/// Block heights no stream scanned for one identity of a wallet: a transfer in them has no row.
@Model
public final class PersistentIncomingCreditGap {
    #Unique<PersistentIncomingCreditGap>([\.walletId, \.identityId, \.toHeightRaw])

    public var walletId: Data
    public var identityId: Data
    /// Bit pattern of the first height not scanned; `nil` from the start of the chain, which
    /// is lower than height `0`.
    public var fromHeightRaw: Int64?
    /// Bit pattern of the first height scanned again (exclusive end of the range).
    public var toHeightRaw: Int64

    public var fromHeight: UInt64? { fromHeightRaw.map { UInt64(bitPattern: $0) } }
    public var toHeight: UInt64 { UInt64(bitPattern: toHeightRaw) }

    public init(walletId: Data, identityId: Data, fromHeight: UInt64?, toHeight: UInt64) {
        self.walletId = walletId
        self.identityId = identityId
        self.fromHeightRaw = fromHeight.map { Int64(bitPattern: $0) }
        self.toHeightRaw = Int64(bitPattern: toHeight)
    }
}
