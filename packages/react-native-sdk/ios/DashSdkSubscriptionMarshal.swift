import Foundation

/// The values of an event subscription (`subscribeToEvents` of
/// `src/NativeDashSdkPlatform.ts`) in the Swift SDK's types, and its events
/// back as `NativeSubscriptionEvent`s: `StateTransitionFilter`,
/// `SubscribeToEventsOptions` and `SubscriptionEvent` of `src/platform.ts`.
///
/// Marshalling only. A tag this version does not know (a filter `type`, an
/// `action`, a `role`) has no Swift value and is refused with a `bridge`
/// error, as is a field of the wrong JavaScript type. How many filters,
/// addresses, actions, clauses or owner ids a subscription may carry, which
/// combinations are allowed and the settings' ranges are the Rust SDK's to
/// check. Clause JSON text is passed on as it is. A setting left out is left
/// `nil`, so the Rust SDK keeps its default; with none given no
/// configuration is passed at all.
enum DashSdkSubscriptionMarshal {
    // MARK: - Input

    /// `filters`: a required array of `StateTransitionFilter` objects.
    static func filters(_ value: Any?, _ name: String) throws -> [PlatformEventFilter] {
        try objects(value, name).map(Self.filter)
    }

    /// One `StateTransitionFilter`, by its `type`.
    static func filter(_ given: (fields: NSDictionary, name: String)) throws -> PlatformEventFilter {
        let filter = DashSdkObject(name: given.name, fields: given.fields)
        switch try filter.string("type") {
        case "documents":
            let actions = try optionalObjects(given.fields["actions"], "\(given.name).actions")
            return .documents(DocumentEventFilter(
                dataContractId: try filter.string("dataContractId"),
                documentTypeName: try filter.optionalString("documentTypeName"),
                batchOwnerId: try filter.optionalString("batchOwnerId"),
                actions: try actions.map { try $0.map(Self.actionMatch) }))
        case "addresses":
            return .addresses(AddressEventFilter(
                addresses: try strings(given.fields["addresses"], "\(given.name).addresses"),
                role: try filter.optionalString("role").map { try role($0, "\(given.name).role") }))
        default:
            throw DashSdkBridgeError("\(given.name).type must be 'documents' or 'addresses'")
        }
    }

    /// One `DocumentActionMatch`.
    static func actionMatch(_ given: (fields: NSDictionary, name: String)) throws -> DocumentEventActionMatch {
        let match = DashSdkObject(name: given.name, fields: given.fields)
        return DocumentEventActionMatch(
            action: try action(try match.string("action"), "\(given.name).action"),
            newDocumentWhereJSON: try match.optionalString("newDocumentWhere"),
            originalDocumentWhereJSON: try match.optionalString("originalDocumentWhere"),
            ownerIds: try optionalStrings(given.fields["ownerIds"], "\(given.name).ownerIds"),
            priceJSON: try match.optionalString("price"))
    }

    /// `DocumentActionName`: the Swift SDK's raw values are the same names.
    static func action(_ text: String, _ name: String) throws -> DocumentEventAction {
        guard let action = DocumentEventAction(rawValue: text) else {
            throw DashSdkBridgeError(
                "\(name) must be 'create', 'replace', 'delete', 'transfer', 'updatePrice' or 'purchase'")
        }
        return action
    }

    /// `AddressRole`: the Swift SDK's raw values are the same names.
    static func role(_ text: String, _ name: String) throws -> AddressEventRole {
        guard let role = AddressEventRole(rawValue: text) else {
            throw DashSdkBridgeError("\(name) must be 'any', 'sender' or 'recipient'")
        }
        return role
    }

    /// `SubscribeToEventsOptions`: the start height, and the settings given,
    /// `nil` when none is.
    static func options(
        _ value: Any?, _ name: String
    ) throws -> (fromBlockHeight: UInt64?, config: PlatformEventSubscriptionConfig?) {
        let options = try DashSdkArguments.object(value, name)
        let fromBlockHeight = try optionalUInt64(options, "fromBlockHeight")
        let sources = try options.optionalNumber("sources")
        let idleTimeout = try optionalUInt64(options, "idleTimeoutMs")
        let maxBackoff = try optionalUInt64(options, "maxBackoffMs")
        let failures = try options.optionalNumber("interruptedAfterFailures")
        guard sources != nil || idleTimeout != nil || maxBackoff != nil || failures != nil else {
            return (fromBlockHeight, nil)
        }
        return (fromBlockHeight, PlatformEventSubscriptionConfig(
            sources: sources,
            idleTimeoutMilliseconds: idleTimeout,
            maxBackoffMilliseconds: maxBackoff,
            interruptedAfterFailures: failures))
    }

