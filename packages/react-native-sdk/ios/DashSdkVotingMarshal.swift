import CoreFoundation
import Foundation

/// One object argument of the voting calls (`src/voting.ts`), read field by
/// field: the reads of `DashSdkObject` plus the ones only this area needs
/// (booleans, string lists, nested objects and base58 ids). A refusal is a
/// `bridge` error naming the argument and field (`args.orderAscending`),
/// never the value.
struct DashSdkVotingObject {
    let name: String
    private let fields: NSDictionary

    /// The object argument `value`, named `name` in refusals.
    static func of(_ value: Any?, _ name: String) throws -> DashSdkVotingObject {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let fields = given as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        return DashSdkVotingObject(name: name, fields: fields)
    }

    private init(name: String, fields: NSDictionary) {
        self.name = name
        self.fields = fields
    }

    private func field(_ key: String) -> Any? {
        fields[key]
    }

    private func path(_ key: String) -> String {
        "\(name).\(key)"
    }

    /// Whether the field is given: present and not `null`.
    func has(_ key: String) -> Bool {
        DashSdkArguments.given(field(key)) != nil
    }

    func string(_ key: String) throws -> String {
        try DashSdkArguments.string(field(key), path(key))
    }

    func optionalString(_ key: String) throws -> String? {
        try DashSdkArguments.optionalString(field(key), path(key))
    }

    /// A number the Swift SDK takes as `UInt32`.
    func optionalNumber(_ key: String) throws -> UInt32? {
        try DashSdkArguments.optionalNumber(field(key), path(key))
    }

    /// Refuses an `offset` above 0, which the types do not have: Platform can
    /// not prove a page with one. Ignoring it would give a JavaScript caller
    /// that pages with it the first page again. `instead` says how to page.
    func refuseOffset(_ instead: String) throws {
        if let offset = try optionalNumber("offset"), offset > 0 {
            throw DashSdkBridgeError("\(path("offset")) is not supported; \(instead)")
        }
    }

    /// An unsigned 64-bit integer, as a decimal string.
    func uint64(_ key: String) throws -> UInt64 {
        try DashSdkArguments.uint64(string(key), path(key))
    }

    func optionalUInt64(_ key: String) throws -> UInt64? {
        try optionalString(key).map { try DashSdkArguments.uint64($0, path(key)) }
    }

    /// A number that must fit a `UInt8` (a percentage).
    func uint8(_ key: String) throws -> UInt8 {
        let value = try DashSdkArguments.number(field(key), path(key))
        guard let small = UInt8(exactly: value) else {
            throw DashSdkBridgeError("\(path(key)) must be an integer from 0 to \(UInt8.max)")
        }
        return small
    }

    func boolean(_ key: String) throws -> Bool {
        guard let given = DashSdkArguments.given(field(key)) else {
            throw DashSdkBridgeError("\(path(key)) is required")
        }
        // JavaScript booleans arrive as `NSNumber`s of the boolean type.
        guard let number = given as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(path(key)) must be a boolean")
        }
        return number.boolValue
    }

    /// An array whose elements are all strings.
    func strings(_ key: String) throws -> [String] {
        guard let list = try optionalStrings(key) else {
            throw DashSdkBridgeError("\(path(key)) is required")
        }
        return list
    }

    func optionalStrings(_ key: String) throws -> [String]? {
        guard let given = DashSdkArguments.given(field(key)) else { return nil }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(path(key)) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkArguments.string(element, "\(path(key))[\(index)]")
        }
    }

    func object(_ key: String) throws -> DashSdkVotingObject {
        try DashSdkVotingObject.of(field(key), path(key))
    }

    func optionalObject(_ key: String) throws -> DashSdkVotingObject? {
        has(key) ? try object(key) : nil
    }

    /// Hex of exactly `length` bytes.
    func bytes(_ key: String, length: Int) throws -> Data {
        try DashSdkArguments.bytes(string(key), length: length, path(key))
    }

    /// A 32-byte id written in base58, as the SDKs write the ids of votes and
    /// proposals, for an SDK call that takes its bytes.
    func base58Id(_ key: String) throws -> Data {
        try DashSdkVotingMarshal.base58Id(string(key), path(key))
    }
}

/// Converts the voting area's arguments into the Swift SDK's types and its
/// results into the plain shapes of `src/NativeDashSdkVoting.ts`: bytes as
/// lowercase hex, 64-bit quantities as decimal strings, base58 ids as the
/// SDK writes them. A tag this version does not know is refused with a
/// `bridge` error before any SDK call; nothing else is checked.
enum DashSdkVotingMarshal {
    /// A pro_tx_hash.
    static let proTxHashLength = 32
    /// A masternode voting address: the hash160 of the voting public key.
    static let votingAddressLength = 20

