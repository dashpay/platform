import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The Emergency Switches screen's wording (`EmergencySwitchUI`), from
/// snapshots decoded from the JSON `dash_sdk_emergency_switches_get` writes.
/// No SDK handle, no network.
final class EmergencySwitchPresentationTests: XCTestCase {

    private static let english = Locale(identifier: "en_US")

    private static func date(ms: UInt64) -> Date {
        Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
    }

    /// A time written as its milliseconds, so the wording is checked without
    /// a locale's date format.
    private static func formatDate(_ date: Date) -> String {
        "<\(Int64(date.timeIntervalSince1970 * 1000))>"
    }

    /// The JSON of one switch, as Rust writes it: `off` once it has an
    /// `offSinceMs`, and then never `paused`.
    private func statusJSON(
        name: String = "stopTransfersToCore",
        flipped: UInt32 = 0,
        total: UInt32 = 0,
        pauseTiersFired: UInt8 = 0,
        pausedUntilMs: UInt64? = nil,
        paused: Bool = false,
        offSinceMs: UInt64? = nil
    ) -> [String: Any] {
        [
            "emergencySwitch": name,
            "id": 0,
            "flippedEvonodes": flipped,
            "totalEvonodes": total,
            "pauseTiersFired": pauseTiersFired,
            "pausedUntilMs": pausedUntilMs.map { NSNumber(value: $0) } ?? NSNull(),
            "paused": paused,
            "offSinceMs": offSinceMs.map { NSNumber(value: $0) } ?? NSNull(),
            "off": offSinceMs != nil,
        ]
    }

    private func decodedStatus(
        name: String = "stopTransfersToCore",
        flipped: UInt32 = 0,
        total: UInt32 = 0,
        pauseTiersFired: UInt8 = 0,
        pausedUntilMs: UInt64? = nil,
        paused: Bool = false,
        offSinceMs: UInt64? = nil
    ) throws -> EmergencySwitchStatus {
        try JSONDecoder().decode(
            EmergencySwitchStatus.self,
            from: JSONSerialization.data(withJSONObject: statusJSON(
                name: name, flipped: flipped, total: total, pauseTiersFired: pauseTiersFired,
                pausedUntilMs: pausedUntilMs, paused: paused, offSinceMs: offSinceMs
            ))
        )
    }

    /// A snapshot of block 1234, at protocol version 16, with `switches`.
    private func decodedSnapshot(
        _ switches: [[String: Any]],
        blockHeight: UInt64 = 1234,
        blockTimeMs: UInt64 = 1_800_000_000_000
    ) throws -> EmergencySwitchSnapshot {
        let json: [String: Any] = [
            "protocolVersion": 16,
            "blockHeight": NSNumber(value: blockHeight),
            "blockTimeMs": NSNumber(value: blockTimeMs),
            "switches": switches,
        ]
        return try JSONDecoder().decode(
            EmergencySwitchSnapshot.self,
            from: JSONSerialization.data(withJSONObject: json)
        )
    }

    private func presented(_ status: EmergencySwitchStatus) -> EmergencySwitchUI.Row {
        EmergencySwitchUI.row(for: status, formatDate: Self.formatDate, locale: Self.english)
    }

    func testShouldWordASwitchNobodyFlippedAsNotPausedWithNoShare() throws {
        let row = presented(try decodedStatus())
        XCTAssertEqual(row.title, "Stop Transfers To Core")
        XCTAssertEqual(row.name, "stopTransfersToCore")
        XCTAssertEqual(row.state, .notPaused)
        XCTAssertEqual(row.stateText, "Not paused")
        XCTAssertEqual(row.flipShareText, "No evonode has flipped it")
        XCTAssertEqual(row.pauseTiersSpentText, "Pause tiers spent: 0")
        XCTAssertNil(row.lastPauseEndedText)
    }

    func testShouldShowAPauseRustReportsAsRunningWithItsEnd() throws {
        let row = presented(try decodedStatus(
            flipped: 120, total: 450, pauseTiersFired: 1,
            pausedUntilMs: 1_800_000_000_000, paused: true
        ))
        XCTAssertEqual(row.state, .paused(until: Self.date(ms: 1_800_000_000_000)))
        XCTAssertEqual(row.stateText, "Paused until <1800000000000>")
        XCTAssertEqual(row.flipShareText, "Flipped by 120 of 450 evonodes (26.6%)")
        XCTAssertEqual(row.pauseTiersSpentText, "Pause tiers spent: 1")
        XCTAssertNil(row.lastPauseEndedText)
    }

    /// Whether a pause runs is Rust's `paused`, never `pausedUntilMs` against
    /// the device clock: a pause ending in 2100 that Rust reports ended reads
    /// as ended.
    func testShouldShowAnEndedPauseFromRustsAnswerNotTheDeviceClock() throws {
        let row = presented(try decodedStatus(
            flipped: 120, total: 450, pauseTiersFired: 1,
            pausedUntilMs: 4_102_444_800_000, paused: false
        ))
        XCTAssertEqual(row.state, .notPaused)
        XCTAssertEqual(row.stateText, "Not paused")
        XCTAssertEqual(row.lastPauseEndedText, "Last pause ended <4102444800000>")

        // And a pause whose end the device clock has passed still runs when
        // Rust says it does.
        let running = presented(try decodedStatus(pausedUntilMs: 1_000, paused: true))
        XCTAssertEqual(running.stateText, "Paused until <1000>")
        XCTAssertNil(running.lastPauseEndedText)
    }

