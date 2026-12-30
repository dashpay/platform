import Foundation

// MARK: - Outcome

/// The verified outcome of an executed batch, in two parts that are never
/// folded into one:
///
/// - the final state the merged proof shows at `metadata.height`: one
///   `BatchItemResult` per item in wire order, the batch's own entries, the
///   proof's `guarantee` and the signer's balance. The proof shows what the
///   keys hold at that height, which later blocks may already have moved; by
///   itself it does not show that this batch executed;
/// - the execution: the `receipt` that proves the block holding the batch and
///   its result code, or `nil` when the node's answer carried none.
///
/// Beside them, `stateBeforeBlock` holds what the same keys held at the block
/// before, when the node proved it.
///
/// Rust verifies the proofs and the receipt; the metadata's `epoch` is
/// reported by the node and is not covered by the quorum signature. This type
/// only carries them.
public struct BatchResult: Sendable, Equatable {
    /// One result per item, in wire order. Each names its kind, so a new kind
    /// of item adds results here and never a new field.
    public let items: [BatchItemResult]
    /// Keys of the batch as a whole rather than of one item (the signer's
    /// credit balance).
    public let batchEntries: [StateEntry]
    /// What the state proof establishes.
    public let guarantee: ProofGuarantee
    /// The signer's credit balance the proof shows.
    public let ownerBalance: UInt64?
    /// The response metadata of the proof; `height` is the height the final
    /// state speaks for. The quorum signature binds every field but `epoch`.
    public let metadata: BatchResponseMetadata
    /// The proof of execution: the block that holds the batch and its result
    /// code. `nil` when the answer carried no receipt, which is never a
    /// refusal.
    public let receipt: VerifiedTransactionReceipt?
    /// Signed attempts when supplied by the SDK, with wallet fields on wallet calls.
    public let intent: BatchIntent?
    /// What the batch's keys held at the block before the one `metadata`
    /// names, when the node proved it.
    public let stateBeforeBlock: StateBeforeBlockVerification

    public init(
        items: [BatchItemResult],
        batchEntries: [StateEntry],
        guarantee: ProofGuarantee,
        ownerBalance: UInt64?,
        metadata: BatchResponseMetadata,
        receipt: VerifiedTransactionReceipt?,
        intent: BatchIntent? = nil,
        stateBeforeBlock: StateBeforeBlockVerification = .notInResponse
    ) {
        self.items = items
        self.batchEntries = batchEntries
        self.guarantee = guarantee
        self.ownerBalance = ownerBalance
        self.metadata = metadata
        self.receipt = receipt
        self.intent = intent
        self.stateBeforeBlock = stateBeforeBlock
    }
}

/// What the node's answer says of the state the transition's keys held at
/// the block before the one the outcome's `metadata` names. Rust verified it;
/// this type only carries it. A missing or unread before side is an ordinary
/// result.
///
/// Each verified case is of the block before the outcome's (`metadata`) and
/// carries the owner's balance there when the kind's proof holds it.
public enum StateBeforeBlockVerification: Sendable, Equatable {
    /// The node did not prove it: the wait reached the node after the block
    /// was finalized, the node was at its limits, it was not asked for, or
    /// the protocol version is before 16.
    case notInResponse
    /// The answer carried a proof this build has no reader for. Nothing of
    /// it was verified.
    case notReadable
    /// A batch of document and token items, in the shape of the batch
    /// outcome's final state.
    case verified(BatchStateBeforeBlock)
    /// A credit transfer between two identities: both balances.
    case verifiedBalanceTransfer(
        sender: IdentityStateBeforeBlock,
        recipient: IdentityStateBeforeBlock,
        ownerBalance: UInt64?,
        metadata: BatchResponseMetadata
    )
    /// A top-up or a credit withdrawal of an identity.
    case verifiedIdentity(IdentityStateBeforeBlock, ownerBalance: UInt64?, metadata: BatchResponseMetadata)
    /// Every other kind read: one entry per key the proof names.
    case verifiedEntries([StateEntry], ownerBalance: UInt64?, metadata: BatchResponseMetadata)
    /// A value this SDK version does not model. Rust's own `other` carries
    /// the verified state's debug form in `fields["debug"]`.
    case other(BatchOtherValue)