    // MARK: - Input

    /// A 32-byte id written in base58.
    static func base58Id(_ text: String, _ name: String) throws -> Data {
        guard let bytes = Data.identifier(fromBase58: text), bytes.count == DashSdkArguments.idLength else {
            throw DashSdkBridgeError("\(name) must be a 32-byte id in base58")
        }
        return bytes
    }

    /// The date `milliseconds` after the Unix epoch, for an SDK call that
    /// takes a `Date` and reads it back as whole milliseconds rounded down:
    /// half a millisecond in, so that reading gives exactly `milliseconds`.
    static func date(milliseconds: UInt64) -> Date {
        Date(timeIntervalSince1970: (Double(milliseconds) + 0.5) / 1000)
    }

    static func yesNoChoice(_ text: String, _ name: String) throws -> YesNoAbstainVoteChoice {
        guard let choice = YesNoAbstainVoteChoice(rawValue: text) else {
            throw DashSdkBridgeError("\(name) must be \"yes\", \"no\" or \"abstain\"")
        }
        return choice
    }

    static func multipleChoiceVote(_ choice: DashSdkVotingObject) throws -> MultipleChoiceVoteChoice {
        switch try choice.string("kind") {
        case "choice": return .choice(id: try choice.string("choiceId"))
        case "noneOfTheChoices": return .noneOfTheChoices
        case "abstain": return .abstain
        default:
            throw DashSdkBridgeError("\(choice.name).kind must be \"choice\", \"noneOfTheChoices\" or \"abstain\"")
        }
    }

    static func contestedChoice(_ choice: DashSdkVotingObject) throws -> ContestedResourceVoteChoice {
        switch try choice.string("kind") {
        case "towardsIdentity": return .towardsIdentity(try choice.string("identityId"))
        case "abstain": return .abstain
        case "lock": return .lock
        default:
            throw DashSdkBridgeError("\(choice.name).kind must be \"towardsIdentity\", \"abstain\" or \"lock\"")
        }
    }

    static func descriptionDocument(_ document: DashSdkVotingObject) throws -> DescriptionDocumentParams {
        DescriptionDocumentParams(
            id: try document.base58Id("id"),
            contractId: try document.base58Id("contractId"),
            documentType: try document.string("documentType"))
    }

    /// A `ProposalFieldChange` field; omitted, the field is kept.
    static func change<Value>(
        _ object: DashSdkVotingObject,
        _ key: String,
        _ value: (DashSdkVotingObject) throws -> Value
    ) throws -> MultipleChoiceProposalEdit.Change<Value> {
        guard let change = try object.optionalObject(key) else { return .keep }
        switch try change.string("kind") {
        case "keep": return .keep
        case "set": return .set(try value(change))
        case "remove": return .remove
        default:
            throw DashSdkBridgeError("\(change.name).kind must be \"keep\", \"set\" or \"remove\"")
        }
    }

    /// The url change of a decision proposal edit; omitted, the url is kept.
    static func urlChange(_ object: DashSdkVotingObject) throws -> DecisionProposalEdit.URLChange {
        switch try change(object, "url", { try $0.string("value") }) {
        case .keep: return .keep
        case .set(let url): return .set(url)
        case .remove: return .remove
        }
    }

    static func keyType(_ text: String, _ name: String) throws -> SpecialKeyType {
        guard let type = SpecialKeyType(rawValue: text) else {
            throw DashSdkBridgeError("\(name) must be \"voting\", \"owner\" or \"payout\"")
        }
        return type
    }

    /// The identity type of a stored masternode row: `IdentityType`'s
    /// masternode or evonode, named in lowercase as the spec writes them.
    static func masternodeIdentityType(_ text: String, _ name: String) throws -> IdentityType {
        switch text {
        case "masternode": return .masternode
        case "evonode": return .evonode
        default: throw DashSdkBridgeError("\(name) must be \"masternode\" or \"evonode\"")
        }
    }

    /// `ContestedResourcePoll`, the vote poll of a contested resource.
    static func poll(_ args: DashSdkVotingObject) throws -> (
        contractId: String, documentType: String, indexName: String, indexValues: [String]
    ) {
        (contractId: try args.string("dataContractId"),
         documentType: try args.string("documentTypeName"),
         indexName: try args.string("indexName"),
         indexValues: try args.strings("indexValues"))
    }

