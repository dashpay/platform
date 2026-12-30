import Combine
import Foundation
import SwiftDashSDK

/// Singleton hub for in-flight identity registrations, hosted on
/// `PlatformWalletManager` so registrations survive view dismissal
/// and network-toggle pressure.
///
/// Why on PlatformWalletManager (not AppState):
/// - `PlatformWalletManager` is the per-network operational hub
///   and outlives any individual view's lifetime.
/// - `AppState` is a bootstrap host whose lifetime is the whole
///   app, but it doesn't own the wallet / FFI handle the
///   registration call needs.
/// - Registration state has the same lifetime as the
///   wallet/network pairing: switching networks blows away the
///   manager and any in-flight registrations belong to the prior
///   network anyway.
///
/// Keyed by `(walletId, identityIndex)`. The slot model enforces
/// "one registration in flight per identity slot" naturally because
/// the wallet's provisioning (`provisionNewIdentity`) hands a slot to
/// one new identity at a time.
@MainActor
final class RegistrationCoordinator: ObservableObject {
    /// Composite key — needs `Hashable` so the map can index by it.
    /// The `walletId` is treated as 32 raw bytes; the `identityIndex`
    /// is the HD slot the caller is registering against.
    struct SlotKey: Hashable {
        let walletId: Data
        let identityIndex: UInt32
    }

    /// Active controllers keyed by slot. Stored as `@Published` so
    /// the "Pending registrations" row on the identities tab can
    /// observe map mutations via `objectWillChange`.
    @Published private(set) var controllers: [SlotKey: IdentityRegistrationController] = [:]

    /// Per-slot subscriptions that forward each controller's phase changes
    /// to this coordinator's own `objectWillChange`, as
    /// `AddressFundFromAssetLockCoordinator` does. `controllers` only
    /// publishes an insert or a removal, so without them the network picker
    /// (`hasInFlightRegistrations`) would stay off after a registration ended.
    private var phaseObservers: [SlotKey: AnyCancellable] = [:]

    /// True when at least one slot is still holding itself against a
    /// fresh registration — exactly `controller.phase.isActive`
    /// (`.preparingKeys`, `.inFlight`, or `.unconfirmed`). Used by the
    /// network toggle's `.disabled(_:)` modifier.
    ///
    /// Two reasons a slot must hold this gate:
    /// - `.preparingKeys` / `.inFlight`: switching testnet ↔ mainnet
    ///   mid-flight tears down the FFI manager and would abort the
    ///   in-flight call mid-stream.
    /// - `.unconfirmed`: the identity is probably live on chain. The
    ///   wallet holds the slot it provisioned in memory, and after a
    ///   restart skips it only once Platform has an identity there (a
    ///   create still pending is not seen), so the live controller remains
    ///   a load-bearing guard until the identity row lands via sync.
    ///   Switching networks tears down the `PlatformWalletManager` and
    ///   with it this coordinator, dropping the controller (and the
    ///   Rust-side note reservation); the wallet could provision the same
    ///   HD slot again while the create is still pending, and a
    ///   re-submission would be rejected by the registered-key-hash
    ///   stateful check and burn the funded spend.
    ///
    /// Reading `isActive` directly (rather than re-listing the cases)
    /// keeps this gate from drifting from the phase model, mirroring
    /// `PendingRegistrationsList.isDismissable`. UX trade-off, by design
    /// (same as the dismissal gate): an `.unconfirmed` row blocks network
    /// switching until it becomes dismissable (the identity row arrives
    /// via sync) or the app restarts.
    var hasInFlightRegistrations: Bool { !runningSlots.isEmpty }

    /// The slots that hold themselves against a fresh registration
    /// (`controller.phase.isActive`). Their asset locks are left out of the
    /// Identities tab's Resumable Registrations, which lists what no flow of
    /// this app is running.
    var runningSlots: Set<SlotKey> {
        Set(controllers.filter { $1.phase.isActive }.keys)
    }

    /// The asset locks the running registrations resume, left out with
    /// `runningSlots`. The slot is not enough for one rebuilt from the chain:
    /// until Rust has recorded the slot it is resumed at, it lists the lock at
    /// the lowest free one, which that resume already made another.
    var resumedLocks: Set<AssetLockBuiltOutPoint> {
        Set(controllers.values.filter(\.phase.isActive).compactMap(\.resuming))
    }

