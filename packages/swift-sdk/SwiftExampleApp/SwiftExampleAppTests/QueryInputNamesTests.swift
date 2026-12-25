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
        let text = try String(contentsOf: source, encoding: .utf8)
        let read = Self.inputNamesRead(in: text)

        XCTAssertFalse(read.isEmpty)
        XCTAssertEqual(
            Set(read.keys), Self.queriesWithAForm(in: text),
            "a query has a form and is not read, or the other way round"
        )
        for (query, names) in read {
            XCTAssertEqual(
                names, Set(QueryDetailView.inputFields(for: query).map(\.name)),
                "\(query) reads other inputs than its form offers"
            )
        }
    }

    /// The input names each query reads. What a function reads before its
    /// first case counts for all its cases.
    static func inputNamesRead(in source: String) -> [String: Set<String>] {
        let reading = source.components(separatedBy: "static func inputFields(")[0]
        var read: [String: Set<String>] = [:]
        for function in reading.components(separatedBy: "\n    private func perform").dropFirst() {
            let (before, cases) = cases(of: function)
            for (queries, text) in cases {
                for query in queries {
                    read[query] = names(in: before).union(names(in: text))
                }
            }
        }
        return read
    }

    /// The queries `inputFields` has a case for.
    static func queriesWithAForm(in source: String) -> Set<String> {
        let form = source.components(separatedBy: "static func inputFields(")[1]
        return Set(cases(of: form).cases.flatMap(\.queries))
    }

    /// The text of `function` before its first `case "..."`, and each case's
    /// queries (`case "a", "b":` names two) with its text.
    private static func cases(
        of function: String
    ) -> (before: String, cases: [(queries: [String], text: String)]) {
        let body = function.components(separatedBy: "\n    }\n")[0]
        let parts = body.components(separatedBy: "\n        case \"")
        return (parts[0], parts.dropFirst().map { part in
            let label = "\"" + part.components(separatedBy: "\":")[0] + "\""
            return (label.matches(of: #/"(\w+)"/#).map { String($0.output.1) }, part)
        })
    }

    private static func names(in text: String) -> Set<String> {
        let reads = #/(?:[iI]nputs\[|\(inputs, |number\()"(\w+)"/#
        var names = Set(text.matches(of: reads).map { String($0.output.1) })
        if text.contains("moderationLimit(inputs)") { names.insert("limit") }
        return names
    }
}
