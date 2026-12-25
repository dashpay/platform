import XCTest

/// Of two `.alert(item:)` attached to the same view SwiftUI presents only the
/// last one, so a refusal shown through the first is never seen. The compiler
/// takes it, so this reads the app's sources: a view has at most one, and a
/// form that says more than one thing uses `.formAlert` (`FormAlert`).
final class FormAlertUseTests: XCTestCase {
    func testShouldAttachAtMostOneItemAlertToAView() throws {
        let app = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("SwiftExampleApp")
        let files = try XCTUnwrap(
            FileManager.default.enumerator(at: app, includingPropertiesForKeys: nil))
        var read = 0
        for case let file as URL in files where file.pathExtension == "swift" {
            read += 1
            let source = try String(contentsOf: file, encoding: .utf8)
            for stacked in Self.stackedAlerts(in: source) {
                XCTFail("\(file.lastPathComponent):\(stacked) attaches a second .alert(item:) to the same view")
            }
        }
        XCTAssertGreaterThan(read, 100, "the app's sources were not found")
    }

    func testShouldTellStackedAlertsFromAlertsOnDifferentViews() {
        let stacked = """
            Form {
            }
            .alert(item: $first) { _ in
                Alert(title: Text("a"))
            }
            .navigationTitle("b")
            .alert(item: $second) { _ in
                Alert(title: Text("c"))
            }
            """
        XCTAssertEqual(Self.stackedAlerts(in: stacked), [7])
        let mixed = stacked.replacingOccurrences(of: ".alert(item: $second)", with: ".formAlert($second)")
        XCTAssertEqual(Self.stackedAlerts(in: mixed), [7])
        let apart = stacked.replacingOccurrences(of: ".navigationTitle(\"b\")", with: "Text(\"b\")")
        XCTAssertEqual(Self.stackedAlerts(in: apart), [])
    }

    /// The 1-based lines of an item alert that follows another one in the same
    /// chain of modifiers. A chain is the run of lines at one indentation that
    /// start with a dot; closing brackets, comments and deeper lines belong to it.
    static func stackedAlerts(in source: String) -> [Int] {
        var alertsInChain: [Int: Int] = [:]
        var stacked: [Int] = []
        for (index, line) in source.components(separatedBy: "\n").enumerated() {
            let text = line.drop(while: { $0 == " " })
            guard !text.isEmpty, !text.hasPrefix("//"), !text.hasPrefix("#") else { continue }
            let indent = line.count - text.count
            alertsInChain = alertsInChain.filter { $0.key <= indent }
            if text.hasPrefix(".alert(item:") || text.hasPrefix(".formAlert(") {
                alertsInChain[indent, default: 0] += 1
                if alertsInChain[indent, default: 0] > 1 { stacked.append(index + 1) }
            } else if !text.hasPrefix("."), !text.hasPrefix("}"), !text.hasPrefix(")") {
                alertsInChain[indent] = nil
            }
        }
        return stacked
    }
}
