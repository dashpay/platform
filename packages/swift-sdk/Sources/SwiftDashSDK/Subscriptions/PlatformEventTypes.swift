import Foundation
import DashSDKFFI

// The values of an event subscription (`dash_sdk_subscription_open`, protocol version 16):
// the filters and settings it opens with, and the events it delivers. Marshalling only. How
// many filters, addresses, actions, clauses or owner ids a subscription may carry, which
// combinations are allowed, the settings' defaults and every other rule are the Rust SDK's
// (`dash_sdk::platform::subscriptions`), which refuses a request it does not take with its own
// error.

// MARK: - Filters

/// One filter of an event subscription: a state transition matching any filter of a
/// subscription is delivered. Encodes to one object of the `filters_json` array
/// `dash_sdk_subscription_open` reads.
public enum PlatformEventFilter: Sendable, Equatable {
    /// Document transitions on one data contract.
    case documents(DocumentEventFilter)
    /// Transitions that move credits from or to Platform addresses.
    case addresses(AddressEventFilter)
}

/// Document transitions on one data contract. Only `dataContractId` is required; a field left
/// `nil` is left out of the JSON and keeps the Rust SDK's meaning for its absence.
public struct DocumentEventFilter: Sendable, Equatable {
    /// The data contract, base58.
    public var dataContractId: String
    /// One document type of the contract; `nil` for every type.
    public var documentTypeName: String?
    /// The identity that owns the batch, base58; `nil` for any owner.
    public var batchOwnerId: String?
    /// The actions to match; `nil` for every document transition on the contract, erases
    /// included.
    public var actions: [DocumentEventActionMatch]?

    public init(
        dataContractId: String,
        documentTypeName: String? = nil,
        batchOwnerId: String? = nil,
        actions: [DocumentEventActionMatch]? = nil
    ) {
        self.dataContractId = dataContractId
        self.documentTypeName = documentTypeName
        self.batchOwnerId = batchOwnerId
        self.actions = actions
    }
}

/// The document actions a ``DocumentEventFilter`` matches, as the JSON names them.
public enum DocumentEventAction: String, Sendable, Equatable, CaseIterable {
    case create
    case replace
    case delete
    case transfer
    case updatePrice
    case purchase
}

/// One action a ``DocumentEventFilter`` matches, with optional clauses on it.
///
/// Clauses are JSON text, the form the document queries take them in
/// (``SDK/documentCount(dataContractId:documentType:whereJSON:orderByJSON:groupByJSON:limit:)``'s
/// `whereJSON`): a where clause list is `[{"field": "label", "operator": "==", "value": "a"}]`
/// and a price clause is one clause without its field, `{"operator": "<=", "value": 100000}`.
/// The text goes into the filter JSON as it is, so its numbers keep their exact value, and Rust
/// reads it with the document queries' where clause reader.
public struct DocumentEventActionMatch: Sendable, Equatable {
    public var action: DocumentEventAction
    /// Clauses on the document as the transition writes it, JSON text.
    public var newDocumentWhereJSON: String?
    /// Clauses on the document before the transition, JSON text.
    public var originalDocumentWhereJSON: String?
    /// Owners to match, base58 (the new owner of a transfer, for example).
    public var ownerIds: [String]?
    /// A clause on the new price of an update-price, JSON text.
    public var priceJSON: String?

    public init(
        action: DocumentEventAction,
        newDocumentWhereJSON: String? = nil,
        originalDocumentWhereJSON: String? = nil,
        ownerIds: [String]? = nil,
        priceJSON: String? = nil
    ) {
        self.action = action
        self.newDocumentWhereJSON = newDocumentWhereJSON
        self.originalDocumentWhereJSON = originalDocumentWhereJSON
        self.ownerIds = ownerIds
        self.priceJSON = priceJSON
    }
}

/// Which side of a credit movement an ``AddressEventFilter`` matches, as the JSON names it.
public enum AddressEventRole: String, Sendable, Equatable, CaseIterable {
    case any
    case sender
    case recipient
}

/// Transitions that move credits from or to any of these Platform addresses.
public struct AddressEventFilter: Sendable, Equatable {
    /// Bech32m Platform addresses (DIP-18), `dash1...` or `tdash1...`.
    public var addresses: [String]
    /// The side to match; `nil` leaves it out, which Rust reads as `.any`.
    public var role: AddressEventRole?

    public init(addresses: [String], role: AddressEventRole? = nil) {
        self.addresses = addresses
        self.role = role
    }
}

extension PlatformEventFilter {
    /// The `filters_json` array `dash_sdk_subscription_open` reads: compact JSON, keys in a
    /// fixed order, fields left `nil` left out, clause JSON text written as it is.
    static func json(_ filters: [PlatformEventFilter]) -> String {
        FilterJSON.array(filters.map(\.json))
    }

