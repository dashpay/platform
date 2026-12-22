import Foundation
import XCTest

@testable import SwiftDashSDK

/// The argument checks of `SDK.documentList`, which run before any FFI call.
/// Run against the FFI mock with no vectors: a call that got past them would
/// fail fetching the contract with `.internalError`, so an
/// `.invalidParameter` shows the refusal came first.
final class DocumentListArgumentTests: XCTestCase {

  override class func setUp() {
    super.setUp()
    SDK.initialize()
  }

  func testStartAtIsReadAsAnUnsigned32BitPosition() throws {
    XCTAssertEqual(try SDK.documentSearchStartAt(nil), 0)
    XCTAssertEqual(try SDK.documentSearchStartAt("0"), 0)
    XCTAssertEqual(try SDK.documentSearchStartAt("7"), 7)
    XCTAssertEqual(try SDK.documentSearchStartAt("4294967295"), UInt32.max)
  }

  /// Text that is not a position is refused, never read as 0 or wrapped (the
  /// old code read bad text as 0 and could overflow on `+ 1`).
  func testStartAtThatIsNotAPositionIsRefused() {
    for startAt in ["", "abc", "-1", "1.5", "4294967296", "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"] {
      XCTAssertThrowsError(try SDK.documentSearchStartAt(startAt), startAt) { error in
        guard case SDKError.invalidParameter = error else {
          return XCTFail("expected SDKError.invalidParameter for \(startAt), got \(error)")
        }
      }
    }
  }

  @MainActor
  func testABadStartAtIsRefusedBeforeAnyRequest() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    for startAt in ["abc", "4294967296"] {
      do {
        _ = try await sdk.documentList(
          dataContractId: DPNSVotePoll.contractId,
          documentType: DPNSVotePoll.documentTypeName,
          startAt: startAt)
        XCTFail("documentList should refuse startAt \(startAt)")
      } catch SDKError.invalidParameter {
      } catch {
        XCTFail("expected SDKError.invalidParameter for \(startAt), got \(error)")
      }
    }
  }

  /// Cut at the NUL, Rust would read a different cursor or filter.
  @MainActor
  func testAStringHoldingANulIsRefusedBeforeAnyRequest() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    do {
      _ = try await sdk.documentList(
        dataContractId: DPNSVotePoll.contractId,
        documentType: DPNSVotePoll.documentTypeName,
        startAfter: "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec\u{0}x")
      XCTFail("documentList should refuse a startAfter holding a NUL")
    } catch SDKError.invalidParameter {
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }
}
