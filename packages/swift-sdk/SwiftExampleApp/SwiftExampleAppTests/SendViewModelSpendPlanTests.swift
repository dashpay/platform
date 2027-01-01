import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

extension ShieldedSpendPlan {
    static func sample(
        _ request: ShieldedSpendRequest, everything: UInt64 = 850_000_000, fee: UInt64 = 150_000_000,
        digest: UInt8 = 5
    ) -> ShieldedSpendPlan {
        let amount: UInt64
        if case .exact(let credits) = request.amount { amount = credits } else { amount = everything }
        let kind: ShieldedSpendKind = switch request.spend {
        case .transfer: .transfer
        case .unshield: .unshield
        case .withdrawal: .withdrawal
        }
        let (total, overflow) = amount.addingReportingOverflow(fee)
        return ShieldedSpendPlan(
            kind: kind, coreFeePerByte: kind == .withdrawal ? WithdrawalFees.defaultCoreFeePerByte : 0,
            amount: amount, recipientAmount: amount, fee: fee, totalInput: overflow ? .max : total,
            totalDebited: overflow ? .max : total, noteCount: 1, digest: Data(repeating: digest, count: 32),
            nullifiers: [Data(repeating: 6, count: 32)])
    }
}

extension SendViewModel {
    /// Plans the spend the form describes, as the screen does after each edit.
    func planSample() async {
        await planShieldedSpend { .sample($0) }
    }
}

/// A shielded spend from the Send form goes only against the plan the wallet
/// made for exactly what the form says, and the user saw (TEST_PLAN SH-36).
@MainActor
final class SendViewModelSpendPlanTests: XCTestCase {
    private let network = Network.testnet
    private let coreAddress = "yX6nLg4fVSdkecziwJmkeLrVLqDUivHmnh"

    private func shieldedAddress(_ byte: UInt8 = 0x42) -> String {
        DashAddress.encodeOrchard(rawBytes: Data(repeating: byte, count: 43), network: network)!
    }

    private func makeForm(to recipient: String? = nil, amount: String = "0.001") -> SendViewModel {
        let form = SendViewModel(network: network)
        form.recipientAddress = recipient ?? shieldedAddress()
        form.reconcileSource(available: [.shielded, .platform, .core])
        form.selectSource(.shielded)
        form.amountString = amount
        return form
    }

    func testShouldSendAShieldedSpendOnlyOnceItIsPlanned() async {
        let form = makeForm()
        XCTAssertEqual(form.detectedFlow, .shieldedToShielded)
        XCTAssertFalse(form.canSend)
        await form.planSample()
        XCTAssertEqual(form.activeShieldedSpendPlan?.amount, 100_000_000)
        XCTAssertTrue(form.canSend)
    }

    func testShouldPlanAWithdrawalForTheAddressItPays() async {
        let form = makeForm(to: " \(coreAddress)\n")
        XCTAssertEqual(
            form.shieldedSpendRequest,
            ShieldedSpendRequest(spend: .withdrawal(toCoreAddress: coreAddress), amount: .exact(100_000_000)))
    }

    /// A plan does not name the recipient of a transfer, so another one keeps it.
    /// Another amount or another way of spending does not.
    func testShouldDropThePlanWithWhatItWasFor() async {
        let form = makeForm()
        await form.planSample()
        form.recipientAddress = shieldedAddress(0x43)
        XCTAssertTrue(form.canSend)
        form.amountString = "0.002"
        XCTAssertNil(form.activeShieldedSpendPlan)
        XCTAssertFalse(form.canSend)
        form.amountString = "0.001"
        XCTAssertTrue(form.canSend, "the plan speaks for this amount again")
        form.recipientAddress = coreAddress
        XCTAssertEqual(form.detectedFlow, .shieldedToCore)
        XCTAssertFalse(form.canSend)
    }

    func testShouldNotPlanAPaymentThatSpendsNoNotes() async {
        let form = makeForm()
        form.selectSource(.core)
        XCTAssertNil(form.shieldedSpendRequest)
        await form.planShieldedSpend { _ in XCTFail("nothing to plan"); throw CancellationError() }
    }

