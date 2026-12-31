//! Signing and broadcasting one state transition an app built and cannot sign itself (App
//! Connect `dashpay://sign`): review, then sign what was reviewed, then submit those bytes.
//! The host owns the URI, its expiry, the approval and storing the signed bytes.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::tonic::Code;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::update_identity_key_limits::raised_key_limits_at;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use dash_sdk::platform::{ContextProvider, Fetch};
use dpp::address_funds::PlatformAddress;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::fee::fee_error::FeeError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::DataContract;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::signer::Signer;
use dpp::identity::{
    Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel, TimestampMillis,
};
use dpp::platform_value::with_value_decode_depth_limit;
use dpp::prelude::Identifier;
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::validate_withdrawal_output_script;
use dpp::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::{StateTransition, StateTransitionSigningOptions};
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use dpp::voting::votes::Vote;
use dpp::ProtocolError;

use super::key_disable::key_disable_refusal_now;
use super::key_limits::{key_limits_refusal, require_key_limit_change};
use super::key_selection::PLATFORM_SIGNING_KEY_TYPES;
use super::state_transition_summary::{summarize, StateTransitionSummary};
use super::update::{
    refuse_added_keys_the_network_refuses, refuse_keys_the_identity_already_holds,
};
use super::IdentityWallet;
use crate::broadcast_outcome::wait_refusal_cause;
use crate::error::PlatformWalletError;
use crate::outbox::record::LandedBy;
use crate::wallet::asset_lock::orchestration::refuse_deprecated_addresses;
use crate::write_evidence::{
    split_wait, AbsentWait, WaitResult, WriteEvidence, WriteStep, Written,
};
use crate::WalletResult;

/// The transitions an identity key signs: the variant byte in front of the serialized
/// `StateTransition`, and the newest structure version (the byte after it) this build decodes.
const IDENTITY_SIGNED_VARIANTS: [(u8, u8); 12] = [
    (0, 1),  // DataContractCreate
    (1, 0),  // DataContractUpdate
    (2, 1),  // Batch
    (5, 1),  // IdentityCreditWithdrawal
    (6, 0),  // IdentityUpdate
    (7, 0),  // IdentityCreditTransfer
    (8, 0),  // MasternodeVote
    (9, 0),  // IdentityCreditTransferToAddresses
    (21, 0), // ShieldFromIdentity
    (23, 0), // IdentityKeyLimitsUpdate
    (24, 0), // ContractUserModeration
    (25, 0), // ContractFeeClaim
];

/// How long a submission waits for a node to report its result.
const RESULT_WAIT: Duration = Duration::from_secs(40);

/// How long a submission then looks for the block that proves its result.
const RECEIPT_WAIT: Duration = Duration::from_secs(20);

/// The pauses between lookups of that block: the node that answers can be behind the one that
/// reported the result.
const RECEIPT_RETRY_DELAYS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(4),
];

/// The codes of `NonceOutOfBoundsError` and `InvalidIdentityNonceError`.
const NONCE_REFUSAL_CODES: [u32; 2] = [10414, 40204];

/// The identity key that signs an app's transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppTransitionSigningKey {
    pub id: KeyID,
    pub purpose: Purpose,
    pub security_level: SecurityLevel,
    pub key_type: KeyType,
}

impl From<&IdentityPublicKey> for AppTransitionSigningKey {
    fn from(key: &IdentityPublicKey) -> Self {
        Self {
            id: key.id(),
            purpose: key.purpose(),
            security_level: key.security_level(),
            key_type: key.key_type(),
        }
    }
}

/// What an app's transition asks for, and the key that would sign it.
#[derive(Debug, Clone, PartialEq)]
pub struct AppTransitionReview {
    /// The identity whose key signs; the voter identity of a masternode vote.
    pub owner_id: Identifier,
    /// SHA-256 of the unsigned transition as the app sent it.
    pub transition_hash: [u8; 32],
    pub signing_key: AppTransitionSigningKey,
    pub summary: StateTransitionSummary,
}

/// A signed transition that has not been sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAppTransition {
    /// What [`IdentityWallet::submit_app_transition`] sends. Store them before the first call.
    pub signed_bytes: Vec<u8>,
    /// SHA-256 of `signed_bytes`.
    pub transaction_id: [u8; 32],
}

