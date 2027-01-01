package org.dashfoundation.dashsdk.batch

import java.util.Arrays
import java.util.Objects
import kotlinx.serialization.json.JsonObject

/**
 * The evidence of a wallet write's waits, as a `platform_wallet_*_with_wait_result`
 * function writes it (`packages/rs-platform-wallet-ffi/src/wait_result.rs`, which states the
 * contract, over `platform_wallet::WriteEvidence`): one [StepEvidence] per state transition
 * the write is made of, in the order they were sent. Port of Swift's `WalletWriteEvidence`
 * (`packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/WalletWriteEvidence.swift`).
 *
 * A write that returns a value and made no write of its own (an erase that submitted nothing, an
 * app transition that is not confirmed) has no steps: this call holds no result of a wait. That
 * never means that nothing was sent; the write's value decides whether to try again. A seed of
 * the shielded pool that found the pool at its target sent nothing, and its evidence has no steps.
 *
 * Each step is there, either with what this call's wait for it established
 * ([StepWait.Waited], the same [WaitEvidence] a typed write of the SDK returns) or with the
 * reason the call holds no result of a wait for it ([StepWait.Absent]). Rust verified the
 * waits and decided each entry; nothing was read from the network again to fill it in. This
 * type only carries it.
 */
data class WalletWriteEvidence(val steps: List<StepEvidence>) {
    /**
     * What this call's wait for [step] established (the first step of that name), or null
     * when the write has no such step or this call holds no result of a wait for it. Rust's
     * `WriteEvidence::wait_of`.
     */
    fun waitEvidenceFor(step: WriteStep): WaitEvidence? =
        (steps.firstOrNull { it.step == step }?.wait as? StepWait.Waited)?.evidence
}

/**
 * A wallet write's value with the evidence of its waits (Rust's `platform_wallet::Written`).
 * Each wallet `...WithWaitResult` method whose plain form returns a value returns one; one
 * whose plain form returns nothing returns its [WalletWriteEvidenceResult] alone. Port of
 * Swift's `WalletWriteResult`.
 *
 * A returned result means the write succeeded, and [value] is what the plain form returns.
 * The evidence is read apart from it: [evidence] says why there is none to read when there is
 * none, and [value] stands all the same. A thrown error is the plain form's: it does not by
 * itself mean that nothing was sent. Read its payment class
 * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery] and
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) and resolve the
 * wallet's pending operation
 * ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations]) before running
 * the write again.
 *
 * Two results are equal when their evidence is and their values are by content: a [value]
 * that is an array (a registration's `ByteArray` identity id) is compared and hashed by its
 * elements, as Swift's `Data` is, never by reference.
 */
class WalletWriteResult<out T>(val value: T, val evidence: WalletWriteEvidenceResult) {
    operator fun component1(): T = value

    operator fun component2(): WalletWriteEvidenceResult = evidence

    override fun equals(other: Any?): Boolean =
        other is WalletWriteResult<*> &&
            Objects.deepEquals(value, other.value) &&
            evidence == other.evidence

    override fun hashCode(): Int = 31 * Arrays.deepHashCode(arrayOf<Any?>(value)) + evidence.hashCode()

    override fun toString(): String {
        val shown = Arrays.deepToString(arrayOf<Any?>(value)).removeSurrounding("[", "]")
        return "WalletWriteResult(value=$shown, evidence=$evidence)"
    }
}

/**
 * What a successful wallet write's `...WithWaitResult` call handed back of its evidence: the
 * [WalletWriteEvidence], or why there is none to read. Port of Swift's
 * `Result<WalletWriteEvidence, WalletWriteEvidenceError>`.
 *
 * It never fails the write: the call's result code alone says that the write succeeded, and
 * nothing about its evidence takes that back.
 */
sealed interface WalletWriteEvidenceResult {
    /** The evidence, or null for [NotWritten] and [Unreadable]. */
    val evidenceOrNull: WalletWriteEvidence?
        get() = (this as? Available)?.evidence

    /** The evidence the call wrote. */
    data class Available(val evidence: WalletWriteEvidence) : WalletWriteEvidenceResult

