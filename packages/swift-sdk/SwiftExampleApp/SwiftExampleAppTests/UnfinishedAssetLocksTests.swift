import SwiftData
import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// How the Identities tab shows the unfinished asset locks Rust lists
/// (TEST_PLAN ID-40 and ID-49): every row reaches a section, only the locks
/// of flows this app runs are held back, and the list follows the newest
/// answer.
@MainActor
final class UnfinishedAssetLocksTests: XCTestCase {
    private typealias Row = UnfinishedAssetLocksModel.Row

    private let walletA = Data(repeating: 0xA1, count: 32)
    private let walletB = Data(repeating: 0xB2, count: 32)
    private let identity = Data(repeating: 0x42, count: 32)

    private func outPoint(_ byte: UInt8) -> AssetLockBuiltOutPoint {
        AssetLockBuiltOutPoint(rawBytes: Data(repeating: byte, count: 36))!
    }

    private func lock(
        _ byte: UInt8,
        _ action: UnfinishedAssetLock.Action,
        status: ManagedAssetLockManager.AssetLockStatus = .broadcast
    ) -> UnfinishedAssetLock {
        UnfinishedAssetLock(
            outPoint: outPoint(byte),
            fundingType: .identityRegistration,
            status: status,
            amountDuffs: 1_000_000,
            action: action
        )
    }

    // MARK: - sections

    /// Swift filters nothing by status or funding type: what Rust lists is
    /// shown, a lock that was never sent among them.
    func testShouldShowEveryListedLockWhateverItsStatus() {
        for status: ManagedAssetLockManager.AssetLockStatus in [
            .built, .broadcast, .instantSendLocked, .chainLocked, .recoveredFromChain,
        ] {
            let rows = [
                Row(walletId: walletA, lock: lock(1, .registerIdentity(identityIndex: 0), status: status)),
                Row(walletId: walletA, lock: lock(2, .topUpIdentity(identityId: identity), status: status)),
            ]
            let sections = UnfinishedAssetLocksModel.sections(of: rows, runningRegistrations: [], resumedLocks: [])
            XCTAssertEqual(sections.registrations, [rows[0]], "\(status)")
            XCTAssertEqual(sections.topUps, [rows[1]], "\(status)")
        }
    }

    func testShouldSplitTheLocksByWhatTheyAreFor() {
        let registrations = [
            Row(walletId: walletA, lock: lock(1, .registerIdentity(identityIndex: 0))),
            Row(walletId: walletA, lock: lock(2, .registrationSlotTaken(identityIndex: 1))),
        ]
        let topUps = [
            Row(walletId: walletA, lock: lock(3, .topUpIdentity(identityId: identity))),
            Row(walletId: walletA, lock: lock(4, .loadIdentity(identityIndex: 2))),
            Row(walletId: walletB, lock: lock(5, .assignRecipient)),
        ]
        let sections = UnfinishedAssetLocksModel.sections(
            of: registrations + topUps,
            runningRegistrations: [],
            resumedLocks: []
        )
        XCTAssertEqual(sections.registrations, registrations)
        XCTAssertEqual(sections.topUps, topUps)
    }

    /// Rust lists the lock a running registration pays with too. Only that
    /// wallet's slot is held back: the same slot of another wallet, and a
    /// top-up at the same slot, are not this registration.
    func testShouldLeaveOutOnlyTheRegistrationsThisAppRuns() {
        let running = Row(walletId: walletA, lock: lock(1, .registerIdentity(identityIndex: 3)))
        let otherWallet = Row(walletId: walletB, lock: lock(2, .registerIdentity(identityIndex: 3)))
        let otherSlot = Row(walletId: walletA, lock: lock(3, .registerIdentity(identityIndex: 4)))
        let topUp = Row(walletId: walletA, lock: lock(4, .loadIdentity(identityIndex: 3)))
        let sections = UnfinishedAssetLocksModel.sections(
            of: [running, otherWallet, otherSlot, topUp],
            runningRegistrations: [.init(walletId: walletA, identityIndex: 3)],
            resumedLocks: []
        )
        XCTAssertEqual(sections.registrations, [otherWallet, otherSlot])
        XCTAssertEqual(sections.topUps, [topUp])
    }

