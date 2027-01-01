import Foundation
import DashSDKFFI

private final class DPNSActiveContestsRequest: @unchecked Sendable {
  private enum Phase {
    case queued
    case running
    case cancelled
  }

  let sdk: SDK
  let sdkHandle: OpaquePointer

  private let lock = NSLock()
  private var phase = Phase.queued

  init(sdk: SDK, sdkHandle: OpaquePointer) {
    self.sdk = sdk
    self.sdkHandle = sdkHandle
  }

  func begin() -> Bool {
    lock.withLock {
      guard case .queued = phase else { return false }
      phase = .running
      return true
    }
  }

  func cancel() {
    lock.withLock { phase = .cancelled }
  }

  var isCancelled: Bool {
    lock.withLock {
      if case .cancelled = phase { return true }
      return false
    }
  }
}

// MARK: - DPNS contested-username browsing
//
// Typed reads for the *voter's* view of DPNS username contests: every open
// contest on the network, and the full vote state of one contest.
//
// These are deliberately separate from `ManagedPlatformWallet
// .fetchContestVoteState(identityId:label:)`, which is identity-scoped — it
// answers "is MY pending name being contested" and returns nothing for a
// label this identity is not contending in. A masternode operator browsing
// contests to vote on needs the network-wide view below.
//
// They are also separate from the untyped `dpnsGetContestedNonResolvedUsernames`
// / `dpnsGetContestedVoteState` dictionary wrappers in
// `FFI/PlatformQueryExtensions.swift`: those stringify each contender's tally
// into `"ResourceVote { … strength: N }"`, forcing callers to parse a number
// back out of a debug description. The FFI already provides `vote_count` as a
// `uint32_t`, so the typed reads here take it straight from the C struct.

@MainActor
extension SDK {

  /// Serializes the blocking active-contest FFI call on a GCD worker rather
  /// than occupying Swift's cooperative executor. Serial execution also lets
  /// canceled refreshes waiting behind an in-flight query skip entering Rust.
  nonisolated private static let activeContestsQueue = DispatchQueue(
    label: "org.dash.swiftdashsdk.dpns-active-contests",
    qos: .userInitiated
  )

  // MARK: - Label normalization

  /// Homograph-normalize a DPNS label the way Platform does before indexing
  /// it (`o` → `0`, `i`/`l` → `1`, lowercased): `"Alice"` → `"a11ce"`. It
  /// takes a bare label, not a full name: `"alice.dash"` is not stripped.
  ///
  /// Every read and write that addresses a vote poll by label must use the
  /// normalized form — Platform stores nothing under the raw form.
  ///
  /// Normalization is protocol behavior and is owned by Rust
  /// (`dash_sdk::platform::dpns_usernames::convert_to_homograph_safe_chars`,
  /// reached through `dash_sdk_dpns_normalize_username`). This throws rather
  /// than falling back to a Swift reimplementation: a second copy of the
  /// mapping would drift from the canonical one and silently address a poll
  /// that does not exist.
  public func dpnsNormalizeLabel(_ label: String) throws -> String {
    let result = label.withCString { dash_sdk_dpns_normalize_username($0) }

    if let error = result.error {
      let sdkError = SDKError.fromDashSDKError(error.pointee)
      dash_sdk_error_free(error)
      throw sdkError
    }
    guard let dataPtr = result.data else {
      throw SDKError.internalError("DPNS normalization returned no data")
    }

    let normalized = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
    dash_sdk_string_free(dataPtr.assumingMemoryBound(to: CChar.self))
    return normalized
  }

  // MARK: - Active contests

