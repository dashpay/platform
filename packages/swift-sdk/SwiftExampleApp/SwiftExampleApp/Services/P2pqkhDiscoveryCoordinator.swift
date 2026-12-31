import Combine
import Foundation
import ObjectiveC
import SwiftDashSDK

/// Starts the searches for the post-quantum (P2PQKH) Platform addresses of one
/// manager's wallets, and keeps how the last one of each wallet ended for
/// `PostQuantumAddressesView`.
///
/// Each search is one `PlatformWalletManager.discoverP2pqkhAddresses` call,
/// and what it derives and syncs is Rust's to decide. This only says when to
/// call: once per wallet a manager loads, after a restore, and on request.
/// Searches of one manager run one after another, as they take turns at the
/// same balance sync anyway.
///
/// A search never throws at its starter: a failure is a `State` to show.
@MainActor
final class P2pqkhDiscoveryCoordinator: ObservableObject {
    enum State: Equatable {
        /// Running, or waiting for another wallet's search to end.
        case searching
        case ended(P2pqkhDiscovery)
        case failed(String)
    }

    typealias Search = @MainActor (_ walletId: Data, _ stop: P2pqkhDiscoveryStop) async throws -> P2pqkhDiscovery

    /// The last search of each wallet; none for a wallet not searched since
    /// its manager was made.
    @Published private(set) var states: [Data: State] = [:]

    private struct Run {
        let walletId: Data
        let stop: P2pqkhDiscoveryStop
        /// Stopped by a pause, so it is due again after it.
        var isPaused = false
    }

    private let search: Search
    private var runs: [UUID: Run] = [:]
    /// The newest run of each wallet, the one its state speaks for.
    private var newestRun: [Data: UUID] = [:]
    /// Ends when every run started so far has.
    private var lastRun: Task<Void, Never>?
    /// Wallets to search once nothing pauses the searches.
    private var due: Set<Data> = []
    /// Wallets whose failed search was started again by itself. Not a second
    /// time, until a search is asked for or reaches an end of its own.
    private var retried: Set<Data> = []
    private var syncEvents: AnyCancellable?
    private var isInBackground = false
    private var holds = 0

    private var isPaused: Bool { isInBackground || holds > 0 }

    init(search: @escaping Search) {
        self.search = search
    }

    /// Search each of `walletIds` this manager has not searched yet.
    func searchOnce(walletIds: some Sequence<Data>) {
        for walletId in walletIds where states[walletId] == nil && !due.contains(walletId) {
            startSearch(walletId: walletId)
        }
    }

    /// Search a wallet, after the searches already started. Costs next to
    /// nothing when the last one was complete.
    func startSearch(walletId: Data) {
        retried.remove(walletId)
        begin(walletId)
    }

    private func begin(_ walletId: Data) {
        guard !isPaused else {
            due.insert(walletId)
            return
        }
        let id = UUID()
        let stop = P2pqkhDiscoveryStop()
        runs[id] = Run(walletId: walletId, stop: stop)
        newestRun[walletId] = id
        states[walletId] = .searching
        let previous = lastRun
        lastRun = Task {
            await previous?.value
            let state: State
            do {
                state = .ended(try await search(walletId, stop))
            } catch {
                state = .failed(error.localizedDescription)
                SDKLogger.error(
                    "Search for post-quantum addresses failed: \(error.localizedDescription)")
            }
            finish(id, state)
        }
    }

    /// Search the wallets whose last search failed once more, now that a
    /// regular balance pass succeeded for them.
    ///
    /// With SPV as the only quorum source no proof verifies until SPV can
    /// serve the keys, so the search at launch fails. A pass that succeeded is
    /// the best sign the app gets that it can now, and no proof of it: Rust
    /// lets a pass succeed whose query for the recent changes failed. A retry
    /// spent on such a pass leaves the wallet as `.failed`, with the warning
    /// and the button to search again.
    func balancePassSucceeded(for walletIds: [Data]) {
        for walletId in walletIds {
            guard case .failed = states[walletId], retried.insert(walletId).inserted else { continue }
            begin(walletId)
        }
    }

    /// Follow the balance passes of the manager this belongs to.
    func follow(_ events: some Publisher<PlatformAddressSyncEvent?, Never>) {
        syncEvents = events.sink { [weak self] event in
            let succeeded = event?.walletResults.filter(\.success).map(\.walletId) ?? []
            MainActor.assumeIsolated { self?.balancePassSucceeded(for: succeeded) }
        }
    }

