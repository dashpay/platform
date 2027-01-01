import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What a Send form makes of the hold the wallet reports after a shielded transfer of
/// unknown outcome (`ShieldedTransferHolds`): it shows it, and keeps Send off for a
/// shielded transfer. It decides nothing else: the wallet refuses.
@MainActor
final class SendShieldedTransferHoldTests: XCTestCase {
    private let walletId = Data(repeating: 1, count: 32)
    private let otherWallet = Data(repeating: 2, count: 32)
    private let network = Network.testnet
    private let recipient = Data(repeating: 0x42, count: 43)

    private var held: ShieldedTransferHold {
        ShieldedTransferHold(
            transfers: [
                UnresolvedShieldedTransfer(
                    accountIndex: 0, activityId: Data(repeating: 7, count: 32), recipient: recipient,
                    amount: 200_000_000, fee: nil, startedAtMs: nil, rebroadcasts: 0),
            ], unreadable: false)
    }

    private let nothing = ShieldedTransferHold(transfers: [], unreadable: false)

    /// A Send form opened now for `walletId`, filled in for a shielded recipient.
    private func openForm(_ holds: ShieldedTransferHolds, of walletId: Data) async -> SendViewModel {
        let form = SendViewModel(network: network, walletId: walletId, shieldedTransferHolds: holds)
        form.recipientAddress = DashAddress.encodeOrchard(rawBytes: recipient, network: network) ?? ""
        form.amountString = "0.001"
        form.reconcileSource(available: [.shielded, .platform])
        await form.planSample()
        return form
    }

    func testShouldKeepSendOffForAShieldedTransferWhileTheWalletReportsAHold() async {
        for reported in [held, ShieldedTransferHold(transfers: [], unreadable: true)] {
            let holds = ShieldedTransferHolds()
            let form = await openForm(holds, of: walletId)
            XCTAssertTrue(form.canSend, "nothing was read yet, and the wallet refuses by itself")
            XCTAssertFalse(form.showsShieldedTransfer)

            await holds.read(walletId) { reported }
            XCTAssertEqual(form.detectedFlow, .shieldedToShielded)
            XCTAssertTrue(form.isShieldedTransferHeld)
            XCTAssertFalse(form.canSend)
            XCTAssertTrue(form.showsShieldedTransfer)
            let opened1 = await openForm(holds, of: walletId)
            XCTAssertTrue(opened1.isShieldedTransferHeld, "on a form opened later")
            let opened2 = await openForm(holds, of: otherWallet)
            XCTAssertTrue(opened2.canSend, "only the wallet that is held")

            // A sync settled it, or the user released it: the wallet reports nothing
            await holds.read(walletId) { self.nothing }
            XCTAssertTrue(form.canSend)
            XCTAssertFalse(form.showsShieldedTransfer)
        }
    }

    /// The wallet refuses a payment into the pool only for the recipient of the
    /// transfer, and says so then. The form does not decide that: it shows the hold
    /// and leaves Send on.
    func testShouldLeaveAPaymentIntoThePoolToTheWallet() async {
        let holds = ShieldedTransferHolds()
        await holds.read(walletId) { self.held }
        let form = await openForm(holds, of: walletId)
        form.selectSource(.platform)
        XCTAssertEqual(form.detectedFlow, .platformToShielded)
        XCTAssertFalse(form.isShieldedTransferHeld)
        XCTAssertTrue(form.showsShieldedTransfer, "the form says what the wallet may refuse it for")
        form.applyPlatformShieldQuote(PlatformShieldQuote(
            paymentAccount: SendViewModel.platformShieldPaymentAccount, canShield: true,
            feeReserveCredits: 3_000_000, maxShieldableCredits: 1_000_000_000, reason: nil))
        XCTAssertTrue(form.canSend)
    }

    /// The notes of the transfer may be all there were. The form then has no shielded
    /// source, and so no shielded route, but it is where the user releases the hold.
    func testShouldShowTheHoldOnEveryFormOfTheWallet() async {
        let holds = ShieldedTransferHolds()
        await holds.read(walletId) { self.held }
        let form = await openForm(holds, of: walletId)
        form.reconcileSource(available: [])
        XCTAssertNil(form.detectedFlow)
        XCTAssertTrue(form.showsShieldedTransfer)
        form.recipientAddress = ""
        XCTAssertTrue(form.showsShieldedTransfer)
        let opened3 = await openForm(holds, of: otherWallet)
        XCTAssertFalse(opened3.showsShieldedTransfer)
    }