  /// Every DPNS username contest that is still open, with its contenders,
  /// tallies and end time.
  ///
  /// The Rust bridge lists current contests, then loads their vote states with
  /// bounded concurrency and an overall timeout. This async wrapper keeps that
  /// blocking FFI operation off the caller's actor. Cancellation is cooperative
  /// at the FFI boundary: it prevents work that has not entered Rust, but once
  /// the synchronous call starts this method waits for it to return (bounded by
  /// the Rust timeout), frees any result, then throws `CancellationError`.
  ///
  /// - Parameter limit: Maximum contests to return. The FFI has no
  ///   start-after cursor on this query, so this is a hard ceiling, not a
  ///   page size — raise it rather than trying to page.
  /// - Returns: Contests sorted by normalized label. Empty when nothing is
  ///   contested.
  public func dpnsActiveContests(limit: UInt32 = 200) async throws -> [DPNSContest] {
    guard let sdkHandle = handle else {
      throw SDKError.invalidState("SDK not initialized")
    }

    let request = DPNSActiveContestsRequest(sdk: self, sdkHandle: sdkHandle)

    return try await withTaskCancellationHandler {
      try Task.checkCancellation()

      let contests = try await withCheckedThrowingContinuation {
        (continuation: CheckedContinuation<[DPNSContest], Error>) in
        Self.activeContestsQueue.async {
          guard request.begin() else {
            continuation.resume(throwing: CancellationError())
            return
          }

          // `SDK` owns its handle; pin it until the synchronous FFI call has
          // returned and any owned result has been copied and freed.
          let contests: [DPNSContest]? = withExtendedLifetime(request.sdk) {
            guard let listPtr = dash_sdk_dpns_get_contested_non_resolved_usernames(
              request.sdkHandle, limit
            ) else { return nil }
            return Self.consumeContestedNamesList(listPtr)
          }

          // The FFI call cannot be interrupted. Check only after consuming the
          // result so cancellation cannot leak an allocated list.
          if request.isCancelled {
            continuation.resume(throwing: CancellationError())
          } else if let contests {
            continuation.resume(returning: contests)
          } else {
            continuation.resume(
              throwing: SDKError.internalError("Failed to fetch contested DPNS usernames")
            )
          }
        }
      }
      // Cover cancellation after the worker's check but before this task resumes.
      try Task.checkCancellation()
      return contests
    } onCancel: {
      request.cancel()
    }
  }

  /// The open contests **this identity is contending in** — the "how are my
  /// own username requests doing" view, where ``dpnsActiveContests(limit:)`` is
  /// the network-wide one.
  ///
  /// - Parameters:
  ///   - identityId: Base58 identity id.
  ///   - limit: Maximum contests to return.
  public func dpnsContestsForIdentity(
    identityId: String,
    limit: UInt32 = 100
  ) throws -> [DPNSContest] {
    guard let handle = handle else {
      throw SDKError.invalidState("SDK not initialized")
    }
    guard let listPtr = identityId.withCString({ idPtr in
      dash_sdk_dpns_get_non_resolved_contests_for_identity(handle, idPtr, limit)
    }) else {
      throw SDKError.internalError("Failed to fetch contested DPNS usernames for identity")
    }
    return Self.consumeContestedNamesList(listPtr)
  }

  /// ``dpnsContestsForIdentity(identityId:limit:)`` off the caller's actor:
  /// the same read on the shared Platform query queue, which the caller only
  /// awaits. `limit` caps the network's open contests **before** they are
  /// filtered by identity, so a capped read can miss this identity's; `0`, the
  /// default, reads them all.
  public nonisolated func dpnsOpenContests(
    contendedBy identityId: String,
    limit: UInt32 = 0
  ) async throws -> [DPNSContest] {
    try await performBlockingQuery { handle in
      // Refuses an embedded NUL: Rust would read only the id before it.
      let list = try withDecisionProposalCString(
        identityId, field: "identityId", invalid: SDKError.invalidParameter
      ) { idPtr in
        dash_sdk_dpns_get_non_resolved_contests_for_identity(handle, idPtr, limit)
      }
      guard let listPtr = list else {
        throw SDKError.internalError("Failed to fetch contested DPNS usernames for identity")
      }
      return Self.consumeContestedNamesList(listPtr)
    }
  }

