//! Pay out the fee pots of a data contract (protocol version 14), and claim what a holding of
//! a contract's fee shares earned (protocol version 16).
//!
//! A document type may charge a fixed fee in credits for actions on its documents (the
//! `actionFees` keyword). The `owner` parts collect in the contract's owner pot and the
//! `moderators` parts in its moderators pot. A [`ContractFeeClaimTransition`], signed by a
//! CRITICAL authentication key, pays a pot out: the owner pot to the contract owner, who alone
//! may claim it, and the moderators pot in equal shares to the contract's moderation team (by
//! the proposal's reward split for an elected contract's seated team), any member of which may
//! claim it. A pot is paid out at most once per epoch.
//!
//! A contract may divide its owner pot into fee shares (`config.feeShares`). The same claim of
//! the `owner` pot then pays the identity that signs it what its own holding of the shares is
//! owed, whenever it is owed something: the contract owner has no more right to the pot than
//! what it holds. [`ContractFeeShareHoldingState::owed`](crate::platform::contract_fee_shares::ContractFeeShareHoldingState::owed)
//! tells what such a claim would pay before it is sent.
//!
//! One call serves both, and its result says which the network executed
//! ([`ContractFeeClaimResult`]): a contract can gain its fee shares between the moment a
//! caller read it and the block that takes the claim.
//!
//! ```ignore
//! let claim = moderator_identity
//!     .claim_contract_fees(&sdk, contract_id, ContractFeePot::Moderators, None, signer, None)
//!     .await?;
//!
//! match holder_identity
//!     .claim_contract_fees(&sdk, contract_id, ContractFeePot::Owner, None, signer, None)
//!     .await?
//! {
//!     ContractFeeClaimResult::FeeShareHolding(claimed) => {
//!         println!("paid {:?}, holding left {:?}", claimed.claimed, claimed.holding_left());
//!     }
//!     ContractFeeClaimResult::WholePot(claimed) => {
//!         println!("the pot holds {} credits", claimed.remaining_credits);
//!     }
//! }
//! ```

use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::{ContractFeeShareClaimState, ContractFeeShareHolding};
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::Identifier;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dpp::state_transition::proof_result::{
    EntryState, StateEntry, StateKey, StateTransitionProofResult, StateValue,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::{
    owner_pot_claim_proof_shows_fee_shares, ContextProvider, StateBeforeBlock,
    StateTransitionResultAroundBlock,
};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::contract_user_moderation::{
    ensure_provider_resolves_contract, signing_key_for_moderation,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::{Error, Sdk};

use super::waitable::Waitable;

/// A contract fee pot after a claim that paid it out whole, as the proof of the claim shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedContractFees {
    /// The contract whose pot was paid out
    pub contract_id: Identifier,
    /// The pot that was paid out
    pub pot: ContractFeePot,
    /// The last claim of the pot, which is this claim unless the pot was claimed again since:
    /// its epoch, the time of its block and the identity that signed it
    pub last_claim: ContractFeePotLastClaim,
    /// The credits left in the pot: what the split left over, and any fee collected since the
    /// claim
    pub remaining_credits: Credits,
    /// The balance, after the claim, of every identity the contract names as a recipient of the
    /// pot; for a claim by a member of an elected contract's seated team, which the contract
    /// does not name, the claimant's balance alone
    pub balances: BTreeMap<Identifier, Credits>,
}

impl TryFrom<StateTransitionProofResult> for ClaimedContractFees {
    type Error = Error;

    fn try_from(value: StateTransitionProofResult) -> Result<Self, Self::Error> {
        match ContractFeeClaimResult::try_from(value)? {
            ContractFeeClaimResult::WholePot(claimed) => Ok(claimed),
            ContractFeeClaimResult::FeeShareHolding(claimed) => Err(Error::Generic(format!(
                "expected the payout of a whole contract fee pot, got the claim of the holding                  identity {} has of the fee shares of contract {}: read it as a                  ContractFeeClaimResult",
                claimed.state.claimant_id, claimed.state.contract_id
            ))),
        }
    }
}

/// The state a claim of a holding of a contract's fee shares left, as the proof of the claim
/// shows it, with what the claim paid when the wait shows that too.
///
/// `state` is the affected state at the block the proof is of, not evidence that the claim
/// executed: see [`ContractFeeShareClaimState`]. Whether it executed is what the receipt of
/// its transaction says ([`TypedWaitResult::is_execution_proved`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimedFeeShareHolding {
    /// The claimant's balance and holding, the pot and what was paid out of it, and what the
    /// holding is owed in that state: 0 right after a claim, more once a later fee reached the
    /// pot.
    pub state: ContractFeeShareClaimState,
    /// The credits the claim's block paid the holding, when the wait carried the state before
    /// that block and the two states show it
    /// ([`ContractFeeShareHolding::paid_between`]): the difference between what the holding
    /// was owed going into the block and nothing, by the arithmetic the claim is validated
    /// with.
    ///
    /// `None` when it cannot be told: the node sent no state before the block (the wait came
    /// after the block was finalized), the claimant had no holding before the block, or its
    /// shares changed in the same block. The claim may have paid all the same: read
    /// [`ContractFeeShareHoldingState::owed`](crate::platform::contract_fee_shares::ContractFeeShareHoldingState::owed)
    /// before a claim to know what it will pay.
    ///
    /// It is the amount of the block, not of one transition: a second claim of the same
    /// holder in that block is part of it.
    pub claimed: Option<Credits>,
}

