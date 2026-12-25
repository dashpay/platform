import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The Send screen's Platform-address flows take their fee from Rust's
/// preflights: no figure and no Send before one answered for the transfer
/// shown, the reserve it reported as the fee and the fee limit, and its
/// reason as a block. Pure view-model tests: the answers are pushed in as
/// the view pushes them, with no FFI call.
@MainActor
final class SendViewModelPlatformQuoteTests: XCTestCase {

    private let network: Network = .testnet
    private let minOutput: UInt64 = 500_000
    /// 0.001 DASH in credits.
    private let credits: UInt64 = 100_000_000
    private let recipientHash = Data(repeating: 0x31, count: 32)

    /// A testnet P2PQKH (`tdash1q…`) address and its storage bytes.
    private var platformAddress: String {
        Bech32m.encode(hrp: "tdash", data: Data([0x00]) + recipientHash)!
    }
    private var storageBytes: Data { Data([2]) + recipientHash }

    private var orchardAddress: String {
        DashAddress.encodeOrchard(rawBytes: Data(repeating: 0x42, count: 43), network: network)!
    }

    /// A view model on the Platform → Platform flow, funded from account 0.
    private func makeTransferViewModel(amount: String = "0.001") -> SendViewModel {
        let vm = SendViewModel(network: network)
        vm.recipientAddress = platformAddress
        vm.amountString = amount
        vm.platformMinOutputAmount = minOutput
        vm.platformSenderAccountIndex = 0
        vm.reconcileSource(available: [.platform])
        return vm
    }

    private func request(
        account: UInt32 = 0, credits: UInt64? = nil
    ) -> PlatformTransferQuote.Request {
        PlatformTransferQuote.Request(
            accountIndex: account, destination: storageBytes, credits: credits ?? self.credits)
    }

    private func makeShieldViewModel(amount: String) -> SendViewModel {
        let vm = SendViewModel(network: network)
        vm.recipientAddress = orchardAddress
        vm.amountString = amount
        vm.reconcileSource(available: [.platform])
        return vm
    }

    // MARK: - Platform → Platform

    func testShouldDescribeTheTransferTheFormShows() {
        let vm = makeTransferViewModel()
        XCTAssertEqual(vm.detectedFlow, .platformToPlatform)
        XCTAssertEqual(vm.platformTransferRequest, request())
    }

    func testShouldHaveNoFeeAndNoSendUntilAPreflightAnswers() {
        let vm = makeTransferViewModel()
        XCTAssertNil(vm.estimatedFee)
        XCTAssertNil(vm.activePlatformTransferQuote)
        XCTAssertFalse(vm.canSend)
    }

    func testShouldHaveNoStaticFeeForThePlatformAddressFlows() {
        XCTAssertNil(SendFlow.platformToPlatform.estimatedFee)
        XCTAssertNil(SendFlow.platformToShielded.estimatedFee)
    }

    func testShouldTakeThePreflightsFeeReserveAsTheFeeAndTheFeeLimit() {
        let vm = makeTransferViewModel()
        vm.applyPlatformTransferQuote(
            PlatformTransferQuote(request: request(), canTransfer: true, feeReserve: 7_654_321))
        XCTAssertEqual(vm.estimatedFee, 7_654_321)
        XCTAssertEqual(vm.activePlatformTransferQuote?.feeLimit, 7_654_321)
        XCTAssertTrue(vm.canSend)
    }

    func testShouldBlockSendingWithRustsReasonWhenTheTransferCannotGo() {
        let vm = makeTransferViewModel()
        vm.applyPlatformTransferQuote(
            PlatformTransferQuote(
                request: request(), canTransfer: false, feeReserve: 0,
                maxSendable: 42, reason: "not enough credits"))
        XCTAssertFalse(vm.canSend)
        XCTAssertNil(vm.estimatedFee)
        XCTAssertNil(vm.activePlatformTransferQuote?.feeLimit)
        XCTAssertEqual(vm.activePlatformTransferQuote?.refusalText, "not enough credits")
        XCTAssertEqual(vm.activePlatformTransferQuote?.maxSendable, 42)
    }

    func testShouldDropTheFeeWhenTheAmountChanges() {
        let vm = makeTransferViewModel()
        vm.applyPlatformTransferQuote(
            PlatformTransferQuote(request: request(), canTransfer: true, feeReserve: 9))
        XCTAssertTrue(vm.canSend)
        vm.amountString = "0.002"
        XCTAssertNil(vm.activePlatformTransferQuote)
        XCTAssertNil(vm.estimatedFee)
        XCTAssertFalse(vm.canSend)
        // The amount the fee was shown for brings it back.
        vm.amountString = "0.001"
        XCTAssertEqual(vm.estimatedFee, 9)
        XCTAssertTrue(vm.canSend)
    }

    func testShouldDropTheFeeWhenTheFundingAccountChanges() {
        let vm = makeTransferViewModel()
        vm.applyPlatformTransferQuote(
            PlatformTransferQuote(request: request(), canTransfer: true, feeReserve: 9))
        vm.platformSenderAccountIndex = 1
        XCTAssertNil(vm.estimatedFee)
        XCTAssertFalse(vm.canSend)
    }

