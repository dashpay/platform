import Foundation
import SwiftDashSDK

/// One wallet's unfinished asset locks, as `UnfinishedAssetLocksModel` reads
/// them. A protocol so that tests hand in their own answers.
protocol UnfinishedAssetLocksSource: Sendable {
    var walletId: Data { get }
    func unfinishedAssetLocks() async throws -> [UnfinishedAssetLock]
    func refreshUnfinishedAssetLocks() async throws -> UnfinishedAssetLocksRefresh
    func assetLockStuckReason(of outPoint: AssetLockBuiltOutPoint) async throws -> AssetLockStuckReason?
    func giveUpUnsentAssetLock(outPoint: AssetLockBuiltOutPoint) async throws
}

extension ManagedPlatformWallet: UnfinishedAssetLocksSource {}

/// The unfinished identity asset locks of every wallet of one manager, for
/// the Identities tab.
///
/// Rust decides which locks are unfinished and what takes each of them
/// further. This model only asks it, keeps the last answer and says what
/// Platform could not be asked about.
@MainActor
final class UnfinishedAssetLocksModel: ObservableObject {
    struct Row: Identifiable, Equatable, Sendable {
        struct ID: Hashable, Sendable {
            let walletId: Data
            let outPoint: AssetLockBuiltOutPoint
        }

        let walletId: Data
        let lock: UnfinishedAssetLock
        /// Why Rust could not finish the lock's Core part by itself so far.
        var stuckReason: AssetLockStuckReason?

        var id: ID { ID(walletId: walletId, outPoint: lock.outPoint) }
    }

    /// The rows, wallet by wallet, in Rust's order.
    @Published private(set) var rows: [Row] = []
    /// Whether Platform is being asked which of the locks are used.
    @Published private(set) var isChecking = false
    /// The locks the last check got no answer about, over all wallets.
    @Published private(set) var unanswered = UnfinishedAssetLocksRefresh(readFailed: 0, notServed: 0)
    /// Why the last read of a wallet's list failed. Its earlier rows stay.
    @Published private(set) var readError: String?
    /// Why the last check of a wallet failed as a whole.
    @Published private(set) var checkError: String?

    private var latestRead = 0
    private var requestedCheck: [any UnfinishedAssetLocksSource]?
    private var runningCheck: Task<Void, Never>?

    /// Whether Rust still works on the Core part of a listed lock, so what a
    /// row says can change with nothing stored.
    var isWaitingForProofs: Bool {
        rows.contains { $0.lock.status == .built || $0.lock.status == .broadcast }
    }

    /// Reads the lists again from what the wallets hold, without the network.
    func reload(from sources: [any UnfinishedAssetLocksSource]) async {
        latestRead += 1
        let read = latestRead
        var fresh: [Row] = []
        var failure: String?
        for source in sources {
            let walletId = source.walletId
            do {
                var read: [Row] = []
                for lock in try await source.unfinishedAssetLocks() {
                    let reason = try await source.assetLockStuckReason(of: lock.outPoint)
                    read.append(Row(walletId: walletId, lock: lock, stuckReason: reason))
                }
                fresh += read
            } catch {
                failure = error.localizedDescription
                fresh += rows.filter { $0.walletId == walletId }
            }
        }
        // A read started later has the newer answer.
        guard read == latestRead else { return }
        // Read every few seconds while a lock waits, so publish changes only.
        if rows != fresh { rows = fresh }
        if readError != failure { readError = failure }
    }

    /// Gives up the lock of `row`, which Rust leaves unsent as too small, and
    /// reads the lists again, also when Rust refused: what the row says may
    /// have changed.
    func giveUp(_ row: Row, from sources: [any UnfinishedAssetLocksSource]) async throws {
        guard let source = sources.first(where: { $0.walletId == row.walletId }) else {
            throw SDKError.invalidState("The wallet of this asset lock is not loaded.")
        }
        let outcome: Result<Void, Error>
        do {
            outcome = .success(try await source.giveUpUnsentAssetLock(outPoint: row.lock.outPoint))
        } catch {
            outcome = .failure(error)
        }
        await reload(from: sources)
        try outcome.get()
    }

    /// Shows what the wallets hold, asks Platform which of the locks are used,
    /// then shows what is left. Returns once that is done.
    ///
    /// A request made while a check runs starts one more after it, with the
    /// latest `sources`: what it wants to see (a resume that just ended, a
    /// wallet that just loaded) may be newer than the running check's reads.
    func refresh(from sources: [any UnfinishedAssetLocksSource]) async {
        requestedCheck = sources
        let task = runningCheck ?? Task {
            while let sources = requestedCheck {
                requestedCheck = nil
                await check(sources)
            }
            runningCheck = nil
        }
        runningCheck = task
        await task.value
    }

    private func check(_ sources: [any UnfinishedAssetLocksSource]) async {
        isChecking = true
        defer { isChecking = false }
        await reload(from: sources)
        var readFailed = 0
        var notServed = 0
        var failure: String?
        await withTaskGroup(of: Result<UnfinishedAssetLocksRefresh, Error>.self) { group in
            for source in sources {
                group.addTask {
                    do {
                        return .success(try await source.refreshUnfinishedAssetLocks())
                    } catch {
                        return .failure(error)
                    }
                }
            }
            for await answer in group {
                switch answer {
                case .success(let refresh):
                    readFailed += refresh.readFailed
                    notServed += refresh.notServed
                case .failure(let error):
                    failure = error.localizedDescription
                }
            }
        }
        unanswered = UnfinishedAssetLocksRefresh(readFailed: readFailed, notServed: notServed)
        checkError = failure
        await reload(from: sources)
    }
}

extension UnfinishedAssetLocksModel {
    /// The rows of the two sections of the Identities tab.
    struct Sections: Equatable {
        var registrations: [Row] = []
        var topUps: [Row] = []
    }

    /// Whether a registration this app is running pays with the row's lock:
    /// by its slot (`runningRegistrations`) or as the lock it resumes
    /// (`resumedLocks`). Never for a top-up's lock.
    nonisolated static func isRunning(
        _ row: Row,
        runningRegistrations: Set<RegistrationCoordinator.SlotKey>,
        resumedLocks: Set<AssetLockBuiltOutPoint>
    ) -> Bool {
        switch row.lock.action {
        case .registerIdentity(let identityIndex), .registrationSlotTaken(let identityIndex):
            return runningRegistrations.contains(.init(walletId: row.walletId, identityIndex: identityIndex))
                || resumedLocks.contains(row.lock.outPoint)
        case .topUpIdentity, .loadIdentity, .assignRecipient:
            return false
        }
    }

    /// Splits the rows by Rust's action. Leaves out one thing only: the lock
    /// of a registration this app is running (`isRunning`). Rust lists it
    /// too, and it is already under Pending Registrations.
    nonisolated static func sections(
        of rows: [Row],
        runningRegistrations: Set<RegistrationCoordinator.SlotKey>,
        resumedLocks: Set<AssetLockBuiltOutPoint>
    ) -> Sections {
        var sections = Sections()
        for row in rows {
            switch row.lock.action {
            case .registerIdentity, .registrationSlotTaken:
                if !isRunning(row, runningRegistrations: runningRegistrations, resumedLocks: resumedLocks) {
                    sections.registrations.append(row)
                }
            case .topUpIdentity, .loadIdentity, .assignRecipient:
                sections.topUps.append(row)
            }
        }
        return sections
    }
}
