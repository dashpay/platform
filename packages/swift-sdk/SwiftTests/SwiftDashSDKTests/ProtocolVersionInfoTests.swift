import XCTest
@testable import SwiftDashSDK

/// `ProtocolVersionInfo` read from the JSON `dash_sdk_get_protocol_version_info` writes.
final class ProtocolVersionInfoTests: XCTestCase {

    /// A key read under another name would pass for "not known", so each answer is pinned.
    func testShouldReadWhetherAPriceOf0IsFree() throws {
        for (text, expected) in [("true", true), ("false", false), ("null", nil)] as [(String, Bool?)] {
            let json = """
                {"verifiedVersion":16,"effectiveVersion":16,"maximumSupportedVersion":16,\
                "newerProtocolAvailable":false,"zeroPriceIsFree":\(text)}
                """
            let info = try JSONDecoder().decode(ProtocolVersionInfo.self, from: Data(json.utf8))
            XCTAssertEqual(info.zeroPriceIsFree, expected, text)
            XCTAssertEqual(info.verifiedVersion, 16)
        }
    }
}
