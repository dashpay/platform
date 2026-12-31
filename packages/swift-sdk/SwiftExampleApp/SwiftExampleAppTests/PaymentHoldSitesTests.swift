import Combine
import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The payment screens that keep their last failure: after one that holds
/// its slot (`.maybeSent`, `.lockHeld`, no class) they refuse a fresh
/// payment, after a `.notSent` one they allow it, and an error that is not
/// an SDK error never clears the hold.
final class PaymentHoldSitesTests: XCTestCase {
    private static let held = AssetLockBuiltOutPoint(
        rawBytes: Data(repeating: 7, count: 32) + Data([1, 0, 0, 0])
    )!

    /// The failing class of each row, and whether a fresh payment is allowed after it.
    private static let table: [(PlatformPaymentClass?, Bool)] = [
        (.maybeSent, false),
        (PlatformPaymentClass(delivery: .lockHeld(held), isRetryable: false), false),
        (nil, false),
        (PlatformPaymentClass(delivery: .notSent, isRetryable: true), true),
        (PlatformPaymentClass(delivery: .notSent, isRetryable: false), true),
    ]

    private static func error(_ payment: PlatformPaymentClass?) -> Error {
        PlatformWalletError.walletOperation("refused", payment: payment)
    }

    /// A paid submission is held by Rust's class alone, whatever the case:
    /// `.maybeSent`, `.lockHeld` and no class hold it (a classless result is
    /// how a paid call whose output Rust could not hand back arrives), any
    /// `.notSent` releases it, and an error that is not an SDK error (the
    /// screen's own input check) never holds.
    func testSubmissionHoldIsReadFromTheClass() {
        for (payment, permits) in Self.table {
            for error: Error in [
                PlatformWalletError.walletOperation("x", payment: payment),
                PlatformWalletError.serialization("x", payment: payment),
                PlatformWalletError.transactionBroadcastUnconfirmed("x", payment: payment),
            ] {
                XCTAssertEqual(
                    PaymentFailure.holdsSubmission(after: error), !permits,
                    "\(error) \(String(describing: payment))"
                )
            }
        }
        XCTAssertTrue(PaymentFailure.holdsSubmission(after: SDKError.networkError("x")))
        XCTAssertFalse(PaymentFailure.holdsSubmission(after: CocoaError(.fileNoSuchFile)))
    }

    /// A progress footer names Dismiss only where the failure releases its slot.
    func testProgressFooterNamesDismissOnlyForAReleasedSlot() {
        for (payment, permits) in Self.table {
            let failure = PaymentFailure(payment: payment, detail: "x")
            XCTAssertEqual(
                failure.progressFooter(dismissText: "Tap Dismiss") == "Tap Dismiss",
                permits,
                "\(String(describing: payment))"
            )
        }
    }

    func testCreateInvitationHoldsAfterAFailureThatKeepsItsSlot() {
        for (payment, permits) in Self.table {
            let kept = CreateInvitationSheet.failureAfterCreate(nil, error: Self.error(payment))
            XCTAssertEqual(kept?.invitationVoucher, true)
            XCTAssertEqual(PaymentFailure.permitsFreshPayment(after: kept), permits, "\(String(describing: payment))")
        }
        // A held voucher's text sends the user to reclaim it.
        let voucher = CreateInvitationSheet.failureAfterCreate(nil, error: Self.error(Self.table[1].0))
        XCTAssertTrue(voucher?.message.contains("Sent invitations") == true)
        // An error that is not an SDK error keeps the hold.
        let hold = CreateInvitationSheet.failureAfterCreate(nil, error: Self.error(.maybeSent))
        XCTAssertEqual(CreateInvitationSheet.failureAfterCreate(hold, error: CocoaError(.fileNoSuchFile)), hold)
    }

    @MainActor
    func testTopUpAddressFromAssetLockHoldsAfterAFailureThatKeepsItsSlot() {
        for (payment, permits) in Self.table {
            let vm = TopUpAddressFromAssetLockViewModel()
            vm.applyTopUpFailure(Self.error(payment))
            XCTAssertEqual(vm.permitsTopUp, permits, "\(String(describing: payment))")
            XCTAssertNotNil(vm.errorMessage)
        }
        let vm = TopUpAddressFromAssetLockViewModel()
        vm.applyTopUpFailure(Self.error(.maybeSent))
        // An error that is not an SDK error, and a form reset, keep the hold.
        vm.applyTopUpFailure(CocoaError(.fileNoSuchFile))
        vm.reset()
        XCTAssertFalse(vm.permitsTopUp)
        // Only the user's confirmed release clears it.
        vm.releasePaymentHold()
        XCTAssertTrue(vm.permitsTopUp)
    }

