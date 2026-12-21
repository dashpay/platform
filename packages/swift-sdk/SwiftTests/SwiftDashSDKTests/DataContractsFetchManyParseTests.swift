import Foundation
import XCTest

@testable import SwiftDashSDK

/// `SDK.parseDataContracts(_:ids:)`, the reader of the
/// `dash_sdk_data_contracts_fetch_many` answer behind
/// `dataContractGetMultiple(ids:)`: a JSON object mapping each base58 id to
/// its contract JSON, or to `null` when Platform proved it absent.
final class DataContractsFetchManyParseTests: XCTestCase {

    /// The contracts come back in the order asked, whatever order the answer
    /// holds them in; an id proved absent is left out.
    func testReadsTheContractsInTheOrderAskedAndLeavesOutAbsentOnes() throws {
        let answer = #"{"B":{"id":"B","version":2},"A":null,"C":{"id":"C","version":1}}"#

        let contracts = try SDK.parseDataContracts(answer, ids: ["C", "A", "B"])

        XCTAssertEqual(contracts.map { $0["id"] as? String }, ["C", "B"])
        XCTAssertEqual(contracts.map { ($0["version"] as? NSNumber)?.intValue }, [1, 2])
    }

    func testAnAnswerWithNoContractsReadsAsNone() throws {
        XCTAssertTrue(try SDK.parseDataContracts("{}", ids: []).isEmpty)
        XCTAssertTrue(try SDK.parseDataContracts(#"{"A":null}"#, ids: ["A"]).isEmpty)
        // An id the answer does not carry has no contract to return either.
        XCTAssertTrue(try SDK.parseDataContracts(#"{"B":null}"#, ids: ["A"]).isEmpty)
    }

    /// An answer that is not the id-to-contract object, or a contract that is
    /// not an object, is refused, never read as absent.
    func testRefusesWhatIsNotTheFetchManyAnswer() {
        let answers = [
            #"{"A":5}"#,
            #"{"A":"contract"}"#,
            #"{"A":[]}"#,
            #"{"A":true}"#,
            #"[{"id":"A"}]"#,
            "null",
            "",
        ]
        for answer in answers {
            XCTAssertThrowsError(try SDK.parseDataContracts(answer, ids: ["A"]), answer) { error in
                guard case SDKError.serializationError = error else {
                    return XCTFail("expected SDKError.serializationError for \(answer), got \(error)")
                }
            }
        }
    }
}
