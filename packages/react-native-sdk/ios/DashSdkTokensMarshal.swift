import CoreFoundation
import Foundation

/// One object argument of the tokens module (`src/NativeDashSdkTokens.ts`),
/// or an object nested in one, read field by field with the rules of
/// `DashSdkArguments`: a required field must be present and of its type, an
/// optional one is absent, `NSNull` or of its type, and a number must be a
/// whole number in range for the Swift type it becomes. A refusal is a
/// `bridge` error naming `argument.field`, never the value.
///
/// The tokens area's own reader (the shared `DashSdkObject` keeps its fields
/// private): it adds the booleans, small integers, lists and nested objects
/// this area's arguments have.
struct DashSdkTokensArgs {
    let name: String
    private let fields: NSDictionary

    init(name: String, fields: NSDictionary) {
        self.name = name
        self.fields = fields
    }

    /// The object argument `name`.
    static func of(_ value: Any?, _ name: String) throws -> DashSdkTokensArgs {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let fields = given as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        return DashSdkTokensArgs(name: name, fields: fields)
    }

    private func path(_ key: String) -> String {
        "\(name).\(key)"
    }

    private func field(_ key: String) -> Any? {
        fields[key]
    }

    /// Whether `key` is in the object at all, `null` included. React Native
    /// drops a field whose value is `undefined`; on iOS it drops a `null`
    /// field too unless the host turns on
    /// `enableModuleArgumentNSNullConversionIOS`, so a `null` field arrives
    /// as `NSNull` or named in `$nullFields` (see `DashSdkArguments.has`).
    private func has(_ key: String) -> Bool {
        DashSdkArguments.has(fields, key)
    }

    // MARK: Strings and numbers

    func string(_ key: String) throws -> String {
        try DashSdkArguments.string(field(key), path(key))
    }

    func optionalString(_ key: String) throws -> String? {
        try DashSdkArguments.optionalString(field(key), path(key))
    }

    func number(_ key: String) throws -> UInt32 {
        try DashSdkArguments.number(field(key), path(key))
    }

    func optionalNumber(_ key: String) throws -> UInt32? {
        try DashSdkArguments.optionalNumber(field(key), path(key))
    }

    /// A number the Swift SDK takes as `UInt16`: a token or group position, a page size.
    func uint16(_ key: String) throws -> UInt16 {
        try DashSdkTokensMarshal.uint16(try number(key), path(key))
    }

    func optionalUInt16(_ key: String) throws -> UInt16? {
        try optionalNumber(key).map { try DashSdkTokensMarshal.uint16($0, path(key)) }
    }

    /// A number the Swift SDK takes as `UInt8`.
    func uint8(_ key: String) throws -> UInt8 {
        let value = try number(key)
        guard let small = UInt8(exactly: value) else {
            throw DashSdkBridgeError("\(path(key)) must be an integer from 0 to \(UInt8.max)")
        }
        return small
    }

