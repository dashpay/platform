import Foundation
import XCTest

@testable import SwiftDashSDK

/// `SDK.getIdentityTokenInfos` refuses a page: Platform's identity token infos
/// query has none. Run against the FFI mock with no vectors, so a call that got
/// past the check would fail at the mock instead.
final class IdentityTokenInfosArgumentTests: XCTestCase {

    override class func setUp() {
        super.setUp()
        SDK.initialize()
    }

    @MainActor
    func testALimitOrOffsetIsRefusedBeforeAnyRequest() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let pages: [(limit: UInt32?, offset: UInt32?)] = [(5, nil), (nil, 0), (1, 1)]

        for page in pages {
            do {
                _ = try await sdk.getIdentityTokenInfos(
                    identityId: DPNSVotePoll.contractId,
                    tokenIds: [DPNSVotePoll.contractId],
                    limit: page.limit,
                    offset: page.offset)
                XCTFail("getIdentityTokenInfos should refuse \(page)")
            } catch SDKError.invalidParameter(let message) {
                XCTAssertTrue(message.contains("limit or offset"), message)
            } catch {
                XCTFail("expected SDKError.invalidParameter for \(page), got \(error)")
            }
        }
    }
}
