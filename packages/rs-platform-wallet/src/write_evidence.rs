//! The evidence of a wallet write: what the wait for each of its state transitions established.
//!
//! A wallet method that waits for a write returns [`Written`]: the value it always returned,
//! beside a [`WriteEvidence`]. The evidence has one entry per state transition the write is made
//! of, in the order they were sent, each named by its [`WriteStep`]. An entry is what this
//! call's wait for that transition established ([`WaitResult`], which is the SDK's
//! [`TypedWaitResult`] without a value), or the reason this call has none ([`AbsentWait`]).
//!
//! The evidence is what the wait returned and nothing else. No write reads the network a second
//! time to fill it in, and a step that succeeded without a wait of this call says so. A call
//! that returns a value and no result of a write has no step ([`WriteEvidence::none`]).

use crate::outbox::record::LandedBy;
use dash_sdk::platform::transition::broadcast::{StateTransitionWaitResult, TypedWaitResult};
use dpp::state_transition::proof_result::StateTransitionProofResult;

/// What one verified wait established about a state transition, beside the value the write
/// returns: the proof guarantee, the owner's balance, the response metadata, the verified
/// receipt and, from protocol version 16, the state of the transition's keys before its block.
pub type WaitResult = TypedWaitResult<()>;

/// A wallet write's value with the evidence of its waits.
#[derive(Debug, PartialEq)]
pub struct Written<T> {
    /// What the write returns.
    pub value: T,
    /// What the write's waits established.
    pub evidence: WriteEvidence,
}

impl<T> Written<T> {
    /// The value of a write of one state transition, `step`, with the evidence of its wait.
    pub fn waited(step: WriteStep, waited: TypedWaitResult<T>) -> Self {
        let (value, wait) = split_typed_wait(waited);
        Self {
            value,
            evidence: WriteEvidence::waited(step, wait),
        }
    }

    /// The same evidence beside another value.
    pub fn map<U>(self, value: impl FnOnce(T) -> U) -> Written<U> {
        Written {
            value: value(self.value),
            evidence: self.evidence,
        }
    }
}

/// What the waits of one wallet write established: one entry per state transition of the write,
/// in the order they were sent.
#[derive(Debug, PartialEq)]
pub struct WriteEvidence {
    steps: Vec<StepEvidence>,
}

impl WriteEvidence {
    /// The evidence of a write made of `steps`, in the order their transitions were sent.
    pub fn new(steps: Vec<StepEvidence>) -> Self {
        Self { steps }
    }

    /// The evidence of a call that returns a value and no result of a write: it sent no state
    /// transition, or the one it sent is not known to have executed. Such a call's value says
    /// which.
    pub fn none() -> Self {
        Self::new(Vec::new())
    }

    /// The evidence of a write of one state transition whose result this call waited for.
    pub fn waited(step: WriteStep, wait: WaitResult) -> Self {
        Self::new(vec![StepEvidence {
            step,
            wait: StepWait::Waited(wait),
        }])
    }

    /// The evidence of a write of one state transition that succeeded with no wait of this
    /// call, for `reason`.
    pub fn absent(step: WriteStep, reason: AbsentWait) -> Self {
        Self::new(vec![StepEvidence {
            step,
            wait: StepWait::Absent(reason),
        }])
    }

    /// The write's steps, in the order their transitions were sent.
    pub fn steps(&self) -> &[StepEvidence] {
        &self.steps
    }

    /// The write's steps, handed over: for a write made of other writes, which lists their
    /// steps after one another, in the order they were sent.
    pub fn into_steps(self) -> Vec<StepEvidence> {
        self.steps
    }

    /// What this call's wait for `step` established, when it waited for it. A write that sent
    /// several transitions of one kind lists a step of that name for each; this is the first,
    /// and [`Self::steps`] holds them all.
    pub fn wait_of(&self, step: WriteStep) -> Option<&WaitResult> {
        self.steps
            .iter()
            .find(|evidence| evidence.step == step)
            .and_then(|evidence| match &evidence.wait {
                StepWait::Waited(wait) => Some(wait),
                StepWait::Absent(_) => None,
            })
    }
}