    func testShouldSayWhyThereIsNoPlanAndKeepSendOff() async {
        let form = makeForm()
        await form.planShieldedSpend { _ in throw PlatformWalletError.shieldedSpendTooManyNotes("too many") }
        XCTAssertTrue(form.shieldedSpendPlanProblem?.contains("too many") == true)
        XCTAssertFalse(form.canSend)
        form.amountString = "0.002"
        XCTAssertNil(form.shieldedSpendPlanProblem, "it was about another amount")
        await form.planSample()
        XCTAssertNil(form.shieldedSpendPlanProblem)
    }

    func testShouldDropAPlanThatArrivesAfterAnEdit() async {
        let form = makeForm()
        await form.planShieldedSpend { request in
            form.amountString = "0.5"
            return .sample(request)
        }
        XCTAssertNil(form.shieldedSpendQuote)
        XCTAssertFalse(form.isPlanningShieldedSpend)
    }

    // MARK: - Everything

    func testShouldFillInAndSendEverythingTheNotesAllow() async {
        let form = makeForm(amount: "")
        await form.planEverythingShielded { request in
            XCTAssertEqual(request.amount, .sweepAll)
            return .sample(request)
        }
        XCTAssertEqual(form.amountString, "0.0085")
        XCTAssertEqual(form.shieldedSpendRequest?.amount, .sweepAll)
        XCTAssertEqual(form.activeShieldedSpendPlan?.amount, 850_000_000)
        XCTAssertTrue(form.canSend)

        // An edit makes it an amount like any other, which needs its own plan
        form.amountString = "0.008"
        XCTAssertFalse(form.canSend)
        form.amountString = "0.0085"
        XCTAssertEqual(form.shieldedSpendRequest?.amount, .exact(850_000_000))
        XCTAssertFalse(form.canSend)
    }

    func testShouldSayWhyNotEverythingCanBeSentWithoutAnAmount() async {
        let form = makeForm(amount: "")
        await form.planEverythingShielded { _ in throw PlatformWalletError.walletOperation("no notes") }
        XCTAssertTrue(form.shieldedSpendPlanProblem?.contains("no notes") == true)
        XCTAssertEqual(form.amountString, "")
    }

    // MARK: - The tap

    func testShouldSpendOnlyAgainstThePlanThatWasTapped() async throws {
        let form = makeForm()
        await form.planSample()
        let tapped = form.activeShieldedSpendPlan
        XCTAssertNotNil(form.planToSend(tappedPlan: tapped))
        XCTAssertNil(form.planToSend(tappedPlan: nil))
        await form.planShieldedSpend { .sample($0, fee: 300_000_000, digest: 9) }
        XCTAssertNil(form.planToSend(tappedPlan: tapped), "the fee on screen is another one now")
    }

    /// Code 77 is a refusal with nothing sent. Without that class it is a payment
    /// failure like any other, and holds the form.
    func testShouldTellAChangedPlanFromAPaymentThatMayHaveLeft() {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        XCTAssertTrue(ShieldedPlanChange.isRefusal(PlatformWalletError.shieldedPlanChanged("x", payment: notSent)))
        XCTAssertFalse(ShieldedPlanChange.isRefusal(PlatformWalletError.shieldedPlanChanged("x")))
        XCTAssertFalse(ShieldedPlanChange.isRefusal(
            PlatformWalletError.shieldedPlanChanged("x", payment: .maybeSent)))
        XCTAssertFalse(ShieldedPlanChange.isRefusal(PlatformWalletError.walletOperation("x", payment: notSent)))
    }
}

/// Shielding Platform or identity credits straight to someone else
/// (TEST_PLAN SH-35).
@MainActor
final class SendViewModelShieldRecipientTests: XCTestCase {
    private let raw43 = Data(repeating: 0x42, count: 43)

    private func makeForm(from source: FundSource) -> SendViewModel {
        let form = SendViewModel(network: .testnet)
        form.recipientAddress = DashAddress.encodeOrchard(rawBytes: raw43, network: .testnet)!
        form.reconcileSource(available: [.shielded, .platform, .core, .identity])
        form.selectSource(source)
        form.amountString = "0.001"
        return form
    }