    /// Off as Rust writes it after a pause that had not ended: `paused`
    /// false, the pause's end kept, every tier spent.
    func testShouldShowOffWithEveryTierSpentAndNoLastPause() throws {
        let row = presented(try decodedStatus(
            flipped: 400, total: 450, pauseTiersFired: 3,
            pausedUntilMs: 1_800_864_000_000, paused: false, offSinceMs: 1_800_000_000_000
        ))
        XCTAssertEqual(row.state, .off(since: Self.date(ms: 1_800_000_000_000)))
        XCTAssertEqual(row.stateText, "Off since <1800000000000>")
        XCTAssertEqual(row.flipShareText, "Flipped by 400 of 450 evonodes (88.8%)")
        XCTAssertEqual(row.pauseTiersSpentText, "Pause tiers spent: 3")
        XCTAssertNil(row.lastPauseEndedText)
    }

    func testShouldCutTheShareRatherThanRoundItUp() {
        // 2/3 less one evonode in 3,000 is 66.633...%: never "66.7%".
        XCTAssertEqual(
            EmergencySwitchUI.flipShareText(flipped: 1_999, total: 3_000, locale: Self.english),
            "Flipped by 1999 of 3000 evonodes (66.6%)"
        )
        XCTAssertEqual(
            EmergencySwitchUI.flipShareText(flipped: 1, total: 4, locale: Self.english),
            "Flipped by 1 of 4 evonodes (25%)"
        )
        XCTAssertEqual(
            EmergencySwitchUI.flipShareText(flipped: 1, total: 1, locale: Self.english),
            "Flipped by 1 of 1 evonode (100%)"
        )
    }

    func testShouldSplitAnyCamelCaseNameIntoWords() {
        XCTAssertEqual(EmergencySwitchUI.displayName("keyTypeBls12381"), "Key Type Bls12381")
        XCTAssertEqual(
            EmergencySwitchUI.displayName("keyTypeMlDsa65EcdsaP384"),
            "Key Type Ml Dsa65 Ecdsa P384"
        )
        XCTAssertEqual(EmergencySwitchUI.displayName("shieldedPools"), "Shielded Pools")
        // A name a later protocol version adds needs no Swift change.
        XCTAssertEqual(EmergencySwitchUI.displayName("someFutureSwitch2"), "Some Future Switch2")
        XCTAssertEqual(EmergencySwitchUI.displayName(""), "")
    }

    func testShouldSummariseAllClearOrCountOffAndPaused() throws {
        let clear = [
            statusJSON(),
            statusJSON(name: "platformAddressSpends", pausedUntilMs: 1_000, paused: false),
        ]
        XCTAssertEqual(EmergencySwitchUI.summary(of: try decodedSnapshot(clear)), .allClear(total: 2))
        XCTAssertEqual(
            EmergencySwitchUI.summaryText(.allClear(total: 2)),
            "All clear: none of the 2 switches listed is paused or off"
        )

        let incident = clear + [
            statusJSON(name: "shieldedPools", pausedUntilMs: 2_000, paused: true),
            // Off after a pause that had not ended: Rust writes it not paused.
            statusJSON(name: "keyTypeBls12381", pausedUntilMs: 2_000, paused: false, offSinceMs: 1_000),
        ]
        let summary = EmergencySwitchUI.summary(of: try decodedSnapshot(incident))
        XCTAssertEqual(summary, .incident(off: 1, paused: 1, total: 4))
        XCTAssertEqual(EmergencySwitchUI.summaryText(summary), "1 off, 1 paused of 4 switches listed")
        XCTAssertEqual(
            EmergencySwitchUI.summaryText(.incident(off: 0, paused: 1, total: 1)),
            "1 paused of 1 switch listed"
        )
    }

    /// The block the read describes, its height, time and protocol version,
    /// whatever the list holds.
    func testShouldNameTheBlockTheReadDescribes() throws {
        let snapshot = try decodedSnapshot([statusJSON()], blockHeight: 1234, blockTimeMs: 1_800_000_000_000)
        XCTAssertEqual(snapshot.blockTime, Self.date(ms: 1_800_000_000_000))
        XCTAssertEqual(
            EmergencySwitchUI.blockText(of: snapshot, formatDate: Self.formatDate),
            "As of block 1234 · <1800000000000> · protocol version 16"
        )
        let empty = try decodedSnapshot([], blockHeight: 7, blockTimeMs: 1_000)
        XCTAssertEqual(
            EmergencySwitchUI.blockText(of: empty, formatDate: Self.formatDate),
            "As of block 7 · <1000> · protocol version 16"
        )
    }

    func testShouldWriteATimeInTheLocaleWithItsTimeZone() throws {
        let date = Self.date(ms: 1_800_000_000_000) // 2027-01-15 08:00 UTC
        let utc = try XCTUnwrap(TimeZone(identifier: "UTC"))
        let tokyo = try XCTUnwrap(TimeZone(identifier: "Asia/Tokyo"))
        let inUTC = EmergencySwitchUI.dateText(date, locale: Self.english, timeZone: utc)
        let inTokyo = EmergencySwitchUI.dateText(date, locale: Self.english, timeZone: tokyo)
        XCTAssertTrue(inUTC.contains("Jan 15, 2027"), inUTC)
        XCTAssertTrue(inUTC.contains("8:00"), inUTC)
        XCTAssertTrue(inUTC.contains("UTC") || inUTC.contains("GMT"), inUTC)
        XCTAssertTrue(inTokyo.contains("5:00"), inTokyo)
        XCTAssertNotEqual(inUTC, inTokyo)
    }
}
