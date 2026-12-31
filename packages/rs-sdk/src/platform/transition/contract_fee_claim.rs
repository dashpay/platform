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
//! One call serves both, and its result says what the wait proved
//! ([`ContractFeeClaimResult`]): a contract can gain its fee shares between the moment a
//! caller read it and the block that takes the claim, and in the very block that takes it.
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
//!     ContractFeeClaimResult::SharedOwnerPot(claim) => {
//!         println!("holding {:?}, the claim paid: {:?}", claim.holding(), claim.payout);
//!     }
//!     ContractFeeClaimResult::WholePot(claimed) => {
//!         println!("the pot holds {} credits", claimed.remaining_credits);
//!     }
//! }
//! ```

use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dpp::data_contract::config::fee_shares::{ContractFeeShareClaimState, ContractFeeShareHolding};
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
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::{
    owner_pot_claim_proof_shows_fee_shares, ContextProvider, StateTransitionResultAroundBlock,
};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::platform::transition::batch::VerifiedTransactionReceipt;
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::platform::transition::contract_user_moderation::{
    ensure_provider_resolves_contract, signing_key_for_moderation,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::sdk::{verifier_version, ProofResponseMetadata};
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
            ContractFeeClaimResult::SharedOwnerPot(claim) => Err(Error::Generic(format!(
                "expected the payout of a whole contract fee pot, got the state of the owner pot \
                 contract {} shares among the holders of its fee shares, for identity {}: read \
                 it as a ContractFeeClaimResult",
                claim.state.contract_id, claim.state.claimant_id
            ))),
        }
    }
}

/// What the wait of a claim establishes about the payout the claim made, when its proof is of
/// a contract that shares its owner pot ([`SharedOwnerPotClaim::payout`]).
///
/// The proof of a claim of an owner pot is of the state at the end of a block, and a block
/// can hold the update that adds the contract's fee shares together with claims from before
/// and after it. The order of the transitions inside a block is in no proof a client reads.
/// So this says what the receipt of the claim and the block's state establish, and nothing
/// they do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedOwnerPotPayout {
    /// The claim paid the claimant's holding of the fee shares.
    ///
    /// Established by: the receipt shows the claim executed in the block the proof is of;
    /// that block's state records no payout of the whole pot signed by the claimant at the
    /// block's time, and an executed claim of a whole pot always leaves that record; and the
    /// state shows that holdings were paid.
    Holding,
    /// The claim executed in the block the proof is of, and that block's state records a
    /// payout of the whole pot signed by the claimant at the block's time
    /// ([`ContractFeeShareClaimState::last_claim`]), while it also shows that holdings were
    /// paid.
    ///
    /// Either this claim was that payout of the whole pot, made before the update that added
    /// the fee shares in the same block, or the claimant sent that payout as another
    /// transition of the block and this claim paid its holding after the update. Both leave
    /// this state, and the order of a block's transitions is not proved to a client, so the
    /// two are not told apart. The claimant's balance and holding are true either way.
    WholePotOrHolding,
    /// Not established: the wait carried no receipt of the claim in the block the proof is
    /// of (the answer came after that block, or the node sent none), so the state is the
    /// affected state alone.
    NotEstablished,
}

/// The state of the owner pot of a contract that shares it among the holders of its fee
/// shares, as the proof of a claim of that pot shows it, with what the claim's wait
/// establishes about the payout the claim made.
///
/// `state` is the affected state at the block the proof is of, not evidence that the claim
/// executed: see [`ContractFeeShareClaimState`]. Whether it executed is what the receipt of
/// its transaction says ([`TypedWaitResult::is_execution_proved`]).
///
/// It does not say how many credits the claim paid. No proof a client reads establishes that
/// for every order of a block's transitions: the holding before the block and after it are
/// the same for a holding that was left alone and for one whose shares left and came back
/// with a fee in between. What a holding is owed before a claim is what
/// [`ContractFeeShareHoldingState::owed`](crate::platform::contract_fee_shares::ContractFeeShareHoldingState::owed)
/// reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedOwnerPotClaim {
    /// The claimant's balance and holding, the pot, what was paid out of it to holders, what
    /// the holding is owed in that state (0 right after a claim, more once a later fee
    /// reached the pot), and the last payout of the whole pot, from before the fee shares.
    pub state: ContractFeeShareClaimState,
    /// What the wait establishes about the payout this claim made.
    pub payout: SharedOwnerPotPayout,
}

