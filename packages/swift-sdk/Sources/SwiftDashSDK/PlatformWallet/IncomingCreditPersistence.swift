import Foundation
import SwiftData
import DashSDKFFI

/// One credit transfer to one of a wallet's identities, as
/// `PlatformWalletPersistenceHandler.incomingCredits(walletId:identityId:)` reads it.
public struct IncomingCredit: Sendable, Hashable {
    /// The credited identity.
    public let identityId: Data
    /// SHA-256 of the serialized transition.
    public let stateTransitionHash: Data
    /// The identity the credits come from.
    public let senderId: Data
    public let blockHeight: UInt64
    /// Block time in milliseconds since the Unix epoch.
    public let blockTimeMs: UInt64
    /// The credits received; `nil` when unknown, which is not zero.
    public let amount: UInt64?
}

/// The host's part of the `IncomingCreditChangeSet` contract
/// (`rs-platform-wallet/src/changeset/incoming_credits.rs`) over one `ModelContext`.
/// Nothing here saves: the caller owns the transaction. Every read throws, so a failed one
/// is never taken for "no row".
enum IncomingCreditStore {
    struct Height: Equatable {
        let identityId: Data
        let height: UInt64
    }

    struct Gap: Equatable {
        let identityId: Data
        let fromHeight: UInt64?
        let toHeight: UInt64
    }

    /// Which records a deletion takes.
    enum Scope {
        /// One identity of one wallet.
        case identity(Data, wallet: Data)
        /// One identity, in every wallet but `except`.
        case identityInEveryWallet(Data, except: [Data])
        /// Everything of one wallet.
        case wallet(Data)
    }

    /// Upsert one round's records of `walletId`. Rows and gaps are staged before the
    /// heights, so no staged height is ever ahead of them.
    static func apply(
        walletId: Data,
        credits: [IncomingCredit],
        heights: [Height],
        gaps: [Gap],
        in context: ModelContext,
        fetcher: ModelFetching
    ) throws {
        for (identityId, ofIdentity) in Dictionary(grouping: credits, by: \.identityId) {
            var stored: [Data: PersistentIncomingCredit] = [:]
            let hashes = ofIdentity.map(\.stateTransitionHash)
            for chunk in PlatformWalletPersistenceHandler.chunked(
                hashes, size: PlatformWalletPersistenceHandler.bulkFetchChunkSize) {
                let rows = try fetcher.fetch(FetchDescriptor<PersistentIncomingCredit>(
                    predicate: #Predicate {
                        $0.walletId == walletId && $0.identityId == identityId
                            && chunk.contains($0.stateTransitionHash)
                    }), in: context)
                for row in rows {
                    stored[row.stateTransitionHash] = row
                }
            }
            for credit in ofIdentity {
                if let row = stored[credit.stateTransitionHash] {
                    // Only the amount can differ between deliveries, and a known one
                    // is never put back to unknown.
                    if let amount = credit.amount {
                        row.amountRaw = Int64(bitPattern: amount)
                    }
                } else {
                    let row = PersistentIncomingCredit(
                        walletId: walletId,
                        identityId: identityId,
                        stateTransitionHash: credit.stateTransitionHash,
                        senderId: credit.senderId,
                        blockHeight: credit.blockHeight,
                        blockTimeMs: credit.blockTimeMs,
                        amount: credit.amount)
                    context.insert(row)
                    stored[credit.stateTransitionHash] = row
                }
            }
        }