/// The evidence of one state transition of a wallet write.
#[derive(Debug, PartialEq)]
pub struct StepEvidence {
    /// Which of the write's transitions this is.
    pub step: WriteStep,
    /// What this call's wait for it established, or why there is none.
    pub wait: StepWait,
}

/// What a write knows of the wait for one of its state transitions.
#[derive(Debug, PartialEq)]
pub enum StepWait {
    /// This call waited for the transition's result, and the wait established this.
    Waited(WaitResult),
    /// The step succeeded and this call holds no result of a wait for it.
    Absent(AbsentWait),
}

/// Why a successful step of a write carries no evidence of a wait.
///
/// The two reasons of a step this call sent differ in what the proved read behind them shows,
/// and a write picks between them by that, not by which write it is
/// ([`Self::of_sent_and_landed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsentWait {
    /// An earlier call sent the step's transition. This call found its result with a proved
    /// read and took it over: it sent nothing and waited for nothing.
    EarlierResultAdopted,
    /// This call sent the transition, and its wait returned no verified result (it failed, or
    /// the node that refused the transition was not waited on). A proved read made afterwards
    /// pins this call's own transition: a proved block holds exactly the bytes this call
    /// sent, with result code 0. It executed, and no other transition can be meant.
    ProvedByLaterRead,
    /// This call sent the transition, and its wait returned no verified result. Proved reads
    /// made afterwards show the state the transition writes (an identity with the submitted
    /// keys, a consumed asset lock, a stored document, a balance), and cannot tell this
    /// call's transition from another that writes the same state: another device with the
    /// same seed, or an earlier attempt. The effect is proved; which transition caused it is
    /// not.
    EffectProvedByLaterRead,
}

impl AbsentWait {
    /// The reason of a step this call sent, whose wait returned no verified result, and which
    /// proved reads made afterwards show landed. `by` is what showed it, as the wallet records
    /// it for a pending operation: a proved block that holds the transition itself gives
    /// [`Self::ProvedByLaterRead`], its effect recognised in proved state gives
    /// [`Self::EffectProvedByLaterRead`].
    ///
    /// This is the one place the strong reason is built, so that it cannot be claimed
    /// without the thing that proves it. A write whose read shows only the effect names the
    /// weaker reason itself. It is the wallet's own: what showed a landing is how the wallet
    /// keeps a pending operation, and no caller outside it holds one.
    pub(crate) const fn of_sent_and_landed(by: LandedBy) -> Self {
        match by {
            LandedBy::Hash => Self::ProvedByLaterRead,
            LandedBy::Handler => Self::EffectProvedByLaterRead,
        }
    }

    /// The reason's name where it is written out: stable, in snake case. With [`Self::tag`]
    /// it is the reason's whole written identity, and both are given here, by the reason's
    /// owner.
    pub const fn name(self) -> &'static str {
        match self {
            Self::EarlierResultAdopted => "earlier_result_adopted",
            Self::ProvedByLaterRead => "proved_by_later_read",
            Self::EffectProvedByLaterRead => "effect_proved_by_later_read",
        }
    }

    /// The number the reason is written with beside its name. Stable: a reason keeps its tag,
    /// and a new reason takes the next one, never one that was used before.
    pub const fn tag(self) -> u8 {
        match self {
            Self::EarlierResultAdopted => 0,
            Self::ProvedByLaterRead => 1,
            Self::EffectProvedByLaterRead => 2,
        }
    }
}