    /// Until Rust recorded the slot a lock rebuilt from the chain is resumed
    /// at, it lists the lock at another free one. The lock itself is held back
    /// then, and another such lock is not.
    func testShouldLeaveOutAResumedLockListedAtAnotherSlot() {
        let resumed = Row(walletId: walletA, lock: lock(1, .registerIdentity(identityIndex: 2)))
        let other = Row(walletId: walletA, lock: lock(2, .registerIdentity(identityIndex: 2)))
        let sections = UnfinishedAssetLocksModel.sections(
            of: [resumed, other],
            runningRegistrations: [.init(walletId: walletA, identityIndex: 1)],
            resumedLocks: [resumed.lock.outPoint]
        )
        XCTAssertEqual(sections.registrations, [other])
    }

    // MARK: - rows

    /// Submitting a lock whose slot is taken costs a penalty, so its row has
    /// no button and says why.
    func testShouldOfferNothingForATakenSlot() {
        XCTAssertNil(UnfinishedAssetLockRow.button(for: .registrationSlotTaken(identityIndex: 3)))
        let text = UnfinishedAssetLockRow.explanation(
            lock(1, .registrationSlotTaken(identityIndex: 3)),
            identityLabel: { _ in "" }
        )
        XCTAssertTrue(text.contains("Cannot be resumed"), text)
        XCTAssertTrue(text.contains("#3"), text)
    }

    /// Core finality is proven for such a lock, its use on Platform is not.
    func testShouldSayThatALockFoundOnTheChainMayBeUsed() {
        for (status, expected): (ManagedAssetLockManager.AssetLockStatus, Bool) in [
            (.recoveredFromChain, true), (.chainLocked, false),
        ] {
            let text = UnfinishedAssetLockRow.explanation(
                lock(1, .topUpIdentity(identityId: identity), status: status),
                identityLabel: { _ in "alice.dash" }
            )
            XCTAssertTrue(text.contains("Tops up alice.dash"), text)
            XCTAssertEqual(text.contains("may already have used it"), expected, text)
        }
    }

    func testShouldSayWhyALockIsStuckInWordsOfItsOwn() {
        let texts = AssetLockStuckReason.allCases.map(UnfinishedAssetLockRow.text(for:))
        XCTAssertEqual(Set(texts).count, AssetLockStuckReason.allCases.count)
        XCTAssertTrue(UnfinishedAssetLockRow.text(for: .notConnected).contains("connection"))
        XCTAssertTrue(UnfinishedAssetLockRow.text(for: .inputContested).contains("spent one of its coins"))
        XCTAssertTrue(UnfinishedAssetLockRow.text(for: .belowMinimum).contains("take its coins back"))
    }

    func testShouldOfferTheStepRustNames() {
        let expected: [(UnfinishedAssetLock.Action, String)] = [
            (.registerIdentity(identityIndex: 0), "resume"),
            (.topUpIdentity(identityId: identity), "resume"),
            (.loadIdentity(identityIndex: 0), "rescan"),
            (.assignRecipient, "assign"),
        ]
        for (action, identifier) in expected {
            XCTAssertEqual(UnfinishedAssetLockRow.button(for: action)?.identifier, identifier, "\(action)")
        }
    }

    func testShouldSayWhatPlatformGaveNoAnswerAbout() {
        XCTAssertTrue(UnfinishedAssetLocksNotes.notes(for: .init(readFailed: 0, notServed: 0)).isEmpty)
        let notes = UnfinishedAssetLocksNotes.notes(for: .init(readFailed: 2, notServed: 1))
        XCTAssertEqual(notes.count, 2)
        XCTAssertTrue(notes[0].contains("did not answer for 2"), notes[0])
        XCTAssertTrue(notes[1].contains("cannot tell yet"), notes[1])
    }

    // MARK: - model

