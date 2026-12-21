import XCTest

@testable import SwiftDashSDK

/// `SDK.votePollsByEndDateFFIBounds`, the start and end time that
/// `SDK.getVotePollsByEndDate` hands the FFI. The FFI reads 0 as no bound, so
/// an omitted bound has to reach it as 0.
final class VotePollsByEndDateArgumentTests: XCTestCase {

    /// The end used to be sent as `UInt64.max` when omitted. Drive's key for
    /// that time sorts below every real time, so the search came back empty.
    func testShouldSendAnOmittedEndAsZeroWhichTheFFIReadsAsNoBound() {
        let bounds = SDK.votePollsByEndDateFFIBounds(startTimeMs: 1_700_000_000_000, endTimeMs: nil)
        XCTAssertEqual(bounds.endTimeMs, 0)
        XCTAssertEqual(bounds.startTimeMs, 1_700_000_000_000)
    }

    func testShouldSendAnOmittedStartAsZeroWhichTheFFIReadsAsNoBound() {
        let bounds = SDK.votePollsByEndDateFFIBounds(startTimeMs: nil, endTimeMs: 1_800_000_000_000)
        XCTAssertEqual(bounds.startTimeMs, 0)
        XCTAssertEqual(bounds.endTimeMs, 1_800_000_000_000)
    }

    func testShouldSendBothBoundsAsZeroWhenBothAreOmitted() {
        let bounds = SDK.votePollsByEndDateFFIBounds(startTimeMs: nil, endTimeMs: nil)
        XCTAssertEqual(bounds.startTimeMs, 0)
        XCTAssertEqual(bounds.endTimeMs, 0)
    }

    func testShouldPassGivenBoundsThroughUnchanged() {
        let bounds = SDK.votePollsByEndDateFFIBounds(
            startTimeMs: 1_700_000_000_000,
            endTimeMs: 1_800_000_000_000
        )
        XCTAssertEqual(bounds.startTimeMs, 1_700_000_000_000)
        XCTAssertEqual(bounds.endTimeMs, 1_800_000_000_000)

        let smallest = SDK.votePollsByEndDateFFIBounds(startTimeMs: 1, endTimeMs: 1)
        XCTAssertEqual(smallest.startTimeMs, 1)
        XCTAssertEqual(smallest.endTimeMs, 1)
    }
}
