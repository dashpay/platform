import Foundation
import XCTest

@testable import SwiftDashSDK

/// `SDK.parsePrefundedSpecializedBalance(_:)`, the reader of the FFI's
/// `{"balance": N}` answer behind `getPrefundedSpecializedBalance(id:)`.
final class PrefundedSpecializedBalanceParseTests: XCTestCase {

  func testReadsTheBalanceTheFFIWrites() throws {
    XCTAssertEqual(try SDK.parsePrefundedSpecializedBalance(#"{"balance":0}"#), 0)
    XCTAssertEqual(try SDK.parsePrefundedSpecializedBalance(#"{"balance":123456789}"#), 123_456_789)
  }

  /// The FFI writes the number as Rust formats a `u64`, above the
  /// safe-integer ceiling included; it is read exactly.
  func testReadsAValueAboveTheSafeIntegerCeilingExactly() throws {
    XCTAssertEqual(
      try SDK.parsePrefundedSpecializedBalance(#"{"balance":9007199254740993}"#),
      9_007_199_254_740_993)
    XCTAssertEqual(
      try SDK.parsePrefundedSpecializedBalance(#"{"balance":18446744073709551615}"#),
      UInt64.max)
  }

  /// A value that is not an unsigned 64-bit integer is refused, never
  /// rounded, wrapped or read as 0.
  func testRefusesWhatIsNotAnUnsigned64BitBalance() {
    let answers = [
      #"{}"#,
      #"{"balance":-1}"#,
      #"{"balance":1.5}"#,
      #"{"balance":18446744073709551616}"#,
      #"{"balance":"5"}"#,
      #"{"balance":true}"#,
      #"{"balance":null}"#,
      "5",
      "",
    ]
    for answer in answers {
      XCTAssertThrowsError(try SDK.parsePrefundedSpecializedBalance(answer), answer) { error in
        guard case SDKError.serializationError = error else {
          return XCTFail("expected SDKError.serializationError for \(answer), got \(error)")
        }
      }
    }
  }
}