/// Why an app's transition was not reviewed or signed. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppTransitionError {
    /// A type or version this build does not know, one no identity key signs, or one the
    /// network does not accept at its current protocol version.
    #[error("the transition is not supported: {0}")]
    Unsupported(String),
    /// Malformed, already signed, not in its one canonical encoding, asking for a key, key
    /// limits or a recipient address type that Platform refuses, an identity update that is not
    /// the identity's next revision, or one disabling a key the wallet keeps.
    #[error("the transition is invalid: {0}")]
    Invalid(String),
    #[error("identity {owner_id} is not held by this wallet")]
    NotHeld { owner_id: Identifier },
    /// No enabled key without contract bounds, budget or expiry that this wallet holds has
    /// the purpose and level the transition needs.
    #[error("no key of the identity that this wallet holds may sign the transition")]
    NoEligibleKey,
    /// Another key than the reviewed one would sign now. Review again.
    #[error("key {current} would sign now, not the reviewed key {reviewed}")]
    KeyChanged { reviewed: KeyID, current: KeyID },
    /// Something the checks need could not be read from Platform. Safe to try again.
    #[error("Platform could not be read: {0}")]
    ReadFailed(String),
    /// The signer did not sign.
    #[error("the signer did not sign the transition: {0}")]
    SigningFailed(String),
}

/// How one submission of a signed app transition ended.
///
/// Once a copy may have reached a node, every outcome but `Pending` rests on a proof: that the
/// transition executed, or that a block holds these exact bytes with an error. `Stale`,
/// `InsufficientCredits` and `Rejected` are also reported when every node the first submission
/// reached refused it outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppTransitionOutcome {
    /// Proved to have executed.
    Confirmed,
    /// A copy may have reached a node and its result is not known. Submit the same bytes again.
    /// One that a node accepted and no block took leaves no proof. If it can no longer execute,
    /// it stays `Pending` however often it is submitted: the host decides when to stop.
    Pending,
    /// No node took it and no earlier copy was sent. Submitting the same bytes again is safe.
    NotSent,
    /// Its nonce or revision is out of date: the app has to rebuild it.
    Stale,
    InsufficientCredits,
    Rejected {
        message: String,
    },
}

struct CheckedTransition {
    transition: StateTransition,
    owner_id: Identifier,
    key: IdentityPublicKey,
    contracts: BTreeMap<Identifier, Arc<DataContract>>,
}

