import CoreFoundation
import Foundation

/// One object argument of a contracts-area method, read field by field, as
/// `DashSdkObject` reads one, plus the field kinds this area needs and the
/// shared reader has not: booleans, signed 64-bit numbers, string arrays,
/// any-length hex and decimal strings that may be absent. Every check and
/// message follows `DashSdkArguments`: a missing, `null` or wrong-typed
/// field is a `bridge` error naming `argument.field`, never its value.
struct DashSdkContractsObject {
    let name: String
    private let fields: NSDictionary

    /// The object argument `value` named `name`; `null` and `undefined` are
    /// refused.
    init(_ value: Any?, _ name: String) throws {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let fields = given as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        self.name = name
        self.fields = fields
    }

    /// An optional object argument: `nil` for `null` and `undefined`.
    static func optional(_ value: Any?, _ name: String) throws -> DashSdkContractsObject? {
        guard DashSdkArguments.given(value) != nil else { return nil }
        return try DashSdkContractsObject(value, name)
    }

    private func path(_ key: String) -> String {
        "\(name).\(key)"
    }

    private func field(_ key: String) -> Any? {
        fields[key]
    }

    func string(_ key: String) throws -> String {
        try DashSdkArguments.string(field(key), path(key))
    }

    func optionalString(_ key: String) throws -> String? {
        try DashSdkArguments.optionalString(field(key), path(key))
    }

    /// A number the Swift SDK takes as `UInt32`.
    func number(_ key: String) throws -> UInt32 {
        try DashSdkArguments.number(field(key), path(key))
    }

    func optionalNumber(_ key: String) throws -> UInt32? {
        try DashSdkArguments.optionalNumber(field(key), path(key))
    }

    /// A number the Swift SDK takes as `Int64` (a limit whose `-1` means the
    /// server's default).
    func optionalInt64(_ key: String) throws -> Int64? {
        guard let given = DashSdkArguments.given(field(key)) else { return nil }
        guard let number = given as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(path(key)) must be a number")
        }
        guard let value = Int64(exactly: number.doubleValue) else {
            throw DashSdkBridgeError("\(path(key)) must be a whole number that fits a signed 64-bit integer")
        }
        return value
    }

    func optionalBool(_ key: String) throws -> Bool? {
        guard let given = DashSdkArguments.given(field(key)) else { return nil }
        guard let number = given as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(path(key)) must be a boolean")
        }
        return number.boolValue
    }

    /// A required 32-byte id, as hex.
    func id(_ key: String) throws -> Data {
        try DashSdkArguments.id(string(key), path(key))
    }

    func optionalId(_ key: String) throws -> Data? {
        try optionalString(key).map { try DashSdkArguments.id($0, path(key)) }
    }

    /// Required bytes of any length, as hex.
    func bytes(_ key: String) throws -> Data {
        try DashSdkArguments.bytes(string(key), path(key))
    }

    /// A required unsigned 64-bit integer, as a decimal string.
    func uint64(_ key: String) throws -> UInt64 {
        try DashSdkArguments.uint64(string(key), path(key))
    }

    func optionalUInt64(_ key: String) throws -> UInt64? {
        try optionalString(key).map { try DashSdkArguments.uint64($0, path(key)) }
    }

    /// The same object as the batch marshalling reads it: a document write's
    /// fee agreement is a batch item's.
    var batchArgs: DashSdkTokensArgs {
        DashSdkTokensArgs(name: name, fields: fields)
    }

    func object(_ key: String) throws -> DashSdkContractsObject {
        try DashSdkContractsObject(field(key), path(key))
    }

    func optionalObject(_ key: String) throws -> DashSdkContractsObject? {
        try DashSdkContractsObject.optional(field(key), path(key))
    }
}

/// Reads the contracts area's arguments and converts the Swift SDK's results
/// to the plain shapes of `src/contracts.ts`. Like `DashSdkMarshal`, it
/// decides nothing: a tag this version does not know is refused, and every
/// other rule is the SDK's.
enum DashSdkContractsMarshal {
    // MARK: - Input

