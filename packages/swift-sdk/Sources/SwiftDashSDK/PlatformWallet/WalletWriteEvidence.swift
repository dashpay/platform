import DashSDKFFI
import Foundation

/// The evidence of a wallet write's waits, as a
/// `platform_wallet_*_with_wait_result` call writes it to
/// `wait_result_json_out` (Rust's `platform_wallet::WriteEvidence`).
///
/// One entry per state transition the write is made of, in the order they
/// were sent. Each entry is named by its step and holds what this call's wait
/// for that transition established, in the shape of the SDK's own writes
/// (``WaitEvidence``), or the reason this call has none. Rust verifies the
/// proofs and the receipts and gives every reason; nothing was read from the
/// network a second time to fill it in. This type only carries it.
public struct WalletWriteEvidence: Sendable, Equatable {
    /// The write's steps, in the order their transitions were sent.
    ///
    /// A seed pool run (`PlatformWalletManager.seedShieldedPoolNotes`) has one
    /// step per batch, all of the same name: read the list, not one step.
    ///
    /// Empty when the call succeeded and holds no result of a write: an
    /// erase that submitted nothing (`eraseDocumentAndObserve`), an app
    /// transition whose outcome is not confirmed (`submitAppTransition`), a
    /// refund of an unpayable funding called again only to store the record
    /// of the refund an earlier call sent
    /// (`ManagedPlatformAddressWallet.refundUnpayableExternalFunding`), a
    /// seed pool run that found the pool at its target and sent nothing, a
    /// DashPay contact request, public, private or through a key exchange,
    /// the wallet tracked as sent already, an accept whose reply the wallet
    /// tracked already, or a contact info edit stored and not published
    /// (`ManagedPlatformWallet.setDashPayContactInfo`).
    /// An empty list is evidence, not missing evidence: this call holds no
    /// result of a wait. It does not say that nothing was sent, nor that any
    /// call waited. An app transition that is `pending` may have reached a
    /// node, that refund went through, and that request or reply may have
    /// been sent by another call or another device, so the write's value
    /// (``DocumentEraseOutcome``, ``AppTransitionOutcome``,
    /// ``ContactRequestOutcome``) decides whether anything was sent and
    /// whether to submit again, never the empty list.
    public let steps: [WalletWriteStepEvidence]

    public init(steps: [WalletWriteStepEvidence]) {
        self.steps = steps
    }

    /// What this call's wait for `step` established (the first step of that
    /// name), or `nil` when the write has no such step or this call holds no
    /// result of a wait for it. Rust's `WriteEvidence::wait_of`. For a write
    /// with several steps of one name, a seed pool run's batches, it is the
    /// first one's: read ``steps`` for the others.
    public func waitEvidence(for step: WalletWriteStep) -> WaitEvidence? {
        guard case .waited(let evidence)? = steps.first(where: { $0.step == step })?.wait else {
            return nil
        }
        return evidence
    }

    init(_ o: BatchJSONObject) throws {
        self.init(steps: try o.objects("steps").map(WalletWriteStepEvidence.init))
    }

    /// The evidence in the JSON a `platform_wallet_*_with_wait_result` call
    /// writes. A step name or an absent reason this SDK version does not know
    /// is kept as it came (``WalletWriteStep/other(_:)``,
    /// ``WalletWriteAbsentWait/other(_:)``); text that is not the object the
    /// contract describes throws.
    public static func decode(json: String) throws -> WalletWriteEvidence {
        try WalletWriteEvidence(BatchJSONObject(BatchJSONValue(json: json), path: "evidence"))
    }

    /// The evidence a successful `platform_wallet_*_with_wait_result` call
    /// wrote to its output, or why there is none to read. Never throws: the
    /// call's result code alone says that the write succeeded, so nothing in
    /// the output turns it into a failure. The caller still owns `pointer` and
    /// frees it with `platform_wallet_string_free`.
    static func read(
        _ pointer: UnsafeMutablePointer<CChar>?
    ) -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        WaitEvidenceError.read(pointer, decode: decode(json:))
    }
}