    func bool(_ key: String) throws -> Bool {
        guard let value = try optionalBool(key) else {
            throw DashSdkBridgeError("\(path(key)) is required")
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

    /// An unsigned 64-bit integer as a decimal string.
    func uint64(_ key: String) throws -> UInt64 {
        try DashSdkArguments.uint64(try string(key), path(key))
    }

    func optionalUInt64(_ key: String) throws -> UInt64? {
        try optionalString(key).map { try DashSdkArguments.uint64($0, path(key)) }
    }

    /// A field that must be present and may be `null`: an unsigned 64-bit
    /// decimal string, or `nil` for `null`. A missing field is refused
    /// rather than read as `null`, as `null` changes something (it removes
    /// a cap). A `null` field arrives as `NSNull` or named in `$nullFields`
    /// (see `has`), and then reads as `nil`. Only an object the call names
    /// in `src/internal/null-fields.ts` carries that list (`tokenUpdateConfig`'s
    /// `change`, each `executeBatch` item): a nullable field anywhere else
    /// needs its call to name its object there too.
    func nullableUInt64(_ key: String) throws -> UInt64? {
        guard has(key) else { throw DashSdkBridgeError("\(path(key)) is required (null to remove)") }
        return try optionalUInt64(key)
    }

    /// A present position, or `nil` for `null` (see `nullableUInt64`).
    func nullableUInt16(_ key: String) throws -> UInt16? {
        guard has(key) else { throw DashSdkBridgeError("\(path(key)) is required (null to remove)") }
        return try optionalUInt16(key)
    }

    // MARK: Bytes

    /// A required 32-byte id, as hex.
    func id(_ key: String) throws -> Data {
        try DashSdkArguments.id(try string(key), path(key))
    }

    func optionalId(_ key: String) throws -> Data? {
        try optionalString(key).map { try DashSdkArguments.id($0, path(key)) }
    }

    /// A present 32-byte id, or `nil` for `null` (see `nullableUInt64`).
    func nullableId(_ key: String) throws -> Data? {
        guard has(key) else { throw DashSdkBridgeError("\(path(key)) is required (null to remove)") }
        return try optionalId(key)
    }

    /// Hex of any length.
    func bytes(_ key: String) throws -> Data {
        try DashSdkArguments.bytes(try string(key), path(key))
    }

    /// A list of 32-byte ids, as hex.
    func idList(_ key: String) throws -> [Data] {
        try DashSdkTokensArgs.idList(field(key), path(key))
    }

    func optionalIdList(_ key: String) throws -> [Data]? {
        guard DashSdkArguments.given(field(key)) != nil else { return nil }
        return try idList(key)
    }

    // MARK: Objects

    func object(_ key: String) throws -> DashSdkTokensArgs {
        try DashSdkTokensArgs.of(field(key), path(key))
    }

    func optionalObject(_ key: String) throws -> DashSdkTokensArgs? {
        guard DashSdkArguments.given(field(key)) != nil else { return nil }
        return try object(key)
    }

    /// A present object, or `nil` for `null` (see `nullableUInt64`): a
    /// batch item's `pricing`, whose `null` stops direct purchases.
    func nullableObject(_ key: String) throws -> DashSdkTokensArgs? {
        guard has(key) else { throw DashSdkBridgeError("\(path(key)) is required (null for none)") }
        return try optionalObject(key)
    }

    /// A list of objects.
    func objects(_ key: String) throws -> [DashSdkTokensArgs] {
        guard let given = DashSdkArguments.given(field(key)) else {
            throw DashSdkBridgeError("\(path(key)) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(path(key)) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkTokensArgs.of(element, "\(path(key))[\(index)]")
        }
    }

    /// The object's own entries, keyed by text, each value read as an object
    /// (`conventions.localizations`) or a string (`balances`).
    func entries(_ key: String) throws -> [(key: String, value: Any)] {
        guard let given = DashSdkArguments.given(field(key)) else {
            throw DashSdkBridgeError("\(path(key)) is required")
        }
        guard let map = given as? NSDictionary else {
            throw DashSdkBridgeError("\(path(key)) must be an object")
        }
        return try map.map { entry in
            guard let text = entry.key as? String else {
                throw DashSdkBridgeError("\(path(key)) has a key that is not a string")
            }
            return (key: text, value: entry.value)
        }
    }

    // MARK: Top-level arguments

    /// A top-level list argument of 32-byte ids, as hex.
    static func idList(_ value: Any?, _ name: String) throws -> [Data] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkArguments.id(try DashSdkArguments.string(element, "\(name)[\(index)]"), "\(name)[\(index)]")
        }
    }
}

/// Converts the tokens area's arguments into the Swift SDK's types and its
/// results into the plain shapes of `src/tokens.ts`: ids as hex, 64-bit
/// quantities as decimal strings, dates as milliseconds since the Unix epoch
/// in decimal. A tag this version does not know is refused with a `bridge`
/// error before any SDK call; nothing else is checked here.
enum DashSdkTokensMarshal {
    // MARK: - Input

    static func uint16(_ value: UInt32, _ name: String) throws -> UInt16 {
        guard let small = UInt16(exactly: value) else {
            throw DashSdkBridgeError("\(name) must be an integer from 0 to \(UInt16.max)")
        }
        return small
    }

    /// The base58 text the Swift SDK's query calls take for a 32-byte id.
    static func base58(_ id: Data) -> String {
        id.toBase58String()
    }