  /// Copy a `DashSDKContestedNamesList` into Swift values and free it.
  ///
  /// Shared by both list queries — they return the same C shape, and a second
  /// hand-rolled reader would be one more place for the ownership rules and
  /// the null-label handling to drift.
  ///
  /// Takes ownership: the list is freed before returning, on every path.
  nonisolated private static func consumeContestedNamesList(
    _ listPtr: UnsafeMutablePointer<DashSDKContestedNamesList>
  ) -> [DPNSContest] {
    defer { dash_sdk_contested_names_list_free(listPtr) }

    let list = listPtr.pointee
    guard list.count > 0, let namesPtr = list.names else { return [] }

    var contests: [DPNSContest] = []
    contests.reserveCapacity(Int(list.count))

    for index in 0..<Int(list.count) {
      let entry = namesPtr[index]
      guard let namePtr = entry.name else { continue }
      let normalizedLabel = String(cString: namePtr)

      let info = entry.contest_info
      var contenders: [DPNSContender] = []
      if info.contender_count > 0, let contendersPtr = info.contenders {
        contenders.reserveCapacity(Int(info.contender_count))
        for contenderIndex in 0..<Int(info.contender_count) {
          if let contender = Self.contender(from: contendersPtr[contenderIndex]) {
            contenders.append(contender)
          }
        }
      }

      // Ordered and de-duplicated on the Rust side; copied verbatim.
      var requestedLabels: [String] = []
      if info.requested_label_count > 0, let labelsPtr = info.requested_labels {
        requestedLabels.reserveCapacity(Int(info.requested_label_count))
        for labelIndex in 0..<Int(info.requested_label_count) {
          guard let labelPtr = labelsPtr[labelIndex] else { continue }
          requestedLabels.append(String(cString: labelPtr))
        }
      }

      contests.append(
        DPNSContest(
          normalizedLabel: normalizedLabel,
          // `end_time` is milliseconds since epoch; the FFI reports 0 when it
          // has none. Keep that as `nil` rather than rendering 1970.
          endTime: Self.date(fromSentinelMilliseconds: info.end_time),
          hasWinner: info.has_winner,
          abstainVotes: info.abstain_votes,
          lockVotes: info.lock_votes,
          contenders: contenders,
          requestedLabels: requestedLabels))
    }

    return contests.sorted { $0.normalizedLabel < $1.normalizedLabel }
  }

  /// One C contender as a Swift value; copies, never frees (the list owner
  /// frees). `nil` without an identity id.
  ///
  /// `internal` so the decoder tests can build a `DashSDKContender` by hand
  /// without a live list.
  nonisolated static func contender(from contender: DashSDKContender) -> DPNSContender? {
    guard let idPtr = contender.identity_id else { return nil }
    // `label` is null when the SDK could not decode that contender's
    // document — a missing display name, not a reason to drop the row.
    let displayLabel = contender.label.map { String(cString: $0) }
    return DPNSContender(
      identityId: String(cString: idPtr),
      voteTally: contender.vote_count,
      displayLabel: displayLabel?.isEmpty == false ? displayLabel : nil,
      // The flag alone says whether the SDK decoded a date.
      createdAt: contender.has_created_at ? date(milliseconds: contender.created_at) : nil)
  }

  /// Milliseconds since the epoch as a `Date`; `nil` for 0, the FFI's "none"
  /// for a timestamp field without a presence flag (`end_time`). A field that
  /// has a flag or can be omitted (`created_at`) does not go through this.
  nonisolated static func date(fromSentinelMilliseconds milliseconds: UInt64) -> Date? {
    milliseconds > 0 ? date(milliseconds: milliseconds) : nil
  }

  /// Milliseconds since the epoch as a `Date`, 0 included.
  nonisolated static func date(milliseconds: UInt64) -> Date {
    Date(timeIntervalSince1970: Double(milliseconds) / 1000)
  }

