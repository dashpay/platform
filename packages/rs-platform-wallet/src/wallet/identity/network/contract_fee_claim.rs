//! Claim a data contract's fee pots on `IdentityWallet` (protocol version 14).
//!
//! A document type may charge a fee for actions on its documents (`actionFees`); the owner
//! part collects in the contract's owner pot and the moderators part in its moderators pot. A
//! `ContractFeeClaim` transition pays a pot out. rs-sdk builds, signs and proves the claim
//! (`dash_sdk::platform::transition::contract_fee_claim`); Drive decides whether it is
//! allowed, whether the pot was already paid out this epoch and how it is split. This module
//! orchestrates the claim for an identity this wallet holds and keeps the balances the proof
//! shows, and answers which of the wallet's identities may claim which pot, from the owners
//! of that knowledge: dpp's [`ContractFeePot::recipients`] for the team a contract names, and
//! rs-sdk's [`ModerationTeam`] for an elected contract's seated team.

use super::signing_key::SignerRef;
use std::collections::BTreeSet;
use std::future::Future;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::moderation_charters::ModerationTeam;
use dash_sdk::platform::transition::contract_fee_claim::{
    ClaimContractFeesWithMetadata, ClaimedContractFees,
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
///
/// It says who may sign a claim, nothing more: whether the pot holds enough to pay everyone
/// something and whether it was already paid out in the current epoch are Drive's checks at
/// claim time, refused with their consensus errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractFeeClaimEligibility {
    /// The contract asked about.
    pub contract_id: Identifier,
    /// The wallet's identities that may claim the owner pot: the contract owner, when this
    /// wallet holds it.
    pub owner_pot_claimants: BTreeSet<Identifier>,
    /// The wallet's identities that may claim the moderators pot, for the whole team.
    pub moderators_pot_claimants: BTreeSet<Identifier>,
    /// Who the moderators pot belongs to.
    pub moderators_pot_team: ModeratorsPotTeam,
}

impl IdentityWallet {
    /// Pay out `pot` of `contract_id`, signed by `claimant_identity_id`, an identity this
    /// wallet holds, and return the claim as its proof shows it: the pot's last claim, the
    /// credits left in it and the balances it paid.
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
    ) -> Result<ClaimedContractFees, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = SigningAttempts::new(signer);
        let attempts = &attempts;
        let (claimed, metadata) = self
            .sign_with_a_moderation_key(
                claimant_identity_id,
                attempts,
                |claimant, key| async move {
                    Ok(claimant
                        .claim_contract_fees_with_metadata(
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

        self.persist_claimed_balances(&claimed, &metadata).await;
        Ok(claimed)
    }

    /// Keep the balance of every identity of this wallet that the proof of `claimed` shows,
    /// as of the proof's block (`metadata`); the balances of identities this wallet does not
    /// hold are ignored.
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
    /// Reads the contract and, when it declares elected moderation, the team of its seated
    /// charter (`Sdk::fetch_moderation_team`), then answers with
    /// [`contract_fee_claim_eligibility`]. A host offers a claim only to the identities named
    /// here; Drive still checks the claim when it is sent. Like that function, it names
    /// recipients, not keys.
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::Sdk`] when a read fails.
    pub async fn contract_fee_claim_eligibility(
        &self,
        contract_id: &Identifier,
    ) -> Result<ContractFeeClaimEligibility, PlatformWalletError> {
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
    ) -> Result<Identity, PlatformWalletError> {
        let wm = self.core.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        info.identity_manager
            .wallet_identity(&self.core.wallet_id, identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// The ids of the signing identities this wallet holds.
    pub(super) async fn wallet_signing_identity_ids(
        &self,
    ) -> Result<Vec<Identifier>, PlatformWalletError> {
        let wm = self.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.core.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        Ok(info
            .identity_manager
            .wallet_identity_ids(&self.core.wallet_id))
    }

    /// Runs a contract user moderation or a contract fee claim of `identity_id`, an identity
    /// this wallet holds, that signs with the key the SDK's rule chooses
    /// (`signing_key_for_moderation`): `submit` signs (through `attempts`), broadcasts and
    /// waits, as the identity it is given, with the key it is given. A key the signer reports
    /// unavailable when asked to sign is passed over and `submit` runs again with the next key
    /// the rule chooses ([`SigningAttempts`]): rs-sdk signs before it broadcasts, so nothing
    /// was sent with a key passed over. Each key is chosen from the identity as the wallet
    /// holds it then, which `submit` is given, so a key disabled while the host refused the
    /// previous one is not chosen.
    pub(super) async fn sign_with_a_moderation_key<S, T, Submit, Submitted>(
        &self,
        identity_id: &Identifier,
        attempts: &SigningAttempts<'_, S>,
        submit: Submit,
    ) -> Result<T, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + ?Sized,
        Submit: Fn(Identity, IdentityPublicKey) -> Submitted,
        Submitted: Future<Output = Result<T, PlatformWalletError>>,
    {
        let chosen = std::sync::Mutex::new(None);
        let (chosen, submit) = (&chosen, &submit);
        attempts
            .sign_with_a_usable_key(
                || async {
                    // The identity as this handle's wallet generation holds it now: a wallet
                    // removed and imported again while the host signed supplies no key. The
                    // lock is released before the signer is asked.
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
                    // The identity the key was chosen from, just now.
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
    ) -> Result<(DataContract, Option<ModerationTeam>), PlatformWalletError> {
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

/// Who moderates `contract` and shares its moderators pot, given the team of its seated
/// charter (`seated_team`, read only for a contract that declares elected moderation and
/// ignored for any other): the seated team once an elected contract has one, otherwise the
/// team its declaration names, or nobody for a contract that declares no moderation.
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

/// Whether `contract` declares elected moderation, the case in which Drive reads the seated
/// charter before it judges a claim of the moderators pot or a moderation.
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
///
/// The owner pot is claimed by its recipient, the contract owner. The moderators pot of an
/// elected contract with a seated charter is claimed by the charter's leader or an active
/// member ([`ModerationTeam::contains`]); otherwise by the recipients the contract names
/// ([`ContractFeePot::recipients`]), which is nobody for a contract that declares no
/// moderation. This is the choice Drive's claim validation makes.
///
/// It is recipient-based, not key-based: a candidate is named for a pot when it is a recipient
/// of the pot, whether or not the wallet's signer holds a key it can claim with. A claim needs
/// a CRITICAL authentication key without contract bounds; a named identity without one fails
/// at claim time ([`IdentityWallet::claim_contract_fees_with_signer`]), and a host shows that
/// error where the claim was asked for.
pub fn contract_fee_claim_eligibility(
    contract: &DataContract,
    seated_team: Option<&ModerationTeam>,
    candidates: impl IntoIterator<Item = Identifier>,
) -> ContractFeeClaimEligibility {
    let candidates: BTreeSet<Identifier> = candidates.into_iter().collect();
    let owner_recipients = ContractFeePot::Owner.recipients(contract);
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