/// Why a wallet write that succeeded hands out no ``WalletWriteEvidence``:
/// the same type, and the same two cases, as an SDK write's
/// (``WaitEvidenceError``). The write's value stands either way: Rust reported
/// success, and that is never taken back for its evidence.
public typealias WalletWriteEvidenceError = WaitEvidenceError

/// The evidence of one state transition of a wallet write (Rust's
/// `platform_wallet::StepEvidence`).
public struct WalletWriteStepEvidence: Sendable, Equatable {
    /// Which of the write's transitions this is.
    public let step: WalletWriteStep
    /// What this call's wait for it established, or why there is none.
    public let wait: WalletWriteStepWait

    public init(step: WalletWriteStep, wait: WalletWriteStepWait) {
        self.step = step
        self.wait = wait
    }

    /// Both `wait_result` and `absent` are written, and exactly one of them is
    /// set: the other is null. A step that leaves either key out is not the
    /// object Rust writes.
    init(_ o: BatchJSONObject) throws {
        let step = WalletWriteStep(name: try o.string("step"))
        try o.requirePresent("wait_result", "absent")
        switch (o.isNull("wait_result"), o.isNull("absent")) {
        case (false, true):
            self.init(step: step, wait: .waited(try WaitEvidence(o.object("wait_result"))))
        case (true, false):
            self.init(step: step, wait: .absent(try WalletWriteAbsentWait(
                json: o.value("absent"), path: "\(o.path).absent")))
        default:
            throw BatchJSONShapeError(
                description: "\(o.path): expected exactly one of wait_result and absent")
        }
    }
}

/// What a wallet write knows of the wait for one of its state transitions
/// (Rust's `platform_wallet::StepWait`).
public enum WalletWriteStepWait: Sendable, Equatable {
    /// This call waited for the transition's result, and the wait established
    /// this.
    case waited(WaitEvidence)
    /// The step succeeded and this call holds no result of a wait for it.
    case absent(WalletWriteAbsentWait)
}

