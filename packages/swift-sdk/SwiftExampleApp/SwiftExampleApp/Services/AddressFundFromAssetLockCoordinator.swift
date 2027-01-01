import Combine
import Foundation
import SwiftDashSDK

/// Singleton hub for in-flight platform-address funding attempts,
/// hosted on `PlatformWalletManager` so funds survive view
/// dismissal and network-toggle pressure.
///
/// Mirrors [`RegistrationCoordinator`] for the
/// `AddressFundingFromAssetLockTransition` flow. A top-up is keyed by
/// the wallet's address it credits — that's the
/// natural unit of work since a wallet can fund many addresses
/// concurrently and "next unused" address allocation happens
/// Rust-side per call — a payment to someone else by its recipient, and the
/// finishing of one by the lock that recorded its payees. The single-flight invariant prevents a user
/// from double-tapping the same address-funding submission during
/// the asset-lock broadcast window.
@MainActor
final class AddressFundFromAssetLockCoordinator: ObservableObject {
    typealias Destination = AddressFundFromAssetLockController.Destination

    /// Composite key — needs `Hashable` so the map can index by it.
    struct SlotKey: Hashable {
        let walletId: Data
        let destination: Destination
    }

    /// Active controllers keyed by slot. Stored as `@Published` so
    /// the "Pending Platform Top Ups" row on the Wallet Detail
    /// screen can observe map mutations via `objectWillChange`.
    @Published private(set) var controllers: [SlotKey: AddressFundFromAssetLockController] = [:]

    /// Per-slot subscriptions that forward each controller's
    /// `objectWillChange` (fired on a `phase` transition) to this
    /// coordinator's own `objectWillChange`.
    ///
    /// The `@Published controllers` map only re-publishes on
    /// insert/remove, NOT when a controller already in the map flips
    /// phase (`.inFlight → .failed`/`.completed`, or a `.failed`-slot
    /// retry that reuses the controller). A view that observes only the
    /// coordinator — e.g. the wallet-detail "Pending Top Ups" list, whose
    /// Resume gate reads controller `phase` — would otherwise render from
    /// stale phase state across those transitions. Keyed by slot so the
    /// subscription is torn down with the controller it tracks.
    private var phaseObservers: [SlotKey: AnyCancellable] = [:]

    /// Retention sweeps still running. Tests wait on it to know that a sweep
    /// ended.
    private(set) var runningRetentionSweeps = 0

    /// How long a completed controller stays listed, in seconds.
    private let completedRetention: TimeInterval

    init(completedRetention: TimeInterval = 30) {
        self.completedRetention = completedRetention
    }

    /// True when at least one slot is currently in flight (phase
    /// `.inFlight`). Used by the network toggle's `.disabled(_:)`
    /// modifier — switching testnet ↔ mainnet mid-flight tears down
    /// the FFI manager and would abort the in-flight call.
    var hasInFlightFundings: Bool {
        controllers.contains { _, controller in
            if case .inFlight = controller.phase { return true }
            return false
        }
    }

    /// Look up the controller for a slot if one exists. Returns
    /// `nil` when there's no active funding for the slot — callers
    /// use that to decide whether to spawn a new controller or
    /// reuse the existing one.
    func controller(
        walletId: Data,
        destination: Destination
    ) -> AddressFundFromAssetLockController? {
        controllers[SlotKey(walletId: walletId, destination: destination)]
    }

    /// Snapshot of every active controller, sorted by recency of
    /// last submit (most recent first). Used by the "Pending
    /// Platform Funding" row so dismissed-but-still-running flows
    /// remain reachable.
    func activeControllers() -> [AddressFundFromAssetLockController] {
        controllers.values.sorted { lhs, rhs in
            (lhs.lastSubmittedAt ?? .distantPast) > (rhs.lastSubmittedAt ?? .distantPast)
        }
    }

    /// Start a funding for the slot, or reuse an existing
    /// controller if one is already in flight for it. Returns the
    /// controller for `FundFromAssetLockPlatformAddressView` to bind a
    /// `AddressFundFromAssetLockProgressView` against.
    ///
    /// Single-flighting is enforced here at the coordinator level
    /// because the controller's `submit()` only guards within its
    /// own phase machine — without a phase check before fresh-slot
    /// creation, a second tap during the FFI window would race two
    /// FFI calls for the same asset lock.
    func startFunding(
        walletId: Data,
        destination: Destination,
        resuming: AssetLockBuiltOutPoint? = nil,
        preSubmitConsumedOutpoints: Set<String>? = nil,
        builtLock: BuiltOutPointRecorder? = nil,
        body: @escaping () async throws -> UInt64?
    ) -> AddressFundFromAssetLockController {
        start(
            .funding, walletId: walletId, destination: destination, resuming: resuming,
            preSubmitConsumedOutpoints: preSubmitConsumedOutpoints, builtLock: builtLock, body: body)
    }