    private static func optionalUInt64(_ object: DashSdkObject, _ key: String) throws -> UInt64? {
        try object.optionalString(key).map { try DashSdkArguments.uint64($0, "\(object.name).\(key)") }
    }

    /// A required array of objects, each with its path for errors.
    private static func objects(_ value: Any?, _ name: String) throws -> [(fields: NSDictionary, name: String)] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        return try elements(of: given, name)
    }

    /// `objects`, or `nil` when the field is absent.
    private static func optionalObjects(
        _ value: Any?, _ name: String
    ) throws -> [(fields: NSDictionary, name: String)]? {
        guard let given = DashSdkArguments.given(value) else { return nil }
        return try elements(of: given, name)
    }

    private static func elements(of given: Any, _ name: String) throws -> [(fields: NSDictionary, name: String)] {
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            let elementName = "\(name)[\(index)]"
            guard let present = DashSdkArguments.given(element) else {
                throw DashSdkBridgeError("\(elementName) is required")
            }
            guard let fields = present as? NSDictionary else {
                throw DashSdkBridgeError("\(elementName) must be an object")
            }
            return (fields, elementName)
        }
    }

    /// A required array of strings.
    private static func strings(_ value: Any?, _ name: String) throws -> [String] {
        guard let given = try optionalStrings(value, name) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        return given
    }

    /// An array of strings, or `nil` when the field is absent.
    private static func optionalStrings(_ value: Any?, _ name: String) throws -> [String]? {
        guard let given = DashSdkArguments.given(value) else { return nil }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkArguments.string(element, "\(name)[\(index)]")
        }
    }

    // MARK: - Output

    /// The `NativeSubscriptionEvent` of one event the SDK delivered, with the
    /// resume height read right after it: heights and times as decimal
    /// strings, bytes as lowercase hex.
    static func event(_ event: PlatformEvent, subscriptionId: String, resumeHeight: UInt64) -> [String: Any] {
        var out: [String: Any] = [
            "subscriptionId": subscriptionId,
            "resumeHeight": DashSdkMarshal.decimal(resumeHeight),
        ]
        switch event {
        case .stateTransition(let transition):
            out["type"] = "stateTransition"
            out["blockHeight"] = DashSdkMarshal.decimal(transition.blockHeight)
            out["blockTimeMs"] = DashSdkMarshal.decimal(transition.blockTimeMs)
            out["protocolVersion"] = NSNumber(value: transition.protocolVersion)
            out["stateTransitionHash"] = DashSdkMarshal.hex(transition.stateTransitionHash)
            out["stateTransitionBytes"] = DashSdkMarshal.hex(transition.stateTransition)
            out["matchedFilters"] = transition.matchedFilters.map { NSNumber(value: $0) }
            out["matchedBatchPositions"] = transition.matchedBatchPositions.map { NSNumber(value: $0) }
        case .checkpoint(let blockHeight):
            out["type"] = "checkpoint"
            out["blockHeight"] = DashSdkMarshal.decimal(blockHeight)
        case .interrupted:
            out["type"] = "interrupted"
        case .resumed:
            out["type"] = "resumed"
        }
        return out
    }

    /// The last `NativeSubscriptionEvent` of a subscription that opened:
    /// `reason` and, for `failed`, the error's `DashSdkErrorInfo` fields as a
    /// rejection carries them (`DashSdkErrors.fields`).
    static func ended(subscriptionId: String, reason: String, resumeHeight: UInt64, error: Error?) -> [String: Any] {
        var out: [String: Any] = [
            "type": "ended",
            "subscriptionId": subscriptionId,
            "resumeHeight": DashSdkMarshal.decimal(resumeHeight),
            "reason": reason,
        ]
        if let error {
            out["error"] = DashSdkErrors.fields(of: error)
        }
        return out
    }
}
