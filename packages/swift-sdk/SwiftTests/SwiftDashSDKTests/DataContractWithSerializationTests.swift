import Foundation
import XCTest

@testable import SwiftDashSDK

/// `SDK.dataContractGetWithSerialization(id:)` against the FFI mock with no
/// vectors: nothing reaches the network, so only its refusals and its error
/// path are checked here.
final class DataContractWithSerializationTests: XCTestCase {

  override class func setUp() {
    super.setUp()
    SDK.initialize()
  }

  /// Cut at the NUL, the id would name a different contract.
  @MainActor
  func testAnIdHoldingANulIsRefusedBeforeTheFetch() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    do {
      _ = try await sdk.dataContractGetWithSerialization(
        id: "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec\u{0}x")
      XCTFail("an id holding a NUL must be refused")
    } catch SDKError.invalidParameter {
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }

  /// The FFI refuses an id that is not base58 as an invalid parameter, and
  /// that typed error reaches the caller.
  @MainActor
  func testAMalformedIdIsRefusedAsAnInvalidParameter() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    do {
      _ = try await sdk.dataContractGetWithSerialization(id: "not-base58-0OIl")
      XCTFail("a malformed id must be refused")
    } catch SDKError.invalidParameter {
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }

  /// With no recorded responses the fetch fails; it never returns data.
  @MainActor
  func testTheFetchSurfacesTheFFIError() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    do {
      _ = try await sdk.dataContractGetWithSerialization(
        id: "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec")
      XCTFail("the fetch should fail without recorded responses")
    } catch is SDKError {
    } catch {
      XCTFail("expected an SDKError, got \(error)")
    }
  }
}