    /// Start taking back the payment `lock` was built for, or reuse the
    /// controller of the lock's slot: the slot of `.recordedPayees`, so it
    /// never runs beside the payment itself.
    func startRefund(
        walletId: Data,
        of lock: AssetLockBuiltOutPoint,
        body: @escaping () async throws -> Void
    ) -> AddressFundFromAssetLockController {
        start(.refund, walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock) {
            try await body()
            // Rust reports no balance for a refund.
            return nil
        }
    }

    /// The failed refund of `lock` that Try Again can run, `nil` when there is
    /// none. The form shows it when it cannot check the payment: Rust answers
    /// that check with "already used" for a refund that went through and could
    /// not be stored, and only running the refund again stores it.
    func refundToTryAgain(walletId: Data, of lock: AssetLockBuiltOutPoint) -> AddressFundFromAssetLockController? {
        guard let controller = controller(walletId: walletId, destination: .recordedPayees(of: lock)),
              case .refundFailed = controller.phase else { return nil }
        return controller
    }

    /// Run a failed refund again in its slot. A no-op once another controller
    /// took the slot. Returns whether it started.
    @discardableResult
    func retryRefund(_ controller: AddressFundFromAssetLockController) -> Bool {
        let key = SlotKey(walletId: controller.walletId, destination: controller.destination)
        guard controllers[key] === controller, controller.submitRefundAgain() else { return false }
        scheduleRetentionSweep(key: key, controller: controller)
        return true
    }

    private func start(
        _ operation: AddressFundFromAssetLockController.Operation,
        walletId: Data,
        destination: Destination,
        resuming: AssetLockBuiltOutPoint?,
        preSubmitConsumedOutpoints: Set<String>? = nil,
        builtLock: BuiltOutPointRecorder? = nil,
        body: @escaping () async throws -> UInt64?
    ) -> AddressFundFromAssetLockController {
        let key = SlotKey(walletId: walletId, destination: destination)
        // Finishing or taking back a payment settles the attempt that built its
        // lock: that one's slot is then free for another payment.
        let body: () async throws -> UInt64? = { [weak self] in
            let newBalance = try await body()
            if case .recordedPayees(let lock) = destination {
                self?.dropAttempt(thatBuilt: lock, walletId: walletId)
            }
            return newBalance
        }
        if let existing = controllers[key] {
            switch existing.phase {
            case .completed where destination.isSomeoneElse:
                // Another payment to the same recipient: the result of the
                // earlier one must not stand for it. Replaced below.
                break
            case .inFlight, .completed:
                // Active or just-completed — don't re-enter. Returning
                // the existing controller lets the caller bind to its
                // progress / terminal state without disrupting it.
                return existing
            case .failed where !existing.permitsSubmit(operation, resuming: resuming),
                 .refundFailed where !existing.permitsSubmit(operation, resuming: resuming):
                // The failure's class forbids this operation (the payment
                // may have left, or it holds a lock this call does not
                // resume): keep the failed state instead of paying again.
                return existing
            case .idle, .failed, .refundFailed:
                // Legitimate restart paths: a retry the failure's class
                // allows, the resume of the lock it holds, or a refund.
                existing.submit(
                    operation, resuming: resuming, preSubmitConsumedOutpoints: preSubmitConsumedOutpoints,
                    builtLock: builtLock, body: body)
                // The first attempt's sweep ends when it sees `.failed`,
                // so the retry needs its own: without one, a retry that
                // succeeds would hold the slot until the user taps Done.
                // A retry within the first sweep's poll interval leaves
                // both running, which is harmless: each one checks and
                // removes in one step, and only its own controller.
                scheduleRetentionSweep(key: key, controller: existing)
                return existing
            }
        }
        let controller = AddressFundFromAssetLockController(
            walletId: walletId,
            destination: destination
        )
        controllers[key] = controller
        // Forward this controller's phase transitions to observers of the
        // coordinator (see `phaseObservers`). Registered before `submit()`
        // so the initial `.idle → .inFlight` flip re-publishes too.
        phaseObservers[key] = controller.objectWillChange.sink { [weak self] _ in
            self?.objectWillChange.send()
        }
        controller.submit(
            operation, resuming: resuming, preSubmitConsumedOutpoints: preSubmitConsumedOutpoints,
            builtLock: builtLock, body: body)
        scheduleRetentionSweep(key: key, controller: controller)
        return controller
    }

    /// Whether a new payment to someone else's `address` would start now, and not
    /// show the attempt that holds the recipient's slot.
    func startsNewPayment(walletId: Data, to address: Data) -> Bool {
        guard let existing = controller(walletId: walletId, destination: .someoneElse(address: address))
        else { return true }
        if case .completed = existing.phase { return true }
        return existing.permitsSubmit(.funding, resuming: nil)
    }