        for gap in gaps {
            let identityId = gap.identityId
            let toHeightRaw = Int64(bitPattern: gap.toHeight)
            let existing = try fetcher.fetch(FetchDescriptor<PersistentIncomingCreditGap>(
                predicate: #Predicate {
                    $0.walletId == walletId && $0.identityId == identityId
                        && $0.toHeightRaw == toHeightRaw
                }), in: context).first
            guard let existing else {
                context.insert(PersistentIncomingCreditGap(
                    walletId: walletId, identityId: identityId,
                    fromHeight: gap.fromHeight, toHeight: gap.toHeight))
                continue
            }
            // The lowest start wins, and no start is the lowest of all.
            guard let stored = existing.fromHeight else { continue }
            if let incoming = gap.fromHeight {
                if incoming < stored {
                    existing.fromHeightRaw = Int64(bitPattern: incoming)
                }
            } else {
                existing.fromHeightRaw = nil
            }
        }

        for height in heights {
            let identityId = height.identityId
            let existing = try fetcher.fetch(FetchDescriptor<PersistentIncomingCreditResumeHeight>(
                predicate: #Predicate {
                    $0.walletId == walletId && $0.identityId == identityId
                }), in: context).first
            if let existing {
                if height.height > existing.height {
                    existing.heightRaw = Int64(bitPattern: height.height)
                }
            } else {
                context.insert(PersistentIncomingCreditResumeHeight(
                    walletId: walletId, identityId: identityId, height: height.height))
            }
        }
    }

    /// Delete the rows, resume heights and gaps in `scope`. The three go in the caller's
    /// one save.
    static func delete(_ scope: Scope, in context: ModelContext, fetcher: ModelFetching) throws {
        let heights: Predicate<PersistentIncomingCreditResumeHeight>
        let rows: Predicate<PersistentIncomingCredit>
        let gaps: Predicate<PersistentIncomingCreditGap>
        switch scope {
        case let .identity(identityId, wallet: walletId):
            heights = #Predicate { $0.walletId == walletId && $0.identityId == identityId }
            rows = #Predicate { $0.walletId == walletId && $0.identityId == identityId }
            gaps = #Predicate { $0.walletId == walletId && $0.identityId == identityId }
        case let .identityInEveryWallet(identityId, except: kept):
            heights = #Predicate { $0.identityId == identityId && !kept.contains($0.walletId) }
            rows = #Predicate { $0.identityId == identityId && !kept.contains($0.walletId) }
            gaps = #Predicate { $0.identityId == identityId && !kept.contains($0.walletId) }
        case let .wallet(walletId):
            heights = #Predicate { $0.walletId == walletId }
            rows = #Predicate { $0.walletId == walletId }
            gaps = #Predicate { $0.walletId == walletId }
        }
        for row in try fetcher.fetch(FetchDescriptor(predicate: heights), in: context) {
            context.delete(row)
        }
        for row in try fetcher.fetch(FetchDescriptor(predicate: rows), in: context) {
            context.delete(row)
        }
        for row in try fetcher.fetch(FetchDescriptor(predicate: gaps), in: context) {
            context.delete(row)
        }
    }

    /// The resume height of each identity of `walletId`.
    static func resumeHeights(
        walletId: Data, in context: ModelContext, fetcher: ModelFetching
    ) throws -> [Height] {
        try fetcher.fetch(FetchDescriptor<PersistentIncomingCreditResumeHeight>(
            predicate: #Predicate { $0.walletId == walletId }), in: context)
            .map { Height(identityId: $0.identityId, height: $0.height) }
    }

    /// The rows of one identity of a wallet on `networkRaw`, newest first, without those
    /// whose sender is one of the user's identities on that network: it has a wallet of the
    /// network and Rust's snapshot of it carried an identity index, or none is recorded.
    static func credits(
        walletId: Data,
        identityId: Data,
        networkRaw: UInt32,
        in context: ModelContext,
        fetcher: ModelFetching
    ) throws -> [IncomingCredit] {
        let rows = try fetcher.fetch(FetchDescriptor<PersistentIncomingCredit>(
            predicate: #Predicate { $0.walletId == walletId && $0.identityId == identityId }),
            in: context)
        var owned = Set<Data>()
        for chunk in PlatformWalletPersistenceHandler.chunked(
            Array(Set(rows.map(\.senderId))),
            size: PlatformWalletPersistenceHandler.bulkFetchChunkSize) {
            let senders = try fetcher.fetch(FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate { chunk.contains($0.identityId) }), in: context)
            for sender in senders
            where sender.wallet?.networkRaw == networkRaw && sender.identityIndexPresent != false {
                owned.insert(sender.identityId)
            }
        }
        return rows
            .filter { !owned.contains($0.senderId) }
            .map {
                IncomingCredit(
                    identityId: $0.identityId,
                    stateTransitionHash: $0.stateTransitionHash,
                    senderId: $0.senderId,
                    blockHeight: $0.blockHeight,
                    blockTimeMs: $0.blockTimeMs,
                    amount: $0.amount)
            }
            .sorted {
                $0.blockHeight == $1.blockHeight
                    ? $0.stateTransitionHash.lexicographicallyPrecedes($1.stateTransitionHash)
                    : $0.blockHeight > $1.blockHeight
            }
    }
}

// MARK: - C callbacks

private func data32<T>(_ tuple: T) -> Data {
    Swift.withUnsafeBytes(of: tuple) { Data($0) }
}

/// `count` elements at `pointer`; `nil` for a count that does not fit or has no buffer.
private func elements<T>(_ pointer: UnsafePointer<T>?, _ count: UInt) -> [T]? {
    guard let count = Int(exactly: count) else { return nil }
    if count == 0 { return [] }
    guard let pointer else { return nil }
    return Array(UnsafeBufferPointer(start: pointer, count: count))
}

private func handler(_ context: UnsafeMutableRawPointer) -> PlatformWalletPersistenceHandler {
    Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
}

/// C shim for `on_persist_incoming_credits_fn`.
func persistIncomingCreditsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    rowsPtr: UnsafePointer<IncomingCreditRowFFI>?,
    rowsCount: UInt,
    heightsPtr: UnsafePointer<IncomingCreditResumeHeightFFI>?,
    heightsCount: UInt,
    gapsPtr: UnsafePointer<IncomingCreditGapFFI>?,
    gapsCount: UInt
) -> Int32 {
    // A refusal, never a silent success: the heights would move past what was not stored.
    guard let context, let walletIdPtr,
          let rows = elements(rowsPtr, rowsCount),
          let heights = elements(heightsPtr, heightsCount),
          let gaps = elements(gapsPtr, gapsCount) else {
        return 1
    }
    let walletId = Data(bytes: walletIdPtr, count: 32)
    let stored = handler(context).persistIncomingCredits(
        walletId: walletId,
        credits: rows.map {
            IncomingCredit(
                identityId: data32($0.identity_id),
                stateTransitionHash: data32($0.state_transition_hash),
                senderId: data32($0.sender_id),
                blockHeight: $0.block_height,
                blockTimeMs: $0.block_time_ms,
                amount: $0.has_amount ? $0.amount : nil)
        },
        heights: heights.map { .init(identityId: data32($0.identity_id), height: $0.height) },
        gaps: gaps.map {
            .init(
                identityId: data32($0.identity_id),
                fromHeight: $0.has_from_height ? $0.from_height : nil,
                toHeight: $0.to_height)
        })
    return stored ? 0 : 1
}

