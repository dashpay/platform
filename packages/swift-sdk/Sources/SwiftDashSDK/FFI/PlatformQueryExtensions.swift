import Foundation
import DashSDKFFI

/// Result of ``SDK/documentCount(dataContractId:documentType:whereJSON:orderByJSON:groupByJSON:limit:)``.
///
/// Mirrors the FFI's `{"counts": {"<hexKey>": <u64>}}` payload. Keys are the
/// hex-encoded group keys; for an ungrouped (aggregate) count there is a
/// single entry under the empty-string key, exposed via ``total``.
public struct DocumentCountResult: Sendable {
    /// Hex-encoded group key → count. The empty-string key holds the
    /// aggregate total for an ungrouped count.
    public let counts: [String: UInt64]

    public init(counts: [String: UInt64]) {
        self.counts = counts
    }

    /// The aggregate total for an ungrouped count: `counts[""]`. `nil` when
    /// the request was grouped (no empty-string entry).
    public var total: UInt64? {
        counts[""]
    }

    /// `true` when the result carries per-group counts (any non-empty key).
    public var isGrouped: Bool {
        counts.keys.contains { !$0.isEmpty }
    }
}

/// Result of ``SDK/documentSum(dataContractId:documentType:sumProperty:whereJSON:orderByJSON:groupByJSON:limit:)``.
///
/// Mirrors the FFI's `{"grouped": <bool>, "sums": {"<hexKey>": "<decimal>"}}`
/// payload. `grouped` is the FFI's statement of whether `group_by` was
/// requested; it is the only thing that tells the total from the groups. For
/// an ungrouped (aggregate) sum there is a single entry under the empty-string
/// key, exposed via ``total``. For a grouped sum every key, including the
/// empty one, is a group: the empty key holds the documents missing an
/// optional range property. Each sum arrives as a base-10 string and is held
/// as an `Int128`: from protocol version 15 a document type can keep its sums
/// in 128-bit trees, so a sum can pass `Int64`.
public struct DocumentSumResult: Sendable {
    /// Whether the request was grouped, as reported by the FFI.
    public let isGrouped: Bool
    /// Hex-encoded group key → sum. Ungrouped: one entry under the empty key,
    /// the aggregate total. Grouped: one entry per group, where the empty key
    /// is a group like any other.
    public let sums: [String: Int128]

    public init(isGrouped: Bool, sums: [String: Int128]) {
        self.isGrouped = isGrouped
        self.sums = sums
    }

    /// Parse the FFI's decoded JSON object. Throws
    /// ``SDKError/serializationError(_:)`` when `grouped` is missing or not a
    /// boolean, `sums` is missing, or any value is not a base-10 integer
    /// string, rather than dropping or narrowing it.
    init(json: [String: Any]) throws {
        let isGrouped = try parseGroupedFlag(json, response: "document sum")
        guard let sumsObject = json["sums"] as? [String: Any] else {
            throw SDKError.serializationError("Expected 'sums' object in document sum response")
        }
        var sums: [String: Int128] = [:]
        for (key, value) in sumsObject {
            sums[key] = try parseDecimalInt128(value, field: "sums[\"\(key)\"]")
        }
        self.init(isGrouped: isGrouped, sums: sums)
    }

    /// The aggregate total for an ungrouped sum: `sums[""]`. `nil` when the
    /// request was grouped, where the empty key is a group, not a total.
    public var total: Int128? {
        isGrouped ? nil : sums[""]
    }
}

/// One entry returned by the average aggregation FFI for a single key.
/// Mirrors the FFI's `{"count": <u64>, "sum": "<decimal>", "average":
/// "<decimal>" | null}` object. The average is computed in Rust, exactly, to 4
/// decimal places; display ``average`` as is rather than dividing.
public struct DocumentAverageEntry: Sendable {
    /// Number of documents folded into this entry. Unsigned (`UInt64`).
    public let count: UInt64
    /// Sum of the numeric property over those documents. `Int128` because a
    /// 128-bit sum tree (protocol version 15) can hold more than `Int64`.
    public let sum: Int128
    /// `sum / count` as the decimal string Rust computed (for example
    /// `"9223372036854775807.0000"`), or `nil` when `count == 0` (no documents
    /// matched, so there is no average).
    public let average: String?

    public init(count: UInt64, sum: Int128, average: String?) {
        self.count = count
        self.sum = sum
        self.average = average
    }

    /// Parse one decoded entry object. Throws
    /// ``SDKError/serializationError(_:)`` when `count` is not a number, `sum`
    /// is not a base-10 integer string, or `average` is neither a string nor
    /// `null`.
    init(json value: Any, key: String) throws {
        guard let entry = value as? [String: Any] else {
            throw SDKError.serializationError("Expected an object for averages[\"\(key)\"]")
        }
        guard let countNumber = entry["count"] as? NSNumber else {
            throw SDKError.serializationError("Expected a number for averages[\"\(key)\"].count")
        }
        let average: String?
        switch entry["average"] {
        case let text as String:
            average = text
        case is NSNull:
            average = nil
        default:
            throw SDKError.serializationError("Expected a string or null for averages[\"\(key)\"].average")
        }
        self.init(
            count: countNumber.uint64Value,
            sum: try parseDecimalInt128(entry["sum"], field: "averages[\"\(key)\"].sum"),
            average: average
        )
    }
}

/// Result of ``SDK/documentAverage(dataContractId:documentType:sumProperty:whereJSON:orderByJSON:groupByJSON:limit:)``.
///
/// Mirrors the FFI's
/// `{"grouped": <bool>, "averages": {"<hexKey>": {"count": <u64>, "sum": "<decimal>", "average": "<decimal>" | null}}}`
/// payload. `grouped` is the FFI's statement of whether `group_by` was
/// requested; it is the only thing that tells the total from the groups. For
/// an ungrouped (aggregate) average there is a single entry under the
/// empty-string key, exposed via ``total``. For a grouped average every key,
/// including the empty one, is a group: the empty key holds the documents
/// missing an optional range property.
public struct DocumentAverageResult: Sendable {
    /// Whether the request was grouped, as reported by the FFI.
    public let isGrouped: Bool
    /// Hex-encoded group key → `(count, sum, average)` entry. Ungrouped: one
    /// entry under the empty key, the aggregate total. Grouped: one entry per
    /// group, where the empty key is a group like any other.
    public let averages: [String: DocumentAverageEntry]

    public init(isGrouped: Bool, averages: [String: DocumentAverageEntry]) {
        self.isGrouped = isGrouped
        self.averages = averages
    }

    /// Parse the FFI's decoded JSON object. Throws
    /// ``SDKError/serializationError(_:)`` when `grouped` is missing or not a
    /// boolean, `averages` is missing, or any entry is malformed (see
    /// ``DocumentAverageEntry``).
    init(json: [String: Any]) throws {
        let isGrouped = try parseGroupedFlag(json, response: "document average")
        guard let averagesObject = json["averages"] as? [String: Any] else {
            throw SDKError.serializationError("Expected 'averages' object in document average response")
        }
        var averages: [String: DocumentAverageEntry] = [:]
        for (key, value) in averagesObject {
            averages[key] = try DocumentAverageEntry(json: value, key: key)
        }
        self.init(isGrouped: isGrouped, averages: averages)
    }

    /// The aggregate entry for an ungrouped average: `averages[""]`. `nil`
    /// when the request was grouped, where the empty key is a group, not a
    /// total.
    public var total: DocumentAverageEntry? {
        isGrouped ? nil : averages[""]
    }
}

/// Read the `grouped` flag the sum and average FFIs write. Throws
/// ``SDKError/serializationError(_:)`` when it is missing or not a JSON
/// boolean. `JSONSerialization` decodes both booleans and numbers to
/// `NSNumber`, so the value is checked against the boolean type itself; a
/// number such as `1` is refused rather than read as `true`.
private func parseGroupedFlag(_ json: [String: Any], response: String) throws -> Bool {
    guard let number = json["grouped"] as? NSNumber,
          CFGetTypeID(number) == CFBooleanGetTypeID() else {
        throw SDKError.serializationError("Expected a boolean 'grouped' in \(response) response")
    }
    return number.boolValue
}

/// Read an aggregate the FFI wrote as a base-10 string (`"-5"`,
/// `"18446744073709551614"`). Throws ``SDKError/serializationError(_:)`` for
/// anything else, including a JSON number, so a value is never narrowed.
private func parseDecimalInt128(_ value: Any?, field: String) throws -> Int128 {
    guard let text = value as? String, let parsed = Int128(text) else {
        throw SDKError.serializationError("Expected a base-10 integer string for \(field)")
    }
    return parsed
}

/// One element returned by ``SDK/systemPathElements(path:keys:)``.
///
/// Mirrors a single object in the FFI's JSON array payload
/// (`[{"key":"<hex>","element":"<formatted>","type":"<grovedb-variant>"}]`).
public struct PathElement: Sendable {
    /// Hex-encoded GroveDB key.
    public let key: String
    /// The formatted element value (e.g. a hex item, `sum_item:<n>`, or
    /// `tree`), exactly as rendered by the Rust side.
    public let element: String
    /// The GroveDB element variant (e.g. `tree`, `item`, `sum_item`,
    /// `sum_tree`).
    public let type: String

    public init(key: String, element: String, type: String) {
        self.key = key
        self.element = element
        self.type = type
    }
}

/// Which revisions of a keep-history document to read. Exactly one
/// filter applies per `documentGetHistory` call.
public enum DocumentHistoryFilter: Sendable {
    /// Revisions written at or after the time, oldest first. Zero reads
    /// the first page of the whole history.
    case startAtTime(ms: UInt64)
    /// Revisions after the complete cursor of the last entry received.
    case startAfter(timeMs: UInt64, revision: UInt64)
    /// Revisions from the history sequence number onwards.
    case startAtRevision(UInt64)
    /// Exactly the revision at the history sequence number; the limit
    /// must be one.
    case revision(UInt64)

    var ffiValue: UInt32 {
        switch self {
        case .startAtTime: return HistoryStartAtTime.rawValue
        case .startAfter: return HistoryStartAfter.rawValue
        case .startAtRevision: return HistoryStartAtRevision.rawValue
        case .revision: return HistoryRevision.rawValue
        }
    }

    var timeMs: UInt64 {
        switch self {
        case .startAtTime(let ms): return ms
        case .startAfter(let timeMs, _): return timeMs
        case .startAtRevision, .revision: return 0
        }
    }

    var revisionValue: UInt64 {
        switch self {
        case .startAtTime: return 0
        case .startAfter(_, let revision): return revision
        case .startAtRevision(let revision), .revision(let revision): return revision
        }
    }
}

/// Where a keep-history document stands in its lifecycle, as the history
/// query authenticates it.
public enum DocumentLifecycleState: String, Sendable {
    /// Visible to ordinary reads.
    case active = "ACTIVE"
    /// Deleted with its revisions retained.
    case deleted = "DELETED"
    /// An authorized erasure has begun and revisions are being removed.
    case erasing = "ERASING"
    /// Nothing is left.
    case absent = "ABSENT"
}

/// The `lifecycle` block of a `documentGetHistory` result.
public struct DocumentHistoryLifecycle: Sendable {
    public let state: DocumentLifecycleState
    /// Exact count of revisions still retained (zero when absent).
    public let remainingRevisions: UInt64
    /// Deletion time while deleted or erasing; zero otherwise.
    public let deletedAtMs: UInt64
    /// Erase start time while erasing; zero otherwise.
    public let erasingStartedAtMs: UInt64
    /// Newest retained revision's time when erasure began; zero unless erasing.
    public let erasingFromTimeMs: UInt64
    /// History sequence number of that revision; zero unless erasing.
    public let erasingFromRevision: UInt64

    /// Parses the `lifecycle` dictionary of a `documentGetHistory`
    /// result; nil when the block, its state, or any of its numbers is
    /// missing, unknown, or not a non-negative integer, so a partial block
    /// is never read as zeros.
    public init?(json: [String: Any]) {
        guard let stateRaw = json["state"] as? String,
              let state = DocumentLifecycleState(rawValue: stateRaw) else {
            return nil
        }
        func value(_ key: String) -> UInt64? {
            // JSONSerialization preserves Rust's integer JSON in NSNumber.
            // Reject booleans and parse its decimal representation exactly,
            // avoiding Double rounding at the upper UInt64 boundary.
            guard let number = json[key] as? NSNumber,
                  CFGetTypeID(number) != CFBooleanGetTypeID() else {
                return nil
            }
            return UInt64(number.stringValue)
        }
        guard let remainingRevisions = value("remaining_revisions"),
              let deletedAtMs = value("deleted_at_ms"),
              let erasingStartedAtMs = value("erasing_started_at_ms"),
              let erasingFromTimeMs = value("erasing_from_time_ms"),
              let erasingFromRevision = value("erasing_from_revision") else {
            return nil
        }
        self.state = state
        self.remainingRevisions = remainingRevisions
        self.deletedAtMs = deletedAtMs
        self.erasingStartedAtMs = erasingStartedAtMs
        self.erasingFromTimeMs = erasingFromTimeMs
        self.erasingFromRevision = erasingFromRevision
    }

    init(ffi: DocumentLifecycleObservationFFI) throws {
        switch ffi.state {
        case 1: state = .active
        case 2: state = .absent
        case 3: state = .deleted
        case 4: state = .erasing
        default: throw DocumentEraseResultUnreadable()
        }
        remainingRevisions = ffi.remaining_revisions
        deletedAtMs = ffi.deleted_at_ms
        erasingStartedAtMs = ffi.erasing_started_at_ms
        erasingFromTimeMs = ffi.erasing_from_time_ms
        erasingFromRevision = ffi.erasing_from_revision
    }

    /// Words for what an erase achieved, from the lifecycle read before it
    /// was submitted (nil when not read) and the one read after its absence
    /// was observed. The erase result itself proves only that the document
    /// is absent from ordinary reads, which it already was, so a document
    /// still DELETED with the same retained count is reported as not
    /// established, never as an accepted or completed erase.
    public static func describeEraseProgress(
        before: DocumentHistoryLifecycle?,
        after: DocumentHistoryLifecycle
    ) -> String {
        switch after.state {
        case .absent:
            return "Erasure complete: no retained revisions remain."
        case .erasing:
            return "Erasure in progress: \(after.remainingRevisions) revisions still retained; submit another erase to continue."
        case .deleted:
            if let before, before.state == .deleted, before.remainingRevisions == after.remainingRevisions {
                return "Not established: the document is still DELETED with \(after.remainingRevisions) revisions retained, so the history shows nothing this erase removed."
            }
            return "The document is DELETED with \(after.remainingRevisions) revisions retained; no erasure has been recorded."
        case .active:
            return "The document is active; an erase applies only after it has been deleted."
        }
    }
}

// MARK: - Platform Query Extensions for SDK
@MainActor
extension SDK {
    // Helper to pass non-Sendable pointers across @Sendable closures when safe
    private final class SendablePtr<T>: @unchecked Sendable {
        let ptr: UnsafeMutablePointer<T>
        init(_ p: UnsafeMutablePointer<T>) { self.ptr = p }
    }

    // MARK: - Helper Functions