    /// `MasternodeVoter`: the identity whose stored voting key signs, and the
    /// masternode's pro_tx_hash.
    static func voter(_ voter: DashSdkVotingObject) throws -> (identityId: Data, proTxHash: Data) {
        (identityId: try voter.bytes("identityId", length: DashSdkArguments.idLength),
         proTxHash: try voter.bytes("proTxHash", length: proTxHashLength))
    }

    // MARK: - Output

    private static func hex(_ data: Data) -> String {
        DashSdkMarshal.hex(data)
    }

    private static func decimal(_ value: UInt64) -> String {
        DashSdkMarshal.decimal(value)
    }

    private static func orNull(_ value: Any?) -> Any {
        DashSdkMarshal.orNull(value)
    }

    /// Whole milliseconds since the Unix epoch of a date the SDK made from
    /// whole milliseconds, as a decimal string; to the nearest one, which
    /// recovers them exactly.
    static func milliseconds(_ date: Date) -> String {
        let milliseconds = (date.timeIntervalSince1970 * 1000).rounded()
        return decimal(UInt64(exactly: milliseconds) ?? 0)
    }

    static func emergencySwitches(_ snapshot: EmergencySwitchSnapshot) -> [String: Any] {
        [
            "protocolVersion": NSNumber(value: snapshot.protocolVersion),
            "blockHeight": decimal(snapshot.blockHeight),
            "blockTimeMs": decimal(snapshot.blockTimeMs),
            "switches": snapshot.switches.map { status -> [String: Any] in
                [
                    "emergencySwitch": status.emergencySwitch,
                    "id": NSNumber(value: status.id),
                    "flippedEvonodes": NSNumber(value: status.flippedEvonodes),
                    "totalEvonodes": NSNumber(value: status.totalEvonodes),
                    "pauseTiersFired": NSNumber(value: status.pauseTiersFired),
                    "pausedUntilMs": orNull(status.pausedUntilMs.map(decimal)),
                    "paused": status.paused,
                    "offSinceMs": orNull(status.offSinceMs.map(decimal)),
                    "off": status.off,
                ]
            },
        ]
    }

    static func decisionProposal(_ proposal: DecisionProposal) -> [String: Any] {
        [
            "id": proposal.id,
            "ownerId": proposal.ownerId,
            "revision": orNull(proposal.revision.map(decimal)),
            "createdAtMs": orNull(proposal.createdAtMs.map(decimal)),
            "updatedAtMs": orNull(proposal.updatedAtMs.map(decimal)),
            "title": proposal.title,
            "description": proposal.description,
            "url": orNull(proposal.url),
            "passPercent": NSNumber(value: proposal.passPercent),
            "minimumTurnoutPercent": NSNumber(value: proposal.minimumTurnoutPercent),
            "endDateMs": decimal(proposal.endDateMs),
        ]
    }

    static func block(_ block: PlatformBlockInfo) -> [String: Any] {
        [
            "height": decimal(block.height),
            "coreHeight": NSNumber(value: block.coreHeight),
            "timeMs": decimal(block.timeMs),
            "epoch": NSNumber(value: block.epoch),
        ]
    }

    static func pollState(_ state: YesNoVotePollState) -> [String: Any] {
        let purpose: [String: Any]
        switch state.votePoll.purpose {
        case .decisionProposal(let documentId):
            purpose = ["kind": "decisionProposal", "documentId": documentId]
        }
        let minimum: [String: Any]
        switch state.votePoll.minimumVotingPower {
        case .absolute(let votingPower):
            minimum = ["kind": "absolute", "votingPower": decimal(votingPower)]
        case .fractionOfTotal(let numerator, let denominator, let rounding):
            minimum = [
                "kind": "fractionOfTotal",
                "numerator": NSNumber(value: numerator),
                "denominator": NSNumber(value: denominator),
                "rounding": rounding.rawValue,
            ]
        }
        let status: [String: Any]
        switch state.status {
        case .started(let startBlock):
            status = ["kind": "started", "startBlock": block(startBlock)]
        case .finished(let result):
            status = [
                "kind": "finished",
                "result": [
                    "passed": result.passed,
                    "yesVotingPower": decimal(result.yesVotingPower),
                    "noVotingPower": decimal(result.noVotingPower),
                    "abstainVotingPower": decimal(result.abstainVotingPower),
                    "requiredVotingPower": decimal(result.requiredVotingPower),
                    "startBlock": block(result.startBlock),
                    "finalizationBlock": block(result.finalizationBlock),
                ] as [String: Any],
            ]
        }
        return [
            "votePoll": [
                "purpose": purpose,
                "supermajorityNumerator": NSNumber(value: state.votePoll.supermajorityNumerator),
                "supermajorityDenominator": NSNumber(value: state.votePoll.supermajorityDenominator),
                "minimumVotingPower": minimum,
            ] as [String: Any],
            "status": status,
            "yesVotingPower": decimal(state.yesVotingPower),
            "noVotingPower": decimal(state.noVotingPower),
            "abstainVotingPower": decimal(state.abstainVotingPower),
        ]
    }