    private static let names: [UInt16: String] = [
        0: "not_in_response", 1: "not_readable", 2: "verified", 3: "verified_balance_transfer",
        4: "verified_identity", 5: "verified_entries",
    ]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, o in
            switch tag {
            case 0: return .notInResponse
            case 1: return .notReadable
            case 2: return .verified(try BatchStateBeforeBlock(o))
            case 3:
                return .verifiedBalanceTransfer(
                    sender: try IdentityStateBeforeBlock(o.object("sender")),
                    recipient: try IdentityStateBeforeBlock(o.object("recipient")),
                    ownerBalance: try o.optionalUInt64("owner_balance"),
                    metadata: try BatchResponseMetadata(o.object("metadata")))
            case 4:
                return .verifiedIdentity(
                    try IdentityStateBeforeBlock(o.object("identity")),
                    ownerBalance: try o.optionalUInt64("owner_balance"),
                    metadata: try BatchResponseMetadata(o.object("metadata")))
            default:
                return .verifiedEntries(
                    try o.objects("entries").map(StateEntry.init),
                    ownerBalance: try o.optionalUInt64("owner_balance"),
                    metadata: try BatchResponseMetadata(o.object("metadata")))
            }
        }, other: { .other($0) })
    }
}

/// The state of a refused transition's keys around the block that refused it
/// after its signer paid, as Rust verified it beside the refusal's receipt
/// (`PlatformConsensusError.stateAroundBlock`). `before` is what those keys
/// held at the block before the receipt's block, `after` what they held at
/// the receipt's block, each one of the verified cases of
/// `StateBeforeBlockVerification` with its own block's metadata. The pair
/// shows what the block changed in those keys, the other transitions of that
/// block included; the cost of the refusal alone is the receipt's `gasUsed`.
/// This type only carries it.
public struct RefusalStateAroundBlock: Sendable, Equatable {
    public let before: StateBeforeBlockVerification
    public let after: StateBeforeBlockVerification

    public init(before: StateBeforeBlockVerification, after: StateBeforeBlockVerification) {
        self.before = before
        self.after = after
    }

    /// The JSON rs-sdk-ffi writes beside a refusal's receipt
    /// (`DashSDKError.refusal_state_around_block`), or `nil` for none, or for
    /// text that does not decode as one: an unreadable pair must not replace
    /// the error it came with.
    init?(refusalStateAroundBlock json: UnsafePointer<CChar>?) {
        guard let json,
              let value = try? BatchJSONValue(json: String(cString: json)),
              let object = try? BatchJSONObject(value, path: "refusal_state_around_block")
        else {
            return nil
        }
        self.init(object)
    }

    /// A refused batch's `state_around_block`, the same object rs-sdk-ffi
    /// writes beside any other refusal, or `nil` for none or for one that
    /// does not decode: an unreadable pair must not replace the refusal.
    init?(batchRefusal e: BatchJSONObject) {
        guard let object = try? e.optionalObject("state_around_block") else {
            return nil
        }
        self.init(object)
    }

    private init?(_ object: BatchJSONObject) {
        guard let before = try? StateBeforeBlockVerification(
                  json: object.value("before"), path: "\(object.path).before"),
              let after = try? StateBeforeBlockVerification(
                  json: object.value("after"), path: "\(object.path).after")
        else {
            return nil
        }
        self.init(before: before, after: after)
    }
}

/// An identity's balance and revision at the block before, as the state
/// before a credit transfer, a top-up or a credit withdrawal holds them.
/// `nil` when the identity had no balance yet, or the kind does not read its
/// revision.
public struct IdentityStateBeforeBlock: Sendable, Equatable {
    public let identityId: Identifier
    public let balance: UInt64?
    public let revision: UInt64?

    public init(identityId: Identifier, balance: UInt64?, revision: UInt64?) {
        self.identityId = identityId
        self.balance = balance
        self.revision = revision
    }

    init(_ o: BatchJSONObject) throws {
        self.init(
            identityId: try o.identifier("identity_id"),
            balance: try o.optionalUInt64("balance"),
            revision: try o.optionalUInt64("revision"))
    }
}

