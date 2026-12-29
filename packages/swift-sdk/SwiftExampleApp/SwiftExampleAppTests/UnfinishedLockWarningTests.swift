import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the app does when Rust refuses a new registration or top-up beside
/// unfinished asset locks (TEST_PLAN ID-50 and ID-51): the refusal is known by
/// its case, holds no slot, names every lock with a way on, and "Pay anyway"
/// acknowledges them all.
@MainActor
final class UnfinishedLockWarningTests: XCTestCase {
    private typealias Row = UnfinishedAssetLocksModel.Row

    private let wallet = Data(repeating: 0xA1, count: 32)
    private let identity = Data(repeating: 0x42, count: 32)

    private func outPoint(_ byte: UInt8) -> AssetLockBuiltOutPoint {
        AssetLockBuiltOutPoint(rawBytes: Data(repeating: byte, count: 36))!
    }

    private func row(
        _ byte: UInt8,
        _ action: UnfinishedAssetLock.Action,
        status: ManagedAssetLockManager.AssetLockStatus = .broadcast,
        walletId: Data? = nil
    ) -> Row {
        Row(
            walletId: walletId ?? wallet,
            lock: UnfinishedAssetLock(
                outPoint: outPoint(byte),
                fundingType: .identityRegistration,
                status: status,
                amountDuffs: 1_000_000,
                action: action
            )
        )
    }

    private func refusal(
        _ payment: UnfinishedLockRefusal.Payment = .registration,
        naming bytes: [UInt8]
    ) -> UnfinishedLockRefusal {
        .init(payment: payment, walletId: wallet, outPoints: bytes.map { outPoint($0).outPointHex })
    }

    /// Rust's error for a refused registration (`.notSent`) or top-up
    /// (`.lockHeld`).
    private func refused(naming bytes: [UInt8], delivery: PlatformPaymentDelivery = .notSent) -> Error {
        PlatformWalletError.unfinishedAssetLocks(
            outPoints: bytes.map { outPoint($0).outPointHex },
            payment: PlatformPaymentClass(delivery: delivery, isRetryable: false)
        )
    }

    // MARK: - recognising the refusal

    /// A refused top-up has the class of a held lock, so the class alone
    /// would only ever offer its resume.
    func testShouldKnowTheRefusalByItsCaseWhateverItsClass() {
        for delivery: PlatformPaymentDelivery in [.notSent, .lockHeld(outPoint(1))] {
            let failure = PaymentFailure(refused(naming: [1, 2], delivery: delivery))
            XCTAssertEqual(failure.unfinishedLocks, [outPoint(1).outPointHex, outPoint(2).outPointHex])
            XCTAssertEqual(failure.title, "Earlier payment unfinished")
            XCTAssertTrue(failure.message.contains("Nothing was sent"), failure.message)
        }
        for error in [
            PlatformWalletError.assetLockNotTracked("gone"),
            .shieldedBroadcastFailed("refused", payment: .init(delivery: .notSent, isRetryable: true)),
        ] {
            XCTAssertTrue(PaymentFailure(error).unfinishedLocks.isEmpty)
        }
    }