/// C shim for `on_load_incoming_credit_resume_heights_fn`. The buffer goes back through
/// `loadIncomingCreditResumeHeightsFreeCallback`; an empty answer allocates none.
func loadIncomingCreditResumeHeightsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    outHeights: UnsafeMutablePointer<UnsafePointer<IncomingCreditResumeHeightFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletIdPtr, let outHeights, let outCount else { return 1 }
    outHeights.pointee = nil
    outCount.pointee = 0
    let walletId = Data(bytes: walletIdPtr, count: 32)
    guard let heights = handler(context).loadIncomingCreditResumeHeights(walletId: walletId) else {
        return 1
    }
    if heights.isEmpty { return 0 }
    let buffer = UnsafeMutablePointer<IncomingCreditResumeHeightFFI>.allocate(
        capacity: heights.count)
    for (index, height) in heights.enumerated() {
        var entry = IncomingCreditResumeHeightFFI()
        Swift.withUnsafeMutableBytes(of: &entry.identity_id) { $0.copyBytes(from: height.identityId) }
        entry.height = height.height
        buffer.advanced(by: index).initialize(to: entry)
    }
    outHeights.pointee = UnsafePointer(buffer)
    outCount.pointee = UInt(heights.count)
    return 0
}

/// C shim for `on_load_incoming_credit_resume_heights_free_fn`.
func loadIncomingCreditResumeHeightsFreeCallback(
    context: UnsafeMutableRawPointer?,
    heights: UnsafePointer<IncomingCreditResumeHeightFFI>?,
    count: UInt
) {
    heights?.deallocate()
}
