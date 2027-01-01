import Foundation

/// What a set of stored Platform address rows holds together, for the Sync
/// tab and the wallet list: classical (`PersistentPlatformAddress`) and post-quantum
/// (`PersistentPlatformP2pqkhAddress`) addresses alike. From protocol version
/// 16 only post-quantum addresses can be credited, so a total without them
/// stays 0 for a new wallet.
struct PlatformAddressTotals: Equatable {
    /// Credits of every address with a known balance.
    let credits: UInt64
    /// Addresses known to hold credits.
    let activeAddresses: Int

    /// `postQuantum` holds `nil` for an address no proof has spoken for. It
    /// adds nothing, as before the first sync, and as on a network below
    /// protocol version 16, where a sync never reads these addresses and they
    /// cannot hold credits.
    init(classical: [UInt64], postQuantum: [UInt64?]) {
        let known = classical + postQuantum.compactMap { $0 }
        credits = known.reduce(0, +)
        activeAddresses = known.count { $0 > 0 }
    }
}
