//! Claim a data contract's fee pots on `IdentityWallet` (protocol version 14), and what a
//! holding of a contract's fee shares earned (protocol version 16).

use super::signing_key::SignerRef;
use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::contract_fee_shares::{
    ContractFeeShareHoldingQuery, ContractFeeShareHoldingState,
};
use dash_sdk::platform::moderation_charters::ModerationTeam;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::contract_fee_claim::{
    ClaimContractFeesWithWaitResult, ContractFeeClaimResult,
};
use dash_sdk::platform::transition::contract_user_moderation::signing_key_for_moderation;
use dash_sdk::platform::Fetch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{DataContract, Identifier};

use crate::error::PlatformWalletError;
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

use super::signing_key::SigningAttempts;
use super::*;

/// Who a contract's moderators pot belongs to when it is read, which decides who may claim
/// it. Drive makes the same choice when it validates a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeratorsPotTeam {
    /// The contract declares no moderation, so it has no team and nobody claims its
    /// moderators pot.
    NoModeration,
    /// The team the contract's moderation declaration names: its owner or its appointed
    /// moderators ([`ContractFeePot::recipients`]).
    Declared,
    /// An elected contract with no seated charter: the interim team its declaration names
    /// ([`ContractFeePot::recipients`]), which may be nobody.
    ElectedInterim,
    /// An elected contract with a seated charter: the charter's leader and its active
    /// members ([`ModerationTeam::contains`]), read from the moderation charters contract.
    ElectedSeated,
}

/// Which identities of a wallet may claim which fee pot of a contract, as the contract and,
/// for an elected contract, the moderation charters contract read when this was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractFeeClaimEligibility {
    /// The contract asked about.
    pub contract_id: Identifier,
    /// The wallet's identities that may claim the owner pot.
    ///
    /// For a contract without fee shares that is the contract owner, when this wallet holds
    /// it. For a contract that declares fee shares the owner pot belongs to the holders of the
    /// shares ([`claims_fee_share_holding`](ContractFeePot::claims_fee_share_holding)), and
    /// these are the wallet's identities that have a holding now: shares, or credits a holding
    /// without shares has left to claim. Shares change hands, so neither the contract owner
    /// nor the identities the declaration allocated them to are named unless they hold some.
    pub owner_pot_claimants: BTreeSet<Identifier>,
    /// What a claim of the owner pot would pay each of `owner_pot_claimants` as the network
    /// read when this was asked, for a contract that declares fee shares: empty for any other
    /// contract, whose owner is paid the whole pot. A claimant owed 0 is named with 0:
    /// Platform refuses its claim until a fee reaches the pot.
    pub fee_share_owed: BTreeMap<Identifier, Credits>,
    /// The wallet's identities that may claim the moderators pot, for the whole team.
    pub moderators_pot_claimants: BTreeSet<Identifier>,
    /// Who the moderators pot belongs to.
    pub moderators_pot_team: ModeratorsPotTeam,
}

