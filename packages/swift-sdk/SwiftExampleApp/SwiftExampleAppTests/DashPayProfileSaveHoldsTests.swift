import XCTest
@testable import SwiftExampleApp

/// A DashPay profile save reserves its identity: no second save starts while
/// it runs, and none after it may have gone through until the app restarts.
final class DashPayProfileSaveHoldsTests: XCTestCase {
    /// A running save refuses a second reservation, also for an editor
    /// opened after the one that saved was swiped away; success or a refusal
    /// that sent nothing frees the identity and counts as a release.
    @MainActor
    func testShouldRefuseASecondSaveWhileOneRuns() {
        let holds = DashPayProfileSaveHolds()
        let id = Data(repeating: 3, count: 32)
        let other = Data(repeating: 4, count: 32)

        let first = holds.reserve(id)
        XCTAssertNotNil(first)
        XCTAssertEqual(holds.message(for: id), DashPayProfileSaveHolds.runningMessage)
        XCTAssertNil(holds.reserve(id), "a running save refuses a second one")
        XCTAssertNil(holds.message(for: other), "only the identity that saves")

        holds.finish(id, first!)
        XCTAssertNil(holds.message(for: id), "the save ended without a doubt")
        XCTAssertEqual(holds.releases(for: id), 1, "screens read the profile again")
        XCTAssertEqual(holds.releases(for: other), 0, "another identity's editor stays open")
        XCTAssertNotNil(holds.reserve(id))
    }

    /// A save that may have gone through keeps the identity held: nothing in
    /// the app releases it, and a late finish of its reservation drops nothing.
    @MainActor
    func testShouldHoldUntilRestartAfterASaveThatMayHaveGoneThrough() {
        let holds = DashPayProfileSaveHolds()
        let id = Data(repeating: 5, count: 32)

        let running = holds.reserve(id)!
        holds.holdUntilRestart(id, running, message: "may have gone through")
        XCTAssertEqual(
            holds.message(for: id),
            "may have gone through\n\(DashPayProfileSaveHolds.heldUntilRestart)"
        )
        holds.finish(id, running)
        XCTAssertNotNil(holds.message(for: id), "a late finish keeps the hold")
        XCTAssertNil(holds.reserve(id), "no second save")
        XCTAssertEqual(holds.releases(for: id), 0)
    }
}