    private func finish(_ id: UUID, _ state: State) {
        guard let run = runs.removeValue(forKey: id), newestRun[run.walletId] == id else { return }
        newestRun[run.walletId] = nil
        states[run.walletId] = state
        let isDueAgain: Bool
        switch state {
        case .ended(let discovery):
            isDueAgain = discovery.end == .stopped
            // A stopped one goes on later, and is still the same retry.
            if !isDueAgain { retried.remove(run.walletId) }
        // A pass can fail before the search sees its stop.
        case .failed: isDueAgain = true
        case .searching: isDueAgain = false
        }
        if run.isPaused, isDueAgain {
            due.insert(run.walletId)
            startDueSearches()
        }
    }

    // MARK: - Pausing

    /// Stop the searches when the app goes to the background, where they
    /// would hold the seed, and start the stopped ones again when it returns.
    func setInBackground(_ inBackground: Bool) {
        guard isInBackground != inBackground else { return }
        isInBackground = inBackground
        if inBackground { stopRuns() } else { startDueSearches() }
    }

    /// Run `body` with no search running, and start the stopped ones again
    /// after it. For `deleteWallet` and `removeIdentityFromLiveWallets`, which
    /// the manager refuses while a search runs. Waits for the balance pass
    /// under way, if any.
    func withSearchesPaused<T>(_ body: () throws -> T) async rethrows -> T {
        holds += 1
        defer {
            holds -= 1
            startDueSearches()
        }
        stopRuns()
        await lastRun?.value
        return try body()
    }

    /// Drop what is kept for a wallet that was deleted.
    func forgetWallet(walletId: Data) {
        states[walletId] = nil
        newestRun[walletId] = nil
        due.remove(walletId)
        retried.remove(walletId)
    }

    private func stopRuns() {
        for id in runs.keys {
            runs[id]?.isPaused = true
            runs[id]?.stop.stop()
        }
    }

    private func startDueSearches() {
        guard !isPaused else { return }
        let walletIds = due
        due = []
        walletIds.forEach(begin)
    }
}

extension P2pqkhDiscoveryCoordinator.State {
    /// One line on the last search; `nil` is a wallet not searched yet.
    static func summary(_ state: Self?) -> String {
        switch state {
        case nil: "Not run yet"
        case .searching: "Searching"
        case .ended(let discovery) where discovery.isComplete: "Complete"
        case .ended(let discovery) where discovery.showsEveryCredit: "Nothing to find yet"
        case .ended: "Not complete"
        case .failed: "Failed"
        }
    }

    /// The warning that credits may be missing from the balance, with the
    /// reason. `nil` while a search runs, and when Rust says that the balance
    /// shows every credit; the end only words the reason.
    static func hint(_ state: Self?) -> String? {
        let reason: String
        switch state {
        case .searching:
            return nil
        case nil:
            reason = "this wallet's addresses have not been searched since the app started."
        case .failed(let message):
            reason = "the last search failed. \(message)"
        case .ended(let discovery):
            guard !discovery.showsEveryCredit else { return nil }
            switch discovery.end {
            case .unresolved:
                reason = "the network did not answer for every address."
            case .passLimit:
                reason = "the search reached its limit before it was done. Search again to go on from there."
            case .stopped:
                reason = "the search was stopped."
            case .syncClosed:
                reason = "the Platform address sync was reset or shut down during the search."
            case .complete, .networkWithoutAddressType, .notEnded:
                reason = "the search did not say that it found everything."
            }
        }
        return "Your post-quantum balance may be missing credits: \(reason)"
    }

    /// What to know about a search that is no reason to worry about the
    /// balance.
    static func note(_ state: Self?) -> String? {
        guard case .ended(let discovery) = state, discovery.showsEveryCredit,
            discovery.end == .networkWithoutAddressType
        else { return nil }
        return "This network does not have post-quantum addresses yet."
    }
}

/// Per-manager, in an associated object like `walletDrainCoordinator`: a
/// manager rebuilt for another SDK starts anew and searches its wallets again.
@MainActor
extension PlatformWalletManager {
    private static var p2pqkhDiscoveryCoordinatorKey: UInt8 = 0

    var p2pqkhDiscoveryCoordinator: P2pqkhDiscoveryCoordinator {
        if let existing = objc_getAssociatedObject(
            self, &PlatformWalletManager.p2pqkhDiscoveryCoordinatorKey
        ) as? P2pqkhDiscoveryCoordinator {
            return existing
        }
        // Weak: the manager owns the coordinator.
        let fresh = P2pqkhDiscoveryCoordinator { [weak self] walletId, stop in
            guard let self else {
                throw PlatformWalletError.invalidHandle("The wallet manager is gone")
            }
            return try await self.discoverP2pqkhAddresses(walletId: walletId, stop: stop)
        }
        fresh.follow($lastPlatformAddressSyncEvent)
        objc_setAssociatedObject(
            self, &PlatformWalletManager.p2pqkhDiscoveryCoordinatorKey, fresh,
            .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        return fresh
    }
}