impl ClaimedFeeShareHolding {
    /// The holding the claim left: its shares, settled, with nothing unclaimed. `None` when
    /// the claimant holds none: a holding without shares is removed by the claim that pays
    /// what it had unclaimed.
    pub fn holding_left(&self) -> Option<ContractFeeShareHolding> {
        self.state.holding
    }
}

/// What a claim of a contract fee pot left, as the proof of the claim shows it: the pot paid
/// out whole, or the claimant's holding of the contract's fee shares paid what it was owed.
///
/// Which one it is follows from the contract and the state the network held when it executed
/// the claim, not from what the caller knew when it sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractFeeClaimResult {
    /// The pot was paid out whole to its recipients: the owner pot of a contract without fee
    /// shares, or the moderators pot of any contract.
    WholePot(ClaimedContractFees),
    /// The owner pot of a contract with fee shares paid the claimant's holding.
    FeeShareHolding(ClaimedFeeShareHolding),
}

impl ContractFeeClaimResult {
    /// The contract whose pot was claimed.
    pub fn contract_id(&self) -> Identifier {
        match self {
            Self::WholePot(claimed) => claimed.contract_id,
            Self::FeeShareHolding(claimed) => claimed.state.contract_id,
        }
    }

    /// The pot that was claimed.
    pub fn pot(&self) -> ContractFeePot {
        match self {
            Self::WholePot(claimed) => claimed.pot,
            Self::FeeShareHolding(_) => ContractFeePot::Owner,
        }
    }

    /// The credit balances the proof shows, by identity: of the recipients of a whole pot, or
    /// of the claimant of a holding.
    pub fn balances(&self) -> BTreeMap<Identifier, Credits> {
        match self {
            Self::WholePot(claimed) => claimed.balances.clone(),
            Self::FeeShareHolding(claimed) => {
                BTreeMap::from([(claimed.state.claimant_id, claimed.state.balance)])
            }
        }
    }
}

impl TryFrom<StateTransitionProofResult> for ContractFeeClaimResult {
    type Error = Error;

