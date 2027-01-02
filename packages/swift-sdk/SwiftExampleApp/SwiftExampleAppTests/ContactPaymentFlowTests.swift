import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// A Core payment to a contact is signed, shown with its exact fee, and then sent
/// or dropped (TEST_PLAN DP-52); and the contact a withdrawal pays (DP-53).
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
            // Kept with the hold, so a sheet opened again names it too
            XCTAssertEqual(slots.heldTransaction(of: slot), holds ? Data(repeating: 9, count: 32) : nil, "\(error)")
            XCTAssertEqual(slots.permitsPayment(from: slot), !holds, "\(error)")

            let again = ContactPaymentFlow<Signed>(slot: slot, slots: slots)
            await again.sign(6, actions())
            XCTAssertEqual(again.payment != nil, !holds, "\(error)")
            flow.release()
            XCTAssertTrue(slots.permitsPayment(from: slot))
            XCTAssertNil(flow.problem)
            XCTAssertNil(slots.heldTransaction(of: slot))
        }
    }

    func testShouldHoldOnlyTheContactThatMayHaveBeenPaid() {
        let other = IdentityPaymentSlots.contactPaymentSlot(
            from: Data(repeating: 1, count: 32), to: Data(repeating: 3, count: 32))
        XCTAssertNotEqual(slot, other)
    }

    /// The next payment is not shown beside the failure of the one before it.
    func testShouldForgetASettledFailureWhenAnotherPaymentIsSigned() async {
        let slots = IdentityPaymentSlots()
        let flow = ContactPaymentFlow<Signed>(slot: slot, slots: slots)
        await flow.sign(5, actions())
        await flow.send(actions(sending: PlatformWalletError.staleReservationToken("x", payment: notSent())))
        XCTAssertNotNil(slots.failure(of: slot))
        await flow.sign(6, actions())
        XCTAssertNil(slots.failure(of: slot))
        XCTAssertNil(flow.problem)
    }

    // MARK: - A contact a withdrawal can pay (DP-53)

    func testShouldTellTwoContactsOfOneNameApart() {
        let (one, two) = (
            PayableContact(id: Data(repeating: 1, count: 32), name: "Alice"),
            PayableContact(id: Data(repeating: 2, count: 32), name: "Alice"))
        XCTAssertNotEqual(one.label, two.label)
        XCTAssertTrue(one.label.hasPrefix("Alice ("))
    }
}
