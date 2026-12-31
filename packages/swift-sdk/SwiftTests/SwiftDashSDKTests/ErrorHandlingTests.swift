// ErrorHandlingTests.swift
// SwiftExampleAppTests
//
// Unit tests for centralized error handling utilities.

import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

final class ErrorHandlingTests: XCTestCase {

    func testCoreInsufficientFundsFFIResultMapping() {
        XCTAssertEqual(
            PlatformWalletResultCode(
                ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_CORE_INSUFFICIENT_FUNDS
            ),
            .errorCoreInsufficientFunds
        )
    }

    func testAssetLockRecoveryFFIResultMappings() {
        XCTAssertEqual(
            PlatformWalletResultCode(ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_NOT_TRACKED),
            .errorAssetLockNotTracked
        )
        XCTAssertEqual(
            PlatformWalletResultCode(ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_ALREADY_CONSUMED),
            .errorAssetLockAlreadyConsumed
        )
        XCTAssertEqual(
            PlatformWalletResultCode(ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_FUNDING_MISMATCH),
            .errorAssetLockFundingMismatch
        )
    }

    func testAssetLockInsufficientFundsFFIResultMapping() {
        // The asset-lock coin-selection shortfall (dashpay/platform#4073).
        // Swift could not decode code 29 at all before this mirror existed —
        // no raw-value case and no C-enum arm meant it fell through to
        // .errorUnknown, so the Rust-side typed code died at the Swift
        // boundary while Kotlin already branched on it.
        XCTAssertEqual(
            PlatformWalletResultCode(
                ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INSUFFICIENT_FUNDS
            ),
            .errorAssetLockInsufficientFunds
        )
        XCTAssertNotEqual(
            PlatformWalletResultCode(
                ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INSUFFICIENT_FUNDS
            ),
            .errorUnknown
        )
        // The raw value is hand-mirrored ABI, not a derived ordinal.
        XCTAssertEqual(
            PlatformWalletResultCode.errorAssetLockInsufficientFunds.rawValue,
            29
        )

        // The structured available/required duffs ride the message string —
        // PlatformWalletFFIResult carries no per-error value fields, so the
        // typed error must carry them through unaltered.
        let rendered = "asset lock coin selection is short: available 18000000 duffs, "
            + "required 100000000 duffs"
        let error = PlatformWalletError(
            code: .errorAssetLockInsufficientFunds,
            message: rendered
        )
        guard case .assetLockInsufficientFunds(let message, _) = error else {
            return XCTFail("expected typed assetLockInsufficientFunds error")
        }
        XCTAssertEqual(message, rendered)
        XCTAssertEqual(error.errorDescription, rendered)
    }

    /// The persister block (49-54). Each code must decode from its
    /// generated C constant, keep its own raw value, and reach a typed
    /// `PlatformWalletError` case — the three edits a new code needs on
    /// this side. Without the `init(ffi:)` arm a code compiles fine and
    /// silently degrades to `.errorUnknown`, losing the classification the
    /// Rust side went to the trouble of carrying across.
    func testPersisterFFIResultMappings() {
        let mappings: [(PlatformWalletFFIResultCode, PlatformWalletResultCode, Int32)] = [
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_LOAD_TRANSIENT,
                .errorPersisterLoadTransient, 49
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_LOAD_FATAL,
                .errorPersisterLoadFatal, 50
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_STORE_TRANSIENT,
                .errorPersisterStoreTransient, 51
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_STORE_FATAL,
                .errorPersisterStoreFatal, 52
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_STORE_CONSTRAINT,
                .errorPersisterStoreConstraint, 53
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_RESTORE,
                .errorPersisterRestore, 54
            ),
        ]