    /// `TokenGroupActionMode`.
    static func groupAction(_ mode: DashSdkTokensArgs) throws -> GroupActionMode {
        switch try mode.string("kind") {
        case "none":
            return .none
        case "propose":
            return .propose(position: try mode.uint16("position"))
        case "signExisting":
            return .signExisting(
                position: try mode.uint16("position"),
                actionId: try mode.id("actionId"),
                actionIsProposer: try mode.bool("actionIsProposer"))
        default:
            throw DashSdkBridgeError("\(mode.name).kind must be \"none\", \"propose\" or \"signExisting\"")
        }
    }

    /// The `groupAction` field of an action's arguments. Omitted, it is the
    /// Swift SDK's own default for the parameter, `.none`.
    static func optionalGroupAction(_ args: DashSdkTokensArgs) throws -> GroupActionMode {
        try args.optionalObject("groupAction").map(groupAction) ?? .none
    }

    /// `TokenDistributionType`.
    static func distributionType(_ text: String, _ name: String) throws -> TokenDistributionType {
        switch text {
        case "preProgrammed": return .preProgrammed
        case "perpetual": return .perpetual
        case "oncePerIdentity": return .oncePerIdentity
        default:
            throw DashSdkBridgeError("\(name) must be \"preProgrammed\", \"perpetual\" or \"oncePerIdentity\"")
        }
    }

    /// `TokenGroupActionStatus`, by its raw value (the enum is not
    /// `Sendable`, so the raw value crosses into the SDK call): `active` is
    /// the SDK's `.pending`.
    static func walletGroupStatusRaw(_ text: String, _ name: String) throws -> UInt8 {
        switch text {
        case "active": return TokenGroupActionStatus.pending.rawValue
        case "closed": return TokenGroupActionStatus.closed.rawValue
        default: throw DashSdkBridgeError("\(name) must be \"active\" or \"closed\"")
        }
    }

    static func walletGroupStatus(_ raw: UInt8) throws -> TokenGroupActionStatus {
        guard let status = TokenGroupActionStatus(rawValue: raw) else {
            throw DashSdkBridgeError("unknown group action status \(raw)")
        }
        return status
    }

    /// The status text `SDK.getGroupActions` and `getGroupActionSigners` take.
    static func queryGroupStatus(_ text: String, _ name: String) throws -> String {
        switch text {
        case "active": return "ACTIVE"
        case "closed": return "CLOSED"
        default: throw DashSdkBridgeError("\(name) must be \"active\" or \"closed\"")
        }
    }

    /// A case of a Swift enum named by its case name (`TokenHistoryKind`,
    /// `TokenConfigRuleItem`, ...).
    static func namedCase<T: CaseIterable>(_ text: String, _ name: String, of type: T.Type) throws -> T {
        guard let found = T.allCases.first(where: { "\($0)" == text }) else {
            let names = T.allCases.map { "\"\($0)\"" }.joined(separator: ", ")
            throw DashSdkBridgeError("\(name) must be one of \(names)")
        }
        return found
    }

    /// `TokenPriceTier`.
    static func priceTier(_ tier: DashSdkTokensArgs) throws -> TokenPriceTier {
        TokenPriceTier(minimumAmount: try tier.uint64("minimumAmount"), pricePerToken: try tier.uint64("pricePerToken"))
    }

    /// `TokenActionTakers`.
    static func actionTakers(_ takers: DashSdkTokensArgs) throws -> TokenActionTakers {
        switch try takers.string("kind") {
        case "noOne": return .noOne
        case "contractOwner": return .contractOwner
        case "mainGroup": return .mainGroup
        case "identity": return .identity(try takers.id("identityId"))
        case "group": return .group(position: try takers.uint16("position"))
        default:
            throw DashSdkBridgeError(
                "\(takers.name).kind must be \"noOne\", \"contractOwner\", \"mainGroup\", \"identity\" or \"group\"")
        }
    }

