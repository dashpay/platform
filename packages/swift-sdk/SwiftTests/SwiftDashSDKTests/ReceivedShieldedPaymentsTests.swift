import DashSDKFFI
import Foundation
import XCTest

@testable import SwiftDashSDK

/// How the C struct of `platform_wallet_manager_received_shielded_payments`
/// becomes Swift values, and the arguments refused before any native call.
final class ReceivedShieldedPaymentsTests: XCTestCase {
    private static let commitment = Data(repeating: 0xC1, count: 32)
    private static let contact = Data(repeating: 0x22, count: 32)

    private func payment(
        paidTo: PaidShieldedAddressFFI, contactId: Data = Data(count: 32), firstSeenMs: UInt64 = 0
    ) -> ReceivedShieldedPaymentFFI {
        var ffi = ReceivedShieldedPaymentFFI()
        withUnsafeMutableBytes(of: &ffi.note_commitment) { $0.copyBytes(from: Self.commitment) }
        withUnsafeMutableBytes(of: &ffi.contact_id) { $0.copyBytes(from: contactId) }
        ffi.paid_to = paidTo
        ffi.credits = 123_000_000
        ffi.seen_at_height = 77
        ffi.first_seen_ms = firstSeenMs
        ffi.is_spent = true
        ffi.needs_others_to_spend = true
        return ffi
    }

    func testShouldReadEachPaymentWithWhomItsAddressWasGivenTo() throws {
        var rows = [
            payment(paidTo: PAID_SHIELDED_ADDRESS_FFI_OF_CONTACT, contactId: Self.contact, firstSeenMs: 1_700),
            payment(paidTo: PAID_SHIELDED_ADDRESS_FFI_OF_UNKNOWN_CONTACT),
            payment(paidTo: PAID_SHIELDED_ADDRESS_FFI_OTHER),
        ]
        let received = try rows.withUnsafeMutableBufferPointer { buffer in
            var ffi = ReceivedShieldedPaymentsFFI()
            ffi.payments = buffer.baseAddress
            ffi.count = UInt(buffer.count)
            ffi.lone_transfer_fee = 5
            ffi.movable_credits = 6
            ffi.unspent_from_contacts = 7
            ffi.is_established = true
            ffi.is_every_contact_known = true
            return try ReceivedShieldedPayments(ffi: ffi)
        }
        func expected(_ paidTo: PaidShieldedAddress, firstSeen: Date? = nil) -> ReceivedShieldedPayment {
            ReceivedShieldedPayment(
                noteCommitment: Self.commitment, paidTo: paidTo, credits: 123_000_000, seenAtHeight: 77,
                firstSeen: firstSeen, isSpent: true, needsOthersToSpend: true)
        }
        XCTAssertEqual(
            received,
            ReceivedShieldedPayments(
                isEstablished: true, isAccountProved: false, isEveryContactKnown: true, loneTransferFee: 5,
                movableCredits: 6, unspentFromContacts: 7,
                payments: [
                    expected(.ofContact(Self.contact), firstSeen: Date(timeIntervalSince1970: 1.7)),
                    expected(.ofUnknownContact),
                    expected(.other),
                ]))
    }

    func testShouldReadNoPaymentsFromAnEmptyStruct() throws {
        let received = try ReceivedShieldedPayments(ffi: ReceivedShieldedPaymentsFFI())
        XCTAssertFalse(received.isEstablished)
        XCTAssertFalse(received.isEveryContactKnown)
        XCTAssertEqual(received.payments, [])
    }

    func testShouldRefuseAKindOfAddressItDoesNotKnow() {
        XCTAssertThrowsError(
            try ReceivedShieldedPayment(ffi: payment(paidTo: PaidShieldedAddressFFI(rawValue: 9))))
    }
}
