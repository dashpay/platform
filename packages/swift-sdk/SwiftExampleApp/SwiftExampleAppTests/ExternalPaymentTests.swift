import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// Paying somebody else from Core: their Platform address (TEST_PLAN ADDR-20)
/// and their identity (ID-25).
@MainActor
final class ExternalPaymentTests: XCTestCase {
    private let walletId = Data(repeating: 0xA2, count: 32)
    private let lock = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0xAB, count: 32) + Data(count: 4))!
    private let storageBytes = Data([0]) + Data(repeating: 1, count: 20)
    private let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)

    private func waitUntil(_ condition: @MainActor () -> Bool) async throws {
        for _ in 0..<400 where !condition() { try await Task.sleep(nanoseconds: 5_000_000) }
        XCTAssertTrue(condition())
    }

    private func failed(_ controller: AddressFundFromAssetLockController) -> Bool {
        if case .failed = controller.phase { return true }
        return false
    }

    // MARK: - A Platform address

    private func payment(
        address: String? = nil, amount: String = "0.01", lock: String = "0.011"
    ) throws -> ExternalAddressPayment? {
        let own = try XCTUnwrap(PlatformRecipientInput.displayAddress(
            type: 0, hash: Data(repeating: 1, count: 20), network: .testnet))
        return ExternalAddressPayment(address: address ?? own, amount: amount, lock: lock, network: .testnet)
    }

    func testShouldPayTheTypedAmountAndReturnTheRest() throws {
        let payment = try XCTUnwrap(payment())
        XCTAssertEqual(payment.recipient, storageBytes)
        XCTAssertEqual(payment.credits, 1_000_000_000)
        XCTAssertEqual(payment.lockDuffs, 1_100_000)
        let change = PlatformAddressDestination(storageBytes: Data([2]) + Data(repeating: 9, count: 32))
        let outputs = payment.destinations(change: change)
        XCTAssertEqual(outputs.map(\.credits), [1_000_000_000, nil])
        XCTAssertEqual(outputs.map(\.destination.storageBytes), [storageBytes, change.storageBytes])
    }

    func testShouldNotReadAnIncompleteOrRoundedPayment() throws {
        XCTAssertNil(try payment(address: "tdash1nothing"))
        XCTAssertNil(try payment(address: String(repeating: "01", count: 20)), "a bare hash could be cut off")
        for amount in ["", "0", "x", "0.000000000001"] { XCTAssertNil(try payment(amount: amount), amount) }
        for lock in ["", "0", "0.000000001"] { XCTAssertNil(try payment(lock: lock), lock) }
    }

    func testShouldNameTheLeastLockFromTheWalletsReserve() {
        XCTAssertEqual(
            ExternalAddressPayment.leastLock(amount: "0.01", feeReserve: 50_000_000),
            formatCreditsAsDash(1_050_000_000))
        XCTAssertNil(ExternalAddressPayment.leastLock(amount: "0.01", feeReserve: nil))
        XCTAssertNil(ExternalAddressPayment.leastLock(amount: "", feeReserve: 1))
        XCTAssertNil(ExternalAddressPayment.leastLock(amount: "0.01", feeReserve: .max))
    }

    func testShouldTellALockThatIsPlainlyTooSmall() throws {
        // 0.011 DASH is locked, the recipient gets 0.01
        let payment = try XCTUnwrap(payment())
        XCTAssertFalse(payment.isLockTooSmall(feeReserve: 100_000_000))
        XCTAssertTrue(payment.isLockTooSmall(feeReserve: 100_000_001))
        XCTAssertTrue(payment.isLockTooSmall(feeReserve: .max))
        XCTAssertFalse(payment.isLockTooSmall(feeReserve: nil), "then only Rust can say")
    }

    /// After a restart no slot of the app knows the payment that was interrupted.
    /// Its lock does, and the form asks before it pays the address again.
    func testShouldFindAnUnfinishedPaymentToTheSameAddressWithoutAnySlot() {
        XCTAssertNil(AddressFundFromAssetLockCoordinator().controller(
            walletId: walletId, destination: .someoneElse(address: storageBytes)))
        func output(_ bytes: Data, _ credits: UInt64?) -> PlatformAddressDestinationFunding {
            PlatformAddressDestinationFunding(
                destination: PlatformAddressDestination(storageBytes: bytes), credits: credits)
        }
        let other = Data([0]) + Data(repeating: 3, count: 20)
        let recorded: [String: [PlatformAddressDestinationFunding]] = [
            "same": [output(storageBytes, 5), output(other, nil)],
            "other": [output(other, 5), output(storageBytes, nil)],
        ]
        func found(_ locks: [String]) -> [String] {
            UnfinishedExternalPayments.paying(storageBytes, among: locks) { lock in
                if lock == "fails" { throw PlatformWalletError.walletOperation("busy") }
                return recorded[lock]
            }
        }
        XCTAssertEqual(found(["other", "same"]), ["same"], "the change is no payment")
        XCTAssertEqual(found(["fails", "notRecorded"]), ["fails", "notRecorded"], "they may pay it too")
        XCTAssertEqual(found([]), [])
    }

    /// What `UnfinishedExternalPayments.pay` did for a user who was shown `shown`,
    /// with a wallet that refuses a payment beside each of `standing` until it is
    /// acknowledged, and only then.
    private func payASecondTime(
        shown: [AssetLockBuiltOutPoint], standing: [AssetLockBuiltOutPoint],
        acknowledging: PlatformWalletError? = nil
    ) async -> (tries: Int, acknowledged: [AssetLockBuiltOutPoint], refusedBeside: [String]?) {
        var tries = 0
        var acknowledged: [AssetLockBuiltOutPoint] = []
        do {
            try await UnfinishedExternalPayments.pay(beside: shown.map(\.outPointHex)) { lock in
                if let acknowledging { throw acknowledging }
                acknowledged.append(lock)
            } pay: {
                tries += 1
                let left = standing.filter { !acknowledged.contains($0) }.map(\.outPointHex)
                if !left.isEmpty {
                    throw PlatformWalletError.unfinishedAssetLocks(outPoints: left, payment: self.notSent)
                }
            }
            return (tries, acknowledged, nil)
        } catch PlatformWalletError.unfinishedAssetLocks(let locks, let payment) {
            XCTAssertEqual(payment, notSent)
            return (tries, acknowledged, locks)
        } catch {
            XCTFail("unexpected \(error)")
            return (tries, acknowledged, nil)
        }
    }

    /// Rust takes the user's word only for a lock it has refused a payment for.
    func testShouldPayASecondTimeBesideTheLocksTheUserWasShown() async {
        let other = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0xCD, count: 32) + Data(count: 4))!
        let both = await payASecondTime(shown: [lock, other], standing: [lock, other])
        XCTAssertEqual(both.tries, 2)
        XCTAssertEqual(both.acknowledged, [lock, other])
        XCTAssertNil(both.refusedBeside)

        let one = await payASecondTime(shown: [lock, other], standing: [other])
        XCTAssertEqual(one.acknowledged, [other], "nothing stands beside the other one")
        XCTAssertNil(one.refusedBeside)

        let none = await payASecondTime(shown: [lock], standing: [])
        XCTAssertEqual(none.tries, 1)
        XCTAssertEqual(none.acknowledged, [])
    }

    func testShouldWarnAgainAboutALockTheUserWasNotShown() async {
        let other = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 0xCD, count: 32) + Data(count: 4))!
        for shown in [[], [lock]] {
            let refused = await payASecondTime(shown: shown, standing: [lock, other])
            XCTAssertEqual(refused.tries, 1)
            XCTAssertEqual(refused.acknowledged, [], "not even the lock the user was shown")
            XCTAssertEqual(refused.refusedBeside, [lock, other].map(\.outPointHex))
        }
    }

    /// The payment before may have gone through by now, so the user decides
    /// again, and the refusal still says that nothing was sent.
    func testShouldWarnAgainWhenAShownLockCannotBeAcknowledged() async {
        for error in [PlatformWalletError.assetLockAlreadyConsumed("used"), .invalidParameter("x")] {
            let refused = await payASecondTime(shown: [lock], standing: [lock], acknowledging: error)
            XCTAssertEqual(refused.tries, 1)
            XCTAssertEqual(refused.refusedBeside, [lock.outPointHex])
        }
    }

    func testShouldListANewPaymentAsOneToSomeoneElse() {
        let controller = AddressFundFromAssetLockController(
            walletId: walletId, destination: .someoneElse(address: storageBytes))
        XCTAssertTrue(controller.paysSomeoneElse)
        XCTAssertEqual(controller.attempt, .paymentToSomeoneElse)
    }

    /// The same person can be paid twice on purpose, but never while the first
    /// payment may have left.
    func testShouldPayTheSameAddressAgainOnlyOnceTheFirstPaymentEnded() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        var runs = 0
        var failure: PlatformPaymentClass?
        func pay() -> AddressFundFromAssetLockController {
            coordinator.startFunding(walletId: walletId, destination: .someoneElse(address: storageBytes)) {
                runs += 1
                if let failure { throw PlatformWalletError.walletOperation("x", payment: failure) }
                return nil
            }
        }
        let first = pay()
        XCTAssertTrue(pay() === first, "a second tap")
        try await waitUntil { first.phase == .completed(newBalance: nil) }
        XCTAssertEqual(runs, 1)

        failure = .maybeSent
        let second = pay()
        XCTAssertFalse(second === first, "a new payment does not show the result of the last one")
        try await waitUntil { failed(second) }
        XCTAssertEqual(runs, 2)
        XCTAssertTrue(pay() === second)
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(runs, 2, "it may have left")
    }

    /// The form offers a second payment only where one would start, and not where
    /// the slot would answer with the attempt before it.
    func testShouldOfferASecondPaymentOnlyWhereOneWouldStart() async throws {
        for (payment, starts) in [
            (nil, true), (notSent, true), (.maybeSent, false),
            (PlatformPaymentClass(delivery: .lockHeld(lock), isRetryable: false), false),
        ] as [(PlatformPaymentClass?, Bool)] {
            let coordinator = AddressFundFromAssetLockCoordinator()
            XCTAssertTrue(coordinator.startsNewPayment(walletId: walletId, to: storageBytes))
            let controller = coordinator.startFunding(
                walletId: walletId, destination: .someoneElse(address: storageBytes)
            ) {
                if let payment { throw PlatformWalletError.walletOperation("x", payment: payment) }
                return nil
            }
            XCTAssertFalse(coordinator.startsNewPayment(walletId: walletId, to: storageBytes), "it runs")
            try await waitUntil { controller.phase != .inFlight }
            XCTAssertEqual(
                coordinator.startsNewPayment(walletId: walletId, to: storageBytes), starts,
                "\(String(describing: payment))")
        }
    }

    /// A payment held by its lock is finished from the lock's own row. Once that
    /// went through, the recipient can be paid again.
    func testShouldFreeTheRecipientOnceTheHeldPaymentWasFinished() async throws {
        let coordinator = AddressFundFromAssetLockCoordinator()
        let built = BuiltOutPointRecorder()
        let held = coordinator.startFunding(
            walletId: walletId, destination: .someoneElse(address: storageBytes), builtLock: built
        ) { [lock] in
            built.record(lock.outPointHex)
            throw PlatformWalletError.walletOperation(
                "x", payment: PlatformPaymentClass(delivery: .lockHeld(lock), isRetryable: false))
        }
        try await waitUntil { failed(held) }
        let finishing = coordinator.startFunding(
            walletId: walletId, destination: .recordedPayees(of: lock), resuming: lock) { nil }
        try await waitUntil { finishing.phase == .completed(newBalance: nil) }
        XCTAssertNil(coordinator.controller(walletId: walletId, destination: held.destination))
    }

    // MARK: - An identity

    private func request(
        id: Data? = Data(repeating: 7, count: 32), amount: String = "0.001", account: UInt32? = 0,
        maxFee: String = ""
    ) -> ExternalTopUpRequest? {
        ExternalTopUpRequest(identityId: id, amount: amount, accountIndex: account, maxFee: maxFee)
    }

    func testShouldReadATopUpOnlyFromACompleteForm() throws {
        let read = try XCTUnwrap(request(maxFee: " 0.00001 "))
        XCTAssertEqual(read.amountDuffs, 100_000)
        XCTAssertEqual(read.maxFeeDuffs, 1_000)
        XCTAssertNil(try XCTUnwrap(request()).maxFeeDuffs)
        XCTAssertNil(request(id: nil))
        XCTAssertNil(request(id: Data(count: 20)))
        XCTAssertNil(request(account: nil))
        for amount in ["", "0", "0.000000001"] { XCTAssertNil(request(amount: amount), amount) }
        XCTAssertNil(request(maxFee: "abc"), "a limit that does not read is not no limit")
    }

    func testShouldShowTheNewBalanceAndTopUpOnlyOnce() async throws {
        let model = ExternalIdentityTopUp()
        let request = try XCTUnwrap(request())
        var runs = 0
        for _ in 0..<2 {
            await model.topUp(request, walletId: walletId) { runs += 1; return 42 }
        }
        XCTAssertEqual(model.phase, .done(newBalance: 42))
        XCTAssertEqual(runs, 1)
    }

    func testShouldHoldTheFormAfterATopUpThatMayHaveLeft() async throws {
        let request = try XCTUnwrap(request())
        for (payment, mayRunAgain, mayRelease) in [
            (notSent, true, false), (.maybeSent, false, true),
            (PlatformPaymentClass(delivery: .lockHeld(lock), isRetryable: false), false, false),
        ] as [(PlatformPaymentClass, Bool, Bool)] {
            let model = ExternalIdentityTopUp()
            await model.topUp(request, walletId: walletId) {
                throw PlatformWalletError.identityNotFound("x", payment: payment)
            }
            guard case .failed(let failure) = model.phase else { return XCTFail("\(model.phase)") }
            XCTAssertEqual(model.canStart, mayRunAgain)
            XCTAssertEqual(failure.releasableAfterReconciliation, mayRelease)
            model.release()
            XCTAssertEqual(model.phase, .editing)
        }
    }

    /// An earlier top-up of the identity is unfinished: the form offers that one,
    /// and keeps the offer when finishing it fails.
    func testShouldOfferTheUnfinishedTopUpInPlaceOfANewOne() async throws {
        let model = ExternalIdentityTopUp()
        let request = try XCTUnwrap(request())
        await model.topUp(request, walletId: walletId) { [lock, notSent] in
            throw PlatformWalletError.unfinishedAssetLocks(outPoints: [lock.outPointHex], payment: notSent)
        }
        let refusal = UnfinishedLockRefusal(payment: .topUp, walletId: walletId, outPoints: [lock.outPointHex])
        XCTAssertEqual(model.phase, .refused(request, refusal))

        let problem = await model.resume { throw PlatformWalletError.walletOperation("offline") }
        XCTAssertTrue(problem?.contains("offline") == true)
        XCTAssertEqual(model.phase, .refused(request, refusal))
        let none = await model.resume { 7 }
        XCTAssertNil(none)
        XCTAssertEqual(model.phase, .done(newBalance: 7))
    }
}