/// The keys of a batch at the block before the one that executed it, in the
/// shape of `BatchResult`'s final state: one result per item in wire order,
/// the batch's own entries and the signer's balance. `metadata` is of that
/// block: its height is one below `BatchResult.metadata.height`.
public struct BatchStateBeforeBlock: Sendable, Equatable {
    public let items: [BatchItemResult]
    public let batchEntries: [StateEntry]
    public let ownerBalance: UInt64?
    public let metadata: BatchResponseMetadata

    public init(
        items: [BatchItemResult],
        batchEntries: [StateEntry],
        ownerBalance: UInt64?,
        metadata: BatchResponseMetadata
    ) {
        self.items = items
        self.batchEntries = batchEntries
        self.ownerBalance = ownerBalance
        self.metadata = metadata
    }
}

/// The final state the proof shows for one item.
public struct BatchItemResult: Sendable, Equatable {
    /// The item's position in the batch as signed.
    public let itemIndex: UInt16
    public let kind: BatchItemKind
    /// One entry per key the item's proof query names.
    public let entries: [StateEntry]

    public init(itemIndex: UInt16, kind: BatchItemKind, entries: [StateEntry]) {
        self.itemIndex = itemIndex
        self.kind = kind
        self.entries = entries
    }
}

/// One key the merged proof names, and what the proof shows there.
public struct StateEntry: Sendable, Equatable {
    public let key: StateKey
    public let state: EntryState

    public init(key: StateKey, state: EntryState) {
        self.key = key
        self.state = state
    }
}

/// The receipt that proves the block holding a transaction and its result.
/// Code 0: the batch executed, every item of it. Any other code: a refusal
/// the signer paid for. `gasUsed` is the fee.
public struct VerifiedTransactionReceipt: Sendable, Equatable {
    public let blockHeight: UInt64
    public let code: UInt32
    public let gasUsed: Int64

    public init(blockHeight: UInt64, code: UInt32, gasUsed: Int64) {
        self.blockHeight = blockHeight
        self.code = code
        self.gasUsed = gasUsed
    }
}

/// The response metadata of a proof. The quorum signature binds its height,
/// time, protocol version, Core chain locked height and chain id; `epoch` is
/// reported by the node and is not covered by it.
public struct BatchResponseMetadata: Sendable, Equatable {
    public let height: UInt64
    public let coreChainLockedHeight: UInt32
    public let epoch: UInt32
    public let timeMs: UInt64
    public let protocolVersion: UInt32
    public let chainId: String

    public init(
        height: UInt64,
        coreChainLockedHeight: UInt32,
        epoch: UInt32,
        timeMs: UInt64,
        protocolVersion: UInt32,
        chainId: String
    ) {
        self.height = height
        self.coreChainLockedHeight = coreChainLockedHeight
        self.epoch = epoch
        self.timeMs = timeMs
        self.protocolVersion = protocolVersion
        self.chainId = chainId
    }
}

// MARK: - Values this SDK does not model

/// A value of a result enum that this SDK version has no typed case for: the
/// `other` value Rust sends (tag 255), or a type a newer Rust side added. It
/// keeps everything that came: the type's name, its tag and its other fields.
///
/// The typed cases of an SDK major version are fixed. A kind it does not
/// model arrives here, and gets a typed case only in a later major version.
public struct BatchOtherValue: Sendable, Equatable {
    /// The `type` the value came with (`"other"` for Rust's own `other`).
    public let type: String
    /// The `tag` the value came with (255 for Rust's own `other`).
    public let tag: UInt16
    /// Every other field, as it came.
    public let fields: [String: BatchJSONValue]

    public init(type: String, tag: UInt16, fields: [String: BatchJSONValue]) {
        self.type = type
        self.tag = tag
        self.fields = fields
    }

    init(_ object: BatchJSONObject, type: String, tag: UInt16) {
        self.init(type: type, tag: tag, fields: object.fields(excluding: ["type", "tag"]))
    }
}

