import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Pins what the batch screen decides from its state: when an outcome warns
/// not to sign its items again, and when the pending list allows signing a
/// new batch.
final class BatchTransactionsDecisionTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private static let receipt = VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 7)

    private static func record(_ state: BatchIntent.State) -> BatchIntent {
        BatchIntent(
            intentId: id(2),
            attempts: [BatchIntent.Attempt(id: id(2), form: .split)],
            state: state)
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
                error, settled: Self.record(.included(attemptId: Self.id(2), receipt: Self.receipt))),
            "a proved inclusion settles it")
        XCTAssertFalse(
            BatchTransactionsUI.warnsNotToSignAgain(error, settled: Self.record(.firstNonceConsumed)),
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
            intent: BatchIntent(intentId: Self.id(2), attempts: [], state: .unresolved, neverSent: true),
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

    func testShouldTellRecordRowsApartByTheirIntent() {
        XCTAssertEqual(BatchTransactionsUI.tag(Self.record(.unresolved)), String(repeating: "02", count: 8))
    }
}