impl IdentityWallet {
    /// Check an unsigned transition an app built (tagged `StateTransition` bytes) and describe
    /// it for approval, signing and sending nothing.
    ///
    /// The checks run in this order: known type and version, exact decode, no signature of its
    /// own, canonical encoding, active on the network now, its identity held by this wallet, no
    /// key, key limits or recipient address type that Platform refuses, a key that may sign it.
    /// The identity, and the contracts of a document batch, are read from Platform.
    pub async fn review_app_transition<S>(
        &self,
        transition_bytes: &[u8],
        signer: &S,
    ) -> Result<AppTransitionReview, AppTransitionError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let checked = self.check_app_transition(transition_bytes, signer).await?;
        let summary = summarize(&checked.transition, transition_bytes.to_vec())
            .map_err(|error| AppTransitionError::Invalid(error.to_string()))?;
        Ok(AppTransitionReview {
            owner_id: checked.owner_id,
            transition_hash: hash_single(transition_bytes),
            signing_key: AppTransitionSigningKey::from(&checked.key),
            summary,
        })
    }

    /// Sign the transition [`Self::review_app_transition`] described, after the same checks,
    /// with the reviewed key or not at all. Only the signature and the signing key's id change.
    /// Bytes whose SHA-256 is not `reviewed_hash` ([`AppTransitionReview::transition_hash`]) are
    /// [`AppTransitionError::Invalid`], before Platform is read or the signer is asked.
    ///
    /// Sends nothing: the host stores the signed bytes, then submits them.
    pub async fn sign_app_transition<S>(
        &self,
        transition_bytes: &[u8],
        reviewed_key_id: KeyID,
        reviewed_hash: &[u8],
        signer: &S,
    ) -> Result<SignedAppTransition, AppTransitionError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        if hash_single(transition_bytes) != reviewed_hash {
            return Err(AppTransitionError::Invalid(
                "it is not the reviewed transition".to_string(),
            ));
        }
        let checked = self.check_app_transition(transition_bytes, signer).await?;
        let owner_id = checked.owner_id;
        let signed = sign_with_reviewed_key(checked, reviewed_key_id, signer).await?;
        // The host's signing prompt can stay open while the wallet or the identity is removed.
        self.identity_held_for_app(&owner_id).await?;
        Ok(signed)
    }

    /// Send exactly `signed_bytes` and wait for their result.
    ///
    /// Pass `may_have_been_sent` as `true` unless this is known to be the first submission of
    /// these bytes. A refusal then says nothing about the earlier copy, so the result is looked
    /// up, and what no proof settles stays [`AppTransitionOutcome::Pending`].
    ///
    /// An error means nothing was sent: the bytes are not a signed app transition, or the wallet
    /// was removed ([`PlatformWalletError::WalletRemovedBeforeSend`]). The wallet's own copy of
    /// the identity is not updated: refresh it after an identity update.
    ///
    /// # The evidence
    ///
    /// The outcome rests on the result wait or, when that proves no execution, on the proved
    /// block that holds the bytes. Only [`AppTransitionOutcome::Confirmed`] has evidence
    /// ([`WriteStep::AppTransition`]): what this call's wait established when it returned a
    /// verified result, and [`AbsentWait::ProvedByLaterRead`] when it returned none and the
    /// block alone confirmed the transition: a proved block holds exactly the submitted bytes
    /// with result code 0, so the read pins this transition and no other. Every other outcome has no step: nothing was
    /// sent, or the transition is not known to have executed, as where another write fails.
    pub async fn submit_app_transition(
        &self,
        signed_bytes: &[u8],
        may_have_been_sent: bool,
    ) -> Result<Written<AppTransitionOutcome>, PlatformWalletError> {
        let transition = decode_signed(signed_bytes)
            .map_err(|error| PlatformWalletError::InvalidParameter(error.to_string()))?;
        let sdk = &self.core.sdk;
        let lifecycle = self.core.generation_payment_guard().await;
        if !self.core.is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.core.wallet_id,
            )));
        }
        // The SDK's own retries keep whether any attempt may have been accepted, which
        // `broadcast_tracking_delivery` does not report next to the last refusal.
        let broadcast = transition.broadcast(sdk, None).await;
        drop(lifecycle);
        let settled = settle(
            broadcast,
            may_have_been_sent,
            || wait_for_execution(sdk, &transition),
            || find_proved_code(|| proved_result_code(sdk, signed_bytes)),
        )
        .await;
        if settled.value != AppTransitionOutcome::NotSent {
            if let Some(owner_id) = transition.owner_id() {
                sdk.refresh_identity_nonce(&owner_id).await;
            }
        }
        Ok(settled)
    }

    async fn check_app_transition<S>(
        &self,
        transition_bytes: &[u8],
        signer: &S,
    ) -> Result<CheckedTransition, AppTransitionError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let transition = decode_unsigned(transition_bytes)?;
        let owner_id = transition
            .owner_id()
            .ok_or_else(|| AppTransitionError::Unsupported("no identity signs it".to_string()))?;
        let sdk = &self.core.sdk;
        let network_version = sdk
            .network_protocol_version_now()
            .await
            .map_err(read_failed)?;
        check_active(&transition, network_version)?;
        let platform_version = PlatformVersion::get(network_version)
            .map_err(|error| AppTransitionError::Unsupported(error.to_string()))?;

        let held = self.identity_held_for_app(&owner_id).await?;
        let (identity, metadata) = fetch_large_identity(sdk, owner_id, None)
            .await
            .map_err(read_failed)?;
        let identity =
            identity.ok_or_else(|| read_failed(format!("identity {owner_id} was not found")))?;
        refuse_what_the_network_refuses(&transition, &identity, metadata.time_ms, platform_version)
            .map_err(|error| AppTransitionError::Invalid(error.to_string()))?;
        if let StateTransition::IdentityUpdate(update) = &transition {
            // The keys are judged on the identity the update applies to, not on an earlier one.
            if identity.revision().checked_add(1) != Some(update.revision()) {
                return Err(AppTransitionError::Invalid(format!(
                    "it is identity update revision {}, but the identity is at revision {}, so \
                     only the next revision can be judged",
                    update.revision(),
                    identity.revision()
                )));
            }
            let added: Vec<IdentityPublicKey> = update
                .public_keys_to_add()
                .iter()
                .map(IdentityPublicKey::from)
                .collect();
            if let Some(refusal) = key_disable_refusal_now(
                sdk,
                &identity,
                &added,
                update.public_key_ids_to_disable(),
                platform_version,
            )
            .await
            .map_err(read_failed)?
            {
                return Err(AppTransitionError::Invalid(refusal.to_string()));
            }
        }
        let mut contracts = BTreeMap::new();
        for id in level_contract_ids(&transition) {
            contracts.insert(id, fetch_contract(sdk, id).await?);
        }
        let stopped = sdk.stopped_key_types();
        let key = choose_key(
            &transition,
            &identity,
            &held,
            &contracts,
            &stopped,
            signer,
            platform_version,
        )?
        .clone();
        Ok(CheckedTransition {
            transition,
            owner_id,
            key,
            contracts,
        })
    }

    async fn identity_held_for_app(
        &self,
        owner_id: &Identifier,
    ) -> Result<Identity, AppTransitionError> {
        match self.held_identity(owner_id).await {
            Ok((identity, _)) => Ok(identity),
            Err(PlatformWalletError::IdentityNotFound(_)) => Err(AppTransitionError::NotHeld {
                owner_id: *owner_id,
            }),
            Err(error) => Err(read_failed(error)),
        }
    }
}