    /**
     * No evidence reached the SDK. Rust writes it for every successful write, so this is a bug
     * on the Rust side, which logs it, or a JVM that could not hold its text. A typed write's
     * [WaitEvidenceResult] gives the same reason, and so does a [BatchOutcome] for the outcome of
     * a batch.
     */
    data object NotWritten : WalletWriteEvidenceResult, WaitEvidenceResult, BatchOutcome

    /**
     * The call wrote evidence this SDK version cannot read: not the object the contract
     * describes. [reason] says what did not read. A typed write's [WaitEvidenceResult] gives the
     * same reason, and so does a [BatchOutcome] for the outcome of a batch.
     */
    data class Unreadable(val reason: String) : WalletWriteEvidenceResult, WaitEvidenceResult, BatchOutcome
}

/** One state transition of a wallet write and what the call knows of the wait for it. */
data class StepEvidence(val step: WriteStep, val wait: StepWait)

/**
 * Which of a wallet write's state transitions a step is, by the name Rust writes for it
 * (`platform_wallet::WriteStep::name`). A step is named for what its transition does in the
 * write, so two transitions of one kind in the same write usually have different names; a seed of
 * the shielded pool is the exception, with one `shield_from_asset_lock` step per batch (below). A
 * name this SDK version does not know is [Other], kept as it was written.
 *
 * Steps are added with each wallet version, and each SDK version names the ones it knows, so a new
 * SDK version can add objects to this interface. Match a step with an `else` branch: [Other] covers
 * a name this SDK version does not know, not the named steps a later SDK version adds, so a `when`
 * that lists every step stops compiling when one is added.
 *
 * This SDK knows the steps of the writes it has forms for: those of the identity credit writes,
 * the document writes, the token writes, the data contract writes, the contract fee claim, the
 * app transition, the identity key updates, the DPNS registration, marketplace and give-up, the
 * proposal writes, contract moderation, the masternode vote and withdrawals, the fee share
 * writes, the Platform address writes (transfers, withdrawals and fundings from an asset lock),
 * the shielded spends and shields, the writes of a token's shielded pool, the shielded writes
 * that hold an asset lock, the DashPay writes that publish a document or claim an invitation,
 * and the DashPay writes paid from the shielded pool (the private contact requests and their
 * accepts, the requests through a key exchange and their accept, and the private document
 * entry). A step of a write this SDK has no form for yet, or one a later wallet adds, reads as
 * [Other]. [Other] is an ordinary result, not an error: the step's wait or reason is read in full
 * beside it.
 *
 * Several writes share a step name: the DPNS marketplace and the proposal writes are document
 * writes and name their steps as those do (`document_set_price`, `document_create`, ...), the six
 * moderation writes all name `contract_user_moderation`, a masternode withdrawal names
 * `identity_credit_withdrawal`, a shielded tip names `shielded_transfer`, and the fundings of the
 * shielded pool from an asset lock (a funding, its resume, a wallet drain) all name
 * `shield_from_asset_lock`. A DashPay accept names its reply's step (`dashpay_contact_request`,
 * `dashpay_private_contact_request` or `dashpay_key_exchange_contact_request`), and an invitation
 * claim `identity_create`. A private send or reply that a public request answered names
 * `dashpay_contact_request`, as a public send does. A write made of more than one step (a DPNS
 * registration) lists them in the order they were sent; look a step up by name
 * ([WalletWriteEvidence.waitEvidenceFor]), never by position, because a step may be absent or
 * missing.
 *
 * One write repeats a name: a seed of the shielded pool sends one transition per batch, so its
 * evidence has one `shield_from_asset_lock` step per batch, in the order the batches were sent.
 * [WalletWriteEvidence.waitEvidenceFor] finds the first batch only; read [WalletWriteEvidence.steps]
 * for the others.
 */
sealed interface WriteStep {
    /** The step's name as Rust wrote it. */
    val name: String

    /** The identity create paid by an asset lock. */
    data object IdentityCreate : WriteStep {
        override val name: String get() = "identity_create"
    }

    /** The identity create paid from Platform addresses. */
    data object IdentityCreateFromAddresses : WriteStep {
        override val name: String get() = "identity_create_from_addresses"
    }