/// Reads one tagged value: its `type` and `tag`, then the typed case they
/// name. A pair this SDK does not know becomes `BatchOtherValue`; a known
/// pair whose fields are not as specified is an unreadable answer. Also reads
/// the tagged values of a wallet write's evidence (`WalletWriteAbsentWait`).
func readTagged<Value>(
    _ value: BatchJSONValue,
    path: String,
    known: [UInt16: String],
    typed: (UInt16, BatchJSONObject) throws -> Value,
    other: (BatchOtherValue) -> Value
) throws -> Value {
    let object = try BatchJSONObject(value, path: path)
    let type = try object.string("type")
    let tag = try object.uint16("tag")
    guard known[tag] == type else {
        return other(BatchOtherValue(object, type: type, tag: tag))
    }
    return try typed(tag, object)
}

// MARK: - Kinds

/// The kind of an item, so a result reads without the batch at hand.
public enum BatchItemKind: Sendable, Equatable {
    case documentCreate
    case documentReplace
    case documentDelete
    case documentTransfer
    case documentUpdatePrice
    case documentPurchase
    case documentIndexOnlyDelete
    case documentErase
    case tokenBurn
    case tokenMint
    case tokenTransfer
    case tokenFreeze
    case tokenUnfreeze
    case tokenDestroyFrozenFunds
    case tokenClaim
    case tokenEmergencyAction
    case tokenConfigUpdate
    case tokenDirectPurchase
    case tokenSetPriceForDirectPurchase
    case tokenShield
    case tokenUnshield
    case tokenShieldedTransfer
    case tokenMintToPool
    case tokenBurnFromPool
    case tokenClaimToPool
    case tokenDirectPurchaseToPool
    /// A kind this SDK version does not model. Rust's own `other` carries the
    /// item's wire tag in `fields["wire_tag"]`.
    case other(BatchOtherValue)

    private static let typed: [UInt16: (name: String, kind: BatchItemKind)] = [
        0: ("document_create", .documentCreate),
        1: ("document_replace", .documentReplace),
        2: ("document_delete", .documentDelete),
        3: ("document_transfer", .documentTransfer),
        4: ("document_update_price", .documentUpdatePrice),
        5: ("document_purchase", .documentPurchase),
        6: ("document_index_only_delete", .documentIndexOnlyDelete),
        7: ("document_erase", .documentErase),
        8: ("token_burn", .tokenBurn),
        9: ("token_mint", .tokenMint),
        10: ("token_transfer", .tokenTransfer),
        11: ("token_freeze", .tokenFreeze),
        12: ("token_unfreeze", .tokenUnfreeze),
        13: ("token_destroy_frozen_funds", .tokenDestroyFrozenFunds),
        14: ("token_claim", .tokenClaim),
        15: ("token_emergency_action", .tokenEmergencyAction),
        16: ("token_config_update", .tokenConfigUpdate),
        17: ("token_direct_purchase", .tokenDirectPurchase),
        18: ("token_set_price_for_direct_purchase", .tokenSetPriceForDirectPurchase),
        19: ("token_shield", .tokenShield),
        20: ("token_unshield", .tokenUnshield),
        21: ("token_shielded_transfer", .tokenShieldedTransfer),
        22: ("token_mint_to_pool", .tokenMintToPool),
        23: ("token_burn_from_pool", .tokenBurnFromPool),
        24: ("token_claim_to_pool", .tokenClaimToPool),
        25: ("token_direct_purchase_to_pool", .tokenDirectPurchaseToPool),
    ]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(
            value, path: path, known: Self.typed.mapValues(\.name),
            typed: { tag, object in
                guard let kind = Self.typed[tag]?.kind else {
                    throw BatchJSONShapeError(description: "\(object.path): no kind for tag \(tag)")
                }
                return kind
            },
            other: { .other($0) }
        )
    }
}

