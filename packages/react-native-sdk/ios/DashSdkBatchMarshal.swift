import Foundation

/// Converts the batch calls of the tokens module (`executeBatch`,
/// `listPendingBatches`, `resolvePendingBatch` in `src/tokens.ts`) between
/// the plain shapes of `src/tokens.ts` and `src/types.ts` and the Swift SDK's
/// `BatchItem`, `BatchResult` and `BatchIntent`.
///
/// Ids are hex both ways (the SDK holds them as bytes), 64-bit quantities
/// decimal strings, and a document's properties JSON object text, which the
/// SDK's own `BatchJSONValue.object(json:)` reads. Each tagged value of the
/// SDK crosses as an object with a `type`; a value the SDK does not model
/// (`BatchOtherValue`) crosses as `{type: "other", tag, json}`, `json` being
/// the value as it came. Nothing is checked here beyond what converting
/// needs: Rust and Platform judge every item.
///
/// It also converts the evidence of a wait for every module that hands one
/// out: a typed write's `WaitEvidence` (the votes) and a wallet write's
/// `WalletWriteEvidence` with its value (the identity credit writes), in the
/// shapes of `src/tokens.ts`, the same as `BatchMarshal.kt` gives them on
/// Android.
enum DashSdkBatchMarshal {
    // MARK: - Input

    /// The `items` of `ExecuteBatchArgs`, in the order given.
    static func items(_ args: DashSdkTokensArgs) throws -> [BatchItem] {
        try args.objects("items").map(item)
    }

