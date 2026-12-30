import XCTest
@testable import SwiftExampleApp

/// Pins that a fee share request outlives the screen that sent it: the screen
/// opened again finds it, and cannot send a second one while it is in flight.
@MainActor
final class FeeShareWritesTests: XCTestCase {

    private struct NoAnswer: Error {}

    func testShouldKeepARequestInFlightWhenTheScreenIsOpenedAgain() async {
        let scope = ModerationScope(contractId: "kept-in-flight", generation: 1)
        let (answers, answer) = AsyncStream<Void>.makeStream()
        FeeShareWrites.of(scope).send(.claim, as: "buyer", failureText: { _ in "unconfirmed" }) {
            for await _ in answers {}
            throw NoAnswer()
        }

        let reopened = FeeShareWrites.of(scope)
        XCTAssertEqual(reopened.sending, .claim)
        XCTAssertEqual(reopened.sentAs, "buyer")

        reopened.send(.withdrawOffer, as: "other", failureText: { _ in "second" }) {
            XCTFail("a second request must not be sent")
            throw NoAnswer()
        }
        reopened.refuse("no wallet")
        XCTAssertEqual(reopened.sending, .claim)
        XCTAssertEqual(reopened.sentAs, "buyer")
        XCTAssertNil(reopened.errorText)

        answer.finish()
        while reopened.ended == 0 { await Task.yield() }
        XCTAssertNil(reopened.sending)
        XCTAssertEqual(reopened.errorText, "unconfirmed")
        XCTAssertEqual(FeeShareWrites.of(scope).sentAs, "buyer")
    }

    /// The same contract id on another connection may be another chain's.
    func testShouldNotShowTheRequestOfAnotherConnectionOrContract() {
        let writes = FeeShareWrites.of(ModerationScope(contractId: "apart", generation: 1))
        XCTAssertFalse(writes === FeeShareWrites.of(ModerationScope(contractId: "apart", generation: 2)))
        XCTAssertFalse(writes === FeeShareWrites.of(ModerationScope(contractId: "other", generation: 1)))
    }
}