/// What an entry's key is, in domain terms.
public enum StateKey: Sendable, Equatable {
    case document(contractId: Identifier, documentType: String, documentId: Identifier, contested: Bool)
    /// An `indexOnly` document's index entry.
    case indexOnly(contractId: Identifier, documentType: String, path: [Data], key: Data)
    case tokenBalance(tokenId: Identifier, identityId: Identifier)
    case tokenInfo(tokenId: Identifier, identityId: Identifier)
    case tokenHistoryDocument(tokenId: Identifier, documentType: String, documentId: Identifier)
    case tokenDirectPurchasePrice(tokenId: Identifier)
    case tokenPoolNullifier(tokenId: Identifier, nullifier: Data)
    case tokenPoolState(tokenId: Identifier)
    case groupActionSigner(
        contractId: Identifier,
        groupPosition: UInt16,
        actionId: Identifier,
        status: BatchGroupActionStatus,
        signerId: Identifier
    )
    case groupActionStatus(contractId: Identifier, groupPosition: UInt16, actionId: Identifier)
    case identityCreditBalance(identityId: Identifier)
    /// An identity's revision.
    case identityRevision(identityId: Identifier)
    /// The funds of a Platform address, in its storage form: the type byte,
    /// then the hash (`PlatformAddress::to_bytes`).
    case addressBalance(address: Data)
    /// A nullifier of the shielded credit pool: present once its note is spent.
    case creditPoolNullifier(nullifier: Data)
    /// A key this SDK version does not model. Rust's own `other` carries the
    /// raw path (`fields["path"]`, hex segments) and key (`fields["key"]`).
    case other(BatchOtherValue)

    private static let names: [UInt16: String] = [
        0: "document", 1: "index_only", 2: "token_balance", 3: "token_info",
        4: "token_history_document", 5: "token_direct_purchase_price",
        6: "token_pool_nullifier", 7: "token_pool_state", 8: "group_action_signer",
        9: "group_action_status", 10: "identity_credit_balance", 11: "identity_revision",
        12: "address_balance", 13: "credit_pool_nullifier",
    ]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, o in
            switch tag {
            case 0:
                return .document(
                    contractId: try o.identifier("contract_id"),
                    documentType: try o.string("document_type"),
                    documentId: try o.identifier("document_id"),
                    contested: try o.bool("contested"))
            case 1:
                let segments = try o.array("path").enumerated().map { index, segment -> Data in
                    guard case .string(let text) = segment, let bytes = Data(hexString: text) else {
                        throw BatchJSONShapeError(description: "\(path).path[\(index)]: expected hex bytes")
                    }
                    return bytes
                }
                return .indexOnly(
                    contractId: try o.identifier("contract_id"),
                    documentType: try o.string("document_type"),
                    path: segments,
                    key: try o.hex("key"))
            case 2:
                return .tokenBalance(tokenId: try o.identifier("token_id"), identityId: try o.identifier("identity_id"))
            case 3:
                return .tokenInfo(tokenId: try o.identifier("token_id"), identityId: try o.identifier("identity_id"))
            case 4:
                return .tokenHistoryDocument(
                    tokenId: try o.identifier("token_id"),
                    documentType: try o.string("document_type"),
                    documentId: try o.identifier("document_id"))
            case 5:
                return .tokenDirectPurchasePrice(tokenId: try o.identifier("token_id"))
            case 6:
                return .tokenPoolNullifier(tokenId: try o.identifier("token_id"), nullifier: try o.hex("nullifier"))
            case 7:
                return .tokenPoolState(tokenId: try o.identifier("token_id"))
            case 8:
                return .groupActionSigner(
                    contractId: try o.identifier("contract_id"),
                    groupPosition: try o.uint16("group_position"),
                    actionId: try o.identifier("action_id"),
                    status: try BatchGroupActionStatus(json: o.value("status"), path: "\(path).status"),
                    signerId: try o.identifier("signer_id"))
            case 9:
                return .groupActionStatus(
                    contractId: try o.identifier("contract_id"),
                    groupPosition: try o.uint16("group_position"),
                    actionId: try o.identifier("action_id"))
            case 10:
                return .identityCreditBalance(identityId: try o.identifier("identity_id"))
            case 11:
                return .identityRevision(identityId: try o.identifier("identity_id"))
            case 12:
                return .addressBalance(address: try o.hex("address"))
            default:
                return .creditPoolNullifier(nullifier: try o.hex("nullifier"))
            }
        }, other: { .other($0) })
    }
}

/// What the proof shows at an entry's key.
public enum EntryState: Sendable, Equatable {
    /// The value read from the proof.
    case value(StateValue)
    /// The proof shows the key holds nothing.
    case absent
    /// The key stores a commitment, not the value: the stored commitment, and
    /// whether it equals the commitment of the item's own values.
    case commitment(stored: Data, matchesItem: Bool)
    /// A state this SDK version does not model. Rust's own `other` carries
    /// raw bytes in `fields["bytes"]`.
    case other(BatchOtherValue)

