import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// Taking back a payment to someone else that the network can no longer make:
/// offered only when Rust says so, only after the user confirmed the payees of
/// this lock, never beside the payment, and never named as one.
@MainActor
final class UnpayablePaymentRefundTests: XCTestCase {
    private let walletId = Data(repeating: 0xA2, count: 32)
    private let lock = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0xAB, count: 32) + Data(count: 4))!
    private let payees = [
        PlatformAddressDestinationFunding(
            destination: PlatformAddressDestination(storageBytes: Data([0]) + Data(repeating: 1, count: 20)),
            credits: 500_000),
        PlatformAddressDestinationFunding(
            destination: PlatformAddressDestination(storageBytes: Data([0]) + Data(repeating: 2, count: 20)),
            credits: nil),
    ]
    private var held: PlatformPaymentClass { PlatformPaymentClass(delivery: .lockHeld(lock), isRetryable: false) }
    private var unknownOutcomes: [PlatformPaymentClass?] { [nil, .maybeSent] }

    private func waitUntil(attempts: Int = 400, _ condition: @MainActor () -> Bool) async throws {
        for _ in 0..<attempts where !condition() { try await Task.sleep(nanoseconds: 5_000_000) }
        XCTAssertTrue(condition())
    }

    private func waitUntilEnded(_ controller: AddressFundFromAssetLockController) async throws {
        try await waitUntil { !controller.phase.isActive }
    }

    private func action(
        payees shown: RecordedPayeesLoad? = nil,
        _ payability: PaymentPayability,
        confirmed: RefundConfirmation? = nil
    ) -> PlatformAddressLockResume? {
        PlatformAddressLockResume(
            lock: lock.outPointHex, recordsPayees: true, payees: shown ?? .loaded(payees),
            payability: payability, refundConfirmation: confirmed, confirmedOwn: false, hasOwnRecipient: false)
    }

    private var confirmation: RefundConfirmation { RefundConfirmation(lock: lock.outPointHex, payees: payees) }

    // MARK: - What the form offers

    /// Nothing changes while the payment can be made or that is being checked,
    /// and a failed check never reads as "take it back".
    func testShouldOfferTheRefundOnlyWhenThePaymentCanNoLongerBeMade() {
        XCTAssertEqual(PaymentPayability(.success(false)), .payable)
        XCTAssertEqual(PaymentPayability(.success(true)), .unpayable)
        let failed = PaymentPayability(.failure(PlatformWalletError.walletOperation("offline")))
        guard case .checkFailed(let message) = failed else { return XCTFail("\(failed)") }
        XCTAssertTrue(message.contains("offline"), message)

        for payability in [PaymentPayability.checking, .payable, failed] {
            XCTAssertEqual(action(payability, confirmed: confirmation), .payRecordedPayees, "\(payability)")
        }
        XCTAssertEqual(action(.unpayable, confirmed: confirmation), .takeBack(confirmed: payees))
        XCTAssertNil(action(payees: .loading, .unpayable, confirmed: confirmation), "no payees on screen")
    }

    /// The confirmation counts for the lock and the list it was given for.
    func testShouldAskForTheConfirmationOfEachLockAndList() {
        XCTAssertNil(action(.unpayable), "not confirmed: neither the refund nor the payment")
        XCTAssertNil(action(.unpayable, confirmed: RefundConfirmation(lock: "other:0", payees: payees)))
        XCTAssertNil(action(
            .unpayable, confirmed: RefundConfirmation(lock: lock.outPointHex, payees: [payees[1]])))
        let changed = [PlatformAddressDestinationFunding(destination: payees[0].destination, credits: 1), payees[1]]
        XCTAssertNil(action(payees: .loaded(changed), .unpayable, confirmed: confirmation))
    }

    // MARK: - The calls of a refund

    func testShouldDeriveTheAddressesBeforeTheRefund() async throws {
        var calls: [String] = []
        try await UnpayablePaymentRefund.run(
            findWallet: { calls.append("find"); return "wallet" },
            deriveAddresses: { calls.append("derive \($0)") },
            refund: { calls.append("refund \($0)") })
        XCTAssertEqual(calls, ["find", "derive wallet", "refund wallet"])
    }

    /// Without its addresses the refund is not asked for, so its failure says
    /// that nothing was sent, whatever class the cause carries.
    func testShouldNotAskForTheRefundWhenItCannotBePrepared() async {
        for payment in unknownOutcomes {
            var refunded = false
            do {
                try await UnpayablePaymentRefund.run(
                    findWallet: { 1 },
                    deriveAddresses: { _ in throw PlatformWalletError.walletOperation("locked", payment: payment) },
                    refund: { _ in refunded = true })
                XCTFail("the cause must reach the caller")
            } catch {
                guard case .notSent(let detail) = RefundFailure(error) else { return XCTFail("\(error)") }
                XCTAssertTrue(detail.contains("locked"), detail)
            }
            XCTAssertFalse(refunded)
        }
    }

    // MARK: - The slot

    /// Finishing and taking back one lock share its slot, whichever is first.
    func testShouldNeverRunTheRefundBesideThePayment() async throws {
        for refundFirst in [true, false] {
            let coordinator = AddressFundFromAssetLockCoordinator()
            var started: [String] = []
            func pay() -> AddressFundFromAssetLockController {
                coordinator.startFunding(
                    walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
                ) {
                    started.append("pay")
                    try await Task.sleep(nanoseconds: 5_000_000_000)
                    return nil
                }
            }
            func refund() -> AddressFundFromAssetLockController {
                coordinator.startRefund(walletId: walletId, of: lock) {
                    started.append("refund")
                    try await Task.sleep(nanoseconds: 5_000_000_000)
                }
            }
            let first = refundFirst ? refund() : pay()
            XCTAssertTrue((refundFirst ? pay() : refund()) === first)
            XCTAssertFalse(coordinator.retryRefund(first))
            XCTAssertEqual(first.attempt, refundFirst ? .refund : .paymentToSomeoneElse)
            XCTAssertTrue(first.paysSomeoneElse, "listed with the payment it takes back")
            try await waitUntil { !started.isEmpty }
            try await Task.sleep(nanoseconds: 50_000_000)
            XCTAssertEqual(started, [refundFirst ? "refund" : "pay"])
        }
    }

    /// Platform takes a lock once, so a refund that may have gone through can
    /// be asked for again. The payment then stays blocked, also after a later
    /// refund that sent nothing, and the entry cannot be cleared.
    func testShouldRunARefundButNotAPaymentAgainAfterAnUnknownOutcome() async throws {
        for payment in unknownOutcomes {
            let coordinator = AddressFundFromAssetLockCoordinator()
            var classes = [payment, held]
            var refunds = 0
            var payments = 0
            let controller = coordinator.startRefund(walletId: walletId, of: lock) {
                refunds += 1
                guard !classes.isEmpty else { return }
                throw PlatformWalletError.walletOperation("lost", payment: classes.removeFirst())
            }
            func pay() -> AddressFundFromAssetLockController {
                coordinator.startFunding(
                    walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
                ) { payments += 1; return nil }
            }
            for runs in 1...2 {
                try await waitUntilEnded(controller)
                XCTAssertEqual(refunds, runs)
                guard case .refundFailed(let failure) = controller.phase else { return XCTFail("\(controller.phase)") }
                XCTAssertTrue(failure.mayRunAgain)
                XCTAssertFalse(coordinator.dismiss(controller), "run \(runs)")
                XCTAssertTrue(pay() === controller)
                XCTAssertFalse(controller.phase.isActive, "the payment did not start")
                XCTAssertTrue(coordinator.retryRefund(controller))
            }
            try await waitUntil { controller.phase == .completed(newBalance: nil) }
            XCTAssertEqual(refunds, 3, "Try Again runs the same call")
            XCTAssertEqual(payments, 0)
            XCTAssertEqual(controller.attempt, .refund)
        }
    }

    /// A payment with an unknown outcome does not run again, and the refund
    /// may: it either returns the money or finds the lock used.
    func testShouldTakeBackAPaymentWithAnUnknownOutcome() async throws {
        for payment in unknownOutcomes {
            let coordinator = AddressFundFromAssetLockCoordinator()
            var payments = 0
            func pay() -> AddressFundFromAssetLockController {
                coordinator.startFunding(
                    walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
                ) {
                    payments += 1
                    throw PlatformWalletError.walletOperation("lost", payment: payment)
                }
            }
            let controller = pay()
            try await waitUntilEnded(controller)
            XCTAssertTrue(pay() === controller)
            XCTAssertFalse(controller.phase.isActive)

            let held = self.held
            XCTAssertTrue(coordinator.startRefund(walletId: walletId, of: lock) {
                throw PlatformWalletError.walletOperation("refused", payment: held)
            } === controller)
            try await waitUntilEnded(controller)
            guard case .refundFailed(.notSent) = controller.phase else { return XCTFail("\(controller.phase)") }
            _ = pay()
            XCTAssertFalse(controller.phase.isActive, "a refused refund settles nothing about the payment")
            XCTAssertFalse(coordinator.dismiss(controller))
            XCTAssertEqual(payments, 1)
        }
    }

    /// A refund refused before anything was sent blocks nothing: the payment
    /// may be finished (it is refused with this while it still can be made),
    /// and the entry may be cleared.
    func testShouldReleaseTheSlotOfARefundThatSentNothing() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        let held = self.held
        let controller = coordinator.startRefund(walletId: walletId, of: lock) {
            throw PlatformWalletError.assetLockRecipientMismatch("can still be paid", payment: held)
        }
        try await waitUntilEnded(controller)
        XCTAssertTrue(controller.permitsSubmit(.funding, resuming: lock))
        XCTAssertTrue(coordinator.dismiss(controller))
        XCTAssertFalse(coordinator.retryRefund(controller), "the slot is no longer its own")
    }

    /// The check answers "already used" for a refund that went through and
    /// could not be stored, so the form then shows that refund to run again. It
    /// shows nothing for a running or finished one, another lock, or a payment.
    func testShouldKeepAFailedRefundReachableWhenTheCheckFails() async throws {
        let other = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0xCD, count: 32) + Data(count: 4))!
        for (error, reachable) in [
            (PlatformWalletError.unknown("could not be stored", payment: .maybeSent), true),
            (PlatformWalletError.unknown("no address", payment: held), true),
            (PlatformWalletError.assetLockAlreadyConsumed("ab:0", payment: .maybeSent), false),
        ] {
            let coordinator = AddressFundFromAssetLockCoordinator()
            XCTAssertNil(coordinator.refundToTryAgain(walletId: walletId, of: lock))
            let controller = coordinator.startRefund(walletId: walletId, of: lock) { throw error }
            XCTAssertNil(coordinator.refundToTryAgain(walletId: walletId, of: lock), "still running")
            try await waitUntilEnded(controller)
            XCTAssertEqual(coordinator.refundToTryAgain(walletId: walletId, of: lock) === controller, reachable)
            XCTAssertNil(coordinator.refundToTryAgain(walletId: walletId, of: other))
        }
        let coordinator = AddressFundFromAssetLockCoordinator()
        let payment = coordinator.startFunding(
            walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock
        ) { throw PlatformWalletError.walletOperation("lost", payment: .maybeSent) }
        try await waitUntilEnded(payment)
        XCTAssertNil(coordinator.refundToTryAgain(walletId: walletId, of: lock))
    }

    /// A used lock ends the matter: no more tries, and the entry is cleared.
    func testShouldEndWithALockThatWasAlreadyUsed() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        var refunds = 0
        let controller = coordinator.startRefund(walletId: walletId, of: lock) {
            refunds += 1
            throw refunds == 1
                ? PlatformWalletError.walletOperation("lost", payment: .maybeSent)
                : PlatformWalletError.assetLockAlreadyConsumed("ab:0", payment: .maybeSent)
        }
        try await waitUntilEnded(controller)
        XCTAssertTrue(coordinator.retryRefund(controller))
        try await waitUntilEnded(controller)
        XCTAssertEqual(controller.phase, .refundFailed(.lockUsed))
        XCTAssertFalse(coordinator.retryRefund(controller))
        XCTAssertFalse(controller.permitsSubmit(.funding, resuming: lock))
        XCTAssertTrue(coordinator.dismiss(controller))
    }

    /// A returned payment leaves the list by itself, also on a second try.
    func testShouldDropARefundThatCompletedOnARetry() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator(completedRetention: 0)
        var refunds = 0
        let controller = coordinator.startRefund(walletId: walletId, of: lock) {
            refunds += 1
            if refunds == 1 { throw PlatformWalletError.walletOperation("lost", payment: .maybeSent) }
        }
        try await waitUntil(attempts: 2_000) { coordinator.runningRetentionSweeps == 0 }
        XCTAssertTrue(coordinator.activeControllers().first === controller, "a failure stays listed")
        XCTAssertTrue(coordinator.retryRefund(controller))
        try await waitUntil(attempts: 2_000) { coordinator.activeControllers().isEmpty }
    }

    // MARK: - What the screens say

    func testShouldNeverNameARefundAsAPaymentOrATopUp() {
        let refund = AddressFundingAttempt.refund
        XCTAssertEqual(refund.completedTitle, "Money returned to this wallet")
        XCTAssertTrue(refund.completedNote?.contains("recipients were not paid") == true)
        for text in [
            refund.screenTitle, refund.progressHeader, refund.platformStepTitle, refund.completedTitle,
            refund.runningLabel, refund.completedLabel,
        ] {
            for wrong in ["pay", "top", "fund"] {
                XCTAssertFalse(text.lowercased().contains(wrong), text)
            }
        }
        XCTAssertEqual(AddressFundingAttempt.paymentToSomeoneElse.completedTitle, "Payment completed")
        XCTAssertEqual(AddressFundingAttempt.topUp.completedTitle, "Address funded")
    }

    func testShouldSayWhatAFailedRefundLeft() {
        let cases: [(error: Error, expected: String, title: String)] = [
            (PlatformWalletError.unknown("no address", payment: held), "sent nothing", "Nothing was sent"),
            (PlatformWalletError.walletOperation("x", payment: .maybeSent), "Trying again is safe", "Not confirmed"),
            (PlatformWalletError.walletOperation("x"), "Trying again is safe", "Not confirmed"),
            (PlatformWalletError.assetLockAlreadyConsumed("ab:0", payment: .maybeSent),
             "already used", "Lock already used"),
            (PlatformWalletError.assetLockAlreadyConsumed("ab:0"), "already used", "Lock already used"),
        ]
        for (error, expected, title) in cases {
            let failure = RefundFailure(error)
            XCTAssertEqual(failure.title, title)
            XCTAssertTrue(failure.message.contains(expected), failure.message)
            XCTAssertFalse(failure.message.contains("do not send it again"), "a payment's advice")
            XCTAssertFalse(failure.message.contains("still held"), "an earlier attempt may have used the lock")
        }
        XCTAssertTrue(RefundFailure.lockUsed.message.contains("may have been paid after all"))
        XCTAssertTrue(RefundFailure.lockUsed.message.contains("earlier attempt to take the money back went through"))
    }

    /// A refunded lock keeps the recipients it recorded, and says that they
    /// were not paid.
    func testShouldShowARefundedLockAsGivenBack() {
        let refunded = PersistentAssetLock(
            outPointHex: lock.outPointHex, walletId: walletId, transactionBytes: Data([1]),
            fundingTypeRaw: 4, identityIndexRaw: 0, amountDuffs: 1, statusRaw: 7)
        XCTAssertEqual(refunded.statusLabel, "Refunded")
        XCTAssertFalse(refunded.isVisibleAsResumable)
        XCTAssertFalse(refunded.canFundIdentity)
        XCTAssertTrue(PersistentAssetLock.recordedRecipientLabel(statusRaw: 7).contains("were not paid"))
        for status in 0...6 {
            XCTAssertFalse(PersistentAssetLock.recordedRecipientLabel(statusRaw: status).contains("not paid"))
        }
    }
}