    static func masternodeYesNoVote(_ vote: MasternodeYesNoVote) -> [String: Any] {
        ["choice": vote.choice.rawValue, "timesVoted": NSNumber(value: vote.timesVoted)]
    }

    /// A created proposal or entered choice: the id the SDK returns as its
    /// 32 bytes, in the base58 the reads and votes take.
    static func createdDocument(_ id: Data, _ documentJson: String) -> [String: Any] {
        ["id": id.toBase58String(), "documentJson": documentJson]
    }

    static func multipleChoiceProposal(_ proposal: MultipleChoiceProposal) -> [String: Any] {
        [
            "id": proposal.id,
            "ownerId": proposal.ownerId,
            "revision": orNull(proposal.revision.map(decimal)),
            "createdAtMs": orNull(proposal.createdAtMs.map(decimal)),
            "updatedAtMs": orNull(proposal.updatedAtMs.map(decimal)),
            "title": proposal.title,
            "descriptionDocument": orNull(proposal.descriptionDocument.map { document -> [String: Any] in
                ["id": document.id, "contractId": document.contractId, "documentType": document.documentType]
            }),
            "url": orNull(proposal.url),
            "open": proposal.open,
        ]
    }

    static func proposalChoice(_ choice: ProposalChoice) -> [String: Any] {
        [
            "id": choice.id,
            "ownerId": choice.ownerId,
            "proposalId": choice.proposalId,
            "revision": orNull(choice.revision.map(decimal)),
            "createdAtMs": orNull(choice.createdAtMs.map(decimal)),
            "updatedAtMs": orNull(choice.updatedAtMs.map(decimal)),
            "title": choice.title,
            "description": orNull(choice.description),
        ]
    }

    static func multipleChoiceProposalVote(_ vote: MultipleChoiceProposalVote) -> [String: Any] {
        [
            "choices": vote.choices.map { entry -> [String: Any] in
                [
                    "id": entry.id,
                    "choice": orNull(entry.choice.map(proposalChoice)),
                    "voteTally": orNull(entry.voteTally.map { NSNumber(value: $0) }),
                ]
            },
            "abstainVoteTally": orNull(vote.abstainVoteTally.map { NSNumber(value: $0) }),
            "noneOfTheChoicesVoteTally": orNull(vote.noneOfTheChoicesVoteTally.map { NSNumber(value: $0) }),
            "result": orNull(vote.result.map { result -> [String: Any] in
                [
                    "outcome": result.outcome.rawValue,
                    "keptChoiceId": orNull(result.keptChoiceId),
                    "finalizationBlock": block(result.finalizationBlock),
                ]
            }),
        ]
    }

    static func multipleChoiceVoteChoice(_ choice: MultipleChoiceVoteChoice) -> [String: Any] {
        switch choice {
        case .choice(let id): return ["kind": "choice", "choiceId": id]
        case .noneOfTheChoices: return ["kind": "noneOfTheChoices"]
        case .abstain: return ["kind": "abstain"]
        }
    }

    static func contestVoteState(_ state: ContestVoteState) -> [String: Any] {
        let winner: [String: Any]
        switch state.winner {
        case .none: winner = ["kind": "none"]
        case .wonByIdentity(let identityId): winner = ["kind": "wonByIdentity", "identityId": hex(identityId)]
        case .locked: winner = ["kind": "locked"]
        }
        return [
            "label": state.label,
            "endTimeMs": milliseconds(state.endTime),
            "contenders": state.contenders.map { contender -> [String: Any] in
                ["identityId": hex(contender.identityId), "voteTally": NSNumber(value: contender.voteTally)]
            },
            "abstainVotes": NSNumber(value: state.abstainVotes),
            "lockVotes": NSNumber(value: state.lockVotes),
            "winner": winner,
        ]
    }

    static func votingKeyCheck(_ check: MasternodeVotingKeyCheck) -> [String: Any] {
        switch check {
        case .valid: return ["kind": "valid"]
        case .invalid(let message): return ["kind": "invalid", "message": message]
        case .undetermined(let message): return ["kind": "undetermined", "message": message]
        }
    }

