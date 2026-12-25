import Foundation
import SwiftDashSDK

/// How the Emergency Switches screen words what `SDK.emergencySwitches()`
/// returns.
///
/// Every fact comes from Rust: the block that answered, which switches
/// exist and their names, the counts, and whether a switch is paused or off
/// (`EmergencySwitchStatus.paused` and `.off`, decided for the time of the
/// block that answered). This only turns them into text: it names no
/// switch and compares no time with the device clock.
enum EmergencySwitchUI {

    /// Where a switch stands. Rust never reports a switch both off and
    /// paused, so this only reads its flags.
    enum State: Equatable {
        /// Off for good, since the given time.
        case off(since: Date?)
        /// Paused until the given time.
        case paused(until: Date?)
        case notPaused
    }

    /// The summary line above the list.
    enum Summary: Equatable {
        /// No switch is off or paused.
        case allClear(total: Int)
        /// Some switch is off or paused.
        case incident(off: Int, paused: Int, total: Int)
    }

    /// The text of one row.
    struct Row: Equatable {
        /// The switch's name, split into words.
        let title: String
        /// The switch's camelCase name as Rust returns it, the name a vote
        /// and the flips read take.
        let name: String
        let state: State
        let stateText: String
        let flipShareText: String
        let pauseTiersSpentText: String
        /// When the last pause ended; `nil` while the switch is off or
        /// paused, or when no pause ever fired.
        let lastPauseEndedText: String?
    }

    static func state(of status: EmergencySwitchStatus) -> State {
        if status.off { return .off(since: status.offSince) }
        if status.paused { return .paused(until: status.pausedUntil) }
        return .notPaused
    }

    /// The row of `status`.
    ///
    /// - Parameters:
    ///   - formatDate: Writes a time; ``dateText(_:locale:timeZone:)`` on
    ///     screen.
    ///   - locale: The locale the share's percentage is written in.
    static func row(
        for status: EmergencySwitchStatus,
        formatDate: (Date) -> String = { EmergencySwitchUI.dateText($0) },
        locale: Locale = .current
    ) -> Row {
        let current = Self.state(of: status)
        let lastPauseEndedText: String?
        if current == .notPaused, let pausedUntil = status.pausedUntil {
            lastPauseEndedText = "Last pause ended \(formatDate(pausedUntil))"
        } else {
            lastPauseEndedText = nil
        }
        return Row(
            title: Self.displayName(status.emergencySwitch),
            name: status.emergencySwitch,
            state: current,
            stateText: Self.stateText(current, formatDate: formatDate),
            flipShareText: Self.flipShareText(
                flipped: status.flippedEvonodes,
                total: status.totalEvonodes,
                locale: locale
            ),
            pauseTiersSpentText: "Pause tiers spent: \(status.pauseTiersFired)",
            lastPauseEndedText: lastPauseEndedText
        )
    }

    static func stateText(_ state: State, formatDate: (Date) -> String) -> String {
        switch state {
        case .off(let since):
            return since.map { "Off since \(formatDate($0))" } ?? "Off"
        case .paused(let until):
            return until.map { "Paused until \(formatDate($0))" } ?? "Paused"
        case .notPaused:
            return "Not paused"
        }
    }

    /// A camelCase name split into capitalized words, for any name:
    /// `"stopTransfersToCore"` reads "Stop Transfers To Core". A word starts
    /// at a capital that follows a lowercase letter or a digit.
    static func displayName(_ name: String) -> String {
        var words: [String] = []
        var word = ""
        var previous: Character?
        for character in name {
            if character.isUppercase, let previous, previous.isLowercase || previous.isNumber {
                words.append(word)
                word = ""
            }
            word.append(character)
            previous = character
        }
        if !word.isEmpty { words.append(word) }
        guard let first = words.first else { return name }
        words[0] = first.prefix(1).uppercased() + first.dropFirst()
        return words.joined(separator: " ")
    }

    /// "Flipped by N of M evonodes", with the share as a percentage when M
    /// is above zero. The percentage is cut, never rounded up, so it never
    /// reads as a share the evonodes have not reached.
    static func flipShareText(flipped: UInt32, total: UInt32, locale: Locale = .current) -> String {
        guard total > 0 else {
            return flipped == 0 ? "No evonode has flipped it" : "Flipped by \(flipped) evonodes"
        }
        let evonodes = total == 1 ? "evonode" : "evonodes"
        let share = Double(flipped) / Double(total)
        let percent = share.formatted(
            .percent
                .precision(.fractionLength(0...1))
                .rounded(rule: .towardZero)
                .locale(locale)
        )
        return "Flipped by \(flipped) of \(total) \(evonodes) (\(percent))"
    }

    static func summary(of snapshot: EmergencySwitchSnapshot) -> Summary {
        let switches = snapshot.switches
        let off = switches.filter(\.off).count
        let paused = switches.filter(\.paused).count
        if off == 0 && paused == 0 { return .allClear(total: switches.count) }
        return .incident(off: off, paused: paused, total: switches.count)
    }

    /// The block a read describes, shown next to the summary and kept while
    /// a refresh runs: "As of block 1234 · <time> · protocol version 16".
    ///
    /// - Parameter formatDate: Writes the block's time;
    ///   ``dateText(_:locale:timeZone:)`` on screen.
    static func blockText(
        of snapshot: EmergencySwitchSnapshot,
        formatDate: (Date) -> String = { EmergencySwitchUI.dateText($0) }
    ) -> String {
        "As of block \(snapshot.blockHeight) · \(formatDate(snapshot.blockTime))"
            + " · protocol version \(snapshot.protocolVersion)"
    }

    static func summaryText(_ summary: Summary) -> String {
        switch summary {
        case .allClear(let total):
            return "All clear: none of the \(switchCount(total)) is paused or off"
        case .incident(let off, let paused, let total):
            var parts: [String] = []
            if off > 0 { parts.append("\(off) off") }
            if paused > 0 { parts.append("\(paused) paused") }
            return parts.joined(separator: ", ") + " of \(switchCount(total))"
        }
    }

    /// A time in `locale`, with its time zone: "Jan 15, 2027, 9:00 AM GMT+1"
    /// in English.
    static func dateText(
        _ date: Date,
        locale: Locale = .current,
        timeZone: TimeZone = .current
    ) -> String {
        let formatter = DateFormatter()
        formatter.locale = locale
        formatter.timeZone = timeZone
        formatter.setLocalizedDateFormatFromTemplate("yMMMdjmz")
        return formatter.string(from: date)
    }

    /// The count names the switches listed, the ones this SDK knows at the block's protocol
    /// version, rather than claiming to be every switch the network has.
    private static func switchCount(_ count: Int) -> String {
        count == 1 ? "1 switch listed" : "\(count) switches listed"
    }
}
