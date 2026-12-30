import Foundation
import SwiftDashSDK

/// The Core-funded identity top-ups this app is running, hosted on
/// `PlatformWalletManager` so that one survives the view that started it.
///
/// It keeps a second resume of the same lock from starting beside the first,
/// tells the list of unfinished locks which rows belong to a running top-up
/// (Rust lists those too), and keeps the result of a resume started from the
/// list until the user has seen it.
@MainActor
final class IdentityTopUpCoordinator: ObservableObject {
    enum Flow: Hashable, Sendable {
        /// A top-up of the identity with a new asset lock. The SDK does not
        /// name the lock it builds, so the flow is known by who it pays.
        case newLock(walletId: Data, identityId: Data)
        /// The resume of an unfinished lock, or the assignment of the
        /// identity it pays, which comes right before one.
        case resume(UnfinishedAssetLocksModel.Row.ID)
    }

    /// How a resume started from the list ended.
    struct Outcome: Identifiable {
        enum Result {
            case toppedUp(ManagedPlatformWallet.IdentityTopUpResult)
            case failed(PaymentFailure)
        }

        let id = UUID()
        let outPoint: AssetLockBuiltOutPoint
        let result: Result
    }

    /// The lock is being resumed already.
    struct AlreadyResuming: LocalizedError {
        var errorDescription: String? { "This asset lock is being resumed already. Wait for that to finish." }
    }

    /// The running top-ups. A `newLock` flow can be in it twice: Rust refuses
    /// a second top-up of an identity while the first one's lock is
    /// unfinished, but only once it was asked, and not after the user chose to
    /// pay anyway.
    @Published private(set) var running: [Flow] = []
    /// How many top-ups have ended. Counted, because one that ends while
    /// another starts can leave `running` as it was.
    @Published private(set) var endedCount = 0
    /// The ended resumes the user has not acknowledged, oldest first.
    @Published private(set) var outcomes: [Outcome] = []

    /// Whether a rebuild of the SDK would run beside a top-up.
    var hasInFlightTopUps: Bool { !running.isEmpty }

    /// Whether a running top-up is paying with the row's lock, or may be: a
    /// top-up with a new lock is known only by the identity it pays, so every
    /// lock for that identity waits for it.
    func isRunning(_ row: UnfinishedAssetLocksModel.Row) -> Bool {
        if running.contains(.resume(row.id)) { return true }
        guard case .topUpIdentity(let identityId) = row.lock.action else { return false }
        return running.contains(.newLock(walletId: row.walletId, identityId: identityId))
    }

    /// Runs a top-up a screen awaits itself, listed as running meanwhile.
    /// Throws `AlreadyResuming`, without running `body`, for a lock that is
    /// being resumed.
    func run<Value: Sendable>(
        _ flow: Flow,
        _ body: @MainActor () async throws -> Value
    ) async throws -> Value {
        guard begin(flow) else { throw AlreadyResuming() }
        defer { end(flow) }
        return try await body()
    }

    /// Resumes the row's lock with `body` and keeps the result in `outcomes`.
    /// Returns `nil`, without running anything, for a lock that is being
    /// resumed. The result is for showing only: Rust stores the balance, and
    /// keeps a newer one it already has.
    @discardableResult
    func resume(
        _ lock: UnfinishedAssetLocksModel.Row.ID,
        body: @escaping @MainActor () async throws -> ManagedPlatformWallet.IdentityTopUpResult
    ) -> Task<Void, Never>? {
        guard begin(.resume(lock)) else { return nil }
        return Task {
            defer { end(.resume(lock)) }
            do {
                outcomes.append(Outcome(outPoint: lock.outPoint, result: .toppedUp(try await body())))
            } catch {
                outcomes.append(Outcome(outPoint: lock.outPoint, result: .failed(PaymentFailure(error))))
            }
        }
    }

    func acknowledge(_ outcome: Outcome.ID) {
        outcomes.removeAll { $0.id == outcome }
    }

    private func begin(_ flow: Flow) -> Bool {
        if case .resume = flow, running.contains(flow) { return false }
        running.append(flow)
        return true
    }

    private func end(_ flow: Flow) {
        guard let index = running.firstIndex(of: flow) else { return }
        running.remove(at: index)
        endedCount += 1
    }
}