fn read_failed(error: impl ToString) -> AppTransitionError {
    AppTransitionError::ReadFailed(error.to_string())
}

fn is_signed(transition: &StateTransition) -> bool {
    transition
        .signature()
        .is_some_and(|signature| !signature.is_empty())
}

fn check_known_version(bytes: &[u8]) -> Result<(), AppTransitionError> {
    let variant = *bytes
        .first()
        .ok_or_else(|| AppTransitionError::Invalid("it is empty".to_string()))?;
    let (_, newest_version) = IDENTITY_SIGNED_VARIANTS
        .iter()
        .find(|(known, _)| *known == variant)
        .ok_or_else(|| {
            AppTransitionError::Unsupported(format!(
                "type {variant} is unknown or not signed by an identity key"
            ))
        })?;
    match bytes.get(1) {
        Some(version) if version > newest_version => Err(AppTransitionError::Unsupported(format!(
            "type {variant} has unknown structure version {version}"
        ))),
        _ => Ok(()),
    }
}

/// Decodes a transition an identity key signs, refusing bytes that do not serialize back to
/// themselves: the decoder accepts more than one encoding of some values.
fn decode_app_transition(bytes: &[u8]) -> Result<StateTransition, AppTransitionError> {
    check_known_version(bytes)?;
    let max_value_depth = PlatformVersion::latest()
        .system_limits
        .max_document_value_depth
        .map(usize::from);
    let transition = with_value_decode_depth_limit(max_value_depth, || {
        StateTransition::deserialize_from_bytes_untrusted_exact(bytes)
    })
    .map_err(|error| AppTransitionError::Invalid(error.to_string()))?;
    let canonical = transition
        .serialize_to_bytes()
        .map_err(|error| AppTransitionError::Invalid(error.to_string()))?;
    if canonical != bytes {
        return Err(AppTransitionError::Invalid(
            "it is not in its canonical encoding".to_string(),
        ));
    }
    Ok(transition)
}

fn decode_unsigned(bytes: &[u8]) -> Result<StateTransition, AppTransitionError> {
    let transition = decode_app_transition(bytes)?;
    if is_signed(&transition) {
        return Err(AppTransitionError::Invalid(
            "it is already signed".to_string(),
        ));
    }
    Ok(transition)
}

fn decode_signed(bytes: &[u8]) -> Result<StateTransition, AppTransitionError> {
    let transition = decode_app_transition(bytes)?;
    if !is_signed(&transition) {
        return Err(AppTransitionError::Invalid(
            "it is not signed yet".to_string(),
        ));
    }
    Ok(transition)
}

fn check_active(
    transition: &StateTransition,
    network_version: u32,
) -> Result<(), AppTransitionError> {
    if transition.active_version_range().contains(&network_version) {
        return Ok(());
    }
    Err(AppTransitionError::Unsupported(format!(
        "{} is not active at the network's protocol version {network_version}",
        transition.name()
    )))
}

