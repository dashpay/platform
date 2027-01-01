import DashSDKFFI
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// The private key exchanges of an identity as the screen shows them
/// (TEST_PLAN DP-58), and the send of one (DP-59).
@MainActor
final class PrivateKeyExchangesTests: XCTestCase {
    private let alice = Data(repeating: 1, count: 32)
    private let bob = Data(repeating: 2, count: 32)
    private let carol = Data(repeating: 3, count: 32)

    private struct Offline: Error {}

    private func synced(
        _ disposition: Int32 = KEY_EXCHANGE_READ_COMPLETE, locked: Bool = false
    ) throws -> KeyExchangeSyncResult {
        var report = KeyExchangeSyncReportFFI()
        report.exchanges_opened = 1
        report.entries_read = 4
        report.wrapping_key_unavailable = locked
        report.disposition = UInt8(disposition)
        return try KeyExchangeSyncResult(ffi: report)
    }

    /// Under the keys and in the bucket that `result` names.
    private func exchange(
        with counterparty: Data, sent: Bool, position: UInt64 = 1, recipientKeyId: UInt32 = 4
    ) -> KeyExchange {
        var row = KeyExchangeFFI()
        withUnsafeMutableBytes(of: &row.counterparty_id) { $0.copyBytes(from: counterparty) }
        row.initiated_by_owner = sent
        row.block_height = 7
        row.bucket = 2
        row.initiator_key_id = 3
        row.recipient_key_id = recipientKeyId
        row.position = position
        return KeyExchange(ffi: row)
    }

    private func result(proved: Bool) -> KeyExchangeSendResult {
        var sent = KeyExchangeSentFFI()
        sent.proved = proved
        sent.bucket = 2
        sent.initiator_key_id = 3
        sent.recipient_key_id = 4
        return KeyExchangeSendResult(ffi: sent)
    }

    // MARK: - Reading

    func testShouldShowWhatTheWalletKeepsAfterARead() async throws {
        let model = PrivateKeyExchanges()
        XCTAssertEqual(model.state(of: alice).read, .notRead)
        let (found, row) = (try synced(), exchange(with: bob, sent: false))
        await model.read(alice, sync: { found }, list: { [row] })
        XCTAssertEqual(model.state(of: alice).read, .read(found))
        XCTAssertEqual(model.state(of: alice).exchanges, [row])
        XCTAssertEqual(model.state(of: bob).read, .notRead, "of another identity nothing is known")
    }

    func testShouldKeepTheListWhenAReadFails() async throws {
        let model = PrivateKeyExchanges()
        let row = exchange(with: bob, sent: true)
        model.list(alice) { [row] }
        await model.read(alice, sync: { throw Offline() }, list: { XCTFail("nothing new"); return [] })
        guard case .failed = model.state(of: alice).read else { return XCTFail("\(model.state(of: alice).read)") }
        XCTAssertEqual(model.state(of: alice).exchanges, [row])
    }

    func testShouldSayWhetherSomeAreMissing() throws {
        func text(_ result: KeyExchangeSyncResult) -> String { PrivateKeyExchanges.Read.read(result).text }
        XCTAssertTrue(text(try synced()).contains("Everything was read"))
        XCTAssertTrue(text(try synced(KEY_EXCHANGE_READ_AGAIN)).contains("Read again"))
        XCTAssertTrue(text(try synced(KEY_EXCHANGE_READ_BLOCKED)).contains("cannot be read right now"))
        XCTAssertTrue(text(try synced(KEY_EXCHANGE_READ_BLOCKED, locked: true)).contains("locked"))
    }

    // MARK: - Sending

    func testShouldSendOnceAndListIt() async {
        let model = PrivateKeyExchanges()
        let (row, proved) = (exchange(with: bob, sent: true), result(proved: true))
        await model.send(from: alice, to: bob, {
            XCTAssertFalse(model.state(of: self.alice).maySend(to: self.carol), "one at a time")
            return proved
        }, list: { [row] })
        XCTAssertEqual(model.state(of: alice).send, .init(recipientId: bob, ending: .proved))
        XCTAssertEqual(model.state(of: alice).exchanges, [row])
    }

