import Foundation
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for the emergency switch JSON the `rs-sdk-ffi`
/// `dash_sdk_emergency_switches_get` and `dash_sdk_emergency_switch_flips_get`
/// reads return, decoded as the `SDK` wrappers decode it. The payloads mirror
/// the shapes `packages/rs-sdk-ffi/src/emergency_switch/json.rs` writes (and
/// its tests pin). No SDK handle, no network.
final class EmergencySwitchDecodingTests: XCTestCase {

    func testShouldDecodeADefaultStatusWithNullTimes() throws {
        let statuses = try DecisionProposalJSON.decode(
            [EmergencySwitchStatus].self,
            from: """
                [{"emergencySwitch":"keyTypeBls12381","id":3,"flippedEvonodes":0,\
                "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,\
                "paused":false,"offSinceMs":null,"off":false}]
                """
        )
        XCTAssertEqual(statuses.count, 1)
        XCTAssertEqual(statuses[0].emergencySwitch, "keyTypeBls12381")
        XCTAssertEqual(statuses[0].id, 3)
        XCTAssertNil(statuses[0].pausedUntil)
        XCTAssertFalse(statuses[0].paused)
        XCTAssertNil(statuses[0].offSince)
        XCTAssertFalse(statuses[0].off)
    }

    func testShouldDecodeAPausedStatus() throws {
        let status = try DecisionProposalJSON.decode(
            EmergencySwitchStatus.self,
            from: """
                {"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":120,\
                "totalEvonodes":450,"pauseTiersFired":1,"pausedUntilMs":1800000000000,\
                "paused":true,"offSinceMs":null,"off":false}
                """
        )
        XCTAssertEqual(status.flippedEvonodes, 120)
        XCTAssertEqual(status.totalEvonodes, 450)
        XCTAssertEqual(status.pauseTiersFired, 1)
        XCTAssertEqual(status.pausedUntil, Date(millisecondsSince1970: 1_800_000_000_000))
        XCTAssertTrue(status.paused)
    }

    /// `paused` is Rust's answer for the block that answered; a pause that
    /// has ended keeps its end in `pausedUntilMs` and decodes as not paused,
    /// whatever the device clock says.
    func testShouldDecodeAnEndedPauseAsNotPausedFromRustsAnswer() throws {
        let status = try DecisionProposalJSON.decode(
            EmergencySwitchStatus.self,
            from: """
                {"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":120,\
                "totalEvonodes":450,"pauseTiersFired":1,"pausedUntilMs":4102444800000,\
                "paused":false,"offSinceMs":null,"off":false}
                """
        )
        // 2100-01-01: after the device clock, yet not paused, as Rust said.
        XCTAssertEqual(status.pausedUntil, Date(millisecondsSince1970: 4_102_444_800_000))
        XCTAssertFalse(status.paused)
    }

    func testShouldRefuseAStatusWithoutPaused() {
        XCTAssertThrowsError(
            try DecisionProposalJSON.decode(
                EmergencySwitchStatus.self,
                from: """
                    {"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":0,\
                    "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,\
                    "offSinceMs":null,"off":false}
                    """
            )
        )
    }

    func testShouldDecodeAFlipAndItsWireOrderBytes() throws {
        let hex = String(repeating: "00", count: 31) + "ab"
        let flips = try DecisionProposalJSON.decode(
            [EmergencySwitchFlip].self,
            from: #"[{"proTxHash":"\#(hex)","flipped":true,"changes":3}]"#
        )
        XCTAssertEqual(flips.count, 1)
        XCTAssertTrue(flips[0].flipped)
        XCTAssertEqual(flips[0].changes, 3)
        XCTAssertEqual(flips[0].proTxHashBytes, Data(repeating: 0, count: 31) + Data([0xab]))
    }
}
