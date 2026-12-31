import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What `CreateIdentityView` resumes, and which registrations hold their
/// slot. The list of locks to resume is Rust's; `UnfinishedAssetLocksTests`
/// covers how the app shows it.
final class CreateIdentityResumableTests: XCTestCase {

    // MARK: - what the form resumes

    private func row(_ action: UnfinishedAssetLock.Action) throws -> UnfinishedAssetLocksModel.Row {
        let outPoint = try XCTUnwrap(AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0x11, count: 36)))
        return .init(
            walletId: Data(repeating: 0xA1, count: 32),
            lock: UnfinishedAssetLock(
                outPoint: outPoint,
                fundingType: .identityRegistration,
                status: .built,
                amountDuffs: 1_000_000,
                action: action
            )
        )
    }

    /// The slot is the one Rust's action names, and the lock is Rust's row.
    func testShouldResumeARegistrationAtTheSlotRustNames() throws {
        let row = try row(.registerIdentity(identityIndex: 7))
        let resumed = try XCTUnwrap(ResumedRegistration(row))
        XCTAssertEqual(resumed.walletId, row.walletId)
        XCTAssertEqual(resumed.identityIndex, 7)
        XCTAssertEqual(resumed.lock, row.lock)
    }

    /// Submitting a lock whose slot another identity took costs a penalty,
    /// so the form cannot be opened for it, nor for a top-up's lock.
    func testShouldNotResumeALockThatRegistersNothing() throws {
        for action: UnfinishedAssetLock.Action in [
            .registrationSlotTaken(identityIndex: 7),
            .topUpIdentity(identityId: Data(repeating: 1, count: 32)),
            .loadIdentity(identityIndex: 7),
            .assignRecipient,
        ] {
            XCTAssertNil(ResumedRegistration(try row(action)), "\(action)")
        }
    }

    /// The slot offered for a lock rebuilt from the chain can be taken while
    /// the form is open, so the submission takes the one Rust names then, and
    /// none when the lock registers nothing any more.
    func testShouldTakeTheSlotRustNamesAtTheSubmission() throws {
        let resumed = try XCTUnwrap(ResumedRegistration(try row(.registerIdentity(identityIndex: 1))))
        let moved = try row(.registerIdentity(identityIndex: 2)).lock
        XCTAssertEqual(resumed.updated(from: [moved])?.identityIndex, 2)
        XCTAssertNil(resumed.updated(from: [try row(.registrationSlotTaken(identityIndex: 1)).lock]))
        XCTAssertNil(resumed.updated(from: []), "used, or not tracked any more")
    }

    func testIdentitySlotLabelNamesAnUnknownSlot() {
        XCTAssertEqual(PersistentAssetLock.identitySlotLabel(3), "#3")
        XCTAssertEqual(PersistentAssetLock.identitySlotLabel(UInt32(bitPattern: -1)), "unknown")
    }

    // MARK: - slot occupancy

    /// Exhaustive predicate test for which controller phases hold
    /// the slot. The Resumable surface uses this
    /// (`RegistrationCoordinator.runningSlots`) to decide which
    /// in-memory controllers block their lock from re-appearing
    /// in the section. Changing this predicate without thinking
    /// about both the Pending and Resumable surfaces is how
    /// double-tap-Resume bugs come back.
    func testControllerPhaseIsActivePredicate() {
        XCTAssertFalse(IdentityRegistrationController.Phase.idle.isActive,
                       ".idle: pre-submit — no slot occupancy yet")
        XCTAssertTrue(IdentityRegistrationController.Phase.preparingKeys.isActive,
                      ".preparingKeys: keys derived; FFI imminent — slot held")
        XCTAssertTrue(IdentityRegistrationController.Phase.inFlight.isActive,
                      ".inFlight: FFI mid-call — slot held")
        XCTAssertFalse(
            IdentityRegistrationController.Phase
                .completed(identityId: Data(repeating: 0xCC, count: 32))
                .isActive,
            ".completed: Rust no longer lists the used lock — don't double-block"
        )
        XCTAssertFalse(
            IdentityRegistrationController.Phase
                .failed(PaymentFailure(payment: .maybeSent, detail: "nope"))
                .isActive,
            ".failed: let the lock resurface; permitsSubmit gates what runs again"
        )
        XCTAssertTrue(
            IdentityRegistrationController.Phase
                .unconfirmed(
                    identityId: Data(repeating: 0xDD, count: 32),
                    message: "pending"
                )
                .isActive,
            ".unconfirmed: identity is probably live on chain — keep the slot held so a re-submission can't burn funds against the registered-key-hash check"
        )
    }

    // MARK: - network-switch gate

    /// The network picker's `.disabled(_:)` gate reads
    /// `RegistrationCoordinator.hasInFlightRegistrations`. That predicate
    /// must hold for an `.unconfirmed` slot (the same reason the dismissal
    /// gate does): switching networks tears down the
    /// `PlatformWalletManager` and with it the coordinator + the Rust-side
    /// note reservation, so releasing the gate for an `.unconfirmed`
    /// controller lets the same HD slot be re-selected and burn funds
    /// against the registered-key-hash check.
    ///
    /// The gate is implemented as `controller.phase.isActive` so it
    /// cannot list a different set of phases than the slot-occupancy
    /// model. Reaching `.unconfirmed` directly requires throwing the
    /// SDK's `ShieldedIdentityCreateUnconfirmedError`, whose initializer
    /// is `internal` to `SwiftDashSDK` and not constructible here — so
    /// the `.unconfirmed → gate held` leg is pinned transitively: the
    /// exhaustive `testControllerPhaseIsActivePredicate` already asserts
    /// `.unconfirmed.isActive == true`, and this test pins that the gate
    /// is exactly `isActive` over the map (true iff some controller is
    /// active, false when all are terminal-non-active).
    @MainActor
    func testNetworkSwitchGateMatchesPhaseIsActive() async throws {
        let coordinator = RegistrationCoordinator()
        let walletId = Data(repeating: 0xAB, count: 32)

        XCTAssertFalse(
            coordinator.hasInFlightRegistrations,
            "empty coordinator holds nothing in flight"
        )

        // A controller that fails terminally is `.failed` (isActive ==
        // false): the gate must release once it's the only entry.
        let failing = coordinator.startRegistration(
            walletId: walletId,
            identityIndex: 1,
            fundingKind: .shieldedPool
        ) {
            throw PlatformWalletError.shieldedBroadcastFailed(
                "no node address to send to",
                payment: PlatformPaymentClass(delivery: .notSent, isRetryable: true)
            )
        }
        for _ in 0..<200 {
            if case .failed = failing.phase { break }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        guard case .failed = failing.phase else {
            return XCTFail("controller did not reach .failed in time")
        }
        XCTAssertFalse(failing.phase.isActive)
        XCTAssertFalse(
            coordinator.hasInFlightRegistrations,
            "a lone .failed controller must not hold the network-switch gate (it's not isActive)"
        )

        // A controller stuck `.inFlight` (isActive == true) — the gate
        // must hold. Use a never-returning body so the phase stays
        // `.inFlight` for the duration of the assertion.
        let resumed = try row(.registerIdentity(identityIndex: 2)).lock.outPoint
        let inFlight = coordinator.startRegistration(
            walletId: walletId,
            identityIndex: 2,
            resuming: resumed
        ) {
            try await Task.sleep(nanoseconds: 60_000_000_000)
            return Data()
        }
        XCTAssertTrue(inFlight.phase.isActive)
        XCTAssertEqual(coordinator.runningSlots, [.init(walletId: walletId, identityIndex: 2)])
        XCTAssertEqual(coordinator.resumedLocks, [resumed])
        XCTAssertTrue(
            coordinator.hasInFlightRegistrations,
            "an active (.inFlight) controller must hold the network-switch gate; the gate is exactly phase.isActive, which also covers .unconfirmed"
        )
    }
}
