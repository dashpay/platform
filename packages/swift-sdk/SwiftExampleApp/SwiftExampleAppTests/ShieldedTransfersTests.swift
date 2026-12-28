import SwiftDashSDK
import SwiftData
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
    private let record = ShieldedTransferRecord(
        credits: 200_000_000, recipient: "bob", address: "tdash1x",
        startedAt: Date(timeIntervalSince1970: 1_800_000_000))
    private var directory: URL!

    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appending(path: "ShieldedTransfersTests-\(UUID())")
    }

    override func tearDown() async throws { try? FileManager.default.removeItem(at: directory) }

    /// The app as it is after a start: it knows what is in the files alone.
    private func started() -> ShieldedTransfers { ShieldedTransfers(directory: directory) }

    private func error(_ payment: PlatformPaymentClass?) -> Error {
        PlatformWalletError.walletOperation("x", payment: payment)
    }

    /// Runs a transfer as the form does. It throws `error`, or goes through.
    private func send(_ transfers: ShieldedTransfers, throwing error: Error? = nil) async {
        _ = try? await transfers.run(record, from: walletId) { if let error { throw error } }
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
            XCTAssertEqual(transfers.heldTransfer(of: walletId)?.title, record.title, "the one to check before a release")
            XCTAssertTrue(openForm(transfers, of: otherWallet).canSend, "only the wallet that paid")

            var ran = false
            let started = try? await transfers.run(record, from: walletId) { ran = true }
            XCTAssertEqual(started, false)
            XCTAssertFalse(ran, "also where a tap gets past the button")

            transfers.release(walletId)
            XCTAssertTrue(reopened.canSend, "only the user's release ends it")
            XCTAssertNil(transfers.heldTransfer(of: walletId))
        }
    }

    func testShouldHoldOnlyTheShieldedTransfer() async {
        let transfers = ShieldedTransfers()
        await send(transfers, throwing: error(.maybeSent))
        let form = openForm(transfers, of: walletId)
        XCTAssertTrue(form.isShieldedTransferHeld, "the form says why")
        form.selectSource(.platform)
        XCTAssertFalse(form.isShieldedTransferHeld)
        form.applyPlatformShieldQuote(PlatformShieldQuote(
            paymentAccount: SendViewModel.platformShieldPaymentAccount, canShield: true,
            feeReserveCredits: 3_000_000, maxShieldableCredits: 1_000_000_000, reason: nil))
        XCTAssertTrue(form.canSend)
        form.recipientAddress = ""
        XCTAssertFalse(form.isShieldedTransferHeld)
    }

    /// The notes of the transfer may be all there were. The form then has no shielded
    /// source, and so no shielded route, but it is where the user releases the hold.
    func testShouldShowTheHoldOnEveryFormOfTheWallet() async {
        let transfers = ShieldedTransfers()
        XCTAssertFalse(openForm(transfers, of: walletId).showsShieldedTransfer)
        await send(transfers, throwing: error(.maybeSent))

        let form = openForm(transfers, of: walletId)
        form.reconcileSource(available: [])
        XCTAssertNil(form.detectedFlow)
        XCTAssertTrue(form.showsShieldedTransfer)
        form.recipientAddress = ""
        XCTAssertTrue(form.showsShieldedTransfer)
        XCTAssertFalse(openForm(transfers, of: otherWallet).showsShieldedTransfer)

        transfers.release(walletId)
        XCTAssertFalse(form.showsShieldedTransfer)
    }

    /// One that runs is only in the way of another one.
    func testShouldShowARunningTransferOnlyWhereItKeepsSendOff() async {
        let transfers = ShieldedTransfers()
        _ = try? await transfers.run(record, from: walletId) {
            let form = openForm(transfers, of: walletId)
            XCTAssertTrue(form.showsShieldedTransfer)
            form.selectSource(.platform)
            XCTAssertFalse(form.showsShieldedTransfer)
        }
    }

    func testShouldRunOneTransferOfAWalletAtATime() async {
        let transfers = ShieldedTransfers()
        let started = try? await transfers.run(record, from: walletId) {
            XCTAssertTrue(transfers.isRunning(walletId))
            XCTAssertFalse(openForm(transfers, of: walletId).canSend, "on a form opened meanwhile")
            let second = try? await transfers.run(record, from: walletId) { XCTFail("a second one ran") }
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

    // MARK: - After a restart

    /// It may be paid already, and the wallet would pay it again. Only the user's
    /// confirmed release ends the hold, and it removes the record.
    func testShouldHoldAnUncertainTransferAfterARestart() async throws {
        let refused = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false, isPlatformRefusal: true)
        for payment in [PlatformPaymentClass.maybeSent, refused, nil] {
            let before = started()
            await send(before, throwing: error(payment))
            for _ in 1...2 {
                let after = started()
                let form = openForm(after, of: walletId)
                XCTAssertTrue(form.isShieldedTransferHeld)
                XCTAssertFalse(form.canSend)
                XCTAssertEqual(after.failure(of: walletId), before.failure(of: walletId), "it says the same")
                XCTAssertEqual(after.failure(of: walletId)?.releasableAfterReconciliation, true)
                XCTAssertEqual(after.heldTransfer(of: walletId), before.heldTransfer(of: walletId))
                XCTAssertEqual(after.heldTransfer(of: walletId)?.title, record.title)
                XCTAssertTrue(openForm(after, of: otherWallet).canSend, "only the wallet that paid")
                let isStarted = try await after.run(record, from: walletId) { XCTFail("a second one ran") }
                XCTAssertFalse(isStarted)
            }

            let after = started()
            after.release(walletId)
            XCTAssertTrue(openForm(after, of: walletId).canSend)
            XCTAssertTrue(openForm(started(), of: walletId).canSend, "also after another restart")
            XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), [])
        }
    }

    /// The app can be ended while the transfer runs, before anybody knows how it ends.
    func testShouldHoldATransferThatTheAppWasEndedIn() async throws {
        let isSent = try await started().run(record, from: walletId) {
            let after = started()
            XCTAssertFalse(openForm(after, of: walletId).canSend)
            XCTAssertEqual(after.failure(of: walletId)?.title, "Not confirmed")
            XCTAssertEqual(after.failure(of: walletId)?.releasableAfterReconciliation, true)
            XCTAssertEqual(after.heldTransfer(of: walletId), record)
        }
        XCTAssertTrue(isSent)
        XCTAssertTrue(openForm(started(), of: walletId).canSend, "it went through")
        await send(started(), throwing: error(notSent))
        XCTAssertTrue(openForm(started(), of: walletId).canSend, "nothing was sent")
    }

    func testShouldSendNothingThatItCannotKeep() async throws {
        // A file where the folder should be
        try Data().write(to: directory)
        let transfers = started()
        do {
            _ = try await transfers.run(record, from: walletId) { XCTFail("it ran") }
            XCTFail("it says why nothing was sent")
        } catch {
            XCTAssertNil(PaymentFailure.ofPayment(error))
            XCTAssertEqual(
                error.localizedDescription,
                "This transfer could not be recorded on this device, so nothing was sent. Try again.")
        }
        XCTAssertTrue(transfers.permitsTransfer(from: walletId))
    }

    /// The file was written for a transfer, whatever it holds now.
    func testShouldHoldOnARecordThatCannotBeRead() async throws {
        let running = started()
        await send(running, throwing: error(.maybeSent))
        let file = try XCTUnwrap(running.recordURL(of: walletId))
        try Data("{".utf8).write(to: file)

        let after = started()
        XCTAssertFalse(openForm(after, of: walletId).canSend)
        XCTAssertNil(after.heldTransfer(of: walletId))
        XCTAssertEqual(after.failure(of: walletId)?.releasableAfterReconciliation, true)
        after.release(walletId)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
        XCTAssertTrue(openForm(started(), of: walletId).canSend)
    }

    // MARK: - The record

    private func allowRemoval(_ isAllowed: Bool) throws {
        try FileManager.default.setAttributes(
            [.posixPermissions: isAllowed ? 0o700 : 0o500], ofItemAtPath: directory.path)
    }

    /// The form offers the next transfer then, so that one has to go. After a restart the
    /// record holds the wallet once more, which is the safe side.
    func testShouldNotHoldByARecordThatCouldNotBeRemoved() async throws {
        for isReleased in [true, false] {
            let transfers = started()
            if isReleased {
                await send(transfers, throwing: error(.maybeSent))
                try allowRemoval(false)
                transfers.release(walletId)
            } else {
                let isSent = try await transfers.run(record, from: walletId) { try allowRemoval(false) }
                XCTAssertTrue(isSent)
            }
            try allowRemoval(true)
            let file = try XCTUnwrap(transfers.recordURL(of: walletId))
            XCTAssertTrue(FileManager.default.fileExists(atPath: file.path), "the removal failed")
            XCTAssertFalse(openForm(started(), of: walletId).canSend, "after a restart")

            XCTAssertTrue(openForm(transfers, of: walletId).canSend)
            var ran = false
            let isSent = try await transfers.run(record, from: walletId) {
                ran = true
                XCTAssertFalse(openForm(started(), of: walletId).canSend, "it is kept as any other")
            }
            XCTAssertTrue(isSent)
            XCTAssertTrue(ran)
            XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
        }
    }

    /// The record names who was paid, and how much.
    func testShouldKeepNoRecordOfADeletedWallet() async throws {
        let transfers = started()
        await send(transfers, throwing: error(.maybeSent))
        try transfers.forget(otherWallet)
        XCTAssertNotNil(transfers.failure(of: walletId))
        try transfers.forget(walletId)
        XCTAssertNil(transfers.failure(of: walletId))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), [])

        await send(transfers, throwing: error(.maybeSent))
        try allowRemoval(false)
        XCTAssertThrowsError(try transfers.forget(walletId), "the deletion logs it")
        try allowRemoval(true)
    }

    /// Its confirmation said that the transfer may still execute. How it ends is not kept
    /// for a wallet that is gone, and does not touch a transfer of the wallet added again.
    func testShouldKeepNoRecordOfAWalletDeletedMeanwhile() async throws {
        let transfers = started()
        let file = try XCTUnwrap(transfers.recordURL(of: walletId))
        for end in [nil, error(notSent), error(.maybeSent)] as [Error?] {
            _ = try? await transfers.run(record, from: walletId) {
                try transfers.forget(walletId)
                if let end { throw end }
            }
            XCTAssertTrue(transfers.permitsTransfer(from: walletId))
            XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))

            let (gate, opener) = AsyncStream.makeStream(of: Void.self)
            let first = Task {
                _ = try? await transfers.run(record, from: walletId) {
                    for await _ in gate {}
                    if let end { throw end }
                }
            }
            while !transfers.isRunning(walletId) { await Task.yield() }
            try transfers.forget(walletId)
            let isSent = try await transfers.run(record, from: walletId) {
                opener.finish()
                await first.value
                XCTAssertTrue(transfers.isRunning(walletId))
                XCTAssertTrue(FileManager.default.fileExists(atPath: file.path))
            }
            XCTAssertTrue(isSent)
        }
    }

    /// The hold goes by the wallet's id alone. No other network has a wallet of that id
    /// that could release it: the store keeps one row for an id, whatever its network.
    func testShouldKnowOneWalletByAnIdOnWhateverNetwork() throws {
        let context = ModelContext(try DashModelContainer.createInMemory())
        for network in [Network.devnet, .testnet] {
            context.insert(PersistentWallet(walletId: walletId, network: network))
            try context.save()
        }
        XCTAssertEqual(try context.fetchCount(FetchDescriptor<PersistentWallet>()), 1)
    }
}