    private static let names: [UInt16: String] = [0: "value", 1: "absent", 2: "commitment"]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, o in
            switch tag {
            case 0: return .value(try StateValue(json: o.value("value"), path: "\(path).value"))
            case 1: return .absent
            default: return .commitment(stored: try o.hex("stored"), matchesItem: try o.bool("matches_item"))
            }
        }, other: { .other($0) })
    }
}

/// A value read from the proof.
public enum StateValue: Sendable, Equatable {
    /// A document, in the JSON every other document read returns.
    case document(BatchJSONValue)
    case credits(UInt64)
    case tokenAmount(UInt64)
    case tokenInfo(frozen: Bool)
    case tokenPricingSchedule(PricingSchedule)
    /// A group member's power, and the group's total when the proof
    /// authenticates it.
    case groupSignerPower(memberPower: UInt32, totalPower: UInt32?)
    case groupActionStatus(BatchGroupActionStatus)
    case rawBytes(Data)
    /// An identity's revision.
    case revision(UInt64)
    /// What a Platform address holds: the nonce of its last spend and its credits.
    case addressFunds(nonce: UInt32, balance: UInt64)
    /// A value this SDK version does not model. Rust's own `other` carries
    /// the value's wire tag and raw bytes (`fields["wire_tag"]`,
    /// `fields["bytes"]`).
    case other(BatchOtherValue)

    /// A token's direct purchase price as the proof shows it.
    public enum PricingSchedule: Sendable, Equatable {
        case singlePrice(UInt64)
        case setPrices([TokenPriceTier])
        case other(BatchOtherValue)

        private static let names: [UInt16: String] = [0: "single_price", 1: "set_prices"]

        init(json value: BatchJSONValue, path: String) throws {
            self = try readTagged(value, path: path, known: Self.names, typed: { tag, o in
                if tag == 0 { return .singlePrice(try o.uint64("price")) }
                return .setPrices(try o.objects("prices").map {
                    TokenPriceTier(minimumAmount: try $0.uint64("amount"), pricePerToken: try $0.uint64("price"))
                })
            }, other: { .other($0) })
        }
    }

    private static let names: [UInt16: String] = [
        0: "document", 1: "credits", 2: "token_amount", 3: "token_info",
        4: "token_pricing_schedule", 5: "group_signer_power", 6: "group_action_status",
        7: "raw_bytes", 8: "revision", 9: "address_funds",
    ]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, o in
            switch tag {
            case 0:
                guard case .object = o.value("document") else {
                    throw BatchJSONShapeError(description: "\(path).document: expected an object")
                }
                return .document(o.value("document"))
            case 1: return .credits(try o.uint64("credits"))
            case 2: return .tokenAmount(try o.uint64("amount"))
            case 3: return .tokenInfo(frozen: try o.bool("frozen"))
            case 4: return .tokenPricingSchedule(try PricingSchedule(json: o.value("pricing"), path: "\(path).pricing"))
            case 5:
                return .groupSignerPower(
                    memberPower: try o.uint32("member_power"),
                    totalPower: try o.optionalUInt32("total_power"))
            case 6:
                return .groupActionStatus(try BatchGroupActionStatus(json: o.value("status"), path: "\(path).status"))
            case 7: return .rawBytes(try o.hex("bytes"))
            case 8: return .revision(try o.uint64("revision"))
            default: return .addressFunds(nonce: try o.uint32("nonce"), balance: try o.uint64("balance"))
            }
        }, other: { .other($0) })
    }
}

/// Whether a group action is still collecting signatures.
public enum BatchGroupActionStatus: Sendable, Equatable {
    case active
    case closed
    case other(BatchOtherValue)

    private static let names: [UInt16: String] = [0: "active", 1: "closed"]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, _ in
            tag == 0 ? .active : .closed
        }, other: { .other($0) })
    }
}

/// What a state proof establishes. A batch's merged proof always gives
/// `affectedState`: the values its keys hold, not that the batch executed.
public enum ProofGuarantee: Sendable, Equatable {
    case executionProved
    case affectedState
    case other(BatchOtherValue)

    private static let names: [UInt16: String] = [0: "execution_proved", 1: "affected_state"]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, _ in
            tag == 0 ? .executionProved : .affectedState
        }, other: { .other($0) })
    }
}

