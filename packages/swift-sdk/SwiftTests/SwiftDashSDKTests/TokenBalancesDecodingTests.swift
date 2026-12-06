import Foundation
import XCTest
@testable import SwiftDashSDK

/// The balances a paid token write (transfer, burn, mint) returns. The write
/// already happened, so anything that does not decode carries Rust's handback
/// class instead of passing for a (partial) result.
final class TokenBalancesDecodingTests: XCTestCase {
    private let tokenId = Data(repeating: 0x07, count: 32)

    func testShouldDecodeBalancesKeyedByAThirtyTwoByteIdentifier() throws {
        let json = "{\"\(tokenId.toBase58String())\":\"18446744073709551615\"}"
        XCTAssertEqual(
            try ManagedPlatformWallet.decodeTokenBalances(json),
            [tokenId: UInt64.max]
        )
        XCTAssertEqual(try ManagedPlatformWallet.decodeTokenBalances("{}"), [:])
    }

    /// Base58 decodes any width ("1" is one byte), so a short or long key is
    /// refused like an unreadable amount or a payload that is not an object.
    func testShouldRefuseAnUnreadableRowWithTheHandbackClass() {
        let short = Data(repeating: 0x07, count: 31).toBase58String()
        let long = Data(repeating: 0x07, count: 33).toBase58String()
        for json in [
            "{\"1\":\"5\"}",
            "{\"\(short)\":\"5\"}",
            "{\"\(long)\":\"5\"}",
            "{\"\(tokenId.toBase58String())\":\"-1\"}",
            "{\"\(tokenId.toBase58String())\":5}",
            "[]",
        ] {
            XCTAssertThrowsError(try ManagedPlatformWallet.decodeTokenBalances(json), json) { error in
                guard case PlatformWalletError.deserialization(_, let payment) = error else {
                    return XCTFail("\(json): expected a deserialization error, got \(error)")
                }
                XCTAssertEqual(payment, .handbackFailure, json)
            }
        }
    }
}
