import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// Finishing an interrupted Platform-address lock: a payment to someone else
/// goes to the payees its lock recorded and never into this wallet, and a lock
/// that records none is credited to this wallet only on the user's word.
@MainActor
final class PlatformAddressLockResumeTests: XCTestCase {
    private let walletId = Data(repeating: 0xA2, count: 32)
    private let lock = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0xAB, count: 32) + Data(count: 4))!
    private let payees = [
        PlatformAddressDestinationFunding(
            destination: PlatformAddressDestination(storageBytes: Data([0]) + Data(repeating: 1, count: 20)),
            credits: 500_000),
        PlatformAddressDestinationFunding(
            destination: PlatformAddressDestination(storageBytes: Data([2]) + Data(repeating: 2, count: 32)),
            credits: nil),
    ]
    private let ownAddress = AddressFundFromAssetLockController.Destination.ownAddress(
        platformAccountIndex: 0, hash: Data(repeating: 7, count: 20), type: 0)

    private func waitUntil(attempts: Int = 400, _ condition: @MainActor () -> Bool) async throws {
        for _ in 0..<attempts where !condition() { try await Task.sleep(nanoseconds: 5_000_000) }
        XCTAssertTrue(condition())
    }

    // MARK: - What the form's button does

    /// The form shows its button and acts on it from one decision, so with no
    /// account picked and no unused address the payment can still be finished.
    func testShouldPayTheRecordedPayeesWithoutAnyAddressOfThisWallet() async throws {
        let action = PlatformAddressLockResume(
            lock: lock.outPointHex, recordsPayees: true, payees: .loaded(payees), payability: .payable,
            refundConfirmation: nil, confirmedOwn: false, hasOwnRecipient: false)
        XCTAssertEqual(action, .payRecordedPayees)

        let coordinator = AddressFundFromAssetLockCoordinator()
        var paid: [AssetLockBuiltOutPoint] = []
        let controller = coordinator.startFunding(
            walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
        ) { [lock] in
            paid.append(lock)
            return nil
        }
        try await waitUntil { controller.phase == .completed(newBalance: nil) }
        XCTAssertEqual(paid, [lock])
        XCTAssertEqual(controller.resumedLock, lock)
        XCTAssertTrue(controller.paysSomeoneElse, "never shown as a top-up of this wallet")
    }

    /// A lock that recorded its payees is never credited to this wallet,
    /// whatever else the form holds, and is not paid before they are on screen.
    func testShouldNeverCreditARecordedPaymentToThisWallet() {
        for load in [RecordedPayeesLoad.loading, .failed("offline"), .loaded(payees)] {
            let action = PlatformAddressLockResume(
                lock: lock.outPointHex, recordsPayees: true, payees: load, payability: .payable,
                refundConfirmation: nil, confirmedOwn: true, hasOwnRecipient: true)
            XCTAssertNotEqual(action, .creditOwnAddress)
            if case .loaded = load { continue }
            XCTAssertNil(action, "nothing is paid while the payees are not shown")
        }
    }

    func testShouldCreditALockWithoutPayeesOnlyOnTheUsersWord() {
        func action(confirmed: Bool, address: Bool) -> PlatformAddressLockResume? {
            PlatformAddressLockResume(
                lock: lock.outPointHex, recordsPayees: false, payees: .loading, payability: .checking,
                refundConfirmation: nil, confirmedOwn: confirmed, hasOwnRecipient: address)
        }
        XCTAssertNil(action(confirmed: false, address: true))
        XCTAssertNil(action(confirmed: true, address: false))
        XCTAssertEqual(action(confirmed: true, address: true), .creditOwnAddress)
    }

    /// A failed or empty read is shown as a failure to retry, not as payees.
    func testShouldTellAFailedPayeesReadFromLoadedPayees() {
        guard case .loaded(let read) = RecordedPayeesLoad(.success(payees)) else { return XCTFail("not loaded") }
        XCTAssertEqual(read.map(\.destination.storageBytes.count), [21, 33])
        for result: Result<[PlatformAddressDestinationFunding]?, Error> in [
            .success(nil), .success([]), .failure(PlatformWalletError.walletOperation("busy")),
        ] {
            guard case .failed = RecordedPayeesLoad(result) else { return XCTFail("\(result)") }
        }
    }

    // MARK: - A lock stored but perhaps never sent

    /// The row is stored before the lock is sent, so a payment interrupted
    /// there is at Built (0). The form says that it may not have been sent and
    /// that resuming sends the same transaction again.
    func testShouldSayThatABuiltLockMayNotHaveBeenSent() {
        let built = PersistentAssetLock.resumeExplanation(statusRaw: 0)
        XCTAssertTrue(built.contains("may not have been sent"))
        XCTAssertTrue(built.contains("same transaction again"))
        for status in [1, 2, 3, 5] {
            XCTAssertFalse(PersistentAssetLock.resumeExplanation(statusRaw: status).contains("sent"))
        }
    }

    /// Payments to someone else are listed apart from this wallet's top-ups:
    /// a lock that recorded its payees, or that the host marked external.
    func testShouldTellAPaymentToSomeoneElseFromATopUp() {
        let row = PersistentAssetLock(
            outPointHex: lock.outPointHex, walletId: walletId, transactionBytes: Data([1]),
            fundingTypeRaw: 4, identityIndexRaw: 0, amountDuffs: 1, statusRaw: 0)
        XCTAssertFalse(row.paysSomeoneElse)
        row.recipientIsExternal = false
        XCTAssertFalse(row.paysSomeoneElse)
        row.recipientIsExternal = true
        XCTAssertTrue(row.paysSomeoneElse)
    }

    // MARK: - The slot of a payment to someone else

    func testShouldRunOnePaymentPerLock() {
        let coordinator = AddressFundFromAssetLockCoordinator()
        func start(_ destination: AddressFundFromAssetLockController.Destination)
            -> AddressFundFromAssetLockController {
            coordinator.startFunding(walletId: walletId, destination: destination, resuming: lock) {
                try await Task.sleep(nanoseconds: 5_000_000_000)
                return nil
            }
        }
        let first = start(.recordedPayees(of: lock))
        XCTAssertTrue(first === start(.recordedPayees(of: lock)), "a second tap pays nothing more")
        XCTAssertFalse(first === start(ownAddress))
        XCTAssertEqual(coordinator.activeControllers().count, 2)
    }

    /// An outcome nobody knows keeps the slot: the payment does not run again
    /// and only the user's check of the history frees it. A held lock runs
    /// again, as the resume of that lock.
    func testShouldNotPayAgainAfterAnUnknownOutcome() async throws {
        for (payment, runsAgain) in [
            (nil, false),
            (PlatformPaymentClass(delivery: .maybeSent, isRetryable: false), false),
            (PlatformPaymentClass(delivery: .lockHeld(lock), isRetryable: false), true),
        ] {
            let coordinator = AddressFundFromAssetLockCoordinator()
            var runs = 0
            func start() -> AddressFundFromAssetLockController {
                coordinator.startFunding(
                    walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
                ) {
                    runs += 1
                    throw PlatformWalletError.walletOperation("lost", payment: payment)
                }
            }
            let controller = start()
            try await waitUntil { if case .failed = controller.phase { return true }; return false }
            XCTAssertFalse(coordinator.dismiss(controller))
            XCTAssertTrue(start() === controller)
            if runsAgain {
                try await waitUntil { runs == 2 }
            } else {
                try await Task.sleep(nanoseconds: 50_000_000)
                XCTAssertEqual(runs, 1, "\(String(describing: payment))")
            }
        }
    }

    // MARK: - How the list shows a payment

    /// The list uses the words of the payment's page, and shows "failed" only
    /// for a payment that sent nothing.
    func testShouldListAFailureInTheWordsOfItsPage() async throws {
        for (delivery, label, mark) in [
            (PlatformPaymentDelivery.maybeSent, "May have gone through", FailureMark.unsettled),
            (.lockHeld(lock), "Funds held in an asset lock", .unsettled),
            (.notSent, "Not sent", .failed),
        ] {
            let controller = AddressFundFromAssetLockCoordinator().startFunding(
                walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
            ) {
                throw PlatformWalletError.walletOperation(
                    "lost", payment: PlatformPaymentClass(delivery: delivery, isRetryable: false))
            }
            try await waitUntil { if case .failed = controller.phase { return true }; return false }
            guard case .failed(let failure) = controller.phase else { return XCTFail("\(controller.phase)") }
            XCTAssertEqual(controller.listLabel, label)
            XCTAssertEqual(failure.mark, mark)
            XCTAssertEqual(controller.knownLockOutPoint, lock.outPointHex)
        }
        XCTAssertEqual(PaymentFailure(payment: nil, detail: "").mark, .unsettled)
        XCTAssertEqual(RefundFailure.unknown(detail: "").mark, .unsettled)
        XCTAssertEqual(RefundFailure.lockUsed.mark, .unsettled)
        XCTAssertEqual(RefundFailure.notSent(detail: "").mark, .failed)
        XCTAssertNotEqual(FailureMark.unsettled.icon, FailureMark.failed.icon)
        XCTAssertNotEqual(FailureMark.unsettled.tint, FailureMark.failed.tint)
    }

    /// A fresh funding knows its lock once it is built, also when its failure
    /// names none, and a retry does not keep the lock of the attempt before it.
    func testShouldKnowTheLockAFreshFundingBuilt() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        func start(builds outPoint: String?, _ delivery: PlatformPaymentDelivery)
            -> AddressFundFromAssetLockController {
            let built = BuiltOutPointRecorder()
            return coordinator.startFunding(walletId: walletId, destination: ownAddress, builtLock: built) {
                if let outPoint { built.record(outPoint) }
                throw PlatformWalletError.walletOperation(
                    "lost", payment: PlatformPaymentClass(delivery: delivery, isRetryable: false))
            }
        }
        func failed(_ controller: AddressFundFromAssetLockController) -> Bool {
            if case .failed = controller.phase { return true }
            return false
        }
        let controller = start(builds: "aa:0", .notSent)
        XCTAssertNil(controller.knownLockOutPoint)
        try await waitUntil { failed(controller) }
        XCTAssertEqual(controller.knownLockOutPoint, "aa:0")

        XCTAssertTrue(start(builds: nil, .notSent) === controller)
        XCTAssertNil(controller.knownLockOutPoint)
        try await waitUntil { failed(controller) }
        XCTAssertNil(controller.knownLockOutPoint)

        XCTAssertTrue(start(builds: "bb:0", .maybeSent) === controller)
        try await waitUntil { failed(controller) }
        XCTAssertEqual(controller.knownLockOutPoint, "bb:0")

        XCTAssertTrue(start(builds: "cc:0", .maybeSent) === controller)
        XCTAssertEqual(controller.knownLockOutPoint, "bb:0", "an attempt that was refused changes nothing")
    }

    /// An attempt and the lock it names are one payment, listed together.
    func testShouldCountAPaymentAndItsLockOnce() {
        func payments(_ attempts: [(name: String, lock: String?)], _ locks: [String]) -> [[String]] {
            PendingPlatformFundFromAssetLocksList.payments(
                attempts, knownLock: \.lock, locks: locks, outPoint: { $0 }
            ).map { $0.controllers.map(\.name) + $0.locks }
        }
        XCTAssertEqual(payments([("a", "L1")], ["L1"]), [["a", "L1"]])
        XCTAssertEqual(payments([("a", "L1"), ("b", nil)], ["L2", "L1"]), [["a", "L1"], ["b"], ["L2"]])
        XCTAssertEqual(payments([("a", "L1"), ("b", "L1")], ["L1"]), [["a", "b", "L1"]], "two tries of one lock")
        XCTAssertEqual(payments([("a", nil), ("b", nil)], []), [["a"], ["b"]])
        XCTAssertEqual(payments([], ["L1", "L2"]), [["L1"], ["L2"]])
        XCTAssertTrue(payments([], []).isEmpty)
    }

    /// The first attempt's sweep ends at the failure, so the retry has its
    /// own: a payment that completes then leaves the list by itself.
    func testShouldDropAPaymentThatCompletedOnARetry() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator(completedRetention: 0)
        let held = PlatformPaymentClass(delivery: .lockHeld(lock), isRetryable: false)
        var runs = 0
        func start() -> AddressFundFromAssetLockController {
            coordinator.startFunding(
                walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
            ) {
                runs += 1
                if runs == 1 { throw PlatformWalletError.walletOperation("lost", payment: held) }
                return nil
            }
        }
        let controller = start()
        // The first sweep has seen the failure and ended, so only the retry's
        // own sweep can drop the payment below.
        try await waitUntil(attempts: 2_000) { coordinator.runningRetentionSweeps == 0 }
        guard case .failed = controller.phase else { return XCTFail("\(controller.phase)") }
        XCTAssertTrue(coordinator.activeControllers().first === controller, "a failure stays listed")

        XCTAssertTrue(start() === controller)
        try await waitUntil { controller.phase == .completed(newBalance: nil) }
        try await waitUntil(attempts: 2_000) { coordinator.activeControllers().isEmpty }
    }

    /// A Dismiss tapped on the failure, but handled once a retry runs, must not
    /// free the slot: a second funding could then run beside the first.
    func testShouldNotDismissAFundingInFlight() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        var runs = 0
        func start() -> AddressFundFromAssetLockController {
            coordinator.startFunding(walletId: walletId, destination: ownAddress) {
                runs += 1
                if runs == 1 { throw PlatformWalletError.walletOperation("lost", payment: notSent) }
                try await Task.sleep(nanoseconds: 5_000_000_000)
                return nil
            }
        }
        let controller = start()
        try await waitUntil { if case .failed = controller.phase { return true }; return false }
        XCTAssertTrue(start() === controller)
        XCTAssertEqual(controller.phase, .inFlight)
        XCTAssertFalse(coordinator.dismiss(controller))
        XCTAssertTrue(start() === controller, "the slot is still held")
    }

    /// Opening the form again for a funding that already completed binds to it.
    /// What was Consumed before it started stays as recorded then, so its lock
    /// can still be told.
    func testShouldKeepTheSnapshotOfACompletedFunding() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        func start(_ before: Set<String>) -> AddressFundFromAssetLockController {
            coordinator.startFunding(
                walletId: walletId, destination: ownAddress, preSubmitConsumedOutpoints: before
            ) { 1 }
        }
        let controller = start(["old"])
        try await waitUntil { controller.phase == .completed(newBalance: 1) }
        XCTAssertTrue(start(["old", "new"]) === controller)
        XCTAssertEqual(controller.consumedOutPoint(among: ["new", "old"]), "new")
    }

    // MARK: - The step a lock stands at

    /// A lock recovered from the chain (5) is final on Core, so it is at the
    /// funding step like an InstantSend-locked or ChainLock-locked one. So is
    /// one that Platform used for a funding (4) or a refund (7): it never goes
    /// back to the first step.
    func testShouldShowALockFinalOnCoreAtTheFundingStep() {
        let expected: [(status: Int, seconds: TimeInterval, step: Int)] = [
            (0, 0, 1), (1, 1, 2), (1, 2, 3), (1, 299, 3), (1, 300, 4),
            (2, 0, 5), (3, 0, 5), (5, 0, 5), (4, 0, 5), (7, 0, 5), (6, 0, 1),
        ]
        for (status, seconds, step) in expected {
            XCTAssertEqual(
                AddressFundFromAssetLockProgressSection.lockStep(statusRaw: status, secondsSinceUpdate: seconds),
                step, "status \(status) after \(seconds) s")
        }
    }

    // MARK: - Which row records the credited address

    /// Two locks consumed in the same moment: a resume stamps the one it
    /// resumed, and a fresh funding stamps none it cannot tell apart.
    func testShouldStampTheResumedLockWhenAnotherIsConsumedToo() {
        let resumed = AddressFundFromAssetLockController(walletId: walletId, destination: ownAddress)
        resumed.submit(resuming: lock, preSubmitConsumedOutpoints: []) { nil }
        XCTAssertEqual(resumed.consumedOutPoint(among: ["other", lock.outPointHex]), lock.outPointHex)
        XCTAssertNil(resumed.consumedOutPoint(among: ["other"]))

        let fresh = AddressFundFromAssetLockController(walletId: walletId, destination: ownAddress)
        XCTAssertEqual(fresh.consumedOutPoint(among: ["b", "a"]), "b")
        fresh.preSubmitConsumedOutpoints = []
        XCTAssertNil(fresh.consumedOutPoint(among: ["b", "a"]))
        fresh.preSubmitConsumedOutpoints = ["a"]
        XCTAssertEqual(fresh.consumedOutPoint(among: ["b", "a"]), "b")
    }

    /// The back-fill runs again when the completed funding is shown again. Its
    /// own lock has a recipient by then, so the one still without belongs to
    /// another funding and must not get this funding's address.
    func testShouldNotStampASecondLockForTheSameFunding() {
        let funding = AddressFundFromAssetLockController(walletId: walletId, destination: ownAddress)
        funding.preSubmitConsumedOutpoints = []
        XCTAssertEqual(funding.consumedOutPoint(among: ["own"]), "own")
        funding.stampedOutPoint = "own"
        XCTAssertNil(funding.consumedOutPoint(among: ["other"]))
        XCTAssertEqual(funding.consumedOutPoint(among: ["other", "own"]), "own", "after a stamp that was lost")
    }
}