    /// Process DashSDKResult and extract JSON
    internal func processJSONResult(_ result: DashSDKResult) throws -> [String: Any] {
        print("🔵 processJSONResult: Processing result...")

        if let error = result.error {
            let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
            print("❌ processJSONResult: FFI returned error: \(errorMessage)")
            // Preserve the FFI error code so transport failures surface as
            // .networkError / .timeout rather than a misleading .internalError.
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }

        guard let dataPtr = result.data else {
            print("❌ processJSONResult: No data returned from FFI")
            throw SDKError.notFound("No data returned")
        }

        // Check if the pointer is null (identity not found)
        if dataPtr == UnsafeMutableRawPointer(bitPattern: 0) {
            print("🔵 processJSONResult: Null pointer returned (identity not found)")
            throw SDKError.notFound("Identity not found")
        }

        let jsonString: String = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
        print("🔵 processJSONResult: JSON string: \(jsonString)")
        dash_sdk_string_free(dataPtr)

        guard let data = jsonString.data(using: String.Encoding.utf8),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            print("❌ processJSONResult: Failed to parse JSON")
            throw SDKError.serializationError("Failed to parse JSON data")
        }

        print("✅ processJSONResult: Successfully parsed JSON")
        return json
    }

    /// Process DashSDKResult and extract JSON array
    private func processJSONArrayResult(_ result: DashSDKResult) throws -> [[String: Any]] {
        if let error = result.error {
            // Preserve the FFI error code so transport failures surface as
            // .networkError / .timeout rather than a misleading .internalError.
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }

        guard let dataPtr = result.data else {
            return [] // Empty array
        }

        let jsonString: String = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
        dash_sdk_string_free(dataPtr)

        guard let data = jsonString.data(using: String.Encoding.utf8),
              let json = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            throw SDKError.serializationError("Failed to parse JSON array")
        }

        return json
    }

    /// Process DashSDKResult and extract string
    private func processStringResult(_ result: DashSDKResult) throws -> String {
        try Self.consumeStringResult(result)
    }

    /// Process DashSDKResult and extract UInt64
    private func processUInt64Result(_ result: DashSDKResult) throws -> UInt64 {
        let string = try processStringResult(result)
        guard let value = UInt64(string) else {
            throw SDKError.serializationError("Failed to parse UInt64 value")
        }
        return value
    }

    // MARK: - Identity Queries

    /// Get an identity by ID
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func identityGet(identityId: String) async throws -> sending [String: Any] {
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_identity_fetch(handle, identityId))
        }
        return try Self.parseJSONObject(json)
    }

    /// Get identity keys
    public func identityGetKeys(
        identityId: String,
        keyRequestType: String? = nil,
        specificKeyIds: [String]? = nil,
        searchPurposeMap: String? = nil,
        limit: UInt32? = nil,
        offset: UInt32? = nil
    ) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // For now, use the simple fetch - would need to implement complex key fetching in FFI
        let result = dash_sdk_identity_fetch_public_keys(handle, identityId)
        return try processJSONResult(result)
    }

    /// Get identities contract keys: the key Platform's current-key reference names for each
    /// identity, the contract (or `documentType` of it) and each purpose, read from a proved
    /// response. What that reference holds, and which purposes can ever have a key, is described
    /// on rs-sdk's `IdentitiesContractKeysQuery`; see also
    /// `dash_sdk_identities_fetch_contract_keys`.
    ///
    /// Every requested identity id is a key of the result, and every requested purpose
    /// (`"authentication"`, `"encryption"`, `"decryption"`, `"transfer"`, `"system"`, `"voting"`,
    /// `"owner"`) a key under it, `NSNull` when the proof shows no reference. A key's value holds
    /// `id`, `type`, `data` (hex), `purpose`, `security_level`, `read_only` and `disabled_at`.
    ///
    /// `purposes` takes the numbers `"0"` (authentication) to `"6"` (owner); `nil` asks for
    /// `"0"` to `"3"`, and a number outside `"0"` to `"6"` throws, also when there are no identity
    /// ids. An empty array asks for no purposes, which throws (invalid parameter) when there are
    /// identity ids. An empty
    /// `documentType` is the same as `nil`; any other name is asked for as given. No identity ids
    /// answer an empty dictionary, without a query.
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func identityGetContractKeys(
        identityIds: [String],
        contractId: String,
        documentType: String?,
        purposes: [String]? = nil
    ) async throws -> sending [String: Any] {
        // Join identity IDs with commas
        let identityIdsStr = identityIds.joined(separator: ",")

        // Convert purposes to comma-separated string (authentication to transfer if not specified)
        let purposesStr = purposes?.joined(separator: ",") ?? "0,1,2,3"

        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_identities_fetch_contract_keys(
                handle,
                identityIdsStr,
                contractId,
                documentType,
                purposesStr
            ))
        }
        return try Self.parseJSONObject(json)
    }

    /// Get identity nonce
    public func identityGetNonce(identityId: String) async throws -> UInt64 {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_fetch_nonce(handle, identityId)
        return try processUInt64Result(result)
    }

    /// Get identity contract nonce
    public func identityGetContractNonce(identityId: String, contractId: String) async throws -> UInt64 {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_fetch_contract_nonce(handle, identityId, contractId)
        return try processUInt64Result(result)
    }

    /// Get identity balance
    public func identityGetBalance(identityId: String) async throws -> UInt64 {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_fetch_balance(handle, identityId)
        return try processUInt64Result(result)
    }

    /// Get identities balances
    public func identityGetBalances(identityIds: [String]) async throws -> [String: UInt64] {
        // This would need to call dash_sdk_identity_fetch_balance for each ID
        // or we need a batch FFI function
        var balances: [String: UInt64] = [:]

        for identityId in identityIds {
            do {
                let balance = try await identityGetBalance(identityId: identityId)
                balances[identityId] = balance
            } catch {
                // Skip failed fetches
                continue
            }
        }

        return balances
    }

    /// Get identity balance and revision
    public func identityGetBalanceAndRevision(identityId: String) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_fetch_balance_and_revision(handle, identityId)
        return try processJSONResult(result)
    }

    /// What is left of the budgets of the given keys of an identity
    /// (protocol version 14).
    ///
    /// An authentication key registered with a total budget spends it as its
    /// transitions run, and Platform tracks what remains next to the key;
    /// raising the budget through
    /// ``ManagedPlatformWallet/updateIdentityKeyLimits(identityId:keyId:addBudget:expiresAt:signer:)``
    /// raises what remains by the same amount.
    ///
    /// - Parameters:
    ///   - identityId: base58-encoded identity id.
    ///   - keyIds: the key ids to look up. At least one, none repeated.
    /// - Returns: one entry per key id the node answered for. The value is
    ///   what is left of that key's budget in CREDITS, or `nil` for a key
    ///   that carries no budget, or that the identity does not have.
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func fetchKeysRemainingBudgets(
        identityId: String,
        keyIds: [UInt32]
    ) async throws -> [UInt32: UInt64?] {
        guard handle != nil else {
            throw SDKError.invalidState("SDK not initialized")
        }
        guard !keyIds.isEmpty else {
            throw SDKError.invalidParameter("At least one key id is required")
        }

        let json = try await performBlockingQuery { handle in
            try keyIds.withUnsafeBufferPointer { buffer in
                try Self.consumeStringResult(
                    dash_sdk_identity_fetch_keys_remaining_budgets(
                        handle,
                        identityId,
                        buffer.baseAddress,
                        UInt(buffer.count)
                    )
                )
            }
        }
        return try Self.parseKeysRemainingBudgets(try Self.parseJSONObject(json))
    }

    /// The remaining-budgets answer of the FFI: a JSON object keyed by key
    /// id, whose values are decimal STRINGS (credits are `u64`, which JSON
    /// numbers cannot carry losslessly) or null.
    nonisolated static func parseKeysRemainingBudgets(
        _ json: [String: Any]
    ) throws -> [UInt32: UInt64?] {
        var budgets: [UInt32: UInt64?] = [:]
        budgets.reserveCapacity(json.count)
        for (rawKeyId, value) in json {
            guard let keyId = UInt32(rawKeyId) else {
                throw SDKError.serializationError(
                    "Unparseable key id in remaining-budgets response: \(rawKeyId)"
                )
            }
            if value is NSNull {
                // `updateValue`, not the subscript: assigning `nil` through
                // the subscript of a dictionary whose value type is itself
                // optional REMOVES the entry instead of storing "no budget".
                budgets.updateValue(nil, forKey: keyId)
                continue
            }
            guard let text = value as? String, let credits = UInt64(text) else {
                throw SDKError.serializationError(
                    "Unparseable remaining budget for key \(keyId): \(value)"
                )
            }
            budgets.updateValue(credits, forKey: keyId)
        }
        return budgets
    }

    /// Get identity by public key hash
    public func identityGetByPublicKeyHash(publicKeyHash: String) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_fetch_by_public_key_hash(handle, publicKeyHash)
        return try processJSONResult(result)
    }

    /// Get identities by non-unique public key hash
    public func identityGetByNonUniquePublicKeyHash(publicKeyHash: String, startAfter: String? = nil) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_fetch_by_non_unique_public_key_hash(handle, publicKeyHash, startAfter)
        return try processJSONArrayResult(result)
    }

    // MARK: - Trusted Context Management

    /// Add a data contract to the SDK's context provider cache
    /// This allows the SDK to use the contract without fetching it from the network
    public func addContractToContext(contractId: String, binaryData: Data) throws {
        guard self.handle != nil else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // The Rust FFI expects comma-separated contract IDs and binary serialized contract data
        let contracts = [(id: contractId, data: binaryData)]

        // Use the existing loadKnownContracts function which properly handles binary data
        try loadKnownContracts(contracts)

        print("✅ Added contract \(contractId) to trusted context")
    }

    // MARK: - Data Contract Queries

    /// Get a data contract by ID
    public func dataContractGet(id: String) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Use the new unified function with return_json = true, return_serialized = false
        let result = id.withCString { idCStr in
            dash_sdk_data_contract_fetch_with_serialization(handle, idCStr, true, false)
        }

        // Check for error
        if let error = result.error {
            let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
            dash_sdk_error_free(error)
            throw SDKError.internalError("Failed to fetch data contract: \(errorMessage)")
        }

        // Get the JSON string
        guard result.json_string != nil else {
            var mutableResult = result
            dash_sdk_data_contract_fetch_result_free(&mutableResult)
            throw SDKError.internalError("No JSON data returned from contract fetch")
        }

        let jsonString = String(cString: result.json_string!)

        // Free the result
        var mutableResult = result
        dash_sdk_data_contract_fetch_result_free(&mutableResult)

        // Parse the JSON
        guard let jsonData = jsonString.data(using: .utf8),
              let jsonObject = try? JSONSerialization.jsonObject(with: jsonData, options: []) as? [String: Any] else {
            throw SDKError.serializationError("Failed to parse contract JSON")
        }

        return jsonObject
    }

    /// Get data contract history
    ///
    /// The stored versions of the keep-history contract `id` (base58): the
    /// newest `limit` versions stored after `startAtMs`, listed oldest first,
    /// each `["time_ms": ..., "version": ..., "contract": ["id": ..., "owner_id": ...]]`:
    /// `time_ms` is when that version was stored (milliseconds since the Unix
    /// epoch) and `version` is the contract's version. A nil `limit` leaves
    /// the count to Platform (10, also the most it accepts); a nil
    /// `startAtMs` is 0 (no time filter). `offset` must be nil or 0: the read
    /// asks for proofs, and Platform refuses an offset on a proved read. An
    /// empty array is a verified empty history, for example of a contract
    /// that does not keep history.
    public func dataContractGetHistory(id: String, limit: UInt32?, offset: UInt32?, startAtMs: UInt64? = nil) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_data_contract_fetch_history(handle, id, limit ?? 0, offset ?? 0, startAtMs ?? 0)

        // The result is a JSON object with an "entries" field containing the array
        let jsonObject = try processJSONResult(result)

        // Extract the entries array
        guard let entries = jsonObject["entries"] as? [[String: Any]] else {
            throw SDKError.serializationError("Expected 'entries' array in data contract history response")
        }

        return entries
    }

    /// Get multiple data contracts
    ///
    /// The contracts `ids` (base58), fetched with proofs in one request over
    /// `dash_sdk_data_contracts_fetch_many`, in the order asked, each as its
    /// contract JSON object. A contract Platform proves absent is left out.
    /// The request fails as a whole: an error throws for every id.
    ///
    /// The fetch blocks on the network inside Rust, so it runs on the shared
    /// Platform query queue (see ``performBlockingQuery(_:)``) instead of on
    /// the caller's actor.
    public func dataContractGetMultiple(ids: [String]) async throws -> [[String: Any]] {
        // A JSON array, so no id is split or trimmed on the way.
        let idsData = try JSONSerialization.data(withJSONObject: ids)
        guard let idsJSON = String(data: idsData, encoding: .utf8) else {
            throw SDKError.serializationError("Failed to encode the contract ids")
        }

        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_data_contracts_fetch_many(handle, idsJSON))
        }
        return try Self.parseDataContracts(json, ids: ids)
    }

    /// The contracts of a `dash_sdk_data_contracts_fetch_many` answer (a JSON
    /// object mapping each base58 id to its contract JSON, or to `null` when
    /// Platform proved it absent), in the order of `ids`. An id the answer
    /// maps to `null` or does not carry is left out. An answer that is not
    /// that object, or a contract that is not an object, is a
    /// `SDKError.serializationError`.
    nonisolated static func parseDataContracts(_ json: String, ids: [String]) throws -> [[String: Any]] {
        let answer = try parseJSONObject(json)
        var contracts: [[String: Any]] = []
        for id in ids {
            guard let value = answer[id], !(value is NSNull) else {
                continue
            }
            guard let contract = value as? [String: Any] else {
                throw SDKError.serializationError("Contract \(id) in the data contracts response is not an object")
            }
            contracts.append(contract)
        }
        return contracts
    }

    /// One page of every data contract on Platform, in ascending contract id order.
    /// Pass the last `id` of a page as `startAfter` to get the next page; a page shorter than `limit` is the last one.
    public func getDataContractsByRange(limit: UInt32? = nil, startAfter: String? = nil, startAt: String? = nil, idsOnly: Bool = false) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_data_contracts_fetch_by_range(
            handle,
            UInt32(limit ?? 100),
            startAfter,
            startAt,
            idsOnly
        )
        return try processJSONArrayResult(result)
    }

    // MARK: - Document Queries

    /// Read where a keep-history document stands right now: its lifecycle
    /// state and the exact number of revisions still retained. A current
    /// observation, not the outcome of any particular transition.
    public func documentGetLifecycle(
        dataContractId: String,
        documentType: String,
        documentId: String
    ) async throws -> DocumentHistoryLifecycle {
        let page = try await documentGetHistory(
            dataContractId: dataContractId,
            documentType: documentType,
            documentId: documentId,
            filter: .startAtTime(ms: 0),
            limit: 1
        )
        guard let lifecycleJSON = page["lifecycle"] as? [String: Any],
              let lifecycle = DocumentHistoryLifecycle(json: lifecycleJSON) else {
            throw SDKError.serializationError("Document history response carried no complete lifecycle block")
        }
        return lifecycle
    }

    /// Get a page of a keep-history document's revision history with its
    /// lifecycle state.
    ///
    /// Returns the FFI's JSON object: `entries` (each with `time_ms`,
    /// `revision` and the canonical `document`) and `lifecycle` (see
    /// `DocumentHistoryLifecycle`). Pass the last entry's `time_ms` and
    /// `revision` back as `.startAfter` for the next page. At most ten
    /// entries per page; `limit` nil takes the default. Needs the protocol-15
    /// history layout: a page served from the earlier layout has no lifecycle
    /// block and the FFI refuses it.
    public nonisolated func documentGetHistory(
        dataContractId: String,
        documentType: String,
        documentId: String,
        filter: DocumentHistoryFilter = .startAtTime(ms: 0),
        limit: UInt32? = nil
    ) async throws -> sending [String: Any] {
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_document_fetch_history(
                handle,
                dataContractId,
                documentType,
                documentId,
                filter.ffiValue,
                filter.timeMs,
                filter.revisionValue,
                limit ?? 0
            ))
        }
        return try Self.parseJSONObject(json)
    }

    /// Get a document together with the names of its properties whose values
    /// Platform still has to draw at random (`sys.random`, protocol version
    /// 17).
    ///
    /// Returns the FFI's JSON object: `document`, `NSNull` if it does not
    /// exist, and `pending`, an array of names. The document lacks these
    /// properties until the block after the one that created it writes them;
    /// one that lacks them later has lost them.
    /// `documentWaitForRandomValues` gives them earlier.
    public nonisolated func documentGetPendingRandomValues(
        dataContractId: String,
        documentType: String,
        documentId: String
    ) async throws -> sending [String: Any] {
        try Self.refuseEmbeddedNul([
            ("dataContractId", dataContractId),
            ("documentType", documentType),
            ("documentId", documentId),
        ])
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_document_fetch_pending_random_values(
                handle,
                dataContractId,
                documentType,
                documentId
            ))
        }
        return try Self.parseJSONObject(json)
    }

    /// Get a document with the values Platform draws for it at random
    /// (`sys.random`, protocol version 17), as soon as they can be known,
    /// which is before the next block writes them.
    ///
    /// Values given early hold once the next block is committed, which writes
    /// the same ones into the document, or none at all where it cannot. Do not
    /// show them as final before that: get the document again once that block
    /// is there and compare it.
    ///
    /// Call it as soon as the state transition that creates the document was
    /// executed: asked later about one that lost its values, it can only tell
    /// if the document says when it was created (`$createdAt` or
    /// `$createdAtBlockHeight`). Throws `SDKError.timeout` when the values cannot be read
    /// within `timeoutMs` milliseconds, for example because the document does
    /// not exist, and `SDKError.randomValuesNotWritten` when the document lost
    /// them. Throws as well when they are not written yet and the
    /// network runs a protocol version newer than this SDK knows.
    ///
    /// The wait blocks a thread of the shared Platform query queue, and
    /// cancelling the task does not cut it short.
    public nonisolated func documentWaitForRandomValues(
        dataContractId: String,
        documentType: String,
        documentId: String,
        timeoutMs: UInt64
    ) async throws -> sending [String: Any] {
        try Self.refuseEmbeddedNul([
            ("dataContractId", dataContractId),
            ("documentType", documentType),
            ("documentId", documentId),
        ])
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_document_wait_for_random_values(
                handle,
                dataContractId,
                documentType,
                documentId,
                timeoutMs
            ))
        }
        return try Self.parseJSONObject(json)
    }

    /// List documents
    ///
    /// One page of the `documentType` documents of contract `dataContractId`
    /// (base58). `whereClause` and `orderByClause` are JSON arrays of
    /// `{"field", "operator", "value"}` and `{"field", "ascending"}`
    /// objects; `nil` or empty for none. Each is passed whatever the others
    /// are. `limit` is the page size; `nil` asks for 100.
    ///
    /// To page, pass the base58 id of the last document of the previous page
    /// as `startAfter` (`nil` for the first page). The page starts after that
    /// document in the query's index order, so a page can resume inside a run
    /// of documents that share the ordered field's value. The cursor is placed
    /// at that document's current stored values: if the document changes on
    /// an ordered field between pages, the next page starts from its new
    /// position without an error (moved forward, it skips the documents in
    /// between; moved back, it repeats documents already returned). If it is
    /// deleted, the search fails with "startAfter document not found". Order
    /// by a field that never changes and that the index supports, such as
    /// `$createdAt`, or restart from the first page when the cursor is gone.
    ///
    /// `startAt` is a position, as decimal text. Platform does not implement
    /// it: Rust refuses any value above 0 with `SDKError.invalidParameter`.
    /// Page with `startAfter` instead.
    ///
    /// Throws `SDKError.invalidParameter` before any request for a `startAt`
    /// that is not a decimal number from 0 to `UInt32.max`, and for a string
    /// holding a NUL character (C would read only the part before it).
    ///
    /// `nonisolated`: the contract fetch and the search both block on the
    /// network inside Rust, so they run on the shared Platform query queue
    /// (see ``performBlockingQuery(_:)``) instead of on the caller's actor.
    public nonisolated func documentList(
        dataContractId: String,
        documentType: String,
        whereClause: String? = nil,
        orderByClause: String? = nil,
        limit: UInt32? = nil,
        startAfter: String? = nil,
        startAt: String? = nil
    ) async throws -> sending [String: Any] {
        // Checked here, before any FFI call
        let startAtPosition = try Self.documentSearchStartAt(startAt)
        try Self.refuseEmbeddedNul([
            ("dataContractId", dataContractId),
            ("documentType", documentType),
            ("whereClause", whereClause),
            ("orderByClause", orderByClause),
            ("startAfter", startAfter),
        ])
        let json = try await performBlockingQuery { handle in
            try Self.documentListJSON(
                handle: handle,
                dataContractId: dataContractId,
                documentType: documentType,
                whereClause: whereClause,
                orderByClause: orderByClause,
                limit: limit,
                startAfter: startAfter,
                startAt: startAtPosition)
        }
        return try Self.parseJSONObject(json)
    }

    /// `startAt` of ``documentList(dataContractId:documentType:whereClause:orderByClause:limit:startAfter:startAt:)``
    /// as the FFI's `start_at`: `nil` is 0 (none). Text that is not a
    /// decimal number from 0 to `UInt32.max` is refused with
    /// `SDKError.invalidParameter`, never read as 0 or wrapped.
    nonisolated static func documentSearchStartAt(_ startAt: String?) throws -> UInt32 {
        guard let startAt else { return 0 }
        guard let position = UInt32(startAt) else {
            throw SDKError.invalidParameter(
                "startAt must be a decimal number from 0 to \(UInt32.max), got \"\(startAt)\"; "
                    + "page with startAfter, the id of the last document of the previous page")
        }
        return position
    }

    /// The blocking half of ``documentList(dataContractId:documentType:whereClause:orderByClause:limit:startAfter:startAt:)``.
    ///
    /// Every C string and the contract handle live until the search returns,
    /// and the search result is copied into a Swift `String` and freed before
    /// this returns, so nothing FFI-owned leaves the queue thread.
    private nonisolated static func documentListJSON(
        handle: OpaquePointer,
        dataContractId: String,
        documentType: String,
        whereClause: String?,
        orderByClause: String?,
        limit: UInt32?,
        startAfter: String?,
        startAt: UInt32
    ) throws -> String {
        // First fetch the data contract
        let contractResult = dash_sdk_data_contract_fetch(handle, dataContractId)
        if let error = contractResult.error {
            let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
            dash_sdk_error_free(error)
            throw SDKError.internalError("Failed to fetch data contract: \(errorMessage)")
        }

        guard let contractHandle = contractResult.data else {
            throw SDKError.notFound("Data contract not found")
        }

        defer {
            // Clean up contract handle when done
            let contractPtr = OpaquePointer(contractHandle)
            dash_sdk_data_contract_destroy(contractPtr)
        }

        // Every argument is passed in every combination; each C string lives
        // until the search returns. Rust validates the `startAfter` id and
        // refuses a `startAt` above 0.
        let result = documentType.withCString { documentTypePtr in
            KeyDerivation.withOptionalCString(whereClause) { wherePtr in
                KeyDerivation.withOptionalCString(orderByClause) { orderByPtr in
                    KeyDerivation.withOptionalCString(startAfter) { startAfterPtr in
                        var searchParams = DashSDKDocumentSearchParams()
                        searchParams.data_contract_handle = OpaquePointer(contractHandle)
                        searchParams.document_type = documentTypePtr
                        searchParams.where_json = wherePtr
                        searchParams.order_by_json = orderByPtr
                        searchParams.limit = limit ?? 100
                        searchParams.start_at = startAt
                        searchParams.start_after = startAfterPtr
                        return dash_sdk_document_search(handle, &searchParams)
                    }
                }
            }
        }

        return try consumeStringResult(result)
    }

    /// Get a specific document
    ///
    /// `$revision`, `$createdAt`, `$updatedAt` and `$editorId` are left out
    /// when the document holds none.
    @MainActor
    public func documentGet(dataContractId: String, documentType: String, documentId: String) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // First fetch the data contract
        let contractResult = dash_sdk_data_contract_fetch(handle, dataContractId)
        if let error = contractResult.error {
            let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
            dash_sdk_error_free(error)
            throw SDKError.internalError("Failed to fetch data contract: \(errorMessage)")
        }

        guard let contractHandle = contractResult.data else {
            throw SDKError.notFound("Data contract not found")
        }

        defer {
            // Clean up contract handle when done
            let contractPtr = OpaquePointer(contractHandle)
            dash_sdk_data_contract_destroy(contractPtr)
        }

        // Now fetch the document
        let documentResult = dash_sdk_document_fetch(handle, OpaquePointer(contractHandle), documentType, documentId)

        if let error = documentResult.error {
            let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
            dash_sdk_error_free(error)
            throw SDKError.internalError("Failed to fetch document: \(errorMessage)")
        }

        guard let documentHandle = documentResult.data else {
            throw SDKError.notFound("Document not found")
        }

        defer {
            // Clean up document handle
            dash_sdk_document_free(OpaquePointer(documentHandle))
        }

        // Get document info to convert to JSON
        let info = dash_sdk_document_get_info(OpaquePointer(documentHandle))
        defer {
            if let info = info {
                dash_sdk_document_info_free(info)
            }
        }

        guard let infoPtr = info else {
            throw SDKError.internalError("Failed to get document info")
        }

        return Self.documentJSON(
            infoPtr.pointee, dataContractId: dataContractId, documentType: documentType)
    }

    /// `documentInfo` as `documentGet` returns it. The contract and the type
    /// are what the document was fetched with: the info names neither.
    nonisolated static func documentJSON(
        _ documentInfo: DashSDKDocumentInfo,
        dataContractId: String,
        documentType: String
    ) -> [String: Any] {
        var json: [String: Any] = [
            "$id": documentInfo.id != nil ? String(cString: documentInfo.id!) : "",
            "$ownerId": documentInfo.owner_id != nil ? String(cString: documentInfo.owner_id!) : "",
            "$dataContractId": dataContractId,
            "$type": documentType
        ]
        if documentInfo.has_revision {
            json["$revision"] = documentInfo.revision
        }
        if documentInfo.has_created_at {
            json["$createdAt"] = documentInfo.created_at
        }
        if documentInfo.has_updated_at {
            json["$updatedAt"] = documentInfo.updated_at
        }
        // The revision's stored `$editorId`, when it holds one (see the FFI field's docs:
        // after a transfer the owner is the recipient, whoever signed)
        if let editorId = documentInfo.editor_id {
            json["$editorId"] = String(cString: editorId)
        }

        // Add data fields
        if documentInfo.data_fields_count > 0 && documentInfo.data_fields != nil {
            for i in 0..<Int(documentInfo.data_fields_count) {
                let field = documentInfo.data_fields!.advanced(by: i).pointee

                let fieldName = field.name != nil ? String(cString: field.name!) : ""
                let fieldValueStr = field.value != nil ? String(cString: field.value!) : ""

                // Convert field value based on type
                let fieldValue: Any
                switch field.field_type {
                case FieldInteger:
                    fieldValue = field.int_value
                case FieldFloat:
                    fieldValue = field.float_value
                case FieldBoolean:
                    fieldValue = field.bool_value
                case FieldArray, FieldObject:
                    // Parse JSON string
                    if let data = fieldValueStr.data(using: String.Encoding.utf8),
                       let parsed = try? JSONSerialization.jsonObject(with: data) {
                        fieldValue = parsed
                    } else {
                        fieldValue = fieldValueStr
                    }
                case FieldNull:
                    fieldValue = NSNull()
                case FieldBytes:
                    // For bytes, we get hex string - could convert back to Data if needed
                    fieldValue = fieldValueStr
                default: // FieldString or unknown
                    fieldValue = fieldValueStr
                }

                json[fieldName] = fieldValue
            }
        }

        return json
    }

    /// Count documents of a given type, optionally filtered by `where` and
    /// grouped by `group_by`.
    ///
    /// Thin bridge over `dash_sdk_document_count`: it fetches the contract
    /// handle (same precedent as `documentList`/`documentGet`), marshals the
    /// document type + optional `where`/`order_by`/`group_by` JSON + the
    /// `limit` sentinel in, calls the FFI, and marshals the
    /// `{"counts": {"<hexKey>": <u64>}}` payload out. All aggregation is done
    /// on the Rust side; nothing is decided here.
    ///
    /// - Parameters:
    ///   - dataContractId: Base58 id of the data contract holding the type.
    ///   - documentType: The document type name to count.
    ///   - whereJSON: Optional `[{field, operator, value}]` filter JSON.
    ///     Pass `nil` for an unfiltered count.
    ///   - orderByJSON: Optional `[{field, direction}]` JSON. Pass `nil` for
    ///     none (server defaults to ascending).
    ///   - groupByJSON: Optional `["<field>", ...]` JSON. Pass `nil` for an
    ///     aggregate (ungrouped) count.
    ///   - limit: Sentinel-encoded `int64`. `-1` = use server default
    ///     (the default). `> 0` = explicit cap. `0` is rejected at the FFI
    ///     boundary, so the wrapper rejects it before calling.
    /// - Returns: A ``DocumentCountResult`` mapping hex-encoded group key →
    ///   count. For an ungrouped count the total lives under the empty-string
    ///   key and is surfaced via ``DocumentCountResult/total``.
    @MainActor
    public func documentCount(
        dataContractId: String,
        documentType: String,
        whereJSON: String? = nil,
        orderByJSON: String? = nil,
        groupByJSON: String? = nil,
        limit: Int64 = -1
    ) async throws -> DocumentCountResult {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        guard limit != 0 else {
            // The FFI rejects limit == 0 (the v1 wire rejects Some(0)); fail
            // fast with a clear message rather than relaying it.
            throw SDKError.invalidParameter("limit must be -1 (server default) or a positive value, not 0")
        }

        // Fetch the contract handle (precedent: documentList / documentGet).
        let contractResult = dash_sdk_data_contract_fetch(handle, dataContractId)
        if let error = contractResult.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }
        guard let contractHandle = contractResult.data else {
            throw SDKError.notFound("Data contract not found")
        }
        defer {
            dash_sdk_data_contract_destroy(OpaquePointer(contractHandle))
        }

        // Marshal the optional JSON strings in. nil → null pointer = "none".
        let result = documentType.withCString { typePtr in
            withOptionalCString(whereJSON) { wherePtr in
                withOptionalCString(orderByJSON) { orderPtr in
                    withOptionalCString(groupByJSON) { groupPtr in
                        dash_sdk_document_count(
                            handle,
                            OpaquePointer(contractHandle),
                            typePtr,
                            wherePtr,
                            orderPtr,
                            groupPtr,
                            limit
                        )
                    }
                }
            }
        }

        let json = try processJSONResult(result)

        // Payload shape: {"counts": {"<hexKey>": <u64>}}.
        guard let countsObject = json["counts"] as? [String: Any] else {
            throw SDKError.serializationError("Expected 'counts' object in document count response")
        }

        var counts: [String: UInt64] = [:]
        for (key, value) in countsObject {
            if let num = value as? NSNumber {
                counts[key] = num.uint64Value
            }
        }

        return DocumentCountResult(counts: counts)
    }

    /// Sum a numeric property of a document type, optionally filtered by
    /// `where` and grouped by `group_by`.
    ///
    /// Thin bridge over `dash_sdk_document_sum`: it fetches the contract handle
    /// (same precedent as `documentCount`), marshals the document type + the
    /// required `sumProperty` + optional `where`/`order_by`/`group_by` JSON +
    /// the `limit` sentinel in, calls the FFI, and marshals the
    /// `{"grouped": <bool>, "sums": {"<hexKey>": "<decimal>"}}` payload out,
    /// parsing each decimal string into an `Int128`. All aggregation is done on
    /// the Rust side; nothing is decided here.
    ///
    /// - Parameters:
    ///   - dataContractId: Base58 id of the data contract holding the type.
    ///   - documentType: The document type name to aggregate.
    ///   - sumProperty: Name of the integer property to sum. Required and
    ///     non-empty (the FFI rejects an empty string), so the wrapper rejects
    ///     it before calling.
    ///   - whereJSON: Optional `[{field, operator, value}]` filter JSON. Pass
    ///     `nil` for an unfiltered sum.
    ///   - orderByJSON: Optional `[{field, direction}]` JSON. Pass `nil` for
    ///     none.
    ///   - groupByJSON: Optional `["<field>", ...]` JSON. Pass `nil` for an
    ///     aggregate (ungrouped) sum.
    ///   - limit: Sentinel-encoded `int64`. `-1` = server default (the
    ///     default). `> 0` = explicit cap. `0` is rejected at the FFI boundary,
    ///     so the wrapper rejects it before calling.
    /// - Returns: A ``DocumentSumResult`` mapping hex-encoded group key → sum,
    ///   with ``DocumentSumResult/isGrouped`` as the FFI reported it. For an
    ///   ungrouped sum the total lives under the empty-string key and is
    ///   surfaced via ``DocumentSumResult/total``; for a grouped sum the empty
    ///   key is a group (documents missing an optional range property).
    /// - Throws: ``SDKError/serializationError(_:)`` when `grouped` is not a
    ///   boolean or a sum in the payload is not a base-10 integer string.
    @MainActor
    public func documentSum(
        dataContractId: String,
        documentType: String,
        sumProperty: String,
        whereJSON: String? = nil,
        orderByJSON: String? = nil,
        groupByJSON: String? = nil,
        limit: Int64 = -1
    ) async throws -> DocumentSumResult {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        guard !sumProperty.isEmpty else {
            // The FFI rejects an empty sum property; fail fast with a clear
            // message rather than relaying it.
            throw SDKError.invalidParameter("sumProperty must name the numeric property to sum; it cannot be empty")
        }
        guard limit != 0 else {
            // The FFI rejects limit == 0 (the v1 wire rejects Some(0)); fail
            // fast with a clear message rather than relaying it.
            throw SDKError.invalidParameter("limit must be -1 (server default) or a positive value, not 0")
        }

        // Fetch the contract handle (precedent: documentCount).
        let contractResult = dash_sdk_data_contract_fetch(handle, dataContractId)
        if let error = contractResult.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }
        guard let contractHandle = contractResult.data else {
            throw SDKError.notFound("Data contract not found")
        }
        defer {
            dash_sdk_data_contract_destroy(OpaquePointer(contractHandle))
        }

        // Marshal the strings in. sumProperty is required (non-null);
        // nil where/order/group → null pointer = "none".
        let result = documentType.withCString { typePtr in
            sumProperty.withCString { sumPropPtr in
                withOptionalCString(whereJSON) { wherePtr in
                    withOptionalCString(orderByJSON) { orderPtr in
                        withOptionalCString(groupByJSON) { groupPtr in
                            dash_sdk_document_sum(
                                handle,
                                OpaquePointer(contractHandle),
                                typePtr,
                                sumPropPtr,
                                wherePtr,
                                orderPtr,
                                groupPtr,
                                limit
                            )
                        }
                    }
                }
            }
        }

        // Payload shape: {"grouped": <bool>, "sums": {"<hexKey>": "<decimal>"}}.
        return try DocumentSumResult(json: processJSONResult(result))
    }

    /// Average a numeric property of a document type, optionally filtered by
    /// `where` and grouped by `group_by`.
    ///
    /// Thin bridge over `dash_sdk_document_average`: it fetches the contract
    /// handle, marshals the document type + the required `sumProperty` +
    /// optional `where`/`order_by`/`group_by` JSON + the `limit` sentinel in,
    /// calls the FFI, and marshals the
    /// `{"grouped": <bool>, "averages": {"<hexKey>": {"count": <u64>, "sum": "<decimal>", "average": "<decimal>" | null}}}`
    /// payload out. Rust computes the average exactly to 4 decimal places; the
    /// wrapper passes that string through verbatim and parses `sum` into an
    /// `Int128`. All aggregation and division is done on the Rust side;
    /// nothing is decided here.
    ///
    /// - Parameters:
    ///   - dataContractId: Base58 id of the data contract holding the type.
    ///   - documentType: The document type name to aggregate.
    ///   - sumProperty: Name of the integer property to average. Required and
    ///     non-empty (the FFI rejects an empty string), so the wrapper rejects
    ///     it before calling.
    ///   - whereJSON: Optional `[{field, operator, value}]` filter JSON. Pass
    ///     `nil` for an unfiltered average.
    ///   - orderByJSON: Optional `[{field, direction}]` JSON. Pass `nil` for
    ///     none.
    ///   - groupByJSON: Optional `["<field>", ...]` JSON. Pass `nil` for an
    ///     aggregate (ungrouped) average.
    ///   - limit: Sentinel-encoded `int64`. `-1` = server default (the
    ///     default). `> 0` = explicit cap. `0` is rejected at the FFI boundary,
    ///     so the wrapper rejects it before calling.
    /// - Returns: A ``DocumentAverageResult`` mapping hex-encoded group key →
    ///   `(count, sum, average)`, with ``DocumentAverageResult/isGrouped`` as
    ///   the FFI reported it. For an ungrouped average the total lives under
    ///   the empty-string key and is surfaced via
    ///   ``DocumentAverageResult/total``; for a grouped average the empty key
    ///   is a group (documents missing an optional range property).
    /// - Throws: ``SDKError/serializationError(_:)`` when `grouped` is not a
    ///   boolean or an entry in the payload is malformed.
    @MainActor
    public func documentAverage(
        dataContractId: String,
        documentType: String,
        sumProperty: String,
        whereJSON: String? = nil,
        orderByJSON: String? = nil,
        groupByJSON: String? = nil,
        limit: Int64 = -1
    ) async throws -> DocumentAverageResult {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        guard !sumProperty.isEmpty else {
            // The FFI rejects an empty sum property; fail fast with a clear
            // message rather than relaying it.
            throw SDKError.invalidParameter("sumProperty must name the numeric property to average; it cannot be empty")
        }
        guard limit != 0 else {
            // The FFI rejects limit == 0 (the v1 wire rejects Some(0)); fail
            // fast with a clear message rather than relaying it.
            throw SDKError.invalidParameter("limit must be -1 (server default) or a positive value, not 0")
        }

        // Fetch the contract handle (precedent: documentCount).
        let contractResult = dash_sdk_data_contract_fetch(handle, dataContractId)
        if let error = contractResult.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }
        guard let contractHandle = contractResult.data else {
            throw SDKError.notFound("Data contract not found")
        }
        defer {
            dash_sdk_data_contract_destroy(OpaquePointer(contractHandle))
        }

        // Marshal the strings in. sumProperty is required (non-null);
        // nil where/order/group → null pointer = "none".
        let result = documentType.withCString { typePtr in
            sumProperty.withCString { sumPropPtr in
                withOptionalCString(whereJSON) { wherePtr in
                    withOptionalCString(orderByJSON) { orderPtr in
                        withOptionalCString(groupByJSON) { groupPtr in
                            dash_sdk_document_average(
                                handle,
                                OpaquePointer(contractHandle),
                                typePtr,
                                sumPropPtr,
                                wherePtr,
                                orderPtr,
                                groupPtr,
                                limit
                            )
                        }
                    }
                }
            }
        }

        // Payload shape:
        // {"grouped": <bool>, "averages": {"<hexKey>": {"count": <u64>, "sum": "<decimal>", "average": "<decimal>" | null}}}.
        return try DocumentAverageResult(json: processJSONResult(result))
    }

    /// Call `body` with a `const char *` for an optional Swift string,
    /// passing a null pointer when the string is `nil`. Mirrors the FFI's
    /// "null/empty means none" contract for the where/order/group JSON args.
    private func withOptionalCString<R>(
        _ string: String?,
        _ body: (UnsafePointer<CChar>?) -> R
    ) -> R {
        if let string = string {
            return string.withCString { body($0) }
        } else {
            return body(nil)
        }
    }

    // MARK: - DPNS Queries

    /// Get DPNS usernames for identity
    ///
    /// `nonisolated`: the lookup blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func dpnsGetUsername(identityId: String, limit: UInt32?) async throws -> sending [[String: Any]] {
        let json: String? = try await performBlockingQuery { handle in
            let result = dash_sdk_dpns_get_usernames(handle, identityId, limit ?? 10)
            // No data and no error means no usernames.
            if result.error == nil && result.data == nil {
                return nil
            }
            return try Self.consumeStringResult(result)
        }
        guard let json else {
            return []
        }
        return try Self.parseJSONArray(json)
    }

    /// Check DPNS name availability
    ///
    /// `nonisolated`: the lookup blocks on the network inside Rust, so it
    /// runs on the shared Platform query queue (see
    /// ``performBlockingQuery(_:)``) instead of on the caller's actor — this
    /// is called while the user types a username.
    public nonisolated func dpnsCheckAvailability(name: String) async throws -> Bool {
        try await performBlockingQuery { handle in
            try Self.dpnsCheckAvailabilityBlocking(handle: handle, name: name)
        }
    }

    /// The blocking half of ``dpnsCheckAvailability(name:)``. `name` is
    /// bridged to a C string that lives for the whole FFI call; the result is
    /// copied and freed here.
    private nonisolated static func dpnsCheckAvailabilityBlocking(
        handle: OpaquePointer,
        name: String
    ) throws -> Bool {
        // Call native FFI function
        let result = dash_sdk_dpns_check_availability(handle, name)

        // Process the result to get the availability info
        let json = try parseJSONObject(consumeStringResult(result))

        // Extract the "available" boolean from the result
        guard let isAvailable = json["available"] as? Bool else {
            throw SDKError.serializationError("Failed to parse availability result")
        }

        return isAvailable
    }

    /// Get non-resolved DPNS contests for a specific identity
    @MainActor
    public func dpnsGetNonResolvedContestsForIdentity(identityId: String, limit: UInt32?) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Call native FFI function which now returns a pointer to DashSDKContestedNamesList
        guard let contestedNamesListPtr = dash_sdk_dpns_get_non_resolved_contests_for_identity(handle, identityId, limit ?? 20) else {
            throw SDKError.internalError("Failed to get contested names")
        }

        defer {
            // Free the C structure when done
            dash_sdk_contested_names_list_free(contestedNamesListPtr)
        }

        // Convert C structure to Swift dictionary
        let contestedNamesList = contestedNamesListPtr.pointee
        var result: [String: Any] = [:]

        if contestedNamesList.count > 0 && contestedNamesList.names != nil {
            for i in 0..<contestedNamesList.count {
                let contestedName = contestedNamesList.names![Int(i)]

                // Get the name
                guard let namePtr = contestedName.name else { continue }
                let name = String(cString: namePtr)

                // Parse contest info
                var contestInfo: [String: Any] = [:]
                let contest = contestedName.contest_info

                // Add end time
                contestInfo["endTime"] = contest.end_time
                contestInfo["hasWinner"] = contest.has_winner

                // Add vote tallies
                contestInfo["abstainVotes"] = contest.abstain_votes
                contestInfo["lockVotes"] = contest.lock_votes

                // Parse contenders
                var contenders: [[String: Any]] = []
                if contest.contender_count > 0 && contest.contenders != nil {
                    for j in 0..<contest.contender_count {
                        let contender = contest.contenders![Int(j)]

                        var contenderDict: [String: Any] = [:]
                        if let idPtr = contender.identity_id {
                            contenderDict["identifier"] = String(cString: idPtr)
                        }
                        contenderDict["votes"] = "ResourceVote { vote_choice: TowardsIdentity, strength: \(contender.vote_count) }"
                        // The spelling this contender actually requested
                        // ("pizza"), where the contest key is the normalized
                        // form ("p1zza"). Absent when the SDK could not decode
                        // their document. Prefer the typed
                        // `dpnsActiveContests` / `dpnsContestsForIdentity`,
                        // which also give the tally as an integer.
                        if let labelPtr = contender.label {
                            let label = String(cString: labelPtr)
                            if !label.isEmpty { contenderDict["label"] = label }
                        }
                        // When this contender submitted its request, in
                        // milliseconds since the epoch (as `endTime`), 0
                        // included. Absent when the document carries no date.
                        if contender.has_created_at {
                            contenderDict["createdAt"] = contender.created_at
                        }

                        contenders.append(contenderDict)
                    }
                }
                contestInfo["contenders"] = contenders

                result[name] = contestInfo
            }
        }

        return result
    }

    /// Get current DPNS contests (active vote polls)
    @MainActor
    public func dpnsGetCurrentContests(startTime: UInt64 = 0, endTime: UInt64 = 0, limit: UInt16 = 100) async throws -> [String: UInt64] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Call native FFI function which returns a pointer to DashSDKNameTimestampList
        guard let nameTimestampListPtr = dash_sdk_dpns_get_current_contests(handle, startTime, endTime, limit) else {
            throw SDKError.internalError("Failed to get current contests")
        }

        defer {
            // Free the C structure when done
            dash_sdk_name_timestamp_list_free(nameTimestampListPtr)
        }

        // Convert C structure to Swift dictionary
        let nameTimestampList = nameTimestampListPtr.pointee
        var result: [String: UInt64] = [:]

        if nameTimestampList.count > 0 && nameTimestampList.entries != nil {
            for i in 0..<nameTimestampList.count {
                let entry = nameTimestampList.entries![Int(i)]

                guard let namePtr = entry.name else { continue }
                let name = String(cString: namePtr)
                result[name] = entry.end_time
            }
        }

        return result
    }

    /// Get the vote state for a contested DPNS username. `name` is a label or
    /// a full name in any case ("alice", "Alice.DASH"); the SDK normalizes it.
    /// A name holding a NUL is refused with ``SDKError/invalidParameter(_:)``.
    ///
    /// `nonisolated`: the query blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func dpnsGetContestedVoteState(
        name: String,
        limit: UInt32 = 100
    ) async throws -> sending [String: Any] {
        let json = try await performBlockingQuery { handle in
            try withDecisionProposalCString(
                name, field: "name", invalid: SDKError.invalidParameter
            ) { namePtr in
                try Self.consumeStringResult(
                    dash_sdk_dpns_get_contested_vote_state(handle, namePtr, limit))
            }
        }
        return try Self.parseJSONObject(json)
    }

    /// Get the masternodes that voted for `contestantId` (base58) in the
    /// contest for a DPNS username. `name` is a label or a full name in any
    /// case ("alice", "Alice.DASH"); the SDK normalizes it and reads the
    /// voters in pages. `limit` 0 returns every voter. Each element is
    /// `["voter_id": base58]`.
    ///
    /// Live contests only: finalization moves the votes into the contest's
    /// stored record and deletes the live ones this reads, so a contest that
    /// has ended throws ``SDKError`` saying so instead of returning `[]`.
    /// `[]` means no live voter entries were found; the contest or the
    /// contestant may not exist, so it does not show a live contestant with
    /// no votes. A string holding a NUL is refused with
    /// ``SDKError/invalidParameter(_:)``.
    ///
    /// `nonisolated`: the query blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func dpnsGetContestedVotersForIdentity(
        name: String,
        contestantId: String,
        limit: UInt32 = 0
    ) async throws -> sending [[String: Any]] {
        let json = try await performBlockingQuery { handle in
            try withDecisionProposalCString(
                name, field: "name", invalid: SDKError.invalidParameter
            ) { namePtr in
                try withDecisionProposalCString(
                    contestantId, field: "contestantId", invalid: SDKError.invalidParameter
                ) { contestantIdPtr in
                    try Self.consumeStringResult(
                        dash_sdk_dpns_get_contested_voters_for_identity(
                            handle, namePtr, contestantIdPtr, limit))
                }
            }
        }
        return try Self.parseJSONArray(json)
    }

    /// Get the contested DPNS usernames: the normalized labels with a contest
    /// on record, in ascending order. The SDK reads them in pages until
    /// `limit` labels are read or none are left.
    ///
    /// `nonisolated`: the paged reads block on the network inside Rust, so
    /// they run on the shared Platform query queue (see
    /// ``performBlockingQuery(_:)``) instead of on the caller's actor.
    ///
    /// - Parameters:
    ///   - limit: Maximum number of labels; 0 returns every label.
    ///   - startAfter: A normalized label to list after (exclusive), or `nil`
    ///     to start from the first label. A label holding a NUL is refused
    ///     with ``SDKError/invalidParameter(_:)``.
    public nonisolated func dpnsGetAllContestedUsernames(limit: UInt32, startAfter: String?) async throws -> [String] {
        try await performBlockingQuery { handle in
            let json = try withDecisionProposalCString(
                startAfter, field: "startAfter", invalid: SDKError.invalidParameter
            ) { startAfterPtr in
                try Self.consumeStringResult(
                    dash_sdk_dpns_get_all_contested_usernames(handle, limit, startAfterPtr))
            }
            guard let labels = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String] else {
                throw SDKError.serializationError("Failed to parse contested usernames JSON")
            }
            return labels
        }
    }

    /// Get contested DPNS usernames that are not yet resolved
    public func dpnsGetContestedNonResolvedUsernames(limit: UInt32 = 100) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Call native FFI function which returns a pointer to DashSDKContestedNamesList
        guard let contestedNamesListPtr = dash_sdk_dpns_get_contested_non_resolved_usernames(handle, limit) else {
            throw SDKError.internalError("Failed to get contested names")
        }

        defer {
            // Free the C structure when done
            dash_sdk_contested_names_list_free(contestedNamesListPtr)
        }

        // Convert C structure to Swift dictionary
        let contestedNamesList = contestedNamesListPtr.pointee
        var result: [String: Any] = [:]

        if contestedNamesList.count > 0 && contestedNamesList.names != nil {
            for i in 0..<contestedNamesList.count {
                let contestedName = contestedNamesList.names![Int(i)]

                // Get the name
                guard let namePtr = contestedName.name else { continue }
                let name = String(cString: namePtr)

                // Parse contest info
                var contestInfo: [String: Any] = [:]
                let contest = contestedName.contest_info

                // Add end time
                contestInfo["endTime"] = contest.end_time
                contestInfo["hasWinner"] = contest.has_winner

                // Add vote tallies
                contestInfo["abstainVotes"] = contest.abstain_votes
                contestInfo["lockVotes"] = contest.lock_votes

                // Parse contenders
                var contenders: [[String: Any]] = []
                if contest.contender_count > 0 && contest.contenders != nil {
                    for j in 0..<contest.contender_count {
                        let contender = contest.contenders![Int(j)]

                        var contenderDict: [String: Any] = [:]
                        if let idPtr = contender.identity_id {
                            contenderDict["identifier"] = String(cString: idPtr)
                        }
                        contenderDict["votes"] = "ResourceVote { vote_choice: TowardsIdentity, strength: \(contender.vote_count) }"
                        // The spelling this contender actually requested
                        // ("pizza"), where the contest key is the normalized
                        // form ("p1zza"). Absent when the SDK could not decode
                        // their document. Prefer the typed
                        // `dpnsActiveContests` / `dpnsContestsForIdentity`,
                        // which also give the tally as an integer.
                        if let labelPtr = contender.label {
                            let label = String(cString: labelPtr)
                            if !label.isEmpty { contenderDict["label"] = label }
                        }
                        // When this contender submitted its request, in
                        // milliseconds since the epoch (as `endTime`), 0
                        // included. Absent when the document carries no date.
                        if contender.has_created_at {
                            contenderDict["createdAt"] = contender.created_at
                        }

                        contenders.append(contenderDict)
                    }
                }
                contestInfo["contenders"] = contenders

                result[name] = contestInfo
            }
        }

        return result
    }

    /// Resolve DPNS name to identity ID
    public func dpnsResolve(name: String) async throws -> String {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_identity_resolve_name(handle, name)

        if let error = result.error {
            let errorMessage = error.pointee.message != nil ? String(cString: error.pointee.message!) : "Unknown error"
            dash_sdk_error_free(error)
            throw SDKError.internalError(errorMessage)
        }

        guard let dataPtr = result.data else {
            throw SDKError.notFound("Name not found")
        }

        // Cast to DashSDKBinaryData to get the binary identity ID
        let binaryData = dataPtr.assumingMemoryBound(to: DashSDKBinaryData.self).pointee

        // Convert the 32-byte identity ID to hex string
        let identityIdData = Data(bytes: binaryData.data, count: Int(binaryData.len))
        let identityIdHex = identityIdData.toHexString()

        // Free the binary data
        dash_sdk_binary_data_free(dataPtr.assumingMemoryBound(to: DashSDKBinaryData.self))

        return identityIdHex
    }

    /// Search DPNS names by prefix
    @MainActor
    public func dpnsSearch(prefix: String, limit: UInt32? = nil) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Call native FFI function
        let result = dash_sdk_dpns_search(handle, prefix, limit ?? 10)

        return try processJSONArrayResult(result)
    }

    // MARK: - Voting & Contested Resources Queries

    /// Get contested resources: the values of the first index property not
    /// fixed by `startIndexValues` (and, when given, followed by
    /// `endIndexValues`). For DPNS usernames pass `startIndexValues: ["dash"]`
    /// to list the contested labels; with no start values only the parent
    /// level (`dash`) is listed.
    ///
    /// Index values are strings the FFI reads in this order: a value starting
    /// with a backslash (`\`) is text with that one backslash removed; else a
    /// `"0x"`-prefixed value is hex bytes; else the value is text. Encode text
    /// with ``ContestedIndexValue/text(_:)`` (a DPNS label normalized to
    /// `0xf0rd` must be sent as `\0xf0rd`) and bytes with
    /// ``ContestedIndexValue/bytes(_:)``.
    ///
    /// Each returned resource carries `id` (its own index value) and
    /// `index_values` (the path to pass to
    /// ``getContestedResourceVoteState(dataContractId:documentTypeName:indexName:indexValues:resultType:allowIncludeLockedAndAbstainingVoteTally:count:)``),
    /// both already encoded this way. See ``ContestedIndexValue`` for when
    /// they can be passed back unchanged.
    public func getContestedResources(
        documentTypeName: String,
        dataContractId: String,
        indexName: String,
        startIndexValues: [String]? = nil,
        endIndexValues: [String]? = nil,
        limit: UInt32?,
        orderAscending: Bool
    ) async throws -> [[String: Any]] {
        let startIndexValuesJson = try startIndexValues.map { try Self.indexValuesJson($0) }
        let endIndexValuesJson = try endIndexValues.map { try Self.indexValuesJson($0) }

        let json = try await performBlockingQuery { handle in
            try Self.consumeOptionalStringResult(
                dash_sdk_contested_resource_get_resources(
                    handle,
                    dataContractId,
                    documentTypeName,
                    indexName,
                    startIndexValuesJson,
                    endIndexValuesJson,
                    limit ?? 100,
                    orderAscending
                ))
        }
        guard let json else {
            return []
        }
        return try Self.parseJSONArray(json)
    }

    /// Encode index values as the JSON string array the contested-resource
    /// FFI queries read.
    private static func indexValuesJson(_ values: [String]) throws -> String {
        let data = try JSONSerialization.data(withJSONObject: values)
        guard let json = String(data: data, encoding: .utf8) else {
            throw SDKError.serializationError("Failed to encode index values")
        }
        return json
    }

    /// Get contested resource vote state.
    ///
    /// `indexValues` is the poll's full index key, one value per index
    /// property (for DPNS: `["dash", <normalized label>]`). Drive refuses a
    /// key of the wrong length.
    ///
    /// `resultType` names the FFI result type: `"documents"`, `"vote_tally"`
    /// or `"documents_and_vote_tally"`. The result is the FFI's JSON object,
    /// or an empty dictionary when the poll has no data. Every field except
    /// `contenders` may be absent, so decode each as optional, not as zero:
    /// a contender's `vote_count` is left out when its tally was not read
    /// (`"documents"` mode); `abstain_vote_tally` and `lock_vote_tally` are
    /// left out when not returned; `winner_info` (with `block_info`) is
    /// present only once the poll has ended.
    ///
    /// `count` is the limit of a single request (nil sends 100); a finished
    /// poll answers with every contender of its record whatever the limit.
    /// `"documents"` mode does not read a finalized poll's stored record: for
    /// a contest that ended use a tally-bearing mode (`"vote_tally"` or
    /// `"documents_and_vote_tally"`), where the contenders' document bytes
    /// may be unavailable.
    ///
    /// Index values are strings the FFI reads in this order: a value starting
    /// with a backslash (`\`) is text with that one backslash removed; else a
    /// `"0x"`-prefixed value is hex bytes; else the value is text. Encode text
    /// with ``ContestedIndexValue/text(_:)`` (a DPNS label normalized to
    /// `0xf0rd` must be sent as `\0xf0rd`) and bytes with
    /// ``ContestedIndexValue/bytes(_:)``.
    public func getContestedResourceVoteState(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        resultType: String,
        allowIncludeLockedAndAbstainingVoteTally: Bool,
        count: UInt32?
    ) async throws -> [String: Any] {
        // Map the result type name to the FFI discriminant.
        let resultTypeInt: UInt8
        switch resultType {
        case "documents": resultTypeInt = 0
        case "vote_tally": resultTypeInt = 1
        case "documents_and_vote_tally": resultTypeInt = 2
        default:
            throw SDKError.invalidParameter(
                "resultType must be documents, vote_tally or documents_and_vote_tally, got \(resultType)"
            )
        }

        let indexValuesJson = try Self.indexValuesJson(indexValues)

        let json = try await performBlockingQuery { handle in
            try Self.consumeOptionalStringResult(
                dash_sdk_contested_resource_get_vote_state(
                    handle,
                    dataContractId,
                    documentTypeName,
                    indexName,
                    indexValuesJson,
                    resultTypeInt,
                    allowIncludeLockedAndAbstainingVoteTally,
                    count ?? 100
                ))
        }
        guard let json else {
            return [:]
        }
        return try Self.parseJSONObject(json)
    }

    /// Get contested resource voters for identity.
    ///
    /// Reads the live votes only. After a contest ends its live votes are
    /// removed and this returns `[]`, so an empty result does not mean
    /// nobody voted. For a DPNS username use
    /// ``dpnsGetContestedVotersForIdentity(name:contestantId:limit:)``,
    /// which reports a contest that ended.
    ///
    /// `indexValues` is the poll's full index key, one value per index
    /// property (for DPNS: `["dash", <normalized label>]`). Drive refuses a
    /// key of the wrong length.
    ///
    /// Index values are strings the FFI reads in this order: a value starting
    /// with a backslash (`\`) is text with that one backslash removed; else a
    /// `"0x"`-prefixed value is hex bytes; else the value is text. Encode text
    /// with ``ContestedIndexValue/text(_:)`` (a DPNS label normalized to
    /// `0xf0rd` must be sent as `\0xf0rd`) and bytes with
    /// ``ContestedIndexValue/bytes(_:)``.
    public func getContestedResourceVotersForIdentity(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        contestantId: String,
        count: UInt32?,
        orderAscending: Bool
    ) async throws -> [[String: Any]] {
        let indexValuesJson = try Self.indexValuesJson(indexValues)

        let json = try await performBlockingQuery { handle in
            try Self.consumeOptionalStringResult(
                dash_sdk_contested_resource_get_voters_for_identity(
                    handle,
                    dataContractId,
                    documentTypeName,
                    indexName,
                    indexValuesJson,
                    contestantId,
                    count ?? 100,
                    orderAscending
                ))
        }
        guard let json else {
            return []
        }
        return try Self.parseJSONArray(json)
    }

    /// Get one page of the contested resource votes of an identity. Each vote
    /// carries `vote_poll_id`, `resource_vote_choice` and `vote_count`, the number
    /// of times the identity has voted on that vote poll.
    ///
    /// The votes come in the order of their vote poll ids: to read the next page,
    /// pass the last vote's `vote_poll_id` (base58) as `startAfter`. An id
    /// holding a NUL is refused with ``SDKError/invalidParameter(_:)``.
    public func getContestedResourceIdentityVotes(
        identityId: String,
        limit: UInt32?,
        startAfter: String? = nil,
        orderAscending: Bool
    ) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        try Self.refuseEmbeddedNul([("identityId", identityId), ("startAfter", startAfter)])

        let result = dash_sdk_contested_resource_get_identity_votes(
            handle,
            identityId,
            limit ?? 100,
            startAfter,
            orderAscending
        )
        return try processJSONArrayResult(result)
    }

    // MARK: - Contested Resource Vote (write path)

    /// Cast a masternode contested-resource (DPNS) vote and wait for the
    /// platform response.
    ///
    /// Thin bridge over `dash_sdk_contested_resource_cast_vote`: it marshals
    /// the vote poll, the choice, the masternode `proTxHash`, and the 32-byte
    /// voting private key in, then surfaces success / failure out. All of the
    /// transition assembly + signing + broadcast happens on the Rust side
    /// (rs-sdk's `PutVote`); nothing is decided here.
    ///
    /// - Important: Contested-resource votes are cast by **masternodes** using
    ///   their masternode voting key (tied to a `proTxHash`). A regular wallet
    ///   is not a masternode and has no voting key, so a vote from such a
    ///   wallet reaches a deterministic authorization rejection on the platform
    ///   side. Supplying a genuine masternode `proTxHash` + voting private key
    ///   is required for an accepted vote.
    ///
    /// - Parameters:
    ///   - dataContractId: Base58 contested resource's data-contract id (DPNS
    ///     for username contests).
    ///   - documentTypeName: Contested document type (e.g. `"domain"`).
    ///   - indexName: Contested index name (e.g. `"parentNameAndLabel"`).
    ///   - indexValues: Index values identifying the contested resource
    ///     (e.g. `["dash", "a11ce"]`). A value starting with a backslash (`\`)
    ///     is text with that one backslash removed; else a `"0x"`-prefixed
    ///     value is hex bytes; else the value is text. Encode text with
    ///     ``ContestedIndexValue/text(_:)`` (a DPNS label normalized to
    ///     `0xf0rd` must be sent as `\0xf0rd`), or use
    ///     ``DPNSVotePoll/indexValues(normalizedLabel:)`` for a DPNS contest.
    ///   - choice: TowardsIdentity / Abstain / Lock.
    ///   - proTxHash: The masternode's 32-byte pro_tx_hash in **WIRE order** — the
    ///     orientation `Txid` stores, which is what a parsed ProRegTx yields
    ///     (`reg.txid()`) and what a wallet holds internally. NOT the byte
    ///     order of the hex Core displays, which is its reverse.
    ///
    ///     This matters and is not interchangeable: Platform identifies
    ///     masternodes by the opposite orientation (`ProTxHash` is declared
    ///     `#[hash_newtype(forward)]`, `Txid` is not), so the Rust side
    ///     reverses these bytes before deriving the voter identity. Passing
    ///     display order here asks Platform for an identity that has never
    ///     existed, and the vote is rejected as having no voter identity.
    ///   - votingPrivateKey: The masternode's 32-byte voting private key. The
    ///     matching `ECDSA_HASH160` voting public key and the signer are
    ///     derived from this on the Rust side; the key bytes are not retained.
    ///
    /// `nonisolated`: the broadcast blocks on the network inside Rust, so it
    /// runs on the shared Platform query queue (see
    /// ``performBlockingQuery(_:)``) instead of on the caller's actor.
    public nonisolated func castContestedResourceVote(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        proTxHash: Data,
        votingPrivateKey: Data
    ) async throws {
        try await castContestedResourceVote(
            dataContractId: dataContractId, documentTypeName: documentTypeName, indexName: indexName,
            indexValues: indexValues, choice: choice, proTxHash: proTxHash,
            votingPrivateKey: votingPrivateKey, waitEvidence: .discard)
    }

    /// ``castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingPrivateKey:)``
    /// with the evidence of its wait: what Rust verified about the vote.
    public nonisolated func castContestedResourceVoteWithWaitResult(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        proTxHash: Data,
        votingPrivateKey: Data
    ) async throws -> WaitEvidence {
        try await castContestedResourceVote(
            dataContractId: dataContractId, documentTypeName: documentTypeName, indexName: indexName,
            indexValues: indexValues, choice: choice, proTxHash: proTxHash,
            votingPrivateKey: votingPrivateKey, waitEvidence: .keep)
    }

    private nonisolated func castContestedResourceVote<Evidence>(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        proTxHash: Data,
        votingPrivateKey: Data,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard proTxHash.count == 32 else {
            throw SDKError.invalidParameter("proTxHash must be exactly 32 bytes")
        }
        guard votingPrivateKey.count == 32 else {
            throw SDKError.invalidParameter("votingPrivateKey must be exactly 32 bytes")
        }

        let indexValuesData = try JSONSerialization.data(withJSONObject: indexValues)
        let indexValuesJson = String(data: indexValuesData, encoding: .utf8) ?? "[]"

        let voteChoiceTag = choice.ffiTag
        let contenderId: String? = {
            if case let .towardsIdentity(id) = choice { return id }
            return nil
        }()
        try Self.refuseEmbeddedNul([
            ("dataContractId", dataContractId),
            ("documentTypeName", documentTypeName),
            ("indexName", indexName),
            ("indexValues", indexValuesJson),
            ("contenderId", contenderId),
        ])
        let networkValue = network.ffiValue

        return try await performBlockingQuery { handle in
            var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
            defer { dash_sdk_string_free(waitEvidenceJSON) }
            let result = waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                proTxHash.withUnsafeBytes { proTxPtr in
                    votingPrivateKey.withUnsafeBytes { keyPtr in
                        dash_sdk_contested_resource_cast_vote_with_wait_result(
                            handle,
                            dataContractId,
                            documentTypeName,
                            indexName,
                            indexValuesJson,
                            voteChoiceTag,
                            contenderId,
                            proTxPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                            keyPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                            networkValue,
                            waitResultOut
                        )
                    }
                }
            }
            try Self.processVoidResult(result)
            return try waitEvidence.read(waitEvidenceJSON)
        }
    }

    /// Cast a masternode contested-resource (DPNS) vote signed by `signer`
    /// and wait for the platform response.
    ///
    /// Thin bridge over `dash_sdk_contested_resource_cast_vote_with_signer`:
    /// the same vote as
    /// ``castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingPrivateKey:)``,
    /// but no key bytes cross the FFI. The Rust side builds the masternode's
    /// voting key from `votingAddress` (id 0, `VOTING`, `ECDSA_HASH160`) and
    /// asks `signer` to sign with it, so the signer is asked for the 20-byte
    /// voting address with key type `ECDSA_HASH160`. Use
    /// ``KeychainSigner/withStoredMasternodeVotingKey(identityId:proTxHash:sdk:isolation:perform:)``
    /// to make a loaded masternode identity's stored voting key signable for
    /// the call.
    ///
    /// - Parameters:
    ///   - dataContractId, documentTypeName, indexName, indexValues, choice:
    ///     As for
    ///     ``castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingPrivateKey:)``.
    ///   - proTxHash: The masternode's 32-byte pro_tx_hash in **WIRE order**,
    ///     exactly as
    ///     ``castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingPrivateKey:)``
    ///     takes it: NOT the byte order of the hex Core displays, which is its
    ///     reverse. The Rust side reverses these bytes before deriving the
    ///     voter identity.
    ///   - votingAddress: The masternode's 20-byte voting address, the
    ///     hash160 of the voting public key.
    ///   - signer: Signs with the voting key. Kept alive for the whole call.
    ///
    /// `nonisolated`: the broadcast blocks on the network inside Rust, so it
    /// runs on the shared Platform query queue (see
    /// ``performBlockingQuery(_:)``) instead of on the caller's actor.
    public nonisolated func castContestedResourceVote(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner
    ) async throws {
        try await castContestedResourceVote(
            dataContractId: dataContractId, documentTypeName: documentTypeName, indexName: indexName,
            indexValues: indexValues, choice: choice, proTxHash: proTxHash,
            votingAddress: votingAddress, signer: signer, waitEvidence: .discard)
    }

    /// ``castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingAddress:signer:)``
    /// with the evidence of its wait: what Rust verified about the vote.
    public nonisolated func castContestedResourceVoteWithWaitResult(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner
    ) async throws -> WaitEvidence {
        try await castContestedResourceVote(
            dataContractId: dataContractId, documentTypeName: documentTypeName, indexName: indexName,
            indexValues: indexValues, choice: choice, proTxHash: proTxHash,
            votingAddress: votingAddress, signer: signer, waitEvidence: .keep)
    }

    private nonisolated func castContestedResourceVote<Evidence>(
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: [String],
        choice: ContestedResourceVoteChoice,
        proTxHash: Data,
        votingAddress: Data,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try signer.verifyCheckedVotingScope(network: network, proTxHash: proTxHash, votingAddress: votingAddress)
        guard proTxHash.count == 32 else {
            throw SDKError.invalidParameter("proTxHash must be exactly 32 bytes")
        }
        guard votingAddress.count == 20 else {
            throw SDKError.invalidParameter("votingAddress must be exactly 20 bytes")
        }

        let indexValuesData = try JSONSerialization.data(withJSONObject: indexValues)
        let indexValuesJson = String(data: indexValuesData, encoding: .utf8) ?? "[]"

        let voteChoiceTag = choice.ffiTag
        let contenderId: String? = {
            if case let .towardsIdentity(id) = choice { return id }
            return nil
        }()
        try Self.refuseEmbeddedNul([
            ("dataContractId", dataContractId),
            ("documentTypeName", documentTypeName),
            ("indexName", indexName),
            ("indexValues", indexValuesJson),
            ("contenderId", contenderId),
        ])

        return try await performBlockingQuery { handle in
            var waitEvidenceJSON: UnsafeMutablePointer<CChar>?
            defer { dash_sdk_string_free(waitEvidenceJSON) }
            // The signer's FFI handle holds an unretained pointer to
            // `signer`, so pin it for the whole call (see the lifetime
            // contract on `KeychainSigner`).
            let result = withExtendedLifetime(signer) {
                waitEvidence.passing(&waitEvidenceJSON) { waitResultOut in
                    proTxHash.withUnsafeBytes { proTxPtr in
                        votingAddress.withUnsafeBytes { addressPtr in
                            dash_sdk_contested_resource_cast_vote_with_signer_with_wait_result(
                                handle,
                                dataContractId,
                                documentTypeName,
                                indexName,
                                indexValuesJson,
                                voteChoiceTag,
                                contenderId,
                                proTxPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                addressPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                signer.handle,
                                waitResultOut
                            )
                        }
                    }
                }
            }
            // Keeps the Rust error code (e.g. InvalidParameter); no data on success.
            try DecisionProposalFFI.throwIfFailed(result)
            return try waitEvidence.read(waitEvidenceJSON)
        }
    }

    /// Refuses, as `SDKError.invalidParameter` naming the field, a string
    /// with an embedded NUL: C reads each string only up to its first NUL, so
    /// it would act on a prefix. The same check the proposal wrappers make
    /// (``withDecisionProposalCString(_:field:invalid:_:)``); `nil` passes.
    private nonisolated static func refuseEmbeddedNul(_ fields: [(name: String, value: String?)]) throws {
        for field in fields {
            try withDecisionProposalCString(
                field.value,
                field: field.name,
                invalid: SDKError.invalidParameter
            ) { _ in }
        }
    }

    /// Process a `DashSDKResult` that carries no payload on success (the
    /// broadcast / put-style FFIs return `NoData`). Throws on the error arm,
    /// otherwise returns. Frees the FFI-owned error string on the failure path.
    private nonisolated static func processVoidResult(_ result: DashSDKResult) throws {
        if let error = result.error {
            let errorMessage = error.pointee.message != nil
                ? String(cString: error.pointee.message!)
                : "Unknown error"
            let failure = SDKError.stateTransitionFailure(errorMessage, ffiError: error.pointee)
            dash_sdk_error_free(error)
            throw failure
        }
    }

    /// Get vote polls by end date.
    ///
    /// Both bounds are included. An omitted (`nil`) `startTimeMs` or
    /// `endTimeMs` is no bound on that side.
    ///
    /// To read the next page, pass the `timestamp` of the last entry as
    /// `startTimeMs` (as `endTimeMs` when `orderAscending` is false) and skip the
    /// polls you already have: `limit` counts polls, so a page can end between two
    /// polls with the same end time. If a full page holds a single end time, ask
    /// again with a larger `limit`. A node takes no more than its own cap, 100 by
    /// default: polls beyond that with one end time can not be read this way.
    public func getVotePollsByEndDate(
        startTimeMs: UInt64?,
        endTimeMs: UInt64?,
        limit: UInt32?,
        orderAscending: Bool
    ) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let bounds = Self.votePollsByEndDateFFIBounds(startTimeMs: startTimeMs, endTimeMs: endTimeMs)
        let result = dash_sdk_voting_get_vote_polls_by_end_date(
            handle,
            bounds.startTimeMs,
            true, // start_time_included
            bounds.endTimeMs,
            true, // end_time_included
            limit ?? 100,
            orderAscending
        )
        return try processJSONArrayResult(result)
    }

    /// The start and end of ``getVotePollsByEndDate(startTimeMs:endTimeMs:limit:orderAscending:)``
    /// as the FFI's `start_time_ms` and `end_time_ms`. An omitted bound is 0,
    /// which is how the FFI reads "no bound". `UInt64.max` is not "no bound":
    /// Drive's key for a time flips its top bit, so the key for `UInt64.max`
    /// sorts below every real time and an end of `UInt64.max` matches nothing.
    ///
    /// `nonisolated`: the unit tests call it off the main actor.
    nonisolated static func votePollsByEndDateFFIBounds(
        startTimeMs: UInt64?,
        endTimeMs: UInt64?
    ) -> (startTimeMs: UInt64, endTimeMs: UInt64) {
        (startTimeMs ?? 0, endTimeMs ?? 0)
    }


    // MARK: - Protocol & Version Queries

    /// Get protocol version upgrade state
    public func getProtocolVersionUpgradeState() async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_protocol_version_get_upgrade_state(handle)

        // Special handling for protocol version upgrade state which returns an array
        if let error = result.error {
            // Preserve the FFI error code so transport failures (e.g. an evonode
            // serving an expired TLS certificate) surface as .networkError
            // rather than a misleading .internalError.
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }

        // If no data, return empty result
        if result.data == nil {
            return ["upgrades": []]
        }

        let jsonArray = try processJSONArrayResult(result)
        return ["upgrades": jsonArray]
    }

    /// Get protocol version upgrade vote status
    ///
    /// A nil `count` asks for the SDK's default page (100 entries); the FFI
    /// reads a count of 0 as "not given".
    public func getProtocolVersionUpgradeVoteStatus(startProTxHash: String?, count: UInt32?) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_protocol_version_get_upgrade_vote_status(handle, startProTxHash, count ?? 0)
        return try processJSONArrayResult(result)
    }

    /// Read the cached authenticated network version; this does not make a request.
    public func protocolVersionInfo() throws -> ProtocolVersionInfo {
        guard let handle else { throw SDKError.invalidState("SDK not initialized") }
        let json = try Self.consumeStringResult(dash_sdk_get_protocol_version_info(handle))
        return try JSONDecoder().decode(ProtocolVersionInfo.self, from: Data(json.utf8))
    }

    // MARK: - Epoch & Block Queries

    /// Get epochs info
    ///
    /// A nil `count` asks for the SDK's default page (100 entries); the FFI
    /// reads a count of 0 as "not given".
    public func getEpochsInfo(startEpoch: UInt32?, count: UInt32?, ascending: Bool) async throws -> [[String: Any]] {
        let startEpochString = startEpoch.map { String($0) }
        let json = try await performBlockingQuery { handle in
            let result = dash_sdk_system_get_epochs_info(handle, startEpochString, count ?? 0, ascending)
            if result.error == nil && result.data == nil {
                return "[]"
            }
            return try Self.consumeStringResult(result)
        }
        guard let result = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [[String: Any]] else {
            throw SDKError.serializationError("Expected epochs array")
        }
        return result
    }

    /// Get the current (newest started) epoch — same keys as one
    /// `getEpochsInfo` entry (`index`, `first_block_time`, …).
    ///
    /// Goes through `dash_sdk_system_get_current_epoch`
    /// (`ExtendedEpochInfo::fetch_current`): the epochs-info query cannot
    /// express "the latest epoch" — `start = nil, ascending` is epoch 0, and an
    /// unbounded descending proved query is rejected by the proof verifier.
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func getCurrentEpoch() async throws -> sending [String: Any] {
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_system_get_current_epoch(handle))
        }
        return try Self.parseJSONObject(json)
    }

    /// The finalized epochs among `count` consecutive epochs, read with a
    /// proof through `dash_sdk_system_get_finalized_epoch_infos`.
    ///
    /// An epoch is finalized once it has ended and Platform has recorded what
    /// it paid out, so the running epoch is never listed. Each entry has the
    /// keys of a `getEpochsInfo` entry, and `total_blocks_in_epoch`,
    /// `next_epoch_start_core_block_height`, the fee and reward totals in
    /// credits (`total_processing_fees`, `total_distributed_storage_fees`,
    /// `total_created_storage_fees`, `core_block_rewards`,
    /// `total_distributed_archive_fees`, `total_created_archive_fees`) and
    /// `block_proposers` (`pro_tx_hash`, `count`).
    ///
    /// The range runs up from `startEpoch` when `ascending`, oldest first,
    /// else down from it, newest first. A nil `startEpoch` is epoch 0 when
    /// `ascending` and is refused otherwise; a nil `count` asks for the SDK's
    /// default of 100 epochs.
    public func getFinalizedEpochInfos(startEpoch: UInt32?, count: UInt32?, ascending: Bool) async throws -> [[String: Any]] {
        let startEpochString = startEpoch.map { String($0) }
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(
                dash_sdk_system_get_finalized_epoch_infos(handle, startEpochString, count ?? 0, ascending))
        }
        guard let result = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [[String: Any]] else {
            throw SDKError.serializationError("Expected finalized epochs array")
        }
        return result
    }

    /// Get evonodes proposed epoch blocks by IDs
    ///
    /// `epoch` 0 is the first epoch. For the running one, take `index` from
    /// ``getCurrentEpoch()``.
    public func getEvonodesProposedEpochBlocksByIds(epoch: UInt32, ids: [String]) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Convert IDs array to JSON
        let idsData = try JSONSerialization.data(withJSONObject: ids)
        let idsStr = String(data: idsData, encoding: .utf8) ?? "[]"

        let result = dash_sdk_evonode_get_proposed_epoch_blocks_by_ids(handle, epoch, idsStr)
        return try processJSONArrayResult(result)
    }

    /// Get evonodes proposed epoch blocks by range
    ///
    /// `epoch` 0 is the first epoch. For the running one, take `index` from
    /// ``getCurrentEpoch()``.
    public func getEvonodesProposedEpochBlocksByRange(
        epoch: UInt32,
        limit: UInt32?,
        startAfter: String?,
        orderAscending: Bool
    ) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_evonode_get_proposed_epoch_blocks_by_range(
            handle,
            epoch,
            UInt32(limit ?? 100),
            startAfter,
            nil  // start_at parameter - not used in this implementation
        )
        return try processJSONArrayResult(result)
    }

    /// Up to `count` consecutive blocks from `startHeight`, each with every state transition
    /// it holds and its result (`dash_sdk_system_get_blocks`, protocol version 15). The node
    /// accepts a count from 1 to 10 and refuses any other.
    public func getBlocks(startHeight: UInt64, count: UInt32) async throws -> PlatformBlocks {
        let json = try await performBlockingQuery { handle in
            try Self.consumeStringResult(dash_sdk_system_get_blocks(handle, startHeight, count))
        }
        return try JSONDecoder.platformBlocks.decode(PlatformBlocks.self, from: Data(json.utf8))
    }

    /// The state transitions the identity `ownerId` (base58) owns in the block at `height`
    /// (`dash_sdk_system_get_owner_transactions_in_block`, protocol version 15). Proved per
    /// transition, not proved complete. An `ownerId` holding a NUL is refused with
    /// ``SDKError/invalidParameter(_:)`` before the FFI call.
    public func getOwnerTransactionsInBlock(height: UInt64, ownerId: String) async throws -> OwnerTransactionsInBlock {
        let json = try await performBlockingQuery { handle in
            try withDecisionProposalCString(
                ownerId, field: "ownerId", invalid: SDKError.invalidParameter
            ) { ownerIdPtr in
                try Self.consumeStringResult(
                    dash_sdk_system_get_owner_transactions_in_block(handle, height, ownerIdPtr)
                )
            }
        }
        return try JSONDecoder.platformBlocks.decode(OwnerTransactionsInBlock.self, from: Data(json.utf8))
    }

    /// What one node says of the transition with this hash (64 hex characters), without
    /// waiting (`dash_sdk_system_get_recent_state_transition_status`, protocol version 15).
    /// Unproved.
    ///
    /// Privacy: the hash goes to this SDK's nodes, not to the node the transition was
    /// broadcast to, so asking links the caller to that transition in front of them. Use it
    /// for public transitions only, not for shielded or private document transitions. A
    /// `transitionHash` holding a NUL is refused with ``SDKError/invalidParameter(_:)`` before
    /// the FFI call.
    public func getRecentStateTransitionStatus(transitionHash: String) async throws -> NodeTransitionStatus {
        let json = try await performBlockingQuery { handle in
            try withDecisionProposalCString(
                transitionHash, field: "transitionHash", invalid: SDKError.invalidParameter
            ) { hashPtr in
                try Self.consumeStringResult(
                    dash_sdk_system_get_recent_state_transition_status(handle, hashPtr)
                )
            }
        }
        return try JSONDecoder.platformBlocks.decode(NodeTransitionStatus.self, from: Data(json.utf8))
    }

    /// The status of the transition with this hash (64 hex characters), proved by its block
    /// when the node says it is committed and that block holds it
    /// (`dash_sdk_system_get_state_transition_status_by_hash`, protocol version 15).
    ///
    /// Privacy: the hash goes to this SDK's nodes, not to the node the transition was
    /// broadcast to, so asking links the caller to that transition in front of them. Use it
    /// for public transitions only, not for shielded or private document transitions. A
    /// `transitionHash` holding a NUL is refused with ``SDKError/invalidParameter(_:)`` before
    /// the FFI call.
    public func getStateTransitionStatusByHash(transitionHash: String) async throws -> TransitionStatusByHash {
        let json = try await performBlockingQuery { handle in
            try withDecisionProposalCString(
                transitionHash, field: "transitionHash", invalid: SDKError.invalidParameter
            ) { hashPtr in
                try Self.consumeStringResult(
                    dash_sdk_system_get_state_transition_status_by_hash(handle, hashPtr)
                )
            }
        }
        return try JSONDecoder.platformBlocks.decode(TransitionStatusByHash.self, from: Data(json.utf8))
    }

    // MARK: - Token Queries

    /// Get identity token balances - get balances for multiple tokens for a single identity
    public func getIdentityTokenBalances(identityId: String, tokenIds: [String]) async throws -> [String: UInt64] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Join token IDs with commas
        let tokenIdsStr = tokenIds.joined(separator: ",")

        let result = dash_sdk_token_get_identity_balances(handle, identityId, tokenIdsStr)
        let json = try processJSONResult(result)

        // Convert JSON object to [String: UInt64]
        var balances: [String: UInt64] = [:]
        for (tokenId, balance) in json {
            if let balanceNum = balance as? NSNumber {
                balances[tokenId] = balanceNum.uint64Value
            }
        }

        return balances
    }

    /// Get identities token balances
    public func getIdentitiesTokenBalances(identityIds: [String], tokenId: String) async throws -> [String: UInt64] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Join identity IDs with commas
        let identityIdsStr = identityIds.joined(separator: ",")

        let result = dash_sdk_identities_fetch_token_balances(handle, identityIdsStr, tokenId)
        let json = try processJSONResult(result)

        // Convert the result to [String: UInt64].
        // JSONSerialization decodes numbers as NSNumber, so read .uint64Value
        // (matching getIdentityTokenBalances above). The Rust FFI emits `null`
        // for identities that have never held the token; those decode to NSNull
        // and are skipped, mirroring how the single-identity query omits
        // never-held tokens.
        var balances: [String: UInt64] = [:]
        for (key, value) in json {
            if let balance = value as? NSNumber {
                balances[key] = balance.uint64Value
            }
        }

        return balances
    }

    /// Get identity token infos
    ///
    /// Platform's identity token infos query takes no page, so `limit` and
    /// `offset` must be `nil`: either one given throws
    /// `SDKError.invalidParameter` before any request is sent.
    public func getIdentityTokenInfos(
        identityId: String,
        tokenIds: [String]?,
        limit: UInt32?,
        offset: UInt32?
    ) async throws -> [[String: Any]] {
        if limit != nil || offset != nil {
            throw SDKError.invalidParameter(
                "getIdentityTokenInfos takes no limit or offset: Platform's identity token infos query has no page")
        }
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Convert token IDs to comma-separated string or nil
        let tokenIdsStr = tokenIds?.joined(separator: ",")

        let result = dash_sdk_identity_fetch_token_infos(handle, identityId, tokenIdsStr)
        return try processJSONArrayResult(result)
    }

    /// Get identities token infos
    public func getIdentitiesTokenInfos(identityIds: [String], tokenId: String) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Join identity IDs with commas
        let identityIdsStr = identityIds.joined(separator: ",")

        let result = dash_sdk_identities_fetch_token_infos(handle, identityIdsStr, tokenId)
        return try processJSONArrayResult(result)
    }

    /// Get token statuses
    public func getTokenStatuses(tokenIds: [String]) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Join token IDs with commas
        let tokenIdsStr = tokenIds.joined(separator: ",")

        let result = dash_sdk_token_get_statuses(handle, tokenIdsStr)
        return try processJSONResult(result)
    }

    /// Get token direct purchase prices
    public func getTokenDirectPurchasePrices(tokenIds: [String]) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Join token IDs with commas
        let tokenIdsStr = tokenIds.joined(separator: ",")

        let result = dash_sdk_token_get_direct_purchase_prices(handle, tokenIdsStr)
        return try processJSONResult(result)
    }

    /// Get token contract info
    public func getTokenContractInfo(tokenId: String) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_token_get_contract_info(handle, tokenId)
        return try processJSONResult(result)
    }

    /// Derive the canonical platform token id for `(contractId, position)`.
    ///
    /// This bridges `dash_dpp::tokens::calculate_token_id` over FFI — the
    /// formula is a protocol constant (`double_sha256("dash_token" ||
    /// contract_id || u16_be(position))`), not something Swift should
    /// mirror. Returns base58.
    ///
    /// Pure CPU work (a hash) — `nonisolated` and `throws` only, no
    /// `async` and no SDK handle. Safe to call from any actor.
    public nonisolated func calculateTokenId(
        contractId: String,
        position: UInt16
    ) throws -> String {
        try Self.canonicalTokenId(contractId: contractId, position: position)
    }

    /// `calculateTokenId(contractId:position:)` for code that has no `SDK`.
    nonisolated static func canonicalTokenId(
        contractId: String,
        position: UInt16
    ) throws -> String {
        let result = contractId.withCString { cId in
            dash_sdk_calculate_token_id(cId, position)
        }

        if let error = result.error {
            let errorMessage = error.pointee.message != nil
                ? String(cString: error.pointee.message!)
                : "Unknown error"
            dash_sdk_error_free(error)
            throw SDKError.internalError(errorMessage)
        }

        guard let dataPtr = result.data else {
            throw SDKError.notFound("No data returned")
        }

        let string: String = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
        dash_sdk_string_free(dataPtr)
        return string
    }

    /// Get token perpetual distribution last claim
    public func getTokenPerpetualDistributionLastClaim(identityId: String, tokenId: String) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_token_get_perpetual_distribution_last_claim(handle, tokenId, identityId)

        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }

        guard let dataPtr = result.data else {
            // Null data and no error means no claim found: Platform proved
            // the identity has made no claim, returned as an empty dictionary.
            return [:]
        }

        let jsonString: String = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
        dash_sdk_string_free(dataPtr)

        guard let data = jsonString.data(using: String.Encoding.utf8),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw SDKError.serializationError("Failed to parse JSON data")
        }

        return json
    }

    /// Get token total supply
    public func getTokenTotalSupply(tokenId: String) async throws -> UInt64 {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_token_get_total_supply(handle, tokenId)
        return try processUInt64Result(result)
    }

    /// Get a token's pre-programmed distributions: the schedule in the
    /// token's configuration that says which identity receives how many
    /// tokens at which time.
    ///
    /// - Parameters:
    ///   - tokenId: base58 token id.
    ///   - startTimeMs: the time, in Unix milliseconds, the page starts at.
    ///     `0` means no start point.
    ///   - startRecipient: base58 identity id the page starts at within
    ///     `startTimeMs`, or `nil`. The FFI refuses one given with a
    ///     `startTimeMs` of `0`.
    ///   - startRecipientIncluded: whether `startRecipient` itself belongs to
    ///     the page. Read only together with `startRecipient`.
    ///   - limit: the most recipient entries to return, counted across all
    ///     times, not the number of times. `0` means the default.
    /// - Returns: one entry per time, in the FFI's JSON shape:
    ///   `["timestamp": <ms>, "distributions": [["recipient_id": <base58>, "amount": <token base units>]]]`,
    ///   where both numbers are `u64` (read them with `UInt64(jsonValue:)`).
    ///   Empty when the page holds no distribution, which is also the answer
    ///   for a token that has none.
    ///
    /// To read the next page, pass the last entry's `timestamp` as
    /// `startTimeMs` and its last `recipient_id` as `startRecipient`, with
    /// `startRecipientIncluded: false`. Because `limit` counts recipients, a
    /// page with fewer entries than `limit` is not necessarily the last one.
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func getTokenPreProgrammedDistributions(
        tokenId: String,
        startTimeMs: UInt64 = 0,
        startRecipient: String? = nil,
        startRecipientIncluded: Bool = true,
        limit: UInt32 = 0
    ) async throws -> sending [[String: Any]] {
        let json = try await performBlockingQuery { handle in
            // A Swift string with an embedded NUL would reach Rust cut short
            // and name a different id, so it is refused here; what the ids
            // must be is still Rust's check.
            try withDecisionProposalCString(
                tokenId, field: "tokenId", invalid: SDKError.invalidParameter
            ) { tokenId in
                try withDecisionProposalCString(
                    startRecipient, field: "startRecipient", invalid: SDKError.invalidParameter
                ) { startRecipient in
                    // No data and no error is the FFI's "nothing found".
                    try Self.consumeOptionalStringResult(
                        dash_sdk_token_get_pre_programmed_distributions(
                            handle,
                            tokenId,
                            startTimeMs,
                            startRecipient,
                            startRecipientIncluded,
                            limit
                        )
                    )
                }
            }
        }
        guard let json else {
            return []
        }
        return try Self.parseJSONArray(json)
    }

    // MARK: - Group Queries

    /// Get group info
    ///
    /// Throws `SDKError.invalidParameter` when `groupContractPosition` is
    /// above 65535, the largest position a contract can have.
    public func getGroupInfo(contractId: String, groupContractPosition: UInt32) async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        let position: UInt16 = try Self.narrowedFFIArgument(groupContractPosition, "groupContractPosition")

        let result = dash_sdk_group_get_info(handle, contractId, position)
        return try processJSONResult(result)
    }

    /// The stored information of a contract group, read with a proof.
    ///
    /// The result holds `ownerId` (base58), `adminIds` (base58, empty for a
    /// single owner) and, when the group has them, `name` and `description`.
    /// Throws `SDKError.notFound("Contract group not found")` when the proof
    /// shows no such group; a failed fetch throws the FFI's error instead.
    ///
    /// `nonisolated`: the fetch blocks on the network inside Rust, so it runs
    /// on the shared Platform query queue (see ``performBlockingQuery(_:)``)
    /// instead of on the caller's actor.
    public nonisolated func getContractGroupInfo(
        contractGroupId: String
    ) async throws -> sending [String: Any] {
        let json = try await performBlockingQuery { handle in
            let result = dash_sdk_contract_group_get_info(handle, contractGroupId)
            // No data and no error is the FFI's proved absence.
            if result.error == nil && result.data == nil {
                throw SDKError.notFound("Contract group not found")
            }
            return try Self.consumeStringResult(result)
        }
        return try Self.parseJSONObject(json)
    }

    /// The groups of a data contract, read with a proof, one page at a time.
    ///
    /// - Parameters:
    ///   - contractId: base58 data contract id.
    ///   - startAtGroupContractPosition: the group position the page starts
    ///     at, or `nil` to start at the contract's first group.
    ///   - startGroupContractPositionIncluded: whether the group at
    ///     `startAtGroupContractPosition` belongs to the page; pass `false` to
    ///     read the page after it. Read only with a start position.
    ///   - count: the most groups to return; `nil` asks for 100, `0` lets
    ///     Platform use its default.
    /// - Returns: one entry per group in ascending position, in the FFI's
    ///   JSON shape: `["group_contract_position": <UInt16>, "required_power":
    ///   <UInt32>, "members": [["id": <base58>, "power": <UInt32>]]]`. Empty
    ///   when the page holds no group.
    /// - Throws: `SDKError.invalidParameter` when
    ///   `startAtGroupContractPosition` or `count` is above 65535 (the FFI
    ///   takes both as `UInt16`); the FFI's error when the fetch fails.
    ///
    /// The fetch blocks on the network inside Rust, so it runs on the shared
    /// Platform query queue (see ``performBlockingQuery(_:)``) instead of on
    /// the caller's actor.
    public func getGroupInfos(
        contractId: String,
        startAtGroupContractPosition: UInt32?,
        startGroupContractPositionIncluded: Bool,
        count: UInt32?
    ) async throws -> [[String: Any]] {
        let startPosition: UInt16? = try startAtGroupContractPosition.map {
            try Self.narrowedFFIArgument($0, "startAtGroupContractPosition")
        }
        let limit: UInt16 = try Self.narrowedFFIArgument(count ?? 100, "count")

        let json = try await performBlockingQuery { handle in
            // No data and no error is the FFI's empty page.
            try Self.consumeOptionalStringResult(
                dash_sdk_group_get_infos(
                    handle,
                    contractId,
                    startPosition != nil,
                    startPosition ?? 0,
                    startGroupContractPositionIncluded,
                    limit
                ))
        }
        guard let json else {
            return []
        }
        return try Self.parseJSONArray(json)
    }

    /// Get group actions
    ///
    /// `startActionIdIncluded` says whether the action `startActionId` belongs
    /// to the page (`false` reads the page after it); it is read only with a
    /// `startActionId`. `count` `nil` asks for 100, `0` lets Platform use its
    /// default.
    ///
    /// Throws `SDKError.invalidParameter` when `groupContractPosition` or
    /// `count` is above 65535 (the FFI takes both as `UInt16`).
    public func getGroupActions(
        contractId: String,
        groupContractPosition: UInt32,
        status: String,
        startActionId: String?,
        startActionIdIncluded: Bool,
        count: UInt32?
    ) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        let position: UInt16 = try Self.narrowedFFIArgument(groupContractPosition, "groupContractPosition")
        let limit: UInt16 = try Self.narrowedFFIArgument(count ?? 100, "count")

        // Convert status string to enum value
        let statusValue: UInt8 = status == "ACTIVE" ? 0 : 1

        let result = dash_sdk_group_get_actions(
            handle,
            contractId,
            position,
            statusValue,
            startActionId,  // Pass the string directly
            startActionIdIncluded,
            limit
        )
        return try processJSONArrayResult(result)
    }

    /// Get group action signers
    ///
    /// Throws `SDKError.invalidParameter` when `groupContractPosition` is
    /// above 65535, the largest position a contract can have.
    public func getGroupActionSigners(
        contractId: String,
        groupContractPosition: UInt32,
        status: String,
        actionId: String
    ) async throws -> [[String: Any]] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        let position: UInt16 = try Self.narrowedFFIArgument(groupContractPosition, "groupContractPosition")

        // Convert status string to enum value
        let statusValue: UInt8 = status == "ACTIVE" ? 0 : 1

        let result = dash_sdk_group_get_action_signers(
            handle,
            contractId,
            position,
            statusValue,
            actionId
        )
        return try processJSONArrayResult(result)
    }

    // MARK: - System Queries

    /// Get the Platform status: `version` (the current epoch's protocol
    /// version), `network`, and `blockHeight` and `coreHeight`, the heights of
    /// the latest Platform block of the node that answered, read with a proof.
    public func getStatus() async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_get_platform_status(handle)
        return try processJSONResult(result)
    }

    /// Get total credits in platform
    public func getTotalCreditsInPlatform() async throws -> UInt64 {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_system_get_total_credits_in_platform(handle)
        return try processUInt64Result(result)
    }

    /// Get current quorums info
    public func getCurrentQuorumsInfo() async throws -> [String: Any] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_system_get_current_quorums_info(handle)
        return try processJSONResult(result)
    }

    /// Get prefunded specialized balance
    ///
    /// The credits of the prefunded specialized balance `id` (base58), or
    /// `nil` when Platform holds no balance at that id. Throws
    /// `SDKError.serializationError` when the FFI's `{"balance": N}` answer
    /// does not carry `balance` as an unsigned 64-bit integer.
    public func getPrefundedSpecializedBalance(id: String) async throws -> UInt64? {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let result = dash_sdk_system_get_prefunded_specialized_balance(handle, id)
        // No data and no error is the FFI's "no such balance".
        guard let json = try Self.consumeOptionalStringResult(result) else {
            return nil
        }
        return try Self.parsePrefundedSpecializedBalance(json)
    }

    /// The `balance` of the FFI's `{"balance": N}` answer. A missing,
    /// negative, fractional or too-large value, or JSON that is not that
    /// object, is a `SDKError.serializationError`; nothing is rounded or
    /// wrapped.
    nonisolated static func parsePrefundedSpecializedBalance(_ json: String) throws -> UInt64 {
        struct Answer: Decodable {
            let balance: UInt64
        }
        do {
            return try JSONDecoder().decode(Answer.self, from: Data(json.utf8)).balance
        } catch {
            throw SDKError.serializationError(
                "Failed to read the prefunded specialized balance from \(json): \(error)")
        }
    }

    /// Fetch the raw GroveDB elements stored under `keys` within `path`.
    ///
    /// Thin bridge over `dash_sdk_system_get_path_elements`: it serializes
    /// the `path` / `keys` string arrays to JSON, passes them to the FFI,
    /// and marshals the
    /// `[{"key":"<hex>","element":"<formatted>","type":"<variant>"}]`
    /// payload out into ``PathElement`` rows. The FFI accepts each string as
    /// either hex-encoded bytes (preferred) or plain UTF-8 (hex-decode is
    /// tried first, with a raw-bytes fallback). All of the GroveDB traversal
    /// + formatting happens on the Rust side; nothing is decided here.
    ///
    /// - Parameters:
    ///   - path: GroveDB path segments. `[]` is the root. Each segment is
    ///     hex bytes or a plain string (e.g. `["60"]` for the Balances
    ///     subtree).
    ///   - keys: Keys to fetch within `path`, same hex-or-plain rule
    ///     (e.g. `["20","40","10","60"]` for the top-level RootTree subtrees).
    /// - Returns: The matching ``PathElement`` rows. Empty when the FFI
    ///   returns no elements (`NoData`).
    @MainActor
    public func systemPathElements(path: [String], keys: [String]) async throws -> [PathElement] {
        guard let handle = handle else {
            throw SDKError.invalidState("SDK not initialized")
        }

        // Serialize the path/keys string arrays to JSON for the FFI.
        let pathData = try JSONSerialization.data(withJSONObject: path)
        let keysData = try JSONSerialization.data(withJSONObject: keys)
        guard let pathJSON = String(data: pathData, encoding: .utf8),
              let keysJSON = String(data: keysData, encoding: .utf8) else {
            throw SDKError.serializationError("Failed to encode path/keys JSON")
        }

        let result = pathJSON.withCString { pathPtr in
            keysJSON.withCString { keysPtr in
                dash_sdk_system_get_path_elements(handle, pathPtr, keysPtr)
            }
        }

        // Surface FFI errors with their original code (network/timeout/etc.).
        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }

        // NoData (null payload, no error) means no elements were found —
        // treat it as an empty array rather than an error.
        guard let dataPtr = result.data else {
            return []
        }

        let jsonString = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
        dash_sdk_string_free(dataPtr)

        guard let data = jsonString.data(using: .utf8),
              let array = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            throw SDKError.serializationError("Failed to parse path elements JSON array")
        }

        return array.map { entry in
            PathElement(
                key: entry["key"] as? String ?? "",
                element: entry["element"] as? String ?? "",
                type: entry["type"] as? String ?? ""
            )
        }
    }
}