    /// It was paid for. Until a read finds it, another one to the same identity
    /// would be paid too.
    func testShouldNotSendAgainBeforeItWasReadBack() async throws {
        let model = PrivateKeyExchanges()
        let unproved = result(proved: false)
        await model.send(from: alice, to: bob, { unproved }, list: { [] })
        XCTAssertFalse(model.state(of: alice).maySend(to: bob))
        XCTAssertTrue(model.state(of: alice).maySend(to: carol))
        model.release(from: alice, to: bob)
        XCTAssertFalse(model.state(of: alice).maySend(to: bob), "the payment is no question, so nothing to release")
        await model.send(from: alice, to: bob, { XCTFail("sent again"); return unproved }, list: { [] })

        let (found, row) = (try synced(), exchange(with: bob, sent: true))
        await model.read(alice, sync: { found }, list: { [row] })
        XCTAssertTrue(model.state(of: alice).maySend(to: bob), "the wallet refuses a second one by itself")
        XCTAssertEqual(model.state(of: alice).send?.ending, .proved)
    }

    /// The recipient changed its key, so there is an older exchange with it. That
    /// one does not stand for the one that was just paid for.
    func testShouldNotTakeAnOlderExchangeForTheOnePaidFor() async throws {
        let model = PrivateKeyExchanges()
        let unproved = result(proved: false)
        let underOldKey = exchange(with: bob, sent: true, position: 1, recipientKeyId: 9)
        let listedBefore = exchange(with: bob, sent: true, position: 5)
        let received = exchange(with: bob, sent: false, position: 6)
        let older = [received, listedBefore, underOldKey]
        await model.send(from: alice, to: bob, { unproved }, list: { older })
        XCTAssertFalse(model.state(of: alice).maySend(to: bob))
        let found = try synced()
        await model.read(alice, sync: { found }, list: { older })
        XCTAssertFalse(model.state(of: alice).maySend(to: bob), "nothing new is listed")
        let paidFor = exchange(with: bob, sent: true, position: 7)
        await model.read(alice, sync: { found }, list: { [paidFor] + older })
        XCTAssertTrue(model.state(of: alice).maySend(to: bob))
    }

    /// A payment that may have left is released by the user alone, whatever is
    /// listed, and stays in reach after a send to somebody else.
    func testShouldKeepEveryHoldInReach() async {
        let model = PrivateKeyExchanges()
        let (row, proved) = (exchange(with: bob, sent: true), result(proved: true))
        await model.send(
            from: alice, to: bob,
            { throw PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent) }, list: { [] })
        XCTAssertEqual(model.state(of: alice).otherHolds, [], "it is the last send, which is shown")
        await model.send(from: alice, to: carol, { proved }, list: { [row] })
        XCTAssertEqual(model.state(of: alice).otherHolds.map(\.recipientId), [bob])
        model.release(from: alice, to: bob)
        XCTAssertEqual(model.state(of: alice).otherHolds, [])
        XCTAssertEqual(model.state(of: alice).send?.recipientId, carol)
    }

    func testShouldSayThatThereIsNoneOnlyAfterACompleteRead() async throws {
        for (disposition, locked, isEmpty) in [
            (KEY_EXCHANGE_READ_COMPLETE, false, true), (KEY_EXCHANGE_READ_COMPLETE, true, false),
            (KEY_EXCHANGE_READ_AGAIN, false, false), (KEY_EXCHANGE_READ_BLOCKED, false, false),
        ] {
            let model = PrivateKeyExchanges()
            XCTAssertFalse(model.state(of: alice).isKnownEmpty)
            let found = try synced(disposition, locked: locked)
            await model.read(alice, sync: { found }, list: { [] })
            XCTAssertEqual(model.state(of: alice).isKnownEmpty, isEmpty)
        }
    }

    func testShouldKeepTheResultOfAReadWhenTheListFails() async throws {
        let model = PrivateKeyExchanges()
        let found = try synced()
        await model.read(alice, sync: { found }, list: { throw Offline() })
        XCTAssertEqual(model.state(of: alice).read, .read(found))
        XCTAssertNotNil(model.state(of: alice).listProblem)
        model.list(alice) { [] }
        XCTAssertNil(model.state(of: alice).listProblem)
    }

    func testShouldHoldARecipientOnlyAfterASendThatMayHaveLeft() async {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        for (error, holds) in [
            (PlatformWalletError.keyExchangeAlreadyEstablished("x", payment: notSent), false),
            (.keyExchangeNoShieldedFunds("x", payment: notSent), false),
            (.shieldedSpendUnconfirmed("x", payment: .maybeSent), true),
        ] {
            let model = PrivateKeyExchanges()
            await model.send(from: alice, to: bob, { throw error }, list: { [] })
            XCTAssertEqual(model.state(of: alice).maySend(to: bob), !holds, "\(error)")
            guard case .failed(let failure)? = model.state(of: alice).send?.ending else { return XCTFail() }
            XCTAssertEqual(failure.message.contains("Nothing was sent"), !holds)
            model.release(from: alice, to: bob)
            XCTAssertTrue(model.state(of: alice).maySend(to: bob))
        }
    }
}