impl SharedOwnerPotClaim {
    /// The claimant's holding in the proved state: settled, with nothing unclaimed, right
    /// after a claim that paid it. `None` when the claimant holds none: a holding without
    /// shares is removed by the claim that pays what it had unclaimed.
    pub fn holding(&self) -> Option<ContractFeeShareHolding> {
        self.state.holding
    }

    /// The last payout of the whole pot the proved state records, which names the identity
    /// that signed it and the time of its block. `None` when the pot was never paid out
    /// whole.
    pub fn last_whole_pot_payout(&self) -> Option<ContractFeePotLastClaim> {
        self.state.last_claim
    }

    /// Whether the proved state records a payout of the whole pot signed by the claimant in
    /// a block of the time `block_time_ms`: with the time of the block that holds the claim,
    /// whether this claim may have been that payout
    /// ([`SharedOwnerPotPayout::WholePotOrHolding`]).
    pub fn records_whole_pot_payout_by_claimant_at(&self, block_time_ms: u64) -> bool {
        self.state.last_claim.is_some_and(|last_claim| {
            last_claim.claimant_id == self.state.claimant_id && last_claim.time_ms == block_time_ms
        })
    }

    /// This state read with the evidence of the claim's wait: the pot paid out whole when the
    /// evidence establishes that, and otherwise this state with what is established of the
    /// payout.
    ///
    /// The evidence counts only when `receipt` shows the claim executed (code 0) in the block
    /// `metadata` names, the block this state is of: the block's time and its state then say
    /// what happened in the claim's own block.
    ///
    /// * No payout of the whole pot by the claimant at the block's time is recorded. An
    ///   executed claim of a whole pot leaves that record, and no later one replaces it in
    ///   the same block (a pot is paid out whole once an epoch). So the claim paid the
    ///   claimant's holding: [`SharedOwnerPotPayout::Holding`].
    /// * Such a payout is recorded, and nothing was ever paid to a holding (`paid_out` is 0).
    ///   A claim that pays a holding pays more than nothing and adds it to that total, which
    ///   never goes down. So the claim was the payout of the whole pot, before the update
    ///   that added the fee shares in the same block: the result of a whole pot.
    /// * Such a payout is recorded and holdings were paid:
    ///   [`SharedOwnerPotPayout::WholePotOrHolding`].
    fn with_wait_evidence(
        mut self,
        receipt: Option<VerifiedTransactionReceipt>,
        metadata: &ResponseMetadata,
    ) -> ContractFeeClaimResult {
        let executed_in_proved_block = receipt
            .is_some_and(|receipt| receipt.code == 0 && receipt.block_height == metadata.height);
        if !executed_in_proved_block {
            self.payout = SharedOwnerPotPayout::NotEstablished;
            return ContractFeeClaimResult::SharedOwnerPot(self);
        }
        let whole_pot_payout = self
            .state
            .last_claim
            .filter(|_| self.records_whole_pot_payout_by_claimant_at(metadata.time_ms));
        let holdings_were_paid = self.state.paid_out != 0;
        match (whole_pot_payout, holdings_were_paid) {
            (Some(last_claim), false) => ContractFeeClaimResult::WholePot(ClaimedContractFees {
                contract_id: self.state.contract_id,
                pot: ContractFeePot::Owner,
                last_claim,
                remaining_credits: self.state.pot_credits,
                balances: BTreeMap::from([(self.state.claimant_id, self.state.balance)]),
            }),
            (Some(_), true) => {
                self.payout = SharedOwnerPotPayout::WholePotOrHolding;
                ContractFeeClaimResult::SharedOwnerPot(self)
            }
            (None, true) => {
                self.payout = SharedOwnerPotPayout::Holding;
                ContractFeeClaimResult::SharedOwnerPot(self)
            }
            // An executed claim that left neither record is state nothing writes.
            (None, false) => {
                self.payout = SharedOwnerPotPayout::NotEstablished;
                ContractFeeClaimResult::SharedOwnerPot(self)
            }
        }
    }
}

