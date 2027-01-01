import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// A Core payment to a contact is signed, shown with its exact fee, and then sent
/// or dropped (TEST_PLAN DP-52); and the contact's address a withdrawal pays
/// (DP-53).
@MainActor
final class ContactPaymentFlowTests: XCTestCase {
    private final class Signed: SignedContactPayment {
        let amountDuffs: UInt64
        let feeDuffs: UInt64 = 226
        var totalDuffs: UInt64 { amountDuffs + feeDuffs }
        let txid = Data(repeating: 9, count: 32)
        init(_ amountDuffs: UInt64) { self.amountDuffs = amountDuffs }
    }

    private let slot = IdentityPaymentSlots.contactPaymentSlot(
        from: Data(repeating: 1, count: 32), to: Data(repeating: 2, count: 32))
    private var sent: [UInt64] = []
    private var dropped: [UInt64] = []

    private func actions(signing: Error? = nil, sending: Error? = nil) -> ContactPaymentFlow<Signed>.Actions {
        .init(
            sign: { amount in
                if let signing { throw signing }
                return Signed(amount)
            },
            send: { [unowned self] payment in
                sent.append(payment.amountDuffs)
                if let sending { throw sending }
            },
            drop: { [unowned self] payment in dropped.append(payment.amountDuffs) })
    }

    private func notSent(_ isRetryable: Bool = true) -> PlatformPaymentClass {
        PlatformPaymentClass(delivery: .notSent, isRetryable: isRetryable)
    }

    func testShouldSendOnlyThePaymentTheUserSaw() async {
        let flow = ContactPaymentFlow<Signed>(slot: slot, slots: IdentityPaymentSlots())
        await flow.send(actions())
        XCTAssertEqual(sent, [], "nothing was signed yet")
        await flow.sign(1_000_000, actions())
        XCTAssertEqual(flow.payment?.totalDuffs, 1_000_226)
        XCTAssertEqual(sent, [])
        await flow.send(actions())
        await flow.send(actions())
        XCTAssertEqual(sent, [1_000_000])
        guard case .sent(let txid) = flow.phase else { return XCTFail("\(flow.phase)") }
        XCTAssertEqual(txid, Data(repeating: 9, count: 32))
        XCTAssertEqual(dropped, [])
    }

    func testShouldGiveTheCoinsBackWhenThePaymentIsDropped() async {
        let flow = ContactPaymentFlow<Signed>(slot: slot, slots: IdentityPaymentSlots())
        await flow.drop(actions())
        XCTAssertEqual(dropped, [])
        await flow.sign(5, actions())
        await flow.drop(actions())
        XCTAssertEqual(dropped, [5])
        XCTAssertTrue(flow.isEditing)
        await flow.send(actions())
        XCTAssertEqual(sent, [])
    }

    /// Signing sends nothing, so its failure never holds the form, whatever class
    /// it has.
    func testShouldLeaveTheFormOpenAfterASigningThatFailed() async {
        let slots = IdentityPaymentSlots()
        let flow = ContactPaymentFlow<Signed>(slot: slot, slots: slots)
        await flow.sign(5, actions(signing: PlatformWalletError.walletOperation("no coins")))
        XCTAssertTrue(flow.isEditing)
        XCTAssertTrue(flow.problem?.hasPrefix("Nothing was sent.") == true)
        XCTAssertTrue(slots.permitsPayment(from: slot))
    }

    /// The wallet refuses a payment that waited too long, with nothing sent: it is
    /// signed again. One that may have gone through holds the contact, also on a
    /// sheet opened again, and names its transaction.
    func testShouldTellARefusedPaymentFromOneThatMayHaveLeft() async {
        for (error, holds) in [
            (PlatformWalletError.staleReservationToken("x", payment: notSent()), false),
            (.transactionBroadcastUnconfirmed("x", payment: .maybeSent), true),
            (.walletOperation("x"), true),
        ] {
            let slots = IdentityPaymentSlots()
            let flow = ContactPaymentFlow<Signed>(slot: slot, slots: slots)
            await flow.sign(5, actions())
            await flow.send(actions(sending: error))
            XCTAssertTrue(flow.isEditing)
            XCTAssertEqual(flow.unsettledTxid != nil, holds, "\(error)")
            XCTAssertEqual(slots.permitsPayment(from: slot), !holds, "\(error)")

            let again = ContactPaymentFlow<Signed>(slot: slot, slots: slots)
            await again.sign(6, actions())
            XCTAssertEqual(again.payment != nil, !holds, "\(error)")
            flow.release()
            XCTAssertTrue(slots.permitsPayment(from: slot))
            XCTAssertNil(flow.problem)
        }
    }

    func testShouldHoldOnlyTheContactThatMayHaveBeenPaid() {
        let other = IdentityPaymentSlots.contactPaymentSlot(
            from: Data(repeating: 1, count: 32), to: Data(repeating: 3, count: 32))
        XCTAssertNotEqual(slot, other)
    }

    // MARK: - The address of a contact

    /// A reserved address is used up for good, so a try that sent nothing keeps it
    /// for the next one.
    func testShouldReserveOneAddressForEachWithdrawal() async throws {
        let payout = ContactPayoutAddress()
        var reserved = 0
        let reserve: @MainActor (Data) async throws -> String = { _ in
            reserved += 1
            return "address \(reserved)"
        }
        let (alice, bob) = (Data([1]), Data([2]))
        let first = try await payout.address(of: alice, reserve: reserve)
        let retried = try await payout.address(of: alice, reserve: reserve)
        XCTAssertEqual([first, retried], ["address 1", "address 1"])
        let other = try await payout.address(of: bob, reserve: reserve)
        XCTAssertEqual(other, "address 2", "never another contact's address")
        payout.forget()
        let next = try await payout.address(of: bob, reserve: reserve)
        XCTAssertEqual(next, "address 3")
    }

    func testShouldKeepNoAddressWhenTheWalletGaveNone() async throws {
        let payout = ContactPayoutAddress()
        do {
            _ = try await payout.address(of: Data([1])) { _ in throw PlatformWalletError.walletOperation("x") }
            XCTFail("it has no address")
        } catch {}
        let address = try await payout.address(of: Data([1])) { _ in "a" }
        XCTAssertEqual(address, "a")
    }
}
