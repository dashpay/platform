import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Pins what the batch screen decides from its state: when an outcome warns
/// not to sign its items again, and when the pending list allows signing a
/// new batch.
final class BatchTransactionsDecisionTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private static let receipt = VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 7)

    private static func record(_ state: BatchIntent.State, mayStillExecute: Bool = true) -> BatchIntent {
        BatchIntent(
            intentId: id(2),
            attempts: [BatchIntent.Attempt(id: id(2), form: .split)],
            state: state,
            mayStillExecute: mayStillExecute)
    }

    private static let unresolvedError = BatchError.unresolvedAfterSigning(
        underlyingMessage: "wait timed out", intent: record(.unresolved))

    // MARK: Do-not-sign-again warning

    func testShouldWarnUntilAResolutionSettlesTheBatch() {
        let error = Self.unresolvedError
        XCTAssertTrue(BatchTransactionsUI.warnsNotToSignAgain(error, settled: nil), "nothing resolved it yet")
        XCTAssertTrue(
            BatchTransactionsUI.warnsNotToSignAgain(error, settled: Self.record(.unresolved)),
            "a resolution that proved nothing keeps the warning")
        XCTAssertFalse(
            BatchTransactionsUI.warnsNotToSignAgain(
                error, settled: Self.record(
                    .included(attemptId: Self.id(2), receipt: Self.receipt), mayStillExecute: false)),
            "a proved inclusion settles it")
        XCTAssertFalse(
            BatchTransactionsUI.warnsNotToSignAgain(
                error, settled: Self.record(.firstNonceConsumed, mayStillExecute: false)),
            "a consumed first nonce settles it")
        XCTAssertTrue(
            BatchTransactionsUI.warnsNotToSignAgain(
                error, settled: Self.record(.other(BatchOtherValue(type: "future_state", tag: 9, fields: [:])))),
            "a state this SDK does not know never lifts the warning")
    }

    func testShouldWarnOnlyWhenTheErrorSaysTheBatchMayStillExecute() {
        XCTAssertFalse(BatchTransactionsUI.warnsNotToSignAgain(.sdkError("not sent"), settled: nil))
        XCTAssertTrue(BatchTransactionsUI.warnsNotToSignAgain(.unreadableOutcome("unreadable"), settled: nil))
        let neverSent = BatchError.signedNotSent(
            underlyingMessage: "not stored",
            intent: BatchIntent(
                intentId: Self.id(2), attempts: [], state: .unresolved, mayStillExecute: false, neverSent: true),
            isRetryable: true)
        XCTAssertFalse(BatchTransactionsUI.warnsNotToSignAgain(neverSent, settled: nil))
    }

    // MARK: Signing gate

    private final class Wallet {}

    func testShouldAllowSigningOnlyAfterReadingThePendingListForTheShownIdentityWalletAndRead() {
        let wallet = Wallet(), reloaded = Wallet()
        let read = BatchTransactionsUI.PendingRead(
            identityId: Self.id(1), wallet: ObjectIdentifier(wallet), revision: 3)
        let loaded = BatchTransactionsUI.PendingBatches.loaded([], for: read)

        XCTAssertTrue(loaded.allowsSigning(for: read))
        XCTAssertEqual(loaded.shown(for: read), loaded)

        // Another identity, a refresh, or the wallet unloaded or loaded
        // again: the list read before says nothing about the new one.
        let stale = [
            BatchTransactionsUI.PendingRead(identityId: Self.id(9), wallet: ObjectIdentifier(wallet), revision: 3),
            BatchTransactionsUI.PendingRead(identityId: Self.id(1), wallet: ObjectIdentifier(wallet), revision: 4),
            BatchTransactionsUI.PendingRead(identityId: Self.id(1), wallet: ObjectIdentifier(reloaded), revision: 3),
            BatchTransactionsUI.PendingRead(identityId: Self.id(1), wallet: nil, revision: 3),
        ]
        for current in stale {
            XCTAssertFalse(loaded.allowsSigning(for: current), "\(current)")
            XCTAssertEqual(loaded.shown(for: current), .loading, "\(current)")
        }

        // Nothing read yet, a failed read, or no identity chosen.
        XCTAssertFalse(BatchTransactionsUI.PendingBatches.loading.allowsSigning(for: read))
        let failed = BatchTransactionsUI.PendingBatches.failed("store unavailable", for: read)
        XCTAssertFalse(failed.allowsSigning(for: read))
        XCTAssertEqual(failed.shown(for: read), failed)
        let noIdentity = BatchTransactionsUI.PendingRead(identityId: nil, wallet: nil, revision: 0)
        XCTAssertFalse(BatchTransactionsUI.PendingBatches.loaded([], for: noIdentity).allowsSigning(for: noIdentity))
        withExtendedLifetime((wallet, reloaded)) {}
    }

    /// Choosing B and then A again before B's read ends must not reuse the
    /// list read for A before: A's new read is still running.
    func testShouldNotAllowSigningOnReturningToAnIdentityUntilItsNewReadEnds() {
        let wallet = ObjectIdentifier(Wallet.self)
        var list = BatchTransactionsUI.PendingList()
        list.select(Self.id(1))
        let firstA = list.read(wallet: wallet)
        list.finish(.loaded([], for: firstA))
        XCTAssertTrue(list.allowsSigning(for: firstA))

        list.select(Self.id(9))
        let b = list.read(wallet: wallet)
        XCTAssertFalse(list.allowsSigning(for: b), "B's read has not ended")

        list.select(Self.id(1))
        let secondA = list.read(wallet: wallet)
        XCTAssertNotEqual(secondA, firstA, "the new read of A is another read")
        XCTAssertFalse(list.allowsSigning(for: secondA), "A's new read has not ended")
        XCTAssertEqual(list.batches.shown(for: secondA), .loading)

        // B's read ending late says nothing about A.
        list.finish(.loaded([], for: b))
        XCTAssertFalse(list.allowsSigning(for: secondA))

        list.finish(.loaded([], for: secondA))
        XCTAssertTrue(list.allowsSigning(for: secondA))
    }

    func testShouldNotAllowSigningAfterAReadAgainUntilThatReadEnds() {
        let wallet = ObjectIdentifier(Wallet.self)
        var list = BatchTransactionsUI.PendingList()
        list.select(Self.id(1))
        let first = list.read(wallet: wallet)
        list.finish(.loaded([], for: first))

        list.readAgain()
        let again = list.read(wallet: wallet)
        XCTAssertNotEqual(again, first)
        XCTAssertFalse(list.allowsSigning(for: again))
        XCTAssertFalse(list.allowsSigning(for: first), "what the earlier read left is dropped")
        list.finish(.loaded([], for: again))
        XCTAssertTrue(list.allowsSigning(for: again))
    }

    func testShouldTellRecordRowsApartByTheirIntent() {
        XCTAssertEqual(BatchTransactionsUI.tag(Self.record(.unresolved)), String(repeating: "02", count: 8))
    }
}