    /// Drops the failed payment to someone else that built `lock`, once the lock
    /// was used to its end from another slot.
    private func dropAttempt(thatBuilt lock: AssetLockBuiltOutPoint, walletId: Data) {
        for (key, controller) in controllers where key.walletId == walletId {
            guard key.destination.isSomeoneElse, case .failed = controller.phase,
                  controller.knownLockOutPoint == lock.outPointHex else { continue }
            controllers.removeValue(forKey: key)
            phaseObservers.removeValue(forKey: key)
        }
    }

    /// Manually drop a controller from the map. Used by the UI's
    /// "Dismiss" action on a `.failed` row (failures stay
    /// indefinitely until acknowledged so the user can read the
    /// error) and its "Done" after a completion.
    ///
    /// A failed slot is dropped only when its failure releases it
    /// (`PaymentFailure.holdsSlot`, any `.notSent`): `startFunding` gates a
    /// restart only on a slot it still holds, so dropping a failure that may
    /// have left, holds a lock, or has no class would let a fresh lock be
    /// funded for the same recipient. Such a slot stays until its lock is
    /// resumed, the user releases it after reconciling (`release`), or the
    /// app restarts. A failed refund is kept while it, or the payment before
    /// it, may have gone through and no used lock was reported
    /// (`isDismissible`). A funding in flight is
    /// never dropped either: a retry may have started since the button was
    /// drawn, and a second funding could then run beside it. A no-op once
    /// another controller took the slot. Returns whether the controller was
    /// dropped
    /// (← `ShieldedFundFromAssetLockCoordinator.dismiss`).
    @discardableResult
    func dismiss(_ controller: AddressFundFromAssetLockController) -> Bool {
        let key = SlotKey(walletId: controller.walletId, destination: controller.destination)
        guard controllers[key] === controller, controller.isDismissible else { return false }
        controllers.removeValue(forKey: key)
        phaseObservers.removeValue(forKey: key)
        return true
    }

    /// The exit of a hold `dismiss` refuses, once the user reconciled the
    /// original payment from the history: drops a `.failed` controller only
    /// when its failure holds the slot without a held lock
    /// (`PaymentFailure.releasableAfterReconciliation`). A held lock is
    /// resumed instead. Returns whether the controller was dropped.
    @discardableResult
    func release(_ controller: AddressFundFromAssetLockController) -> Bool {
        let key = SlotKey(walletId: controller.walletId, destination: controller.destination)
        guard controllers[key] === controller, case .failed(let failure) = controller.phase,
              failure.releasableAfterReconciliation else {
            return false
        }
        controllers.removeValue(forKey: key)
        phaseObservers.removeValue(forKey: key)
        return true
    }

    // MARK: - Retention sweep

    /// Auto-purge `.completed` controllers `completedRetention` seconds
    /// after the success transition so the wallet's Pending list doesn't
    /// accumulate stale rows. `.failed` controllers stay indefinitely
    /// until the user dismisses them. Same shape as
    /// `ShieldedFundFromAssetLockCoordinator`.
    private func scheduleRetentionSweep(
        key: SlotKey,
        controller: AddressFundFromAssetLockController
    ) {
        runningRetentionSweeps += 1
        Task { [weak self, weak controller] in
            defer { self?.runningRetentionSweeps -= 1 }
            guard let controller = controller else { return }
            var completedAt: Date?
            while !Task.isCancelled {
                let observedCompletedAt = completedAt
                // Ownership, phase and removal in ONE main-actor step. Split
                // across steps, a retry could put this controller back in
                // flight, or a new funding could take the slot, between the
                // check and the removal. A replacement's own sweep is then
                // in charge, so this one stops without touching the slot.
                let step: RetentionSweepStep = await MainActor.run {
                    guard let coordinator = self, coordinator.controllers[key] === controller else {
                        return .stop
                    }
                    switch controller.phase {
                    case .completed:
                        let now = Date()
                        guard let at = observedCompletedAt else {
                            return .watch(completedAt: now)
                        }
                        guard now.timeIntervalSince(at) >= coordinator.completedRetention else {
                            return .watch(completedAt: at)
                        }
                        coordinator.controllers.removeValue(forKey: key)
                        coordinator.phaseObservers.removeValue(forKey: key)
                        return .stop
                    case .failed, .refundFailed:
                        return .stop
                    case .idle, .inFlight:
                        return .watch(completedAt: nil)
                    }
                }
                guard case .watch(let next) = step else { return }
                completedAt = next
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
        }
    }

    /// What one retention-sweep check decided.
    private enum RetentionSweepStep: Sendable {
        /// Keep watching; `completedAt` is when the controller was first
        /// seen completed, `nil` while it is not.
        case watch(completedAt: Date?)
        /// Exit: the slot was purged, failed, or is not this controller's.
        case stop
    }
}