/// Why a successful step of a wallet write carries no evidence of a wait, as
/// Rust gives it (`platform_wallet::AbsentWait`, by its name and its tag).
public enum WalletWriteAbsentWait: Sendable, Equatable {
    /// An earlier call sent the step's transition. This call found its result
    /// with a proved read and took it over: it sent nothing and waited for
    /// nothing.
    ///
    /// For a DashPay contact request or its reply
    /// (``WalletWriteStep/dashpayContactRequest``) the read returned the very
    /// request the call hands out, kind included: a private send, or a reply
    /// paid from the shielded pool, answered by a public request this call's
    /// read returned carries this step and reason too. For an invitation claim
    /// (``WalletWriteStep/identityCreate``) the read returned an identity at
    /// the invitation's id with exactly the submitted keys, after this call's
    /// one submission was refused outright. The read shows what is on Platform, not which
    /// transition put it there.
    case earlierResultAdopted
    /// This call sent the transition, and its wait returned no verified result
    /// (it failed, or the node that refused the transition was not waited on).
    /// A proved read made afterwards pins this call's own transition: a proved
    /// block holds exactly the bytes this call sent, with result code 0. It
    /// executed, and no other transition can be meant.
    ///
    /// A submit of an app transition, an identity credit transfer, and a
    /// transfer or a withdrawal from Platform addresses are shown executed by
    /// that block alone, so this is the only reason they carry. An identity
    /// credit withdrawal, a shield from an identity or from Platform
    /// addresses, and a registration or a shield paid by an asset lock carry it
    /// when that block showed them, and ``effectProvedByLaterRead`` when only
    /// their effect was read.
    case provedByLaterRead
    /// This call sent the transition, and its wait returned no verified result.
    /// Proved reads made afterwards show the state the transition writes, and
    /// cannot tell this call's transition from another that writes the same
    /// state: another device with the same seed, or an earlier attempt. The
    /// effect is proved; which transition caused it is not.
    ///
    /// A write takes this reason or ``provedByLaterRead`` by what its read
    /// showed, not by which write it is. What each read shows:
    ///
    /// - An identity create from the shielded pool
    ///   (``WalletWriteStep/identityCreateFromShieldedPool``), always this
    ///   reason: an identity at the id the spent notes derive, holding every
    ///   submitted key.
    /// - A shield paid by an asset lock
    ///   (``WalletWriteStep/shieldFromAssetLock``): the lock is consumed and the
    ///   pool records the nullifiers of its bundle as spent, or a proved block
    ///   holds an attempt an earlier call may have sent. For a wallet drain, or
    ///   a resume of a drain's lock, also the lock consumed alone, by this
    ///   call's submission or by something else.
    /// - An invitation claim (``WalletWriteStep/identityCreate``), always this
    ///   reason: Platform refused the claim after a submission of this call
    ///   whose result is not known, and the read found an identity at the
    ///   invitation's id with exactly the submitted keys, which an earlier
    ///   claim leaves as well.
    /// - An identity credit withdrawal
    ///   (``WalletWriteStep/identityCreditWithdrawal``): the nonce it signed is
    ///   used and Platform stores a withdrawal document with its amount and
    ///   script.
    /// - A shield from an identity (``WalletWriteStep/shieldFromIdentity``) or
    ///   from Platform addresses (``WalletWriteStep/shield``): the nonces it
    ///   signed are used and the pool records the nullifiers of its bundle as
    ///   spent.
    /// - A registration paid by an asset lock
    ///   (``WalletWriteStep/identityCreate``): an identity at the lock's id that
    ///   holds a key this call signed, which another registration paid by the
    ///   same lock would leave as well.
    case effectProvedByLaterRead
    /// A reason this SDK version does not know, with the name, the tag and the
    /// other fields it came with.
    case other(BatchOtherValue)

    private static let names: [UInt16: String] = [
        0: "earlier_result_adopted", 1: "proved_by_later_read", 2: "effect_proved_by_later_read",
    ]

    init(json value: BatchJSONValue, path: String) throws {
        self = try readTagged(value, path: path, known: Self.names, typed: { tag, _ in
            switch tag {
            case 0: return .earlierResultAdopted
            case 1: return .provedByLaterRead
            default: return .effectProvedByLaterRead
            }
        }, other: { .other($0) })
    }
}