    /// One `BatchItem`, by its `kind`.
    static func item(_ a: DashSdkTokensArgs) throws -> BatchItem {
        switch try a.string("kind") {
        case "documentCreate":
            return .documentCreate(
                contractId: try a.id("contractId"), documentType: try a.string("documentType"),
                properties: try properties(a), entropy: try optionalBytes(a, "entropy"),
                payment: try payment(a), contestFund: try a.optionalUInt64("contestFund"),
                actionFeeAgreement: try actionFeeAgreement(a))
        case "documentReplace":
            return .documentReplace(
                contractId: try a.id("contractId"), documentType: try a.string("documentType"),
                documentId: try a.id("documentId"), properties: try properties(a), payment: try payment(a),
                actionFeeAgreement: try actionFeeAgreement(a))
        case "documentDelete":
            return .documentDelete(
                contractId: try a.id("contractId"), documentType: try a.string("documentType"),
                documentId: try a.id("documentId"), payment: try payment(a),
                actionFeeAgreement: try actionFeeAgreement(a))
        case "documentTransfer":
            return .documentTransfer(
                contractId: try a.id("contractId"), documentType: try a.string("documentType"),
                documentId: try a.id("documentId"), recipientId: try a.id("recipientId"), payment: try payment(a),
                actionFeeAgreement: try actionFeeAgreement(a))
        case "documentUpdatePrice":
            return .documentUpdatePrice(
                contractId: try a.id("contractId"), documentType: try a.string("documentType"),
                documentId: try a.id("documentId"), price: try a.uint64("price"), payment: try payment(a),
                actionFeeAgreement: try actionFeeAgreement(a))
        case "documentPurchase":
            return .documentPurchase(
                contractId: try a.id("contractId"), documentType: try a.string("documentType"),
                documentId: try a.id("documentId"), price: try a.uint64("price"), payment: try payment(a),
                actionFeeAgreement: try actionFeeAgreement(a))
        case "tokenMint":
            return .tokenMint(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                amount: try a.uint64("amount"), recipientId: try a.optionalId("recipientId"),
                publicNote: try a.optionalString("publicNote"), group: try group(a))
        case "tokenBurn":
            return .tokenBurn(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                amount: try a.uint64("amount"), publicNote: try a.optionalString("publicNote"), group: try group(a))
        case "tokenTransfer":
            return .tokenTransfer(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                amount: try a.uint64("amount"), recipientId: try a.id("recipientId"),
                publicNote: try a.optionalString("publicNote"))
        case "tokenFreeze":
            return .tokenFreeze(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                identityId: try a.id("frozenIdentityId"), publicNote: try a.optionalString("publicNote"),
                group: try group(a))
        case "tokenUnfreeze":
            return .tokenUnfreeze(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                identityId: try a.id("frozenIdentityId"), publicNote: try a.optionalString("publicNote"),
                group: try group(a))
        case "tokenDestroyFrozenFunds":
            return .tokenDestroyFrozenFunds(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                identityId: try a.id("frozenIdentityId"), publicNote: try a.optionalString("publicNote"),
                group: try group(a))
        case "tokenClaim":
            return .tokenClaim(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                distribution: try DashSdkTokensMarshal.distributionType(
                    try a.string("distribution"), "\(a.name).distribution"),
                publicNote: try a.optionalString("publicNote"))
        case "tokenEmergencyAction":
            return .tokenEmergencyAction(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                action: try emergencyAction(try a.string("action"), "\(a.name).action"),
                publicNote: try a.optionalString("publicNote"), group: try group(a))
        case "tokenSetPrice":
            return .tokenSetPrice(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                pricing: try a.nullableObject("pricing").map(pricing),
                publicNote: try a.optionalString("publicNote"), group: try group(a))
        case "tokenDirectPurchase":
            return .tokenDirectPurchase(
                contractId: try a.id("contractId"), tokenPosition: try a.uint16("tokenPosition"),
                amount: try a.uint64("amount"), totalAgreedPrice: try a.uint64("totalAgreedPrice"))
        default:
            throw DashSdkBridgeError("\(a.name).kind must be one of \(itemKinds.map { "\"\($0)\"" }.joined(separator: ", "))")
        }
    }

    /// The `kind`s an item can have, in the order of `BatchItem`.
    static let itemKinds = [
        "documentCreate", "documentReplace", "documentDelete", "documentTransfer", "documentUpdatePrice",
        "documentPurchase", "tokenMint", "tokenBurn", "tokenTransfer", "tokenFreeze", "tokenUnfreeze",
        "tokenDestroyFrozenFunds", "tokenClaim", "tokenEmergencyAction", "tokenSetPrice", "tokenDirectPurchase",
    ]

    /// `properties`: JSON object text, read by the SDK's `BatchJSONValue`.
    private static func properties(_ a: DashSdkTokensArgs) throws -> [String: BatchJSONValue] {
        let text = try a.string("properties")
        do {
            return try BatchJSONValue.object(json: text)
        } catch {
            throw DashSdkBridgeError("\(a.name).properties must be the text of one JSON object")
        }
    }

    /// Hex of any length, or `nil` when omitted or `null`.
    private static func optionalBytes(_ a: DashSdkTokensArgs, _ key: String) throws -> Data? {
        try a.optionalString(key).map { try DashSdkArguments.bytes($0, "\(a.name).\(key)") }
    }

    /// `BatchTokenPayment`, or `nil` when omitted or `null`. An omitted
    /// `gasFeesPaidBy` leaves the SDK's own default.
    private static func payment(_ a: DashSdkTokensArgs) throws -> BatchItem.TokenPaymentInfo? {
        guard let p = try a.optionalObject("payment") else { return nil }
        let position = try p.uint16("tokenContractPosition")
        let contract = try p.optionalId("paymentTokenContractId")
        let minimum = try p.optionalUInt64("minimumTokenCost")
        let maximum = try p.optionalUInt64("maximumTokenCost")
        guard let payer = try p.optionalString("gasFeesPaidBy") else {
            return BatchItem.TokenPaymentInfo(
                tokenContractPosition: position, paymentTokenContractId: contract,
                minimumTokenCost: minimum, maximumTokenCost: maximum)
        }
        return BatchItem.TokenPaymentInfo(
            tokenContractPosition: position, paymentTokenContractId: contract,
            minimumTokenCost: minimum, maximumTokenCost: maximum,
            gasFeesPaidBy: try gasFeesPaidBy(payer, "\(p.name).gasFeesPaidBy"))
    }

    /// The `actionFeeAgreement` of a document item or of a single document
    /// write, or `nil` when omitted or `null`. An omitted `feeMultiplier` is
    /// `null`, a fixed fee: React Native drops a `null` field on iOS.
    static func actionFeeAgreement(_ a: DashSdkTokensArgs) throws -> DocumentActionFeeAgreement? {
        guard let fee = try a.optionalObject("actionFeeAgreement") else { return nil }
        return DocumentActionFeeAgreement(
            owner: try fee.uint64("owner"), moderators: try fee.uint64("moderators"),
            feeMultiplier: try fee.optionalObject("feeMultiplier").map(feeMultiplier))
    }

    /// An `AgreedFeeMultiplier`.
    static func feeMultiplier(_ a: DashSdkTokensArgs) throws -> AgreedFeeMultiplier {
        AgreedFeeMultiplier(
            knownPermille: try a.uint64("knownPermille"),
            increaseTolerancePercent: try a.uint16("increaseTolerancePercent"))
    }

    private static func gasFeesPaidBy(_ text: String, _ name: String) throws -> BatchItem.GasFeesPaidBy {
        switch text {
        case "documentOwner": return .documentOwner
        case "contractOwner": return .contractOwner
        case "preferContractOwner": return .preferContractOwner
        default:
            throw DashSdkBridgeError("\(name) must be \"documentOwner\", \"contractOwner\" or \"preferContractOwner\"")
        }
    }

    /// `BatchGroupAction`, or `nil` when omitted or `null`.
    private static func group(_ a: DashSdkTokensArgs) throws -> BatchItem.GroupActionInfo? {
        guard let g = try a.optionalObject("group") else { return nil }
        switch try g.string("kind") {
        case "propose":
            return .propose(position: try g.uint16("position"))
        case "confirm":
            return .confirm(position: try g.uint16("position"), actionId: try g.id("actionId"))
        default:
            throw DashSdkBridgeError("\(g.name).kind must be \"propose\" or \"confirm\"")
        }
    }

    private static func emergencyAction(_ text: String, _ name: String) throws -> BatchItem.EmergencyAction {
        switch text {
        case "pause": return .pause
        case "resume": return .resume
        default: throw DashSdkBridgeError("\(name) must be \"pause\" or \"resume\"")
        }
    }

    /// `BatchTokenPricing`.
    private static func pricing(_ p: DashSdkTokensArgs) throws -> BatchItem.TokenPricing {
        switch try p.string("kind") {
        case "singlePrice":
            return .singlePrice(try p.uint64("price"))
        case "setPrices":
            return .setPrices(try p.objects("tiers").map(DashSdkTokensMarshal.priceTier))
        default:
            throw DashSdkBridgeError("\(p.name).kind must be \"singlePrice\" or \"setPrices\"")
        }
    }

    // MARK: - Output

    private static func hex(_ data: Data) -> String {
        DashSdkMarshal.hex(data)
    }

    private static func decimal(_ value: UInt64) -> String {
        String(value)
    }

    /// `BatchOtherValue`: the value as it came, its `type` and `tag` put back
    /// beside its other fields, as JSON text.
    static func other(_ value: BatchOtherValue) -> [String: Any] {
        var whole = value.fields
        whole["type"] = .string(value.type)
        whole["tag"] = .uint(UInt64(value.tag))
        // Encoding a value read from JSON cannot fail; `{}` stands in only
        // if it ever did, keeping `type` and `tag` beside it.
        let json = (try? BatchJSONValue.object(whole).jsonString()) ?? "{}"
        return ["type": "other", "tag": NSNumber(value: value.tag), "json": json]
    }

    /// `BatchReceipt`.
    static func receipt(_ receipt: VerifiedTransactionReceipt) -> [String: Any] {
        [
            "blockHeight": decimal(receipt.blockHeight),
            "code": NSNumber(value: receipt.code),
            "gasUsed": String(receipt.gasUsed),
        ]
    }

    /// `BatchIntent` of `src/types.ts`, the record an error and a result carry.
    static func intent(_ intent: BatchIntent) -> [String: Any] {
        [
            "intentId": hex(intent.intentId),
            "attempts": intent.attempts.map { attempt -> [String: Any] in
                ["id": hex(attempt.id), "form": form(attempt.form)]
            },
            "state": state(intent.state),
            "mayStillExecute": intent.mayStillExecute,
            "neverSent": intent.neverSent,
            "wallet": DashSdkMarshal.orNull(intent.wallet.map(walletRecord)),
        ]
    }

    private static func form(_ form: BatchIntent.Form) -> String {
        switch form {
        case .split: return "split"
        case .legacy: return "legacy"
        case .other(let name): return name
        }
    }

    private static func state(_ state: BatchIntent.State) -> [String: Any] {
        switch state {
        case .unresolved:
            return ["type": "unresolved"]
        case let .included(attemptId, receipt):
            return ["type": "included", "attemptId": hex(attemptId), "receipt": Self.receipt(receipt)]
        case .firstNonceConsumed:
            return ["type": "firstNonceConsumed"]
        case .other(let value):
            return other(value)
        }
    }

    private static func walletRecord(_ record: BatchIntent.WalletRecord) -> [String: Any] {
        func ranges(_ ranges: [BatchIntent.NonceRange]) -> [[String: Any]] {
            ranges.map { ["contractId": hex($0.contractId), "first": decimal($0.first), "last": decimal($0.last)] }
        }
        return [
            "identityId": hex(record.identityId),
            "firstContract": hex(record.firstContract),
            "nonces": ranges(record.nonces),
            "heldNonces": ranges(record.heldNonces),
            "consumedNonces": record.consumedNonces.map { consumed -> [String: Any] in
                ["contractId": hex(consumed.contractId), "nonce": decimal(consumed.nonce)]
            },
            "notesSpentElsewhere": record.notesSpentElsewhere.map(hex),
        ]
    }

    /// `BatchResult` of `src/tokens.ts`.
    static func result(_ result: BatchResult) -> [String: Any] {
        [
            "items": result.items.map(item),
            "batchEntries": result.batchEntries.map(entry),
            "guarantee": guarantee(result.guarantee),
            "ownerBalance": DashSdkMarshal.orNull(result.ownerBalance.map(decimal)),
            "metadata": metadata(result.metadata),
            "receipt": DashSdkMarshal.orNull(result.receipt.map(receipt)),
            "intent": DashSdkMarshal.orNull(result.intent.map(intent)),
            "stateBeforeBlock": stateBeforeBlock(result.stateBeforeBlock),
        ]
    }

    /// `BatchOutcome` of `src/tokens.ts`: the result of a batch that
    /// succeeded, or why the call handed out none, with the writes' two
    /// reasons. Like `walletWriteEvidence(_:)` it cannot fail, so it can never
    /// fail the batch it belongs to.
    static func outcome(_ outcome: Result<BatchResult, WaitEvidenceError>) -> [String: Any] {
        switch outcome {
        case .success(let batch):
            return ["kind": "available", "result": result(batch)]
        case .failure(let reason):
            return noEvidence(reason)
        }
    }

    /// `BatchStateBeforeBlock` of `src/tokens.ts`.
    private static func stateBeforeBlock(_ before: StateBeforeBlockVerification) -> [String: Any] {
        switch before {
        case .notInResponse: return ["type": "notInResponse"]
        case .notReadable: return ["type": "notReadable"]
        case .verified(let state):
            return [
                "type": "verified",
                "items": state.items.map(item),
                "batchEntries": state.batchEntries.map(entry),
                "ownerBalance": DashSdkMarshal.orNull(state.ownerBalance.map(decimal)),
                "metadata": metadata(state.metadata),
            ]
        case let .verifiedBalanceTransfer(sender, recipient, ownerBalance, metadata):
            return [
                "type": "verifiedBalanceTransfer",
                "sender": identityStateBeforeBlock(sender),
                "recipient": identityStateBeforeBlock(recipient),
                "ownerBalance": DashSdkMarshal.orNull(ownerBalance.map(decimal)),
                "metadata": Self.metadata(metadata),
            ]
        case let .verifiedIdentity(identity, ownerBalance, metadata):
            return [
                "type": "verifiedIdentity",
                "identity": identityStateBeforeBlock(identity),
                "ownerBalance": DashSdkMarshal.orNull(ownerBalance.map(decimal)),
                "metadata": Self.metadata(metadata),
            ]
        case let .verifiedEntries(entries, ownerBalance, metadata):
            return [
                "type": "verifiedEntries",
                "entries": entries.map(entry),
                "ownerBalance": DashSdkMarshal.orNull(ownerBalance.map(decimal)),
                "metadata": Self.metadata(metadata),
            ]
        case .other(let value): return other(value)
        }
    }

    /// `RefusalStateAroundBlock` of `src/types.ts`: each side as the state
    /// before a block crosses (`BatchStateBeforeBlock`).
    static func refusalStateAroundBlock(_ state: RefusalStateAroundBlock) -> [String: Any] {
        [
            "before": stateBeforeBlock(state.before),
            "after": stateBeforeBlock(state.after),
        ]
    }

    /// `BatchIdentityStateBeforeBlock` of `src/tokens.ts`.
    private static func identityStateBeforeBlock(_ identity: IdentityStateBeforeBlock) -> [String: Any] {
        [
            "identityId": hex(identity.identityId),
            "balance": DashSdkMarshal.orNull(identity.balance.map(decimal)),
            "revision": DashSdkMarshal.orNull(identity.revision.map(decimal)),
        ]
    }

    /// `WaitEvidence` of `src/tokens.ts`: what Rust verified beside a typed
    /// write's value.
    static func waitEvidence(_ evidence: WaitEvidence) -> [String: Any] {
        [
            "guarantee": guarantee(evidence.guarantee),
            "executionProved": evidence.executionProved,
            "ownerBalance": DashSdkMarshal.orNull(evidence.ownerBalance.map(decimal)),
            "metadata": metadata(evidence.metadata),
            "receipt": DashSdkMarshal.orNull(evidence.receipt.map(receipt)),
            "stateBeforeBlock": stateBeforeBlock(evidence.stateBeforeBlock),
        ]
    }

    /// `WalletWriteResult` of `src/tokens.ts`: a wallet write's `value`,
    /// already in its plain shape, beside its `evidence`.
    static func walletWriteResult(
        value: Any, evidence: Result<WalletWriteEvidence, WalletWriteEvidenceError>
    ) -> [String: Any] {
        ["value": value, "evidence": walletWriteEvidence(evidence)]
    }

    /// `WalletWriteEvidenceResult` of `src/tokens.ts`: the steps of a
    /// wallet write's evidence in the order they came, or why the call
    /// handed out none. A step's name and an absent reason the SDK does not
    /// know pass on as they came.
    ///
    /// It cannot fail, so it can never fail the write it belongs to: the
    /// Swift SDK hands over typed values (ids as bytes, numbers as integers)
    /// and gives `.unreadable` itself for evidence it cannot read, an id
    /// that is not base58 included, and nothing here throws, unwraps or casts
    /// (`other` and a document's JSON text use `try?`). `BatchMarshal.kt`
    /// converts ids from text, so it guards the same conversion instead.
    static func walletWriteEvidence(
        _ result: Result<WalletWriteEvidence, WalletWriteEvidenceError>
    ) -> [String: Any] {
        switch result {
        case .success(let evidence):
            return ["kind": "available", "steps": evidence.steps.map(walletWriteStep)]
        case .failure(let reason):
            return noEvidence(reason)
        }
    }

    /// `WaitEvidenceResult` of `src/tokens.ts`: a typed write's one wait (the
    /// votes signed with a stored voting key), or why the call handed out
    /// none, with the wallet writes' two reasons. Like
    /// `walletWriteEvidence(_:)` it cannot fail, so it can never fail the
    /// vote it belongs to.
    static func waitEvidenceResult(_ result: Result<WaitEvidence, WaitEvidenceError>) -> [String: Any] {
        switch result {
        case .success(let evidence):
            return ["kind": "available", "evidence": waitEvidence(evidence)]
        case .failure(let reason):
            return noEvidence(reason)
        }
    }

    /// Why a call that succeeded handed out no evidence of its write, or no
    /// outcome of its batch, as the three results of `src/tokens.ts` give it.
    private static func noEvidence(_ reason: WaitEvidenceError) -> [String: Any] {
        switch reason {
        case .notWritten:
            return ["kind": "notWritten"]
        case .unreadable(let reason):
            return ["kind": "unreadable", "reason": reason]
        }
    }

    private static func walletWriteStep(_ step: WalletWriteStepEvidence) -> [String: Any] {
        let wait: [String: Any]
        switch step.wait {
        case .waited(let evidence):
            wait = ["kind": "waited", "evidence": waitEvidence(evidence)]
        case .absent(let reason):
            wait = ["kind": "absent", "reason": absentWait(reason)]
        }
        return ["step": step.step.name, "wait": wait]
    }

    private static func absentWait(_ reason: WalletWriteAbsentWait) -> [String: Any] {
        switch reason {
        case .earlierResultAdopted: return ["type": "earlierResultAdopted"]
        case .provedByLaterRead: return ["type": "provedByLaterRead"]
        case .effectProvedByLaterRead: return ["type": "effectProvedByLaterRead"]
        case .other(let value): return other(value)
        }
    }

    private static func item(_ item: BatchItemResult) -> [String: Any] {
        [
            "itemIndex": NSNumber(value: item.itemIndex),
            "kind": itemKind(item.kind),
            "entries": item.entries.map(entry),
        ]
    }

    private static func metadata(_ metadata: BatchResponseMetadata) -> [String: Any] {
        [
            "height": decimal(metadata.height),
            "coreChainLockedHeight": NSNumber(value: metadata.coreChainLockedHeight),
            "epoch": NSNumber(value: metadata.epoch),
            "timeMs": decimal(metadata.timeMs),
            "protocolVersion": NSNumber(value: metadata.protocolVersion),
            "chainId": metadata.chainId,
        ]
    }

    private static func guarantee(_ guarantee: ProofGuarantee) -> [String: Any] {
        switch guarantee {
        case .executionProved: return ["type": "executionProved"]
        case .affectedState: return ["type": "affectedState"]
        case .other(let value): return other(value)
        }
    }

    /// `BatchItemKind`: a typed kind by its case name.
    private static func itemKind(_ kind: BatchItemKind) -> [String: Any] {
        if case .other(let value) = kind { return other(value) }
        return ["type": String(describing: kind)]
    }

    private static func entry(_ entry: StateEntry) -> [String: Any] {
        ["key": key(entry.key), "state": entryState(entry.state)]
    }

    private static func key(_ key: StateKey) -> [String: Any] {
        switch key {
        case let .document(contractId, documentType, documentId, contested):
            return [
                "type": "document", "contractId": hex(contractId), "documentType": documentType,
                "documentId": hex(documentId), "contested": contested,
            ]
        case let .indexOnly(contractId, documentType, path, key):
            return [
                "type": "indexOnly", "contractId": hex(contractId), "documentType": documentType,
                "path": path.map(hex), "key": hex(key),
            ]
        case let .tokenBalance(tokenId, identityId):
            return ["type": "tokenBalance", "tokenId": hex(tokenId), "identityId": hex(identityId)]
        case let .tokenInfo(tokenId, identityId):
            return ["type": "tokenInfo", "tokenId": hex(tokenId), "identityId": hex(identityId)]
        case let .tokenHistoryDocument(tokenId, documentType, documentId):
            return [
                "type": "tokenHistoryDocument", "tokenId": hex(tokenId), "documentType": documentType,
                "documentId": hex(documentId),
            ]
        case let .tokenDirectPurchasePrice(tokenId):
            return ["type": "tokenDirectPurchasePrice", "tokenId": hex(tokenId)]
        case let .tokenPoolNullifier(tokenId, nullifier):
            return ["type": "tokenPoolNullifier", "tokenId": hex(tokenId), "nullifier": hex(nullifier)]
        case let .tokenPoolState(tokenId):
            return ["type": "tokenPoolState", "tokenId": hex(tokenId)]
        case let .groupActionSigner(contractId, groupPosition, actionId, status, signerId):
            return [
                "type": "groupActionSigner", "contractId": hex(contractId),
                "groupPosition": NSNumber(value: groupPosition), "actionId": hex(actionId),
                "status": groupStatus(status), "signerId": hex(signerId),
            ]
        case let .groupActionStatus(contractId, groupPosition, actionId):
            return [
                "type": "groupActionStatus", "contractId": hex(contractId),
                "groupPosition": NSNumber(value: groupPosition), "actionId": hex(actionId),
            ]
        case let .identityCreditBalance(identityId):
            return ["type": "identityCreditBalance", "identityId": hex(identityId)]
        case let .identityRevision(identityId):
            return ["type": "identityRevision", "identityId": hex(identityId)]
        case let .addressBalance(address):
            return ["type": "addressBalance", "address": hex(address)]
        case let .creditPoolNullifier(nullifier):
            return ["type": "creditPoolNullifier", "nullifier": hex(nullifier)]
        case .other(let value):
            return other(value)
        }
    }

    private static func groupStatus(_ status: BatchGroupActionStatus) -> [String: Any] {
        switch status {
        case .active: return ["type": "active"]
        case .closed: return ["type": "closed"]
        case .other(let value): return other(value)
        }
    }

    private static func entryState(_ state: EntryState) -> [String: Any] {
        switch state {
        case .value(let value): return ["type": "value", "value": stateValue(value)]
        case .absent: return ["type": "absent"]
        case let .commitment(stored, matchesItem):
            return ["type": "commitment", "stored": hex(stored), "matchesItem": matchesItem]
        case .other(let value): return other(value)
        }
    }

    private static func stateValue(_ value: StateValue) -> [String: Any] {
        switch value {
        case .document(let document):
            // A document read from JSON always encodes again.
            return ["type": "document", "json": (try? document.jsonString()) ?? "{}"]
        case .credits(let credits):
            return ["type": "credits", "credits": decimal(credits)]
        case .tokenAmount(let amount):
            return ["type": "tokenAmount", "amount": decimal(amount)]
        case .tokenInfo(let frozen):
            return ["type": "tokenInfo", "frozen": frozen]
        case .tokenPricingSchedule(let schedule):
            return ["type": "tokenPricingSchedule", "pricing": pricingSchedule(schedule)]
        case let .groupSignerPower(memberPower, totalPower):
            return [
                "type": "groupSignerPower", "memberPower": NSNumber(value: memberPower),
                "totalPower": DashSdkMarshal.orNull(totalPower.map { NSNumber(value: $0) }),
            ]
        case .groupActionStatus(let status):
            return ["type": "groupActionStatus", "status": groupStatus(status)]
        case .rawBytes(let bytes):
            return ["type": "rawBytes", "bytes": hex(bytes)]
        case .revision(let revision):
            return ["type": "revision", "revision": decimal(revision)]
        case let .addressFunds(nonce, balance):
            return ["type": "addressFunds", "nonce": NSNumber(value: nonce), "balance": decimal(balance)]
        case .other(let value):
            return other(value)
        }
    }

    private static func pricingSchedule(_ schedule: StateValue.PricingSchedule) -> [String: Any] {
        switch schedule {
        case .singlePrice(let price):
            return ["type": "singlePrice", "price": decimal(price)]
        case .setPrices(let tiers):
            return ["type": "setPrices", "tiers": tiers.map(DashSdkTokensMarshal.priceTierOutput)]
        case .other(let value):
            return other(value)
        }
    }
}