    static func votingLoad(_ load: MasternodeVotingLoad) -> [String: Any] {
        switch load {
        case .loaded(let identity):
            return [
                "kind": "loaded",
                "role": identity.role.rawValue,
                "identityId": hex(identity.identityId),
                "identityJson": identity.identityJSON,
                "votingKeyCheck": orNull(identity.votingKeyCheck.map(votingKeyCheck)),
            ]
        case .refused(let message, let votingKeyRefusedFor):
            return [
                "kind": "refused",
                "message": message,
                "votingKeyRefusedFor": orNull(votingKeyRefusedFor.map(hex)),
            ]
        }
    }

    /// A stored masternode or evonode identity row that holds a voting key,
    /// its fields as stored.
    static func storedVoter(_ row: PersistentIdentity, votingKeyIdentifier: String) -> [String: Any] {
        [
            "identityId": hex(row.identityId),
            "identityType": row.identityType,
            "alias": orNull(row.alias),
            "votingKeyIdentifier": votingKeyIdentifier,
            "masternodeProTxHash": orNull(row.masternodeProTxHash.map(hex)),
            "masternodeRole": orNull(row.masternodeRoleRaw),
            "votingKeyCheck": orNull(row.votingKeyCheckRaw),
            "votingKeyCheckMessage": orNull(row.votingKeyCheckMessage),
            "votingKeyCheckAddress": orNull(row.votingKeyCheckAddress.map(hex)),
        ]
    }

    /// `MasternodeIdentityStore` of the identity `loaded` the store was made
    /// for. `earlierCheckKept` is the Swift SDK's own and not in the spec; a
    /// `keyRefused`'s `checkRecorded` is false when the stored key could not
    /// be read (`storedKeyUnreadable`, a locked device), so nothing was
    /// recorded for it.
    static func masternodeIdentityStore(
        _ store: MasternodeLoadedIdentityStore,
        of loaded: MasternodeVotingLoadedIdentity
    ) -> [String: Any] {
        switch store {
        case .saved(let key, let checkRecorded, _):
            return [
                "kind": "saved",
                "role": loaded.role.rawValue,
                "identityId": hex(loaded.identityId),
                "votingKeyCheck": orNull(loaded.votingKeyCheck.map(votingKeyCheck)),
                // Always given: the bridge passes a voting key.
                "key": orNull(key.map(keyStoreOutcome)),
                "checkRecorded": checkRecorded,
            ]
        case .keyRefused(let message, let storedKeyUnreadable):
            return [
                "kind": "keyRefused",
                "role": loaded.role.rawValue,
                "identityId": hex(loaded.identityId),
                "message": message,
                "checkRecorded": !storedKeyUnreadable,
            ]
        }
    }

    /// `MasternodeIdentityStore` of a load that refused: the load's fields
    /// (``votingLoad(_:)``) and `checkRecorded`, false when the refusal could
    /// not be recorded because the stored key could not be read
    /// (``MasternodeRefusedLoadRecord/storedKeyUnreadable``, a locked device).
    static func masternodeIdentityStoreRefused(
        _ load: MasternodeVotingLoad,
        record: MasternodeRefusedLoadRecord
    ) -> [String: Any] {
        var refused = votingLoad(load)
        refused["checkRecorded"] = !record.storedKeyUnreadable
        return refused
    }

    static func keyStoreOutcome(_ outcome: KeychainManager.SpecialKeyStoreOutcome) -> [String: Any] {
        switch outcome {
        case .stored(let identifier): return ["kind": "stored", "identifier": identifier]
        case .alreadyStored(let identifier): return ["kind": "alreadyStored", "identifier": identifier]
        case .conflicting(let digest): return ["kind": "conflicting", "storedKeyDigest": hex(digest)]
        case .failed: return ["kind": "failed"]
        case .changedSinceConfirmation: return ["kind": "changedSinceConfirmation"]
        }
    }

    /// The array or object a Swift SDK voting query parsed from Rust's JSON,
    /// written back as JSON text: the Kotlin SDK returns these queries as
    /// text, and text keeps a 64-bit number exact where React Native would
    /// carry it as a double. `JSONSerialization` parsed it, so it writes it.
    static func jsonText(_ value: Any) throws -> String {
        guard JSONSerialization.isValidJSONObject(value) else {
            throw DashSdkBridgeError("the Swift SDK's answer cannot be written as JSON")
        }
        let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self)
    }
}