/// The state transition a step of a wallet write is, named for what it does in
/// the write (Rust's `platform_wallet::WriteStep`, written by its name). Two
/// transitions of one kind in the same write usually have different names;
/// a seed pool run is the exception, with one `shieldFromAssetLock` step
/// per batch.
public enum WalletWriteStep: Sendable, Equatable, Hashable {
    /// The identity create paid by an asset lock.
    case identityCreate
    /// The identity create paid from Platform addresses.
    case identityCreateFromAddresses
    /// The identity top-up paid by an asset lock.
    case identityTopUp
    /// The identity top-up paid from Platform addresses.
    case identityTopUpFromAddresses
    /// The credit transfer from an identity to another identity.
    case identityCreditTransfer
    /// The credit transfer from an identity to Platform addresses.
    case identityCreditTransferToAddresses
    /// The credit withdrawal from an identity to a Core address.
    case identityCreditWithdrawal
    /// The create of a document.
    case documentCreate
    /// The replace of a stored document.
    case documentReplace
    /// The delete of a document, by its id or by its values.
    case documentDelete
    /// The erase of a chunk of the retained revisions of a deleted document.
    case documentErase
    /// The transfer of a document to another identity.
    case documentTransfer
    /// The update of the price a document is for sale at.
    case documentSetPrice
    /// The purchase of a document that is for sale.
    case documentPurchase
    /// The claim of a token distribution.
    case tokenClaim
    /// The mint of tokens.
    case tokenMint
    /// The burn of tokens.
    case tokenBurn
    /// The freeze of an identity's tokens.
    case tokenFreeze
    /// The unfreeze of an identity's tokens.
    case tokenUnfreeze
    /// The destruction of an identity's frozen tokens.
    case tokenDestroyFrozenFunds
    /// The emergency action that pauses a token.
    case tokenPause
    /// The emergency action that resumes a paused token.
    case tokenResume
    /// The purchase of tokens at the price their contract sells them for.
    case tokenDirectPurchase
    /// The update of the price a token is sold for.
    case tokenSetPrice
    /// The transfer of tokens to another identity.
    case tokenTransfer
    /// The update of one item of a token's configuration.
    case tokenConfigUpdate
    /// The create of a data contract.
    case dataContractCreate
    /// The update of a data contract.
    case dataContractUpdate
    /// The claim of one of a data contract's fee pots.
    case contractFeeClaim
    /// The signed transition an app built, of whatever kind it is.
    case appTransition
    /// The update of an identity's keys.
    case identityUpdate
    /// The raise of the limits of one of an identity's keys.
    case identityKeyLimitsUpdate
    /// The delete of a pending DPNS preorder about to expire, before the
    /// name is preordered anew.
    case dpnsExpiringPreorderDelete
    /// The preorder of a DPNS name.
    case dpnsPreorder
    /// The create of a DPNS name's domain, which registers the name.
    case dpnsDomain
    /// The delete of a DPNS name's domain, which gives the name up and frees
    /// it.
    case dpnsNameDelete
    /// The tombstone of a DPNS name, which gives the name up for good.
    case dpnsNameTombstone
    /// A moderation of a contract's user or document, or a step of a team's
    /// action on one.
    case contractUserModeration
    /// The vote of a masternode.
    case masternodeVote
    /// The transfer of fee shares of a contract to another identity.
    case feeShareTransfer
    /// The offer of fee shares of a contract for sale.
    case feeShareOffer
    /// The withdrawal of an offer of fee shares.
    case feeShareOfferWithdrawal
    /// The purchase of fee shares another identity offers.
    case feeSharePurchase
    /// The transfer of credits from Platform addresses to Platform
    /// addresses.
    case addressFundsTransfer
    /// The withdrawal of credits from Platform addresses to a Core address.
    case addressCreditWithdrawal
    /// The funding of Platform addresses from an asset lock.
    case addressFundingFromAssetLock
    /// The shield of credits from Platform addresses into the shielded pool.
    case shield
    /// The shield of credits from an identity's balance into the shielded pool.
    case shieldFromIdentity
    /// The transfer of credits inside the shielded pool, a tip included.
    case shieldedTransfer
    /// The unshield of credits from the shielded pool to a Platform address.
    case unshield
    /// The withdrawal of credits from the shielded pool to a Core address.
    case shieldedWithdrawal
    /// The identity create paid from the shielded pool.
    case identityCreateFromShieldedPool
    /// The identity top-up paid from the shielded pool.
    case identityTopUpFromShieldedPool
    /// The shield of an asset lock's credits into the shielded pool.
    case shieldFromAssetLock
    /// The purchase of tokens into their shielded pool, paid from the credit
    /// pool.
    case tokenPurchaseFromShieldedPool
    /// The transfer of tokens inside their shielded pool, its fee paid from the
    /// credit pool.
    case tokenShieldedTransferWithShieldedFee
    /// The unshield of tokens to an identity's balance, its fee paid from the
    /// credit pool.
    case tokenUnshieldWithShieldedFee
    /// The shield of an identity's tokens into the token's shielded pool.
    case tokenShield
    /// The purchase of tokens into their shielded pool, paid by an identity.
    case tokenDirectPurchaseToPool
    /// The mint of tokens into their shielded pool.
    case tokenMintToPool
    /// The transfer of tokens inside their shielded pool, its fee paid by an
    /// identity.
    case tokenShieldedTransfer
    /// The unshield of tokens to an identity's balance, its fee paid by an
    /// identity.
    case tokenUnshield
    /// The burn of tokens from their shielded pool.
    case tokenBurnFromPool
    /// The create of a DashPay contact request document: a request to an
    /// identity, or the reply that accepts its request.
    case dashpayContactRequest
    /// The create of the document an identity keeps its notes about a DashPay
    /// contact in.
    case dashpayContactInfoCreate
    /// The replace of the document an identity keeps its notes about a DashPay
    /// contact in.
    case dashpayContactInfoReplace
    /// The create of an identity's DashPay profile.
    case dashpayProfileCreate
    /// The replace of an identity's DashPay profile.
    case dashpayProfileReplace
    /// The private document create, paid from the shielded pool, that appends a
    /// private DashPay contact request: a request to an identity, or the reply
    /// that accepts its request.
    case dashpayPrivateContactRequest
    /// The private document create, paid from the shielded pool, that appends a
    /// DashPay contact request through a key exchange, with the key exchange
    /// where the request starts one.
    case dashpayKeyExchangeContactRequest
    /// The private document create, paid from the shielded pool, that appends a
    /// key exchange.
    case keyExchange
    /// The private document create, paid from the shielded pool, that appends
    /// an entry to a contract's private document type.
    case privateDocumentCreate
    /// A step this SDK version does not know, by the name Rust wrote.
    /// ``init(name:)`` never puts a known name here.
    case other(String)