    /// A wallet's answers, which the test can hold back.
    private actor Source: UnfinishedAssetLocksSource {
        nonisolated let walletId: Data
        private var locks: [UnfinishedAssetLock]
        private var readError: Error?
        private var giveUpError: Error?
        private var stuckReasons: [AssetLockBuiltOutPoint: AssetLockStuckReason] = [:]
        private let afterRefresh: [UnfinishedAssetLock]?
        private let answer: Result<UnfinishedAssetLocksRefresh, Error>
        private var gate: CheckedContinuation<Void, Never>?
        private var holdsNextRefresh: Bool
        private(set) var refreshes = 0

        init(
            walletId: Data,
            locks: [UnfinishedAssetLock],
            afterRefresh: [UnfinishedAssetLock]? = nil,
            answer: Result<UnfinishedAssetLocksRefresh, Error> = .success(.init(readFailed: 0, notServed: 0)),
            holdsFirstRefresh: Bool = false
        ) {
            self.walletId = walletId
            self.locks = locks
            self.afterRefresh = afterRefresh
            self.answer = answer
            self.holdsNextRefresh = holdsFirstRefresh
        }

        func unfinishedAssetLocks() async throws -> [UnfinishedAssetLock] {
            if let readError { throw readError }
            return locks
        }

        func refreshUnfinishedAssetLocks() async throws -> UnfinishedAssetLocksRefresh {
            refreshes += 1
            if holdsNextRefresh {
                holdsNextRefresh = false
                await withCheckedContinuation { gate = $0 }
            }
            if let afterRefresh { locks = afterRefresh }
            return try answer.get()
        }

        func assetLockStuckReason(of outPoint: AssetLockBuiltOutPoint) async throws -> AssetLockStuckReason? {
            stuckReasons[outPoint]
        }

        func giveUpUnsentAssetLock(outPoint: AssetLockBuiltOutPoint) async throws {
            if let giveUpError { throw giveUpError }
            locks.removeAll { $0.outPoint == outPoint }
        }

        func failReads(_ error: Error) { readError = error }
        func refuseToGiveUp(_ error: Error?) { giveUpError = error }
        func setStuckReason(_ reason: AssetLockStuckReason?, of lock: UnfinishedAssetLock) {
            stuckReasons[lock.outPoint] = reason
        }
        var isHeld: Bool { gate != nil }
        func release() {
            gate?.resume()
            gate = nil
        }
    }

    private struct Unreachable: LocalizedError {
        var errorDescription: String? { "no connection" }
    }