/// The state transitions a wallet write is made of. A step is named for what the transition
/// does in the write, so two transitions of one kind in the same write usually have different
/// names. A seed pool run is the exception, with one `shield_from_asset_lock` step per batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStep {
    /// The identity create paid by an asset lock.
    IdentityCreate,
    /// The identity create paid from Platform addresses.
    IdentityCreateFromAddresses,
    /// The identity top-up paid by an asset lock.
    IdentityTopUp,
    /// The identity top-up paid from Platform addresses.
    IdentityTopUpFromAddresses,
    /// The credit transfer from an identity to another identity.
    IdentityCreditTransfer,
    /// The credit transfer from an identity to Platform addresses.
    IdentityCreditTransferToAddresses,
    /// The credit withdrawal from an identity to a Core address.
    IdentityCreditWithdrawal,
    /// The create of a document.
    DocumentCreate,
    /// The replace of a stored document.
    DocumentReplace,
    /// The delete of a document, by its id or by its values.
    DocumentDelete,
    /// The erase of a chunk of the retained revisions of a deleted document.
    DocumentErase,
    /// The transfer of a document to another identity.
    DocumentTransfer,
    /// The update of the price a document is for sale at.
    DocumentSetPrice,
    /// The purchase of a document that is for sale.
    DocumentPurchase,
    /// The claim of a token distribution.
    TokenClaim,
    /// The mint of tokens.
    TokenMint,
    /// The burn of tokens.
    TokenBurn,
    /// The freeze of an identity's tokens.
    TokenFreeze,
    /// The unfreeze of an identity's tokens.
    TokenUnfreeze,
    /// The destruction of an identity's frozen tokens.
    TokenDestroyFrozenFunds,
    /// The emergency action that pauses a token.
    TokenPause,
    /// The emergency action that resumes a paused token.
    TokenResume,
    /// The purchase of tokens at the price their contract sells them for.
    TokenDirectPurchase,
    /// The update of the price a token is sold for.
    TokenSetPrice,
    /// The transfer of tokens to another identity.
    TokenTransfer,
    /// The update of one item of a token's configuration.
    TokenConfigUpdate,
    /// The create of a data contract.
    DataContractCreate,
    /// The update of a data contract.
    DataContractUpdate,
    /// The claim of one of a data contract's fee pots.
    ContractFeeClaim,
    /// The signed transition an app built, of whatever kind it is.
    AppTransition,
    /// The update of an identity's keys.
    IdentityUpdate,
    /// The raise of the limits of one of an identity's keys.
    IdentityKeyLimitsUpdate,
    /// The delete of a pending DPNS preorder about to expire, before the name is preordered anew.
    DpnsExpiringPreorderDelete,
    /// The preorder of a DPNS name.
    DpnsPreorder,
    /// The create of a DPNS name's domain, which registers the name.
    DpnsDomain,
    /// The delete of a DPNS name's domain, which gives the name up and frees it.
    DpnsNameDelete,
    /// The tombstone of a DPNS name, which gives the name up for good.
    DpnsNameTombstone,
    /// A moderation of a contract's user or document, or a step of a team's action on one.
    ContractUserModeration,
    /// The vote of a masternode.
    MasternodeVote,
    /// The transfer of fee shares of a contract to another identity.
    FeeShareTransfer,
    /// The offer of fee shares of a contract for sale.
    FeeShareOffer,
    /// The withdrawal of an offer of fee shares.
    FeeShareOfferWithdrawal,
    /// The purchase of fee shares another identity offers.
    FeeSharePurchase,
    /// The transfer of credits from Platform addresses to Platform addresses.
    AddressFundsTransfer,
    /// The withdrawal of credits from Platform addresses to a Core address.
    AddressCreditWithdrawal,
    /// The funding of Platform addresses from an asset lock.
    AddressFundingFromAssetLock,
    /// The shield of credits from Platform addresses into the shielded pool.
    Shield,
    /// The shield of credits from an identity's balance into the shielded pool.
    ShieldFromIdentity,
    /// The transfer of credits inside the shielded pool, a tip included.
    ShieldedTransfer,
    /// The unshield of credits from the shielded pool to a Platform address.
    Unshield,
    /// The withdrawal of credits from the shielded pool to a Core address.
    ShieldedWithdrawal,
    /// The identity create paid from the shielded pool.
    IdentityCreateFromShieldedPool,
    /// The identity top-up paid from the shielded pool.
    IdentityTopUpFromShieldedPool,
    /// The shield of an asset lock's credits into the shielded pool.
    ShieldFromAssetLock,
    /// The purchase of tokens into their shielded pool, paid from the credit pool.
    TokenPurchaseFromShieldedPool,
    /// The transfer of tokens inside their shielded pool, its fee paid from the credit pool.
    TokenShieldedTransferWithShieldedFee,
    /// The unshield of tokens to an identity's balance, its fee paid from the credit pool.
    TokenUnshieldWithShieldedFee,
    /// The shield of an identity's tokens into the token's shielded pool.
    TokenShield,
    /// The purchase of tokens into their shielded pool, paid by an identity.
    TokenDirectPurchaseToPool,
    /// The mint of tokens into their shielded pool.
    TokenMintToPool,
    /// The transfer of tokens inside their shielded pool, its fee paid by an identity.
    TokenShieldedTransfer,
    /// The unshield of tokens to an identity's balance, its fee paid by an identity.
    TokenUnshield,
    /// The burn of tokens from their shielded pool.
    TokenBurnFromPool,
    /// The create of a DashPay contact request document: a request to an identity, or the reply
    /// that accepts its request.
    DashPayContactRequest,
    /// The create of the document an identity keeps its notes about a DashPay contact in.
    DashPayContactInfoCreate,
    /// The replace of the document an identity keeps its notes about a DashPay contact in.
    DashPayContactInfoReplace,
    /// The create of an identity's DashPay profile.
    DashPayProfileCreate,
    /// The replace of an identity's DashPay profile.
    DashPayProfileReplace,
    /// The private document create, paid from the shielded pool, that appends a private DashPay
    /// contact request: a request to an identity, or the reply that accepts its request.
    DashPayPrivateContactRequest,
    /// The private document create, paid from the shielded pool, that appends a DashPay contact
    /// request through a key exchange, with the key exchange where the request starts one.
    DashPayKeyExchangeContactRequest,
    /// The private document create, paid from the shielded pool, that appends a key exchange.
    KeyExchange,
    /// The private document create, paid from the shielded pool, that appends an entry to a
    /// contract's private document type.
    PrivateDocumentCreate,
}

