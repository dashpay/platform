//! Claim a data contract's fee pots on `IdentityWallet` (protocol version 14).

use super::signing_key::SignerRef;
use crate::WalletResult;
use std::collections::BTreeSet;
use std::future::Future;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::moderation_charters::ModerationTeam;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::contract_fee_claim::{
    ClaimContractFeesWithWaitResult, ClaimedContractFees,
};
use dash_sdk::platform::transition::contract_user_moderation::signing_key_for_moderation;
use dash_sdk::platform::Fetch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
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
    /// The wallet's identities that may claim the owner pot: the contract owner, when this
    /// wallet holds it. Nobody for a contract that declares fee shares, whose owner pot belongs
    /// to the holders of the shares
    /// ([`claims_fee_share_holding`](ContractFeePot::claims_fee_share_holding)): this wallet
    /// does not read the holdings yet, and the contract owner may hold none.
    pub owner_pot_claimants: BTreeSet<Identifier>,
    /// The wallet's identities that may claim the moderators pot, for the whole team.
    pub moderators_pot_claimants: BTreeSet<Identifier>,
    /// Who the moderators pot belongs to.
    pub moderators_pot_team: ModeratorsPotTeam,
}

impl IdentityWallet {
    /// Pay out `pot` of `contract_id`, signed by `claimant_identity_id`, an identity this
    /// wallet holds, and return the claim as its proof shows it: the pot's last claim, the
    /// credits left in it and the balances it paid, with what the wait for the claim
    /// established ([`WriteStep::ContractFeeClaim`]).
    ///
    /// rs-sdk picks the signing key (the claimant's first CRITICAL authentication key without
    /// contract bounds that `signer` can sign with), fetches the contract again for the proof
    /// check, signs, broadcasts and waits for the proved pot and balances. The balance of
    /// every identity of this wallet the proof shows, the claimant's included, is kept as the
    /// proof's block confirms it. The signer is called with the wallet manager lock released.
    ///
    /// The proof of a moderators pot claim by a member of an elected contract's seated team
    /// shows the claimant's balance alone ([`ClaimedContractFees::balances`]): the contract
    /// does not name that team, so the proof does not cover the others it paid. The other
    /// team members this wallet holds keep the balances they had before the claim until
    /// their balances are read again; this does not read them.
    ///
    /// # Errors
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `claimant_identity_id`;
    /// * [`PlatformWalletError::Sdk`] when `signer` holds no CRITICAL authentication key
    ///   without contract bounds of the claimant, which eligibility does not check (see
    ///   [`contract_fee_claim_eligibility`]);
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures. Platform's refusals keep
    ///   their consensus error: a claimant that is not a recipient of the pot
    ///   (`ContractFeeClaimNotAllowedError`), a pot already paid out in this epoch
    ///   (`ContractFeesAlreadyClaimedThisEpochError`), a pot too small to pay everyone a
    ///   credit (`ContractFeesNothingToClaimError`) and a contract that does not exist.
    pub async fn claim_contract_fees_with_signer<S>(
        &self,
        claimant_identity_id: &Identifier,
        contract_id: &Identifier,
        pot: ContractFeePot,
        signer: &S,
    ) -> WalletResult<Written<ClaimedContractFees>>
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
        waited: TypedWaitResult<ClaimedContractFees>,
    ) -> Written<ClaimedContractFees> {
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
        claimed: &ClaimedContractFees,
        metadata: &ResponseMetadata,
    ) {
        for (identity_id, balance) in &claimed.balances {
            self.persist_proven_owner_balance(identity_id, Some(*balance), metadata.clone())
                .await;
        }
    }

    /// Which of this wallet's signing identities may claim which fee pot of `contract_id`.
    ///
    /// Reads the contract and, when it declares elected moderation, the team of its seated charter
    /// (`Sdk::fetch_moderation_team`), then answers with [`contract_fee_claim_eligibility`]. A host
    /// offers a claim only to the identities named here; Drive still checks the claim when it is
    /// sent. Like that function, it names recipients, not keys.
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
        Ok(contract_fee_claim_eligibility(
            &contract,
            seated_team.as_ref(),
            wallet_identities,
        ))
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
        let chosen = std::sync::Mutex::new(None);
        let (chosen, submit) = (&chosen, &submit);
        attempts
            .sign_with_a_usable_key(
                || async {
                    let identity = self.wallet_signing_identity(identity_id).await?;
                    let key_id = signing_key_for_moderation(&identity, attempts)?;
                    let key = identity
                        .public_keys()
                        .get(&key_id)
                        .cloned()
                        .ok_or_else(|| {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "identity {identity_id} holds no key {key_id}"
                            ))
                        })?;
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
/// moderation; ignored for any other).
pub fn contract_fee_claim_eligibility(
    contract: &DataContract,
    seated_team: Option<&ModerationTeam>,
    candidates: impl IntoIterator<Item = Identifier>,
) -> ContractFeeClaimEligibility {
    let candidates: BTreeSet<Identifier> = candidates.into_iter().collect();
    let owner_recipients = if ContractFeePot::Owner.claims_fee_share_holding(contract) {
        BTreeSet::new()
    } else {
        ContractFeePot::Owner.recipients(contract)
    };
    let owner_pot_claimants = candidates
        .intersection(&owner_recipients)
        .copied()
        .collect();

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

    ContractFeeClaimEligibility {
        contract_id: contract.id(),
        owner_pot_claimants,
        moderators_pot_claimants,
        moderators_pot_team,
    }
}

#[cfg(test)]
mod tests;