    private func waitUntil(_ condition: () async -> Bool) async throws {
        for _ in 0..<500 {
            if await condition() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("condition not met in time")
    }

    /// The user sees what the wallet holds while Platform is still asked,
    /// then only what is left.
    func testShouldShowTheLocksBeforePlatformAnswersAndDropTheUsedOnesAfter() async throws {
        let used = lock(1, .registerIdentity(identityIndex: 0), status: .built)
        let open = lock(2, .topUpIdentity(identityId: identity))
        let source = Source(
            walletId: walletA, locks: [used, open], afterRefresh: [open], holdsFirstRefresh: true
        )
        let model = UnfinishedAssetLocksModel()
        let refresh = Task { await model.refresh(from: [source]) }
        try await waitUntil { await source.isHeld }
        XCTAssertEqual(model.rows.map(\.lock), [used, open])
        XCTAssertTrue(model.isChecking)
        await source.release()
        await refresh.value
        XCTAssertEqual(model.rows.map(\.lock), [open])
        XCTAssertFalse(model.isChecking)
    }

    func testShouldAddUpWhatNoWalletGotAnAnswerAbout() async {
        let model = UnfinishedAssetLocksModel()
        await model.refresh(from: [
            Source(walletId: walletA, locks: [], answer: .success(.init(readFailed: 1, notServed: 2))),
            Source(walletId: walletB, locks: [], answer: .success(.init(readFailed: 3, notServed: 0))),
        ])
        XCTAssertEqual(model.unanswered, .init(readFailed: 4, notServed: 2))
        XCTAssertNil(model.checkError)
    }

    /// A check that failed as a whole hides nothing.
    func testShouldKeepTheLocksWhenTheCheckFails() async {
        let open = lock(1, .registerIdentity(identityIndex: 0))
        let model = UnfinishedAssetLocksModel()
        await model.refresh(from: [Source(walletId: walletA, locks: [open], answer: .failure(Unreachable()))])
        XCTAssertEqual(model.rows.map(\.lock), [open])
        XCTAssertEqual(model.checkError, "no connection")
    }

    /// One wallet's failed read neither empties its rows nor touches another
    /// wallet's.
    func testShouldKeepAWalletsRowsWhenItsReadFails() async {
        let first = Source(walletId: walletA, locks: [lock(1, .registerIdentity(identityIndex: 0))])
        let second = Source(walletId: walletB, locks: [lock(2, .assignRecipient)])
        let model = UnfinishedAssetLocksModel()
        await model.reload(from: [first, second])
        let rows = model.rows
        XCTAssertEqual(rows.map(\.walletId), [walletA, walletB])
        await first.failReads(Unreachable())
        await model.reload(from: [first, second])
        XCTAssertEqual(model.rows, rows)
        XCTAssertEqual(model.readError, "no connection")
        // A wallet that is gone takes its rows with it.
        await model.reload(from: [second])
        XCTAssertEqual(model.rows.map(\.walletId), [walletB])
        XCTAssertNil(model.readError)
    }

    /// The reason is Rust's, per lock, and the row follows it: it is read again
    /// with the list and goes away once Rust has none.
    func testShouldShowWhyRustCouldNotFinishALockUntilItDoes() async {
        let stuck = lock(1, .registerIdentity(identityIndex: 0), status: .built)
        let other = lock(2, .topUpIdentity(identityId: identity), status: .chainLocked)
        let source = Source(walletId: walletA, locks: [stuck, other])
        let model = UnfinishedAssetLocksModel()
        await source.setStuckReason(.notConnected, of: stuck)
        await model.reload(from: [source])
        XCTAssertEqual(model.rows.map(\.stuckReason), [.notConnected, nil])
        await source.setStuckReason(nil, of: stuck)
        await model.reload(from: [source])
        XCTAssertEqual(model.rows.map(\.stuckReason), [nil, nil])
    }

    /// The one way back to the coins when no other can pay for a new
    /// registration, so it does not depend on one.
    func testShouldGiveUpOnlyALockRustLeavesUnsentAndDropItsRow() async throws {
        let small = lock(1, .registerIdentity(identityIndex: 0), status: .built)
        let other = lock(2, .registerIdentity(identityIndex: 1), status: .built)
        let source = Source(walletId: walletA, locks: [small, other])
        let model = UnfinishedAssetLocksModel()
        await source.setStuckReason(.belowMinimum, of: small)
        await source.setStuckReason(.sendUnconfirmed, of: other)
        await model.reload(from: [source])
        XCTAssertEqual(model.rows.map(UnfinishedAssetLockRow.canBeGivenUp), [true, false])

        await source.refuseToGiveUp(Unreachable())
        do {
            try await model.giveUp(model.rows[0], from: [source])
            XCTFail("the refusal was lost")
        } catch is Unreachable {}
        XCTAssertEqual(model.rows.map(\.lock), [small, other])

        await source.refuseToGiveUp(nil)
        try await model.giveUp(model.rows[0], from: [source])
        XCTAssertEqual(model.rows.map(\.lock), [other])
    }

    /// Only a lock whose Core part Rust still works on is read again.
    func testShouldWaitForProofsOnlyWhileAListedLockHasNone() async {
        for (status, expected): (ManagedAssetLockManager.AssetLockStatus, Bool) in [
            (.built, true), (.broadcast, true), (.instantSendLocked, false), (.chainLocked, false),
            (.recoveredFromChain, false),
        ] {
            let model = UnfinishedAssetLocksModel()
            let listed = lock(1, .registerIdentity(identityIndex: 0), status: status)
            await model.reload(from: [Source(walletId: walletA, locks: [listed])])
            XCTAssertEqual(model.isWaitingForProofs, expected, "\(status)")
        }
    }

    /// Requests made while a check runs share one more check after it, with
    /// the latest wallets: none is lost, and they do not pile up.
    func testShouldRunOneMoreCheckForRequestsMadeDuringOne() async throws {
        let source = Source(walletId: walletA, locks: [], holdsFirstRefresh: true)
        let added = Source(walletId: walletB, locks: [lock(1, .assignRecipient)])
        let model = UnfinishedAssetLocksModel()
        let first = Task { await model.refresh(from: [source]) }
        try await waitUntil { await source.isHeld }
        let second = Task { await model.refresh(from: [source]) }
        let third = Task { await model.refresh(from: [source, added]) }
        try await Task.sleep(nanoseconds: 50_000_000)
        await source.release()
        await first.value
        await second.value
        await third.value
        let refreshes = await source.refreshes
        XCTAssertEqual(refreshes, 2)
        XCTAssertEqual(model.rows.map(\.walletId), [walletB])
    }

    // MARK: - running top-ups

    private func result(_ balance: UInt64 = 5) -> ManagedPlatformWallet.IdentityTopUpResult {
        .init(identityId: identity, newBalance: balance)
    }

    func testShouldResumeALockOnceAtATime() async throws {
        let coordinator = IdentityTopUpCoordinator()
        let row = Row(walletId: walletA, lock: lock(1, .topUpIdentity(identityId: identity)))
        let expected = result()
        let (gate, open) = AsyncStream<Void>.makeStream()
        let task = try XCTUnwrap(coordinator.resume(row.id) {
            for await _ in gate { break }
            return expected
        })
        XCTAssertTrue(coordinator.isRunning(row))
        XCTAssertTrue(coordinator.hasInFlightTopUps)
        XCTAssertNil(coordinator.resume(row.id) { expected })
        do {
            _ = try await coordinator.run(.resume(row.id)) { 1 }
            XCTFail("the manual resume must not run beside the first")
        } catch is IdentityTopUpCoordinator.AlreadyResuming {}
        open.yield()
        await task.value
        XCTAssertFalse(coordinator.hasInFlightTopUps)
        XCTAssertEqual(coordinator.endedCount, 1, "only the resume that ran has ended")
        let outcome = try XCTUnwrap(coordinator.outcomes.first)
        guard case .toppedUp(expected) = outcome.result else { return XCTFail("\(outcome.result)") }
        XCTAssertEqual(coordinator.outcomes.count, 1)
        XCTAssertEqual(outcome.outPoint, row.lock.outPoint)
        coordinator.acknowledge(outcome.id)
        XCTAssertTrue(coordinator.outcomes.isEmpty)
        // An outpoint pays once, so an ended resume never blocks another.
        XCTAssertNotNil(coordinator.resume(row.id) { expected })
    }

    /// The SDK does not name the lock a new top-up builds, so every lock for
    /// the same identity of the same wallet waits for it, and no other.
    func testShouldHoldTheLocksOfAnIdentityANewTopUpPays() async throws {
        let coordinator = IdentityTopUpCoordinator()
        let same = Row(walletId: walletA, lock: lock(1, .topUpIdentity(identityId: identity)))
        let otherWallet = Row(walletId: walletB, lock: lock(1, .topUpIdentity(identityId: identity)))
        let otherIdentity = Row(
            walletId: walletA, lock: lock(2, .topUpIdentity(identityId: Data(repeating: 9, count: 32)))
        )
        let balance = try await coordinator.run(.newLock(walletId: walletA, identityId: identity)) {
            XCTAssertTrue(coordinator.isRunning(same))
            XCTAssertFalse(coordinator.isRunning(otherWallet))
            XCTAssertFalse(coordinator.isRunning(otherIdentity))
            return 7
        }
        XCTAssertEqual(balance, 7)
        XCTAssertFalse(coordinator.isRunning(same))
        XCTAssertTrue(coordinator.outcomes.isEmpty)
    }

    /// A failed resume tells the user what Rust's class allows, and that the
    /// same lock can be resumed when it may have gone through.
    func testShouldKeepAFailedResumeUntilItIsSeen() async throws {
        let coordinator = IdentityTopUpCoordinator()
        let row = Row(walletId: walletA, lock: lock(1, .topUpIdentity(identityId: identity)))
        let task = coordinator.resume(row.id) {
            throw PlatformWalletError.transactionBroadcastUnconfirmed(
                "no answer", payment: PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)
            )
        }
        await task?.value
        let outcome = try XCTUnwrap(coordinator.outcomes.first)
        XCTAssertFalse(coordinator.isRunning(row))
        XCTAssertEqual(UnfinishedAssetLocksUpdates.title(of: outcome), "May have gone through")
        let message = UnfinishedAssetLocksUpdates.message(of: outcome, identityLabel: { _ in "" })
        XCTAssertTrue(message.contains("pays only once"), message)
    }

