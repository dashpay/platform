import Foundation
import DashSDKFFI

/// Rust's per-wallet accounting for stored transactions that have no row yet
/// (`platform_wallet_compute_history_accounting`). Stateless: it reads the
/// restored wallet's view of its own scripts and coins and returns rows;
/// `PlatformWalletPersistenceHandler.backfillTransactionAccounting` decides
/// what to store.
enum WalletHistoryAccounting {
    struct Result {
        /// One row per transaction Rust could account for.
        let rows: [TransactionAccountingFFI]
        /// Every transaction touching the wallet got its row and every body
        /// decoded, so the backfill may be recorded as done.
        let complete: Bool
    }

    /// - Parameters:
    ///   - walletHandle: a restored wallet's handle.
    ///   - unaccounted: consensus-encoded bodies of the wallet's stored
    ///     transactions without its row.
    ///   - funding: the wallet's other stored transaction bodies.
    static func compute(walletHandle: Handle, unaccounted: [Data], funding: [Data]) throws -> Result {
        try withEntries(unaccounted) { unaccountedEntries in
            try withEntries(funding) { fundingEntries in
                var out: UnsafeMutablePointer<HistoryAccountingFFI>? = nil
                try platform_wallet_compute_history_accounting(
                    walletHandle,
                    unaccountedEntries.baseAddress,
                    UInt(unaccountedEntries.count),
                    fundingEntries.baseAddress,
                    UInt(fundingEntries.count),
                    &out
                ).check()
                guard let result = out else {
                    throw PlatformWalletError.nullPointer(
                        "platform_wallet_compute_history_accounting returned a NULL result pointer"
                    )
                }
                defer { platform_wallet_history_accounting_free(result) }
                let entry = result.pointee
                let rows = entry.rows.map {
                    Array(UnsafeBufferPointer(start: $0, count: Int(entry.rows_count)))
                } ?? []
                return Result(rows: rows, complete: entry.complete)
            }
        }
    }

    /// `bodies` as FFI entries into one contiguous copy, valid only inside `body`.
    private static func withEntries<T>(
        _ bodies: [Data],
        _ body: (UnsafeBufferPointer<CoreTransactionBytesFFI>) throws -> T
    ) rethrows -> T {
        let joined = bodies.reduce(into: Data()) { $0.append($1) }
        return try joined.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
            let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            var offset = 0
            var entries: [CoreTransactionBytesFFI] = []
            entries.reserveCapacity(bodies.count)
            for data in bodies {
                entries.append(CoreTransactionBytesFFI(
                    tx_bytes: base.map { $0 + offset },
                    tx_bytes_len: UInt(data.count)
                ))
                offset += data.count
            }
            return try entries.withUnsafeBufferPointer(body)
        }
    }
}