    /// `TokenConfigChange`.
    static func configChange(_ change: DashSdkTokensArgs) throws -> TokenConfigChange {
        switch try change.string("kind") {
        case "maxSupply":
            return .maxSupply(newValue: try change.nullableUInt64("maxSupply"))
        case "marketplaceTradeMode":
            let text = try change.string("tradeMode")
            guard let mode = TokenTradeMode(rawValue: text) else {
                throw DashSdkBridgeError("\(change.name).tradeMode must be \"Tradeable\" or \"NotTradeable\"")
            }
            return .marketplaceTradeMode(mode)
        case "newTokensDestinationIdentity":
            return .newTokensDestinationIdentity(try change.nullableId("identityId"))
        case "mintingAllowChoosingDestination":
            return .mintingAllowChoosingDestination(try change.bool("allow"))
        case "mainControlGroup":
            return .mainControlGroup(position: try change.nullableUInt16("position"))
        case "minimumPoolNotesForOutgoing":
            return .minimumPoolNotesForOutgoing(try change.uint64("minimumPoolNotes"))
        case "actionTakers":
            let item = try namedCase(try change.string("item"), "\(change.name).item", of: TokenConfigRuleItem.self)
            return .actionTakers(item, try actionTakers(try change.object("takers")))
        case "conventions":
            var localizations: [String: TokenNameLocalization] = [:]
            for entry in try change.entries("localizations") {
                let localization = try DashSdkTokensArgs.of(entry.value, "\(change.name).localizations.\(entry.key)")
                localizations[entry.key] = TokenNameLocalization(
                    shouldCapitalize: try localization.bool("shouldCapitalize"),
                    singularForm: try localization.string("singularForm"),
                    pluralForm: try localization.string("pluralForm"))
            }
            return .conventions(TokenConventions(localizations: localizations, decimals: try change.uint8("decimals")))
        default:
            throw DashSdkBridgeError(
                "\(change.name).kind must be \"maxSupply\", \"marketplaceTradeMode\", "
                    + "\"newTokensDestinationIdentity\", \"mintingAllowChoosingDestination\", "
                    + "\"mainControlGroup\", \"minimumPoolNotesForOutgoing\", \"actionTakers\" or \"conventions\"")
        }
    }

    /// `TokenBalances` back into the map the Swift SDK's persist call takes.
    static func balancesInput(_ args: DashSdkTokensArgs, _ key: String) throws -> [Data: UInt64] {
        var balances: [Data: UInt64] = [:]
        for entry in try args.entries(key) {
            let name = "\(args.name).\(key).\(entry.key)"
            let identity = try DashSdkArguments.id(entry.key, "\(args.name).\(key) key")
            balances[identity] = try DashSdkArguments.uint64(try DashSdkArguments.string(entry.value, name), name)
        }
        return balances
    }

    // MARK: - Output

    static func hex(_ data: Data) -> String {
        DashSdkMarshal.hex(data)
    }

    static func decimal(_ value: UInt64) -> String {
        String(value)
    }

    static func orNull(_ value: Any?) -> Any {
        value ?? NSNull()
    }

    /// Milliseconds since the Unix epoch, in decimal.
    static func millis(_ date: Date) -> String {
        String(Int64((date.timeIntervalSince1970 * 1000).rounded(.down)))
    }

    /// The SDK's JSON value (a dictionary or an array of them) as JSON text
    /// with sorted keys.
    static func jsonText(_ value: Any) throws -> String {
        guard JSONSerialization.isValidJSONObject(value) else {
            throw DashSdkBridgeError("the Swift SDK's answer cannot be written as JSON")
        }
        let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self)
    }

    /// A `[String: UInt64]` answer as JSON text, each number written exactly.
    static func jsonText(_ balances: [String: UInt64]) throws -> String {
        try jsonText(balances.mapValues { NSNumber(value: $0) } as [String: Any])
    }

    /// `TokenBalances`: the proved balances a token action returned.
    static func balances(_ balances: [Data: UInt64]) -> [String: Any] {
        var out: [String: Any] = [:]
        for (identity, amount) in balances {
            out[hex(identity)] = decimal(amount)
        }
        return out
    }

    static func syncRow(_ row: IdentityTokenSyncRow) -> [String: Any] {
        [
            "identityId": hex(row.identityId),
            "tokenId": hex(row.tokenId),
            "contractId": hex(row.contractId),
            "balance": decimal(row.balance),
            "identityContractNonce": decimal(row.identityContractNonce),
        ]
    }