    /// The withdrawal form sends a second withdrawal only after a failure
    /// that released its slot. After one that keeps it the wallet is not
    /// asked again, so nothing is signed: the wallet itself refuses a second
    /// withdrawal only while the first one's pending operation is open.
    @MainActor
    func testWithdrawalHoldsAfterAFailureThatKeepsItsSlot() async {
        var failures: [(Error, Bool)] = Self.table.map { (Self.error($0.0), $0.1) }
        // An SDK error carries no class; an error that is not an SDK error
        // is no failed payment.
        failures.append((SDKError.networkError("x"), false))
        failures.append((CocoaError(.fileNoSuchFile), true))

        for (offset, (failing, permits)) in failures.enumerated() {
            let identityId = Data(repeating: 0xA0 + UInt8(offset), count: 32)
            defer { IdentityPaymentSlots.withdrawals.release(identityId) }

            let first = await WithdrawCreditsView.withdrawOnce(from: identityId) { throw failing }
            XCTAssertNotNil(first, "the first withdrawal is sent")
            XCTAssertFalse(IdentityPaymentSlots.withdrawals.isRunning(identityId))

            var sentAgain = false
            let second = await WithdrawCreditsView.withdrawOnce(from: identityId) { sentAgain = true }
            XCTAssertEqual(sentAgain, permits, "\(failing)")
            XCTAssertEqual(second != nil, permits, "\(failing)")
        }
    }

    /// The hold is the identity's and not a form's, so a form opened again
    /// refuses too. It ends only with the user's confirmed release, and it
    /// holds neither another identity nor a transfer of this one.
    @MainActor
    func testWithdrawalHoldOutlivesTheFormUntilTheUserReleasesIt() async {
        let withdrawals = IdentityPaymentSlots.withdrawals
        let identityId = Data(repeating: 0xB1, count: 32)
        let otherId = Data(repeating: 0xB2, count: 32)
        defer { withdrawals.release(identityId) }
        for payment in [PlatformPaymentClass.maybeSent, nil] {
            let failing = Self.error(payment)
            _ = await WithdrawCreditsView.withdrawOnce(from: identityId) { throw failing }

            // A form opened again knows only the identity. It shows the
            // failure with the release control and sends nothing.
            XCTAssertFalse(withdrawals.permitsPayment(from: identityId))
            XCTAssertEqual(withdrawals.failure(of: identityId)?.releasableAfterReconciliation, true)
            var sent = false
            let reopened = await WithdrawCreditsView.withdrawOnce(from: identityId) { sent = true }
            XCTAssertNil(reopened)
            XCTAssertFalse(sent)
            XCTAssertTrue(withdrawals.permitsPayment(from: otherId))
            XCTAssertTrue(IdentityPaymentSlots.transfersToAddress.permitsPayment(from: identityId))

            withdrawals.release(identityId)
            let released = await WithdrawCreditsView.withdrawOnce(from: identityId) { sent = true }
            XCTAssertNotNil(released)
            XCTAssertTrue(sent)
            XCTAssertTrue(withdrawals.permitsPayment(from: identityId))
        }
    }

    /// A registration paid from Platform addresses is hosted like the
    /// others: it holds the network picker while it runs, and its failure
    /// stays listed. One that may have been sent goes only by the confirmed
    /// release, one that sent nothing by Dismiss.
    @MainActor
    func testPlatformFundedRegistrationStaysListedAfterAFailure() async throws {
        let coordinator = RegistrationCoordinator()
        let walletId = Data(repeating: 0xD1, count: 32)
        for (offset, (payment, permits)) in Self.table.enumerated() {
            let index = UInt32(offset)
            let failing = Self.error(payment)
            let controller = coordinator.startRegistration(
                walletId: walletId, identityIndex: index, fundingKind: .platformAddresses
            ) { throw failing }
            XCTAssertTrue(coordinator.hasInFlightRegistrations)
            let failure = try await Self.failure(of: controller)
            XCTAssertFalse(coordinator.hasInFlightRegistrations)

            XCTAssertTrue(coordinator.activeControllers().contains { $0 === controller })
            XCTAssertEqual(failure.holdsSlot, !permits, "\(String(describing: payment))")
            XCTAssertEqual(
                coordinator.holdAgainst(walletId: walletId, identityIndex: index, resuming: nil) == nil, permits
            )
            XCTAssertEqual(coordinator.dismiss(walletId: walletId, identityIndex: index), permits)
            if failure.releasableAfterReconciliation {
                XCTAssertTrue(coordinator.release(walletId: walletId, identityIndex: index))
                XCTAssertNil(coordinator.controller(walletId: walletId, identityIndex: index))
            }
        }
    }