    /** The identity top-up paid by an asset lock. */
    data object IdentityTopUp : WriteStep {
        override val name: String get() = "identity_top_up"
    }

    /** The identity top-up paid from Platform addresses. */
    data object IdentityTopUpFromAddresses : WriteStep {
        override val name: String get() = "identity_top_up_from_addresses"
    }

    /** The credit transfer from an identity to another identity. */
    data object IdentityCreditTransfer : WriteStep {
        override val name: String get() = "identity_credit_transfer"
    }

    /** The credit transfer from an identity to Platform addresses. */
    data object IdentityCreditTransferToAddresses : WriteStep {
        override val name: String get() = "identity_credit_transfer_to_addresses"
    }

    /** The credit withdrawal from an identity to a Core address. */
    data object IdentityCreditWithdrawal : WriteStep {
        override val name: String get() = "identity_credit_withdrawal"
    }

    /** The document create. */
    data object DocumentCreate : WriteStep {
        override val name: String get() = "document_create"
    }

    /** The document replace. */
    data object DocumentReplace : WriteStep {
        override val name: String get() = "document_replace"
    }

    /** The document delete. */
    data object DocumentDelete : WriteStep {
        override val name: String get() = "document_delete"
    }

    /** The document erase. */
    data object DocumentErase : WriteStep {
        override val name: String get() = "document_erase"
    }

    /** The document transfer to another identity. */
    data object DocumentTransfer : WriteStep {
        override val name: String get() = "document_transfer"
    }

    /** The setting of a document's price. */
    data object DocumentSetPrice : WriteStep {
        override val name: String get() = "document_set_price"
    }

    /** The document purchase. */
    data object DocumentPurchase : WriteStep {
        override val name: String get() = "document_purchase"
    }

    /** The token claim of a distribution. */
    data object TokenClaim : WriteStep {
        override val name: String get() = "token_claim"
    }

    /** The token mint. */
    data object TokenMint : WriteStep {
        override val name: String get() = "token_mint"
    }

    /** The token burn. */
    data object TokenBurn : WriteStep {
        override val name: String get() = "token_burn"
    }

    /** The freeze of an identity's token balance. */
    data object TokenFreeze : WriteStep {
        override val name: String get() = "token_freeze"
    }

    /** The unfreeze of an identity's token balance. */
    data object TokenUnfreeze : WriteStep {
        override val name: String get() = "token_unfreeze"
    }

    /** The destruction of frozen token funds. */
    data object TokenDestroyFrozenFunds : WriteStep {
        override val name: String get() = "token_destroy_frozen_funds"
    }

    /** The pause of a token (an emergency action). */
    data object TokenPause : WriteStep {
        override val name: String get() = "token_pause"
    }

    /** The resume of a token (an emergency action). */
    data object TokenResume : WriteStep {
        override val name: String get() = "token_resume"
    }

    /** The direct purchase of tokens. */
    data object TokenDirectPurchase : WriteStep {
        override val name: String get() = "token_direct_purchase"
    }

    /** The setting of a token's direct-purchase price, one price or tiers. */
    data object TokenSetPrice : WriteStep {
        override val name: String get() = "token_set_price"
    }

    /** The token transfer. */
    data object TokenTransfer : WriteStep {
        override val name: String get() = "token_transfer"
    }

    /** The update of a token's configuration. */
    data object TokenConfigUpdate : WriteStep {
        override val name: String get() = "token_config_update"
    }

    /** The data contract create. */
    data object DataContractCreate : WriteStep {
        override val name: String get() = "data_contract_create"
    }

    /** The data contract update. */
    data object DataContractUpdate : WriteStep {
        override val name: String get() = "data_contract_update"
    }

    /** The claim of a contract's fee pot. */
    data object ContractFeeClaim : WriteStep {
        override val name: String get() = "contract_fee_claim"
    }

    /** The app transition a host submitted. */
    data object AppTransition : WriteStep {
        override val name: String get() = "app_transition"
    }

    /** The update of an identity's keys: keys added, keys disabled, or both. */
    data object IdentityUpdate : WriteStep {
        override val name: String get() = "identity_update"
    }