    var json: String {
        switch self {
        case .documents(let filter):
            return FilterJSON.object([("documents", filter.json)])
        case .addresses(let filter):
            return FilterJSON.object([("addresses", filter.json)])
        }
    }
}

extension DocumentEventFilter {
    var json: String {
        FilterJSON.object([
            ("dataContractId", FilterJSON.string(dataContractId)),
            ("documentTypeName", documentTypeName.map(FilterJSON.string)),
            ("batchOwnerId", batchOwnerId.map(FilterJSON.string)),
            ("actions", actions.map { FilterJSON.array($0.map(\.json)) }),
        ])
    }
}

extension DocumentEventActionMatch {
    var json: String {
        FilterJSON.object([
            ("action", FilterJSON.string(action.rawValue)),
            ("newDocumentWhere", newDocumentWhereJSON),
            ("originalDocumentWhere", originalDocumentWhereJSON),
            ("ownerIds", ownerIds.map { FilterJSON.array($0.map(FilterJSON.string)) }),
            ("price", priceJSON),
        ])
    }
}

extension AddressEventFilter {
    var json: String {
        FilterJSON.object([
            ("addresses", FilterJSON.array(addresses.map(FilterJSON.string))),
            ("role", role.map { FilterJSON.string($0.rawValue) }),
        ])
    }
}

/// The few JSON forms the filters are written in. Hand-written rather than `JSONEncoder` so
/// clause JSON text goes in as the caller wrote it and the key order is fixed.
private enum FilterJSON {
    /// `members` as an object, in order, leaving out a member whose value is `nil`.
    static func object(_ members: [(String, String?)]) -> String {
        let written = members.compactMap { key, value in
            value.map { "\(string(key)):\($0)" }
        }
        return "{" + written.joined(separator: ",") + "}"
    }

    static func array(_ items: [String]) -> String {
        "[" + items.joined(separator: ",") + "]"
    }

    /// `text` as a JSON string (RFC 8259): quote, backslash and control characters escaped,
    /// everything else as it is.
    static func string(_ text: String) -> String {
        var out = "\""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\n": out += "\\n"
            case "\r": out += "\\r"
            case "\t": out += "\\t"
            case "\u{08}": out += "\\b"
            case "\u{0C}": out += "\\f"
            case _ where scalar.value < 0x20:
                out += String(format: "\\u%04x", scalar.value)
            default:
                out.unicodeScalars.append(scalar)
            }
        }
        return out + "\""
    }
}

// MARK: - Settings

/// The settings of a subscription an app may change. A field left `nil` keeps the Rust SDK's
/// default for that setting (`SubscriptionConfig::default()`); this type holds no default of
/// its own. The Rust SDK checks the values given and refuses one it does not take (a number
/// of sources outside what it allows, for example) with its configuration error.
public struct PlatformEventSubscriptionConfig: Sendable, Equatable {
    /// Streams read at once, each from its own node as far as the nodes allow.
    public var sources: UInt32?
    /// A stream that sends nothing for this many milliseconds is resumed.
    public var idleTimeoutMilliseconds: UInt64?
    /// The longest wait between reconnects, in milliseconds.
    public var maxBackoffMilliseconds: UInt64?
    /// Failed attempts in a row, on every source, before the subscription delivers
    /// ``PlatformEvent/interrupted``.
    public var interruptedAfterFailures: UInt32?

    public init(
        sources: UInt32? = nil,
        idleTimeoutMilliseconds: UInt64? = nil,
        maxBackoffMilliseconds: UInt64? = nil,
        interruptedAfterFailures: UInt32? = nil
    ) {
        self.sources = sources
        self.idleTimeoutMilliseconds = idleTimeoutMilliseconds
        self.maxBackoffMilliseconds = maxBackoffMilliseconds
        self.interruptedAfterFailures = interruptedAfterFailures
    }

    /// The C settings: each field given sets its value and its `has_*` flag; a field left
    /// `nil` leaves its flag false, so Rust keeps its default.
    var ffi: DashSDKSubscriptionConfig {
        var config = DashSDKSubscriptionConfig()
        if let sources {
            config.has_sources = true
            config.sources = sources
        }
        if let idleTimeoutMilliseconds {
            config.has_idle_timeout_ms = true
            config.idle_timeout_ms = idleTimeoutMilliseconds
        }
        if let maxBackoffMilliseconds {
            config.has_max_backoff_ms = true
            config.max_backoff_ms = maxBackoffMilliseconds
        }
        if let interruptedAfterFailures {
            config.has_interrupted_after_failures = true
            config.interrupted_after_failures = interruptedAfterFailures
        }
        return config
    }
}

// MARK: - Events