impl WriteStep {
    /// The step's name where it is written out: stable, in snake case.
    pub const fn name(self) -> &'static str {
        match self {
            Self::IdentityCreate => "identity_create",
            Self::IdentityCreateFromAddresses => "identity_create_from_addresses",
            Self::IdentityTopUp => "identity_top_up",
            Self::IdentityTopUpFromAddresses => "identity_top_up_from_addresses",
            Self::IdentityCreditTransfer => "identity_credit_transfer",
            Self::IdentityCreditTransferToAddresses => "identity_credit_transfer_to_addresses",
            Self::IdentityCreditWithdrawal => "identity_credit_withdrawal",
            Self::DocumentCreate => "document_create",
            Self::DocumentReplace => "document_replace",
            Self::DocumentDelete => "document_delete",
            Self::DocumentErase => "document_erase",
            Self::DocumentTransfer => "document_transfer",
            Self::DocumentSetPrice => "document_set_price",
            Self::DocumentPurchase => "document_purchase",
            Self::TokenClaim => "token_claim",
            Self::TokenMint => "token_mint",
            Self::TokenBurn => "token_burn",
            Self::TokenFreeze => "token_freeze",
            Self::TokenUnfreeze => "token_unfreeze",
            Self::TokenDestroyFrozenFunds => "token_destroy_frozen_funds",
            Self::TokenPause => "token_pause",
            Self::TokenResume => "token_resume",
            Self::TokenDirectPurchase => "token_direct_purchase",
            Self::TokenSetPrice => "token_set_price",
            Self::TokenTransfer => "token_transfer",
            Self::TokenConfigUpdate => "token_config_update",
            Self::DataContractCreate => "data_contract_create",
            Self::DataContractUpdate => "data_contract_update",
            Self::ContractFeeClaim => "contract_fee_claim",
            Self::AppTransition => "app_transition",
            Self::IdentityUpdate => "identity_update",
            Self::IdentityKeyLimitsUpdate => "identity_key_limits_update",
            Self::DpnsExpiringPreorderDelete => "dpns_expiring_preorder_delete",
            Self::DpnsPreorder => "dpns_preorder",
            Self::DpnsDomain => "dpns_domain",
            Self::DpnsNameDelete => "dpns_name_delete",
            Self::DpnsNameTombstone => "dpns_name_tombstone",
            Self::ContractUserModeration => "contract_user_moderation",
            Self::MasternodeVote => "masternode_vote",
            Self::FeeShareTransfer => "fee_share_transfer",
            Self::FeeShareOffer => "fee_share_offer",
            Self::FeeShareOfferWithdrawal => "fee_share_offer_withdrawal",
            Self::FeeSharePurchase => "fee_share_purchase",
            Self::AddressFundsTransfer => "address_funds_transfer",
            Self::AddressCreditWithdrawal => "address_credit_withdrawal",
            Self::AddressFundingFromAssetLock => "address_funding_from_asset_lock",
            Self::Shield => "shield",
            Self::ShieldFromIdentity => "shield_from_identity",
            Self::ShieldedTransfer => "shielded_transfer",
            Self::Unshield => "unshield",
            Self::ShieldedWithdrawal => "shielded_withdrawal",
            Self::IdentityCreateFromShieldedPool => "identity_create_from_shielded_pool",
            Self::IdentityTopUpFromShieldedPool => "identity_top_up_from_shielded_pool",
            Self::ShieldFromAssetLock => "shield_from_asset_lock",
            Self::TokenPurchaseFromShieldedPool => "token_purchase_from_shielded_pool",
            Self::TokenShieldedTransferWithShieldedFee => {
                "token_shielded_transfer_with_shielded_fee"
            }
            Self::TokenUnshieldWithShieldedFee => "token_unshield_with_shielded_fee",
            Self::TokenShield => "token_shield",
            Self::TokenDirectPurchaseToPool => "token_direct_purchase_to_pool",
            Self::TokenMintToPool => "token_mint_to_pool",
            Self::TokenShieldedTransfer => "token_shielded_transfer",
            Self::TokenUnshield => "token_unshield",
            Self::TokenBurnFromPool => "token_burn_from_pool",
            Self::DashPayContactRequest => "dashpay_contact_request",
            Self::DashPayContactInfoCreate => "dashpay_contact_info_create",
            Self::DashPayContactInfoReplace => "dashpay_contact_info_replace",
            Self::DashPayProfileCreate => "dashpay_profile_create",
            Self::DashPayProfileReplace => "dashpay_profile_replace",
            Self::DashPayPrivateContactRequest => "dashpay_private_contact_request",
            Self::DashPayKeyExchangeContactRequest => "dashpay_key_exchange_contact_request",
            Self::KeyExchange => "key_exchange",
            Self::PrivateDocumentCreate => "private_document_create",
        }
    }
}