    /// The list is checked again after each top-up that ends, also when
    /// another one starts at the same moment and `running` looks the same.
    func testShouldCountATopUpThatEndsWhileAnotherStarts() async throws {
        let coordinator = IdentityTopUpCoordinator()
        let flow = IdentityTopUpCoordinator.Flow.newLock(walletId: walletA, identityId: identity)
        let (gate, open) = AsyncStream<Void>.makeStream()
        _ = try await coordinator.run(flow) { 1 }
        let next = Task { try await coordinator.run(flow) { for await _ in gate { break } } }
        while !coordinator.hasInFlightTopUps { await Task.yield() }
        XCTAssertEqual(coordinator.running, [flow])
        XCTAssertEqual(coordinator.endedCount, 1)
        open.yield()
        try await next.value
        XCTAssertEqual(coordinator.endedCount, 2)
    }

    // MARK: - assigning a recipient

    /// The assignment cannot be undone, so an identity that could not spend
    /// the credits is refused before it.
    func testShouldRefuseToAssignALockToAVotingOnlyIdentity() throws {
        let container = try DashModelContainer.createInMemory()
        let context = container.mainContext
        let voter = PersistentIdentity(identityId: identity, identityType: .masternode, network: .testnet)
        voter.masternodeRole = .voter
        context.insert(voter)
        try context.save()

        XCTAssertEqual(
            AssignTopUpRecipientView.refusal(of: identity, on: .testnet, in: context),
            PersistentIdentity.votingOnlyRecipientMessage
        )
    }