    /// A transfer this form sends is its own "Sending": the rows, with their release,
    /// do not stand beside it.
    func testShouldNotShowTheHoldWhileTheFormItselfSends() async {
        let holds = ShieldedTransferHolds()
        await holds.read(walletId) { self.held }
        let form = await openForm(holds, of: walletId)
        form.isSending = true
        XCTAssertFalse(form.showsShieldedTransfer)
        XCTAssertFalse(form.canSend)
    }

    /// Where the wallet could not say, Send stays on: the wallet refuses a held transfer.
    func testShouldLeaveSendOnWhereTheWalletCouldNotBeRead() async {
        let holds = ShieldedTransferHolds()
        await holds.read(walletId) { throw CocoaError(.fileReadUnknown) }
        let form = await openForm(holds, of: walletId)
        XCTAssertTrue(form.canSend)
        XCTAssertFalse(form.showsShieldedTransfer)
    }

    /// The update must not lose a hold: the file of an earlier version keeps Send off
    /// for a shielded transfer, and for nothing else, until the wallet's own hold was
    /// read (`ShieldedTransferHoldsTests`).
    func testShouldKeepSendOffByTheFileOfAnEarlierVersion() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(
            path: "SendShieldedTransferHoldTests-\(UUID())")
        defer { try? FileManager.default.removeItem(at: folder) }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data("{".utf8).write(to: folder.appending(path: walletId.toHexString()))
        let holds = ShieldedTransferHolds(earlier: EarlierShieldedTransferFiles(folder: folder))

        let form = await openForm(holds, of: walletId)
        XCTAssertTrue(form.isShieldedTransferHeld)
        XCTAssertFalse(form.canSend)
        XCTAssertTrue(form.showsShieldedTransfer)
        let opened4 = await openForm(holds, of: otherWallet)
        XCTAssertTrue(opened4.canSend)
        form.selectSource(.platform)
        XCTAssertFalse(form.isShieldedTransferHeld, "only a shielded transfer")

        form.selectSource(.shielded)
        await holds.read(walletId) { throw CocoaError(.fileReadUnknown) }
        XCTAssertFalse(form.canSend, "a read that failed is no answer")
        XCTAssertTrue(form.showsShieldedTransfer)
        // The wallet reports no open transfer: the hold ends with nothing tapped
        await holds.read(walletId) { self.nothing }
        XCTAssertTrue(form.canSend)
        XCTAssertFalse(form.showsShieldedTransfer)
    }

    /// Code 133 is the wallet's refusal with nothing sent: never "may have gone through",
    /// and never a failure without a reason. The form stays open.
    func testShouldSayThatAHeldPaymentWasNotSent() async throws {
        let refusal = PlatformWalletError.shieldedTransferUnresolved(
            "x", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))
        let failure = try XCTUnwrap(PaymentFailure.ofPayment(refusal))
        XCTAssertEqual(failure.title, "Not sent")
        XCTAssertFalse(failure.holdsSlot, "the wallet refuses again, so the form need not")
        XCTAssertTrue(failure.message.hasPrefix("Nothing was sent."), failure.message)
        XCTAssertTrue(
            failure.message.contains("An earlier shielded transfer from this wallet is not settled."),
            failure.message)
        XCTAssertTrue(
            failure.message.contains("no payment into the pool for the recipient of that transfer"),
            failure.message)
        XCTAssertFalse(failure.message.contains("may have gone through"), failure.message)

        let form = await openForm(ShieldedTransferHolds(), of: walletId)
        for flow in [SendFlow.shieldedToShielded, .coreToShielded, .platformToShielded, .identityToShielded] {
            form.applySendFailure(refusal, flow: flow)
            XCTAssertEqual(form.paymentFailure, failure)
            XCTAssertFalse(form.isHeldByPaymentFailure)
            XCTAssertFalse(form.acknowledgePaymentFailure(), "OK does not close the form")
        }
    }
}
