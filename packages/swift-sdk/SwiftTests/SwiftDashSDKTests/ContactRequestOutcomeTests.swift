import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// What the sends and accepts of DashPay's older contact requests give, read from the
/// numbers the C interface writes.
final class ContactRequestOutcomeTests: XCTestCase {
    private let nothingToSay = MissingShieldedAddressFFI(
        reason: UInt8(MISSING_SHIELDED_ADDRESS_NONE), is_expected: false)

    private func makeRequest(accountReference: UInt32) throws -> ContactRequest {
        var handle: Handle = NULL_HANDLE
        var key = [UInt8](repeating: 7, count: 96)
        try Data(repeating: 0xC7, count: 32).withFFIBytes { senderPtr in
            try Data(repeating: 0x41, count: 32).withFFIBytes { recipientPtr in
                try contact_request_create(
                    senderPtr, recipientPtr, 0, 0, accountReference, &key,
                    UInt(key.count), 100, 1_800_000_000_000, &handle
                ).check()
            }
        }
        return ContactRequest(handle: handle)
    }

    /// Rust says which reasons are expected. The SDK only carries it.
    func testShouldReadEveryReasonRustNamesAndRefuseAnyOther() throws {
        XCTAssertNil(try MissingShieldedAddress(ffi: nothingToSay))
        let numbered: [(UInt8, MissingShieldedAddress.Reason)] = [
            (1, .networkDoesNotCarryIt),
            (2, .builtWithoutShielded),
            (3, .shieldedNotSetUp),
            (4, .identityNotProved),
            (5, .identityChanged),
            (6, .noShieldedAccount),
            (7, .notWanted),
        ]
        XCTAssertEqual(numbered.map(\.1), MissingShieldedAddress.Reason.allCases)
        for (number, reason) in numbered {
            for isExpected in [true, false] {
                let read = try MissingShieldedAddress(
                    ffi: MissingShieldedAddressFFI(reason: number, is_expected: isExpected))
                XCTAssertEqual(read?.reason, reason)
                XCTAssertEqual(read?.isExpected, isExpected)
            }
        }
        XCTAssertThrowsError(
            try MissingShieldedAddress(ffi: MissingShieldedAddressFFI(reason: 8, is_expected: false)))
    }

    /// The C interface takes `true` for leaving it out, the opposite of the choice's first case.
    func testShouldLeaveTheAddressOutOnlyWhereTheUserSaysSo() {
        XCTAssertFalse(ShieldedAddressChoice.give.leavesOut)
        XCTAssertTrue(ShieldedAddressChoice.leaveOut.leavesOut)
    }

    func testShouldGiveTheReasonOnlyWithARequestThisCallSent() throws {
        let notProved = MissingShieldedAddressFFI(
            reason: UInt8(MISSING_SHIELDED_ADDRESS_IDENTITY_NOT_PROVED), is_expected: false)
        let sent = try ContactRequestOutcome(
            ffi: 0, request: makeRequest(accountReference: 11), missingAddress: notProved)
        guard case .sent = sent else { return XCTFail("\(sent)") }
        XCTAssertEqual(sent.missingShieldedAddress?.reason, .identityNotProved)
        XCTAssertEqual(try sent.request.getAccountReference(), 11)

        let carried = try ContactRequestOutcome(
            ffi: 0, request: makeRequest(accountReference: 12), missingAddress: nothingToSay)
        XCTAssertNil(carried.missingShieldedAddress)

        let adopted = try ContactRequestOutcome(
            ffi: 1, request: makeRequest(accountReference: 22), missingAddress: nothingToSay)
        guard case .alreadySent = adopted else { return XCTFail("\(adopted)") }
        XCTAssertNil(adopted.missingShieldedAddress)
        XCTAssertEqual(try adopted.request.getAccountReference(), 22)
    }

    /// A reason this SDK does not know comes after the request was sent: it must not read
    /// as a refusal the user can answer with a second one.
    func testShouldReportAnUnreadableReasonAsPossiblySent() throws {
        let unknown = MissingShieldedAddressFFI(reason: .max, is_expected: false)
        XCTAssertThrowsError(try PlatformWalletError.readingPaidOutput {
            try ContactRequestOutcome(
                ffi: 0, request: makeRequest(accountReference: 11), missingAddress: unknown)
        }) { error in
            XCTAssertEqual((error as? PlatformWalletError)?.delivery, .maybeSent)
        }
        XCTAssertThrowsError(try PlatformWalletError.readingPaidOutput {
            try AcceptedContactRequest(handle: NULL_HANDLE, missingAddress: unknown)
        }) { error in
            XCTAssertEqual((error as? PlatformWalletError)?.delivery, .maybeSent)
        }
    }
}