    /// Every step this SDK version knows, in the order of Rust's `WriteStep`.
    static let known: [WalletWriteStep] = [
        .identityCreate,
        .identityCreateFromAddresses,
        .identityTopUp,
        .identityTopUpFromAddresses,
        .identityCreditTransfer,
        .identityCreditTransferToAddresses,
        .identityCreditWithdrawal,
        .documentCreate,
        .documentReplace,
        .documentDelete,
        .documentErase,
        .documentTransfer,
        .documentSetPrice,
        .documentPurchase,
        .tokenClaim,
        .tokenMint,
        .tokenBurn,
        .tokenFreeze,
        .tokenUnfreeze,
        .tokenDestroyFrozenFunds,
        .tokenPause,
        .tokenResume,
        .tokenDirectPurchase,
        .tokenSetPrice,
        .tokenTransfer,
        .tokenConfigUpdate,
        .dataContractCreate,
        .dataContractUpdate,
        .contractFeeClaim,
        .appTransition,
        .identityUpdate,
        .identityKeyLimitsUpdate,
        .dpnsExpiringPreorderDelete,
        .dpnsPreorder,
        .dpnsDomain,
        .dpnsNameDelete,
        .dpnsNameTombstone,
        .contractUserModeration,
        .masternodeVote,
        .feeShareTransfer,
        .feeShareOffer,
        .feeShareOfferWithdrawal,
        .feeSharePurchase,
        .addressFundsTransfer,
        .addressCreditWithdrawal,
        .addressFundingFromAssetLock,
        .shield,
        .shieldFromIdentity,
        .shieldedTransfer,
        .unshield,
        .shieldedWithdrawal,
        .identityCreateFromShieldedPool,
        .identityTopUpFromShieldedPool,
        .shieldFromAssetLock,
        .tokenPurchaseFromShieldedPool,
        .tokenShieldedTransferWithShieldedFee,
        .tokenUnshieldWithShieldedFee,
        .tokenShield,
        .tokenDirectPurchaseToPool,
        .tokenMintToPool,
        .tokenShieldedTransfer,
        .tokenUnshield,
        .tokenBurnFromPool,
        .dashpayContactRequest,
        .dashpayContactInfoCreate,
        .dashpayContactInfoReplace,
        .dashpayProfileCreate,
        .dashpayProfileReplace,
        .dashpayPrivateContactRequest,
        .dashpayKeyExchangeContactRequest,
        .keyExchange,
        .privateDocumentCreate,
    ]