/// The refusals the wallet's own calls make before they sign, for the same change built by an
/// app: the keys an identity update adds, the limits a key limits update sets and the address
/// types a transfer credits. Platform charges for some of them. `block_time` is that of the block `identity` was
/// read from.
fn refuse_what_the_network_refuses(
    transition: &StateTransition,
    identity: &Identity,
    block_time: TimestampMillis,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    match transition {
        StateTransition::IdentityUpdate(update) => {
            let added: Vec<IdentityPublicKey> = update
                .public_keys_to_add()
                .iter()
                .map(IdentityPublicKey::from)
                .collect();
            refuse_keys_the_identity_already_holds(identity, &added)?;
            refuse_added_keys_the_network_refuses(&added, Some(block_time), platform_version)
        }
        StateTransition::IdentityKeyLimitsUpdate(update) => {
            let (key_id, expires_at) = (update.key_id(), update.expires_at());
            let key = identity.public_keys().get(&key_id);
            let current_budget = key.and_then(|key| key.total_budget()).unwrap_or_default();
            // A total that is not above the current one adds nothing, which is refused.
            let add_budget = update
                .total_budget()
                .map(|total_budget| total_budget.saturating_sub(current_budget));
            require_key_limit_change(key_id, add_budget, expires_at)?;
            raised_key_limits_at(
                identity,
                key_id,
                add_budget,
                expires_at,
                Some(block_time),
                platform_version,
            )
            .map(|_| ())
            .map_err(|error| key_limits_refusal(error, platform_version))
        }
        StateTransition::IdentityCreditTransferToAddresses(transfer) => {
            let credited: Vec<&PlatformAddress> = transfer.recipient_addresses().keys().collect();
            refuse_deprecated_addresses(&credited, platform_version)
        }
        _ => Ok(()),
    }
}

