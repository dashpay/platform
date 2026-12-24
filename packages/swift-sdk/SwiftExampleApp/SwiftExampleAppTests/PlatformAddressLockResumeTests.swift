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
            recordsPayees: true, payees: .loaded(payees), confirmedOwn: false, hasOwnRecipient: false)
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
                recordsPayees: true, payees: load, confirmedOwn: true, hasOwnRecipient: true)
            XCTAssertNotEqual(action, .creditOwnAddress)
            if case .loaded = load { continue }
            XCTAssertNil(action, "nothing is paid while the payees are not shown")
        }
    }

    func testShouldCreditALockWithoutPayeesOnlyOnTheUsersWord() {
        func action(confirmed: Bool, address: Bool) -> PlatformAddressLockResume? {
            PlatformAddressLockResume(
                recordsPayees: false, payees: .loading, confirmedOwn: confirmed, hasOwnRecipient: address)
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
        try await waitUntil { if case .failed = controller.phase { return true }; return false }
        // The sweep looks every second: by now it has seen the failure.
        try await Task.sleep(nanoseconds: 2_500_000_000)
        XCTAssertTrue(coordinator.activeControllers().first === controller, "a failure stays listed")

        XCTAssertTrue(start() === controller)
        try await waitUntil { controller.phase == .completed(newBalance: nil) }
        try await waitUntil(attempts: 2_000) { coordinator.activeControllers().isEmpty }
    }

    // MARK: - The step a lock stands at

    /// A lock recovered from the chain (5) is final on Core, so it is at the
    /// funding step like an InstantSend-locked or ChainLock-locked one.
    func testShouldShowALockFinalOnCoreAtTheFundingStep() {
        let expected: [(status: Int, seconds: TimeInterval, step: Int)] = [
            (0, 0, 1), (1, 1, 2), (1, 2, 3), (1, 299, 3), (1, 300, 4),
            (2, 0, 5), (3, 0, 5), (5, 0, 5), (4, 0, 1), (6, 0, 1),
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
        resumed.preSubmitConsumedOutpoints = []
        resumed.submit(resuming: lock) { nil }
        XCTAssertEqual(resumed.consumedOutPoint(among: ["other", lock.outPointHex]), lock.outPointHex)
        XCTAssertNil(resumed.consumedOutPoint(among: ["other"]))

        let fresh = AddressFundFromAssetLockController(walletId: walletId, destination: ownAddress)
        XCTAssertEqual(fresh.consumedOutPoint(among: ["b", "a"]), "b")
        fresh.preSubmitConsumedOutpoints = []
        XCTAssertNil(fresh.consumedOutPoint(among: ["b", "a"]))
        fresh.preSubmitConsumedOutpoints = ["a"]
        XCTAssertEqual(fresh.consumedOutPoint(among: ["b", "a"]), "b")
    }
}
