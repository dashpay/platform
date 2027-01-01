import Foundation
import SwiftData

/// SwiftData model for persisting BLAST address sync state.
///
/// Stores a wallet's incremental-sync watermark so the engine
/// can resume from where it left off on app restart instead of doing
/// a full trunk/branch/compact rescan.
@Model
public final class PersistentPlatformAddressesSyncState {
    /// The wallet this checkpoint belongs to. A row an earlier version
    /// wrote holds a key naming the network instead, and is dropped the
    /// next time a wallet of that network stores its own.
    @Attribute(.unique) public var walletId: Data
    /// Network this sync checkpoint belongs to.
    ///
    /// Stored as the `Network.rawValue` `UInt32` so SwiftData
    /// `#Predicate` expressions can evaluate it directly. See
    /// `PersistentIdentity.networkRaw` for the full rationale.
    public var networkRaw: UInt32

    /// Type-safe accessor over `networkRaw`. Setter writes through.
    public var network: Network {
        get { Network(rawValue: networkRaw) ?? .testnet }
        set { networkRaw = newValue.rawValue }
    }
    /// Highest block height covered by the last sync.
    public var syncHeight: UInt64
    /// Latest timestamp covered by the last sync (Unix seconds).
    public var syncTimestamp: UInt64
    /// Last block height with recent address changes (compaction marker).
    public var lastKnownRecentBlock: UInt64
    /// Last time this record was updated.
    public var lastUpdated: Date

    public init(
        walletId: Data,
        network: Network,
        syncHeight: UInt64,
        syncTimestamp: UInt64,
        lastKnownRecentBlock: UInt64
    ) {
        self.walletId = walletId
        self.networkRaw = network.rawValue
        self.syncHeight = syncHeight
        self.syncTimestamp = syncTimestamp
        self.lastKnownRecentBlock = lastKnownRecentBlock
        self.lastUpdated = Date()
    }
}