/// What the wait of a claim of a contract fee pot proved.
///
/// Which one it is follows from the contract and the state the network held at the block the
/// proof is of, and from the receipt of the claim, not from what the caller knew when it sent
/// the claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractFeeClaimResult {
    /// The pot as a claim that paid it out whole to its recipients left it: the owner pot of
    /// a contract without fee shares, or the moderators pot of any contract. Also the owner
    /// pot of a contract that gained its fee shares later in the claim's own block, when the
    /// wait establishes that this claim was the payout of the whole pot
    /// ([`SharedOwnerPotClaim`] says how).
    WholePot(ClaimedContractFees),
    /// At the block the proof is of, the contract shares its owner pot among the holders of
    /// its fee shares: the state of the claimant's holding and of the pot, and what the wait
    /// establishes about the payout this claim made ([`SharedOwnerPotClaim::payout`]).
    SharedOwnerPot(SharedOwnerPotClaim),
}

impl ContractFeeClaimResult {
    /// The contract whose pot was claimed.
    pub fn contract_id(&self) -> Identifier {
        match self {
            Self::WholePot(claimed) => claimed.contract_id,
            Self::SharedOwnerPot(claim) => claim.state.contract_id,
        }
    }

    /// The pot that was claimed.
    pub fn pot(&self) -> ContractFeePot {
        match self {
            Self::WholePot(claimed) => claimed.pot,
            Self::SharedOwnerPot(_) => ContractFeePot::Owner,
        }
    }

    /// The credit balances the proof shows, by identity: of the recipients of a whole pot, or
    /// of the claimant of a shared owner pot.
    pub fn balances(&self) -> BTreeMap<Identifier, Credits> {
        match self {
            Self::WholePot(claimed) => claimed.balances.clone(),
            Self::SharedOwnerPot(claim) => {
                BTreeMap::from([(claim.state.claimant_id, claim.state.balance)])
            }
        }
    }
}

impl TryFrom<StateTransitionProofResult> for ContractFeeClaimResult {
    type Error = Error;

    /// The result as the proof of the claim's own block shows it. What a claim of a shared
    /// owner pot paid takes the receipt of the claim too, so it is left
    /// [`SharedOwnerPotPayout::NotEstablished`] here and filled in by the claim's wait.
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
                Ok(Self::SharedOwnerPot(SharedOwnerPotClaim {
                    state,
                    payout: SharedOwnerPotPayout::NotEstablished,
                }))
            }
            other => Err(Error::Generic(format!(
                "expected a contract fee claim proof result, got {other}"
            ))),
        }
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

