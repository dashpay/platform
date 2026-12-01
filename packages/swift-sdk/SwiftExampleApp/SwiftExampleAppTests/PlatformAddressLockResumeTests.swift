import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// A Platform-address lock is credited to the wallet only when its row does
/// not show a payment to someone else and the user confirmed that very lock.
final class PlatformAddressLockResumeTests: XCTestCase {

    private func resume(_ recipients: Data?, _ external: Bool?) -> PlatformAddressLockResume {
        PlatformAddressLockResume(
            platformAddressRecipients: recipients, recipientIsExternal: external
        )
    }

    func testOnlyRecordedRecipientsTellThePayees() {
        for external in [nil, false, true] as [Bool?] {
            XCTAssertEqual(resume(Data([1]), external), .recordedPayees)
            XCTAssertEqual(resume(Data(), external), .recordedPayees)
        }
    }

    func testARowWithoutRecipientsIsNeverTakenAsOwned() {
        XCTAssertEqual(resume(nil, nil), .unknownPayee)
        XCTAssertEqual(resume(nil, false), .unknownPayee)
        XCTAssertEqual(resume(nil, true), .externalWithoutPayees)
    }

    func testAnOwnedResumeNeedsTheConfirmationOfThatLock() {
        let unknown = PlatformAddressLockResume.unknownPayee
        XCTAssertFalse(unknown.allowsOwnedResume(outPoint: "a:0", confirmedOutPoint: nil))
        XCTAssertFalse(unknown.allowsOwnedResume(outPoint: "a:0", confirmedOutPoint: "b:0"))
        XCTAssertTrue(unknown.allowsOwnedResume(outPoint: "a:0", confirmedOutPoint: "a:0"))
    }

    func testAnExternalPaymentIsNeverCreditedToTheWallet() {
        for resume in [PlatformAddressLockResume.recordedPayees, .externalWithoutPayees] {
            XCTAssertFalse(resume.allowsOwnedResume(outPoint: "a:0", confirmedOutPoint: "a:0"))
        }
    }
}