    static func syncSnapshot(_ snapshot: IdentityTokenSyncSnapshot) -> [String: Any] {
        [
            "rows": snapshot.rows.map(syncRow),
            "lastSyncUnixSeconds": decimal(snapshot.lastSyncUnixSeconds),
        ]
    }

    /// `StoredToken`: one `PersistentToken` row, read through its public members.
    static func storedToken(_ row: PersistentToken) -> [String: Any] {
        [
            "rowId": hex(row.id),
            "contractId": hex(row.contractId),
            "position": NSNumber(value: row.position),
            "name": row.name,
            "description": orNull(row.tokenDescription),
            "baseSupply": row.baseSupply,
            "maxSupply": orNull(row.maxSupply),
            "decimals": NSNumber(value: row.decimals),
            "isPaused": row.isPaused,
            "tradeMode": row.tradeMode.rawValue,
            "mainControlGroupPosition": orNull(row.mainControlGroupPosition.map { NSNumber(value: $0) }),
            "newTokensDestinationIdentity": orNull(row.newTokensDestinationIdentity.map(hex)),
            "mintingAllowChoosingDestination": row.mintingAllowChoosingDestination,
            "allowTransferToFrozenBalance": row.allowTransferToFrozenBalance,
            "keepsTransferHistory": row.keepsTransferHistory,
            "keepsFreezingHistory": row.keepsFreezingHistory,
            "keepsMintingHistory": row.keepsMintingHistory,
            "keepsBurningHistory": row.keepsBurningHistory,
            "keepsDirectPricingHistory": row.keepsDirectPricingHistory,
            "keepsDirectPurchaseHistory": row.keepsDirectPurchaseHistory,
            "canManuallyMint": row.canManuallyMint,
            "canManuallyBurn": row.canManuallyBurn,
            "canFreeze": row.canFreeze,
            "canUnfreeze": row.canUnfreeze,
            "canDestroyFrozenFunds": row.canDestroyFrozenFunds,
            "hasEmergencyActions": row.hasEmergencyActions,
            "canChangeMaxSupply": row.canChangeMaxSupply,
            "canChangeConventions": row.canChangeConventions,
            "canChangeTradeMode": row.canChangeTradeMode,
            "hasDistribution": row.hasDistribution,
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedAtMs": millis(row.lastUpdatedAt),
        ]
    }

    /// `StoredTokenBalance`: one `PersistentTokenBalance` row.
    static func storedBalance(_ row: PersistentTokenBalance) -> [String: Any] {
        [
            "tokenId": row.tokenId,
            "identityId": hex(row.identityId),
            "balance": decimal(row.unsignedBalance),
            "frozen": row.frozen,
            "tokenName": orNull(row.tokenName),
            "tokenSymbol": orNull(row.tokenSymbol),
            "tokenDecimals": orNull(row.tokenDecimals.map { NSNumber(value: $0) }),
            "tokenRowId": orNull(row.token.map { hex($0.id) }),
            "lastUpdatedMs": millis(row.lastUpdated),
            "lastSyncedAtMs": orNull(row.lastSyncedAt.map(millis)),
        ]
    }

    /// `StoredTokenHistoryEvent`: one `PersistentTokenHistoryEvent` row.
    static func storedHistoryEvent(_ row: PersistentTokenHistoryEvent) -> [String: Any] {
        [
            "id": row.id.uuidString,
            "eventType": row.eventType,
            "transactionId": orNull(row.transactionId.map(hex)),
            "blockHeight": orNull(row.blockHeight.map { String($0) }),
            "coreBlockHeight": orNull(row.coreBlockHeight.map { String($0) }),
            "fromIdentity": orNull(row.fromIdentity.map(hex)),
            "toIdentity": orNull(row.toIdentity.map(hex)),
            "performedByIdentity": hex(row.performedByIdentity),
            "amount": orNull(row.amount),
            "balanceBefore": orNull(row.balanceBefore),
            "balanceAfter": orNull(row.balanceAfter),
            "eventDescription": orNull(row.eventDescription),
            "eventTimestampMs": millis(row.eventTimestamp),
            "createdAtMs": millis(row.createdAt),
        ]
    }

