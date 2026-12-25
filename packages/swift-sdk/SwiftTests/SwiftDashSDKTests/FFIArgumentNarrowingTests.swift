import XCTest

@testable import SwiftDashSDK

/// `SDK.narrowedFFIArgument` refuses a value an FFI parameter cannot hold
/// with `SDKError.invalidParameter` instead of trapping.
final class FFIArgumentNarrowingTests: XCTestCase {

    func testShouldPassAValueThatFitsThrough() throws {
        let position: UInt16 = try SDK.narrowedFFIArgument(UInt32(65_535), "groupContractPosition")
        XCTAssertEqual(position, 65_535)

        let keyId: UInt8 = try SDK.narrowedFFIArgument(UInt32(255), "keyId")
        XCTAssertEqual(keyId, 255)
    }

    func testShouldRefuseAValueAboveTheTargetsMaximumWithItsNameAndValue() {
        XCTAssertThrowsError(
            try SDK.narrowedFFIArgument(UInt32(65_536), "groupContractPosition") as UInt16
        ) { error in
            guard case SDKError.invalidParameter(let message) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertEqual(message, "groupContractPosition must be at most 65535, got 65536")
        }

        XCTAssertThrowsError(try SDK.narrowedFFIArgument(UInt32(256), "keyId") as UInt8) { error in
            guard case SDKError.invalidParameter(let message) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertEqual(message, "keyId must be at most 255, got 256")
        }
    }
}
