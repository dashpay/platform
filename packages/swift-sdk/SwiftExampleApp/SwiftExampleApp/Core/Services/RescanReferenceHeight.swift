/// The height the "last N blocks" rescan choices of the Sync tab count back
/// from.
enum RescanReferenceHeight {
    /// The first height that is known, or `nil` when none is: a height that is
    /// not known is never a height of 0, which would make "last 1,000 blocks"
    /// a full rescan.
    ///
    /// `filters`, `filterHeaders` and `headers` are the running client's
    /// progress; a stopped client reports none. `storedSyncedHeights` are the
    /// network's wallets' stored `PersistentWallet.syncedHeight`, the last
    /// filters each one scanned (0: none yet), which outlive the client. The
    /// highest one serves for all wallets: a rescan never moves a wallet that
    /// is further behind forward.
    static func known(
        filters: UInt32?,
        storedSyncedHeights: [UInt32],
        filterHeaders: UInt32?,
        headers: UInt32?
    ) -> UInt32? {
        [filters, storedSyncedHeights.max(), filterHeaders, headers]
            .compactMap { $0 }
            .first { $0 > 0 }
    }

    /// Where a rescan of the last `blocks` blocks before `height` starts.
    static func start(ofLast blocks: UInt32, before height: UInt32) -> UInt32 {
        height > blocks ? height - blocks : 0
    }
}