        for (ffi, expected, rawValue) in mappings {
            XCTAssertEqual(PlatformWalletResultCode(ffi: ffi), expected)
            XCTAssertNotEqual(PlatformWalletResultCode(ffi: ffi), .errorUnknown)
            // Hand-mirrored ABI, not a derived ordinal.
            XCTAssertEqual(expected.rawValue, rawValue)
        }
    }

    /// The two retryable persister codes must arrive as their own typed
    /// cases carrying the Rust message, and must not be confused with the
    /// non-retryable siblings that share an operation.
    func testPersisterTypedErrorCases() {
        let busy = "failed to persist wallet registration changeset: "
            + "persistence backend error (Transient): database is locked"
        let storeTransient = PlatformWalletError(
            code: .errorPersisterStoreTransient,
            message: busy
        )
        guard case .persisterStoreTransient(let storeMessage, _) = storeTransient else {
            return XCTFail("expected typed persisterStoreTransient error")
        }
        XCTAssertEqual(storeMessage, busy)
        // The chain stays reachable for logs — on the associated value and
        // on failureReason — but must never be the alert text.
        XCTAssertEqual(storeTransient.failureReason, busy)

        guard case .persisterStoreConstraint = PlatformWalletError(
            code: .errorPersisterStoreConstraint,
            message: "constraint failed"
        ) else {
            return XCTFail("a constraint violation must not read as a transient or fatal store")
        }

        guard case .persisterLoadTransient = PlatformWalletError(
            code: .errorPersisterLoadTransient,
            message: busy
        ) else {
            return XCTFail("expected typed persisterLoadTransient error")
        }

        guard case .persisterRestore(let restoreMessage, _) = PlatformWalletError(
            code: .errorPersisterRestore,
            message: "failed to restore persisted platform-address state: wallet is locked"
        ) else {
            return XCTFail("expected typed persisterRestore error")
        }
        XCTAssertEqual(
            restoreMessage,
            "failed to restore persisted platform-address state: wallet is locked"
        )
    }

    /// `errorDescription` is what a default SwiftUI alert renders, so the
    /// persister cases must answer it with an instruction rather than the
    /// Rust error chain — and must not describe a failed write as a failed
    /// read. The chain belongs on `failureReason`.
    func testPersisterErrorsSplitUserTextFromDiagnostics() {
        let busy = "failed to persist wallet registration changeset: "
            + "persistence backend error (Transient): database is locked"
        let expected: [(PlatformWalletResultCode, String)] = [
            // Unclassified (no payment class): no retry is invited.
            (.errorPersisterLoadTransient, "The wallet database is busy."),
            (.errorPersisterStoreTransient, "The wallet database is busy."),
            (
                .errorPersisterLoadFatal,
                "The wallet data could not be read and may need to be restored."
            ),
            (
                .errorPersisterRestore,
                "The wallet data could not be read and may need to be restored."
            ),
            (
                .errorPersisterStoreFatal,
                "The wallet data could not be saved and may need to be restored."
            ),
            (
                .errorPersisterStoreConstraint,
                "The wallet data could not be saved and may need to be restored."
            ),
        ]

        for (code, userText) in expected {
            let error = PlatformWalletError(code: code, message: busy)
            XCTAssertEqual(error.errorDescription, userText, "code \(code)")
            XCTAssertEqual(error.failureReason, busy, "code \(code) must keep the chain for logs")
        }
    }

    // MARK: - Consensus rejections

    /// The four consensus families decode from their generated C constants,
    /// and the `None` value is absence rather than a family: it is what
    /// pairs with `consensus_code == 0`.
    func testShouldMapEveryConsensusErrorKindFromFFI() {
        let mappings: [(PlatformWalletFFIConsensusErrorKind, PlatformConsensusError.Kind)] = [
            (PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_BASIC, .basic),
            (PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_SIGNATURE, .signature),
            (PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_FEE, .fee),
            (PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_STATE, .state),
        ]
        for (ffi, expected) in mappings {
            XCTAssertEqual(PlatformConsensusError.Kind(ffi: ffi), expected)
        }
        XCTAssertNil(
            PlatformConsensusError.Kind(ffi: PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_NONE)
        )
    }

    /// A rejection Rust left on the catch-all code reaches the host as the
    /// typed consensus case, carrying Platform's own code and family plus the
    /// message the `.unknown` case would have carried. 40722 is the second
    /// once-per-identity token claim, which the example app branches on.
    func testShouldSurfaceAConsensusRejectionOnTheCatchAllCode() {
        let rendered = "Token operation failed: Token claim failed: identity already claimed"
        let error = PlatformWalletError(
            code: .errorUnknown,
            message: rendered,
            consensus: PlatformConsensusError(code: 40722, kind: .state)
        )

        guard case .consensusRejection(let consensus, let message, _) = error else {
            return XCTFail("expected typed consensusRejection error, got \(error)")
        }
        XCTAssertEqual(consensus.code, 40722)
        XCTAssertEqual(consensus.kind, .state)
        XCTAssertEqual(message, rendered)
        XCTAssertEqual(error.errorDescription, rendered)
        // The accessor is what callers branch on, so it must agree.
        XCTAssertEqual(error.consensusError, consensus)
    }

    /// The catch-all without a verdict stays `.unknown`, and a dedicated code
    /// keeps its own case even when a verdict rides along: the wallet layer
    /// chose that classification and it carries what the case exists for.
    func testShouldNotTurnEveryFailureIntoAConsensusRejection() {
        let plain = PlatformWalletError(code: .errorUnknown, message: "timed out")
        guard case .unknown = plain else {
            return XCTFail("a catch-all with no verdict must stay unknown, got \(plain)")
        }
        XCTAssertNil(plain.consensusError)

        let dedicated = PlatformWalletError(
            code: .errorAddressNonceMismatch,
            message: "submitted nonce 1, Platform expected 2",
            consensus: PlatformConsensusError(code: 40603, kind: .state)
        )
        guard case .addressNonceMismatch = dedicated else {
            return XCTFail("a dedicated code must keep its case, got \(dedicated)")
        }
        XCTAssertNil(dedicated.consensusError)
    }

    /// A shielded payment a node refused keeps its unconfirmed case and
    /// Rust's class, and gives the refusal as its reason.
    func testShouldKeepANodesRefusalOfAnUnconfirmedShieldedPayment() {
        let refusal = PlatformConsensusError(code: 40719, kind: .state)
        let refused = PlatformWalletError(
            code: .errorShieldedSpendUnconfirmed,
            message: "the price is too low",
            consensus: refusal,
            payment: .maybeSent
        )
        guard case .shieldedSpendUnconfirmed("the price is too low", refusal, .maybeSent) = refused else {
            return XCTFail("a refused payment must stay unconfirmed, got \(refused)")
        }
        XCTAssertEqual(refused.consensusError, refusal)
        XCTAssertEqual(refused.delivery, .maybeSent)
        XCTAssertFalse(refused.isRetryable)

        let timedOut = PlatformWalletError(
            code: .errorShieldedSpendUnconfirmed, message: "timed out", payment: .maybeSent
        )
        XCTAssertNil(timedOut.consensusError)
    }

    /// The result wrapper reads the verdict off the C struct's own fields, so
    /// a result with no rejection reports none rather than a zero code.
    func testShouldReadTheConsensusVerdictFromTheFFIResult() {
        let rejected = PlatformWalletResult(
            PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN,
                message: nil,
                consensus_code: 40722,
                consensus_kind: PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_STATE,
                payment_delivery: PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT,
                held_asset_lock: OutPointFFI(),
                retryable: false,
                platform_refusal: false,
                consensus_detail: nil
            )
        )
        XCTAssertEqual(
            rejected.consensusError,
            PlatformConsensusError(code: 40722, kind: .state)
        )

        // The two-field convenience init is the "this side invented the
        // failure" shape, and must not fabricate a rejection.
        let invented = PlatformWalletResult(
            PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NULL_POINTER,
                message: nil
            )
        )
        XCTAssertNil(invented.consensusError)
    }

    /// A raw held asset lock: txid 0...31, so a reversal shows, vout 2.
    private static let heldOutPoint: OutPointFFI = {
        var outPoint = OutPointFFI()
        withUnsafeMutableBytes(of: &outPoint.txid) { $0.copyBytes(from: 0..<32) }
        outPoint.vout = 2
        return outPoint
    }()

    private static func result(
        _ code: PlatformWalletFFIResultCode,
        _ delivery: PlatformWalletFFIPaymentDelivery,
        held: OutPointFFI = OutPointFFI(),
        retryable: Bool = false,
        consensusCode: UInt32 = 0,
        platformRefusal: Bool = false
    ) -> PlatformWalletResult {
        PlatformWalletResult(
            PlatformWalletFFIResult(
                code: code,
                message: nil,
                consensus_code: consensusCode,
                consensus_kind: consensusCode == 0
                    ? PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_NONE
                    : PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_STATE,
                payment_delivery: delivery,
                held_asset_lock: held,
                retryable: retryable,
                platform_refusal: platformRefusal,
                consensus_detail: nil
            )
        )
    }

    /// Whether a failure reads as Platform's refusal is the result's own
    /// marker, read as it is: Swift derives nothing from the consensus code
    /// or the class, and the class stays `.maybeSent` beside it.
    func testShouldReadThePlatformRefusalMarkerFromTheResult() {
        let refused = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT,
                consensusCode: 40706,
                platformRefusal: true
            )
        )
        XCTAssertTrue(refused.isPlatformRefusal)
        XCTAssertEqual(refused.delivery, .maybeSent)
        XCTAssertFalse(refused.isRetryable)
        XCTAssertEqual(refused.consensusError?.code, 40706)
        XCTAssertEqual(
            refused.payment,
            PlatformPaymentClass(delivery: .maybeSent, isRetryable: false, isPlatformRefusal: true)
        )

        // The same code and class without Rust's marker are not a refusal.
        let unmarked = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT,
                consensusCode: 40706
            )
        )
        XCTAssertFalse(unmarked.isPlatformRefusal)

        // A failure no wallet error classified, and one Swift threw itself,
        // carry no marker.
        XCTAssertFalse(PlatformWalletError(
            result: Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN)
        ).isPlatformRefusal)
        XCTAssertFalse(PlatformWalletError.invalidParameter("raised by Swift").isPlatformRefusal)
    }

    private static var expectedHeldLock: PlatformPaymentDelivery {
        .lockHeld(AssetLockBuiltOutPoint(rawBytes: Data(0..<32) + Data([2, 0, 0, 0]))!)
    }

    /// The result wrapper reads the payment-delivery class off the C struct,
    /// the held asset lock with it, and a success carries none.
    func testShouldReadThePaymentDeliveryFromTheFFIResult() {
        XCTAssertEqual(
            Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT)
                .paymentDelivery,
            .notSent
        )
        XCTAssertEqual(
            Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD,
                held: Self.heldOutPoint
            ).paymentDelivery,
            Self.expectedHeldLock
        )

        let success = PlatformWalletResult(
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        )
        XCTAssertNil(success.paymentDelivery)
    }

    /// The catch-all codes keep the class the result carried instead of the
    /// one their code shares: a pre-dispatch failure folded into code 6 or
    /// 99 stays `.notSent`, and a held lock keeps its outpoint.
    func testShouldKeepTheResultsDeliveryOnTheCatchAllCases() {
        let notSentOperation = PlatformWalletError(
            result: Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT)
        )
        guard case .walletOperation = notSentOperation else {
            return XCTFail("expected walletOperation, got \(notSentOperation)")
        }
        XCTAssertEqual(notSentOperation.delivery, .notSent)

        let notSentUnknown = PlatformWalletError(
            result: Self.result(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT)
        )
        XCTAssertEqual(notSentUnknown.delivery, .notSent)

        let timedOut = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD,
                held: Self.heldOutPoint
            )
        )
        XCTAssertEqual(timedOut.delivery, Self.expectedHeldLock)

        for code in [
            PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED,
            PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_RECIPIENT_MISMATCH,
        ] {
            let held = PlatformWalletError(
                result: Self.result(code, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD, held: Self.heldOutPoint)
            )
            XCTAssertEqual(held.delivery, Self.expectedHeldLock, "\(held)")
        }
    }

    /// Every case built from a result keeps the class and the retry that
    /// result carried, whatever its code: Swift's view of a result is the
    /// one Kotlin reads from the same fields. A failure no wallet error
    /// classified stays unclassified.
    func testShouldKeepTheResultsClassOnEveryCase() {
        let deliveries: [(PlatformWalletFFIPaymentDelivery, PlatformPaymentDelivery?)] = [
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT, .notSent),
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT, .maybeSent),
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD, Self.expectedHeldLock),
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN, nil),
        ]
        // The C header's codes, listed here rather than read back from the
        // Swift mapping: one that starts folding into `errorUnknown` fails.
        // Built in separate statements: one chained `+` expression is too
        // slow for the type checker on CI.
        var known: Set<Int> = [29, 31, 83, 89, 90, 91, 92, 93, 94, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107]
        known.formUnion(109...133)
        known.formUnion(1...27)
        known.formUnion(34...42)
        known.formUnion(46...61)
        known.formUnion(63...66)
        known.formUnion(68...81)
        known.formUnion(85...88)
        known.formUnion(95...97)
        for raw in 1...135 {
            let code = PlatformWalletFFIResultCode(rawValue: numericCast(raw))
            let expectedCode: Int32 = known.contains(raw) ? Int32(raw) : 99
            XCTAssertEqual(PlatformWalletResultCode(ffi: code).rawValue, expectedCode, "code \(raw)")
            guard known.contains(raw) else { continue }
            for (delivery, expected) in deliveries {
                // Rust marks a retry only where nothing left the wallet:
                // never an unclassified, maybe-sent or held-lock failure.
                for retryable in expected == .notSent ? [false, true] : [false] {
                    let error = PlatformWalletError(
                        result: Self.result(code, delivery, held: Self.heldOutPoint, retryable: retryable)
                    )
                    XCTAssertEqual(error.delivery, expected, "\(error)")
                    XCTAssertEqual(error.isRetryable, retryable, "\(error)")
                }
            }
        }

        // The value-carrying marketplace cases and the consensus rejection
        // keep it too, including the `.notSent` their code shares with
        // maybe-sent failures.
        let price = PlatformWalletError(
            code: .errorDocumentPriceChanged,
            message: #"{"documentId":"doc","expected":10,"actual":12}"#,
            payment: .maybeSent
        )
        XCTAssertEqual(price.delivery, .maybeSent)
        let credits = PlatformWalletError(
            code: .errorInsufficientIdentityCredits,
            message: #"{"identityId":"identity","required":101,"available":100}"#,
            payment: .maybeSent
        )
        XCTAssertEqual(credits.delivery, .maybeSent)
        let rejected = PlatformWalletError(
            code: .errorUnknown,
            message: "refused",
            consensus: PlatformConsensusError(code: 40722, kind: .state),
            payment: .maybeSent
        )
        XCTAssertEqual(rejected.delivery, .maybeSent)
        let contest = PlatformWalletError(
            code: .errorContestedNameNotTradable,
            message: #"{"label":"a11ce","endsAtMs":1234}"#,
            payment: PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        )
        guard case .contestedNameNotTradable = contest else {
            return XCTFail("expected contestedNameNotTradable, got \(contest)")
        }
        XCTAssertEqual(contest.delivery, .notSent)
        XCTAssertTrue(contest.isRetryable)
    }

    /// The retry is the result's own: Swift reads it and decides nothing from
    /// the case or the class.
    func testShouldReadTheRetryFromTheResult() {
        let notSent = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT,
                retryable: true
            )
        )
        XCTAssertTrue(notSent.isRetryable)
        let refused = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT
            )
        )
        XCTAssertFalse(refused.isRetryable)
        // Unclassified: never retried automatically.
        XCTAssertFalse(PlatformWalletError.shieldedBroadcastFailed("refused").isRetryable)
        XCTAssertFalse(PlatformWalletError.walletOperation("guard").isRetryable)
    }

    /// The user-facing adapter takes a wallet error's retry from Rust's
    /// class, not from the category its text suggests: a maybe-sent payment
    /// whose message says "timeout" is not retryable, a Rust-approved retry
    /// is not hidden by a "storage" category, and an unclassified wallet
    /// error stays non-retryable.
    func testShouldTakeTheUserFacingRetryFromTheWalletErrorsClass() {
        let maybeSent = PlatformWalletError.shieldedSpendUnconfirmed("timeout", payment: .maybeSent)
        XCTAssertFalse(ErrorCategorizer.toUserFacingError(maybeSent).isRetryable)

        let safeRetry = PlatformWalletError.walletOperation(
            "storage busy",
            payment: PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        )
        XCTAssertTrue(ErrorCategorizer.toUserFacingError(safeRetry).isRetryable)

        XCTAssertFalse(ErrorCategorizer.toUserFacingError(PlatformWalletError.walletOperation("timeout")).isRetryable)
    }

    /// An unconfirmed shielded identity create is thrown as its own error,
    /// not as a `PlatformWalletError`. A "timeout" diagnostic on it keeps
    /// Rust's retry (false) and gets no "try again" suggestion: the identity
    /// may exist, and its slot stays held.
    func testShouldTakeTheUserFacingRetryOfAnUnconfirmedIdentityCreateFromRust() {
        let unconfirmed = ShieldedIdentityCreateUnconfirmedError(
            identityId: Data(repeating: 1, count: 32),
            message: "timeout",
            payment: .maybeSent
        )
        let userFacing = ErrorCategorizer.toUserFacingError(unconfirmed)
        XCTAssertFalse(userFacing.isRetryable)
        XCTAssertNil(userFacing.recoverySuggestion)
        XCTAssertNil(unconfirmed.consensusError)

        let unclassified = ShieldedIdentityCreateUnconfirmedError(
            identityId: Data(repeating: 1, count: 32),
            message: "timeout",
            payment: nil
        )
        XCTAssertFalse(ErrorCategorizer.toUserFacingError(unclassified).isRetryable)
    }

    /// The throwing Core broadcast throws the error its native result
    /// builds: a proven rejection keeps Rust's `.notSent`, an unconfirmed
    /// one Rust's `.maybeSent`, instead of a class Swift picks itself.
    func testShouldKeepRustsClassOnTheThrowingCoreBroadcast() {
        func result(
            _ code: PlatformWalletFFIResultCode,
            _ delivery: PlatformWalletFFIPaymentDelivery
        ) -> PlatformWalletResult {
            PlatformWalletResult(PlatformWalletFFIResult(
                code: code,
                message: nil,
                consensus_code: 0,
                consensus_kind: PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_NONE,
                payment_delivery: delivery,
                held_asset_lock: OutPointFFI(),
                retryable: false,
                platform_refusal: false,
                consensus_detail: nil
            ))
        }

        XCTAssertThrowsError(try ManagedCoreWallet.broadcastTxid(
            result: result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_REJECTED,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT
            ),
            txid: "ab"
        )) { error in
            guard case .transactionBroadcastRejected = error as? PlatformWalletError else {
                return XCTFail("expected transactionBroadcastRejected, got \(error)")
            }
            XCTAssertEqual((error as? PlatformWalletError)?.delivery, .notSent)
        }

        XCTAssertThrowsError(try ManagedCoreWallet.broadcastTxid(
            result: result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT
            ),
            txid: "ab"
        )) { error in
            XCTAssertEqual((error as? PlatformWalletError)?.delivery, .maybeSent)
        }

        XCTAssertEqual(
            try ManagedCoreWallet.broadcastTxid(
                result: result(
                    PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS,
                    PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NONE
                ),
                txid: "ab"
            ),
            "ab"
        )
    }

    /// A held asset lock is not a retry, in the wallet error or in the
    /// generic user-facing one: running the payment again would fund a
    /// second one while the first lock stays resumable. Rust classes it
    /// `LockHeld` with `retryable == false`; the error keeps the outpoint,
    /// so the payment goes on only by resuming that lock.
    func testShouldNotOfferAUserFacingRetryForAHeldAssetLock() {
        for code in [
            PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
            PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED,
        ] {
            let held = PlatformWalletError(
                result: Self.result(code, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD, held: Self.heldOutPoint)
            )
            XCTAssertEqual(held.delivery, Self.expectedHeldLock, "\(held)")
            XCTAssertFalse(held.isRetryable, "\(held)")
            XCTAssertFalse(ErrorCategorizer.toUserFacingError(held).isRetryable, "\(held)")
        }
    }

    /// No class is ever derived from a code: a case Swift throws itself
    /// without a result is unclassified whatever its case, unless the guard
    /// passes one; a result-built case reads the result's class, not one
    /// its code would suggest.
    func testShouldNeverDeriveAPaymentDeliveryFromTheCode() {
        let thrownBySwift: [PlatformWalletError] = [
            .shieldedBroadcastFailed("refused"),
            .shieldedNoRecordedAnchor("mid-block"),
            .transactionBroadcastRejected("rejected"),
            .shieldedSpendUnconfirmed("timeout"),
            .transactionBroadcastUnconfirmed("timeout"),
            .masternodeWithdrawalUnconfirmed("timeout"),
            .walletOperation("folded"),
            .unknown("folded"),
        ]
        for error in thrownBySwift {
            XCTAssertNil(error.delivery, "\(error)")
            XCTAssertFalse(error.isRetryable, "\(error)")
        }
        XCTAssertEqual(
            PlatformWalletError.transactionBroadcastUnconfirmed("timeout", payment: .maybeSent).delivery,
            .maybeSent
        )
        // A code that names a definitive refusal still reports what the
        // result said, and an unconfirmed code a `.notSent` result.
        let refused = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BROADCAST_FAILED,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT,
                retryable: true
            )
        )
        guard case .shieldedBroadcastFailed = refused else {
            return XCTFail("expected shieldedBroadcastFailed, got \(refused)")
        }
        XCTAssertEqual(refused.delivery, .notSent)
        XCTAssertTrue(refused.isRetryable)
    }

    /// rs-sdk-ffi's kind decodes to the same four families from its own
    /// generated C constants, and its `None` value is absence rather than a
    /// family.
    func testShouldMapEveryDashSDKConsensusErrorKindFromFFI() {
        let mappings: [(DashSDKConsensusErrorKind, PlatformConsensusError.Kind)] = [
            (ConsensusErrorKindBasic, .basic),
            (ConsensusErrorKindSignature, .signature),
            (ConsensusErrorKindFee, .fee),
            (ConsensusErrorKindState, .state),
        ]
        for (ffi, expected) in mappings {
            XCTAssertEqual(PlatformConsensusError.Kind(ffi: ffi), expected)
        }
        XCTAssertNil(PlatformConsensusError.Kind(ffi: ConsensusErrorKindNone))
    }

    /// An rs-sdk-ffi error that carries Platform's verdict becomes the typed
    /// consensus case, whatever coarse code the message earned it. 10422 is a
    /// violated propertyConstraints rule.
    func testShouldSurfaceAConsensusRejectionFromAnSDKError() {
        let rendered = "Protocol error: document violates propertyConstraints rule 0"
        let message = strdup(rendered)
        defer { free(message) }

        let error = SDKError.fromDashSDKError(
            DashSDKError(
                code: DashSDKErrorCode(rawValue: 5), // ProtocolError
                message: message,
                consensus_code: 10422,
                consensus_kind: ConsensusErrorKindBasic,
                consensus_detail: nil,
                refusal_receipt: nil,
                refusal_state_around_block: nil
            )
        )

        guard case .consensusRejection(let consensus, let text) = error else {
            return XCTFail("expected typed consensusRejection error, got \(error)")
        }
        XCTAssertEqual(consensus, PlatformConsensusError(code: 10422, kind: .basic))
        XCTAssertEqual(text, rendered)
        XCTAssertEqual(error.errorDescription, "Rejected by Platform: \(rendered)")
        // The accessor is what callers branch on, so it must agree.
        XCTAssertEqual(error.consensusError, consensus)
    }

    /// The receipt rs-sdk-ffi writes beside a settled refusal reaches the
    /// verdict as it was written. One that does not decode is dropped, never
    /// the verdict, and an unconfirmed outcome stays unconfirmed whatever
    /// receipt comes with it.
    func testShouldReadTheReceiptOfASettledRefusalBesideItsVerdict() {
        let receipt = VerifiedTransactionReceipt(blockHeight: 42, code: 41107, gasUsed: 4321)
        func decoded(_ text: String?, code: DashSDKErrorCode = DashSDKErrorCode(rawValue: 5),
                     consensusCode: UInt32 = 41107) -> SDKError {
            let json = text.map { strdup($0) } ?? nil
            defer { free(json) }
            return SDKError.fromDashSDKError(DashSDKError(
                code: code,
                message: nil,
                consensus_code: consensusCode,
                consensus_kind: consensusCode == 0 ? ConsensusErrorKindNone : ConsensusErrorKindState,
                consensus_detail: nil,
                refusal_receipt: json,
                refusal_state_around_block: nil
            ))
        }
        let valid = "{\"block_height\":42,\"code\":41107,\"gas_used\":4321}"

        guard case .consensusRejection(let consensus, _) = decoded(valid) else {
            return XCTFail("expected consensusRejection")
        }
        XCTAssertEqual(consensus.receipt, receipt)
        XCTAssertEqual(consensus.code, 41107)
        XCTAssertEqual(decoded(valid).consensusError?.receipt, receipt)
        XCTAssertEqual(decoded(valid).refusalReceipt, receipt)

        for unreadable in [nil, "", "{", "[]", "{\"block_height\":42}"] as [String?] {
            let error = decoded(unreadable)
            XCTAssertEqual(error.consensusError?.code, 41107, "\(String(describing: unreadable))")
            XCTAssertNil(error.consensusError?.receipt, "\(String(describing: unreadable))")
            XCTAssertNil(error.refusalReceipt, "\(String(describing: unreadable))")
        }

        let unconfirmed = decoded(valid, code: StateTransitionResultUnconfirmed, consensusCode: 0)
        guard case .stateTransitionResultUnconfirmed = unconfirmed else {
            return XCTFail("expected stateTransitionResultUnconfirmed, got \(unconfirmed)")
        }
        XCTAssertNil(unconfirmed.consensusError)
        XCTAssertEqual(unconfirmed.refusalReceipt, receipt)
    }

    /// The receipt rs-sdk-ffi writes beside an unconfirmed outcome reaches
    /// the unconfirmed case through both decoders and settles nothing: the
    /// case, its result code and the absent verdict stay as they were. A
    /// receipt that does not decode, or none, leaves the same case without
    /// one.
    func testShouldKeepTheReceiptBesideAnUnconfirmedOutcomeWithoutSettlingIt() {
        let receipt = VerifiedTransactionReceipt(blockHeight: 42, code: 41107, gasUsed: 4321)
        let contextualMessage = "Transfer result unconfirmed: wait timed out"
        func decodedByBoth(_ text: String?) -> [(SDKError, String)] {
            let json = text.map { strdup($0) } ?? nil
            defer { free(json) }
            let ffi = DashSDKError(
                code: StateTransitionResultUnconfirmed,
                message: nil,
                consensus_code: 0,
                consensus_kind: ConsensusErrorKindNone,
                consensus_detail: nil,
                refusal_receipt: json,
                refusal_state_around_block: nil
            )
            return [
                (SDKError.fromDashSDKError(ffi), "Unknown error"),
                (SDKError.stateTransitionFailure(
                    contextualMessage, ffiError: ffi, otherwise: SDKError.timeout), contextualMessage),
            ]
        }
        let valid = "{\"block_height\":42,\"code\":41107,\"gas_used\":4321}"

        for (error, expectedMessage) in decodedByBoth(valid) {
            guard case .stateTransitionResultUnconfirmed(let message, let carried, _) = error else {
                return XCTFail("expected stateTransitionResultUnconfirmed, got \(error)")
            }
            XCTAssertEqual(message, expectedMessage)
            XCTAssertEqual(carried, receipt)
            XCTAssertEqual(error.refusalReceipt, receipt)
            XCTAssertEqual(error.resultCode, 11)
            XCTAssertNil(error.consensusError)
        }

        for unreadable in [nil, "", "{", "[]", "{\"block_height\":42}"] as [String?] {
            let label = String(describing: unreadable)
            for (error, expectedMessage) in decodedByBoth(unreadable) {
                guard case .stateTransitionResultUnconfirmed(let message, let carried, _) = error else {
                    return XCTFail("expected stateTransitionResultUnconfirmed for \(label), got \(error)")
                }
                XCTAssertEqual(message, expectedMessage, label)
                XCTAssertNil(carried, label)
                XCTAssertNil(error.refusalReceipt, label)
                XCTAssertEqual(error.resultCode, 11, label)
                XCTAssertNil(error.consensusError, label)
            }
        }
    }

    /// `refusalReceipt` is the settled refusal's receipt as its verdict holds
    /// it, from either decoder, the receipt beside an unconfirmed outcome,
    /// and `nil` for a case that carries none.
    func testShouldReadTheRefusalReceiptOfOnlyTheCasesThatCarryOne() {
        let receipt = VerifiedTransactionReceipt(blockHeight: 42, code: 41107, gasUsed: 4321)
        let json = strdup("{\"block_height\":42,\"code\":41107,\"gas_used\":4321}")
        defer { free(json) }
        let settled = DashSDKError(
            code: DashSDKErrorCode(rawValue: 99), // InternalError
            message: nil,
            consensus_code: 41107,
            consensus_kind: ConsensusErrorKindState,
            consensus_detail: nil,
            refusal_receipt: json,
            refusal_state_around_block: nil
        )
        for error in [
            SDKError.fromDashSDKError(settled),
            SDKError.stateTransitionFailure("Token mint failed: user banned", ffiError: settled),
        ] {
            XCTAssertNotNil(error.consensusError)
            XCTAssertEqual(error.refusalReceipt, error.consensusError?.receipt)
            XCTAssertEqual(error.refusalReceipt, receipt)
        }

        XCTAssertEqual(
            SDKError.consensusRejection(
                PlatformConsensusError(code: 41107, kind: .state, receipt: receipt), "refused"
            ).refusalReceipt,
            receipt)
        XCTAssertNil(
            SDKError.consensusRejection(PlatformConsensusError(code: 41107, kind: .state), "refused")
                .refusalReceipt)
        XCTAssertEqual(SDKError.stateTransitionResultUnconfirmed("maybe", receipt: receipt).refusalReceipt, receipt)
        XCTAssertNil(SDKError.stateTransitionResultUnconfirmed("maybe").refusalReceipt)

        let withoutReceipt: [SDKError] = [
            .invalidParameter("x"), .invalidState("x"), .networkError("x"), .serializationError("x"),
            .protocolError("x"), .cryptoError("x"), .notFound("x"), .timeout("x"), .notImplemented("x"),
            .internalError("x"), .identityCreateKeysRefused("x"), .unknown("x"),
        ]
        for error in withoutReceipt {
            XCTAssertNil(error.refusalReceipt, "\(error)")
        }
    }

    /// The state around a settled refusal's block, which rs-sdk-ffi writes
    /// beside its receipt, reaches the verdict as it was written, each side
    /// decoded as the state before a block is. One that does not decode is
    /// dropped, never the verdict or its receipt.
    func testShouldReadTheStateAroundASettledRefusalsBlockBesideItsReceipt() {
        let identity = Data(repeating: 4, count: 32)
        func side(_ height: UInt64, _ balance: UInt64) -> String {
            #"{"type": "verified_identity", "tag": 4, "identity": {"identity_id": ""#
                + identity.toBase58()
                + #"", "balance": \#(balance), "revision": 2}, "owner_balance": null, "metadata": "#
                + #"{"height": \#(height), "core_chain_locked_height": 7, "epoch": 3, "time_ms": 1, "#
                + #""protocol_version": 16, "chain_id": "c"}}"#
        }
        func verified(_ height: UInt64, _ balance: UInt64) -> StateBeforeBlockVerification {
            .verifiedIdentity(
                IdentityStateBeforeBlock(identityId: identity, balance: balance, revision: 2),
                ownerBalance: nil,
                metadata: BatchResponseMetadata(
                    height: height, coreChainLockedHeight: 7, epoch: 3, timeMs: 1,
                    protocolVersion: 16, chainId: "c"))
        }
        func decoded(_ text: String?, unconfirmed: Bool = false) -> SDKError {
            let receipt = strdup(#"{"block_height":42,"code":41107,"gas_used":4321}"#)
            let json = text.map { strdup($0) } ?? nil
            defer {
                free(receipt)
                free(json)
            }
            return SDKError.fromDashSDKError(DashSDKError(
                code: unconfirmed ? StateTransitionResultUnconfirmed : DashSDKErrorCode(rawValue: 5),
                message: nil,
                consensus_code: unconfirmed ? 0 : 41107,
                consensus_kind: unconfirmed ? ConsensusErrorKindNone : ConsensusErrorKindState,
                consensus_detail: nil,
                refusal_receipt: receipt,
                refusal_state_around_block: json
            ))
        }
        let valid = #"{"before": "# + side(41, 10_000) + #", "after": "# + side(42, 5_679) + "}"

        let pair = RefusalStateAroundBlock(before: verified(41, 10_000), after: verified(42, 5_679))
        let consensus = decoded(valid).consensusError
        XCTAssertEqual(consensus?.stateAroundBlock, pair)
        XCTAssertEqual(decoded(valid).refusalStateAroundBlock, pair)
        XCTAssertEqual(consensus?.receipt?.blockHeight, 42)
        XCTAssertEqual(consensus?.code, 41107)

        // Beside an unconfirmed outcome the pair comes with its receipt, and the outcome stays
        // unconfirmed
        let unconfirmed = decoded(valid, unconfirmed: true)
        guard case .stateTransitionResultUnconfirmed(_, let receipt, let carried) = unconfirmed else {
            return XCTFail("expected stateTransitionResultUnconfirmed, got \(unconfirmed)")
        }
        XCTAssertEqual(carried, pair)
        XCTAssertEqual(unconfirmed.refusalStateAroundBlock, pair)
        XCTAssertEqual(receipt?.blockHeight, 42)
        XCTAssertNil(unconfirmed.consensusError)
        XCTAssertNil(SDKError.stateTransitionResultUnconfirmed("maybe").refusalStateAroundBlock)
        XCTAssertNil(SDKError.timeout("x").refusalStateAroundBlock)

        let oneSide = #"{"before": "# + side(41, 1) + "}"
        for unreadable in [nil, "", "{", "[]", oneSide] as [String?] {
            let consensus = decoded(unreadable).consensusError
            XCTAssertEqual(consensus?.code, 41107, "\(String(describing: unreadable))")
            XCTAssertEqual(consensus?.receipt?.blockHeight, 42, "\(String(describing: unreadable))")
            XCTAssertNil(consensus?.stateAroundBlock, "\(String(describing: unreadable))")
        }
    }

    /// Without a verdict the coarse code still picks the case.
    func testShouldKeepTheCoarseCaseOfAnSDKErrorWithoutAVerdict() {
        let rendered = "Protocol error: unexpected response"
        let message = strdup(rendered)
        defer { free(message) }

        let error = SDKError.fromDashSDKError(
            DashSDKError(
                code: DashSDKErrorCode(rawValue: 5), // ProtocolError
                message: message,
                consensus_code: 0,
                consensus_kind: ConsensusErrorKindNone,
                consensus_detail: nil,
                refusal_receipt: nil,
                refusal_state_around_block: nil
            )
        )

        guard case .protocolError(let text) = error else {
            return XCTFail("an error with no verdict must keep its coarse case, got \(error)")
        }
        XCTAssertEqual(text, rendered)
        XCTAssertNil(error.consensusError)
    }

    /// A failed state transition call throws Platform's verdict when the FFI
    /// error carries one, and the case the call site always threw when it
    /// does not, with the call site's message either way.
    func testShouldThrowTheVerdictOfAFailedStateTransitionOnlyWhenThereIsOne() {
        let refusedByPlatform = DashSDKError(
            code: DashSDKErrorCode(rawValue: 99), // InternalError
            message: nil,
            consensus_code: 41107,
            consensus_kind: ConsensusErrorKindState,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        )
        let refused = SDKError.stateTransitionFailure(
            "Token mint failed: user banned", ffiError: refusedByPlatform)
        guard case .consensusRejection(let consensus, let text) = refused else {
            return XCTFail("expected typed consensusRejection error, got \(refused)")
        }
        XCTAssertEqual(consensus, PlatformConsensusError(code: 41107, kind: .state))
        XCTAssertEqual(text, "Token mint failed: user banned")

        let noVerdict = DashSDKError(
            code: DashSDKErrorCode(rawValue: 99), // InternalError
            message: nil,
            consensus_code: 0,
            consensus_kind: ConsensusErrorKindNone,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        )
        let failed = SDKError.stateTransitionFailure(
            "Token mint failed: timed out", ffiError: noVerdict)
        guard case .internalError(let failedText) = failed else {
            return XCTFail("a failure with no verdict must stay internalError, got \(failed)")
        }
        XCTAssertEqual(failedText, "Token mint failed: timed out")
        XCTAssertNil(failed.consensusError)

        // A call site that threw protocolError keeps it, and a missing FFI
        // error is no verdict either.
        guard case .protocolError = SDKError.stateTransitionFailure(
            "Broadcast failed", ffiError: noVerdict, otherwise: SDKError.protocolError
        ) else {
            return XCTFail("the call site's own case must survive without a verdict")
        }
        guard case .internalError = SDKError.stateTransitionFailure(
            "Unknown error", ffiError: nil
        ) else {
            return XCTFail("a missing FFI error must not become a rejection")
        }
    }

    func testPlatformWalletNotFoundFFIResultMapping() {
        // Code 98 (the blanket Option→result miss) stays typed inside the
        // wallet-error family — the mapping Kotlin now converges on
        // (DashSdkError.PlatformWallet.NotFound), dashpay/platform#4060.
        XCTAssertEqual(
            PlatformWalletResultCode(ffi: PLATFORM_WALLET_FFI_RESULT_CODE_NOT_FOUND),
            .notFound
        )
    }

    func testSigningKeyUnavailableFFIResultMapping() {
        // The structured signer discriminator (dashpay/platform#4060
        // finding 7): PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        // (31) surfaces as the typed .errorSigningKeyUnavailable /
        // PlatformWalletError.signingKeyUnavailable — no message sniffing.
        XCTAssertEqual(
            PlatformWalletResultCode(
                ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SIGNING_KEY_UNAVAILABLE
            ),
            .errorSigningKeyUnavailable
        )
    }

    func testShouldPreserveShieldedRecoveryErrorsFromFFI() {
        let corrupted = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_RECOVERY_CORRUPTED
        )
        let keysRequired = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_RECOVERY_KEYS_REQUIRED
        )
        XCTAssertEqual(corrupted.rawValue, 56)
        XCTAssertEqual(keysRequired.rawValue, 57)
        let detail = "Cannot read durable identity recovery record"
        guard case .shieldedRecoveryCorrupted(let corruptedMessage, _) = PlatformWalletError(
            code: corrupted, message: detail
        ) else { return XCTFail("lost typed corruption error") }
        guard case .shieldedRecoveryKeysRequired(let keyMessage, _) = PlatformWalletError(
            code: keysRequired, message: detail
        ) else { return XCTFail("lost typed keys-required error") }
        XCTAssertEqual(corruptedMessage, detail)
        XCTAssertEqual(keyMessage, detail)
    }

    /// The invitation claim's outcomes keep pinned raw values and typed
    /// cases, so the app branches on codes rather than on error text.
    func testShouldPreserveInvitationClaimOutcomesFromFFI() {
        let codes: [(PlatformWalletFFIResultCode, PlatformWalletResultCode, Int32)] = [
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_KEYS_ALREADY_REGISTERED,
             .errorInvitationKeysAlreadyRegistered, 63),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_CLAIMED_BY_THIS_WALLET,
             .errorInvitationClaimedByThisWallet, 64),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_NOT_READY,
             .errorInvitationNotReady, 65),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_NOT_CHAIN_LOCKED,
             .errorAssetLockNotChainLocked, 66),
        ]
        for (ffi, code, raw) in codes {
            XCTAssertEqual(PlatformWalletResultCode(ffi: ffi), code)
            XCTAssertEqual(code.rawValue, raw)
        }

        let id = "8eTDkBhpQjHeqgbVeriwLeZr1tCa6yBGw76SckvD1cwc"
        // Found by the claim's own lookup: nothing was broadcast, so there is
        // no refusal to carry.
        let found = PlatformWalletError(
            code: .errorInvitationKeysAlreadyRegistered, message: "{\"identityId\":\"\(id)\"}"
        )
        guard case .invitationKeysAlreadyRegistered(let owner, nil, _) = found
        else { return XCTFail("lost typed keys-already-registered error") }
        XCTAssertEqual(owner, id)
        XCTAssertNil(found.consensusError)
        // Refused by Platform after the broadcast: the typed case keeps the
        // refusal, before and after protocol v11.
        for refusal in [
            PlatformConsensusError(code: 40207, kind: .state),
            PlatformConsensusError(code: 10501, kind: .basic),
        ] {
            let refused = PlatformWalletError(
                code: .errorInvitationKeysAlreadyRegistered,
                message: "{\"identityId\":null}",
                consensus: refusal
            )
            guard case .invitationKeysAlreadyRegistered(nil, refusal, _) = refused
            else { return XCTFail("lost the refusal behind keys-already-registered") }
            XCTAssertEqual(refused.consensusError, refusal)
        }
        guard case .invitationClaimedByThisWallet(let claimed, _) = PlatformWalletError(
            code: .errorInvitationClaimedByThisWallet, message: "{\"identityId\":\"\(id)\"}"
        ) else { return XCTFail("lost typed claimed-by-this-wallet error") }
        XCTAssertEqual(claimed, id)
        guard case .invitationNotReady = PlatformWalletError(
            code: .errorInvitationNotReady, message: "quorum not verified"
        ) else { return XCTFail("lost typed not-ready error") }
        guard case .assetLockNotChainLocked = PlatformWalletError(
            code: .errorAssetLockNotChainLocked, message: "retry later"
        ) else { return XCTFail("lost typed not-chain-locked error") }

        // Each case keeps the class Rust gave its result.
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        let maybeSent = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)
        let classed: [(PlatformWalletResultCode, String, PlatformPaymentClass)] = [
            (.errorInvitationKeysAlreadyRegistered, "{\"identityId\":null}", maybeSent),
            (.errorInvitationClaimedByThisWallet, "{\"identityId\":\"\(id)\"}", maybeSent),
            (.errorInvitationNotReady, "quorum not verified", notSent),
            // Code 66 before anything was sent, then after Platform refused
            // the claim: one code, the class tells them apart.
            (.errorAssetLockNotChainLocked, "retry later", notSent),
            (.errorAssetLockNotChainLocked, "refused", maybeSent),
        ]
        for (code, message, payment) in classed {
            let error = PlatformWalletError(code: code, message: message, payment: payment)
            XCTAssertEqual(error.payment, payment, "\(code)")
            XCTAssertEqual(error.isRetryable, payment.isRetryable, "\(code)")
        }
    }

    /// Platform's refusal of a voucher too small for the new identity keeps
    /// its own code (109), both amounts, Rust's class and the refusal itself.
    func testShouldReportAnInvitationTooSmallToClaimWithBothAmounts() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_VOUCHER_TOO_SMALL
        )
        XCTAssertEqual(code, .errorInvitationVoucherTooSmall)
        XCTAssertEqual(code.rawValue, 109)
        let refusal = PlatformConsensusError(code: 40210, kind: .state)
        let maybeSent = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"amountDuffs":300000,"requiredDuffs":465677}"#,
            consensus: refusal,
            payment: maybeSent
        )
        guard case .invitationVoucherTooSmall(300_000, 465_677, refusal, _) = error else {
            return XCTFail("lost typed voucher-too-small error, got \(error)")
        }
        XCTAssertEqual(error.consensusError, refusal)
        XCTAssertEqual(error.payment, maybeSent)
        XCTAssertFalse(error.isRetryable)
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// 64 always names its identity; a payload without one degrades to
    /// `.unknown` instead of inventing an id.
    func testShouldDegradeAnUndecodableInvitationDetailToUnknown() {
        guard case .unknown = PlatformWalletError(
            code: .errorInvitationClaimedByThisWallet, message: "{\"identityId\":null}"
        ) else { return XCTFail("a claim with no identity must not be typed") }
        guard case .unknown = PlatformWalletError(
            code: .errorInvitationKeysAlreadyRegistered, message: "not json"
        ) else { return XCTFail("a prose payload must not be typed") }
    }

    /// The FFI tri-state maps to `false` / `true` / `nil`.
    func testShouldDecodeWhoseInvitationClaimItWas() {
        func status(claimed: Bool, by: UInt8) -> ManagedPlatformWallet.InvitationClaimStatus {
            var ffi = InvitationClaimStatusFFI()
            ffi.already_claimed = claimed
            ffi.claimed_by_this_wallet = by
            return ManagedPlatformWallet.InvitationClaimStatus(ffi)
        }
        XCTAssertEqual(status(claimed: true, by: UInt8(INVITATION_CLAIMED_BY_THIS_WALLET_NO)).claimedByThisWallet, false)
        XCTAssertEqual(status(claimed: true, by: UInt8(INVITATION_CLAIMED_BY_THIS_WALLET_YES)).claimedByThisWallet, true)
        XCTAssertNil(status(claimed: true, by: UInt8(INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN)).claimedByThisWallet)
        XCTAssertEqual(status(claimed: false, by: UInt8(INVITATION_CLAIMED_BY_THIS_WALLET_NO)).claimedByThisWallet, false)
    }

    func testShouldPreserveSpvProcessRestartRequiredFromFFI() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SPV_PROCESS_RESTART_REQUIRED
        )
        XCTAssertEqual(code, .errorSpvProcessRestartRequired)
        XCTAssertEqual(code.rawValue, 59)
        let detail = "teardown task 12 panicked with message \"boom\""
        let error = PlatformWalletError(code: code, message: detail)
        guard case .spvProcessRestartRequired(let message, _) = error else {
            return XCTFail("lost typed restart-required error")
        }
        XCTAssertEqual(message, detail)
        // The panic detail is log material; the alert text is fixed.
        XCTAssertEqual(error.failureReason, detail)
        XCTAssertEqual(
            error.errorDescription,
            "Sync could not be stopped cleanly. Restart the app to use it again."
        )
    }

    func testShouldRouteAPrivatelyReceivedRequestByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_REQUEST_NEEDS_PRIVATE_REPLY
        )
        XCTAssertEqual(code, .errorPrivateContactRequestNeedsPrivateReply)
        XCTAssertEqual(code.rawValue, 68)
        let detail = "the contact requests with 9fRYTJZW came or went privately; "
            + "reply to or rotate with it privately"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .privateContactRequestNeedsPrivateReply(let message, _) = error else {
            return XCTFail("lost typed private-reply error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.errorDescription, detail)
    }

    func testShouldTellAPrivateReplyOnABuildWithoutShieldedSupportByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BUILD_REQUIRED
        )
        XCTAssertEqual(code, .errorShieldedBuildRequired)
        XCTAssertEqual(code.rawValue, 69)
        let detail = "this contact request needs a private reply, which is paid "
            + "from the shielded pool; this build has no shielded support"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .shieldedBuildRequired(let message, _) = error else {
            return XCTFail("lost typed shielded-build error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.errorDescription, detail)
    }

    func testShouldTellARequestTheNetworkDoesNotServeYetByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PROTOCOL_VERSION_NOT_ACTIVE
        )
        XCTAssertEqual(code, .errorProtocolVersionNotActive)
        XCTAssertEqual(code.rawValue, 70)
        let detail = "get_private_document_entries needs protocol version 15; "
            + "the network is proven at protocol version 14"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .protocolVersionNotActive(let message, _) = error else {
            return XCTFail("lost typed protocol-version error")
        }
        XCTAssertEqual(message, detail)
    }

    func testShouldReportAPendingPrivateRequestByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_REQUEST_PENDING
        )
        XCTAssertEqual(code, .errorPrivateContactRequestPending)
        XCTAssertEqual(code.rawValue, 71)
        let detail = "a private contact request to 9fRYTJZW is in flight or not yet read "
            + "back from the store; sync private contact requests to settle it"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .privateContactRequestPending(let message, _) = error else {
            return XCTFail("lost typed pending error")
        }
        XCTAssertEqual(message, detail)
    }

    /// The refusal of a second call while another request to the contact is
    /// being paid, as the C result delivers it: nothing was sent, and running it
    /// again meets the same refusal.
    func testShouldReadARefusedSecondContactRequestAsNotSent() {
        let refused = PlatformWalletError(
            result: Self.result(
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_REQUEST_PENDING,
                PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT))
        guard case .privateContactRequestPending = refused else {
            return XCTFail("lost typed pending error: \(refused)")
        }
        XCTAssertEqual(refused.resultCode, .errorPrivateContactRequestPending)
        XCTAssertEqual(refused.delivery, .notSent)
        XCTAssertFalse(refused.isRetryable)
        XCTAssertFalse(refused.isPlatformRefusal)
    }

    /// Unrestored private payments are the wallet's hold, not one contact's
    /// pending request: their own code and typed case, apart from 71.
    func testShouldReportUnrestoredPrivatePaymentsByTheirOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_PAYMENTS_NOT_RESTORED
        )
        XCTAssertEqual(code, .errorPrivateContactPaymentsNotRestored)
        XCTAssertEqual(code.rawValue, 72)
        let detail = "the wallet's private payments are not restored from the shielded store yet"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .privateContactPaymentsNotRestored(let message, _) = error else {
            return XCTFail("lost typed not-restored error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A store that cannot keep a private payment's recovery state has its
    /// own code and typed case.
    func testShouldReportUnsupportedPrivateContactRecoveryByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_RECOVERY_UNSUPPORTED
        )
        XCTAssertEqual(code, .errorPrivateContactRecoveryUnsupported)
        XCTAssertEqual(code.rawValue, 73)
        let detail = "the persister does not keep the private contact request scan state atomically"
        guard case .privateContactRecoveryUnsupported(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed recovery-unsupported error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A private store read that did not finish before a contact request was
    /// decided has its own code and typed case, apart from a pending request
    /// (71): nothing was reserved, and calling again continues the read.
    func testShouldReportAnUnfinishedPrivateStoreReadByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_STORE_NOT_READ
        )
        XCTAssertEqual(code, .errorPrivateContactStoreNotRead)
        XCTAssertEqual(code.rawValue, 74)
        let detail = "the private contact request store was not read to its end for 9fRYTJZW"
        guard case .privateContactStoreNotRead(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed store-not-read error")
        }
        XCTAssertEqual(message, detail)
    }

    /// An SDK pinned below the protocol version a request needs has its own
    /// code and typed case, apart from a network below it (70), which lifts by
    /// itself.
    func testShouldReportAnSdkPinnedBelowTheProtocolVersionByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SDK_PINNED_BELOW_PROTOCOL_VERSION
        )
        XCTAssertEqual(code, .errorSdkPinnedBelowProtocolVersion)
        XCTAssertEqual(code.rawValue, 75)
        let detail = "get_private_document_entries needs protocol version 15; "
            + "the SDK is pinned at protocol version 14"
        guard case .sdkPinnedBelowProtocolVersion(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed pinned-SDK error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A new identity's keys that Platform's rules refuse have their own code
    /// and typed case, apart from the catch-all (99) they came under before.
    func testShouldReportRefusedNewIdentityKeysByTheirOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NEW_IDENTITY_KEYS_REFUSED
        )
        XCTAssertEqual(code, .errorNewIdentityKeysRefused)
        XCTAssertEqual(code.rawValue, 117)
        let detail = "Platform at protocol version 16 would refuse these identity keys"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .newIdentityKeysRefused(let message, _) = error else {
            return XCTFail("lost typed refused-keys error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.resultCode, .errorNewIdentityKeysRefused)
    }

    /// A create of a document type its contract closes to new documents has
    /// its own code and typed case, so a host can tell "contact requests of
    /// this kind are closed on this network" from any other failed send.
    func testShouldReportADocumentTypeClosedToNewDocumentsByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_DOCUMENT_TYPE_CLOSED_TO_NEW_DOCUMENTS
        )
        XCTAssertEqual(code, .errorDocumentTypeClosedToNewDocuments)
        XCTAssertEqual(code.rawValue, 118)
        let detail = "document type contactRequest takes no new documents"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .documentTypeClosedToNewDocuments(let message, _) = error else {
            return XCTFail("lost typed closed-document-type error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.resultCode, .errorDocumentTypeClosedToNewDocuments)
    }

    /// Added keys or key limits that Platform's rules refuse have their own
    /// code and typed case, apart from the general identity-data error they
    /// came under before.
    func testShouldReportARefusedIdentityKeysUpdateByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_KEYS_UPDATE_REFUSED
        )
        XCTAssertEqual(code, .errorIdentityKeysUpdateRefused)
        XCTAssertEqual(code.rawValue, 119)
        let detail = "key 4 is a temporary key, whose total budget may be at most 10 DASH"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .identityKeysUpdateRefused(let message, _) = error else {
            return XCTFail("lost typed refused-keys-update error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.resultCode, .errorIdentityKeysUpdateRefused)
    }

    /// A contactInfo save refused over saved details the wallet cannot read in
    /// full keeps its own code and typed case, so the app can tell the user.
    func testShouldReportAContactInfoNotFullyReadableByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_CONTACT_INFO_NOT_FULLY_READABLE
        )
        XCTAssertEqual(code, .errorContactInfoNotFullyReadable)
        XCTAssertEqual(code.rawValue, 129)
        let detail = "the details saved on Platform for contact B1 were not changed"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .contactInfoNotFullyReadable(let message, _) = error else {
            return XCTFail("lost typed contactInfo not fully readable error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.resultCode, .errorContactInfoNotFullyReadable)
    }

    /// A payment refused while an unsettled one holds other shielded notes
    /// keeps its own code and typed case, so the app can say where they are.
    func testShouldReportAHeldShieldedBalanceByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BALANCE_HELD
        )
        XCTAssertEqual(code, .errorShieldedBalanceHeld)
        XCTAssertEqual(code.rawValue, 130)
        let detail = "Insufficient shielded balance: available 1, required 2; 3 more is held"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .shieldedBalanceHeld(let message, _) = error else {
            return XCTFail("lost typed held shielded balance error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.resultCode, .errorShieldedBalanceHeld)
    }

    /// A private request refused because the public one it waited on was
    /// delivered keeps its own code and typed case, so the app can say the
    /// two identities are linked on chain already.
    func testShouldReportADeliveredPublicContactRequestByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PUBLIC_CONTACT_REQUEST_ALREADY_DELIVERED
        )
        XCTAssertEqual(code, .errorPublicContactRequestAlreadyDelivered)
        XCTAssertEqual(code.rawValue, 131)
        let detail = "a public contact request to 9fRYTJZW was delivered"
        let error = PlatformWalletError(code: code, message: detail)
        guard case .publicContactRequestAlreadyDelivered(let message, _) = error else {
            return XCTFail("lost typed delivered public request error")
        }
        XCTAssertEqual(message, detail)
        XCTAssertEqual(error.errorDescription, detail)
        XCTAssertEqual(error.resultCode, .errorPublicContactRequestAlreadyDelivered)
    }

    /// Each key exchange refusal a host acts on differently has its own code
    /// and typed case (120 to 128), with Rust's message, and maps back to its
    /// code.
    func testShouldReportTheKeyExchangeRefusalsByTheirOwnCodes() {
        let cases: [(PlatformWalletFFIResultCode, PlatformWalletResultCode, Int32)] = [
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_NO_SHIELDED_FUNDS, .errorKeyExchangeNoShieldedFunds, 120),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_SHIELDED_BALANCE_NOT_KNOWN, .errorKeyExchangeShieldedBalanceNotKnown, 121),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_SIGNING_KEY_MISSING, .errorKeyExchangeSigningKeyMissing, 122),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_RECIPIENT_UNAVAILABLE, .errorKeyExchangeRecipientUnavailable, 123),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_PENDING, .errorKeyExchangePending, 124),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_ALREADY_ESTABLISHED, .errorKeyExchangeAlreadyEstablished, 125),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_READ_NOT_SETTLED, .errorKeyExchangeReadNotSettled, 126),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_SIGNING_TURNED_OFF, .errorKeyExchangeSigningTurnedOff, 127),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_REQUESTS_USED_UP, .errorKeyExchangeRequestsUsedUp, 128),
        ]
        for (ffi, expected, raw) in cases {
            let code = PlatformWalletResultCode(ffi: ffi)
            XCTAssertEqual(code, expected)
            XCTAssertEqual(code.rawValue, raw)
            let detail = "key exchange refusal \(raw)"
            let error = PlatformWalletError(code: code, message: detail)
            XCTAssertEqual(error.resultCode, expected)
            switch (error, expected) {
            case (.keyExchangeNoShieldedFunds(let message, _), .errorKeyExchangeNoShieldedFunds): XCTAssertEqual(message, detail)
            case (.keyExchangeShieldedBalanceNotKnown(let message, _), .errorKeyExchangeShieldedBalanceNotKnown): XCTAssertEqual(message, detail)
            case (.keyExchangeSigningKeyMissing(let message, _), .errorKeyExchangeSigningKeyMissing): XCTAssertEqual(message, detail)
            case (.keyExchangeRecipientUnavailable(let message, _), .errorKeyExchangeRecipientUnavailable): XCTAssertEqual(message, detail)
            case (.keyExchangePending(let message, _), .errorKeyExchangePending): XCTAssertEqual(message, detail)
            case (.keyExchangeAlreadyEstablished(let message, _), .errorKeyExchangeAlreadyEstablished): XCTAssertEqual(message, detail)
            case (.keyExchangeReadNotSettled(let message, _), .errorKeyExchangeReadNotSettled): XCTAssertEqual(message, detail)
            case (.keyExchangeSigningTurnedOff(let message, _), .errorKeyExchangeSigningTurnedOff): XCTAssertEqual(message, detail)
            case (.keyExchangeRequestsUsedUp(let message, _), .errorKeyExchangeRequestsUsedUp): XCTAssertEqual(message, detail)
            default: XCTFail("lost the typed key exchange error of code \(raw)")
            }
        }
    }

    /// A public contact request whose outcome is unconfirmed holds the pair by
    /// its own code and typed case, apart from a private request pending (71).
    func testShouldReportAnUnconfirmedPublicRequestByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PUBLIC_CONTACT_REQUEST_UNCONFIRMED
        )
        XCTAssertEqual(code, .errorPublicContactRequestUnconfirmed)
        XCTAssertEqual(code.rawValue, 76)
        let detail = "a public contact request to 9fRYTJZW was broadcast and its outcome is not proved"
        guard case .publicContactRequestUnconfirmed(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed public-unconfirmed error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A spend run against a plan whose notes moved since keeps its own code
    /// and typed case, apart from an unconfirmed spend (18): nothing was sent.
    func testShouldReportAChangedShieldedPlanByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_PLAN_CHANGED
        )
        XCTAssertEqual(code, .errorShieldedPlanChanged)
        XCTAssertEqual(code.rawValue, 77)
        let detail = "the shielded spend no longer selects the planned notes"
        guard case .shieldedPlanChanged(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed plan-changed error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A spend the notes cover only with more notes than one transition spends
    /// keeps its own code and typed case, apart from a balance shortfall (41).
    func testShouldReportAShieldedSpendOfTooManyNotesByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_SPEND_TOO_MANY_NOTES
        )
        XCTAssertEqual(code, .errorShieldedSpendTooManyNotes)
        XCTAssertEqual(code.rawValue, 78)
        let detail = "Shielded spend needs 17 notes, more than the 16 one transition can spend"
        guard case .shieldedSpendTooManyNotes(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed too-many-notes error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A withdrawal amount outside the protocol bounds keeps its own code and
    /// typed case, apart from a balance shortfall (41).
    func testShouldReportAWithdrawalAmountOutOfRangeByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_WITHDRAWAL_AMOUNT_OUT_OF_RANGE
        )
        XCTAssertEqual(code, .errorShieldedWithdrawalAmountOutOfRange)
        XCTAssertEqual(code.rawValue, 79)
        let detail = "Shielded withdrawal amount 1 is outside the allowed range 1000000 to 50000000000000"
        guard case .shieldedWithdrawalAmountOutOfRange(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed withdrawal-out-of-range error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A Platform-address withdrawal amount outside what the account can
    /// withdraw keeps its own code and typed case, apart from the shielded
    /// pool's range error (79).
    func testShouldReportAPlatformAddressWithdrawalAmountOutOfRangeByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WITHDRAWAL_AMOUNT_OUT_OF_RANGE
        )
        XCTAssertEqual(code, .errorWithdrawalAmountOutOfRange)
        XCTAssertEqual(code.rawValue, 92)
        let detail = "Cannot withdraw 1 credits: the amount must be between 380000 and 700000000000 credits"
        guard case .withdrawalAmountOutOfRange(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed withdrawal-amount-out-of-range error")
        }
        XCTAssertEqual(message, detail)
    }

    /// An asset lock whose fee is above the approved ceiling keeps its own
    /// code, and the typed case carries the fee the build would pay and the
    /// ceiling from the JSON detail.
    func testShouldReportAnAssetLockFeeAboveTheCeilingWithBothFees() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_FEE_ABOVE_CEILING
        )
        XCTAssertEqual(code, .errorAssetLockFeeAboveCeiling)
        XCTAssertEqual(code.rawValue, 94)
        guard case .assetLockFeeAboveCeiling(let feeDuffs, let maxFeeDuffs, _) =
            PlatformWalletError(code: code, message: #"{"feeDuffs":37400,"maxFeeDuffs":22600}"#) else {
            return XCTFail("lost typed asset-lock fee-above-ceiling error")
        }
        XCTAssertEqual(feeDuffs, 37_400)
        XCTAssertEqual(maxFeeDuffs, 22_600)
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// Code 107: the manager does not store post-quantum Platform addresses.
    /// It reads as its own case, with Rust's class and message.
    func testShouldReportMissingP2pqkhAddressStorageByItsOwnCase() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_P2PQKH_ADDRESS_STORAGE_UNSUPPORTED
        )
        XCTAssertEqual(code, .errorP2pqkhAddressStorageUnsupported)
        XCTAssertEqual(code.rawValue, 107)
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(code: code, message: "not stored", payment: notSent)
        guard case .p2pqkhAddressStorageUnsupported(let detail, _) = error else {
            return XCTFail("lost typed missing-storage error, got \(error)")
        }
        XCTAssertEqual(detail, "not stored")
        XCTAssertEqual(error.errorDescription, "not stored")
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
    }

    /// Codes 110 to 113: the wallet's pending-batch store is missing, holds no
    /// such batch, could not be read, or the resolution failed. Each reads as
    /// its own case, with Rust's class and message.
    func testShouldReportPendingBatchRecoveryFailuresByTheirOwnCases() {
        let cases: [(PlatformWalletFFIResultCode, PlatformWalletResultCode, Int32)] = [
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_STORE_UNAVAILABLE, .errorPendingBatchStoreUnavailable, 110),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_NOT_FOUND, .errorPendingBatchNotFound, 111),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_LOOKUP, .errorPendingBatchLookup, 112),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_RESOLUTION, .errorPendingBatchResolution, 113),
        ]
        let maybeSent = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)
        for (ffi, expected, raw) in cases {
            let code = PlatformWalletResultCode(ffi: ffi)
            XCTAssertEqual(code, expected)
            XCTAssertEqual(code.rawValue, raw)
            let error = PlatformWalletError(code: code, message: "detail \(raw)", payment: maybeSent)
            switch (raw, error) {
            case (110, .pendingBatchStoreUnavailable(let detail, _)),
                 (111, .pendingBatchNotFound(let detail, _)),
                 (112, .pendingBatchLookup(let detail, _)),
                 (113, .pendingBatchResolution(let detail, _)):
                XCTAssertEqual(detail, "detail \(raw)")
            default:
                XCTFail("code \(raw) lost its typed case, got \(error)")
            }
            XCTAssertEqual(error.errorDescription, "detail \(raw)")
            XCTAssertEqual(error.payment, maybeSent)
            XCTAssertFalse(error.isRetryable)
        }
    }

    /// An asset-lock identity registration below its keys' minimum keeps its
    /// own code (100), and the typed case carries the amount asked for and the
    /// minimum from the JSON detail, with Rust's class, and shows the minimum.
    func testShouldReportAnIdentityFundingBelowTheMinimumWithBothAmounts() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_FUNDING_BELOW_MINIMUM
        )
        XCTAssertEqual(code, .errorIdentityFundingBelowMinimum)
        XCTAssertEqual(code.rawValue, 100)
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"fundingDuffs":250000,"minimumDuffs":434954}"#,
            payment: notSent
        )
        guard case .identityFundingBelowMinimum(let fundingDuffs, let minimumDuffs, _) = error else {
            return XCTFail("lost typed identity funding-below-minimum error, got \(error)")
        }
        XCTAssertEqual(fundingDuffs, 250_000)
        XCTAssertEqual(minimumDuffs, 434_954)
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(
            error.errorDescription,
            "The new identity's keys need an asset lock of at least 434954 duffs; "
                + "250000 duffs were asked for."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// A new identity's keys that carry the classical DashPay pair on a
    /// network with key exchanges keep their own code (105), and the typed
    /// case carries the pair's key ids and the network's version from the
    /// JSON detail, with Rust's class.
    func testShouldReportTheClassicalDashPayPairOfANewIdentityWithItsKeyIdsAndVersion() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NEW_IDENTITY_CLASSICAL_DASH_PAY_KEYS
        )
        XCTAssertEqual(code, .errorNewIdentityClassicalDashPayKeys)
        XCTAssertEqual(code.rawValue, 105)
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"keyIds":[4,5],"networkVersion":16}"#,
            payment: notSent
        )
        guard case .newIdentityClassicalDashPayKeys(let keyIds, let networkVersion, _) = error else {
            return XCTFail("lost typed new-identity classical DashPay keys error, got \(error)")
        }
        XCTAssertEqual(keyIds, [4, 5])
        XCTAssertEqual(networkVersion, 16)
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(
            error.errorDescription,
            "A new identity no longer registers the classical DashPay keys 4, 5 "
                + "on a network with key exchanges (protocol version 16). "
                + "Nothing was sent; create the identity again."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// Code 105 reported under a resumed or already funded lock keeps that
    /// lock's class, and its text does not say nothing was sent: only the
    /// error's own class decides that.
    func testShouldKeepTheHeldLockOfAClassicalDashPayPairRefusalAndNotSayNothingWasSent() {
        let held = Self.result(
            PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NEW_IDENTITY_CLASSICAL_DASH_PAY_KEYS,
            PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD,
            held: Self.heldOutPoint
        )
        let error = PlatformWalletError(
            code: .errorNewIdentityClassicalDashPayKeys,
            message: #"{"keyIds":[4,5],"networkVersion":16}"#,
            payment: held.paymentClass
        )
        guard case .newIdentityClassicalDashPayKeys(let keyIds, let networkVersion, _) = error else {
            return XCTFail("lost typed new-identity classical DashPay keys error, got \(error)")
        }
        XCTAssertEqual(keyIds, [4, 5])
        XCTAssertEqual(networkVersion, 16)
        XCTAssertEqual(error.delivery, Self.expectedHeldLock)
        XCTAssertFalse(error.isRetryable)
        let description = error.errorDescription ?? ""
        XCTAssertFalse(description.contains("Nothing was sent"), description)
        XCTAssertEqual(
            description,
            "A new identity no longer registers the classical DashPay keys 4, 5 "
                + "on a network with key exchanges (protocol version 16)."
        )
    }

    /// An identity update adding keys that conflict with keys the identity
    /// already holds keeps its own code (106), and the typed case carries the
    /// identity's base58 id and the conflicting proposed key ids from the
    /// JSON detail, with Rust's class.
    func testShouldReportIdentityUpdateKeysAlreadyHeldWithTheIdentityAndKeyIds() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_UPDATE_KEYS_ALREADY_HELD
        )
        XCTAssertEqual(code, .errorIdentityUpdateKeysAlreadyHeld)
        XCTAssertEqual(code.rawValue, 106)
        let identityId = Data(repeating: 7, count: 32).toBase58String()
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"identityId":"\#(identityId)","keyIds":[3,4]}"#,
            payment: notSent
        )
        guard case .identityUpdateKeysAlreadyHeld(let heldBy, let keyIds, _) = error else {
            return XCTFail("lost typed identity-update keys-already-held error, got \(error)")
        }
        XCTAssertEqual(heldBy, identityId)
        XCTAssertEqual(keyIds, [3, 4])
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(
            error.errorDescription,
            "The proposed keys 3, 4 conflict with keys identity \(identityId) already holds. "
                + "Nothing was sent; plan the keys again."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// The outpoint string codes 114 and 115 carry: `"<txid>:<vout>"`, the
    /// txid in display order, as Rust's `OutPoint` writes it.
    private static let registrationLockOutPoint = String(repeating: "0", count: 62) + "ab:3"

    /// A registration lock resumed for another identity slot than the one it
    /// was built for keeps its own code (114), and the typed case carries the
    /// lock's outpoint and both slots from the JSON detail, with Rust's class.
    func testShouldReportARegistrationLockResumedForAnotherSlotWithBothSlots() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_REGISTRATION_SLOT_MISMATCH
        )
        XCTAssertEqual(code, .errorAssetLockRegistrationSlotMismatch)
        XCTAssertEqual(code.rawValue, 114)
        let outPoint = Self.registrationLockOutPoint
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"outPoint":"\#(outPoint)","recordedIdentityIndex":2,"requestedIdentityIndex":5}"#,
            payment: notSent
        )
        guard case .assetLockRegistrationSlotMismatch(
            let carriedOutPoint, let recordedIdentityIndex, let requestedIdentityIndex, _
        ) = error else {
            return XCTFail("lost typed asset-lock registration-slot mismatch error, got \(error)")
        }
        XCTAssertEqual(carriedOutPoint, outPoint)
        XCTAssertEqual(recordedIdentityIndex, 2)
        XCTAssertEqual(requestedIdentityIndex, 5)
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(error.resultCode, .errorAssetLockRegistrationSlotMismatch)
        XCTAssertEqual(
            error.errorDescription,
            "Asset lock \(outPoint) funds the registration of identity slot 2, not 5. "
                + "Nothing was sent; resume it with the slot it was built for."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// A payment refused beside unfinished locks keeps its own code (132), and
    /// the typed case carries every one of them from the JSON detail, with Rust's
    /// class.
    func testShouldReportEveryUnfinishedLockARefusedPaymentNames() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNFINISHED_ASSET_LOCKS
        )
        XCTAssertEqual(code, .errorUnfinishedAssetLocks)
        XCTAssertEqual(code.rawValue, 132)
        let outPoint = Self.registrationLockOutPoint
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"outPoints":["\#(outPoint)","cd:0"]}"#,
            payment: notSent
        )
        guard case .unfinishedAssetLocks(let outPoints, _) = error else {
            return XCTFail("lost typed unfinished asset locks error, got \(error)")
        }
        XCTAssertEqual(outPoints, [outPoint, "cd:0"])
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(error.resultCode, .errorUnfinishedAssetLocks)
        XCTAssertEqual(
            error.errorDescription,
            "An earlier payment of the same kind is unfinished: asset lock \(outPoint), cd:0. "
                + "A new payment could pay twice. Nothing was sent."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// A fee above the limit of a transfer or withdrawal keeps its own code
    /// (116), and the typed case carries the fee and the limit from the JSON
    /// detail, with Rust's class.
    func testShouldReportAnAddressFeeAboveTheLimitWithBothFees() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ADDRESS_FEE_ABOVE_LIMIT
        )
        XCTAssertEqual(code, .errorAddressFeeAboveLimit)
        XCTAssertEqual(code.rawValue, 116)
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let error = PlatformWalletError(
            code: code,
            message: #"{"feeCredits":54180000,"maxFeeCredits":17946000}"#,
            payment: notSent
        )
        guard case .addressFeeAboveLimit(let feeCredits, let maxFeeCredits, _) = error else {
            return XCTFail("lost typed address fee-above-limit error, got \(error)")
        }
        XCTAssertEqual(feeCredits, 54_180_000)
        XCTAssertEqual(maxFeeCredits, 17_946_000)
        XCTAssertEqual(error.payment, notSent)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(error.resultCode, .errorAddressFeeAboveLimit)
        XCTAssertEqual(
            error.errorDescription,
            "The fee would be up to 54180000 credits, above the approved 17946000 credits."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// Keys of a resumed registration that are not the keys the wallet
    /// derives at the lock's slot keep their own code (115), and the typed
    /// case carries the lock's outpoint, its slot and the key ids from the
    /// JSON detail, with the lock Rust names as held.
    func testShouldReportKeysNotDerivedAtTheLockSlotWithTheLockHeld() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_KEYS_NOT_DERIVED_AT_SLOT
        )
        XCTAssertEqual(code, .errorIdentityKeysNotDerivedAtSlot)
        XCTAssertEqual(code.rawValue, 115)
        let outPoint = Self.registrationLockOutPoint
        let held = Self.result(
            PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_KEYS_NOT_DERIVED_AT_SLOT,
            PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD,
            held: Self.heldOutPoint
        )
        let error = PlatformWalletError(
            code: code,
            message: #"{"outPoint":"\#(outPoint)","identityIndex":2,"keyIds":[0,3]}"#,
            payment: held.paymentClass
        )
        guard case .identityKeysNotDerivedAtSlot(
            let carriedOutPoint, let identityIndex, let keyIds, _
        ) = error else {
            return XCTFail("lost typed identity-keys-not-derived-at-slot error, got \(error)")
        }
        XCTAssertEqual(carriedOutPoint, outPoint)
        XCTAssertEqual(identityIndex, 2)
        XCTAssertEqual(keyIds, [0, 3])
        XCTAssertEqual(error.delivery, Self.expectedHeldLock)
        XCTAssertFalse(error.isRetryable)
        XCTAssertEqual(error.resultCode, .errorIdentityKeysNotDerivedAtSlot)
        let description = error.errorDescription ?? ""
        XCTAssertFalse(description.contains("Nothing was sent"), description)
        XCTAssertEqual(
            description,
            "The keys 0, 3 are not the keys this wallet derives at identity slot 2, "
                + "the slot asset lock \(outPoint) registers. Derive the keys at that slot "
                + "again and resume the lock with them."
        )
        guard case .unknown = PlatformWalletError(code: code, message: "not json") else {
            return XCTFail("a malformed detail must degrade to unknown")
        }
    }

    /// A network on a protocol version this SDK has no tables for keeps its
    /// own code and typed case, apart from a generic shielded build error, so
    /// a host can ask for an app update.
    func testShouldReportAnUnsupportedNetworkProtocolVersionByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NETWORK_PROTOCOL_VERSION_UNSUPPORTED
        )
        XCTAssertEqual(code, .errorNetworkProtocolVersionUnsupported)
        XCTAssertEqual(code.rawValue, 81)
        let detail = "The network runs protocol version 16, which this SDK does not support (it supports up to 15); update the app"
        guard case .networkProtocolVersionUnsupported(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed unsupported-network-version error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A note the local tree cannot witness yet is refused before the proof
    /// and the broadcast: it has its own code and typed case, apart from the
    /// generic wallet failure a host reads as possibly sent.
    func testShouldReportAnUnavailableMerkleWitnessByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_MERKLE_WITNESS_UNAVAILABLE
        )
        XCTAssertEqual(code, .errorShieldedMerkleWitnessUnavailable)
        XCTAssertEqual(code.rawValue, 88)
        let detail = "Shielded Merkle witness unavailable: no checkpoint of the commitment tree "
            + "covers the note at position 7 yet; try again after the next shielded sync, "
            + "which checkpoints the tree"
        guard case .shieldedMerkleWitnessUnavailable(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed merkle-witness-unavailable error")
        }
        XCTAssertEqual(message, detail)
        // The case carries Rust's class as given.
        let retryAfterSync = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        let classified = PlatformWalletError.shieldedMerkleWitnessUnavailable(detail, payment: retryAfterSync)
        XCTAssertEqual(classified.payment, retryAfterSync)
        XCTAssertTrue(classified.isRetryable)
    }

    /// A failed identity lookup, which sent nothing, has its own code and
    /// typed case, apart from the unmapped SDK errors a host reads as possibly
    /// delivered.
    func testShouldReportAFailedIdentityLookupByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_LOOKUP_FAILED
        )
        XCTAssertEqual(code, .errorIdentityLookupFailed)
        XCTAssertEqual(code.rawValue, 80)
        let detail = "could not look up identity 9fRYTJZW on Platform; nothing was sent"
        guard case .identityLookupFailed(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed identity-lookup-failed error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A balance history read that could not reach consistent heights keeps
    /// its own code and typed case, not the unknown error.
    func testShouldReportInconsistentBalanceHistoryHeightsByTheirOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_BALANCE_HISTORY_INCONSISTENT_HEIGHTS
        )
        XCTAssertEqual(code, .errorBalanceHistoryInconsistentHeights)
        XCTAssertEqual(code.rawValue, 83)
        let detail = "all 3 attempts to read a page were below the required height 12"
        guard case .balanceHistoryInconsistentHeights(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed balance history height error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A shielded tip refused while an earlier payment to its recipient is
    /// unresolved keeps its own code and typed case, not the unknown error
    /// and not the unconfirmed spend.
    func testShouldReportAPendingShieldedTipByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_PENDING
        )
        XCTAssertEqual(code, .errorShieldedTipPending)
        XCTAssertEqual(code.rawValue, 85)
        let detail = "A shielded payment to this recipient is still being sent or is unresolved"
        guard case .shieldedTipPending(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed shielded tip pending error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A payment refused while an earlier shielded transfer of the wallet is
    /// not settled keeps its own code and typed case, not the unknown error
    /// and not the unconfirmed spend.
    func testShouldReportAnUnresolvedShieldedTransferByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TRANSFER_UNRESOLVED
        )
        XCTAssertEqual(code, .errorShieldedTransferUnresolved)
        XCTAssertEqual(code.rawValue, 133)
        let detail = "An earlier shielded transfer from this wallet is not settled"
        guard case .shieldedTransferUnresolved(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed unresolved shielded transfer error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A shielded tip refused because the name belongs to another identity
    /// than the contact it was started from keeps its own code and typed
    /// case, not the unknown error.
    func testShouldReportAShieldedTipRecipientMismatchByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_RECIPIENT_MISMATCH
        )
        XCTAssertEqual(code, .errorShieldedTipRecipientMismatch)
        XCTAssertEqual(code.rawValue, 86)
        let detail = "This username now belongs to identity"
        guard case .shieldedTipRecipientMismatch(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed shielded tip recipient mismatch error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A tip's name that does not exist, a profile with no valid shielded
    /// address and a recipient that changed since the review keep their own
    /// codes and typed cases, not the unknown error, with Rust's message and
    /// its class: nothing was sent, and the same call is not retried.
    func testShouldReportTheShieldedTipsTypedRecipientRefusalsByTheirOwnCodes() {
        let detail = "the wallet's reason"
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)

        let nameNotFound = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_NAME_NOT_FOUND
        )
        XCTAssertEqual(nameNotFound, .errorShieldedTipNameNotFound)
        XCTAssertEqual(nameNotFound.rawValue, 95)
        let nameError = PlatformWalletError(code: nameNotFound, message: detail, payment: notSent)
        guard case .shieldedTipNameNotFound(let nameMessage, _) = nameError else {
            return XCTFail("lost typed shielded tip name not found error")
        }
        XCTAssertEqual(nameMessage, detail)

        let noAddress = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_NO_SHIELDED_ADDRESS
        )
        XCTAssertEqual(noAddress, .errorShieldedTipNoShieldedAddress)
        XCTAssertEqual(noAddress.rawValue, 96)
        let addressError = PlatformWalletError(code: noAddress, message: detail, payment: notSent)
        guard case .shieldedTipNoShieldedAddress(let addressMessage, _) = addressError else {
            return XCTFail("lost typed shielded tip no shielded address error")
        }
        XCTAssertEqual(addressMessage, detail)

        let changed = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_RECIPIENT_CHANGED
        )
        XCTAssertEqual(changed, .errorShieldedTipRecipientChanged)
        XCTAssertEqual(changed.rawValue, 97)
        let changedError = PlatformWalletError(code: changed, message: detail, payment: notSent)
        guard case .shieldedTipRecipientChanged(let changedMessage, _) = changedError else {
            return XCTFail("lost typed shielded tip recipient changed error")
        }
        XCTAssertEqual(changedMessage, detail)

        for error in [nameError, addressError, changedError] {
            XCTAssertEqual(error.localizedDescription, detail)
            XCTAssertEqual(error.payment, notSent)
            XCTAssertFalse(error.isRetryable)
        }
    }

    /// A busy local shielded balance read keeps its own code and typed case,
    /// not the generic wallet operation error: it is the only error of that
    /// read that means keep the last state and read again.
    func testShouldReportABusyShieldedBalanceByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BALANCE_BUSY
        )
        XCTAssertEqual(code, .errorShieldedBalanceBusy)
        XCTAssertEqual(code.rawValue, 87)
        let detail = "shielded identity balance busy; retry after sync releases its locks"
        guard case .shieldedBalanceBusy(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed shielded balance busy error")
        }
        XCTAssertEqual(message, detail)
    }

    /// A shielded identity create proven unable to execute without its
    /// identity keeps its own code and typed case, apart from an unconfirmed
    /// create (17).
    func testShouldReportAConsumedShieldedIdentityCreateByItsOwnCode() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_IDENTITY_CREATE_INPUTS_CONSUMED
        )
        XCTAssertEqual(code, .errorShieldedIdentityCreateInputsConsumed)
        XCTAssertEqual(code.rawValue, 91)
        let detail = "Shielded identity create did not create its identity"
        guard case .shieldedIdentityCreateInputsConsumed(let message, _) =
            PlatformWalletError(code: code, message: detail) else {
            return XCTFail("lost typed inputs-consumed identity create error")
        }
        XCTAssertEqual(message, detail)
    }

    func testShouldReadEveryFieldOfThePrivateContactReadiness() {
        var ffi = PrivateContactReadinessFFI()
        ffi.private_payments_restored = false
        ffi.private_store_read = true
        ffi.unresolved_private_payment = true
        ffi.private_payments_restore_failed = true
        XCTAssertEqual(
            PrivateContactReadiness(ffi: ffi),
            PrivateContactReadiness(
                privatePaymentsRestored: false,
                privateStoreRead: true,
                unresolvedPrivatePayment: true,
                privatePaymentsRestoreFailed: true))
        // Each flag reaches its own field: clearing only the failure flag
        // reads as a payment not restored yet.
        ffi.private_payments_restore_failed = false
        XCTAssertFalse(PrivateContactReadiness(ffi: ffi).privatePaymentsRestoreFailed)
        XCTAssertFalse(PrivateContactReadiness(ffi: ffi).privatePaymentsRestored)
    }

    func testShouldReadEveryFieldOfAPrivateContact() {
        var ffi = PrivateContactFFI()
        ffi.received_privately = true
        ffi.has_shielded_address = true
        withUnsafeMutableBytes(of: &ffi.shielded_address) { raw in
            for i in raw.indices { raw[i] = UInt8(i) }
        }
        let info = PrivateContactInfo(ffi: ffi)
        XCTAssertTrue(info.receivedPrivately)
        XCTAssertFalse(info.sentPrivately)
        XCTAssertEqual(info.shieldedAddress, Data((0..<43).map { UInt8($0) }))

        ffi.has_shielded_address = false
        XCTAssertNil(PrivateContactInfo(ffi: ffi).shieldedAddress)
    }

    func testShouldPreserveShieldedIdentityDebitPendingFFIResult() {
        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_IDENTITY_DEBIT_PENDING
        )
        XCTAssertEqual(code, .errorShieldedIdentityDebitPending)
        XCTAssertEqual(code.rawValue, 55)

        let rendered = "Identity has an unresolved shielded debit; "
            + "this request was not started. Wait for shielded sync"
        let error = PlatformWalletError(code: code, message: rendered)
        guard case .shieldedIdentityDebitPending(let message, _) = error else {
            return XCTFail("expected typed shieldedIdentityDebitPending error")
        }
        XCTAssertEqual(message, rendered)
        XCTAssertEqual(error.errorDescription, rendered)
    }

    func testShieldedInsufficientBalanceFFIResultMapping() {
        XCTAssertEqual(
            PlatformWalletResultCode(
                ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_INSUFFICIENT_BALANCE
            ),
            .errorShieldedInsufficientBalance
        )
        XCTAssertEqual(
            PlatformWalletResultCode.errorShieldedInsufficientBalance.rawValue,
            41
        )

        let error = PlatformWalletError(
            code: .errorShieldedInsufficientBalance,
            message: "available 3623849220, required 3623849221"
        )
        guard case .shieldedInsufficientBalance(let message, _) = error else {
            return XCTFail("expected typed shieldedInsufficientBalance error")
        }
        XCTAssertEqual(message, "available 3623849220, required 3623849221")
    }

    @MainActor
    func testShieldedShieldPreflightRejectsUnconfiguredManager() async {
        let manager = PlatformWalletManager()
        do {
            _ = try await manager.shieldedShieldPreflight(
                walletId: Data(repeating: 0, count: 32)
            )
            XCTFail("Expected invalidHandle")
        } catch PlatformWalletError.invalidHandle {
            // Expected.
        } catch {
            XCTFail("Expected invalidHandle, got \(error)")
        }
    }

    func testKeychainSignerMissingKeyErrorsClassifyAsSigningKeyUnavailable() {
        // The trampoline's structured completion code: "no stored key"
        // outcomes carry SigningKeyUnavailable (1); operational failures
        // stay Generic (0).
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: .publicKeyNotFound),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(
                for: .privateKeyMissingFromKeychain(account: "acct")
            ),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )
        // A stored private key Rust found is not the key's (or not of its
        // type's size) is unusable too, so key selection skips the key.
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(
                for: .storedPrivateKeyUnusable(keyType: 0, message: "not the key's private key")
            ),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )
        // A breadcrumb that did not sign with nothing stored is the
        // lookup's "no key" outcome, whatever the breadcrumb's own error.
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(
                for: .noPrivateKeyAfterDerivationFailed(
                    derivationFailure: .ffiSignFailed(message: "boom"))
            ),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: .ffiSignFailed(message: "boom")),
            KeychainSignerCompletionErrorCode.generic
        )
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: .unsupportedKeyType(keyType: 1)),
            KeychainSignerCompletionErrorCode.generic
        )
    }

    /// `dash_sdk_sign_with_identity_private_key` reports a stored private key
    /// that is not the key's (or not of its type's size) as `NotFound` and a
    /// failed signature as `CryptoError`. `IdentityPrivateKeySigner.sign`
    /// throws either through `SDKError.fromDashSDKError`; the first is a key
    /// this signer cannot use and completes as `SigningKeyUnavailable`, the
    /// second is a generic signing failure, not a missing key.
    func testShouldMapAStoredKeyThatIsNotTheKeysToUnusableAndAFailedSignatureToGeneric() {
        let mlDsa65 = KeyType.mlDsa65.rawValue

        let notTheKeys = identityKeySignResult(
            keyType: mlDsa65,
            ffiCode: DashSDKErrorCode(rawValue: 7), // NotFound
            "No private key of the ML_DSA_65 key"
        )
        guard case .failure(let unusable) = notTheKeys,
            case .storedPrivateKeyUnusable(let refusedKeyType, let message) = unusable
        else {
            return XCTFail("expected storedPrivateKeyUnusable for NotFound, got \(notTheKeys)")
        }
        XCTAssertEqual(refusedKeyType, mlDsa65)
        XCTAssertEqual(message, "No private key of the ML_DSA_65 key")
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: unusable),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )

        let failedSignature = identityKeySignResult(
            keyType: mlDsa65,
            ffiCode: DashSDKErrorCode(rawValue: 6), // CryptoError
            "Failed to sign for the ML_DSA_65 key"
        )
        guard case .failure(let failure) = failedSignature, case .ffiSignFailed = failure else {
            return XCTFail("expected ffiSignFailed for CryptoError, got \(failedSignature)")
        }
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: failure),
            KeychainSignerCompletionErrorCode.generic
        )
    }

    /// `KeychainSigner.identityKeySignResult` for a sign call that fails with
    /// the rs-sdk-ffi error `ffiCode`, converted as
    /// `IdentityPrivateKeySigner.sign` converts it.
    private func identityKeySignResult(
        keyType: UInt8,
        ffiCode: DashSDKErrorCode,
        _ rendered: String
    ) -> Result<Data, KeychainSigner.Error> {
        let message = strdup(rendered)
        defer { free(message) }
        let error = SDKError.fromDashSDKError(
            DashSDKError(
                code: ffiCode,
                message: message,
                consensus_code: 0,
                consensus_kind: ConsensusErrorKindNone,
                consensus_detail: nil,
                refusal_receipt: nil,
                refusal_state_around_block: nil
            )
        )
        return KeychainSigner.identityKeySignResult(keyType: keyType) { throw error }
    }

    // MARK: - ErrorCategory Tests

    func testErrorCategoryIsUserRecoverable() {
        // Recoverable
        XCTAssertTrue(ErrorCategory.validation.isUserRecoverable)
        XCTAssertTrue(ErrorCategory.userInput.isUserRecoverable)
        XCTAssertTrue(ErrorCategory.authentication.isUserRecoverable)
        XCTAssertTrue(ErrorCategory.timeout.isUserRecoverable)
        XCTAssertTrue(ErrorCategory.network.isUserRecoverable)

        // Not recoverable
        XCTAssertFalse(ErrorCategory.authorization.isUserRecoverable)
        XCTAssertFalse(ErrorCategory.serialization.isUserRecoverable)
        XCTAssertFalse(ErrorCategory.cryptography.isUserRecoverable)
        XCTAssertFalse(ErrorCategory.system.isUserRecoverable)
    }

    func testErrorCategoryShouldLog() {
        // Should not log user input errors
        XCTAssertFalse(ErrorCategory.validation.shouldLog)
        XCTAssertFalse(ErrorCategory.userInput.shouldLog)

        // Should log system errors
        XCTAssertTrue(ErrorCategory.network.shouldLog)
        XCTAssertTrue(ErrorCategory.system.shouldLog)
        XCTAssertTrue(ErrorCategory.cryptography.shouldLog)
    }

    // MARK: - UserFacingError Tests

    func testUserFacingErrorCreation() {
        let error = UserFacingError(
            title: "Test Error",
            message: "Something went wrong",
            category: .network,
            recoverySuggestion: "Try again",
            underlyingError: "Original error",
            isRetryable: true
        )

        XCTAssertEqual(error.title, "Test Error")
        XCTAssertEqual(error.message, "Something went wrong")
        XCTAssertEqual(error.category, .network)
        XCTAssertEqual(error.recoverySuggestion, "Try again")
        XCTAssertEqual(error.underlyingError, "Original error")
        XCTAssertTrue(error.isRetryable)
    }

    func testUserFacingErrorLocalizedError() {
        let error = UserFacingError(
            title: "Title",
            message: "Message",
            category: .validation,
            recoverySuggestion: "Suggestion"
        )

        XCTAssertEqual(error.errorDescription, "Message")
        XCTAssertEqual(error.failureReason, "Title")
        XCTAssertEqual(error.localizedRecoverySuggestion, "Suggestion")
    }

    func testUserFacingErrorDisplayText() {
        let error = UserFacingError(
            title: "Network Error",
            message: "Connection failed"
        )

        XCTAssertEqual(error.displayText, "Network Error: Connection failed")
    }

    func testUserFacingErrorFullDescription() {
        let error = UserFacingError(
            title: "Error",
            message: "Failed",
            recoverySuggestion: "Try again"
        )

        XCTAssertEqual(error.fullDescription, "Error: Failed\nTry again")
    }

    func testUserFacingErrorFullDescriptionWithoutSuggestion() {
        let error = UserFacingError(
            title: "Error",
            message: "Failed"
        )

        XCTAssertEqual(error.fullDescription, "Error: Failed")
    }

    func testUserFacingErrorEquatable() {
        let error1 = UserFacingError(title: "A", message: "B", category: .network)
        let error2 = UserFacingError(title: "A", message: "B", category: .network)
        let error3 = UserFacingError(title: "C", message: "D", category: .network)

        XCTAssertEqual(error1, error2)
        XCTAssertNotEqual(error1, error3)
    }

    // MARK: - ErrorFormatter Tests

    func testErrorFormatterFormatForDisplay() {
        let userFacing = UserFacingError(title: "Title", message: "Message")
        XCTAssertEqual(ErrorFormatter.formatForDisplay(userFacing), "Title: Message")
    }

    func testErrorFormatterFormatWithCategory() {
        struct SimpleError: Error {}
        let message = ErrorFormatter.formatWithCategory(SimpleError(), category: .network)
        XCTAssertTrue(message.hasPrefix("[Network]"))
    }

    func testErrorFormatterFormatValidationErrorsSingle() {
        let errors = ["Invalid email address"]
        let formatted = ErrorFormatter.formatValidationErrors(errors)
        XCTAssertEqual(formatted, "Invalid email address")
    }

    func testErrorFormatterFormatValidationErrorsMultiple() {
        let errors = ["Error 1", "Error 2", "Error 3"]
        let formatted = ErrorFormatter.formatValidationErrors(errors)
        XCTAssertEqual(formatted, "1. Error 1\n2. Error 2\n3. Error 3")
    }

    func testErrorFormatterFormatValidationErrorsEmpty() {
        let formatted = ErrorFormatter.formatValidationErrors([])
        XCTAssertEqual(formatted, "")
    }

    func testErrorFormatterFormatForLogging() {
        struct TestError: Error {}
        let formatted = ErrorFormatter.formatForLogging(TestError(), context: "TestContext")
        XCTAssertTrue(formatted.contains("[TestContext]"))
        XCTAssertTrue(formatted.contains("TestError"))
    }

    // MARK: - ErrorRecovery Tests

    func testErrorRecoverySuggestionForCategory() {
        let networkSuggestion = ErrorRecovery.suggestion(for: .network)
        XCTAssertTrue(networkSuggestion.contains("internet") || networkSuggestion.contains("connection"))

        let validationSuggestion = ErrorRecovery.suggestion(for: .validation)
        XCTAssertTrue(validationSuggestion.contains("check") || validationSuggestion.contains("input"))

        let timeoutSuggestion = ErrorRecovery.suggestion(for: .timeout)
        XCTAssertTrue(timeoutSuggestion.contains("long") || timeoutSuggestion.contains("again"))
    }

    func testErrorRecoverySuggestionFromMessage() {
        XCTAssertNotNil(ErrorRecovery.suggestionFromMessage("Network connection failed"))
        XCTAssertNotNil(ErrorRecovery.suggestionFromMessage("Request timed out"))
        XCTAssertNotNil(ErrorRecovery.suggestionFromMessage("Invalid input"))
        XCTAssertNotNil(ErrorRecovery.suggestionFromMessage("Resource not found"))
        XCTAssertNotNil(ErrorRecovery.suggestionFromMessage("Unauthorized access"))
        XCTAssertNil(ErrorRecovery.suggestionFromMessage("Some random error"))
    }

    func testErrorRecoveryIsRetryable() {
        XCTAssertTrue(ErrorRecovery.isRetryable(category: .network))
        XCTAssertTrue(ErrorRecovery.isRetryable(category: .timeout))
        XCTAssertTrue(ErrorRecovery.isRetryable(category: .system))

        XCTAssertFalse(ErrorRecovery.isRetryable(category: .validation))
        XCTAssertFalse(ErrorRecovery.isRetryable(category: .userInput))
        XCTAssertFalse(ErrorRecovery.isRetryable(category: .authentication))
    }

    // MARK: - ErrorCategorizer Tests

    func testErrorCategorizerCategorize() {
        struct ValidationError: Error {}
        struct NetworkError: Error {}

        // UserFacingError returns its own category
        let userFacing = UserFacingError(title: "T", message: "M", category: .storage)
        XCTAssertEqual(ErrorCategorizer.categorize(userFacing), .storage)
    }

    func testErrorCategorizerToUserFacingError() {
        struct TestError: Error, LocalizedError {
            var errorDescription: String? { "Test error message" }
        }

        let userFacing = ErrorCategorizer.toUserFacingError(TestError())

        XCTAssertEqual(userFacing.message, "Test error message")
        XCTAssertNotNil(userFacing.recoverySuggestion)
    }

    func testErrorCategorizerPreservesUserFacingError() {
        let original = UserFacingError(
            title: "Original",
            message: "Keep this",
            category: .cryptography
        )

        let result = ErrorCategorizer.toUserFacingError(original)
        XCTAssertEqual(result.title, "Original")
        XCTAssertEqual(result.message, "Keep this")
        XCTAssertEqual(result.category, .cryptography)
    }

    // MARK: - ErrorBuilder Tests

    func testErrorBuilderBasic() {
        let error = ErrorBuilder()
            .withTitle("Custom Title")
            .withMessage("Custom message")
            .withCategory(.authentication)
            .build()

        XCTAssertEqual(error.title, "Custom Title")
        XCTAssertEqual(error.message, "Custom message")
        XCTAssertEqual(error.category, .authentication)
    }

    func testErrorBuilderWithAllOptions() {
        struct UnderlyingError: Error {}

        let error = ErrorBuilder()
            .withTitle("Title")
            .withMessage("Message")
            .withCategory(.network)
            .withRecoverySuggestion("Custom suggestion")
            .withUnderlyingError(UnderlyingError())
            .retryable()
            .build()

        XCTAssertEqual(error.title, "Title")
        XCTAssertEqual(error.message, "Message")
        XCTAssertEqual(error.category, .network)
        XCTAssertEqual(error.recoverySuggestion, "Custom suggestion")
        XCTAssertNotNil(error.underlyingError)
        XCTAssertTrue(error.isRetryable)
    }

    func testErrorBuilderValidationFactory() {
        let error = ErrorBuilder.validation("Invalid email")

        XCTAssertEqual(error.title, "Validation Error")
        XCTAssertEqual(error.message, "Invalid email")
        XCTAssertEqual(error.category, .validation)
    }

    func testErrorBuilderNetworkFactory() {
        let error = ErrorBuilder.network("Connection failed")

        XCTAssertEqual(error.title, "Network Error")
        XCTAssertEqual(error.message, "Connection failed")
        XCTAssertEqual(error.category, .network)
        XCTAssertTrue(error.isRetryable)
    }

    func testErrorBuilderNotFoundFactory() {
        let error = ErrorBuilder.notFound("User not found")

        XCTAssertEqual(error.title, "Not Found")
        XCTAssertEqual(error.message, "User not found")
        XCTAssertEqual(error.category, .notFound)
    }

    func testErrorBuilderTimeoutFactory() {
        let error = ErrorBuilder.timeout()

        XCTAssertEqual(error.title, "Timeout")
        XCTAssertEqual(error.category, .timeout)
        XCTAssertTrue(error.isRetryable)
    }

    func testErrorBuilderAuthenticationFactory() {
        let error = ErrorBuilder.authentication("Invalid credentials")

        XCTAssertEqual(error.title, "Authentication Error")
        XCTAssertEqual(error.message, "Invalid credentials")
        XCTAssertEqual(error.category, .authentication)
    }

    func testErrorBuilderUserInputFactory() {
        let error = ErrorBuilder.userInput("Field required")

        XCTAssertEqual(error.title, "Input Error")
        XCTAssertEqual(error.message, "Field required")
        XCTAssertEqual(error.category, .userInput)
    }

    // MARK: - ErrorAggregator Tests

    func testErrorAggregatorAddErrors() {
        var aggregator = ErrorAggregator()

        XCTAssertFalse(aggregator.hasErrors)
        XCTAssertEqual(aggregator.count, 0)

        aggregator.add("Error 1", category: .validation)
        aggregator.add("Error 2", category: .network)

        XCTAssertTrue(aggregator.hasErrors)
        XCTAssertEqual(aggregator.count, 2)
    }

    func testErrorAggregatorAddValidation() {
        var aggregator = ErrorAggregator()
        aggregator.addValidation("Invalid input")

        XCTAssertEqual(aggregator.allErrors.first?.category, .validation)
    }

    func testErrorAggregatorMessages() {
        var aggregator = ErrorAggregator()
        aggregator.add("First error")
        aggregator.add("Second error")

        XCTAssertEqual(aggregator.messages, ["First error", "Second error"])
    }

    func testErrorAggregatorCombinedMessage() {
        var aggregator = ErrorAggregator()
        aggregator.add("Error A")
        aggregator.add("Error B")

        let combined = aggregator.combinedMessage
        XCTAssertTrue(combined.contains("Error A"))
        XCTAssertTrue(combined.contains("Error B"))
    }

    func testErrorAggregatorPrimaryError() {
        var aggregator = ErrorAggregator()
        aggregator.add("Validation error", category: .validation)
        aggregator.add("Network error", category: .network)
        aggregator.add("System error", category: .system)

        // System should be highest priority
        let primary = aggregator.primaryError
        XCTAssertEqual(primary?.category, .system)
    }

    func testErrorAggregatorClear() {
        var aggregator = ErrorAggregator()
        aggregator.add("Error")
        XCTAssertTrue(aggregator.hasErrors)

        aggregator.clear()
        XCTAssertFalse(aggregator.hasErrors)
        XCTAssertEqual(aggregator.count, 0)
    }

    // MARK: - Result Extensions Tests

    func testResultMapToUserFacingError() {
        struct TestError: Error {}

        let failureResult: Result<String, Error> = .failure(TestError())
        let mapped = failureResult.mapToUserFacingError()

        if case .failure(let error) = mapped {
            XCTAssertNotNil(error.recoverySuggestion)
        } else {
            XCTFail("Expected failure")
        }
    }

    func testResultErrorMessage() {
        struct TestError: Error, LocalizedError {
            var errorDescription: String? { "Test failure" }
        }

        let successResult: Result<String, Error> = .success("OK")
        XCTAssertNil(successResult.errorMessage)

        let failureResult: Result<String, Error> = .failure(TestError())
        XCTAssertEqual(failureResult.errorMessage, "Test failure")
    }

    // MARK: - Core broadcast outcome mapping

    func testCoreBroadcastOutcomeMapping() throws {
        XCTAssertEqual(PlatformWalletResultCode.errorTransactionBroadcastRejected.rawValue, 26)
        XCTAssertEqual(
            PlatformWalletResultCode(
                ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_REJECTED
            ),
            .errorTransactionBroadcastRejected
        )
        XCTAssertEqual(
            try CoreTransactionBroadcastOutcome(
                resultCode: .success,
                txid: "accepted-id",
                reason: ""
            ),
            .accepted(txid: "accepted-id")
        )
        XCTAssertEqual(
            try CoreTransactionBroadcastOutcome(
                resultCode: .errorTransactionBroadcastRejected,
                txid: "rejected-id",
                reason: "policy"
            ),
            .rejected(txid: "rejected-id", reason: "policy", payment: nil)
        )
        // A classified rejection keeps Rust's class through the mapping.
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        let rejected = try CoreTransactionBroadcastOutcome(
            resultCode: .errorTransactionBroadcastRejected,
            txid: "rejected-id",
            reason: "policy",
            payment: notSent
        )
        XCTAssertEqual(rejected, .rejected(txid: "rejected-id", reason: "policy", payment: notSent))
        guard case .rejected(_, _, let payment) = rejected else {
            return XCTFail("expected a rejection, got \(rejected)")
        }
        XCTAssertEqual(
            PlatformWalletError.transactionBroadcastRejected("policy", payment: payment).payment,
            notSent
        )
        XCTAssertEqual(
            try CoreTransactionBroadcastOutcome(
                resultCode: .errorTransactionBroadcastUnconfirmed,
                txid: "unknown-id",
                reason: "timeout",
                payment: .maybeSent
            ),
            .unknown(txid: "unknown-id", reason: "timeout", payment: .maybeSent)
        )
        // The outcome carries Rust's class as given, nil included: it never
        // derives one from the code.
        XCTAssertEqual(
            try CoreTransactionBroadcastOutcome(
                resultCode: .errorTransactionBroadcastUnconfirmed,
                txid: "unknown-id",
                reason: "timeout"
            ),
            .unknown(txid: "unknown-id", reason: "timeout", payment: nil)
        )
    }

    func testCoreBroadcastOutcomeRejectsOperationalResultCode() {
        XCTAssertThrowsError(
            try CoreTransactionBroadcastOutcome(
                resultCode: .errorInvalidHandle,
                txid: "unused",
                reason: "invalid handle"
            )
        )
    }

    // MARK: - A wallet error shows its own text

    /// A wallet error shows its own text, titled by its category, with no
    /// category suggestion whatever its message says, and Rust's retry: what
    /// to offer after a failed payment is the host app's decision, read from
    /// the error's `payment`. A classed error reads the same as one without a
    /// class, and its message does not leak the case's `payment:` tail.
    func testShouldShowAWalletErrorsOwnTextWithRustsRetry() {
        let held = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 7, count: 32) + Data([2, 0, 0, 0]))!
        let errors: [PlatformWalletError] = [
            .walletOperation("network timeout", payment: .maybeSent),
            .invalidParameter("invalid input", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false)),
            .walletOperation("connection lost", payment: PlatformPaymentClass(delivery: .lockHeld(held), isRetryable: false)),
            .shieldedBroadcastFailed("network refused", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: true)),
            .invalidParameter("Amount must be greater than zero"),
            .notFound("not found"),
            .walletOperation("timeout"),
        ]
        for error in errors {
            let shown = ErrorCategorizer.toUserFacingError(error)
            XCTAssertEqual(shown.title, ErrorCategorizer.categorize(error).rawValue, "\(error)")
            XCTAssertEqual(shown.message, error.localizedDescription)
            XCTAssertEqual(ErrorFormatter.userFriendlyMessage(from: error), error.localizedDescription)
            XCTAssertNil(shown.recoverySuggestion, "no category suggestion for \(error)")
            XCTAssertFalse(shown.fullDescription.contains("payment:"), shown.fullDescription)
            XCTAssertEqual(shown.isRetryable, error.isRetryable)
            if !error.isRetryable {
                XCTAssertFalse(shown.fullDescription.lowercased().contains("try again"), shown.fullDescription)
            }
        }
    }

    /// The marketplace and persister texts do not claim an outcome the class
    /// does not: a changed price says nothing about whether anything was
    /// purchased, and a busy store invites a retry only where Rust allowed it.
    func testShouldNotClaimAnOutcomeInTheCasesOwnText() {
        let changed = PlatformWalletError.priceChanged(
            documentId: "d", expected: 1, actual: 2, payment: .maybeSent
        )
        XCTAssertFalse(changed.errorDescription!.contains("Nothing was purchased"))

        let retryable = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        XCTAssertEqual(
            PlatformWalletError.persisterStoreTransient("busy", payment: retryable).errorDescription,
            "The wallet database is busy. Try again in a moment."
        )
        for busy in [
            PlatformWalletError.persisterStoreTransient("busy", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false)),
            PlatformWalletError.persisterLoadTransient("busy"),
        ] {
            XCTAssertEqual(busy.errorDescription, "The wallet database is busy.")
        }
    }
}