impl IdentityWallet {
    /// Claim `pot` of `contract_id`, signed by `claimant_identity_id`, an identity this wallet
    /// holds, and return what the wait of the claim proved ([`ContractFeeClaimResult`]): a
    /// pot paid out whole, with its last claim, the credits left in it and the balances it
    /// paid, or, for the owner pot of a contract that shares it among the holders of its fee
    /// shares, the state of the claimant's holding and of the pot, with what the claim's
    /// receipt and block establish about the payout it made
    /// ([`SharedOwnerPotClaim::payout`](dash_sdk::platform::transition::contract_fee_claim::SharedOwnerPotClaim::payout)).
    /// That result names no amount paid, which no proof gives for every order of a block's
    /// transitions: [`ContractFeeClaimEligibility::fee_share_owed`] is what a holding is owed
    /// before the claim. When the contract gained its fee shares in the claim's own block,
    /// the result says whether the claim was the payout of the whole pot, when that is
    /// established, and that it is open when it is not. What the wait for the claim established comes back
    /// beside it ([`WriteStep::ContractFeeClaim`]): a claim is one transition, whoever claims.
    ///
    /// rs-sdk picks the signing key (the claimant's first CRITICAL authentication key without
    /// contract bounds that `signer` can sign with), fetches the contract again for the proof
    /// check, signs, broadcasts and waits for the proved state. The balance of every identity
    /// of this wallet the proof shows, the claimant's included, is kept as the proof's block
    /// confirms it. The signer is called with the wallet manager lock released.
    ///
    /// The proof of a moderators pot claim by a member of an elected contract's seated team
    /// shows the claimant's balance alone
    /// ([`ClaimedContractFees::balances`](dash_sdk::platform::transition::contract_fee_claim::ClaimedContractFees::balances)):
    /// the contract does not name that team, so the proof does not cover the others it paid.
    /// The other team members this wallet holds keep the balances they had before the claim
    /// until their balances are read again; this does not read them.
    ///
    /// # Errors
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `claimant_identity_id`;
    /// * [`PlatformWalletError::Sdk`] when `signer` holds no CRITICAL authentication key
    ///   without contract bounds of the claimant, which eligibility does not check (see
    ///   [`contract_fee_claim_eligibility`]);
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures. Platform's refusals keep
    ///   their consensus error: a claimant that is not a recipient of the pot or holds no fee
    ///   shares of the contract (`ContractFeeClaimNotAllowedError`), a pot already paid out in
    ///   this epoch (`ContractFeesAlreadyClaimedThisEpochError`), a pot too small to pay
    ///   everyone a credit or a holding owed nothing (`ContractFeesNothingToClaimError`) and a
    ///   contract that does not exist.
    pub async fn claim_contract_fees_with_signer<S>(
        &self,
        claimant_identity_id: &Identifier,
        contract_id: &Identifier,
        pot: ContractFeePot,
        signer: &S,
    ) -> WalletResult<Written<ContractFeeClaimResult>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = SigningAttempts::new(signer);
        let attempts = &attempts;
        let waited = self
            .sign_with_a_moderation_key(
                claimant_identity_id,
                attempts,
                |claimant, key| async move {
                    Ok(claimant
                        .claim_contract_fees_with_wait_result(
                            &self.core.sdk,
                            *contract_id,
                            pot,
                            Some(&key),
                            SignerRef(attempts),
                            None,
                        )
                        .await?)
                },
            )
            .await?;