  /// A JSON millisecond timestamp as a `Date`. The member's presence is what
  /// says a date exists, so 0 is the epoch rather than "none"; `nil` when it
  /// is missing or not a non-negative integer. `JSONSerialization` hands
  /// booleans and floats back as `NSNumber` too, and a negative value would
  /// wrap through `uint64Value`, so all three are refused. The SDK writes the
  /// member as a JSON integer.
  nonisolated static func date(fromJSONMilliseconds value: Any?) -> Date? {
    guard let number = value as? NSNumber,
          CFGetTypeID(number) != CFBooleanGetTypeID(),
          !CFNumberIsFloatType(number),
          number.int64Value >= 0 else { return nil }
    return date(milliseconds: number.uint64Value)
  }

  // MARK: - One contest's vote state

  /// Full vote state for a single contest: contenders with tallies, the
  /// abstain and lock tallies, and the resolution outcome.
  ///
  /// - Parameters:
  ///   - normalizedLabel: Homograph-normalized label — pass the value from
  ///     ``dpnsNormalizeLabel(_:)`` or a label returned by
  ///     ``dpnsActiveContests(limit:)`` (already normalized).
  ///   - limit: Maximum contenders to return.
  /// - Returns: `nil` when Platform has no contenders on record for this
  ///   label — either it was never contested or the poll has been pruned.
  ///   Distinguishing "no contest" from "empty contest" is not possible at
  ///   this layer, so the absence is surfaced as `nil` rather than as an
  ///   empty state that reads like a live contest with zero votes.
  ///
  /// - Important: Synchronous and main-actor isolated, so it blocks the main
  ///   thread for the whole network round trip. Prefer
  ///   ``dpnsContestVoteStateOffMain(normalizedLabel:limit:)``.
  public func dpnsContestVoteState(
    normalizedLabel: String,
    limit: UInt32 = 100
  ) throws -> DPNSContestVoteState? {
    guard let handle = handle else {
      throw SDKError.invalidState("SDK not initialized")
    }
    return try Self.fetchContestVoteState(
      handle: handle, normalizedLabel: normalizedLabel, limit: limit)
  }

  /// ``dpnsContestVoteState(normalizedLabel:limit:)`` without blocking the
  /// caller's actor: the FFI call runs on the shared Platform query queue
  /// (see ``SDK/performBlockingQuery(_:)``) and the caller only awaits it.
  public nonisolated func dpnsContestVoteStateOffMain(
    normalizedLabel: String,
    limit: UInt32 = 100
  ) async throws -> DPNSContestVoteState? {
    try await performBlockingQuery { handle in
      try Self.fetchContestVoteState(
        handle: handle, normalizedLabel: normalizedLabel, limit: limit)
    }
  }

  /// The blocking half shared by both vote-state reads. Every C-string
  /// argument is bridged for the duration of the FFI call, and the returned
  /// JSON is copied and freed here, so only Swift values leave this function.
  nonisolated private static func fetchContestVoteState(
    handle: OpaquePointer,
    normalizedLabel: String,
    limit: UInt32
  ) throws -> DPNSContestVoteState? {
    let indexValues = DPNSVotePoll.indexValues(normalizedLabel: normalizedLabel)
    let indexValuesData = try JSONSerialization.data(withJSONObject: indexValues)
    guard let indexValuesJson = String(data: indexValuesData, encoding: .utf8) else {
      throw SDKError.serializationError("Failed to encode index values")
    }

    // result_type 2 = DocumentsAndVoteTally: documents are what carry the
    // winner info, tallies are what the UI shows.
    let result = dash_sdk_contested_resource_get_vote_state(
      handle,
      DPNSVotePoll.contractId,
      DPNSVotePoll.documentTypeName,
      DPNSVotePoll.indexName,
      indexValuesJson,
      2,
      true,
      limit)

    if let error = result.error {
      let sdkError = SDKError.fromDashSDKError(error.pointee)
      dash_sdk_error_free(error)
      throw sdkError
    }
    // The FFI returns NoData (not an error) when there are no contenders.
    guard let dataPtr = result.data else { return nil }

    let jsonString = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
    dash_sdk_string_free(dataPtr)

    guard let data = jsonString.data(using: .utf8),
          let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
      throw SDKError.serializationError("Failed to parse contested resource vote state")
    }