    /// The step Rust names `name`: its case when this SDK version knows it,
    /// otherwise ``other(_:)`` with the name as it came.
    public init(name: String) {
        self = Self.known.first { $0.name == name } ?? .other(name)
    }

    /// The name Rust writes the step with (stable, in snake case).
    public var name: String {
        switch self {
        case .identityCreate: return "identity_create"
        case .identityCreateFromAddresses: return "identity_create_from_addresses"
        case .identityTopUp: return "identity_top_up"
        case .identityTopUpFromAddresses: return "identity_top_up_from_addresses"
        case .identityCreditTransfer: return "identity_credit_transfer"
        case .identityCreditTransferToAddresses: return "identity_credit_transfer_to_addresses"
        case .identityCreditWithdrawal: return "identity_credit_withdrawal"
        case .documentCreate: return "document_create"
        case .documentReplace: return "document_replace"
        case .documentDelete: return "document_delete"
        case .documentErase: return "document_erase"
        case .documentTransfer: return "document_transfer"
        case .documentSetPrice: return "document_set_price"
        case .documentPurchase: return "document_purchase"
        case .tokenClaim: return "token_claim"
        case .tokenMint: return "token_mint"
        case .tokenBurn: return "token_burn"
        case .tokenFreeze: return "token_freeze"
        case .tokenUnfreeze: return "token_unfreeze"
        case .tokenDestroyFrozenFunds: return "token_destroy_frozen_funds"
        case .tokenPause: return "token_pause"
        case .tokenResume: return "token_resume"
        case .tokenDirectPurchase: return "token_direct_purchase"
        case .tokenSetPrice: return "token_set_price"
        case .tokenTransfer: return "token_transfer"
        case .tokenConfigUpdate: return "token_config_update"
        case .dataContractCreate: return "data_contract_create"
        case .dataContractUpdate: return "data_contract_update"
        case .contractFeeClaim: return "contract_fee_claim"
        case .appTransition: return "app_transition"
        case .identityUpdate: return "identity_update"
        case .identityKeyLimitsUpdate: return "identity_key_limits_update"
        case .dpnsExpiringPreorderDelete: return "dpns_expiring_preorder_delete"
        case .dpnsPreorder: return "dpns_preorder"
        case .dpnsDomain: return "dpns_domain"
        case .dpnsNameDelete: return "dpns_name_delete"
        case .dpnsNameTombstone: return "dpns_name_tombstone"
        case .contractUserModeration: return "contract_user_moderation"
        case .masternodeVote: return "masternode_vote"
        case .feeShareTransfer: return "fee_share_transfer"
        case .feeShareOffer: return "fee_share_offer"
        case .feeShareOfferWithdrawal: return "fee_share_offer_withdrawal"
        case .feeSharePurchase: return "fee_share_purchase"
        case .addressFundsTransfer: return "address_funds_transfer"
        case .addressCreditWithdrawal: return "address_credit_withdrawal"
        case .addressFundingFromAssetLock: return "address_funding_from_asset_lock"
        case .shield: return "shield"
        case .shieldFromIdentity: return "shield_from_identity"
        case .shieldedTransfer: return "shielded_transfer"
        case .unshield: return "unshield"
        case .shieldedWithdrawal: return "shielded_withdrawal"
        case .identityCreateFromShieldedPool: return "identity_create_from_shielded_pool"
        case .identityTopUpFromShieldedPool: return "identity_top_up_from_shielded_pool"
        case .shieldFromAssetLock: return "shield_from_asset_lock"
        case .tokenPurchaseFromShieldedPool: return "token_purchase_from_shielded_pool"
        case .tokenShieldedTransferWithShieldedFee: return "token_shielded_transfer_with_shielded_fee"
        case .tokenUnshieldWithShieldedFee: return "token_unshield_with_shielded_fee"
        case .tokenShield: return "token_shield"
        case .tokenDirectPurchaseToPool: return "token_direct_purchase_to_pool"
        case .tokenMintToPool: return "token_mint_to_pool"
        case .tokenShieldedTransfer: return "token_shielded_transfer"
        case .tokenUnshield: return "token_unshield"
        case .tokenBurnFromPool: return "token_burn_from_pool"
        case .dashpayContactRequest: return "dashpay_contact_request"
        case .dashpayContactInfoCreate: return "dashpay_contact_info_create"
        case .dashpayContactInfoReplace: return "dashpay_contact_info_replace"
        case .dashpayProfileCreate: return "dashpay_profile_create"
        case .dashpayProfileReplace: return "dashpay_profile_replace"
        case .dashpayPrivateContactRequest: return "dashpay_private_contact_request"
        case .dashpayKeyExchangeContactRequest: return "dashpay_key_exchange_contact_request"
        case .keyExchange: return "key_exchange"
        case .privateDocumentCreate: return "private_document_create"
        case .other(let name): return name
        }
    }
}