    /// The result as the proof of the claim's own block shows it. What a holding was paid
    /// takes the state before that block too, so it is left `None` here and filled in by the
    /// claim's wait.
    fn try_from(value: StateTransitionProofResult) -> Result<Self, Self::Error> {
        match value {
            StateTransitionProofResult::VerifiedContractFeeClaim(
                contract_id,
                pot,
                last_claim,
                remaining_credits,
                balances,
            ) => Ok(Self::WholePot(ClaimedContractFees {
                contract_id,
                pot,
                last_claim,
                remaining_credits,
                balances,
            })),
            StateTransitionProofResult::VerifiedContractFeeShareClaim(state) => {
                Ok(Self::FeeShareHolding(ClaimedFeeShareHolding {
                    state,
                    claimed: None,
                }))
            }
            other => Err(Error::Generic(format!(
                "expected a contract fee claim proof result, got {other}"
            ))),
        }
    }
}

/// The holding `state`'s claimant had in the state before the claim's block, as the wait read
/// it: `Some(None)` when that state shows it had none, `None` when the state before the block
/// does not answer for it.
fn holding_before_block(
    before: &StateBeforeBlock,
    state: &ContractFeeShareClaimState,
) -> Option<Option<ContractFeeShareHolding>> {
    let StateTransitionProofResult::VerifiedStateEntries(entries) = &before.state else {
        return None;
    };
    entries.iter().find_map(|StateEntry { key, state: held }| {
        let StateKey::FeeShareHolding {
            contract_id,
            identity_id,
        } = key
        else {
            return None;
        };
        if *contract_id != state.contract_id || *identity_id != state.claimant_id {
            return None;
        }
        match held {
            EntryState::Value(StateValue::FeeShareHolding(holding)) => Some(Some(*holding)),
            EntryState::Absent => Some(None),
            _ => None,
        }
    })
}

impl ClaimedFeeShareHolding {
    /// This result with what the claim's block paid the holding, read from `before`, the
    /// verified state before that block. The arithmetic is dpp's.
    fn with_state_before_block(mut self, before: Option<&StateBeforeBlock>) -> Self {
        self.claimed = before
            .and_then(|before| holding_before_block(before, &self.state))
            .flatten()
            .and_then(|held| held.paid_between(self.state.holding.as_ref()));
        self
    }
}

/// The contract of `transition` when it is a claim of an owner fee pot, the one claim whose
/// reading depends on whether the contract declares fee shares.
pub(super) fn owner_pot_claim_contract(transition: &StateTransition) -> Option<Identifier> {
    let StateTransition::ContractFeeClaim(claim) = transition else {
        return None;
    };
    (claim.pot() == ContractFeePot::Owner).then(|| claim.data_contract_id())
}

/// Whether the contract `provider` holds for `contract_id` declares fee shares. A declaration
/// is never changed or removed, so a copy that has it is not from before it.
fn held_contract_declares_fee_shares(
    provider: &dyn ContextProvider,
    contract_id: &Identifier,
    platform_version: &PlatformVersion,
) -> bool {
    provider
        .get_data_contract(contract_id, platform_version)
        .ok()
        .flatten()
        .is_some_and(|contract| contract.config().fee_shares().is_some())
}

