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

use super::document::SignerRef;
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
                            &self.sdk,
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

    /// The signing identity `identity_id` this wallet holds, cloned out of the wallet manager
    /// so the lock is released before anything is signed.
    ///
    /// # Errors
    /// [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    /// `identity_id` (an observed one does not count).
    pub(super) async fn wallet_signing_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        info.identity_manager
            .wallet_identity(&self.wallet_id, identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// The ids of the signing identities this wallet holds.
    pub(super) async fn wallet_signing_identity_ids(
        &self,
    ) -> Result<Vec<Identifier>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        Ok(info.identity_manager.wallet_identity_ids(&self.wallet_id))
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
                    let identity = {
                        let wm = self.wallet_manager.read().await;
                        self.current_wallet_info(&wm)?
                            .identity_manager
                            .wallet_identity(&self.wallet_id, identity_id)
                            .map(|managed| managed.identity.clone())
                            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
                    };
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
        let contract = DataContract::fetch(&self.sdk, *contract_id).await?.ok_or(
            PlatformWalletError::ContractNotFound {
                contract_id: *contract_id,
            },
        )?;
        let seated_team = if declares_elected_moderation(&contract) {
            self.sdk.fetch_moderation_team(*contract_id).await?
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
mod tests {
    use super::super::decision_proposal::tests::{owner, proposals_sdk, FixedSignatureSigner};
    use super::super::signing_key::tests::{lock_checking_signer, wallet_with_signing_keys_on};
    use super::*;
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::documents::page::MAX_DOCUMENTS_PAGE_SIZE;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::DocumentQuery;
    use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
    use dpp::consensus::state::contract_moderation::ContractFeesAlreadyClaimedThisEpochError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::moderation::elected::{ElectedModerators, InterimModerators};
    use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::document_type::action_fees::ContractFeePotLastClaim;
    use dpp::document::{Document, DocumentV0, DocumentV0Getters};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::moderation_charter::{
        property_names, ElectedCharter, ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
        ELECTED_CHARTER_DOCUMENT_TYPE_NAME, MODERATION_CHARTERS_CONTRACT_ID,
        REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
    };
    use dpp::platform_value::Value;
    use dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
    use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    const STORED_NONCE: u64 = 9;

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    const OWNER: u8 = 0x0A;

    /// A contract of `OWNER` declaring `moderators`, or no moderation at all.
    fn contract_with(moderators: Option<ContractModerators>) -> DataContract {
        let mut contract = get_data_contract_fixture(
            Some(id(OWNER)),
            0,
            PlatformVersion::latest().protocol_version,
        )
        .data_contract_owned();
        contract.set_owner_id(id(OWNER));
        let moderation = moderators.map(|moderators| ContractModerationConfig {
            banlist: true,
            suspensions: false,
            moderators,
            warnings: false,
        });
        let config: DataContractConfig = contract.config().clone();
        contract.set_config(config.with_moderation(moderation));
        contract
    }

    fn elected(interim: InterimModerators) -> ContractModerators {
        ContractModerators::Elected(Box::new(ElectedModerators {
            join_window: 0,
            vote_window: 0,
            challenge_cool_down: None,
            election_delay: None,
            max_added_moderators: 2,
            moderated_document_types: BTreeMap::new(),
            interim,
            owner_protected: false,
        }))
    }

    /// A seated team led by `leader` with the active `members`.
    fn seated(leader: u8, members: &[u8]) -> ModerationTeam {
        ModerationTeam {
            elected_charter_id: id(0xC1),
            submitted_charter_id: id(0xC2),
            leader_id: id(leader),
            members: members.iter().copied().map(id).collect(),
            elected_members: members.iter().copied().map(id).collect(),
        }
    }

    fn ids(bytes: &[u8]) -> BTreeSet<Identifier> {
        bytes.iter().copied().map(id).collect()
    }

    #[test]
    fn should_let_only_the_owner_claim_the_owner_pot() {
        let contract = contract_with(None);
        let held = contract_fee_claim_eligibility(&contract, None, [id(OWNER), id(2)]);
        assert_eq!(held.owner_pot_claimants, ids(&[OWNER]));
        assert_eq!(held.contract_id, contract.id());

        let not_held = contract_fee_claim_eligibility(&contract, None, [id(2), id(3)]);
        assert!(not_held.owner_pot_claimants.is_empty());
    }

    #[test]
    fn should_let_nobody_claim_the_moderators_pot_of_a_contract_without_moderation() {
        let contract = contract_with(None);
        let eligibility = contract_fee_claim_eligibility(&contract, None, [id(OWNER), id(2)]);
        assert_eq!(
            eligibility.moderators_pot_team,
            ModeratorsPotTeam::NoModeration
        );
        assert!(eligibility.moderators_pot_claimants.is_empty());
    }

    /// The candidates the contract names, as dpp's `recipients` reads the declaration: the
    /// owner for an owner-moderated contract, exactly the appointed set otherwise.
    #[test]
    fn should_let_the_declared_team_claim_the_moderators_pot() {
        let owner_moderated = contract_with(Some(ContractModerators::ContractOwner));
        let eligibility =
            contract_fee_claim_eligibility(&owner_moderated, None, [id(OWNER), id(2)]);
        assert_eq!(eligibility.moderators_pot_team, ModeratorsPotTeam::Declared);
        assert_eq!(eligibility.moderators_pot_claimants, ids(&[OWNER]));

        let appointed = contract_with(Some(ContractModerators::AppointedModerators(ids(&[2, 3]))));
        let eligibility =
            contract_fee_claim_eligibility(&appointed, None, [id(OWNER), id(2), id(4)]);
        assert_eq!(eligibility.moderators_pot_team, ModeratorsPotTeam::Declared);
        assert_eq!(
            eligibility.moderators_pot_claimants,
            ContractFeePot::Moderators
                .recipients(&appointed)
                .intersection(&ids(&[OWNER, 2, 4]))
                .copied()
                .collect::<BTreeSet<_>>()
        );
        assert_eq!(eligibility.moderators_pot_claimants, ids(&[2]));
    }

    /// A seated team passed for a contract that is not elected is not read: Drive reads a
    /// charter only for an elected contract.
    #[test]
    fn should_ignore_a_seated_team_for_a_contract_that_is_not_elected() {
        let contract = contract_with(Some(ContractModerators::ContractOwner));
        let team = seated(5, &[6]);
        let eligibility =
            contract_fee_claim_eligibility(&contract, Some(&team), [id(OWNER), id(5), id(6)]);
        assert_eq!(eligibility.moderators_pot_team, ModeratorsPotTeam::Declared);
        assert_eq!(eligibility.moderators_pot_claimants, ids(&[OWNER]));
    }

    #[test]
    fn should_let_the_interim_team_claim_until_a_charter_is_seated() {
        let contract = contract_with(Some(elected(InterimModerators::AppointedModerators(ids(
            &[2],
        )))));
        let eligibility = contract_fee_claim_eligibility(&contract, None, [id(OWNER), id(2)]);
        assert_eq!(
            eligibility.moderators_pot_team,
            ModeratorsPotTeam::ElectedInterim
        );
        assert_eq!(eligibility.moderators_pot_claimants, ids(&[2]));

        let unmoderated_interim = contract_with(Some(elected(InterimModerators::NoModeration)));
        let eligibility =
            contract_fee_claim_eligibility(&unmoderated_interim, None, [id(OWNER), id(2)]);
        assert_eq!(
            eligibility.moderators_pot_team,
            ModeratorsPotTeam::ElectedInterim
        );
        assert!(eligibility.moderators_pot_claimants.is_empty());
    }

    /// Once a charter is seated its leader and active members claim, and the interim team,
    /// the owner among it, no longer does, as Drive's seated claim checks.
    #[test]
    fn should_let_the_seated_leader_and_active_members_claim_and_not_the_interim_team() {
        let contract = contract_with(Some(elected(InterimModerators::ContractOwner)));
        let team = seated(5, &[6, 7]);
        let eligibility = contract_fee_claim_eligibility(
            &contract,
            Some(&team),
            [id(OWNER), id(5), id(6), id(8)],
        );
        assert_eq!(
            eligibility.moderators_pot_team,
            ModeratorsPotTeam::ElectedSeated
        );
        assert_eq!(eligibility.moderators_pot_claimants, ids(&[5, 6]));
        // The owner pot stays the owner's whoever moderates
        assert_eq!(eligibility.owner_pot_claimants, ids(&[OWNER]));
    }

    /// A contract Platform does not hold is its own error, before anything else is read.
    #[tokio::test]
    async fn should_report_a_contract_platform_does_not_hold() {
        let contract_id = id(0xEE);
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract_id, None::<DataContract>)
            .await
            .expect("expects the contract read");
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

        let error = wallet
            .identity()
            .contract_fee_claim_eligibility(&contract_id)
            .await
            .expect_err("no such contract");
        assert!(
            matches!(error, PlatformWalletError::ContractNotFound { contract_id: missing }
                if missing == contract_id),
            "{error:?}"
        );
    }

    /// The wallet's signing identity (the `owner()` the fixture holds) is offered the owner
    /// pot of a contract it owns, read once through the SDK; a contract that is not elected
    /// reads no charter (the mock answers nothing else).
    #[tokio::test]
    async fn should_offer_the_owner_pot_to_the_wallet_identity_that_owns_the_contract() {
        let mut contract = contract_with(Some(ContractModerators::ContractOwner));
        contract.set_owner_id(owner());
        let contract_id = contract.id();
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract_id, Some(contract))
            .await
            .expect("expects the contract read");
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

        let eligibility = wallet
            .identity()
            .contract_fee_claim_eligibility(&contract_id)
            .await
            .expect("reads");
        assert_eq!(eligibility.contract_id, contract_id);
        assert_eq!(eligibility.owner_pot_claimants, BTreeSet::from([owner()]));
        assert_eq!(
            eligibility.moderators_pot_claimants,
            BTreeSet::from([owner()])
        );
        assert_eq!(eligibility.moderators_pot_team, ModeratorsPotTeam::Declared);
    }

    fn charters_contract() -> DataContract {
        load_system_data_contract(
            SystemDataContract::ModerationCharters,
            PlatformVersion::latest(),
        )
        .expect("the moderation charters contract loads")
    }

    /// An equality on `field` of `document_type_name`, as rs-sdk's charter readers build it.
    fn charters_index_query(
        charters: &DataContract,
        document_type_name: &str,
        field: &str,
        value: Identifier,
    ) -> DocumentQuery {
        DocumentQuery::new(Arc::new(charters.clone()), document_type_name)
            .expect("a charters document type")
            .with_where(WhereClause {
                field: field.to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(value.to_buffer()),
            })
    }

    /// A mock SDK for the eligibility of the elected `contract`: it answers the contract read,
    /// the moderation charters contract read and the seated charter read of the contract with
    /// `seated` (an `electedCharter` document, or nothing), and for a seated charter its
    /// additions and removals, of which there are none.
    async fn elected_contract_sdk(
        contract: &DataContract,
        seated: Option<Document>,
    ) -> dash_sdk::Sdk {
        let charters = charters_contract();
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("expects the contract read")
            .expect_fetch(MODERATION_CHARTERS_CONTRACT_ID, Some(charters.clone()))
            .await
            .expect("expects the charters contract read");
        let seated_query = charters_index_query(
            &charters,
            ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
            property_names::TARGET_CONTRACT_ID,
            contract.id(),
        )
        .with_limit(1);
        let mut seated_documents = Documents::new();
        if let Some(document) = &seated {
            seated_documents.insert(document.id(), Some(document.clone()));
        }
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                seated_query,
                Some(seated_documents),
            )
            .await
            .expect("expects the seated charter read");
        if let Some(document) = &seated {
            for document_type_name in [
                ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
            ] {
                let changes_query = charters_index_query(
                    &charters,
                    document_type_name,
                    property_names::ELECTED_CHARTER_ID,
                    document.id(),
                )
                .with_limit(MAX_DOCUMENTS_PAGE_SIZE)
                .with_order_by(OrderClause {
                    field: property_names::MEMBER_ID.to_string(),
                    ascending: true,
                });
                sdk.mock()
                    .expect_fetch_many::<Identifier, Document, _, Documents>(
                        changes_query,
                        Some(Documents::new()),
                    )
                    .await
                    .expect("expects the team changes read");
            }
        }
        sdk
    }

    /// For an elected contract with a seated charter the wallet identity on the seated team
    /// (an elected member here) is offered the moderators pot, read through
    /// `fetch_moderation_team`; the interim team the contract declares is not consulted.
    #[tokio::test]
    async fn should_offer_the_moderators_pot_to_the_seated_team_member_the_wallet_holds() {
        let contract = contract_with(Some(elected(InterimModerators::AppointedModerators(ids(
            &[2],
        )))));
        let charter = ElectedCharter {
            target_contract_id: contract.id(),
            submitted_charter_id: id(0xC2),
            members: vec![owner(), id(6)],
        };
        let seated: Document = DocumentV0 {
            id: id(0xC1),
            owner_id: id(5),
            properties: charter.to_document_properties(),
            ..Default::default()
        }
        .into();
        let sdk = elected_contract_sdk(&contract, Some(seated)).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

        let eligibility = wallet
            .identity()
            .contract_fee_claim_eligibility(&contract.id())
            .await
            .expect("reads");
        assert_eq!(
            eligibility.moderators_pot_team,
            ModeratorsPotTeam::ElectedSeated
        );
        assert_eq!(
            eligibility.moderators_pot_claimants,
            BTreeSet::from([owner()])
        );
        // The contract is `OWNER`'s, which the wallet does not hold
        assert!(eligibility.owner_pot_claimants.is_empty());
    }

    /// For an elected contract with no seated charter the claimants are the interim team the
    /// declaration names, among the wallet's identities.
    #[tokio::test]
    async fn should_offer_the_moderators_pot_to_the_interim_team_while_no_charter_is_seated() {
        let contract = contract_with(Some(elected(InterimModerators::AppointedModerators(
            BTreeSet::from([owner(), id(2)]),
        ))));
        let sdk = elected_contract_sdk(&contract, None).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

        let eligibility = wallet
            .identity()
            .contract_fee_claim_eligibility(&contract.id())
            .await
            .expect("reads");
        assert_eq!(
            eligibility.moderators_pot_team,
            ModeratorsPotTeam::ElectedInterim
        );
        assert_eq!(
            eligibility.moderators_pot_claimants,
            BTreeSet::from([owner()])
        );
    }

    /// A claimant the wallet does not hold is refused before anything is read or signed.
    #[tokio::test]
    async fn should_refuse_a_claimant_the_wallet_does_not_hold() {
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let stranger = id(5);
        let error = wallet
            .identity()
            .claim_contract_fees_with_signer(
                &stranger,
                &id(0xEE),
                ContractFeePot::Owner,
                &FixedSignatureSigner,
            )
            .await
            .expect_err("not an identity of this wallet");
        assert!(
            matches!(error, PlatformWalletError::IdentityNotFound(missing) if missing == stranger),
            "{error:?}"
        );
    }

    /// rs-sdk asks the signer for a key with the wallet manager lock released; a signer
    /// holding no CRITICAL key of the claimant stops the claim before any request (the mock
    /// SDK answers none).
    #[tokio::test]
    async fn should_ask_the_signer_for_a_key_with_the_wallet_lock_released() {
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let signer = lock_checking_signer(wallet.identity());
        let error = wallet
            .identity()
            .claim_contract_fees_with_signer(
                &owner(),
                &id(0xEE),
                ContractFeePot::Moderators,
                &signer,
            )
            .await
            .expect_err("no key available");
        assert!(
            matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Generic(ref message))
                if message.contains("CRITICAL authentication key")),
            "{error:?}"
        );
    }

    /// The claim reads the contract again and the claimant's next contract nonce, then
    /// broadcasts the claim of the pot signed with the claimant's first CRITICAL key. The
    /// mock answers no broadcast, so the claim fails after sending it.
    #[tokio::test]
    async fn should_broadcast_the_claim_of_the_pot_signed_by_the_claimant() {
        let mut contract = contract_with(Some(ContractModerators::ContractOwner));
        contract.set_owner_id(owner());
        let contract_id = contract.id();
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract_id, Some(contract))
            .await
            .expect("expects the contract read");
        sdk.mock()
            .expect_fetch(
                (owner(), contract_id),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .expect("expects the nonce read");
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

        let error = wallet
            .identity()
            .claim_contract_fees_with_signer(
                &owner(),
                &contract_id,
                ContractFeePot::Owner,
                &FixedSignatureSigner,
            )
            .await
            .expect_err("the mock answers no broadcast");
        assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");

        let claimant = {
            let wm = wallet.identity().wallet_manager.read().await;
            wm.get_wallet_info(&wallet.wallet_id())
                .expect("the wallet")
                .identity_manager
                .wallet_identity(&wallet.wallet_id(), &owner())
                .expect("the claimant")
                .identity
                .clone()
        };
        // rs-sdk signs a claim with the first CRITICAL authentication key without
        // contract bounds that the signer holds (`FixedSignatureSigner` holds all).
        // The expectation names that key by those properties, not by its place in
        // the key map, so a fixture key added ahead of it does not move it.
        let signing_key_id = claimant
            .public_keys()
            .values()
            .find(|key| {
                key.purpose() == Purpose::AUTHENTICATION
                    && key.security_level() == SecurityLevel::CRITICAL
                    && key.contract_bounds().is_none()
            })
            .expect("the claimant's CRITICAL authentication key")
            .id();
        let claim = ContractFeeClaimTransition::try_from_identity_with_signer(
            &claimant,
            &signing_key_id,
            contract_id,
            ContractFeePot::Owner,
            STORED_NONCE + 1,
            0,
            &FixedSignatureSigner,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("the claim");
        let broadcast = claim
            .broadcast_request_for_state_transition()
            .expect("serializes");
        assert!(
            sdk.mock().request_count(&broadcast).await > 0,
            "the claim must broadcast the owner pot claim at nonce {}",
            STORED_NONCE + 1
        );
    }

    /// Every balance the proof of a claim shows for an identity this wallet holds is kept
    /// at the proof's block, and one of an identity it does not hold is ignored.
    #[tokio::test]
    async fn should_keep_the_proved_balance_of_each_wallet_identity_the_claim_paid() {
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let claimed = ClaimedContractFees {
            contract_id: id(0xEE),
            pot: ContractFeePot::Moderators,
            last_claim: ContractFeePotLastClaim {
                epoch_index: 3,
                time_ms: 1_700_000_000_000,
                claimant_id: owner(),
            },
            remaining_credits: 1,
            balances: BTreeMap::from([(owner(), 777_000), (id(5), 555_000)]),
        };
        let metadata = ResponseMetadata {
            height: 42,
            core_chain_locked_height: 7,
            time_ms: 1_700_000_000_000,
            ..Default::default()
        };
        wallet
            .identity()
            .persist_claimed_balances(&claimed, &metadata)
            .await;

        let wm = wallet.identity().wallet_manager.read().await;
        let manager = &wm
            .get_wallet_info(&wallet.wallet_id())
            .expect("the wallet")
            .identity_manager;
        assert_eq!(
            manager
                .wallet_identity(&wallet.wallet_id(), &owner())
                .expect("the claimant")
                .identity
                .balance(),
            777_000
        );
        assert!(manager.identity(&id(5)).is_none());
    }

    /// Platform's refusal of a pot already paid out this epoch keeps its consensus error,
    /// so the FFI hands the host its code.
    #[test]
    fn should_keep_platforms_refusal_of_a_pot_already_claimed_this_epoch() {
        let cause =
            ConsensusError::StateError(StateError::ContractFeesAlreadyClaimedThisEpochError(
                ContractFeesAlreadyClaimedThisEpochError::new(id(0xEE), ContractFeePot::Owner, 3),
            ));
        let refusal =
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 41111,
                message: cause.to_string(),
                cause: Some(cause),
            });
        let error = PlatformWalletError::from(refusal);
        assert!(
            matches!(
                error.consensus_error(),
                Some(ConsensusError::StateError(
                    StateError::ContractFeesAlreadyClaimedThisEpochError(_)
                ))
            ),
            "{error:?}"
        );
    }

    /// A claim whose first signing key the host reports unavailable when asked to sign is
    /// signed with the next key the SDK's rule chooses (#6588): one transition is signed, so
    /// one is sent (see `assert_sent_once_with_the_next_key`).
    #[tokio::test]
    async fn should_claim_with_the_next_key_the_signer_holds() {
        use super::super::signing_key::tests::{
            assert_sent_once_with_the_next_key, MismatchedStoredKeys,
        };

        let mut contract = contract_with(Some(ContractModerators::ContractOwner));
        contract.set_owner_id(owner());
        let contract_id = contract.id();
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract_id, Some(contract))
            .await
            .expect("expects the contract read");
        sdk.mock()
            .expect_fetch(
                (owner(), contract_id),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .expect("expects the nonce read");
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);

        let error = wallet
            .identity()
            .claim_contract_fees_with_signer(&owner(), &contract_id, ContractFeePot::Owner, &signer)
            .await
            .expect_err("the mock answers no broadcast");

        assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
    }
}
