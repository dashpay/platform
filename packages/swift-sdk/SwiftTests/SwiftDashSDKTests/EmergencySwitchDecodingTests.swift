import Foundation
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for the emergency switch JSON the `rs-sdk-ffi`
/// `dash_sdk_emergency_switches_get` (a snapshot object) and
/// `dash_sdk_emergency_switch_flips_get` (an array) reads return, decoded as
/// the `SDK` wrappers decode it. The payloads mirror
/// the shapes `packages/rs-sdk-ffi/src/emergency_switch/json.rs` writes (and
/// its tests pin). No SDK handle, no network.
final class EmergencySwitchDecodingTests: XCTestCase {

    /// The snapshot object: the block that answered, then the switches.
    func testShouldDecodeASnapshotWithTheBlockThatAnswered() throws {
        let snapshot = try DecisionProposalJSON.decode(
            EmergencySwitchSnapshot.self,
            from: """
                {"protocolVersion":16,"blockHeight":1234,"blockTimeMs":1800000000000,\
                "switches":[{"emergencySwitch":"stopTransfersToCore","id":0,\
                "flippedEvonodes":120,"totalEvonodes":450,"pauseTiersFired":1,\
                "pausedUntilMs":1800000000000,"paused":true,"offSinceMs":null,"off":false}]}
                """
        )
        XCTAssertEqual(snapshot.protocolVersion, 16)
        XCTAssertEqual(snapshot.blockHeight, 1234)
        XCTAssertEqual(snapshot.blockTimeMs, 1_800_000_000_000)
        XCTAssertEqual(snapshot.blockTime, Date(millisecondsSince1970: 1_800_000_000_000))
        XCTAssertEqual(snapshot.switches.map(\.emergencySwitch), ["stopTransfersToCore"])
        XCTAssertTrue(snapshot.switches[0].paused)
    }

    /// A snapshot with no switch decodes. Decoding only: a network below
    /// protocol version 16 refuses the read, so no such response comes back
    /// from it.
    func testShouldDecodeASnapshotWithNoSwitch() throws {
        let snapshot = try DecisionProposalJSON.decode(
            EmergencySwitchSnapshot.self,
            from: #"{"protocolVersion":15,"blockHeight":7,"blockTimeMs":1000,"switches":[]}"#
        )
        XCTAssertEqual(snapshot.protocolVersion, 15)
        XCTAssertTrue(snapshot.switches.isEmpty)
    }

    /// The bare array the read returned before it named its block is
    /// refused, as is a snapshot without its block.
    func testShouldRefuseASnapshotWithoutItsBlock() {
        XCTAssertThrowsError(
            try DecisionProposalJSON.decode(EmergencySwitchSnapshot.self, from: "[]")
        )
        XCTAssertThrowsError(
            try DecisionProposalJSON.decode(
                EmergencySwitchSnapshot.self,
                from: #"{"protocolVersion":16,"blockTimeMs":1000,"switches":[]}"#
            )
        )
    }

    func testShouldDecodeADefaultStatusWithNullTimes() throws {
        let status = try DecisionProposalJSON.decode(
            EmergencySwitchStatus.self,
            from: """
                {"emergencySwitch":"keyTypeBls12381","id":3,"flippedEvonodes":0,\
                "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,\
                "paused":false,"offSinceMs":null,"off":false}
                """
        )
        XCTAssertEqual(status.emergencySwitch, "keyTypeBls12381")
        XCTAssertEqual(status.id, 3)
        XCTAssertNil(status.pausedUntil)
        XCTAssertFalse(status.paused)
        XCTAssertNil(status.offSince)
        XCTAssertFalse(status.off)
    }

    /// Off as Rust writes it after a pause that had not ended: not paused,
    /// the pause's end kept, every tier spent.
    func testShouldDecodeAnOffStatusAsNotPaused() throws {
        let status = try DecisionProposalJSON.decode(
            EmergencySwitchStatus.self,
            from: """
                {"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":400,\
                "totalEvonodes":450,"pauseTiersFired":3,"pausedUntilMs":1800864000000,\
                "paused":false,"offSinceMs":1800000000000,"off":true}
                """
        )
        XCTAssertTrue(status.off)
        XCTAssertFalse(status.paused)
        XCTAssertEqual(status.offSince, Date(millisecondsSince1970: 1_800_000_000_000))
        XCTAssertEqual(status.pausedUntil, Date(millisecondsSince1970: 1_800_864_000_000))
        XCTAssertEqual(status.pauseTiersFired, 3)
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
