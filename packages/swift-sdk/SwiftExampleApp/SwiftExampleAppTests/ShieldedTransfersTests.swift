import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The Send form's shielded transfer: one that runs, or that may have gone
/// through, is remembered outside the form, so that no form opened later, from
/// the wallet or from a contact, offers a plain second one.
@MainActor
final class ShieldedTransfersTests: XCTestCase {
    private let walletId = Data(repeating: 1, count: 32)
    private let otherWallet = Data(repeating: 2, count: 32)
    private let network = Network.testnet
    private let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: true)

    private func error(_ payment: PlatformPaymentClass?) -> Error {
        PlatformWalletError.walletOperation("x", payment: payment)
    }

    /// Runs a transfer as the form does. It throws `error`, or goes through.
    private func send(_ transfers: ShieldedTransfers, throwing error: Error? = nil) async {
        _ = try? await transfers.run("1 DASH to bob", from: walletId) { if let error { throw error } }
    }

    /// A Send form opened now for `walletId`, filled in for a shielded recipient.
    private func openForm(_ transfers: ShieldedTransfers, of walletId: Data) -> SendViewModel {
        let form = SendViewModel(network: network, walletId: walletId, shieldedTransfers: transfers)
        form.recipientAddress = DashAddress.encodeOrchard(
            rawBytes: Data(repeating: 0x42, count: 43), network: network) ?? ""
        form.amountString = "0.001"
        form.reconcileSource(available: [.shielded, .platform])
        return form
    }

    func testShouldHoldAnUncertainTransferOnAFormOpenedLater() async {
        for payment in [PlatformPaymentClass.maybeSent, nil] {
            let transfers = ShieldedTransfers()
            XCTAssertTrue(openForm(transfers, of: walletId).canSend)
            await send(transfers, throwing: error(payment))

            let reopened = openForm(transfers, of: walletId)
            XCTAssertEqual(reopened.detectedFlow, .shieldedToShielded)
            XCTAssertFalse(reopened.canSend)
            XCTAssertEqual(transfers.failure(of: walletId)?.releasableAfterReconciliation, true)
            XCTAssertEqual(transfers.heldPayment(of: walletId), "1 DASH to bob", "the one to check before a release")
            XCTAssertTrue(openForm(transfers, of: otherWallet).canSend, "only the wallet that paid")

            var ran = false
            let started = try? await transfers.run("1 DASH to bob", from: walletId) { ran = true }
            XCTAssertEqual(started, false)
            XCTAssertFalse(ran, "also where a tap gets past the button")

            transfers.release(walletId)
            XCTAssertTrue(reopened.canSend, "only the user's release ends it")
            XCTAssertNil(transfers.heldPayment(of: walletId))
        }
    }

    func testShouldHoldOnlyTheShieldedTransfer() async {
        let transfers = ShieldedTransfers()
        await send(transfers, throwing: error(.maybeSent))
        let form = openForm(transfers, of: walletId)
        XCTAssertTrue(form.isShieldedTransferHeld, "the form says why")
        form.selectSource(.platform)
        XCTAssertFalse(form.isShieldedTransferHeld)
        form.recipientAddress = ""
        XCTAssertFalse(form.isShieldedTransferHeld)
    }

    func testShouldRunOneTransferOfAWalletAtATime() async {
        let transfers = ShieldedTransfers()
        let started = try? await transfers.run("1 DASH to bob", from: walletId) {
            XCTAssertTrue(transfers.isRunning(walletId))
            XCTAssertFalse(openForm(transfers, of: walletId).canSend, "on a form opened meanwhile")
            let second = try? await transfers.run("1 DASH to bob", from: walletId) { XCTFail("a second one ran") }
            XCTAssertEqual(second, false)
        }
        XCTAssertEqual(started, true)
        XCTAssertTrue(transfers.permitsTransfer(from: walletId))
        XCTAssertNil(transfers.failure(of: walletId))
    }

    func testShouldNotHoldATransferThatSentNothing() async {
        let transfers = ShieldedTransfers()
        for failure in [error(notSent), CocoaError(.fileNoSuchFile)] as [Error] {
            await send(transfers, throwing: failure)
            XCTAssertNil(transfers.failure(of: walletId))
            XCTAssertTrue(openForm(transfers, of: walletId).canSend)
        }
    }
}
