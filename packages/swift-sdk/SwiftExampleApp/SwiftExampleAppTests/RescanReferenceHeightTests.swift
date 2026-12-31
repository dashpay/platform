import XCTest
@testable import SwiftExampleApp

/// The height the Sync tab's "last N blocks" rescans count back from.
final class RescanReferenceHeightTests: XCTestCase {

    private func known(
        filters: UInt32? = nil,
        stored: [UInt32] = [],
        filterHeaders: UInt32? = nil,
        headers: UInt32? = nil
    ) -> UInt32? {
        RescanReferenceHeight.known(
            filters: filters, storedSyncedHeights: stored, filterHeaders: filterHeaders, headers: headers)
    }

    /// A paused client reports no progress. The rescan used to start from
    /// height 0 then.
    func testShouldCountBackFromTheWalletsStoredHeightWhilePaused() throws {
        let height = try XCTUnwrap(known(stored: [90_000, 100_000, 0]))
        XCTAssertEqual(height, 100_000)
        XCTAssertEqual(RescanReferenceHeight.start(ofLast: 1_000, before: height), 99_000)
        XCTAssertEqual(RescanReferenceHeight.start(ofLast: 10_000, before: height), 90_000)
    }

    func testShouldKnowNoHeightBeforeAnythingWasSynced() {
        XCTAssertNil(known())
        XCTAssertNil(known(filters: 0, stored: [0, 0], filterHeaders: 0, headers: 0))
    }

    func testShouldPreferTheRunningScanThenTheStoredHeightThenTheHeaders() {
        XCTAssertEqual(known(filters: 5, stored: [4], filterHeaders: 6, headers: 7), 5)
        XCTAssertEqual(known(filters: 0, stored: [4], filterHeaders: 6, headers: 7), 4)
        XCTAssertEqual(known(filters: 0, stored: [0], filterHeaders: 6, headers: 7), 6)
        XCTAssertEqual(known(filters: 0, filterHeaders: 0, headers: 7), 7)
    }

    func testShouldStartAtTheFirstBlockOfAShorterChain() {
        XCTAssertEqual(RescanReferenceHeight.start(ofLast: 1_000, before: 1_000), 0)
        XCTAssertEqual(RescanReferenceHeight.start(ofLast: 1_000, before: 400), 0)
    }
}