/// One event of a ``PlatformEventSubscription``.
public enum PlatformEvent: Sendable, Equatable {
    /// A committed state transition matched the filters. Delivery is at least once, so the
    /// same transition can arrive again (after a reconnect, for example); a transition that
    /// failed is never delivered.
    case stateTransition(StateTransitionEvent)
    /// Every match through `blockHeight` was delivered. Save the subscription's
    /// ``PlatformEventSubscription/resumeHeight`` (`blockHeight + 1`) to continue from after
    /// a restart.
    case checkpoint(blockHeight: UInt64)
    /// No source can stream: read what the subscription watches another way until
    /// ``resumed``.
    case interrupted
    /// A source streams again after ``interrupted``.
    case resumed
}

/// A committed state transition that matched a subscription's filters.
public struct StateTransitionEvent: Sendable, Equatable {
    /// Height of the block the transition executed in.
    public let blockHeight: UInt64
    /// The block's time, in milliseconds since the Unix epoch.
    public let blockTimeMs: UInt64
    /// The protocol version the block executed under.
    public let protocolVersion: UInt32
    /// SHA-256 of the transition as the block holds it (its Tenderdash hash), 32 bytes,
    /// computed by the Rust SDK. Not always the hash of ``stateTransition``.
    public let stateTransitionHash: Data
    /// The transition, serialized as `StateTransition::serialize_to_bytes` writes it (the
    /// tagged form ``ManagedPlatformWallet/parseStateTransition(_:)`` reads). The Rust SDK
    /// writes it from the decoded transition, so these are not always the block's bytes (a
    /// block can hold a transition apart from its signatures): do not expect their SHA-256
    /// to equal ``stateTransitionHash``.
    public let stateTransition: Data
    /// Indexes, in the filters the subscription was opened with, of the filters the node
    /// matched. The node's word, which no proof covers.
    public let matchedFilters: [UInt32]
    /// For a batch: positions of the document transitions the node matched, its word too.
    public let matchedBatchPositions: [UInt32]

    public init(
        blockHeight: UInt64,
        blockTimeMs: UInt64,
        protocolVersion: UInt32,
        stateTransitionHash: Data,
        stateTransition: Data,
        matchedFilters: [UInt32],
        matchedBatchPositions: [UInt32]
    ) {
        self.blockHeight = blockHeight
        self.blockTimeMs = blockTimeMs
        self.protocolVersion = protocolVersion
        self.stateTransitionHash = stateTransitionHash
        self.stateTransition = stateTransition
        self.matchedFilters = matchedFilters
        self.matchedBatchPositions = matchedBatchPositions
    }

    /// The transition decoded by `platform_wallet_parse_state_transition`, the decoder the
    /// wallet's approval sheet uses (``ManagedPlatformWallet/parseStateTransition(_:)``).
    public func parsedStateTransition() throws -> ManagedPlatformWallet.ParsedStateTransition {
        try ManagedPlatformWallet.parseStateTransition(stateTransition)
    }
}

/// What one `dash_sdk_subscription_next` returned: an event, or the news that the
/// subscription was cancelled, which ends the sequence without an error.
enum PlatformEventOutcome: Sendable, Equatable {
    case event(PlatformEvent)
    case cancelled

    /// Copy `ffi` out, every field its kind sets. Reads the C buffers and does not free them.
    init(ffi: DashSDKSubscriptionEvent) throws {
        switch ffi.kind {
        case SubscriptionEventKindStateTransition:
            self = .event(.stateTransition(StateTransitionEvent(
                blockHeight: ffi.block_height,
                blockTimeMs: ffi.block_time_ms,
                protocolVersion: ffi.protocol_version,
                stateTransitionHash: withUnsafeBytes(of: ffi.state_transition_hash) { Data($0) },
                stateTransition: Self.bytes(ffi.state_transition, count: ffi.state_transition_len),
                matchedFilters: Self.values(ffi.matched_filters, count: ffi.matched_filters_count),
                matchedBatchPositions: Self.values(
                    ffi.matched_batch_positions, count: ffi.matched_batch_positions_count)
            )))
        case SubscriptionEventKindCheckpoint:
            self = .event(.checkpoint(blockHeight: ffi.block_height))
        case SubscriptionEventKindInterrupted:
            self = .event(.interrupted)
        case SubscriptionEventKindResumed:
            self = .event(.resumed)
        case SubscriptionEventKindCancelled:
            self = .cancelled
        default:
            throw SDKError.serializationError(
                "dash_sdk_subscription_next returned an unknown event kind \(ffi.kind.rawValue)")
        }
    }

    private static func bytes(_ pointer: UnsafeMutablePointer<UInt8>?, count: UInt) -> Data {
        guard let pointer, count > 0 else { return Data() }
        return Data(bytes: pointer, count: Int(count))
    }

    private static func values(_ pointer: UnsafeMutablePointer<UInt32>?, count: UInt) -> [UInt32] {
        guard let pointer, count > 0 else { return [] }
        return Array(UnsafeBufferPointer(start: pointer, count: Int(count)))
    }
}