    /** The raise of the limits of one of an identity's keys. */
    data object IdentityKeyLimitsUpdate : WriteStep {
        override val name: String get() = "identity_key_limits_update"
    }

    /**
     * The delete of a pending DPNS preorder about to expire, before the name is preordered anew.
     */
    data object DpnsExpiringPreorderDelete : WriteStep {
        override val name: String get() = "dpns_expiring_preorder_delete"
    }

    /** The preorder of a DPNS name. */
    data object DpnsPreorder : WriteStep {
        override val name: String get() = "dpns_preorder"
    }

    /** The create of a DPNS name's domain, which registers the name. */
    data object DpnsDomain : WriteStep {
        override val name: String get() = "dpns_domain"
    }

    /** The delete of a DPNS name's domain, which gives the name up and frees it. */
    data object DpnsNameDelete : WriteStep {
        override val name: String get() = "dpns_name_delete"
    }

    /** The tombstone of a DPNS name, which gives the name up for good. */
    data object DpnsNameTombstone : WriteStep {
        override val name: String get() = "dpns_name_tombstone"
    }

    /** A moderation of a contract's user or document, or a step of a team's action on one. */
    data object ContractUserModeration : WriteStep {
        override val name: String get() = "contract_user_moderation"
    }

    /** The vote of a masternode. */
    data object MasternodeVote : WriteStep {
        override val name: String get() = "masternode_vote"
    }

    /** The transfer of fee shares of a contract to another identity. */
    data object FeeShareTransfer : WriteStep {
        override val name: String get() = "fee_share_transfer"
    }

    /** The offer of fee shares of a contract for sale. */
    data object FeeShareOffer : WriteStep {
        override val name: String get() = "fee_share_offer"
    }

    /** The withdrawal of an offer of fee shares. */
    data object FeeShareOfferWithdrawal : WriteStep {
        override val name: String get() = "fee_share_offer_withdrawal"
    }

    /** The purchase of fee shares another identity offers. */
    data object FeeSharePurchase : WriteStep {
        override val name: String get() = "fee_share_purchase"
    }

    /** The transfer of credits from Platform addresses to Platform addresses. */
    data object AddressFundsTransfer : WriteStep {
        override val name: String get() = "address_funds_transfer"
    }

    /** The withdrawal of credits from Platform addresses to a Core address. */
    data object AddressCreditWithdrawal : WriteStep {
        override val name: String get() = "address_credit_withdrawal"
    }

    /**
     * The funding of Platform addresses from an asset lock: a funding, its resume, an external
     * funding and the refund of one, which are the same transition.
     */
    data object AddressFundingFromAssetLock : WriteStep {
        override val name: String get() = "address_funding_from_asset_lock"
    }

    /** The shield of credits from Platform addresses into the shielded pool. */
    data object Shield : WriteStep {
        override val name: String get() = "shield"
    }

    /** The shield of credits from an identity's balance into the shielded pool. */
    data object ShieldFromIdentity : WriteStep {
        override val name: String get() = "shield_from_identity"
    }

    /** The shielded transfer from the pool to a shielded address, a tip included. */
    data object ShieldedTransfer : WriteStep {
        override val name: String get() = "shielded_transfer"
    }

    /** The unshield of credits from the pool to a Platform address. */
    data object Unshield : WriteStep {
        override val name: String get() = "unshield"
    }

    /** The withdrawal of credits from the pool to a Core address. */
    data object ShieldedWithdrawal : WriteStep {
        override val name: String get() = "shielded_withdrawal"
    }

    /** The create of an identity funded from the shielded pool. */
    data object IdentityCreateFromShieldedPool : WriteStep {
        override val name: String get() = "identity_create_from_shielded_pool"
    }

    /** The top-up of an identity from the shielded pool. */
    data object IdentityTopUpFromShieldedPool : WriteStep {
        override val name: String get() = "identity_top_up_from_shielded_pool"
    }

    /**
     * The shield of an asset lock's credits into the shielded pool: a funding from an asset lock,
     * its resume, a wallet drain and each batch of a seed of the pool.
     */
    data object ShieldFromAssetLock : WriteStep {
        override val name: String get() = "shield_from_asset_lock"
    }