    /// `TokenConfigUpdateOutcome`.
    static func configOutcome(_ outcome: TokenConfigUpdateOutcome) -> [String: Any] {
        switch outcome {
        case .pending:
            return ["kind": "pending"]
        case .applied(let contractJSON, let serialization):
            return [
                "kind": "applied",
                "contractJson": String(decoding: contractJSON, as: UTF8.self),
                "serialization": orNull(serialization.map(hex)),
            ]
        case .appliedNotRefreshed(let minimumVersion, let reason):
            return ["kind": "appliedNotRefreshed", "minimumVersion": NSNumber(value: minimumVersion), "reason": reason]
        }
    }

    /// The `type` of a `TokenGroupAction`, as Rust names it.
    static func groupActionType(_ type: TokenGroupActionType) -> String {
        switch type {
        case .mint: return "mint"
        case .burn: return "burn"
        case .freeze: return "freeze"
        case .unfreeze: return "unfreeze"
        case .destroyFrozenFunds: return "destroyFrozenFunds"
        case .pause: return "pause"
        case .resume: return "resume"
        case .setPrice: return "setPrice"
        case .directPurchase: return "directPurchase"
        case .configUpdate: return "configUpdate"
        case .other(let name): return name
        }
    }

    /// `TokenGroupActionParams`: the fields the action's type has.
    static func groupActionParams(_ params: TokenGroupActionParams) -> [String: Any] {
        switch params {
        case .mint(let amount, let recipient, let note):
            return ["amount": decimal(amount), "recipient": hex(recipient), "publicNote": orNull(note)]
        case .burn(let amount, let burnFrom, let note):
            return ["amount": decimal(amount), "burnFrom": hex(burnFrom), "publicNote": orNull(note)]
        case .freeze(let target, let note), .unfreeze(let target, let note):
            return ["target": hex(target), "publicNote": orNull(note)]
        case .destroyFrozenFunds(let target, let amount, let note):
            return ["target": hex(target), "amount": decimal(amount), "publicNote": orNull(note)]
        case .pause(let note), .resume(let note):
            return ["publicNote": orNull(note)]
        case .setPrice(let price, let note):
            return ["pricePerToken": orNull(price.map(decimal)), "publicNote": orNull(note)]
        case .directPurchase(let amount, let totalCost):
            return ["amount": decimal(amount), "totalCost": decimal(totalCost)]
        case .configUpdate(let proposal):
            return [
                "description": proposal.description,
                "proposedChange": orNull(proposal.change.map {
                    ["ffiTag": NSNumber(value: $0.ffiTag), "payloadJson": $0.payloadJSON] as [String: Any]
                }),
                "publicNote": orNull(proposal.publicNote),
            ]
        case .other:
            return [:]
        }
    }

    /// `TokenGroupAction`.
    static func groupAction(_ action: TokenGroupAction) -> [String: Any] {
        [
            "actionId": hex(action.actionId),
            "type": groupActionType(action.type),
            "proposer": hex(action.proposer),
            "tokenContractPosition": NSNumber(value: action.tokenContractPosition),
            "closed": action.closed,
            "params": groupActionParams(action.params),
        ]
    }

    /// `TokenGroupActionSigner`.
    static func groupActionSigner(_ signer: TokenGroupActionSigner) -> [String: Any] {
        ["identityId": hex(signer.identityId), "power": NSNumber(value: signer.power)]
    }

    static func priceTierOutput(_ tier: TokenPriceTier) -> [String: Any] {
        ["minimumAmount": decimal(tier.minimumAmount), "pricePerToken": decimal(tier.pricePerToken)]
    }

    static func priceSchedule(_ schedule: TokenHistoryPriceSchedule) -> [String: Any] {
        switch schedule {
        case .singlePrice(let price):
            return ["kind": "singlePrice", "price": decimal(price)]
        case .setPrices(let tiers):
            return ["kind": "setPrices", "tiers": tiers.map(priceTierOutput)]
        }
    }

    static func distributionName(_ distribution: TokenHistoryClaimDistribution) -> String {
        distribution.rawValue
    }