/// Verifies the answer to the wait of a claim of the owner pot of `contract_id`, with the
/// contract as the network holds it when this client's copy is from before the contract
/// declared its fee shares.
///
/// The proof of such a claim is of the same keys whatever the contract declares, and is read
/// with the contract the client holds. An update can add fee shares to the contract between
/// the fetch that precedes the claim and the block that executes it. The claim then pays the
/// claimant's holding, and a client still holding the earlier contract reads its proof as the
/// payout of the whole pot, with the last payout the pot had before the shares, or cannot
/// read it at all when the pot had none. Neither is what happened.
///
/// So when the contract held declares no fee shares, the proof is asked whether its state
/// holds them (`shows_fee_shares`). When it does, the contract is fetched again, once for the
/// whole wait (`refetched`), and the same answer is verified again with it (`verify`). When
/// the fetch fails, or the contract it returns still declares none, the answer is not read:
/// [`Error::StaleDataContract`] ends the wait, which the caller of the wait reports as an
/// unconfirmed result, never as a failed claim or as the payout of a whole pot.
///
/// In every other case the first verification stands, and nothing more is fetched.
pub(super) async fn verify_owner_pot_claim_wait<V, Verified>(
    sdk: &Sdk,
    contract_id: Identifier,
    provider: &dyn ContextProvider,
    refetched: &AtomicBool,
    shows_fee_shares: impl FnOnce() -> Result<Option<bool>, drive_proof_verifier::Error>,
    verify: V,
) -> Result<StateTransitionResultAroundBlock, Error>
where
    V: Fn() -> Verified,
    Verified: Future<Output = Result<StateTransitionResultAroundBlock, Error>>,
{
    // First, as any wait is verified: it fetches the quorum keys the proofs are signed with,
    // which the question asked of the proof below relies on.
    let first = verify().await;
    if held_contract_declares_fee_shares(provider, &contract_id, sdk.version()) {
        return first;
    }
    // A proof that cannot be asked is left to the first verification, which failed on it too
    // or read a state without fee shares.
    if !matches!(shows_fee_shares(), Ok(Some(true))) {
        return first;
    }
    // The state holds fee shares the contract held does not declare: the first reading is of
    // a contract from before them, whatever it returned.
    let stale = Error::StaleDataContract { contract_id };
    if refetched.swap(true, Ordering::SeqCst) {
        return Err(stale);
    }
    tracing::debug!(
        %contract_id,
        "the proof of an owner fee pot claim shows fee shares the contract held does not          declare; fetching the contract again"
    );
    if let Err(error) = ensure_provider_resolves_contract(sdk, contract_id, true).await {
        tracing::debug!(%contract_id, %error, "the contract could not be fetched again");
        return Err(stale);
    }
    if !held_contract_declares_fee_shares(provider, &contract_id, sdk.version()) {
        return Err(stale);
    }
    verify().await
}

/// What [`verify_owner_pot_claim_wait`] asks of the answer to a wait: whether the state its
/// proof is of holds fee shares of the claimed contract.
pub(super) fn wait_proof_shows_fee_shares(
    sdk: &Sdk,
    request: &BroadcastStateTransitionRequest,
    response: &WaitForStateTransitionResultResponse,
    provider: &dyn ContextProvider,
) -> Result<Option<bool>, drive_proof_verifier::Error> {
    owner_pot_claim_proof_shows_fee_shares(request, response, provider, sdk.version())
}

#[async_trait::async_trait]
pub trait ClaimContractFees: Waitable {
    /// Claims `pot` of `contract_id`, signed by this identity, and resolves once the state the
    /// claim left is proved. The contract owner claims the owner pot of a contract without fee
    /// shares; a holder of the fee shares claims what its holding is owed out of the owner pot
    /// of a contract that declares them; any member of the contract's moderation team claims
    /// the moderators pot, for the whole team. If `signing_key_to_use` is not set, the first
    /// CRITICAL authentication key without contract bounds that the signer can sign with is
    /// used.
    ///
    /// The result is the claim the network executed ([`ContractFeeClaimResult`]). The proof
    /// shows the state the claim left, not this exact transition (the nonce is not stored),
    /// so it is waited for as affected state.
    ///
    /// A claim that executed is never returned as an error because this client's copy of the
    /// contract was from before the contract declared its fee shares: the contract is then
    /// fetched again, once, and the same proof read with it. When that fetch fails the
    /// result is [`Error::StateTransitionResultUnconfirmed`]: the claim may have paid, and is
    /// not to be sent again before the holding is read.
    async fn claim_contract_fees<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        pot: ContractFeePot,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<ContractFeeClaimResult, Error>;
}