    /** The purchase of tokens into their shielded pool, paid from the credit pool. */
    data object TokenPurchaseFromShieldedPool : WriteStep {
        override val name: String get() = "token_purchase_from_shielded_pool"
    }

    /** The transfer of tokens inside their shielded pool, its fee paid from the credit pool. */
    data object TokenShieldedTransferWithShieldedFee : WriteStep {
        override val name: String get() = "token_shielded_transfer_with_shielded_fee"
    }

    /** The unshield of tokens to an identity's balance, its fee paid from the credit pool. */
    data object TokenUnshieldWithShieldedFee : WriteStep {
        override val name: String get() = "token_unshield_with_shielded_fee"
    }

    /** The shield of an identity's tokens into the token's shielded pool. */
    data object TokenShield : WriteStep {
        override val name: String get() = "token_shield"
    }

    /** The purchase of tokens into their shielded pool, paid by an identity. */
    data object TokenDirectPurchaseToPool : WriteStep {
        override val name: String get() = "token_direct_purchase_to_pool"
    }

    /** The mint of tokens into their shielded pool. */
    data object TokenMintToPool : WriteStep {
        override val name: String get() = "token_mint_to_pool"
    }

    /** The transfer of tokens inside their shielded pool, its fee paid by an identity. */
    data object TokenShieldedTransfer : WriteStep {
        override val name: String get() = "token_shielded_transfer"
    }

    /** The unshield of tokens to an identity's balance, its fee paid by an identity. */
    data object TokenUnshield : WriteStep {
        override val name: String get() = "token_unshield"
    }

    /** The burn of tokens from their shielded pool. */
    data object TokenBurnFromPool : WriteStep {
        override val name: String get() = "token_burn_from_pool"
    }

    /**
     * The create of a DashPay contact request document: a request to an identity, or the reply
     * that accepts its request.
     */
    data object DashPayContactRequest : WriteStep {
        override val name: String get() = "dashpay_contact_request"
    }

    /** The create of the document an identity keeps its notes about a DashPay contact in. */
    data object DashPayContactInfoCreate : WriteStep {
        override val name: String get() = "dashpay_contact_info_create"
    }

    /** The replace of the document an identity keeps its notes about a DashPay contact in. */
    data object DashPayContactInfoReplace : WriteStep {
        override val name: String get() = "dashpay_contact_info_replace"
    }

    /** The create of an identity's DashPay profile. */
    data object DashPayProfileCreate : WriteStep {
        override val name: String get() = "dashpay_profile_create"
    }

    /** The replace of an identity's DashPay profile. */
    data object DashPayProfileReplace : WriteStep {
        override val name: String get() = "dashpay_profile_replace"
    }

    /**
     * The private document create, paid from the shielded pool, that appends a private DashPay
     * contact request: a request to an identity, or the reply that accepts its request.
     */
    data object DashPayPrivateContactRequest : WriteStep {
        override val name: String get() = "dashpay_private_contact_request"
    }

    /**
     * The private document create, paid from the shielded pool, that appends a DashPay contact
     * request through a key exchange, with the key exchange where the request starts one.
     */
    data object DashPayKeyExchangeContactRequest : WriteStep {
        override val name: String get() = "dashpay_key_exchange_contact_request"
    }

    /** The private document create, paid from the shielded pool, that appends a key exchange. */
    data object KeyExchange : WriteStep {
        override val name: String get() = "key_exchange"
    }

    /**
     * The private document create, paid from the shielded pool, that appends an entry to a
     * contract's private document type.
     */
    data object PrivateDocumentCreate : WriteStep {
        override val name: String get() = "private_document_create"
    }

    /** A step this SDK version does not know, by the name Rust wrote. */
    data class Other(override val name: String) : WriteStep