    /// Look up the controller for a slot if one exists. Returns
    /// `nil` when there's no active registration for the slot —
    /// callers use that to decide whether to spawn a new controller
    /// or reuse the existing one.
    func controller(walletId: Data, identityIndex: UInt32) -> IdentityRegistrationController? {
        controllers[SlotKey(walletId: walletId, identityIndex: identityIndex)]
    }

    /// What keeps a registration resuming `resuming` (`nil` for a fresh one)
    /// from starting on the slot: an earlier failure whose class refuses it,
    /// `nil` when it may start. A form that knows its slot asks before it
    /// submits and shows `RegistrationHold.message`; `startRegistration`
    /// would only hand back the earlier attempt.
    func holdAgainst(
        walletId: Data,
        identityIndex: UInt32,
        resuming: AssetLockBuiltOutPoint?
    ) -> RegistrationHold? {
        controller(walletId: walletId, identityIndex: identityIndex)?
            .phase.holdAgainst(resuming: resuming)
            .map { RegistrationHold(identityIndex: identityIndex, failure: $0) }
    }

    /// Snapshot of every active controller, sorted by recency of
    /// last submit (most recent first). Used by the "Pending
    /// registrations" row so dismissed-but-still-running flows
    /// remain reachable.
    func activeControllers() -> [IdentityRegistrationController] {
        controllers.values.sorted { lhs, rhs in
            (lhs.lastSubmittedAt ?? .distantPast) > (rhs.lastSubmittedAt ?? .distantPast)
        }
    }

    /// Start a registration for the slot, or reuse an existing
    /// controller if one is already in flight for it. Returns the
    /// controller for `CreateIdentityView` to bind a
    /// `RegistrationProgressView` against.
    ///
    /// Single-flighting is enforced here at the coordinator level
    /// (rather than just inside `IdentityRegistrationController.submit`)
    /// because the controller's `enterPreparingKeys()` unconditionally
    /// overwrites `phase`; without a phase check before that call, a
    /// second tap on the same slot during the FFI window would set
    /// `.inFlight → .preparingKeys → .inFlight`, racing two FFI calls
    /// for the same asset lock.
    ///
    /// `resuming` names the asset lock `body` resumes, `nil` for a fresh
    /// registration. A failed slot restarts only as its payment class
    /// allows (`PaymentFailure.permitsRestart`): any registration after a
    /// failure that releases the slot (any `.notSent`), a resume only of the
    /// lock a held failure names, nothing after one that may have left. A
    /// refused one hands back the failed controller and never runs `body`
    /// (`holdAgainst`). A resume that runs replaces the failures that hold
    /// its lock at another slot (`dropFailures`).
    func startRegistration(
        walletId: Data,
        identityIndex: UInt32,
        fundingKind: IdentityRegistrationController.FundingKind = .assetLock,
        resuming: AssetLockBuiltOutPoint? = nil,
        body: @escaping () async throws -> Data
    ) -> IdentityRegistrationController {
        let key = SlotKey(walletId: walletId, identityIndex: identityIndex)
        if let existing = controllers[key] {
            switch existing.phase {
            case .preparingKeys, .inFlight, .completed, .unconfirmed:
                // Active, just-completed, or unconfirmed — don't re-enter.
                // Returning the existing controller lets the caller bind to
                // its progress / terminal state without disrupting it. For
                // `.unconfirmed` in particular, re-submitting would race a
                // duplicate registration against an identity that's probably
                // already live on chain.
                return existing
            case .failed where !existing.phase.permitsSubmit(resuming: resuming):
                // The failure's class forbids this operation (the payment may
                // have left, or it holds a lock this call does not resume):
                // keep the failed state on screen instead of paying again.
                return existing
            case .idle, .failed:
                // Legitimate restart paths: a brand-new idle
                // controller (shouldn't happen via the standard
                // entry but safe to allow), a retry the failure's class
                // allows, or the resume of the lock it holds. After a
                // failure that sent nothing the wallet may give the slot out
                // again, for another funding source: that one gets its own
                // controller below, whose steps are its source's.
                guard existing.fundingKind == fundingKind else { break }
                dropFailures(holding: resuming, of: walletId, except: key)
                existing.enterPreparingKeys()
                existing.submit(resuming: resuming, body: body)
                scheduleRetentionSweep(key: key, controller: existing)
                return existing
            }
        }
        let controller = IdentityRegistrationController(
            walletId: walletId,
            identityIndex: identityIndex,
            fundingKind: fundingKind
        )
        dropFailures(holding: resuming, of: walletId, except: key)
        controllers[key] = controller
        phaseObservers[key] = controller.objectWillChange.sink { [weak self] _ in
            self?.objectWillChange.send()
        }
        controller.enterPreparingKeys()
        controller.submit(resuming: resuming, body: body)
        scheduleRetentionSweep(key: key, controller: controller)
        return controller
    }