/// The value of a typed wait and the rest of what the wait established, nothing copied.
pub fn split_typed_wait<T>(waited: TypedWaitResult<T>) -> (T, WaitResult) {
    waited.split()
}

/// The proved result of a general wait and the rest of what the wait established, nothing
/// copied: for a write that reads its value out of the proved result itself.
pub fn split_wait(wait: StateTransitionWaitResult) -> (StateTransitionProofResult, WaitResult) {
    let StateTransitionWaitResult {
        outcome,
        metadata,
        receipt,
        state_before_block,
    } = wait;
    let (guarantee, result, owner_balance) = outcome.into_parts();
    (
        result,
        TypedWaitResult {
            value: (),
            guarantee,
            owner_balance,
            metadata,
            receipt,
            state_before_block,
        },
    )
}

/// Waits as a test hands them in.
#[cfg(test)]
pub(crate) mod test_waits {
    use super::WaitResult;
    use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
    use dash_sdk::platform::transition::broadcast::{
        StateBeforeBlock, StateBeforeBlockVerification, TypedWaitResult,
    };
    use dpp::identity::PartialIdentity;
    use dpp::prelude::Identifier;
    use dpp::state_transition::proof_result::{
        StateTransitionProofGuarantee, StateTransitionProofResult,
    };

    /// The block [`full_wait`]'s transition executed in.
    pub(crate) const EXECUTED_AT: u64 = 42;