/// A wallet write's value with the evidence of its waits (Rust's
/// `platform_wallet::Written`). Each wallet `...WithWaitResult` write whose
/// plain form returns a value returns one; one whose plain form returns
/// nothing returns its `evidence` alone.
///
/// A returned result means the write succeeded. Its evidence is read apart
/// from it: `.failure` says why there is none to read
/// (``WalletWriteEvidenceError``), and the value stands all the same. A thrown
/// error is the plain call's: it does not by itself mean that nothing was
/// sent, so read its payment class (`PlatformWalletError.payment`) before
/// running the write again.
public struct WalletWriteResult<Value> {
    /// What the write's plain form returns.
    public let value: Value
    /// What the write's waits established, or why the call handed out none.
    public let evidence: Result<WalletWriteEvidence, WalletWriteEvidenceError>

    public init(value: Value, evidence: Result<WalletWriteEvidence, WalletWriteEvidenceError>) {
        self.value = value
        self.evidence = evidence
    }
}

extension WalletWriteResult: Sendable where Value: Sendable {}
extension WalletWriteResult: Equatable where Value: Equatable {}

extension WaitEvidenceRequest where Evidence == Result<WalletWriteEvidence, WalletWriteEvidenceError> {
    /// For a wallet `...WithWaitResult` method: the evidence the call wrote is
    /// read (``WalletWriteEvidence/read(_:)``), and reading it never fails the
    /// write.
    static var keepWalletWrite: WaitEvidenceRequest<Result<WalletWriteEvidence, WalletWriteEvidenceError>> {
        WaitEvidenceRequest(wanted: true) { WalletWriteEvidence.read($0) }
    }
}

extension WaitEvidenceRequest {
    /// The body of one wallet write's C call, shared by its plain and its
    /// `...WithWaitResult` method.
    ///
    /// Runs `call` with the `wait_result_json_out` this request passes (null
    /// for ``discard``), throws the call's error, then builds the write's value
    /// from the call's outputs with `value` and only then reads the evidence,
    /// which for a wallet write never throws. The string the call wrote is
    /// freed with `freeString` exactly once on every path, throws included;
    /// Rust leaves it null on failure.
    func walletCall<Value>(
        _ call: (UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) throws -> PlatformWalletFFIResult,
        value: () throws -> Value,
        freeString: (UnsafeMutablePointer<CChar>?) -> Void = { platform_wallet_string_free($0) }
    ) throws -> (value: Value, evidence: Evidence) {
        var json: UnsafeMutablePointer<CChar>?
        defer { freeString(json) }
        let result = try passing(&json, call)
        try result.check()
        let value = try value()
        return (value, read(json))
    }
}