    /// `TokenHistoryEvent`.
    static func historyEvent(_ event: TokenHistoryEvent) -> [String: Any] {
        switch event {
        case .mint(let amount, let recipientId, let note):
            return ["kind": "mint", "amount": decimal(amount), "recipientId": hex(recipientId), "note": orNull(note)]
        case .burn(let amount, let burnFromId, let note):
            return ["kind": "burn", "amount": decimal(amount), "burnFromId": hex(burnFromId), "note": orNull(note)]
        case .transfer(let amount, let recipientId, let publicNote, let shared, let personal):
            return [
                "kind": "transfer",
                "amount": decimal(amount),
                "recipientId": hex(recipientId),
                "publicNote": orNull(publicNote),
                "sharedEncryptedNote": orNull(shared.map {
                    [
                        "senderKeyIndex": NSNumber(value: $0.senderKeyIndex),
                        "recipientKeyIndex": NSNumber(value: $0.recipientKeyIndex),
                        "data": hex($0.data),
                    ] as [String: Any]
                }),
                "personalEncryptedNote": orNull(personal.map {
                    [
                        "rootEncryptionKeyIndex": NSNumber(value: $0.rootEncryptionKeyIndex),
                        "derivationEncryptionKeyIndex": NSNumber(value: $0.derivationEncryptionKeyIndex),
                        "data": hex($0.data),
                    ] as [String: Any]
                }),
            ]
        case .claim(let amount, let recipientId, let distribution, let recipientKind, let note):
            return [
                "kind": "claim",
                "amount": decimal(amount),
                "recipientId": hex(recipientId),
                "distribution": distributionName(distribution),
                "recipientKind": recipientKind.rawValue,
                "note": orNull(note),
            ]
        case .directPricing(let schedule, let note):
            return ["kind": "directPricing", "priceSchedule": orNull(schedule.map(priceSchedule)), "note": orNull(note)]
        case .directPurchase(let amount, let totalCost):
            return ["kind": "directPurchase", "amount": decimal(amount), "totalCost": decimal(totalCost)]
        case .freeze(let frozenIdentityId, let note):
            return ["kind": "freeze", "frozenIdentityId": hex(frozenIdentityId), "note": orNull(note)]
        case .unfreeze(let frozenIdentityId, let note):
            return ["kind": "unfreeze", "frozenIdentityId": hex(frozenIdentityId), "note": orNull(note)]
        case .destroyFrozenFunds(let frozenIdentityId, let amount, let note):
            return [
                "kind": "destroyFrozenFunds",
                "frozenIdentityId": hex(frozenIdentityId),
                "amount": decimal(amount),
                "note": orNull(note),
            ]
        case .emergencyAction(let action, let note):
            return ["kind": "emergencyAction", "action": "\(action)", "note": orNull(note)]
        case .configUpdate(let changeItemType, let description, let note):
            return [
                "kind": "configUpdate",
                "changeItemType": NSNumber(value: changeItemType),
                "description": description,
                "note": orNull(note),
            ]
        }
    }

    /// `TokenHistoryPage`.
    static func historyPage(_ page: TokenHistoryPage) -> [String: Any] {
        [
            "entries": page.entries.map { entry -> [String: Any] in
                [
                    "documentId": hex(entry.documentId),
                    "actorId": hex(entry.actorId),
                    "createdAtMs": decimal(entry.createdAtMs),
                    "blockHeight": decimal(entry.blockHeight),
                    "event": historyEvent(entry.event),
                ]
            },
            "nextStartAfter": orNull(page.nextStartAfter.map(hex)),
        ]
    }

    /// An id the Swift SDK returned as base58 text, as hex.
    static func hexOfBase58(_ text: Any?, _ name: String) throws -> String {
        guard let string = text as? String, let id = Data.identifier(fromBase58: string) else {
            throw DashSdkBridgeError("\(name) in the Swift SDK's answer is not base58 text")
        }
        return hex(id)
    }

    /// `ContractGroupInfo`, from the dictionary `SDK.getContractGroupInfo` returns.
    static func contractGroupInfo(_ info: [String: Any]) throws -> [String: Any] {
        let admins = info["adminIds"] as? [Any] ?? []
        return [
            "ownerId": try hexOfBase58(info["ownerId"], "ownerId"),
            "adminIds": try admins.enumerated().map { index, admin in try hexOfBase58(admin, "adminIds[\(index)]") },
            "name": orNull(info["name"] as? String),
            "description": orNull(info["description"] as? String),
        ]
    }
}