/// Whether `verified` reads the claim with a contract that declares fee shares: the reading of
/// a shared owner pot, which only such a contract gives.
fn reads_a_shared_owner_pot(verified: &StateTransitionResultAroundBlock) -> bool {
    matches!(
        verified.outcome.result(),
        StateTransitionProofResult::VerifiedContractFeeShareClaim(_)
    )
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
/// So unless the first reading is already the one a contract with fee shares gives, the proof
/// is asked whether its state holds them (`shows_fee_shares`). When it does, the contract is
/// fetched again, once for the whole wait (`refetched`), and the same answer is verified again
/// (`verify`). When the fetch fails, or the second reading fails or is still not the one a
/// contract with fee shares gives, the answer is not read: [`Error::StaleDataContract`] ends the wait,
/// which the caller of the wait reports as an unconfirmed result, never as a failed claim or
/// as the payout of a whole pot.
///
/// A proof that cannot be asked confirms nothing. When the first reading failed, its failure
/// is returned. When it verified and the question of the same proof fails, the reading is
/// held as one that may be of a contract from before the fee shares: the contract is fetched
/// again and the answer read again, as when the proof shows fee shares. A whole pot is never
/// reported on the word of a reading the proof could not be checked against.
///
/// What decides is the reading and the proof, not a look into the context provider: a
/// provider that fails to give the contract fails the reading, and is seen there.
pub(super) async fn verify_owner_pot_claim_wait<V, Verified>(
    sdk: &Sdk,
    contract_id: Identifier,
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
    if first.as_ref().is_ok_and(reads_a_shared_owner_pot) {
        return first;
    }
    match (shows_fee_shares(), &first) {
        // The state holds fee shares, and the reading is not of a contract that declares
        // them, whatever it returned: it is of a contract from before them.
        (Ok(Some(true)), _) => {}
        // No fee shares in the state, or a node that proves no such keys: the reading stands.
        (Ok(Some(false) | None), _) => return first,
        // The proof could not be asked. A reading that failed too is the failure to report.
        (Err(_), Err(_)) => return first,
        // A reading that verified is not confirmed by a question that failed: it is held as
        // one that may be of a contract from before the fee shares.
        (Err(error), Ok(_)) => {
            tracing::debug!(
                %contract_id,
                %error,
                "the proof of an owner fee pot claim verified and could not be asked whether \
                 its state holds fee shares"
            );
        }
    }
    let stale = Error::StaleDataContract { contract_id };
    if refetched.swap(true, Ordering::SeqCst) {
        return Err(stale);
    }
    tracing::debug!(
        %contract_id,
        "the proof of an owner fee pot claim shows fee shares the contract held does not \
         declare; fetching the contract again"
    );
    if let Err(error) = ensure_provider_resolves_contract(sdk, contract_id, true, None).await {
        tracing::debug!(%contract_id, %error, "the contract could not be fetched again");
        return Err(stale);
    }
    match verify().await {
        Ok(second) if reads_a_shared_owner_pot(&second) => Ok(second),
        // Still read, or refused, as a contract without fee shares reads it: the contract
        // fetched again is from before them too.
        Ok(_) => Err(stale),
        Err(error) => {
            tracing::debug!(%contract_id, %error, "the second reading of the claim failed");
            Err(stale)
        }
    }
}

/// What [`verify_owner_pot_claim_wait`] asks of the answer to a wait: whether the state its
/// proof is of holds fee shares of the claimed contract.
///
/// The proof is read with the tables the reading of the answer uses
/// ([`fee_share_question_version`]). `None` when those tables know no fee shares: the answer
/// is then signed before protocol version 16, where no contract has any.
pub(super) fn wait_proof_shows_fee_shares(
    sdk: &Sdk,
    request: &BroadcastStateTransitionRequest,
    response: &WaitForStateTransitionResultResponse,
    provider: &dyn ContextProvider,
) -> Result<Option<bool>, drive_proof_verifier::Error> {
    let signed_at = response.response_metadata()?.protocol_version;
    let Some(version) = fee_share_question_version(sdk.version(), signed_at) else {
        return Ok(None);
    };
    owner_pot_claim_proof_shows_fee_shares(request, response, provider, version)
}

/// The tables the proof of an owner pot claim is asked with whether its state holds fee
/// shares, for an SDK whose own version is `stored` and an answer signed at `signed_at`: the
/// ones the answer itself is read with ([`verifier_version`]), which are those of the
/// version the answer is signed at when that is newer than the SDK's own, pinned or not. An
/// SDK pinned below protocol version 16 reads an answer signed at 16 with the tables of 16,
/// so the question is asked with them too: asked with the SDK's own, it has no reader, and
/// the answer would be left to a reading made with a contract from before the fee shares.
///
/// `None` when those tables have no reader for the question. They are never older than the
/// version the answer is signed at, so the answer is then signed before protocol version
/// 16, where no contract has fee shares and there is nothing to ask.
fn fee_share_question_version(
    stored: &'static PlatformVersion,
    signed_at: u32,
) -> Option<&'static PlatformVersion> {
    let version = verifier_version(stored, signed_at);
    version
        .drive
        .methods
        .verify
        .state_transition
        .verify_owner_pot_claim_shows_fee_shares
        .is_some()
        .then_some(version)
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
    /// The result is what the wait proved ([`ContractFeeClaimResult`]). The proof shows the
    /// state the claim left, not this exact transition (the nonce is not stored), so it is
    /// waited for as affected state, and the receipt beside it says whether the claim
    /// executed.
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
        ensure_provider_resolves_contract(
            sdk,
            contract_id,
            true,
            settings.map(|settings| settings.request_settings),
        )
        .await?;

        let user_fee_increase = settings.and_then(|settings| settings.user_fee_increase);
        let signer = &signer;
        let sign = || {
            sdk.sign_with_identity_contract_nonce(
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
        };

        let waited = sdk
            .sign_and_wait::<ContractFeeClaimResult, _, _>(
                StateTransitionProofGuarantee::AffectedState,
                settings,
                sign,
            )
            .await?;
        Ok(with_wait_evidence(waited))
    }
}

/// `waited` with what its receipt and its block establish about the payout a claim of a
/// shared owner pot made ([`SharedOwnerPotClaim::with_wait_evidence`]).
fn with_wait_evidence(
    mut waited: TypedWaitResult<ContractFeeClaimResult>,
) -> TypedWaitResult<ContractFeeClaimResult> {
    if let ContractFeeClaimResult::SharedOwnerPot(claim) = waited.value {
        waited.value = claim.with_wait_evidence(waited.receipt, &waited.metadata);
    }
    waited
}

#[cfg(all(test, feature = "mocks"))]
mod tests;