        Ok(self.settle_contract_fee_claim(waited).await)
    }

    /// Keeps the balances the wait of a claim proved, and hands back the claim with what
    /// that wait established.
    pub(super) async fn settle_contract_fee_claim(
        &self,
        waited: TypedWaitResult<ContractFeeClaimResult>,
    ) -> Written<ContractFeeClaimResult> {
        let (claimed, wait) = split_typed_wait(waited);
        self.persist_claimed_balances(&claimed, &wait.metadata)
            .await;
        Written {
            value: claimed,
            evidence: WriteEvidence::waited(WriteStep::ContractFeeClaim, wait),
        }
    }

    async fn persist_claimed_balances(
        &self,
        claimed: &ContractFeeClaimResult,
        metadata: &ResponseMetadata,
    ) {
        for (identity_id, balance) in claimed.balances() {
            self.persist_proven_owner_balance(&identity_id, Some(balance), metadata.clone())
                .await;
        }
    }

    /// Which of this wallet's signing identities may claim which fee pot of `contract_id`.
    ///
    /// Reads the contract and, when it declares elected moderation, the team of its seated charter
    /// (`Sdk::fetch_moderation_team`). When the contract declares fee shares it also reads, with a
    /// proof, what each of this wallet's signing identities holds of them
    /// (`getContractFeeShareHolding`), since the owner pot then belongs to whoever holds the
    /// shares now. It answers with [`contract_fee_claim_eligibility`]. A host offers a claim only
    /// to the identities named here; Drive still checks the claim when it is sent. Like that
    /// function, it names recipients, not keys.
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::Sdk`] when a read fails.
    pub async fn contract_fee_claim_eligibility(
        &self,
        contract_id: &Identifier,
    ) -> WalletResult<ContractFeeClaimEligibility> {
        let (contract, seated_team) = self.fetch_contract_and_seated_team(contract_id).await?;
        let wallet_identities = self.wallet_signing_identity_ids().await?;
        let fee_share_holdings = if ContractFeePot::Owner.claims_fee_share_holding(&contract) {
            self.fetch_fee_share_holdings(&contract, &wallet_identities)
                .await?
        } else {
            BTreeMap::new()
        };
        contract_fee_claim_eligibility(
            &contract,
            seated_team.as_ref(),
            &fee_share_holdings,
            wallet_identities,
        )
    }

    /// What each of `identities` holds of the fee shares of `contract` now, with what says what
    /// it is owed, read with a proof: one entry per identity that has a holding.
    async fn fetch_fee_share_holdings(
        &self,
        contract: &DataContract,
        identities: &[Identifier],
    ) -> WalletResult<BTreeMap<Identifier, ContractFeeShareHoldingState>> {
        let mut holdings = BTreeMap::new();
        for identity_id in identities {
            let query = ContractFeeShareHoldingQuery {
                contract_id: contract.id(),
                identity_id: *identity_id,
            };
            let state = ContractFeeShareHoldingState::fetch(&self.core.sdk, query).await?;
            if let Some(state) = state.filter(|state| state.holding.is_some()) {
                holdings.insert(*identity_id, state);
            }
        }
        Ok(holdings)
    }

    /// The signing identity `identity_id` this wallet holds, as this handle's wallet generation
    /// holds it now, cloned out of the wallet manager so the lock is released before anything
    /// is signed.
    ///
    /// # Errors
    /// * [`PlatformWalletError::WalletNotFound`] when the wallet was removed, or removed and
    ///   created again, since this handle was taken;
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `identity_id` (an observed one does not count).
    pub(super) async fn wallet_signing_identity(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Identity> {
        let info = self.core.ledger().read().await?;
        info.identity_manager
            .wallet_identity(&self.core.wallet_id, identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    pub(super) async fn wallet_signing_identity_ids(&self) -> WalletResult<Vec<Identifier>> {
        let info = self.core.ledger().read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        Ok(info
            .identity_manager
            .wallet_identity_ids(&self.core.wallet_id))
    }

    pub(super) async fn sign_with_a_moderation_key<S, T, Submit, Submitted>(
        &self,
        identity_id: &Identifier,
        attempts: &SigningAttempts<'_, S>,
        submit: Submit,
    ) -> WalletResult<T>
    where
        S: Signer<IdentityPublicKey> + ?Sized,
        Submit: Fn(Identity, IdentityPublicKey) -> Submitted,
        Submitted: Future<Output = WalletResult<T>>,
    {
        self.sign_with_a_key_of(
            identity_id,
            attempts,
            |identity| {
                let key_id = signing_key_for_moderation(identity, attempts)?;
                identity.public_keys().get(&key_id).cloned().ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "identity {identity_id} holds no key {key_id}"
                    ))
                })
            },
            submit,
        )
        .await
    }

    /// Submits as the signing identity `identity_id`, with the key `choose` takes of it. When
    /// the signer turns out not to hold that key, the next one is chosen.
    pub(super) async fn sign_with_a_key_of<S, T, Choose, Submit, Submitted>(
        &self,
        identity_id: &Identifier,
        attempts: &SigningAttempts<'_, S>,
        choose: Choose,
        submit: Submit,
    ) -> WalletResult<T>
    where
        S: Signer<IdentityPublicKey> + ?Sized,
        Choose: Fn(&Identity) -> WalletResult<IdentityPublicKey>,
        Submit: Fn(Identity, IdentityPublicKey) -> Submitted,
        Submitted: Future<Output = WalletResult<T>>,
    {
        let chosen = std::sync::Mutex::new(None);
        let (chosen, choose, submit) = (&chosen, &choose, &submit);
        attempts
            .sign_with_a_usable_key(
                || async {
                    let identity = self.wallet_signing_identity(identity_id).await?;
                    let key = choose(&identity)?;
                    *chosen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(identity);
                    Ok::<_, PlatformWalletError>(key)
                },
                |key| {
                    let identity = chosen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    async move {
                        let identity = identity.ok_or_else(|| {
                            PlatformWalletError::InvalidIdentityData(
                                "no key was chosen to sign with".to_string(),
                            )
                        })?;
                        submit(identity, key).await
                    }
                },
            )
            .await
    }

    /// `contract_id` and, when it declares elected moderation, the team of its seated charter
    /// (`Sdk::fetch_moderation_team`, `None` while none is seated): what Drive reads to decide
    /// who moderates the contract and who shares its moderators pot.
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::Sdk`] when a read fails.
    pub(super) async fn fetch_contract_and_seated_team(
        &self,
        contract_id: &Identifier,
    ) -> WalletResult<(DataContract, Option<ModerationTeam>)> {
        let contract = DataContract::fetch(&self.core.sdk, *contract_id)
            .await?
            .ok_or(PlatformWalletError::ContractNotFound {
                contract_id: *contract_id,
            })?;
        let seated_team = if declares_elected_moderation(&contract) {
            self.core.sdk.fetch_moderation_team(*contract_id).await?
        } else {
            None
        };
        Ok((contract, seated_team))
    }
}