    companion object {
        private val known: Map<String, WriteStep> = listOf(
            IdentityCreate,
            IdentityCreateFromAddresses,
            IdentityTopUp,
            IdentityTopUpFromAddresses,
            IdentityCreditTransfer,
            IdentityCreditTransferToAddresses,
            IdentityCreditWithdrawal,
            DocumentCreate,
            DocumentReplace,
            DocumentDelete,
            DocumentErase,
            DocumentTransfer,
            DocumentSetPrice,
            DocumentPurchase,
            TokenClaim,
            TokenMint,
            TokenBurn,
            TokenFreeze,
            TokenUnfreeze,
            TokenDestroyFrozenFunds,
            TokenPause,
            TokenResume,
            TokenDirectPurchase,
            TokenSetPrice,
            TokenTransfer,
            TokenConfigUpdate,
            DataContractCreate,
            DataContractUpdate,
            ContractFeeClaim,
            AppTransition,
            IdentityUpdate,
            IdentityKeyLimitsUpdate,
            DpnsExpiringPreorderDelete,
            DpnsPreorder,
            DpnsDomain,
            DpnsNameDelete,
            DpnsNameTombstone,
            ContractUserModeration,
            MasternodeVote,
            FeeShareTransfer,
            FeeShareOffer,
            FeeShareOfferWithdrawal,
            FeeSharePurchase,
            AddressFundsTransfer,
            AddressCreditWithdrawal,
            AddressFundingFromAssetLock,
            Shield,
            ShieldFromIdentity,
            ShieldedTransfer,
            Unshield,
            ShieldedWithdrawal,
            IdentityCreateFromShieldedPool,
            IdentityTopUpFromShieldedPool,
            ShieldFromAssetLock,
            TokenPurchaseFromShieldedPool,
            TokenShieldedTransferWithShieldedFee,
            TokenUnshieldWithShieldedFee,
            TokenShield,
            TokenDirectPurchaseToPool,
            TokenMintToPool,
            TokenShieldedTransfer,
            TokenUnshield,
            TokenBurnFromPool,
            DashPayContactRequest,
            DashPayContactInfoCreate,
            DashPayContactInfoReplace,
            DashPayProfileCreate,
            DashPayProfileReplace,
            DashPayPrivateContactRequest,
            DashPayKeyExchangeContactRequest,
            KeyExchange,
            PrivateDocumentCreate,
        ).associateBy { it.name }

        /** The names of the steps this version knows. */
        internal val knownNames: Set<String> get() = known.keys

        /** The step Rust wrote as [name]; [Other] for a name this version does not know. */
        fun named(name: String): WriteStep = known[name] ?: Other(name)
    }
}

/** What a wallet write's call knows of the wait for one of its state transitions. */
sealed interface StepWait {
    /** This call waited for the transition's result, and the wait established [evidence]. */
    data class Waited(val evidence: WaitEvidence) : StepWait

    /** The step succeeded and this call holds no result of a wait for it, for [reason]. */
    data class Absent(val reason: AbsentWait) : StepWait
}

/**
 * Why a successful step of a wallet write carries no evidence of a wait, as Rust names it
 * and tags it (`platform_wallet::AbsentWait::name` and `tag`).
 *
 * The two later-read reasons differ in what the read shows: [ProvedByLaterRead] pins this call's
 * own transition, [EffectProvedByLaterRead] shows only the state it writes. A write picks between
 * them by how its success was proved. Each write's documentation says which reasons it can return.
 *
 * Reasons are added with wallet versions, as steps are. This version reads a reason it does not
 * know as [Other]; a later version may name it, so match with an `else` branch to keep compiling.
 */
sealed interface AbsentWait {
    /**
     * An earlier call sent the step's transition. This call found its result with a proved
     * read and took it over: it sent nothing and waited for nothing.
     */
    data object EarlierResultAdopted : AbsentWait

    /**
     * This call sent the transition and its wait returned no verified result. A proved read made
     * afterwards pins this call's own transition: a proved block holds exactly the bytes this call
     * sent, with result code 0. It executed, and no other transition can be meant.
     */
    data object ProvedByLaterRead : AbsentWait

    /**
     * This call sent the transition and its wait returned no verified result. Proved reads made
     * afterwards show the state the transition writes, and cannot tell this call's transition from
     * another that writes the same state, such as one from another device with the same seed or
     * from an earlier attempt. The effect is proved; which transition caused it is not.
     */
    data object EffectProvedByLaterRead : AbsentWait

    /** A reason this SDK version does not model, with its whole native object. */
    data class Other(val tag: Int, val payload: JsonObject) : AbsentWait
}