    func testShouldSayThatAShieldPaysSomeoneElseOnlyOnTheWalletsWord() {
        for source in [FundSource.platform, .identity] {
            let form = makeForm(from: source)
            XCTAssertFalse(form.shieldsToSomeoneElse, "not asked yet")
            form.applyShieldRecipient(raw43, isOwn: nil)
            XCTAssertFalse(form.shieldsToSomeoneElse, "the wallet could not say")
            form.applyShieldRecipient(raw43, isOwn: true)
            XCTAssertFalse(form.shieldsToSomeoneElse)
            XCTAssertFalse(form.carriesMemo, "the shield into this wallet takes none")
            form.applyShieldRecipient(raw43, isOwn: false)
            XCTAssertTrue(form.shieldsToSomeoneElse)
            XCTAssertTrue(form.carriesMemo)
            form.recipientAddress = DashAddress.encodeOrchard(
                rawBytes: Data(repeating: 0x43, count: 43), network: .testnet)!
            XCTAssertFalse(form.shieldsToSomeoneElse, "that was said of another address")
        }
    }

    /// The shield into this wallet takes no address, so a fresh one that is typed
    /// is not the one credited, and the form says so.
    func testShouldSayThatAFreshOwnAddressIsNotTheOneCredited() {
        for source in [FundSource.platform, .identity] {
            let form = makeForm(from: source)
            form.applyShieldRecipient(raw43, isOwn: true, isDefault: true)
            XCTAssertFalse(form.shieldsToDefaultInstead)
            form.applyShieldRecipient(raw43, isOwn: true, isDefault: false)
            XCTAssertTrue(form.shieldsToDefaultInstead)
            form.applyShieldRecipient(raw43, isOwn: false)
            XCTAssertFalse(form.shieldsToDefaultInstead)
        }
        let transfer = makeForm(from: .shielded)
        transfer.applyShieldRecipient(raw43, isOwn: true, isDefault: false)
        XCTAssertFalse(transfer.shieldsToDefaultInstead, "a transfer pays the typed address")
    }

    func testShouldLeaveOtherRoutesToAShieldedAddressAsTheyAre() {
        for source in [FundSource.shielded, .core] {
            let form = makeForm(from: source)
            form.applyShieldRecipient(raw43, isOwn: false)
            XCTAssertFalse(form.shieldsToSomeoneElse)
            XCTAssertEqual(form.carriesMemo, source == .shielded)
        }
    }

    func testShouldKeepSendOffForAMemoThatIsTooLong() {
        let form = makeForm(from: .platform)
        form.applyPlatformShieldQuote(PlatformShieldQuote(
            paymentAccount: SendViewModel.platformShieldPaymentAccount, canShield: true, feeReserveCredits: 1,
            maxShieldableCredits: .max))
        form.memoText = String(repeating: "x", count: SendViewModel.memoByteLimit + 1)
        XCTAssertTrue(form.canSend, "a shield into this wallet sends no memo")
        form.applyShieldRecipient(raw43, isOwn: false)
        XCTAssertFalse(form.canSend)
        form.memoText = "hi"
        XCTAssertTrue(form.canSend)
    }

    func testShouldPaySomeoneElseOnlyAfterTheFormSaidSo() {
        let form = makeForm(from: .platform)
        XCTAssertNil(form.shieldRecipientRefusal(.ownWallet))
        XCTAssertEqual(form.shieldRecipientRefusal(.notKnown), SendViewModel.shieldRecipientNotKnownMessage)
        XCTAssertEqual(
            form.shieldRecipientRefusal(.someoneElse(raw43)), SendViewModel.shieldsToSomeoneElseMessage)
        XCTAssertTrue(form.shieldsToSomeoneElse, "now it does")
        XCTAssertNil(form.shieldRecipientRefusal(.someoneElse(raw43)))
    }

    func testShouldReadTheRecipientFromTheWalletsAnswer() {
        XCTAssertEqual(SendViewModel.ShieldRecipient(raw43: raw43, isOwn: true), .ownWallet)
        XCTAssertEqual(SendViewModel.ShieldRecipient(raw43: raw43, isOwn: false), .someoneElse(raw43))
        XCTAssertEqual(SendViewModel.ShieldRecipient(raw43: raw43, isOwn: nil), .notKnown)
    }
}
