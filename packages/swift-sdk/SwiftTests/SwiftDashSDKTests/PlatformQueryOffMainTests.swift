import Foundation
import os
import XCTest

@testable import SwiftDashSDK

/// The blocking Platform queries run their FFI call on the SDK's query queue,
/// not on the caller's actor. Runs against the FFI mock with no vectors, so no
/// request ever reaches the network: a query that gets as far as DAPI fails
/// with a missing-expectation error.
final class PlatformQueryOffMainTests: XCTestCase {

  override class func setUp() {
    super.setUp()
    SDK.initialize()
  }

  @MainActor
  func testBlockingQueryRunsOffTheMainThread() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    let ranOnMainThread = try await sdk.performBlockingQuery { _ in
      Thread.isMainThread
    }

    XCTAssertFalse(ranOnMainThread)
  }

  /// While a query is parked in its FFI call, the caller's actor stays free:
  /// the main actor itself releases the parked query. If the query held the
  /// main actor, the release could not run and the wait would time out.
  @MainActor
  func testParkedQueryDoesNotHoldTheMainActor() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    let gate = DispatchSemaphore(value: 0)

    async let waitResult = sdk.performBlockingQuery { _ in
      gate.wait(timeout: .now() + 10) == .success
    }

    // Yield so the query can start, then release it from the main actor.
    try await Task.sleep(nanoseconds: 50_000_000)
    gate.signal()

    let released = try await waitResult
    XCTAssertTrue(released, "the parked query was not released by the main actor")
  }

  private struct MainHoldError: Error, CustomStringConvertible {
    let message: String
    var description: String { message }
  }

  /// Hold the main thread until the returned closure is called. The closure
  /// answers whether the hold was still in place when it was called: `false`
  /// means the hold timed out first, so the work done meanwhile may have
  /// waited for the main actor.
  private func holdMainThread() async throws -> @Sendable () -> Bool {
    let mainHeld = DispatchSemaphore(value: 0)
    let releaseMain = DispatchSemaphore(value: 0)
    let holdTimedOut = OSAllocatedUnfairLock(initialState: false)

    DispatchQueue.main.async {
      mainHeld.signal()
      if releaseMain.wait(timeout: .now() + 5) == .timedOut {
        holdTimedOut.withLock { $0 = true }
      }
    }
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
      DispatchQueue.global().async {
        if mainHeld.wait(timeout: .now() + 5) == .timedOut {
          releaseMain.signal()
          continuation.resume(
            throwing: MainHoldError(message: "the main queue never ran the hold"))
        } else {
          continuation.resume()
        }
      }
    }

    return {
      let stillHeld = !holdTimedOut.withLock { $0 }
      releaseMain.signal()
      return stillHeld
    }
  }

  /// `identityGet` and `dpnsGetUsername` make their FFI call without the
  /// main actor: the main thread is held for the whole of both calls, and
  /// each still returns (with the mock's missing-expectation error) before it
  /// is released. A call that needed the main actor would wait until the hold
  /// timed out.
  func testIdentityReadsDoNotNeedTheMainActor() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    let releaseMain = try await holdMainThread()

    do {
      _ = try await sdk.identityGet(identityId: "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk")
      XCTFail("identityGet should fail without recorded responses")
    } catch SDKError.invalidState {
      XCTFail("identityGet must reach the FFI, not fail on an unavailable SDK handle")
    } catch {}

    do {
      _ = try await sdk.dpnsGetUsername(
        identityId: "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk", limit: 1)
      XCTFail("dpnsGetUsername should fail without recorded responses")
    } catch SDKError.invalidState {
      XCTFail("dpnsGetUsername must reach the FFI, not fail on an unavailable SDK handle")
    } catch {}

    XCTAssertTrue(releaseMain(), "an identity read waited for the main actor")
  }

  /// `getCurrentEpoch`, `identityGetContractKeys` and
  /// `fetchKeysRemainingBudgets` make their FFI call without the main actor,
  /// checked the same way as the identity reads above.
  func testEpochContractKeysAndBudgetReadsDoNotNeedTheMainActor() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    let identityId = "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk"
    let releaseMain = try await holdMainThread()

    do {
      _ = try await sdk.getCurrentEpoch()
      XCTFail("getCurrentEpoch should fail without recorded responses")
    } catch SDKError.invalidState {
      XCTFail("getCurrentEpoch must reach the FFI, not fail on an unavailable SDK handle")
    } catch {}

    do {
      _ = try await sdk.identityGetContractKeys(
        identityIds: [identityId],
        contractId: DPNSVotePoll.contractId,
        documentType: nil,
        purposes: ["1", "2"])
      XCTFail("identityGetContractKeys should fail without recorded responses")
    } catch SDKError.invalidState {
      XCTFail("identityGetContractKeys must reach the FFI, not fail on an unavailable SDK handle")
    } catch {}

    do {
      _ = try await sdk.fetchKeysRemainingBudgets(identityId: identityId, keyIds: [10, 11])
      XCTFail("fetchKeysRemainingBudgets should fail without recorded responses")
    } catch SDKError.invalidState {
      XCTFail("fetchKeysRemainingBudgets must reach the FFI, not fail on an unavailable SDK handle")
    } catch {}

    XCTAssertTrue(
      releaseMain(), "an epoch, contract keys or key budgets read waited for the main actor")
  }

  /// No key ids is refused before any call is made.
  func testKeysRemainingBudgetsRefusesNoKeyIds() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    do {
      _ = try await sdk.fetchKeysRemainingBudgets(
        identityId: "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk", keyIds: [])
      XCTFail("fetchKeysRemainingBudgets should refuse an empty key id list")
    } catch SDKError.invalidParameter {
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }

  /// A budget arrives as a decimal string, and a key with no budget as null,
  /// which stays in the result as an entry holding `nil`.
  func testKeysRemainingBudgetsAnswerIsParsed() throws {
    let budgets = try SDK.parseKeysRemainingBudgets([
      "10": "400", "11": NSNull(), "12": "18446744073709551615",
    ])

    XCTAssertEqual(budgets.count, 3)
    XCTAssertEqual(budgets[10], .some(.some(400)))
    XCTAssertEqual(budgets[11], .some(.none))
    XCTAssertEqual(budgets[12], .some(.some(UInt64.max)))
  }

  /// A budget that is not a decimal string, or a key id that is not a
  /// number, is an unreadable answer and not a missing budget.
  func testKeysRemainingBudgetsAnswerRefusesWhatItCannotRead() {
    for answer: [String: Any] in [["10": 400], ["ten": "400"], ["10": "-1"]] {
      XCTAssertThrowsError(try SDK.parseKeysRemainingBudgets(answer)) { error in
        guard case SDKError.serializationError = error else {
          return XCTFail("expected SDKError.serializationError, got \(error)")
        }
      }
    }
  }

  /// The off-main entry points marshal their arguments, make the FFI call and
  /// surface its error from a main-actor caller. The mock has no recorded
  /// responses, so each one must fail rather than return data.
  @MainActor
  func testOffMainQueriesSurfaceFFIErrors() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    do {
      _ = try await sdk.documentList(
        dataContractId: DPNSVotePoll.contractId,
        documentType: DPNSVotePoll.documentTypeName,
        whereClause: #"[["normalizedParentDomainName","==","dash"]]"#,
        limit: 1)
      XCTFail("documentList should fail without recorded responses")
    } catch {}

    do {
      _ = try await sdk.dpnsCheckAvailability(name: "alice")
      XCTFail("dpnsCheckAvailability should fail without recorded responses")
    } catch {}

    do {
      _ = try await sdk.dpnsContestVoteStateOffMain(normalizedLabel: "a11ce")
      XCTFail("dpnsContestVoteStateOffMain should fail without recorded responses")
    } catch {}

    do {
      _ = try await sdk.dpnsContestIsOpenOffMain(normalizedLabel: "a11ce")
      XCTFail("dpnsContestIsOpenOffMain should fail without recorded responses")
    } catch {}

    do {
      _ = try await sdk.getContractGroupInfo(
        contractGroupId: "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8")
      XCTFail("getContractGroupInfo should fail without recorded responses")
    } catch SDKError.notFound(let message) where message == "Contract group not found" {
      XCTFail("a failed fetch must not be reported as a proved absence")
    } catch {}
  }

  /// A malformed contract group id is refused by the FFI as an invalid
  /// parameter before any request is made.
  @MainActor
  func testContractGroupInfoRejectsAMalformedId() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)

    do {
      _ = try await sdk.getContractGroupInfo(contractGroupId: "not-base58-0OIl")
      XCTFail("getContractGroupInfo should refuse a malformed id")
    } catch SDKError.invalidParameter {
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }

  /// `getTokenPreProgrammedDistributions` passes every argument to the FFI
  /// and makes the call without the main actor: with a well-formed token id
  /// and start point the FFI's own argument checks pass, and the call returns
  /// (with the mock's missing-expectation error) while the main thread is
  /// still held.
  func testTokenPreProgrammedDistributionsDoesNotNeedTheMainActor() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    let releaseMain = try await holdMainThread()

    do {
      _ = try await sdk.getTokenPreProgrammedDistributions(
        tokenId: "Hqyu8WcRwXCTwbNxdga4CN5gsVEGc67wng4TFzceyLUv",
        startTimeMs: 1_000,
        startRecipient: "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk",
        startRecipientIncluded: false,
        limit: 5)
      XCTFail("getTokenPreProgrammedDistributions should fail without recorded responses")
    } catch SDKError.invalidState {
      XCTFail(
        "getTokenPreProgrammedDistributions must reach the FFI, not fail on an unavailable SDK handle"
      )
    } catch SDKError.invalidParameter(let message) {
      XCTFail("well-formed arguments were refused: \(message)")
    } catch {}

    XCTAssertTrue(releaseMain(), "the pre-programmed distributions read waited for the main actor")
  }

  /// The FFI owns the argument rules of the pre-programmed distributions
  /// query: a malformed token id, a malformed start recipient, and a start
  /// recipient given without a start time are each refused there as an
  /// invalid parameter, before any request is made.
  func testTokenPreProgrammedDistributionsSurfacesTheFFIsRefusals() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    let tokenId = "Hqyu8WcRwXCTwbNxdga4CN5gsVEGc67wng4TFzceyLUv"
    let recipient = "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk"

    do {
      _ = try await sdk.getTokenPreProgrammedDistributions(tokenId: "not-base58-0OIl")
      XCTFail("a malformed token id should be refused")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("Invalid token ID"), message)
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }

    do {
      _ = try await sdk.getTokenPreProgrammedDistributions(
        tokenId: tokenId, startTimeMs: 1_000, startRecipient: "not-base58-0OIl")
      XCTFail("a malformed start recipient should be refused")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("Invalid start recipient"), message)
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }

    do {
      _ = try await sdk.getTokenPreProgrammedDistributions(
        tokenId: tokenId, startRecipient: recipient)
      XCTFail("a start recipient without a start time should be refused")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("start_time_ms is zero"), message)
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }

  /// A token id or start recipient with an embedded NUL cannot cross the C
  /// boundary whole, so it is refused instead of being sent cut short.
  func testTokenPreProgrammedDistributionsRefusesAnEmbeddedNul() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    let tokenId = "Hqyu8WcRwXCTwbNxdga4CN5gsVEGc67wng4TFzceyLUv"

    do {
      _ = try await sdk.getTokenPreProgrammedDistributions(tokenId: tokenId + "\0tail")
      XCTFail("a token id with an embedded NUL should be refused")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("tokenId contains a NUL"), message)
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }

    do {
      _ = try await sdk.getTokenPreProgrammedDistributions(
        tokenId: tokenId,
        startTimeMs: 1_000,
        startRecipient: "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk\0tail")
      XCTFail("a start recipient with an embedded NUL should be refused")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("startRecipient contains a NUL"), message)
    } catch {
      XCTFail("expected SDKError.invalidParameter, got \(error)")
    }
  }

  /// The token at `position` of rs-sdk's test data contract `[3; 32]`.
  private func rsSdkTestTokenId(_ sdk: SDK, position: UInt16) throws -> String {
    try sdk.calculateTokenId(
      contractId: Data(repeating: 3, count: 32).toBase58String(), position: position)
  }

  /// The mock replays rs-sdk's recorded
  /// `test_token_pre_programmed_distributions_present` response, the SDK
  /// verifies its proof, and the schedule comes back decoded: three times,
  /// the first of them 1000 with 500 for identity `[1; 32]` and 300 for
  /// `[2; 32]`. Main actor, as in `FetchIdentityPublicKeysTests`.
  @MainActor
  func testTokenPreProgrammedDistributionsDecodesARecordedSchedule() async throws {
    let vectors = rsSdkVectors("test_token_pre_programmed_distributions_present")
    guard FileManager.default.fileExists(atPath: vectors) else {
      XCTFail("missing rs-sdk offline vectors at \(vectors)")
      return
    }
    let sdk = try SDK(mockVectorsDirectory: vectors)

    let schedule = try await sdk.getTokenPreProgrammedDistributions(
      tokenId: try rsSdkTestTokenId(sdk, position: 2))

    XCTAssertEqual(schedule.map { UInt64(jsonValue: $0["timestamp"]) }, [1_000, 5_000, 10_000])
    let first = try XCTUnwrap(schedule.first?["distributions"] as? [[String: Any]])
    var amounts: [String: UInt64] = [:]
    for entry in first {
      let recipient = try XCTUnwrap(entry["recipient_id"] as? String)
      amounts[recipient] = try XCTUnwrap(UInt64(jsonValue: entry["amount"]))
    }
    XCTAssertEqual(
      amounts,
      [
        Data(repeating: 1, count: 32).toBase58String(): 500,
        Data(repeating: 2, count: 32).toBase58String(): 300,
      ])
  }

  /// The recorded `test_token_pre_programmed_distributions_absent` response
  /// proves the token has no schedule, which is an empty list and not an
  /// error.
  @MainActor
  func testTokenPreProgrammedDistributionsReturnsEmptyForAProvedAbsence() async throws {
    let vectors = rsSdkVectors("test_token_pre_programmed_distributions_absent")
    guard FileManager.default.fileExists(atPath: vectors) else {
      XCTFail("missing rs-sdk offline vectors at \(vectors)")
      return
    }
    let sdk = try SDK(mockVectorsDirectory: vectors)

    let schedule = try await sdk.getTokenPreProgrammedDistributions(
      tokenId: try rsSdkTestTokenId(sdk, position: 0))

    XCTAssertTrue(schedule.isEmpty)
  }

  @MainActor
  func testDocumentHistoryPreservesNativeErrors() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    do {
      _ = try await sdk.documentGetHistory(
        dataContractId: "not-base58-0OIl",
        documentType: "note",
        documentId: "not-base58-0OIl")
      XCTFail("documentGetHistory should refuse a malformed id")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("Invalid contract ID"))
    } catch {
      XCTFail("expected the native SDKError.invalidParameter, got \(error)")
    }
  }

  @MainActor
  func testPendingRandomValuesPreserveNativeErrors() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    do {
      _ = try await sdk.documentGetPendingRandomValues(
        dataContractId: "not-base58-0OIl",
        documentType: "card",
        documentId: "not-base58-0OIl")
      XCTFail("documentGetPendingRandomValues should refuse a malformed id")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("Invalid contract ID"))
    } catch {
      XCTFail("expected the native SDKError.invalidParameter, got \(error)")
    }
  }

  @MainActor
  func testWaitForRandomValuesPreservesNativeErrors() async throws {
    let sdk = try SDK(mockVectorsDirectory: nil)
    do {
      _ = try await sdk.documentWaitForRandomValues(
        dataContractId: "not-base58-0OIl",
        documentType: "card",
        documentId: "not-base58-0OIl",
        timeoutMs: 50)
      XCTFail("documentWaitForRandomValues should refuse a malformed id")
    } catch SDKError.invalidParameter(let message) {
      XCTAssertTrue(message.contains("Invalid contract ID"))
    } catch {
      XCTFail("expected the native SDKError.invalidParameter, got \(error)")
    }
  }
}
