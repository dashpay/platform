import DashSDKFFI
import XCTest

@testable import SwiftDashSDK

/// `SDK.documentGet` turns the FFI's document info into a dictionary.
final class DocumentGetJSONTests: XCTestCase {
    private func json(_ info: DashSDKDocumentInfo) -> [String: Any] {
        SDK.documentJSON(info, dataContractId: "contract", documentType: "note")
    }

    func testShouldNameTheContractAndTypeTheDocumentWasFetchedWith() {
        let document = json(DashSDKDocumentInfo())
        XCTAssertEqual(document["$dataContractId"] as? String, "contract")
        XCTAssertEqual(document["$type"] as? String, "note")
    }

    func testShouldLeaveOutARevisionAndTimesTheDocumentDoesNotHold() {
        let document = json(DashSDKDocumentInfo())
        XCTAssertNil(document["$revision"])
        XCTAssertNil(document["$createdAt"])
        XCTAssertNil(document["$updatedAt"])
    }

    func testShouldCarryARevisionAndTimesTheDocumentHolds() {
        var info = DashSDKDocumentInfo()
        info.has_revision = true
        info.revision = 3
        info.has_created_at = true
        info.created_at = 0
        info.has_updated_at = true
        info.updated_at = 1_800_000_000_000

        let document = json(info)

        XCTAssertEqual(document["$revision"] as? UInt64, 3)
        XCTAssertEqual(document["$createdAt"] as? Int64, 0)
        XCTAssertEqual(document["$updatedAt"] as? Int64, 1_800_000_000_000)
    }
}
