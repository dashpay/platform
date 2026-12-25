import XCTest
@testable import SwiftExampleApp

/// A query's form declares its inputs by name and the query reads them by
/// name, in two places of `QueryDetailView`. A name that differs is sent
/// empty without any error of the app, so this compares the two for every
/// query, reading the names used from the view's source.
final class QueryInputNamesTests: XCTestCase {
    func testShouldReadEveryInputByTheNameItsFormDeclares() throws {
        let source = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("SwiftExampleApp/Views/QueryDetailView.swift")
        let read = Self.inputNamesRead(in: try String(contentsOf: source, encoding: .utf8))

        XCTAssertGreaterThan(read.count, 60, "the scan no longer finds the queries")
        for (query, names) in read {
            XCTAssertEqual(
                names, Set(QueryDetailView.inputFields(for: query).map(\.name)),
                "\(query) reads other inputs than its form offers"
            )
        }
    }

    /// The input names each `case "<query>":` reads, by query. What a function
    /// reads before its first case counts for all its cases.
    static func inputNamesRead(in source: String) -> [String: Set<String>] {
        let reading = source.components(separatedBy: "static func inputFields(")[0]
        var read: [String: Set<String>] = [:]
        for function in reading.components(separatedBy: "\n    private func perform").dropFirst() {
            let body = function.components(separatedBy: "\n    }\n")[0]
            let cases = body.components(separatedBy: "\n        case \"")
            for text in cases.dropFirst() {
                let query = String(text.prefix { $0 != "\"" })
                read[query] = names(in: cases[0]).union(names(in: text))
            }
        }
        return read
    }

    private static func names(in text: String) -> Set<String> {
        let reads = #/(?:[iI]nputs\[|\(inputs, |number\()"(\w+)"/#
        var names = Set(text.matches(of: reads).map { String($0.output.1) })
        if text.contains("moderationLimit(inputs)") { names.insert("limit") }
        return names
    }
}
