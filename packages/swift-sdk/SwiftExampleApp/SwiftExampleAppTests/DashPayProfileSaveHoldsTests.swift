import XCTest
@testable import SwiftExampleApp

/// A DashPay profile save that may have gone through holds the identity's
/// editor until a sync pass that started after it has completed.
final class DashPayProfileSaveHoldsTests: XCTestCase {
    func testShouldReleaseOnlyAfterASecondPass() {
        var gate = DashPaySyncPassGate()
        XCTAssertFalse(gate.observe(1_000), "baseline")
        XCTAssertFalse(gate.observe(nil), "a failed read")
        XCTAssertFalse(gate.observe(0), "zero is no completion")
        XCTAssertFalse(gate.observe(1_015), "the pass running at the save may predate it")
        XCTAssertTrue(gate.observe(1_030), "a pass that started after the save")
        XCTAssertTrue(gate.observe(nil), "stays passed")
    }

    func testShouldNotTakeAFailedReadAsTheBaseline() {
        var gate = DashPaySyncPassGate()
        XCTAssertFalse(gate.observe(nil))
        XCTAssertFalse(gate.observe(500))
        XCTAssertFalse(gate.observe(515))
        XCTAssertTrue(gate.observe(530))
    }

    @MainActor
    func testShouldHoldTheIdentityUntilTheSyncSettlesIt() async {
        let holds = DashPayProfileSaveHolds()
        let held = Data(repeating: 1, count: 32)
        let other = Data(repeating: 2, count: 32)
        var lastSync: UInt64? = 1_000
        holds.hold(held, message: "may have gone through", intervalNanoseconds: 1_000_000) { lastSync }

        XCTAssertEqual(holds.message(for: held), "may have gone through")
        XCTAssertNil(holds.message(for: other), "only the identity whose save failed")

        lastSync = 1_015
        try? await Task.sleep(nanoseconds: 20_000_000)
        XCTAssertNotNil(holds.message(for: held), "one pass may predate the save")
        XCTAssertEqual(holds.releases, 0)

        lastSync = 1_030
        for _ in 0..<100 where holds.message(for: held) != nil {
            try? await Task.sleep(nanoseconds: 2_000_000)
        }
        XCTAssertNil(holds.message(for: held))
        XCTAssertEqual(holds.releases, 1, "screens read the profile again")
    }

    /// A running save holds the identity, also for an editor opened after
    /// the one that saved was swiped away; success or a refusal that sent
    /// nothing releases it, and a late finish drops no newer hold.
    @MainActor
    func testShouldHoldWhileASaveRunsAndKeepANewerHold() {
        let holds = DashPayProfileSaveHolds()
        let id = Data(repeating: 3, count: 32)

        let first = holds.begin(id)
        XCTAssertEqual(holds.message(for: id), DashPayProfileSaveHolds.runningMessage)
        holds.finish(id, first)
        XCTAssertNil(holds.message(for: id), "the save ended without a doubt")

        let second = holds.begin(id)
        holds.hold(id, message: "may have gone through") { 1_000 }
        holds.finish(id, second)
        XCTAssertEqual(holds.message(for: id), "may have gone through", "a late finish keeps the newer hold")
    }
}