    /// Manually drop a controller from the map. Used by the UI's
    /// "Dismiss" action on a `.failed` row (failures stay
    /// indefinitely until acknowledged so the user can read the
    /// error) and its "Done" after a completion.
    ///
    /// A failed slot is dropped only when its failure releases it
    /// (`PaymentFailure.holdsSlot`, any `.notSent`): `startRegistration`
    /// gates a restart only on a slot it still holds, so dropping a failure
    /// that may have left, holds a lock, or has no class would let a fresh
    /// registration pay again on the same index. Such a slot stays until its
    /// lock is resumed, the user releases it after reconciling (`release`),
    /// or the app restarts. Returns whether the controller was dropped.
    @discardableResult
    func dismiss(walletId: Data, identityIndex: UInt32) -> Bool {
        let key = SlotKey(walletId: walletId, identityIndex: identityIndex)
        if let controller = controllers[key], case .failed(let failure) = controller.phase,
           failure.holdsSlot {
            return false
        }
        remove(key)
        return true
    }

    /// The exit of a hold `dismiss` refuses, once the user reconciled the
    /// original payment from the history: drops a `.failed` controller only
    /// when its failure holds the slot without a held lock
    /// (`PaymentFailure.releasableAfterReconciliation`). A held lock is
    /// resumed instead. Returns whether the controller was dropped.
    @discardableResult
    func release(walletId: Data, identityIndex: UInt32) -> Bool {
        let key = SlotKey(walletId: walletId, identityIndex: identityIndex)
        guard let controller = controllers[key], case .failed(let failure) = controller.phase,
              failure.releasableAfterReconciliation else {
            return false
        }
        remove(key)
        return true
    }

    /// Drops the failures that hold `lock` at another slot of the wallet, as
    /// `lock` starts to be resumed at the slot `key`. Rust names another slot
    /// for a lock rebuilt from the chain when Platform has an identity at the
    /// one it was refused at. The new attempt holds the lock from here on,
    /// and `dismiss` would keep the old one until the app restarts.
    private func dropFailures(holding lock: AssetLockBuiltOutPoint?, of walletId: Data, except key: SlotKey) {
        guard let lock else { return }
        for (other, controller) in controllers where other != key && other.walletId == walletId {
            if case .failed(let failure) = controller.phase, failure.heldLock == lock {
                remove(other)
            }
        }
    }

    private func remove(_ key: SlotKey) {
        controllers.removeValue(forKey: key)
        phaseObservers.removeValue(forKey: key)
    }

    // MARK: - Retention sweep

    /// Auto-purge `.completed` controllers ~30s after the success
    /// transition so the home tab's pending list doesn't accumulate
    /// stale rows. `.failed` controllers stay indefinitely until
    /// the user dismisses them (their error message is the only
    /// surface where the failure is reported).
    private func scheduleRetentionSweep(
        key: SlotKey,
        controller: IdentityRegistrationController
    ) {
        // Observe phase transitions on the controller and arm a
        // 30s sweep after a `.completed` flip. `Combine`'s sink is
        // overkill for a single observer — we poll via a Task that
        // re-checks every second until either:
        //   - the controller is gone (already dismissed), or
        //   - 30s have elapsed since the success transition.
        Task { [weak self, weak controller] in
            guard let controller = controller else { return }
            var completedAt: Date?
            while !Task.isCancelled {
                let phase = await MainActor.run { controller.phase }
                switch phase {
                case .completed:
                    if completedAt == nil {
                        completedAt = Date()
                    } else if let at = completedAt,
                              Date().timeIntervalSince(at) >= 30 {
                        await MainActor.run {
                            self?.remove(key)
                        }
                        return
                    }
                case .failed, .unconfirmed:
                    // Keep indefinitely; the user dismisses manually via the
                    // "Dismiss" action (for `.failed`, only a failure that
                    // releases its slot; for `.unconfirmed`, only after the
                    // identity row appears via sync). Return so the poll loop
                    // doesn't spin.
                    return
                default:
                    completedAt = nil
                }
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
        }
    }
}
