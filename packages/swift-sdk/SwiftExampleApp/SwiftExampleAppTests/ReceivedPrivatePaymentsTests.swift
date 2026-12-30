import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// What the app makes of the private payments an identity received, and moving
/// them to the wallet's shielded balance (TEST_PLAN DP-68, DP-69).
@MainActor
final class ReceivedPrivatePaymentsTests: XCTestCase {
    private let alice = Data(repeating: 1, count: 32)
    private let bob = Data(repeating: 2, count: 32)
    private let carol = Data(repeating: 3, count: 32)
    private let walletId = Data(repeating: 9, count: 32)

    private func note(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func payment(
        _ byte: UInt8, _ paidTo: PaidShieldedAddress, seen: TimeInterval? = nil
    ) -> ReceivedShieldedPayment {
        ReceivedShieldedPayment(
            noteCommitment: note(byte), paidTo: paidTo, credits: UInt64(byte), seenAtHeight: 77,
            firstSeen: seen.map(Date.init(timeIntervalSince1970:)), isSpent: false, needsOthersToSpend: false)
    }

    private func received(
        _ payments: [ReceivedShieldedPayment] = [], isEstablished: Bool = true, isAccountProved: Bool = true,
        isEveryContactKnown: Bool = true, movable: UInt64 = 0, unspentFromContacts: UInt64 = 0
    ) -> ReceivedShieldedPayments {
        ReceivedShieldedPayments(
            isEstablished: isEstablished, isAccountProved: isAccountProved,
            isEveryContactKnown: isEveryContactKnown, loneTransferFee: 150_000_000, movableCredits: movable,
            unspentFromContacts: unspentFromContacts, payments: payments)
    }

    private func corePayment(
        _ txid: String, at: TimeInterval, of owner: PersistentIdentity
    ) -> PersistentDashpayPayment {
        let payment = PersistentDashpayPayment(
            owner: owner, counterpartyIdentityId: bob, amountDuffs: 1, direction: .received,
            status: .confirmed, txid: txid)
        payment.createdAt = Date(timeIntervalSince1970: at)
        return payment
    }

    func testShouldListThePrivatePaymentsOfTheContactAloneAmongItsCorePaymentsNewestFirst() throws {
        let container = try DashModelContainer.createInMemory()
        let owner = PersistentIdentity(identityId: alice, network: .testnet)
        container.mainContext.insert(owner)
        let core = [corePayment("old", at: 10, of: owner), corePayment("new", at: 20, of: owner)]
        core.forEach(container.mainContext.insert)
        let list = contactPayments(
            core: core,
            received: received([
                payment(12, .ofContact(bob)),
                payment(13, .ofContact(carol), seen: 40),
                payment(14, .ofUnknownContact, seen: 40),
                payment(15, .other, seen: 40),
                payment(11, .ofContact(bob), seen: 30),
            ]),
            contactId: bob)
        XCTAssertEqual(
            list.map(\.id),
            ["private-" + note(11).toHexString(), "new", "old", "private-" + note(12).toHexString()])
    }

    func testShouldKeepTheLastAnswerWhileTheWalletIsBusyAndDropItForAFailure() {
        var read = ReceivedPaymentsRead()
        read.apply(.failure(PlatformWalletError.shieldedBalanceBusy("busy")))
        XCTAssertNotNil(read.busyText, "also before the first answer, which nothing else explains")
        read.apply(.success(received([payment(11, .other)])))
        XCTAssertNil(read.busyText)
        XCTAssertNil(read.note)
        let known = read.received
        read.apply(.failure(PlatformWalletError.shieldedBalanceBusy("busy")))
        XCTAssertTrue(read.isBusy)
        XCTAssertEqual(read.received, known)
        XCTAssertEqual(read.busyText, "The shielded store is busy. Reading again shortly.")
        read.apply(.failure(PlatformWalletError.walletOperation("no store")))
        XCTAssertFalse(read.isBusy)
        XCTAssertNil(read.busyText)
        XCTAssertNil(read.received)
        XCTAssertEqual(read.note?.hasPrefix("Private payments could not be read: "), true)
        read.apply(.failure(PlatformWalletError.shieldedBalanceBusy("busy")))
        XCTAssertNil(read.note, "it is read again, so the failure before says nothing any more")
        XCTAssertNotNil(read.busyText)
        read.apply(.success(received(isEstablished: false)))
        XCTAssertEqual(read.note, "Private payments are not known yet. A shielded sync reads them.")
    }

    /// After a restart the wallet does not know the addresses of earlier requests until
    /// they are read. Without the seed's proof it leaves a payment to one of them out
    /// altogether.
    func testShouldNotHaveEveryPaymentOfAContactWhileTheContactOfOneIsNotKnown() {
        func read(_ received: ReceivedShieldedPayments) -> ReceivedPaymentsRead {
            var read = ReceivedPaymentsRead()
            read.apply(.success(received))
            return read
        }
        for unnamed in [
            received([payment(13, .ofUnknownContact)], isEveryContactKnown: false),
            received(isAccountProved: false, isEveryContactKnown: false),
        ] {
            XCTAssertEqual(
                read(unnamed).note,
                "Private payments may be missing here: at least one arrived at an address this identity gave a "
                    + "contact, and the contact requests read so far do not say which.")
            XCTAssertTrue(read(unnamed).missesAContact)
            XCTAssertFalse(read(unnamed).hasEveryPayment)
        }
        var all = read(received(isAccountProved: false))
        XCTAssertNil(all.note)
        XCTAssertTrue(all.hasEveryPayment)
        all.apply(.failure(PlatformWalletError.shieldedBalanceBusy("busy")))
        XCTAssertFalse(all.hasEveryPayment, "what it left standing does not speak for what arrived since")
        for unknown in [ReceivedPaymentsRead(), read(received(isEstablished: false))] {
            XCTAssertFalse(unknown.hasEveryPayment)
            XCTAssertFalse(unknown.missesAContact, "no read of the requests helps")
        }
    }

    func testShouldNotGiveASumFromContactsAsAllOfItWhileAPaymentIsLeftOut() {
        func text(_ credits: UInt64, proved: Bool, known: Bool, established: Bool = true) -> String {
            PrivatePaymentTexts.fromContacts(received(
                isEstablished: established, isAccountProved: proved, isEveryContactKnown: known,
                unspentFromContacts: credits))
        }
        let sum = formatCreditsAsDash(123_000_000)
        XCTAssertEqual(text(123_000_000, proved: false, known: false), "At least \(sum)")
        XCTAssertEqual(text(0, proved: false, known: false), "Not known yet")
        XCTAssertEqual(text(123_000_000, proved: true, known: false), sum, "a listed one is counted, known or not")
        XCTAssertEqual(text(0, proved: false, known: true), formatCreditsAsDash(0))
        XCTAssertEqual(text(0, proved: true, known: true, established: false), "Not known yet")
    }

    func testShouldNameWhoseAddressAReceivedRowWasPaidToAndNothingForAnotherRow() async throws {
        var asked: [[Data]] = []
        let origins = try await privatePaymentOrigins(of: [alice: "alice", carol: "carol"], read: { identity in
            guard identity == self.alice else { throw PlatformWalletError.identityNotFound("not held") }
            return self.received([
                self.payment(11, .ofContact(self.bob)), self.payment(12, .ofContact(self.bob)),
                self.payment(13, .ofUnknownContact), self.payment(14, .other),
            ])
        }, contactName: {
            asked.append([$0, $1])
            return "Bob"
        })
        XCTAssertEqual(asked, [[alice, bob]], "once for a contact, and whose contact it is")
        func text(_ kind: Int, _ notes: UInt8...) -> String? {
            origins.origin(kindTag: kind, noteCmxs: notes.reduce(Data()) { $0 + note($1) })?.text
        }
        XCTAssertEqual(text(2, 11), "At the private address alice gave Bob")
        XCTAssertEqual(text(2, 11, 12), "At the private address alice gave Bob", "a row of several receipts")
        XCTAssertNil(text(2, 99, 11, 12), "one of them can have arrived anywhere")
        XCTAssertNil(text(2, 11, 14), "a row of receipts at two addresses names neither")
        XCTAssertEqual(
            text(2, 13),
            "At a private address alice gave a contact. The contact requests read so far do not say which.")
        XCTAssertEqual(text(2, 14), "At the private address of alice")
        XCTAssertNil(text(2, 99))
        XCTAssertNil(text(2))
        XCTAssertNil(text(3, 11), "a send's change")
    }

    func testShouldMakeTheWholeReadAgainWhenTheWalletIsBusy() async {
        do {
            _ = try await privatePaymentOrigins(
                of: [alice: "alice"], read: { _ in throw PlatformWalletError.shieldedBalanceBusy("busy") },
                contactName: { _, _ in "Bob" })
            XCTFail("a busy read gave an answer")
        } catch {}
    }

    func testShouldOfferToMoveOnlyWhatAPrivatePaymentCanMove() {
        typealias Offer = PrivateBalanceSection.Offer
        let some = ShieldedIdentityBalance.available(account: 0x4000_0002, credits: 123_000_000)
        func read(_ results: Result<ReceivedShieldedPayments, Error>...) -> ReceivedPaymentsRead {
            var read = ReceivedPaymentsRead()
            results.forEach { read.apply($0) }
            return read
        }
        let busy = PlatformWalletError.shieldedBalanceBusy("busy")
        XCTAssertEqual(Offer(balance: some, received: read(.success(received(movable: 1)))), .move(isCurrent: true))
        XCTAssertEqual(Offer(balance: some, received: read(.success(received()))), .belowFee(150_000_000))
        // Many small payments cost more than the least fee, and can come to more than it
        XCTAssertEqual(
            Offer.belowFeeText(150_000_000),
            "This cannot be moved now: the fee would take all of it. A private payment costs at least "
                + "0.0015 DASH, and more when it is made of many small ones.")
        XCTAssertEqual(Offer(balance: some, received: read()), .nothing)
        XCTAssertEqual(
            Offer(balance: some, received: read(.success(received(isAccountProved: false)))), .nothing,
            "an answer from before the proof has nothing to move, whatever arrived")
        XCTAssertEqual(
            Offer(balance: some, received: read(.success(received()), .failure(busy))), .nothing,
            "an older answer does not speak for what arrived since")
        XCTAssertEqual(
            Offer(balance: some, received: read(.success(received(movable: 1)), .failure(busy))),
            .move(isCurrent: false), "what a busy wallet left standing can be spent by now")
        XCTAssertEqual(
            Offer(balance: some, received: read(.failure(PlatformWalletError.walletOperation("no store")))),
            .notRead(PlatformWalletError.walletOperation("no store").localizedDescription))
        for unknown in [nil, .unverified, .unavailable(account: 1), .available(account: 1, credits: 0)]
            as [ShieldedIdentityBalance?] {
            XCTAssertEqual(Offer(balance: unknown, received: read(.success(received(movable: 1)))), .nothing)
        }
    }

    /// Another device with the same phrase can give a contact a new address after the
    /// requests were read to the end here.
    func testShouldOfferToReadTheRequestsWheneverAContactIsNotKnown() {
        XCTAssertEqual(ReadRequestsButton.title(for: .notRead), "Read now")
        for state in [ContactRequestReads.State.complete, .incomplete("x"), .failed("x")] {
            XCTAssertEqual(ReadRequestsButton.title(for: state), "Read again")
        }
        XCTAssertNil(ReadRequestsButton.title(for: .reading))
    }

    // MARK: - The move

    private func planned(balance: UInt64 = 1_000_000_007) throws -> PrivateBalanceMove.Planned {
        PrivateBalanceMove.Planned(
            account: 0x4000_0002, ownAddress: Data(repeating: 4, count: 43), ownAddressText: "own address",
            plan: ShieldedSpendPlan(
                kind: .transfer, coreFeePerByte: 0, amount: 850_000_000, recipientAmount: 850_000_000,
                fee: 150_000_000, totalInput: 1_000_000_000, totalDebited: 1_000_000_000, noteCount: 1,
                digest: Data(repeating: 5, count: 32),
                nullifiers: [Data(repeating: 6, count: 32)]),
            balance: balance)
    }

    func testShouldSendExactlyWhatWasConfirmedAndOnlyOnce() async throws {
        let planned = try planned()
        XCTAssertEqual(planned.left, 7)
        var sent: [PrivateBalanceMove.Planned] = []
        let actions = PrivateBalanceMove.Actions(plan: { planned }, send: { sent.append($0) })
        let move = PrivateBalanceMove(walletId: walletId, transfers: ShieldedTransfers())
        await move.confirm(actions)
        XCTAssertEqual(sent, [], "nothing goes before the plan was shown")
        await move.plan(actions)
        XCTAssertEqual(move.phase, .confirming(planned))
        XCTAssertEqual(sent, [])
        await move.confirm(actions)
        await move.confirm(actions)
        XCTAssertEqual(sent, [planned])
        XCTAssertEqual(move.phase, .moved(850_000_000))
    }

    func testShouldHoldTheWalletAfterAMoveThatMayHaveBeenSent() async throws {
        let planned = try planned()
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        for (error, isHeld) in [
            (PlatformWalletError.walletOperation("x", payment: .maybeSent), true), (.walletOperation("x"), true),
            (.walletOperation("x", payment: notSent), false), (.invalidHandle("closing"), false),
        ] {
            let transfers = ShieldedTransfers()
            let actions = PrivateBalanceMove.Actions(plan: { planned }, send: { _ in throw error })
            let move = PrivateBalanceMove(walletId: walletId, transfers: transfers)
            await move.plan(actions)
            await move.confirm(actions)
            XCTAssertEqual(move.phase == .held, isHeld)
            XCTAssertEqual(transfers.permitsTransfer(from: walletId), !isHeld)

            var ran = false
            let second = PrivateBalanceMove(walletId: walletId, transfers: transfers)
            let next = PrivateBalanceMove.Actions(plan: { planned }, send: { _ in ran = true })
            await second.plan(next)
            await second.confirm(next)
            XCTAssertEqual(ran, !isHeld, "a second move goes only where the first sent nothing")
            if isHeld { XCTAssertEqual(second.phase, .failed(PrivateBalanceMove.notStarted)) }
            let held = transfers.heldTransfer(of: walletId)
            XCTAssertEqual(
                held?.title,
                isHeld ? "\(formatCreditsAsDash(planned.plan.amount)) to this wallet's own shielded balance" : nil)
            XCTAssertEqual(held?.address, isHeld ? "own address" : nil)
        }
    }
}