// MARK: - Off-main data contract queries

/// Contract reads that must not run on the caller's actor.
///
/// Deliberately outside the `@MainActor` extension above. Every query there
/// is `async` but none of them suspends: the body calls its FFI entry point
/// straight through, and that entry point parks the calling thread inside
/// `runtime.block_on` until DAPI answers. Awaiting one from the main actor
/// therefore holds the main actor for the whole round trip — and wrapping it
/// in `Task.detached` does not help, because calling a `@MainActor` method
/// hops back onto the main actor for the duration of the call. Isolation
/// follows the declaration, not the thread the caller started on.
extension SDK {
    /// Serializes off-main contract reads.
    ///
    /// One serial queue rather than a concurrent pool: each read parks its
    /// thread in `block_on`, so unbounded fan-out would cost one blocked
    /// thread per caller.
    private static let dataContractQueue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.data-contract-query")

    /// `dataContractGet(id:)` without the main-actor hop.
    ///
    /// Returns parsed, copied values: the native result is released before
    /// this returns, on every path, so nothing handed back points into
    /// memory the FFI owns.
    public nonisolated func dataContractGetOffMain(id: String) async throws -> [String: Any] {
        guard handle != nil else {
            throw SDKError.invalidState("SDK not initialized")
        }

        let jsonString: String = try await withCheckedThrowingContinuation { continuation in
            // `self` crosses into the queue, not the raw handle: `OpaquePointer`
            // is not `Sendable`, while `SDK` is declared `@unchecked Sendable`.
            // Reading `handle` here also re-checks it at execution time rather
            // than trusting the check made before the hop.
            Self.dataContractQueue.async { [self] in
                do {
                    guard let handle = handle else {
                        throw SDKError.invalidState("SDK not initialized")
                    }
                    continuation.resume(
                        returning: try Self.fetchDataContractJSON(handle: handle, id: id))
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }

        guard let jsonData = jsonString.data(using: .utf8),
              let jsonObject = try? JSONSerialization.jsonObject(
                  with: jsonData, options: []) as? [String: Any]
        else {
            throw SDKError.serializationError("Failed to parse contract JSON")
        }

        return jsonObject
    }

    /// The blocking half, run on `dataContractQueue`.
    ///
    /// `dash_sdk_data_contract_fetch_result_free` releases every field the
    /// result owns — contract handle, JSON string, serialized bytes AND the
    /// error — so one `defer` covers all exits and nothing else may free the
    /// error separately. Returning a Swift `String` (a copy) keeps the
    /// release inside this function.
    private nonisolated static func fetchDataContractJSON(
        handle: OpaquePointer,
        id: String
    ) throws -> String {
        var result = id.withCString { idCStr in
            dash_sdk_data_contract_fetch_with_serialization(handle, idCStr, true, false)
        }
        defer { dash_sdk_data_contract_fetch_result_free(&result) }

        if let error = result.error {
            // Typed, like the other query paths in this file, so a transport
            // failure surfaces as `.networkError` / `.timeout` and callers keep
            // their retry classification instead of seeing `.internalError`.
            // Built here, while the result is still alive; the `defer` above
            // releases it — and the error with it, so unlike the call sites
            // that own a bare `DashSDKResult`, this one must NOT also call
            // `dash_sdk_error_free`.
            throw SDKError.fromDashSDKError(error.pointee)
        }

        guard let json = result.json_string else {
            throw SDKError.internalError("No JSON data returned from contract fetch")
        }

        return String(cString: json)
    }
}

// MARK: - Off-main Platform queries

/// The executor for Platform reads that block inside Rust.
///
/// The same reasoning as for `dataContractGetOffMain(id:)` above applies to
/// every query that is `nonisolated` and routed through
/// ``SDK/performBlockingQuery(_:)``: the FFI entry point parks the calling
/// thread in `block_on` until DAPI answers, so the call is made from a GCD
/// thread and the caller's actor only awaits a continuation.
extension SDK {
    /// Concurrent, not serial. The FFI handle is safe to use from several
    /// threads at once because every `rs-sdk-ffi` entry point that takes a
    /// live handle — queries, state transitions and helpers such as
    /// `dash_sdk_document_destroy` that other callers run on the main actor
    /// while a query here is still pending — borrows the wrapper shared
    /// (`&SDKWrapper`), never `&mut`. `dash_sdk::Sdk` is `Send + Sync` and
    /// `BigStackRuntime::block_on` drives each call on its own scoped thread
    /// over a multi-threaded Tokio runtime, so shared borrows may overlap.
    /// The only exclusive access is `dash_sdk_destroy`, called solely from
    /// `SDK.deinit`, which cannot run while a query below retains `self`.
    /// Serializing this queue would not add safety (it would not coordinate
    /// with calls made elsewhere) and would make the newest availability
    /// check (one per keystroke) wait behind every stale one; GCD's worker
    /// limit still bounds how many callers can be parked at once.
    private static let platformQueryQueue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.platform-query",
        qos: .userInitiated,
        attributes: .concurrent)

    /// Run `body` with the live SDK handle on ``platformQueryQueue`` and
    /// resume the caller with its result.
    ///
    /// `self` (not the raw handle) crosses into the queue: `SDK` owns the
    /// handle and frees it in `deinit`, so the strong capture keeps it valid
    /// until `body` returns. `body` must keep its own C-string and pointer
    /// arguments alive for the whole FFI call and copy and free every
    /// FFI-owned result before returning — only the `Sendable` Swift value it
    /// returns leaves the queue thread.
    ///
    /// The FFI call itself cannot be interrupted, so task cancellation does
    /// not cut it short; the caller resumes when it returns.
    nonisolated func performBlockingQuery<T: Sendable>(
        _ body: @escaping @Sendable (OpaquePointer) throws -> T
    ) async throws -> T {
        guard handle != nil else {
            throw SDKError.invalidState("SDK not initialized")
        }

        return try await withCheckedThrowingContinuation { continuation in
            Self.platformQueryQueue.async { [self] in
                do {
                    // Re-read at execution time rather than trusting the
                    // check made before the hop.
                    guard let handle = handle else {
                        throw SDKError.invalidState("SDK not initialized")
                    }
                    let value = try withExtendedLifetime(self) { try body(handle) }
                    continuation.resume(returning: value)
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    /// Copy the C string a `DashSDKResult` carries into a Swift `String` and
    /// free it; throw the typed FFI error (freeing it) when the call failed.
    /// Takes ownership of `result` on every path.
    fileprivate nonisolated static func consumeStringResult(_ result: DashSDKResult) throws -> String {
        if let error = result.error {
            // Preserve the FFI error code so transport failures surface as
            // .networkError / .timeout rather than a misleading .internalError.
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            dash_sdk_error_free(error)
            throw sdkError
        }

        guard let dataPtr = result.data else {
            throw SDKError.notFound("No data returned")
        }

        let string: String = String(cString: dataPtr.assumingMemoryBound(to: CChar.self))
        dash_sdk_string_free(dataPtr)

        return string
    }

    /// ``consumeStringResult(_:)`` for a query that answers "nothing" with no
    /// data and no error: that case is `nil`. Takes ownership of `result` on
    /// every path.
    fileprivate nonisolated static func consumeOptionalStringResult(_ result: DashSDKResult) throws -> String? {
        if result.error == nil && result.data == nil {
            return nil
        }
        return try consumeStringResult(result)
    }

    /// Parse a JSON object payload returned by a query.
    fileprivate nonisolated static func parseJSONObject(_ json: String) throws -> sending [String: Any] {
        guard let data = json.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw SDKError.serializationError("Failed to parse JSON data")
        }
        return object
    }

    /// Parse a JSON array payload returned by a query.
    fileprivate nonisolated static func parseJSONArray(_ json: String) throws -> sending [[String: Any]] {
        guard let data = json.data(using: .utf8),
              let array = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            throw SDKError.serializationError("Failed to parse JSON array")
        }
        return array
    }
}