    return Self.decodeVoteState(json: json, normalizedLabel: normalizedLabel)
  }

  /// Decode the `dash_sdk_contested_resource_get_vote_state` payload:
  /// `{"abstain_vote_tally":N,"lock_vote_tally":N,
  ///   "winner_info":"NoWinner"|"Locked"|{"type":"WonByIdentity","identity_id":"…"},
  ///   "block_info":{"height":…,"core_height":…,"timestamp":…},
  ///   "contenders":[{"identity_id":"…","vote_count":N,"document":"hex"|null,
  ///                  "label":"pizza","created_at":<ms>}]}`
  ///
  /// `label` is the requester's own spelling and `created_at` its document's
  /// `$createdAt` in milliseconds, both decoded by the SDK from the contender
  /// document; each is omitted when that decode was not possible.
  ///
  /// `winner_info` and `block_info` are absent while voting is open; when
  /// either is present the poll has finished (see ``DPNSContestOutcome``).
  ///
  /// `internal` rather than `private` so the hermetic decoder tests can drive
  /// it without a live SDK handle.
  nonisolated static func decodeVoteState(
    json: [String: Any],
    normalizedLabel: String
  ) -> DPNSContestVoteState {
    let contenders: [DPNSContender] = (json["contenders"] as? [[String: Any]] ?? [])
      .compactMap { entry in
        guard let identityId = entry["identity_id"] as? String else { return nil }
        let tally = (entry["vote_count"] as? NSNumber)?.uint32Value ?? 0
        // `label` is absent when the SDK could not decode the document; that
        // is a missing display name, not a reason to drop the contender.
        let label = (entry["label"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        // `created_at` is absent on the same terms as `label`.
        let createdAt = Self.date(fromJSONMilliseconds: entry["created_at"])
        return DPNSContender(
          identityId: identityId, voteTally: tally, displayLabel: label, createdAt: createdAt)
      }

    let outcome: DPNSContestOutcome = {
      if let winner = json["winner_info"] as? String {
        switch winner {
        case "Locked": return .locked
        case "NoWinner": return .noWinner
        default: return .ongoing
        }
      }
      if let winner = json["winner_info"] as? [String: Any],
         winner["type"] as? String == "WonByIdentity",
         let identityId = winner["identity_id"] as? String {
        return .wonBy(identityId)
      }
      return .ongoing
    }()

    let resolvedAt: Date? = {
      guard outcome != .ongoing,
            let blockInfo = json["block_info"] as? [String: Any],
            let timestamp = (blockInfo["timestamp"] as? NSNumber)?.uint64Value,
            timestamp > 0 else { return nil }
      return Date(timeIntervalSince1970: Double(timestamp) / 1000)
    }()

    return DPNSContestVoteState(
      normalizedLabel: normalizedLabel,
      contenders: contenders,
      abstainVotes: (json["abstain_vote_tally"] as? NSNumber)?.uint32Value ?? 0,
      lockVotes: (json["lock_vote_tally"] as? NSNumber)?.uint32Value ?? 0,
      outcome: outcome,
      resolvedAt: resolvedAt)
  }

  // MARK: - Pre-flight

  /// Whether Platform has an open, unresolved vote poll for
  /// `normalizedLabel` — i.e. whether a vote cast now can be accepted.
  ///
  /// Broadcasting against a closed poll produces a long, opaque retry before
  /// failing, so the caster checks this first and reports a precise error
  /// instead. Implemented over ``dpnsContestVoteState(normalizedLabel:limit:)``
  /// (one round trip) because that query distinguishes all three states the
  /// caller cares about: no poll (`nil`), resolved, and open.
  ///
  /// - Important: Synchronous and main-actor isolated, so it blocks the main
  ///   thread for the whole network round trip. Prefer
  ///   ``dpnsContestIsOpenOffMain(normalizedLabel:)``.
  public func dpnsContestIsOpen(normalizedLabel: String) throws -> Bool {
    guard let state = try dpnsContestVoteState(normalizedLabel: normalizedLabel, limit: 1)
    else { return false }
    return !state.isResolved
  }

  /// ``dpnsContestIsOpen(normalizedLabel:)`` without blocking the caller's
  /// actor; same single round trip, run on the shared Platform query queue.
  public nonisolated func dpnsContestIsOpenOffMain(normalizedLabel: String) async throws -> Bool {
    guard let state = try await dpnsContestVoteStateOffMain(
      normalizedLabel: normalizedLabel, limit: 1)
    else { return false }
    return !state.isResolved
  }

  // MARK: - Contest fund

  /// The fund, in credits, a registration of `name` pays to join the name's
  /// contest now, or `nil` when the name joins no contest (it is not
  /// contested, or empty).
  ///
  /// The fund doubles once a contest holds 250 contenders and again for
  /// every 50 more, so it is read from the network (one proved request for
  /// the DPNS contract and one per 100 contenders) rather than taken from a
  /// table. It is what `registerDpnsName(identityId:name:signer:maxContestFund:)`
  /// states and is charged when `maxContestFund` is `nil`; pass the value read
  /// here as `maxContestFund` to pay no more than the figure shown. A
  /// registration signed later may need more: the contest grows.
  ///
  /// Whether a name is contested, and what its contest costs, is decided in
  /// Rust (`Sdk::dpns_contest_fund_to_join`); nothing is computed here.
  ///
  /// - Parameter name: A label or a full name, in any case (`"alice"`,
  ///   `"Alice.DASH"`); Rust strips the `.dash` suffix and normalizes it.
  ///
  /// `nonisolated`: the read blocks on the network inside Rust, so it runs on
  /// the shared Platform query queue (see ``SDK/performBlockingQuery(_:)``).
  public nonisolated func dpnsContestFundToJoin(name: String) async throws -> UInt64? {
    try await performBlockingQuery { handle in
      // A name with an embedded NUL cannot cross the C ABI intact (Rust would
      // read only its prefix), so it is refused here rather than quoted as
      // another name.
      let result = try withDecisionProposalCString(
        name, field: "name", invalid: SDKError.invalidParameter
      ) { namePtr in
        dash_sdk_dpns_get_contest_fund_to_join(handle, namePtr)
      }

      if let error = result.error {
        let sdkError = SDKError.fromDashSDKError(error.pointee)
        dash_sdk_error_free(error)
        throw sdkError
      }
      guard let dataPtr = result.data else {
        throw SDKError.internalError("DPNS contest fund read returned no data")
      }

      let json = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
      dash_sdk_string_free(dataPtr)
      return try Self.decodeContestFundToJoin(json: json)
    }
  }

  /// Decode the `dash_sdk_dpns_get_contest_fund_to_join` payload:
  /// `{"contestFund": 10000000000}` (credits), or `{"contestFund": null}` for
  /// a name that joins no contest. A payload without the key is refused
  /// rather than read as "no contest".
  ///
  /// `internal` rather than `private` so the hermetic decoder tests can drive
  /// it without a live SDK handle.
  nonisolated static func decodeContestFundToJoin(json: String) throws -> UInt64? {
    do {
      return try JSONDecoder().decode(DPNSContestFundToJoinPayload.self, from: Data(json.utf8))
        .contestFund
    } catch {
      throw SDKError.serializationError("Failed to parse DPNS contest fund: \(error)")
    }
  }
}

/// The `dash_sdk_dpns_get_contest_fund_to_join` payload. `contestFund` must be
/// present: a number of credits, or `null`.
private struct DPNSContestFundToJoinPayload: Decodable {
  let contestFund: UInt64?

  private enum CodingKeys: String, CodingKey {
    case contestFund
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    guard container.contains(.contestFund) else {
      throw DecodingError.keyNotFound(
        CodingKeys.contestFund,
        DecodingError.Context(
          codingPath: container.codingPath, debugDescription: "contestFund is missing"))
    }
    contestFund = try container.decode(UInt64?.self, forKey: .contestFund)
  }
}