/// [`ClaimContractFees`] that also returns the quorum-authenticated response metadata of the
/// proof: `metadata.height` is the block the proved balances are as of, which a caller that
/// keeps those balances pins them to.
#[async_trait::async_trait]
pub trait ClaimContractFeesWithMetadata: Waitable {
    /// [`ClaimContractFees::claim_contract_fees`], returning the proof's response metadata
    /// beside what the claim left.
    async fn claim_contract_fees_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        pot: ContractFeePot,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(ContractFeeClaimResult, ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl ClaimContractFees for Identity {
    async fn claim_contract_fees<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        pot: ContractFeePot,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<ContractFeeClaimResult, Error> {
        self.claim_contract_fees_with_wait_result(
            sdk,
            contract_id,
            pot,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

#[async_trait::async_trait]
impl ClaimContractFeesWithMetadata for Identity {
    async fn claim_contract_fees_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        pot: ContractFeePot,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(ContractFeeClaimResult, ResponseMetadata), Error> {
        self.claim_contract_fees_with_wait_result(
            sdk,
            contract_id,
            pot,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata))
    }
}

/// The [`ClaimContractFees`] write that returns what the claim left with what its wait
/// established. The `_with_metadata` form shares it.
#[async_trait::async_trait]
pub trait ClaimContractFeesWithWaitResult: ClaimContractFees {
    /// [`ClaimContractFees::claim_contract_fees`] that returns what the claim left with the
    /// guarantee, the metadata, the receipt and the state before the transition's block.
    async fn claim_contract_fees_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        pot: ContractFeePot,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<ContractFeeClaimResult>, Error>;
}

#[async_trait::async_trait]
impl ClaimContractFeesWithWaitResult for Identity {
    async fn claim_contract_fees_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        pot: ContractFeePot,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<ContractFeeClaimResult>, Error> {
        let signing_key_id = match signing_key_to_use {
            Some(key) => key.id(),
            None => signing_key_for_moderation(self, &signer)?,
        };

        // The proof of a claim is read with the contract the context provider holds: who a
        // whole pot pays, and whether the owner pot belongs to the holders of fee shares.
        // Both can change by a contract update, and a verifier working from an earlier copy
        // would refuse or misread a claim that executed and was paid for. So the contract is
        // fetched again, whatever copy the provider holds. An update that lands after this
        // fetch is met when the proof is read ([`verify_owner_pot_claim_wait`]).
        ensure_provider_resolves_contract(sdk, contract_id, true).await?;

        let user_fee_increase = settings.and_then(|settings| settings.user_fee_increase);
        let signer = &signer;
        let state_transition = sdk
            .sign_with_identity_contract_nonce(
                self.id(),
                contract_id,
                settings,
                |identity_contract_nonce| async move {
                    let state_transition =
                        ContractFeeClaimTransition::try_from_identity_with_signer(
                            self,
                            &signing_key_id,
                            contract_id,
                            pot,
                            identity_contract_nonce,
                            user_fee_increase.unwrap_or_default(),
                            signer,
                            sdk.version(),
                            None,
                        )
                        .await?;
                    ensure_valid_state_transition_structure(&state_transition, sdk.version())?;
                    Ok(state_transition)
                },
            )
            .await?;

        let waited = state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<ContractFeeClaimResult>(
                sdk, settings,
            )
            .await?;
        Ok(claimed_with_state_before_block(waited))
    }
}

/// `waited` with what the claim's block paid a holding, which takes the state before that
/// block the wait read beside the claim's own proof.
fn claimed_with_state_before_block(
    mut waited: TypedWaitResult<ContractFeeClaimResult>,
) -> TypedWaitResult<ContractFeeClaimResult> {
    if let ContractFeeClaimResult::FeeShareHolding(claimed) = waited.value {
        waited.value = ContractFeeClaimResult::FeeShareHolding(
            claimed.with_state_before_block(waited.verified_state_before_block()),
        );
    }
    waited
}

#[cfg(all(test, feature = "mocks"))]
mod tests;