// MARK: - Reading the native JSON

extension VerifiedTransactionReceipt {
    init(_ o: BatchJSONObject) throws {
        self.init(
            blockHeight: try o.uint64("block_height"),
            code: try o.uint32("code"),
            gasUsed: try o.int64("gas_used"))
    }

    /// The receipt JSON rs-sdk-ffi writes beside a refusal
    /// (`DashSDKError.refusal_receipt`, the shape a refused batch's `receipt`
    /// has), or `nil` for none, or for text that does not decode as one: an
    /// unreadable receipt must not replace the error it came with.
    init?(refusalReceipt json: UnsafePointer<CChar>?) {
        guard let json,
              let value = try? BatchJSONValue(json: String(cString: json)),
              let object = try? BatchJSONObject(value, path: "refusal_receipt"),
              let receipt = try? VerifiedTransactionReceipt(object)
        else {
            return nil
        }
        self = receipt
    }
}

extension BatchResponseMetadata {
    init(_ o: BatchJSONObject) throws {
        self.init(
            height: try o.uint64("height"),
            coreChainLockedHeight: try o.uint32("core_chain_locked_height"),
            epoch: try o.uint32("epoch"),
            timeMs: try o.uint64("time_ms"),
            protocolVersion: try o.uint32("protocol_version"),
            chainId: try o.string("chain_id"))
    }
}

extension StateEntry {
    init(_ o: BatchJSONObject) throws {
        self.init(
            key: try StateKey(json: o.value("key"), path: "\(o.path).key"),
            state: try EntryState(json: o.value("state"), path: "\(o.path).state"))
    }
}

extension BatchItemResult {
    init(_ item: BatchJSONObject) throws {
        self.init(
            itemIndex: try item.uint16("item_index"),
            kind: try BatchItemKind(json: item.value("kind"), path: "\(item.path).kind"),
            entries: try item.objects("entries").map(StateEntry.init))
    }
}

extension BatchStateBeforeBlock {
    init(_ o: BatchJSONObject) throws {
        self.init(
            items: try o.objects("items").map(BatchItemResult.init),
            batchEntries: try o.objects("batch_entries").map(StateEntry.init),
            ownerBalance: try o.optionalUInt64("owner_balance"),
            metadata: try BatchResponseMetadata(o.object("metadata")))
    }
}

extension BatchResult {
    /// The outcome `dash_sdk_batch_execute` returns, with the wallet's record
    /// when the wallet's call returned one beside it.
    init(_ o: BatchJSONObject, intent: BatchIntent?) throws {
        self.init(
            items: try o.objects("items").map(BatchItemResult.init),
            batchEntries: try o.objects("batch_entries").map(StateEntry.init),
            guarantee: try ProofGuarantee(json: o.value("guarantee"), path: "\(o.path).guarantee"),
            ownerBalance: try o.optionalUInt64("owner_balance"),
            metadata: try BatchResponseMetadata(o.object("metadata")),
            receipt: try o.optionalObject("receipt").map(VerifiedTransactionReceipt.init),
            intent: intent,
            stateBeforeBlock: try StateBeforeBlockVerification(
                json: o.value("state_before_block"), path: "\(o.path).state_before_block"))
    }

    /// The success JSON of `dash_sdk_batch_execute`: the outcome and any signed attempts.
    static func decode(sdkJSON json: String) throws -> BatchResult {
        let result = try BatchJSONObject(BatchJSONValue(json: json), path: "result")
        let intent = try result.optionalObject("intent").map { try BatchIntent($0) }
        return try BatchResult(result, intent: intent)
    }

    /// The success JSON of `platform_wallet_batch_execute`:
    /// `{"result": <outcome>, "intent": <the wallet's record>}`. The record
    /// and its wallet fields are required: without them the batch's attempts
    /// and nonces could not be reconciled.
    static func decode(walletJSON json: String) throws -> BatchResult {
        let envelope = try BatchJSONObject(BatchJSONValue(json: json), path: "$")
        let intent = try BatchIntent(envelope.object("intent"), requiringWalletRecord: true)
        return try BatchResult(envelope.object("result"), intent: intent)
    }
}