/// The contracts whose document types set the level a batch needs. A batch with a token
/// transition needs CRITICAL whatever its document types say.
fn level_contract_ids(transition: &StateTransition) -> BTreeSet<Identifier> {
    let StateTransition::Batch(batch) = transition else {
        return BTreeSet::new();
    };
    batch
        .transitions_iter()
        .map(|member| match member {
            BatchedTransitionRef::Document(document) => Some(document.data_contract_id()),
            // A fee share transition is signed for as a token transition is
            BatchedTransitionRef::Token(_) | BatchedTransitionRef::Share(_) => None,
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

/// The contracts the result proof of `transition` is verified against.
fn proof_contract_ids(transition: &StateTransition) -> BTreeSet<Identifier> {
    match transition {
        StateTransition::Batch(batch) => batch
            .transitions_iter()
            .map(|member| match member {
                BatchedTransitionRef::Document(document) => document.data_contract_id(),
                BatchedTransitionRef::Token(token) => token.data_contract_id(),
                BatchedTransitionRef::Share(share) => share.data_contract_id(),
            })
            .collect(),
        StateTransition::ContractUserModeration(moderation) => {
            [moderation.data_contract_id()].into()
        }
        StateTransition::ContractFeeClaim(claim) => [claim.data_contract_id()].into(),
        StateTransition::MasternodeVote(vote) => match vote.vote() {
            Vote::ResourceVote(vote) => match vote.vote_poll() {
                VotePoll::ContestedDocumentResourceVotePoll(poll) => [poll.contract_id].into(),
                _ => BTreeSet::new(),
            },
            _ => BTreeSet::new(),
        },
        _ => BTreeSet::new(),
    }
}

async fn fetch_contract(
    sdk: &dash_sdk::Sdk,
    id: Identifier,
) -> Result<Arc<DataContract>, AppTransitionError> {
    DataContract::fetch(sdk, id)
        .await
        .map_err(read_failed)?
        .map(Arc::new)
        .ok_or_else(|| read_failed(format!("data contract {id} was not found")))
}

/// Give the context provider every contract the result proof needs and it lacks. The mobile
/// provider never fetches one itself, and without it the proof of a transition that landed
/// does not verify.
async fn register_proof_contracts(sdk: &dash_sdk::Sdk, transition: &StateTransition) {
    let Some(provider) = sdk.context_provider() else {
        return;
    };
    for id in proof_contract_ids(transition) {
        if matches!(provider.get_data_contract(&id, sdk.version()), Ok(Some(_))) {
            continue;
        }
        match fetch_contract(sdk, id).await {
            Ok(contract) => provider.register_data_contract(contract),
            Err(error) => {
                tracing::warn!(contract_id = %id, %error, "app transition: its contract could not be read, so its result may not verify");
            }
        }
    }
}

fn document_type_level(
    contracts: &BTreeMap<Identifier, Arc<DataContract>>,
    contract_id: Identifier,
    document_type_name: &str,
) -> Result<SecurityLevel, ProtocolError> {
    let contract = contracts.get(&contract_id).ok_or_else(|| {
        ProtocolError::Generic(format!("data contract {contract_id} was not read"))
    })?;
    Ok(contract
        .document_type_for_name(document_type_name)?
        .security_level_requirement())
}

/// The key that signs `transition`: enabled, held by `signer`, without contract bounds, budget
/// or expiry, of the purpose and level Platform requires, for a token cost a document of the
/// batch pays too. The least privileged level first, then the lowest id, and a key of a type an emergency switch stops only when no other key is
/// left: Platform refuses its signatures. A key `held` already shows disabled is skipped, as the node that
/// answered with `identity` may be behind.
fn choose_key<'a, S>(
    transition: &StateTransition,
    identity: &'a Identity,
    held: &Identity,
    contracts: &BTreeMap<Identifier, Arc<DataContract>>,
    stopped: &StoppedKeyTypes,
    signer: &S,
    platform_version: &PlatformVersion,
) -> Result<&'a IdentityPublicKey, AppTransitionError>
where
    S: Signer<IdentityPublicKey>,
{
    let batch_levels = match transition {
        StateTransition::Batch(batch) => Some(
            batch
                .combined_security_level_requirement(Some(|contract_id, name: String| {
                    document_type_level(contracts, contract_id, &name)
                }))
                .map_err(read_failed)?,
        ),
        _ => None,
    };
    let level_allowed = |key: &IdentityPublicKey| {
        let level = key.security_level();
        transition
            .security_level_requirement(key.purpose())
            .is_some_and(|levels| levels.contains(&level))
            && batch_levels
                .as_ref()
                .is_none_or(|levels| levels.contains(&level))
    };
    let pays_token_costs = |key: &IdentityPublicKey| match transition {
        StateTransition::Batch(batch) => batch
            .verify_token_payment_signing_key(
                key,
                |contract_id, name| {
                    contracts
                        .get(&contract_id)?
                        .document_type_for_name(name)
                        .ok()
                },
                StateTransitionSigningOptions::default(),
                platform_version,
            )
            .is_ok(),
        _ => true,
    };
    let withdrawal_script = match transition {
        StateTransition::IdentityCreditWithdrawal(withdrawal) => withdrawal.output_script(),
        _ => None,
    };
    let purposes = transition.purpose_requirement().unwrap_or_default();
    let disabled_here = |id: KeyID| {
        held.public_keys()
            .get(&id)
            .is_some_and(IdentityPublicKeyGettersV0::is_disabled)
    };
    identity
        .public_keys()
        .values()
        .filter(|key| {
            !key.is_disabled()
                && !disabled_here(key.id())
                && key.contract_bounds().is_none()
                && !key.has_limits()
                && PLATFORM_SIGNING_KEY_TYPES.contains(&key.key_type())
                && purposes.contains(&key.purpose())
                && level_allowed(key)
                && pays_token_costs(key)
                && validate_withdrawal_output_script(key, withdrawal_script.as_ref()).is_ok()
                && signer.can_sign_with(key)
        })
        .min_by_key(|key| {
            (
                stopped.contains(key.key_type()),
                Reverse(key.security_level() as u8),
                key.id(),
            )
        })
        .ok_or(AppTransitionError::NoEligibleKey)
}

async fn sign_with_reviewed_key<S>(
    checked: CheckedTransition,
    reviewed_key_id: KeyID,
    signer: &S,
) -> Result<SignedAppTransition, AppTransitionError>
where
    S: Signer<IdentityPublicKey> + Send + Sync,
{
    let CheckedTransition {
        mut transition,
        key,
        contracts,
        ..
    } = checked;
    if key.id() != reviewed_key_id {
        return Err(AppTransitionError::KeyChanged {
            reviewed: reviewed_key_id,
            current: key.id(),
        });
    }
    transition
        .sign_external(
            &key,
            signer,
            Some(|contract_id, name: String| document_type_level(&contracts, contract_id, &name)),
        )
        .await
        .map_err(|error| AppTransitionError::SigningFailed(error.to_string()))?;
    let signed_bytes = transition
        .serialize_to_bytes()
        .map_err(|error| AppTransitionError::SigningFailed(error.to_string()))?;
    Ok(SignedAppTransition {
        transaction_id: hash_single(&signed_bytes),
        signed_bytes,
    })
}

/// Wait for a node to report the result, and return what its answer established:
/// [`WaitResult::is_execution_proved`] says whether it proves that this transition executed.
/// The answer for a balance change proves only the balances afterwards.
async fn wait_for_execution(
    sdk: &dash_sdk::Sdk,
    transition: &StateTransition,
) -> Result<WaitResult, dash_sdk::Error> {
    within_result_wait(register_proof_contracts(sdk, transition), |time_left| {
        let settings = PutSettings {
            wait_timeout: Some(time_left),
            ..Default::default()
        };
        transition.wait_for_outcome(
            sdk,
            StateTransitionProofGuarantee::AffectedState,
            Some(settings),
        )
    })
    .await
    .map(|wait| split_wait(wait).1)
}

/// Run `prepare`, then `wait` with what is left of [`RESULT_WAIT`]. A `prepare` that takes all
/// of it is dropped.
async fn within_result_wait<W, Fut>(prepare: impl Future<Output = ()>, wait: W) -> Fut::Output
where
    W: FnOnce(Duration) -> Fut,
    Fut: Future,
{
    let started = tokio::time::Instant::now();
    if tokio::time::timeout(RESULT_WAIT, prepare).await.is_err() {
        tracing::warn!("app transition: its contracts were not read in time");
    }
    wait(RESULT_WAIT.saturating_sub(started.elapsed())).await
}

/// The result code of exactly `signed_bytes` in the proved block that holds them, `None` when
/// the node that answered knows of no such block.
async fn proved_result_code(
    sdk: &dash_sdk::Sdk,
    signed_bytes: &[u8],
) -> Result<Option<u32>, dash_sdk::Error> {
    let raw = RawStateTransition {
        transaction: signed_bytes.to_vec(),
        witness: None,
    };
    Ok(sdk
        .verified_transition_receipt(&raw, None)
        .await?
        .map(|receipt| receipt.code))
}

/// Run `lookup` until it finds a code, with a few short pauses, for at most [`RECEIPT_WAIT`].
async fn find_proved_code<L, Fut>(lookup: L) -> Option<u32>
where
    L: Fn() -> Fut,
    Fut: Future<Output = Result<Option<u32>, dash_sdk::Error>>,
{
    let search = async {
        let mut delays = RECEIPT_RETRY_DELAYS.into_iter();
        loop {
            match lookup().await {
                Ok(Some(code)) => return Some(code),
                Ok(None) => {}
                Err(error) => {
                    tracing::info!(%error, "app transition: its block could not be read");
                    // No later lookup can answer: proofs are off, or the network does not
                    // serve it yet.
                    if matches!(error, dash_sdk::Error::Config(_))
                        || matches!(error, dash_sdk::Error::ProtocolVersionNotActive { .. })
                            && !error.is_transient_protocol_version_refusal()
                    {
                        return None;
                    }
                }
            }
            tokio::time::sleep(delays.next()?).await;
        }
    };
    tokio::time::timeout(RECEIPT_WAIT, search)
        .await
        .unwrap_or_default()
}

/// What a submission's broadcast proves about the transition, and when that leaves it open,
/// what `wait` ([`wait_for_execution`]) and then `proved_code` ([`find_proved_code`]) do. A
/// refusal `wait` reports is one node's word: it only names the error a proved code stands for.
///
/// A confirmed transition comes with what `wait` established when it returned a verified
/// result, and says that its block alone proved it when `wait` returned none. Any other
/// outcome has no step.
async fn settle<W, WaitFut, C, CodeFut>(
    broadcast: Result<(), dash_sdk::Error>,
    may_have_been_sent: bool,
    wait: W,
    proved_code: C,
) -> Written<AppTransitionOutcome>
where
    W: FnOnce() -> WaitFut,
    WaitFut: Future<Output = Result<WaitResult, dash_sdk::Error>>,
    C: FnOnce() -> CodeFut,
    CodeFut: Future<Output = Option<u32>>,
{
    let step = WriteStep::AppTransition;
    if let Err(error) = broadcast {
        tracing::info!(%error, may_have_been_sent, "app transition: broadcast not acknowledged");
        if !may_have_been_sent && !may_have_been_accepted(&error) {
            return Written {
                value: refusal_outcome(&error).unwrap_or(AppTransitionOutcome::NotSent),
                evidence: WriteEvidence::none(),
            };
        }
    }
    let (waited, reported) = match wait().await {
        Ok(wait) if wait.is_execution_proved() => {
            return Written {
                value: AppTransitionOutcome::Confirmed,
                evidence: WriteEvidence::waited(step, wait),
            }
        }
        Ok(wait) => (Some(wait), None),
        Err(error) => {
            tracing::info!(%error, "app transition: no result reported");
            (None, Some(error))
        }
    };
    let outcome = outcome_of_proved_code(proved_code().await, reported.as_ref());
    let evidence = match (&outcome, waited) {
        (AppTransitionOutcome::Confirmed, Some(wait)) => WriteEvidence::waited(step, wait),
        // Confirmed without a wait result only by `proved_code`: a proved block holds these
        // exact bytes with result code 0, which is what `LandedBy::Hash` records. No read of
        // state stands in for it here.
        (AppTransitionOutcome::Confirmed, None) => {
            WriteEvidence::absent(step, AbsentWait::of_sent_and_landed(LandedBy::Hash))
        }
        (
            AppTransitionOutcome::Pending
            | AppTransitionOutcome::NotSent
            | AppTransitionOutcome::Stale
            | AppTransitionOutcome::InsufficientCredits
            | AppTransitionOutcome::Rejected { .. },
            _,
        ) => WriteEvidence::none(),
    };
    Written {
        value: outcome,
        evidence,
    }
}

/// The outcome the proved block that holds the transition gives it: `code` is the result code
/// in that block, `None` when no such block was found, and `reported` what the result wait
/// failed with, which names the error a code stands for.
fn outcome_of_proved_code(
    code: Option<u32>,
    reported: Option<&dash_sdk::Error>,
) -> AppTransitionOutcome {
    let code = match code {
        None => return AppTransitionOutcome::Pending,
        Some(0) => return AppTransitionOutcome::Confirmed,
        // The nonce can be used by a copy of this transition that landed.
        Some(code) if NONCE_REFUSAL_CODES.contains(&code) => return AppTransitionOutcome::Pending,
        Some(code) => code,
    };
    match reported
        .and_then(result_refusal)
        .filter(|refusal| refusal.code() == code)
    {
        Some(refusal) => consensus_outcome(refusal),
        None => AppTransitionOutcome::Rejected {
            message: format!("Platform refused the transition with error code {code}"),
        },
    }
}

/// Whether some attempt of a failed broadcast may have been accepted. The SDK wraps such an
/// error as unconfirmed; the other kinds are read the same way should one arrive bare.
fn may_have_been_accepted(error: &dash_sdk::Error) -> bool {
    match error {
        dash_sdk::Error::StateTransitionResultUnconfirmed(_)
        | dash_sdk::Error::AlreadyExists(_)
        | dash_sdk::Error::TimeoutReached(..)
        | dash_sdk::Error::Cancelled(_) => true,
        dash_sdk::Error::NoAvailableAddressesToRetry(inner) => may_have_been_accepted(inner),
        _ => false,
    }
}

/// The final outcome of a broadcast no node accepted, `None` when sending it again can succeed.
fn refusal_outcome(error: &dash_sdk::Error) -> Option<AppTransitionOutcome> {
    if let Some(consensus) = error.consensus_error() {
        return Some(consensus_outcome(consensus));
    }
    match error {
        dash_sdk::Error::NoAvailableAddressesToRetry(inner) => refusal_outcome(inner),
        // A node's refusal this build cannot decode, or bytes over the size limit.
        dash_sdk::Error::Protocol(refusal) => Some(AppTransitionOutcome::Rejected {
            message: refusal.to_string(),
        }),
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
            status,
        ))) if status.code() == Code::InvalidArgument => Some(AppTransitionOutcome::Rejected {
            message: status.message().to_string(),
        }),
        _ => None,
    }
}

/// The consensus error a node says the transition ended with in its block, unproved, settled or
/// left unconfirmed by the SDK alike: only a proved code read on its own decides the outcome.
fn result_refusal(error: &dash_sdk::Error) -> Option<&ConsensusError> {
    wait_refusal_cause(error)
}

fn consensus_outcome(error: &ConsensusError) -> AppTransitionOutcome {
    if NONCE_REFUSAL_CODES.contains(&error.code()) {
        return AppTransitionOutcome::Stale;
    }
    match error {
        ConsensusError::StateError(
            StateError::InvalidIdentityRevisionError(_)
            | StateError::InvalidDocumentRevisionError(_),
        ) => AppTransitionOutcome::Stale,
        ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_))
        | ConsensusError::FeeError(FeeError::BalanceIsNotEnoughError(_)) => {
            AppTransitionOutcome::InsufficientCredits
        }
        other => AppTransitionOutcome::Rejected {
            message: other.to_string(),
        },
    }
}

#[cfg(test)]
mod tests;