    func testShouldIgnoreAnAnswerForAnotherTransfer() {
        let vm = makeTransferViewModel()
        vm.applyPlatformTransferQuote(
            PlatformTransferQuote(
                request: request(credits: credits * 2), canTransfer: true, feeReserve: 9))
        XCTAssertNil(vm.activePlatformTransferQuote)
        XCTAssertNil(vm.estimatedFee)
        XCTAssertFalse(vm.canSend)
    }

    func testShouldAskForNoFeeBelowTheMinimumOutputOrWithoutAnAccount() {
        let belowMinimum = makeTransferViewModel(amount: "0.000001")
        XCTAssertNil(belowMinimum.platformTransferRequest)
        XCTAssertFalse(belowMinimum.canSend)

        let noAccount = makeTransferViewModel()
        noAccount.platformSenderAccountIndex = nil
        XCTAssertNil(noAccount.platformTransferRequest)
        XCTAssertFalse(noAccount.canSend)
    }

    func testShouldShowAFailedPreflightOnlyForItsOwnTransfer() {
        let vm = makeTransferViewModel()
        vm.applyPlatformTransferQuoteFailure("no connection", for: request())
        XCTAssertEqual(vm.platformTransferQuoteError, "no connection")
        XCTAssertFalse(vm.canSend)
        vm.amountString = "0.002"
        XCTAssertNil(vm.platformTransferQuoteError)
        // A later answer clears it.
        vm.amountString = "0.001"
        vm.applyPlatformTransferQuote(
            PlatformTransferQuote(request: request(), canTransfer: true, feeReserve: 9))
        XCTAssertNil(vm.platformTransferQuoteError)
        XCTAssertTrue(vm.canSend)
    }

    func testShouldTreatAFeeAboveTheLimitAsNothingSentOnlyWhenRustClassedItSo() {
        let notSent = PlatformWalletError.addressFeeAboveLimit(
            feeCredits: 20, maxFeeCredits: 10,
            payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))
        XCTAssertTrue(SendViewModel.isFeeAboveLimitWithNothingSent(notSent))
        XCTAssertTrue(PlatformRefusalText.describe(notSent).hasSuffix("Nothing was sent."))

        let unclassed = PlatformWalletError.addressFeeAboveLimit(feeCredits: 20, maxFeeCredits: 10)
        XCTAssertFalse(SendViewModel.isFeeAboveLimitWithNothingSent(unclassed))
        XCTAssertFalse(
            SendViewModel.isFeeAboveLimitWithNothingSent(PlatformWalletError.invalidParameter("x")))
    }

    // MARK: - Platform → Shielded

    private func shieldQuote(
        canShield: Bool = true, max: UInt64 = 1_000_000_000, reason: String? = nil
    ) -> PlatformShieldQuote {
        PlatformShieldQuote(
            paymentAccount: SendViewModel.platformShieldPaymentAccount,
            canShield: canShield,
            feeReserveCredits: 3_000_000,
            maxShieldableCredits: max,
            reason: reason)
    }

    func testShouldShowTheShieldPreflightsFeeReserveAsTheFee() {
        let vm = makeShieldViewModel(amount: "0.001")
        XCTAssertEqual(vm.detectedFlow, .platformToShielded)
        XCTAssertNil(vm.estimatedFee)
        vm.applyPlatformShieldQuote(shieldQuote())
        XCTAssertEqual(vm.estimatedFee, 3_000_000)
        XCTAssertNil(vm.platformShieldRefusal)
        XCTAssertTrue(vm.canSend)
    }

    func testShouldBlockAShieldAboveTheMaximumAndNameTheMaximum() {
        let vm = makeShieldViewModel(amount: "0.02")
        vm.applyPlatformShieldQuote(shieldQuote(max: 1_000_000_000))
        XCTAssertFalse(vm.canSend)
        XCTAssertEqual(vm.platformShieldRefusal?.contains("0.01 DASH"), true)
        vm.amountString = "0.01"
        XCTAssertNil(vm.platformShieldRefusal)
        XCTAssertTrue(vm.canSend)
    }

    func testShouldBlockAShieldWithRustsReasonWhenTheAccountCannotShield() {
        let vm = makeShieldViewModel(amount: "0.001")
        vm.applyPlatformShieldQuote(shieldQuote(canShield: false, max: 0, reason: "fragmented"))
        XCTAssertFalse(vm.canSend)
        XCTAssertNil(vm.estimatedFee)
        XCTAssertEqual(vm.platformShieldRefusal, "fragmented")
    }

    func testShouldRefuseAShieldAmountByThePreflightAlone() {
        let quote = shieldQuote(max: 100)
        XCTAssertNil(quote.refusal(forAmount: 100))
        XCTAssertNotNil(quote.refusal(forAmount: 101))
        XCTAssertEqual(
            shieldQuote(canShield: false, max: 0, reason: "why").refusal(forAmount: 1), "why")
    }
}