    /// What a wait whose proof is of `metadata`'s block established, when it established
    /// nothing else.
    pub(crate) fn waited_at(metadata: ResponseMetadata) -> WaitResult {
        TypedWaitResult {
            value: (),
            guarantee: StateTransitionProofGuarantee::AffectedState,
            owner_balance: None,
            metadata,
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    /// The metadata of a response about block `height`.
    pub(crate) fn metadata(height: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            time_ms: 1_800_000_000_000 + height,
            protocol_version: 16,
            ..Default::default()
        }
    }

    /// A proved identity that holds `balance`.
    pub(crate) fn identity_with_balance(balance: u64) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::new([4; 32]),
            loaded_public_keys: Default::default(),
            balance: Some(balance),
            revision: None,
            not_found_public_keys: Default::default(),
        })
    }

    /// A wait that returned `value` with every piece of evidence a wait can carry: the owner's
    /// balance, the receipt of the transition in block [`EXECUTED_AT`] and the verified state
    /// of the block before it.
    pub(crate) fn full_wait<T>(value: T) -> TypedWaitResult<T> {
        full_wait_in(value, metadata(EXECUTED_AT))
    }

    /// [`full_wait`] for a transition that executed in the block `executed` is of. A test whose
    /// write must settle in a block of its own compares against this one, so that a write
    /// which kept the metadata alone fails it.
    pub(crate) fn full_wait_in<T>(value: T, executed: ResponseMetadata) -> TypedWaitResult<T> {
        let height = executed.height;
        TypedWaitResult {
            value,
            guarantee: StateTransitionProofGuarantee::AffectedState,
            owner_balance: Some(1_000),
            metadata: executed,
            receipt: Some(VerifiedTransactionReceipt {
                block_height: height,
                code: 0,
                gas_used: 123,
            }),
            state_before_block: StateBeforeBlockVerification::Verified(Box::new(
                StateBeforeBlock {
                    state: identity_with_balance(900),
                    owner_balance: Some(900),
                    metadata: metadata(height.saturating_sub(1)),
                    proof: Proof::default(),
                },
            )),
        }
    }
}

/// Every step, for tests that must hold all of them.
#[cfg(test)]
pub(crate) mod test_steps {
    use super::WriteStep;