    /// Rust does not look at the recipient's keys, so what the device cannot
    /// vouch for is refused, a stored row without a wallet included.
    func testShouldAssignALockOnlyToAnIdentityOfAWalletOnThisDevice() throws {
        let container = try DashModelContainer.createInMemory()
        let context = container.mainContext
        let wallet = PersistentWallet(walletId: Data(repeating: 1, count: 32), network: .testnet)
        context.insert(wallet)
        let held = PersistentIdentity(identityId: identity, network: .testnet)
        context.insert(held)
        held.wallet = wallet
        let loadedById = Data(repeating: 8, count: 32)
        context.insert(PersistentIdentity(identityId: loadedById, identityType: .user, network: .testnet))
        try context.save()

        func refusal(of id: Data, on network: Network = .testnet) -> String? {
            AssignTopUpRecipientView.refusal(of: id, on: network, in: context)
        }
        let refused = AssignTopUpRecipientView.notInAWalletMessage
        XCTAssertNil(refusal(of: identity))
        XCTAssertEqual(refusal(of: loadedById), refused, "stored, but no wallet holds it")
        XCTAssertEqual(refusal(of: Data(repeating: 9, count: 32)), refused, "not stored")
        XCTAssertEqual(refusal(of: identity, on: .mainnet), refused, "held on another network")
    }

    /// Rust stores the assignment before the call can still fail.
    func testShouldNotSayThatNothingWasAssignedAfterAnError() {
        typealias Failure = AssignTopUpRecipientView.Failure
        XCTAssertEqual(Failure(message: "", isRefusal: true).title, "Not assigned")
        XCTAssertEqual(Failure(message: "", isRefusal: false).title, "Assignment not confirmed")
    }
}