    private func ended(_ controller: IdentityRegistrationController) async throws {
        for _ in 0..<500 {
            if case .inFlight = controller.phase {} else { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("the registration did not end in time")
    }

    /// Rust freed the slot, so the app holds it neither against another
    /// registration, which gets the same slot, nor against Dismiss.
    func testShouldHoldNoSlotAfterTheRefusal() async throws {
        let coordinator = RegistrationCoordinator()
        let error = refused(naming: [1])
        let controller = coordinator.startRegistration(walletId: wallet, identityIndex: 4) { throw error }
        XCTAssertNil(controller.refusalBesideUnfinishedLocks, "not refused yet")
        try await ended(controller)
        XCTAssertEqual(controller.refusalBesideUnfinishedLocks, refusal(naming: [1]))
        XCTAssertTrue(coordinator.runningSlots.isEmpty)
        XCTAssertNil(coordinator.holdAgainst(walletId: wallet, identityIndex: 4, resuming: nil))

        let created = Data(repeating: 7, count: 32)
        let again = coordinator.startRegistration(walletId: wallet, identityIndex: 4) { created }
        try await ended(again)
        XCTAssertEqual(again.phase, .completed(identityId: created))
        XCTAssertNil(again.refusalBesideUnfinishedLocks)

        let other = coordinator.startRegistration(walletId: wallet, identityIndex: 5) { throw error }
        try await ended(other)
        XCTAssertTrue(coordinator.dismiss(walletId: wallet, identityIndex: 5))
        XCTAssertNil(coordinator.controller(walletId: wallet, identityIndex: 5))
    }

    // MARK: - what the warning says

    func testShouldOfferTheStepEachLockAllows() {
        let rows = [
            row(1, .registerIdentity(identityIndex: 0)),
            row(2, .topUpIdentity(identityId: identity)),
            row(3, .registrationSlotTaken(identityIndex: 1)),
            row(4, .registerIdentity(identityIndex: 2)),
            row(5, .registerIdentity(identityIndex: 3), status: .recoveredFromChain),
        ]
        let running = rows[3]
        let warnings = UnfinishedLockWarning.warnings(
            for: refusal(naming: [5, 1, 2, 3, 4, 6]), rows: rows, readFailed: false, isRunning: { $0 == running }
        )
        XCTAssertEqual(warnings.map(\.outPoint), [5, 1, 2, 3, 4, 6].map { outPoint($0).outPointHex })
        XCTAssertEqual(warnings.map(\.step), [.resume, .resume, .resume, .none, .wait, .none])
        XCTAssertEqual(warnings.map(\.row), [rows[4], rows[0], rows[1], rows[2], rows[3], nil])
    }

    /// Two wallets can hold the same outpoint only in a test, but a row of
    /// another wallet must not offer to resume with this one's.
    func testShouldLookOnlyAtTheRowsOfTheRefusingWallet() {
        let other = row(1, .registerIdentity(identityIndex: 0), walletId: Data(repeating: 0xB2, count: 32))
        let warnings = UnfinishedLockWarning.warnings(
            for: refusal(naming: [1]), rows: [other], readFailed: false, isRunning: { _ in false }
        )
        XCTAssertEqual(warnings, [.init(outPoint: outPoint(1).outPointHex, row: nil, step: .none)])
    }

    /// The rows an earlier read gave stay after one that failed, and a lock
    /// without a row may be as unfinished as before.
    func testShouldNotCallALockFinishedWhenTheListCouldNotBeRead() {
        let known = row(1, .registerIdentity(identityIndex: 0))
        let warnings = UnfinishedLockWarning.warnings(
            for: refusal(naming: [1, 2]), rows: [known], readFailed: true, isRunning: { _ in false }
        )
        XCTAssertEqual(warnings.map(\.step), [.resume, .unknown])
        let text = warnings[1].explanation(identityLabel: { _ in "alice.dash" })
        XCTAssertTrue(text.contains("could not be read"), text)
        XCTAssertFalse(text.contains("No longer unfinished"), text)
    }

    func testShouldSayWhatEachLockIsForAndWhatToDo() {
        func text(_ row: Row?, _ step: UnfinishedLockWarning.Step) -> String {
            UnfinishedLockWarning(outPoint: outPoint(1).outPointHex, row: row, step: step)
                .explanation(identityLabel: { _ in "alice.dash" })
        }
        let registration = row(1, .registerIdentity(identityIndex: 3))
        XCTAssertEqual(text(registration, .resume), "Registers the identity at slot #3.")
        XCTAssertTrue(text(registration, .wait).contains("wait for that to finish"))
        XCTAssertEqual(text(row(1, .topUpIdentity(identityId: identity)), .resume), "Tops up alice.dash.")
        XCTAssertTrue(text(row(1, .registrationSlotTaken(identityIndex: 3)), .none).contains("Cannot be resumed"))
        XCTAssertTrue(
            text(row(1, .registerIdentity(identityIndex: 3), status: .recoveredFromChain), .resume)
                .contains("may already have used it")
        )
        XCTAssertTrue(text(nil, .none).contains("may have gone through"))
    }

    func testShouldNameTheRefusedPaymentInTheTitle() {
        let titles = [
            UnfinishedLockWarning.title(for: refusal(naming: [1]), finished: false),
            UnfinishedLockWarning.title(for: refusal(naming: [1, 2]), finished: false),
            UnfinishedLockWarning.title(for: refusal(.topUp, naming: [1]), finished: false),
            UnfinishedLockWarning.title(for: refusal(.topUp, naming: [1, 2]), finished: false),
        ]
        XCTAssertEqual(Set(titles).count, 4)
        XCTAssertTrue(titles[0].contains("registration is"), titles[0])
        XCTAssertTrue(titles[1].contains("registrations are"), titles[1])
        XCTAssertTrue(titles[2].contains("top-up of this identity is"), titles[2])
        XCTAssertTrue(titles[3].contains("top-ups of this identity are"), titles[3])
    }

    /// One lock that is unfinished, or that could not be read, keeps the
    /// warning about an unfinished payment.
    func testShouldCallTheWarningFinishedOnlyWhenEveryLockIs() {
        func allFinished(_ rows: [Row], readFailed: Bool = false) -> Bool {
            UnfinishedLockWarning.allFinished(
                UnfinishedLockWarning.warnings(
                    for: refusal(naming: [1, 2]), rows: rows, readFailed: readFailed, isRunning: { _ in false }
                )
            )
        }
        XCTAssertTrue(allFinished([]))
        XCTAssertFalse(allFinished([row(2, .registerIdentity(identityIndex: 0))]))
        XCTAssertFalse(allFinished([row(2, .registrationSlotTaken(identityIndex: 0))]))
        XCTAssertFalse(allFinished([], readFailed: true))
        XCTAssertFalse(UnfinishedLockWarning.allFinished([]))
    }

    func testShouldNotCallAFinishedPaymentUnfinished() {
        let titles = [
            UnfinishedLockWarning.title(for: refusal(naming: [1]), finished: true),
            UnfinishedLockWarning.title(for: refusal(naming: [1, 2]), finished: true),
            UnfinishedLockWarning.title(for: refusal(.topUp, naming: [1]), finished: true),
            UnfinishedLockWarning.title(for: refusal(.topUp, naming: [1, 2]), finished: true),
        ]
        XCTAssertEqual(Set(titles).count, 4)
        for title in titles { XCTAssertTrue(title.hasSuffix("may have gone through"), title) }
        for text in titles + [
            UnfinishedLockWarning.consequence(finished: true), UnfinishedLockWarning.guidance(finished: true),
        ] {
            XCTAssertFalse(text.contains("unfinished"), text)
            XCTAssertFalse(text.contains("Resum"), text)
        }
    }

    /// The lock a running registration pays with is told from the others the
    /// way the Identities tab leaves it out.
    func testShouldTellTheLockOfARunningRegistration() {
        let bySlot = row(1, .registerIdentity(identityIndex: 3))
        let resumed = row(2, .registerIdentity(identityIndex: 5))
        let idle = row(3, .registerIdentity(identityIndex: 4))
        let topUp = row(1, .topUpIdentity(identityId: identity))
        let running = [bySlot, resumed, idle, topUp].map {
            UnfinishedAssetLocksModel.isRunning(
                $0,
                runningRegistrations: [.init(walletId: wallet, identityIndex: 3)],
                resumedLocks: [outPoint(2)]
            )
        }
        XCTAssertEqual(running, [true, true, false, false])
    }

    // MARK: - pay anyway

    /// A lock that is gone, or used as the warning said, refuses nothing, so
    /// the ones after it are still acknowledged and the payment goes on.
    func testShouldAcknowledgeEveryLockAndPassOverTheOnesThatAreGone() async throws {
        var asked: [AssetLockBuiltOutPoint] = []
        try await UnfinishedLockRefusal.acknowledge(
            refusal(naming: [1, 2, 3]).outPoints,
            shownAsFinished: [outPoint(1).outPointHex]
        ) { lock in
            asked.append(lock)
            if lock == self.outPoint(1) { throw PlatformWalletError.assetLockAlreadyConsumed("used") }
            if lock == self.outPoint(2) { throw PlatformWalletError.assetLockNotTracked("gone") }
        }
        XCTAssertEqual(asked, [outPoint(1), outPoint(2), outPoint(3)])
    }

    /// The wallet can settle a lock in the background while the warning still
    /// shows it as unfinished. Rust no longer counts a used lock, so nothing
    /// but this stops a second payment the user did not agree to.
    func testShouldNotPayWhenALockShownAsUnfinishedWasUsed() async throws {
        let refusal = refusal(.topUp, naming: [1])
        let used: @MainActor (AssetLockBuiltOutPoint) async throws -> Void = { _ in
            throw PlatformWalletError.assetLockAlreadyConsumed("used")
        }
        func shownAsFinished(_ rows: [Row], readFailed: Bool = false) -> Set<String> {
            let warnings = UnfinishedLockWarning.warnings(
                for: refusal, rows: rows, readFailed: readFailed, isRunning: { _ in false }
            )
            return Set(warnings.filter(\.saysFinished).map(\.outPoint))
        }
        let listed = row(1, .topUpIdentity(identityId: identity))
        for shown in [shownAsFinished([listed]), shownAsFinished([], readFailed: true)] {
            do {
                try await UnfinishedLockRefusal.acknowledge(
                    refusal.outPoints, shownAsFinished: shown, with: used
                )
                XCTFail("the user has not been told that the lock was used")
            } catch let error as UnfinishedLockRefusal.UsedMeanwhile {
                XCTAssertTrue(error.localizedDescription.contains("may have gone through"), error.localizedDescription)
            }
        }
        // The list read again leaves the used lock out, and the user agrees to that.
        try await UnfinishedLockRefusal.acknowledge(
            refusal.outPoints, shownAsFinished: shownAsFinished([]), with: used
        )
    }

    func testShouldNotPayWhenAnAcknowledgementFails() async {
        var asked = 0
        do {
            try await UnfinishedLockRefusal.acknowledge(
                refusal(naming: [1, 2]).outPoints, shownAsFinished: []
            ) { _ in
                asked += 1
                throw PlatformWalletError.invalidParameter("not an identity lock")
            }
            XCTFail("the refusal of an acknowledgement must reach the user")
        } catch PlatformWalletError.invalidParameter {
        } catch {
            XCTFail("unexpected \(error)")
        }
        XCTAssertEqual(asked, 1)
        do {
            try await UnfinishedLockRefusal.acknowledge(["not an outpoint"], shownAsFinished: []) { _ in }
            XCTFail("text that names no lock acknowledges nothing")
        } catch {}
    }
}