    /// An array of strings, each element required.
    static func strings(_ value: Any?, _ name: String) throws -> [String] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkArguments.string(element, "\(name)[\(index)]")
        }
    }

    /// An array of objects, each element required.
    static func objects(_ value: Any?, _ name: String) throws -> [DashSdkContractsObject] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkContractsObject(element, "\(name)[\(index)]")
        }
    }

    /// `ContractModerationList`.
    static func moderationList(_ text: String, _ name: String) throws -> ContractModerationList {
        guard let list = ContractModerationList(rawValue: text) else {
            throw DashSdkBridgeError("\(name) must be \"banlist\", \"suspensions\" or \"warnings\"")
        }
        return list
    }

    /// `ContractTeamActionStatus`.
    static func teamActionStatus(_ text: String, _ name: String) throws -> ContractTeamActionStatus {
        guard let status = ContractTeamActionStatus(rawValue: text) else {
            throw DashSdkBridgeError("\(name) must be \"active\" or \"closed\"")
        }
        return status
    }

    /// `ContractFeePot`.
    static func feePot(_ text: String, _ name: String) throws -> ContractFeePot {
        guard let pot = ContractFeePot(rawValue: text) else {
            throw DashSdkBridgeError("\(name) must be \"owner\" or \"moderators\"")
        }
        return pot
    }

    /// `ContractUserModerationAction`, by the Swift SDK's raw name.
    static func userModerationAction(_ text: String, _ name: String) throws -> ContractUserModerationAction {
        guard let action = ContractUserModerationAction(rawValue: text) else {
            let names = ContractUserModerationAction.allCases.map { "\"\($0.rawValue)\"" }.joined(separator: ", ")
            throw DashSdkBridgeError("\(name) must be one of \(names)")
        }
        return action
    }

    /// `PrivateDocumentSenderAuth`.
    static func senderAuth(_ text: String, _ name: String) throws -> PrivateDocumentSenderAuth {
        switch text {
        case "anonymous": return .anonymous
        case "deniableMac": return .deniableMac
        default:
            throw DashSdkBridgeError("\(name) must be \"anonymous\" or \"deniableMac\"")
        }
    }

    /// `ContractModerationReasonInput`.
    static func reason(_ reason: DashSdkContractsObject) throws -> ContractModerationReasonInput {
        ContractModerationReasonInput(
            text: try reason.string("text"),
            reasonDocumentId: try reason.optionalId("reasonDocumentId"))
    }

    /// `DocumentHistoryFilter`, from its tag and the fields that tag carries.
    static func historyFilter(_ filter: DashSdkContractsObject) throws -> DocumentHistoryFilter {
        switch try filter.string("kind") {
        case "startAtTime":
            return .startAtTime(ms: try filter.uint64("timeMs"))
        case "startAfter":
            return .startAfter(timeMs: try filter.uint64("timeMs"), revision: try filter.uint64("revision"))
        case "startAtRevision":
            return .startAtRevision(try filter.uint64("revision"))
        case "revision":
            return .revision(try filter.uint64("revision"))
        default:
            throw DashSdkBridgeError(
                "\(filter.name).kind must be \"startAtTime\", \"startAfter\", \"startAtRevision\" or \"revision\"")
        }
    }

    // MARK: - Output

    /// JSON text of a value the Swift SDK parsed from JSON (`[String: Any]`,
    /// `[[String: Any]]`), keys sorted so the text is stable.
    static func jsonText(_ value: Any) throws -> String {
        guard JSONSerialization.isValidJSONObject(value) else {
            throw DashSdkBridgeError("the SDK's result is not JSON")
        }
        let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
        return String(decoding: data, as: UTF8.self)
    }

    static func optionalDecimal(_ value: UInt64?) -> Any {
        value.map(DashSdkMarshal.decimal) ?? NSNull()
    }

    static func optionalNumber(_ value: (any BinaryInteger)?) -> Any {
        guard let value else { return NSNull() }
        return NSNumber(value: Int64(value))
    }

    /// `SavedDataContract`, read from the stored row.
    static func savedContract(_ saved: SavedDataContract) -> [String: Any] {
        [
            "contractId": DashSdkMarshal.hex(saved.contract.id),
            "name": saved.contract.name,
            "version": optionalNumber(saved.contract.version),
            "change": saved.change.rawValue,
        ]
    }

    static func withSerialization(json: String, serialization: Data?) -> [String: Any] {
        ["json": json, "serialization": serialization.map(DashSdkMarshal.hex) ?? NSNull()]
    }

    static func propertyConstraint(_ rule: DocumentPropertyConstraint) -> [String: Any] {
        [
            "name": rule.name,
            "ruleJson": rule.ruleJSON,
            "reads": rule.reads.map { ["path": $0.path, "kind": $0.kind.name] },
            "readsOwner": rule.readsOwner,
            "readsActor": rule.readsActor,
            "readsSystem": rule.readsSystem,
            "readsStored": rule.readsStored,
            "readsTotals": rule.readsTotals.map { total -> [String: Any] in
                [
                    "kind": total.kind.name,
                    "documentType": total.documentType,
                    "property": DashSdkMarshal.orNull(total.property),
                    "filter": total.filter,
                ]
            },
            "readsReferenced": rule.readsReferenced.map {
                ["reference": $0.reference, "path": $0.path, "kind": $0.kind.name]
            },
        ]
    }

    /// `DocumentActionFeeQuote`, or `null` for an action that is not charged.
    static func actionFeeQuote(_ quote: DocumentActionFeeQuote?) -> Any {
        guard let quote else { return NSNull() }
        let multiplier: Any = quote.agreement.feeMultiplier.map {
            [
                "knownPermille": String($0.knownPermille),
                "increaseTolerancePercent": $0.increaseTolerancePercent,
            ] as [String: Any]
        } ?? NSNull()
        return [
            "chargedOwner": String(quote.chargedOwner),
            "chargedModerators": String(quote.chargedModerators),
            "agreement": [
                "owner": String(quote.agreement.owner),
                "moderators": String(quote.agreement.moderators),
                "feeMultiplier": multiplier,
            ] as [String: Any],
        ] as [String: Any]
    }

    static func violation(_ violation: PropertyConstraintViolation?) -> Any {
        guard let violation else { return NSNull() }
        return ["rule": violation.rule, "violation": violation.violation.name, "message": violation.message]
    }

    static func updateSource(_ source: DataContractUpdateSource) -> [String: Any] {
        [
            "documents": DashSdkMarshal.orNull(source.documents),
            "tokens": DashSdkMarshal.orNull(source.tokens),
            "groups": DashSdkMarshal.orNull(source.groups),
            "keywords": DashSdkMarshal.orNull(source.keywords),
            "description": DashSdkMarshal.orNull(source.description),
            "config": DashSdkMarshal.orNull(source.config),
            "carriesSharedDefinitions": source.carriesSharedDefinitions,
        ]
    }

    static func updatePreview(_ preview: DataContractUpdatePreview) -> [String: Any] {
        func section(_ changes: DataContractUpdatePreview.SectionChanges) -> [String: Any] {
            ["added": changes.added, "changed": changes.changed]
        }
        return [
            "currentVersion": NSNumber(value: preview.currentVersion),
            "newVersion": NSNumber(value: preview.newVersion),
            "hasChanges": preview.hasChanges,
            "documentTypes": section(preview.documentTypes),
            "tokens": section(preview.tokens),
            "groups": section(preview.groups),
            "keywordsChanged": preview.keywordsChanged,
            "descriptionChanged": preview.descriptionChanged,
            "configChanged": preview.configChanged,
            "configChangedFields": preview.configChangedFields,
            "moderatorsAdded": preview.moderatorsAdded,
            "moderatorsRemoved": preview.moderatorsRemoved,
        ]
    }

    /// The state names of `DocumentLifecycleState` in `src/contracts.ts`.
    static func lifecycleState(_ state: DocumentLifecycleState) -> String {
        switch state {
        case .active: return "active"
        case .deleted: return "deleted"
        case .erasing: return "erasing"
        case .absent: return "absent"
        }
    }

    static func lifecycle(_ lifecycle: DocumentHistoryLifecycle?) -> Any {
        guard let lifecycle else { return NSNull() }
        return [
            "state": lifecycleState(lifecycle.state),
            "remainingRevisions": DashSdkMarshal.decimal(lifecycle.remainingRevisions),
            "deletedAtMs": DashSdkMarshal.decimal(lifecycle.deletedAtMs),
            "erasingStartedAtMs": DashSdkMarshal.decimal(lifecycle.erasingStartedAtMs),
            "erasingFromTimeMs": DashSdkMarshal.decimal(lifecycle.erasingFromTimeMs),
            "erasingFromRevision": DashSdkMarshal.decimal(lifecycle.erasingFromRevision),
        ]
    }

    static func eraseOutcome(_ outcome: DocumentEraseOutcome) -> [String: Any] {
        switch outcome {
        case let .notSubmitted(reason, before):
            let name: String
            var owner: Any = NSNull()
            switch reason {
            case .active: name = "active"
            case .absent: name = "absent"
            case let .notNewestOwner(newest):
                name = "notNewestOwner"
                // Base58, as the Kotlin SDK reports it.
                owner = newest.toBase58String()
            case .preflightUnavailable: name = "preflightUnavailable"
            }
            return ["kind": "notSubmitted", "reason": name, "owner": owner, "before": lifecycle(before)]
        case let .submitted(before, after):
            return ["kind": "submitted", "before": lifecycle(before), "after": lifecycle(after)]
        }
    }

    /// `{"counts": {"<hex key>": n}}`, the payload `DocumentCountResult` is
    /// read from.
    static func countJSON(_ result: DocumentCountResult) throws -> String {
        try jsonText(["counts": result.counts.mapValues { NSNumber(value: $0) }])
    }

    /// `{"grouped": bool, "sums": {"<hex key>": "<decimal>"}}`, the payload
    /// `DocumentSumResult` is read from.
    static func sumJSON(_ result: DocumentSumResult) throws -> String {
        try jsonText(["grouped": result.isGrouped, "sums": result.sums.mapValues { String($0) }])
    }

    /// `{"grouped": bool, "averages": {"<hex key>": {"count", "sum", "average"}}}`,
    /// the payload `DocumentAverageResult` is read from.
    static func averageJSON(_ result: DocumentAverageResult) throws -> String {
        let averages = result.averages.mapValues { entry -> [String: Any] in
            [
                "count": NSNumber(value: entry.count),
                "sum": String(entry.sum),
                "average": DashSdkMarshal.orNull(entry.average),
            ]
        }
        return try jsonText(["grouped": result.isGrouped, "averages": averages])
    }

    /// `[{"key", "element", "type"}]`, the payload `PathElement` rows are
    /// read from.
    static func pathElementsJSON(_ rows: [PathElement]) throws -> String {
        try jsonText(rows.map { ["key": $0.key, "element": $0.element, "type": $0.type] })
    }

    // MARK: Moderation

    static func reason(_ reason: ContractModerationReason) -> [String: Any] {
        [
            "code": optionalNumber(reason.code),
            "text": reason.text,
            "documents": reason.documents.map { documents in
                documents.map { ["documentTypeName": $0.documentTypeName, "documentId": $0.documentId] }
            } ?? NSNull(),
            "reasonDocumentId": DashSdkMarshal.orNull(reason.reasonDocumentId),
        ]
    }

    static func warnings(_ warnings: [ContractWarning]?) -> Any {
        guard let warnings else { return NSNull() }
        return warnings.map { ["warnedAtMs": DashSdkMarshal.decimal($0.warnedAtMs), "reason": reason($0.reason)] }
    }

    static func optionalReason(_ value: ContractModerationReason?) -> Any {
        value.map(reason) ?? NSNull()
    }

    static func status(_ status: ContractModerationStatus) -> [String: Any] {
        [
            "lists": status.lists.map(\.rawValue),
            "banned": DashSdkMarshal.orNull(status.banned),
            "banReason": optionalReason(status.banReason),
            "suspendedUntilMs": optionalDecimal(status.suspendedUntilMs),
            "suspensionReason": optionalReason(status.suspensionReason),
            "warnings": warnings(status.warnings),
        ]
    }

    static func entriesPage(_ page: ContractModerationEntriesPage) -> [String: Any] {
        [
            "entries": page.entries.map { entry -> [String: Any] in
                [
                    "identityId": entry.identityId,
                    "untilMs": optionalDecimal(entry.untilMs),
                    "reason": reason(entry.reason),
                    "warnings": warnings(entry.warnings),
                ]
            },
            "nextStartAfter": DashSdkMarshal.orNull(page.nextStartAfter),
        ]
    }

    static func keptValue(_ value: ContractKeptFieldValue) -> [String: Any] {
        switch value {
        case .null: return ["type": "null"]
        case let .bool(flag): return ["type": "bool", "value": flag]
        case let .int(number): return ["type": "int", "value": String(number)]
        case let .uint(number): return ["type": "uint", "value": String(number)]
        case let .int128(text): return ["type": "int128", "value": text]
        case let .uint128(text): return ["type": "uint128", "value": text]
        case let .double(number): return ["type": "double", "value": number]
        case let .string(text): return ["type": "string", "value": text]
        case let .identifier(text): return ["type": "identifier", "value": text]
        case let .bytes(base64):
            // The SDK keeps the bytes as base64; they cross as hex.
            return ["type": "bytes", "value": Data(base64Encoded: base64).map(DashSdkMarshal.hex) ?? base64]
        case let .array(values): return ["type": "array", "value": values.map(keptValue)]
        case let .object(members): return ["type": "object", "value": members.mapValues(keptValue)]
        }
    }

    static func removal(_ entry: ContractDocumentRemovalEntry) -> [String: Any] {
        [
            "documentId": entry.documentId,
            "documentOwnerId": entry.documentOwnerId,
            "moderatorId": entry.moderatorId,
            "reason": reason(entry.reason),
            "removedAtMs": DashSdkMarshal.decimal(entry.removedAtMs),
            "documentHash": entry.documentHash,
            "restoredBy": DashSdkMarshal.orNull(entry.restoredBy),
            "restoredAtMs": optionalDecimal(entry.restoredAtMs),
            "keptFields": entry.keptFields.mapValues(keptValue),
        ]
    }

    static func removalsPage(_ page: ContractDocumentRemovalsPage) -> [String: Any] {
        ["removals": page.removals.map(removal), "nextStartAfter": DashSdkMarshal.orNull(page.nextStartAfter)]
    }

    static func teamActionEvent(_ event: ContractTeamActionEvent) -> [String: Any] {
        switch event {
        case let .deleteSettledDocument(settled):
            return [
                "type": "deleteSettledDocument",
                "documentTypeName": settled.documentTypeName,
                "documentId": settled.documentId,
                "documentLastModifiedAtMs": DashSdkMarshal.decimal(settled.documentLastModifiedAtMs),
                "documentRevision": optionalDecimal(settled.documentRevision),
                "reason": reason(settled.reason),
            ]
        }
    }

    static func teamActionsPage(_ page: ContractTeamActionsPage) -> [String: Any] {
        [
            "actions": page.actions.map { action -> [String: Any] in
                [
                    "actionId": action.actionId,
                    "proposerId": action.proposerId,
                    "proposedAtMs": DashSdkMarshal.decimal(action.proposedAtMs),
                    "event": teamActionEvent(action.event),
                    "approvalCount": NSNumber(value: action.approvalCount),
                ]
            },
            "nextStartAtActionId": DashSdkMarshal.orNull(page.nextStartAtActionId),
            "nextStartAtActionIdIncluded": DashSdkMarshal.orNull(page.nextStartAtActionIdIncluded),
        ]
    }

    static func actionCounts(_ counts: ContractModerationActionCounts) -> [String: Any] {
        ["counts": counts.counts.map { ["identityId": $0.identityId, "count": String($0.count)] }]
    }

    static func potState(_ pot: ContractFeePotState) -> [String: Any] {
        [
            "credits": DashSdkMarshal.decimal(pot.credits),
            "lastClaimEpoch": optionalNumber(pot.lastClaimEpoch),
            "lastClaimTimeMs": optionalDecimal(pot.lastClaimTimeMs),
            "lastClaimantId": DashSdkMarshal.orNull(pot.lastClaimantId),
        ]
    }

    static func feePots(_ pots: ContractFeePots) -> [String: Any] {
        ["owner": potState(pots.owner), "moderators": potState(pots.moderators)]
    }

    static func eligibility(_ eligibility: ContractFeeClaimEligibility) -> [String: Any] {
        [
            "contractId": eligibility.contractId,
            "ownerPotClaimants": eligibility.ownerPotClaimants,
            "feeShareOwed": eligibility.feeShareOwed.map {
                ["identityId": $0.identityId, "owed": DashSdkMarshal.decimal($0.owed)]
            },
            "moderatorsPotClaimants": eligibility.moderatorsPotClaimants,
            "moderatorsPotTeam": eligibility.moderatorsPotTeam.rawValue,
        ]
    }

    static func claimedFees(_ claimed: ClaimedContractFees) -> [String: Any] {
        [
            "contractId": claimed.contractId,
            "pot": claimed.pot.rawValue,
            "potAfterClaim": potState(claimed.potAfterClaim),
            "balances": claimed.balances.map {
                ["identityId": $0.identityId, "balance": DashSdkMarshal.decimal($0.balance)]
            },
            "sharedOwnerPot": claimed.sharedOwnerPot.map(sharedOwnerPot) ?? NSNull(),
        ]
    }

    // MARK: - Contract fee shares (protocol version 16)
    //
    // Credits cross as decimal strings, as every 64-bit quantity of this
    // package does, and so do the two values 128 bits wide. A number of
    // shares fits a JavaScript number.

    static func sharedOwnerPot(_ shared: ContractSharedOwnerPotClaim) -> [String: Any] {
        [
            "claimantId": shared.claimantId,
            "payout": shared.payout.rawValue,
            "holding": shared.holding.map(feeShareHolding) ?? NSNull(),
            "owed": DashSdkMarshal.decimal(shared.owed),
            "paidOut": String(shared.paidOut),
        ]
    }

    static func feeShareHolding(_ holding: ContractFeeShareHolding) -> [String: Any] {
        [
            "shares": NSNumber(value: holding.shares),
            "settledIndex": String(holding.settledIndex),
            "unclaimed": DashSdkMarshal.decimal(holding.unclaimed),
        ]
    }

    static func feeShareOffer(_ offer: ContractFeeShareOffer) -> [String: Any] {
        ["shares": NSNumber(value: offer.shares), "pricePerShare": DashSdkMarshal.decimal(offer.pricePerShare)]
    }

    static func feeShareHoldingState(_ state: ContractFeeShareHoldingState) -> [String: Any] {
        [
            "contractId": state.contractId,
            "holding": state.holding.map(feeShareHolding) ?? NSNull(),
            "potCredits": DashSdkMarshal.decimal(state.potCredits),
            "paidOut": state.paidOut.map { String($0) } ?? NSNull(),
        ]
    }

    static func feeShareHoldersPage(_ page: ContractFeeShareHoldersPage) -> [String: Any] {
        [
            "holders": page.holders.map { holder -> [String: Any] in
                var row = feeShareHolding(holder.holding)
                row["identityId"] = holder.identityId
                return row
            },
            "nextStartAfter": DashSdkMarshal.orNull(page.nextStartAfter),
        ]
    }

    static func feeShareOpenOffer(_ offer: ContractFeeShareOpenOffer) -> [String: Any] {
        [
            "sellerId": offer.sellerId,
            "shares": NSNumber(value: offer.shares),
            "pricePerShare": DashSdkMarshal.decimal(offer.pricePerShare),
        ]
    }

    static func feeShareOffersPage(_ page: ContractFeeShareOffersPage) -> [String: Any] {
        [
            "offers": page.offers.map(feeShareOpenOffer),
            "nextStartAfter": DashSdkMarshal.orNull(page.nextStartAfter),
        ]
    }

    static func feeShareTransferState(_ state: ContractFeeShareTransferState) -> [String: Any] {
        [
            "contractId": state.contractId,
            "senderId": state.senderId,
            "senderHolding": state.senderHolding.map(feeShareHolding) ?? NSNull(),
            "senderOffer": state.senderOffer.map(feeShareOffer) ?? NSNull(),
            "recipientId": state.recipientId,
            "recipientHolding": state.recipientHolding.map(feeShareHolding) ?? NSNull(),
        ]
    }

    static func feeShareOfferState(_ state: ContractFeeShareOfferState) -> [String: Any] {
        [
            "contractId": state.contractId,
            "sellerId": state.sellerId,
            "offer": state.offer.map(feeShareOffer) ?? NSNull(),
        ]
    }

    static func feeSharePurchaseState(_ state: ContractFeeSharePurchaseState) -> [String: Any] {
        [
            "contractId": state.contractId,
            "buyerId": state.buyerId,
            "buyerHolding": state.buyerHolding.map(feeShareHolding) ?? NSNull(),
            "buyerBalance": DashSdkMarshal.decimal(state.buyerBalance),
            "sellerId": state.sellerId,
            "sellerHolding": state.sellerHolding.map(feeShareHolding) ?? NSNull(),
            "sellerOffer": state.sellerOffer.map(feeShareOffer) ?? NSNull(),
            "sellerBalance": optionalDecimal(state.sellerBalance),
        ]
    }

    static func moderationOffer(_ offer: ContractModerationOffer) -> [String: Any] {
        [
            "contractId": offer.contractId,
            "moderatorsTeam": offer.moderatorsTeam.rawValue,
            "identities": offer.identities.map { identity -> [String: Any] in
                [
                    "identityId": identity.identityId,
                    "role": identity.role.rawValue,
                    "userActions": identity.userActions.map(\.rawValue),
                    "documentTypes": identity.documentTypes.map { type -> [String: Any] in
                        [
                            "documentTypeName": type.documentTypeName,
                            "delete": type.delete,
                            "deleteWithinSeconds": optionalNumber(type.deleteWithinSeconds),
                            "restore": type.restore,
                            "changeableFields": type.changeableFields,
                            "settledDeletion": type.settledDeletion.map { rule -> [String: Any] in
                                [
                                    "approvals": NSNumber(value: rule.approvals),
                                    "leader": rule.leader,
                                    "approversPredateDocument": rule.approversPredateDocument,
                                ]
                            } ?? NSNull(),
                        ]
                    },
                    "approveTeamActions": identity.approveTeamActions,
                ]
            },
        ]
    }

    static func moderatedUser(_ user: ModeratedContractUser) -> [String: Any] {
        ["contractId": user.contractId, "identityId": user.identityId, "status": status(user.status)]
    }

    static func documentDeletion(_ deletion: ContractDocumentDeletion) -> [String: Any] {
        [
            "contractId": deletion.contractId,
            "documentTypeName": deletion.documentTypeName,
            "documentId": deletion.documentId,
            "removal": deletion.removal.map(removal) ?? NSNull(),
            // The SDK carries the bytes as base64; they cross as hex.
            "documentBytes": deletion.documentData.map(DashSdkMarshal.hex) ?? NSNull(),
        ]
    }

    static func documentRestore(_ restore: ContractDocumentRestore) -> [String: Any] {
        [
            "contractId": restore.contractId,
            "documentTypeName": restore.documentTypeName,
            "documentId": restore.documentId,
            "removal": removal(restore.removal),
        ]
    }

    static func fieldsChange(_ change: ContractDocumentFieldsChange) -> [String: Any] {
        [
            "contractId": change.contractId,
            "documentTypeName": change.documentTypeName,
            "documentId": change.documentId,
            "revision": optionalDecimal(change.revision),
            "documentJson": change.documentJSON,
        ]
    }

    static func teamActionSignature(_ signature: ContractTeamActionSignature) -> [String: Any] {
        ["contractId": signature.contractId, "actionId": signature.actionId, "status": signature.status.rawValue]
    }

    // MARK: Private documents

    static func privateEntry(_ entry: PrivateDocumentEntry) -> [String: Any] {
        var row: [String: Any] = [
            "position": DashSdkMarshal.decimal(entry.position),
            "blockHeight": DashSdkMarshal.decimal(entry.blockHeight),
            "blockTimeMs": DashSdkMarshal.decimal(entry.blockTimeMs),
            "direction": entry.direction == .sent ? "sent" : "received",
            "walletIdentityId": DashSdkMarshal.hex(entry.walletIdentityId),
            "walletKeyId": NSNumber(value: entry.walletKeyId),
            "recipientIdentityId": DashSdkMarshal.hex(entry.recipientIdentityId),
            "authMode": authMode(entry.authMode),
            "claimedSenderIdentityId": entry.claimedSenderIdentityId.map(DashSdkMarshal.hex) ?? NSNull(),
            "claimedSenderKeyId": optionalNumber(entry.claimedSenderKeyId),
            "commitment": DashSdkMarshal.hex(entry.commitment),
        ]
        switch entry.payload {
        case let .properties(json):
            row["payload"] = "properties"
            row["propertiesJson"] = json
        case let .refused(reason):
            row["payload"] = "refused"
            row["refusedReason"] = reason
        }
        return row
    }

    static func authMode(_ mode: PrivateDocumentAuthMode) -> String {
        switch mode {
        case .anonymous: return "anonymous"
        case .deniableMac: return "deniableMac"
        case .signature: return "signature"
        }
    }

    static func privateRead(_ read: PrivateDocumentEntriesRead) -> [String: Any] {
        [
            "entries": read.entries.map(privateEntry),
            "cursorPosition": DashSdkMarshal.decimal(read.cursor.position),
            "provedTotalCount": optionalDecimal(read.cursor.provedTotalCount),
            "restarted": read.restarted,
            "pagesRead": NSNumber(value: read.pagesRead),
            "rejectedCount": NSNumber(value: read.rejectedCount),
            "identityCount": NSNumber(value: read.identityCount),
            "unscannedKeyCount": NSNumber(value: read.unscannedKeyCount),
            "complete": read.complete,
        ]
    }
}