pub(super) fn moderators_team(
    contract: &DataContract,
    seated_team: Option<&ModerationTeam>,
) -> ModeratorsPotTeam {
    match (declares_elected_moderation(contract), seated_team) {
        (true, Some(_)) => ModeratorsPotTeam::ElectedSeated,
        (true, None) => ModeratorsPotTeam::ElectedInterim,
        (false, _) if contract.config().moderation().is_some() => ModeratorsPotTeam::Declared,
        (false, _) => ModeratorsPotTeam::NoModeration,
    }
}

pub(super) fn declares_elected_moderation(contract: &DataContract) -> bool {
    contract
        .config()
        .moderation()
        .and_then(|moderation| moderation.moderators.elected())
        .is_some()
}

/// Which of `candidates` may claim which fee pot of `contract`, given the team of the
/// contract's seated charter (`seated_team`, read only for a contract that declares elected
/// moderation; ignored for any other) and, for a contract that declares fee shares, what the
/// candidates hold of them now (`fee_share_holdings`, one state per candidate with a holding;
/// ignored for any other contract).
///
/// The owner pot of a contract with fee shares belongs to the identities that hold the shares
/// when the claim is made. The candidates named are the ones with a holding: shares, or
/// credits a holding without shares has left to claim. What each is owed is computed by dpp's
/// accounting, the arithmetic the claim is validated with.
///
/// # Errors
/// * [`PlatformWalletError::Sdk`] when a holding state cannot be accounted for the contract:
///   it was read for another contract, or holds what nothing writes.
pub fn contract_fee_claim_eligibility(
    contract: &DataContract,
    seated_team: Option<&ModerationTeam>,
    fee_share_holdings: &BTreeMap<Identifier, ContractFeeShareHoldingState>,
    candidates: impl IntoIterator<Item = Identifier>,
) -> WalletResult<ContractFeeClaimEligibility> {
    let candidates: BTreeSet<Identifier> = candidates.into_iter().collect();
    let mut fee_share_owed = BTreeMap::new();
    let owner_pot_claimants = if ContractFeePot::Owner.claims_fee_share_holding(contract) {
        for candidate in &candidates {
            let Some(state) = fee_share_holdings
                .get(candidate)
                .filter(|state| state.holding.is_some())
            else {
                continue;
            };
            let owed = state.owed(contract).map_err(|error| {
                PlatformWalletError::Sdk(dash_sdk::Error::Generic(format!(
                    "the fee share holding of identity {candidate} cannot be accounted: {error}"
                )))
            })?;
            fee_share_owed.insert(*candidate, owed);
        }
        fee_share_owed.keys().copied().collect()
    } else {
        let owner_recipients = ContractFeePot::Owner.recipients(contract);
        candidates
            .intersection(&owner_recipients)
            .copied()
            .collect()
    };

    let moderators_pot_team = moderators_team(contract, seated_team);
    let moderators_pot_claimants = match (moderators_pot_team, seated_team) {
        (ModeratorsPotTeam::ElectedSeated, Some(team)) => candidates
            .iter()
            .filter(|candidate| team.contains(candidate))
            .copied()
            .collect(),
        _ => {
            let recipients = ContractFeePot::Moderators.recipients(contract);
            candidates.intersection(&recipients).copied().collect()
        }
    };

    Ok(ContractFeeClaimEligibility {
        contract_id: contract.id(),
        owner_pot_claimants,
        fee_share_owed,
        moderators_pot_claimants,
        moderators_pot_team,
    })
}

#[cfg(test)]
mod tests;