    /// Every step, in the order the enum declares them. The match stops compiling when a
    /// step is added, until it is listed here.
    pub(crate) fn every_write_step() -> Vec<WriteStep> {
        let all = vec![
            WriteStep::IdentityCreate,
            WriteStep::IdentityCreateFromAddresses,
            WriteStep::IdentityTopUp,
            WriteStep::IdentityTopUpFromAddresses,
            WriteStep::IdentityCreditTransfer,
            WriteStep::IdentityCreditTransferToAddresses,
            WriteStep::IdentityCreditWithdrawal,
            WriteStep::DocumentCreate,
            WriteStep::DocumentReplace,
            WriteStep::DocumentDelete,
            WriteStep::DocumentErase,
            WriteStep::DocumentTransfer,
            WriteStep::DocumentSetPrice,
            WriteStep::DocumentPurchase,
            WriteStep::TokenClaim,
            WriteStep::TokenMint,
            WriteStep::TokenBurn,
            WriteStep::TokenFreeze,
            WriteStep::TokenUnfreeze,
            WriteStep::TokenDestroyFrozenFunds,
            WriteStep::TokenPause,
            WriteStep::TokenResume,
            WriteStep::TokenDirectPurchase,
            WriteStep::TokenSetPrice,
            WriteStep::TokenTransfer,
            WriteStep::TokenConfigUpdate,
            WriteStep::DataContractCreate,
            WriteStep::DataContractUpdate,
            WriteStep::ContractFeeClaim,
            WriteStep::AppTransition,
            WriteStep::IdentityUpdate,
            WriteStep::IdentityKeyLimitsUpdate,
            WriteStep::DpnsExpiringPreorderDelete,
            WriteStep::DpnsPreorder,
            WriteStep::DpnsDomain,
            WriteStep::DpnsNameDelete,
            WriteStep::DpnsNameTombstone,
            WriteStep::ContractUserModeration,
            WriteStep::MasternodeVote,
            WriteStep::FeeShareTransfer,
            WriteStep::FeeShareOffer,
            WriteStep::FeeShareOfferWithdrawal,
            WriteStep::FeeSharePurchase,
            WriteStep::AddressFundsTransfer,
            WriteStep::AddressCreditWithdrawal,
            WriteStep::AddressFundingFromAssetLock,
            WriteStep::Shield,
            WriteStep::ShieldFromIdentity,
            WriteStep::ShieldedTransfer,
            WriteStep::Unshield,
            WriteStep::ShieldedWithdrawal,
            WriteStep::IdentityCreateFromShieldedPool,
            WriteStep::IdentityTopUpFromShieldedPool,
            WriteStep::ShieldFromAssetLock,
            WriteStep::TokenPurchaseFromShieldedPool,
            WriteStep::TokenShieldedTransferWithShieldedFee,
            WriteStep::TokenUnshieldWithShieldedFee,
            WriteStep::TokenShield,
            WriteStep::TokenDirectPurchaseToPool,
            WriteStep::TokenMintToPool,
            WriteStep::TokenShieldedTransfer,
            WriteStep::TokenUnshield,
            WriteStep::TokenBurnFromPool,
            WriteStep::DashPayContactRequest,
            WriteStep::DashPayContactInfoCreate,
            WriteStep::DashPayContactInfoReplace,
            WriteStep::DashPayProfileCreate,
            WriteStep::DashPayProfileReplace,
            WriteStep::DashPayPrivateContactRequest,
            WriteStep::DashPayKeyExchangeContactRequest,
            WriteStep::KeyExchange,
            WriteStep::PrivateDocumentCreate,
        ];
        for step in &all {
            match step {
                WriteStep::IdentityCreate
                | WriteStep::IdentityCreateFromAddresses
                | WriteStep::IdentityTopUp
                | WriteStep::IdentityTopUpFromAddresses
                | WriteStep::IdentityCreditTransfer
                | WriteStep::IdentityCreditTransferToAddresses
                | WriteStep::IdentityCreditWithdrawal
                | WriteStep::DocumentCreate
                | WriteStep::DocumentReplace
                | WriteStep::DocumentDelete
                | WriteStep::DocumentErase
                | WriteStep::DocumentTransfer
                | WriteStep::DocumentSetPrice
                | WriteStep::DocumentPurchase
                | WriteStep::TokenClaim
                | WriteStep::TokenMint
                | WriteStep::TokenBurn
                | WriteStep::TokenFreeze
                | WriteStep::TokenUnfreeze
                | WriteStep::TokenDestroyFrozenFunds
                | WriteStep::TokenPause
                | WriteStep::TokenResume
                | WriteStep::TokenDirectPurchase
                | WriteStep::TokenSetPrice
                | WriteStep::TokenTransfer
                | WriteStep::TokenConfigUpdate
                | WriteStep::DataContractCreate
                | WriteStep::DataContractUpdate
                | WriteStep::ContractFeeClaim
                | WriteStep::AppTransition
                | WriteStep::IdentityUpdate
                | WriteStep::IdentityKeyLimitsUpdate
                | WriteStep::DpnsExpiringPreorderDelete
                | WriteStep::DpnsPreorder
                | WriteStep::DpnsDomain
                | WriteStep::DpnsNameDelete
                | WriteStep::DpnsNameTombstone
                | WriteStep::ContractUserModeration
                | WriteStep::MasternodeVote
                | WriteStep::FeeShareTransfer
                | WriteStep::FeeShareOffer
                | WriteStep::FeeShareOfferWithdrawal
                | WriteStep::FeeSharePurchase
                | WriteStep::AddressFundsTransfer
                | WriteStep::AddressCreditWithdrawal
                | WriteStep::AddressFundingFromAssetLock
                | WriteStep::Shield
                | WriteStep::ShieldFromIdentity
                | WriteStep::ShieldedTransfer
                | WriteStep::Unshield
                | WriteStep::ShieldedWithdrawal
                | WriteStep::IdentityCreateFromShieldedPool
                | WriteStep::IdentityTopUpFromShieldedPool
                | WriteStep::ShieldFromAssetLock
                | WriteStep::TokenPurchaseFromShieldedPool
                | WriteStep::TokenShieldedTransferWithShieldedFee
                | WriteStep::TokenUnshieldWithShieldedFee
                | WriteStep::TokenShield
                | WriteStep::TokenDirectPurchaseToPool
                | WriteStep::TokenMintToPool
                | WriteStep::TokenShieldedTransfer
                | WriteStep::TokenUnshield
                | WriteStep::TokenBurnFromPool
                | WriteStep::DashPayContactRequest
                | WriteStep::DashPayContactInfoCreate
                | WriteStep::DashPayContactInfoReplace
                | WriteStep::DashPayProfileCreate
                | WriteStep::DashPayProfileReplace
                | WriteStep::DashPayPrivateContactRequest
                | WriteStep::DashPayKeyExchangeContactRequest
                | WriteStep::KeyExchange
                | WriteStep::PrivateDocumentCreate => {}
            }
        }
        all
    }
}

#[cfg(test)]
mod tests;
