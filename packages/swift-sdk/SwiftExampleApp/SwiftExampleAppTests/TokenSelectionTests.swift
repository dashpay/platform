import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// A transition form's token choice keeps the token's position in its contract,
/// for the amount's scale and for the operation that is sent.
final class TokenSelectionTests: XCTestCase {
    private let contractId = Data(repeating: 7, count: 32)

    private func token(position: Int, decimals: Int) -> PersistentToken {
        let token = PersistentToken(
            contractId: contractId, position: position, name: "Token \(position)", baseSupply: "0")
        token.decimals = decimals
        return token
    }

    func testShouldKeepThePositionAndScaleOfTheChosenTokenOfAContract() throws {
        let tokens = [token(position: 0, decimals: 8), token(position: 1, decimals: 2)]
        let id = contractId.toBase58String()
        let first = try XCTUnwrap(TokenSelection("\(id):0"))
        let second = try XCTUnwrap(TokenSelection("\(id):1"))

        XCTAssertEqual(first.contractId, id)
        XCTAssertEqual(first.position, 0)
        XCTAssertEqual(first.amount("1.5", in: tokens), 150_000_000)
        XCTAssertEqual(second.contractId, id)
        XCTAssertEqual(second.position, 1)
        XCTAssertEqual(second.amount("1.5", in: tokens), 150)
    }

    func testShouldReadNoAmountForATokenThatIsNotStored() throws {
        let selection = try XCTUnwrap(TokenSelection("\(contractId.toBase58String()):2"))
        XCTAssertNil(selection.amount("1", in: [token(position: 0, decimals: 8)]))
    }

    func testShouldRefuseTextThatNamesNoToken() {
        for text in ["", "abc", "abc:", ":0", "abc:x", "abc:-1", "abc:65536", "abc:1:2"] {
            XCTAssertNil(TokenSelection(text), text)
        }
    }
}