    /// The network picker observes the coordinator alone, so the end of a
    /// registration must reach it although no row was added or removed.
    @MainActor
    func testCoordinatorPublishesTheEndOfARegistration() async throws {
        let coordinator = RegistrationCoordinator()
        let failing = Self.error(.maybeSent)
        let controller = coordinator.startRegistration(
            walletId: Data(repeating: 0xD3, count: 32), identityIndex: 1, fundingKind: .platformAddresses
        ) { throw failing }
        var published = 0
        let observer = coordinator.objectWillChange.sink { _ in published += 1 }
        defer { observer.cancel() }

        _ = try await Self.failure(of: controller)

        XCTAssertGreaterThan(published, 0)
        XCTAssertFalse(coordinator.hasInFlightRegistrations)
    }

    /// After a failure that sent nothing the wallet may give the same slot to
    /// a registration from another source, which must show its own steps. A
    /// failure that may have been sent keeps its controller.
    @MainActor
    func testRegistrationFromAnotherSourceReplacesOnlyAReleasedFailure() async throws {
        let coordinator = RegistrationCoordinator()
        let walletId = Data(repeating: 0xD2, count: 32)
        let identityId = Data(repeating: 0x5B, count: 32)
        for (index, payment, replaced) in [
            (UInt32(1), PlatformPaymentClass(delivery: .notSent, isRetryable: true), true),
            (UInt32(2), PlatformPaymentClass.maybeSent, false),
        ] {
            let failing = Self.error(payment)
            let first = coordinator.startRegistration(walletId: walletId, identityIndex: index) { throw failing }
            _ = try await Self.failure(of: first)

            let second = coordinator.startRegistration(
                walletId: walletId, identityIndex: index, fundingKind: .platformAddresses
            ) { identityId }

            XCTAssertEqual(second !== first, replaced)
            XCTAssertEqual(second.fundingKind, replaced ? .platformAddresses : .assetLock)
            XCTAssertTrue(coordinator.controller(walletId: walletId, identityIndex: index) === second)
        }
    }

    /// An unconfirmed registration Platform refused is held like any other, and
    /// its guidance does not say that the identity may still appear.
    @MainActor
    func testRefusedUnconfirmedRegistrationKeepsItsHoldWithoutPromisingTheIdentity() {
        typealias Phase = IdentityRegistrationController.Phase
        for refused in [true, false] {
            let phase = Phase.unconfirmed(identityId: Data([1]), message: "x", refused: refused)
            XCTAssertTrue(phase.isActive)
            XCTAssertFalse(phase.permitsSubmit(resuming: nil))
            let guidance = Phase.unconfirmedGuidance(refused: refused)
            XCTAssertTrue(guidance.contains("Do NOT re-submit"), guidance)
            XCTAssertEqual(guidance.contains("will appear in the Identities tab"), !refused, guidance)
        }
    }

    /// There is no asset lock to follow, so the progress has the one step.
    @MainActor
    func testPlatformFundedRegistrationShowsOneStep() {
        XCTAssertEqual(RegistrationProgressSection.stepCount(for: .platformAddresses), 1)
        XCTAssertEqual(RegistrationProgressSection.stepCount(for: .assetLock), 5)
        XCTAssertEqual(RegistrationProgressSection.stepCount(for: .shieldedPool), 5)
    }

    @MainActor
    private static func failure(of controller: IdentityRegistrationController) async throws -> PaymentFailure {
        for _ in 0..<200 {
            if case .failed(let failure) = controller.phase { return failure }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        throw CocoaError(.userCancelled)
    }
}
