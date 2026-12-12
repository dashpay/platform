//! Claim a data contract's fee pots on `IdentityWallet` (protocol version 14).

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Mutex;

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
use crate::util::lock_unpoisoned;

use super::signing_key::SigningAttempts;
use super::tx_pipeline::SignerRef;
use super::*;

/// Who a contract's moderators pot belongs to when it is read, matching Drive's claim check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeratorsPotTeam {
    /// No moderation declared; nobody claims the moderators pot.
    NoModeration,
    /// Declared moderation team (`ContractFeePot::recipients`).
    Declared,
    /// Elected contract with no seated charter: interim team (`ContractFeePot::recipients`).
    ElectedInterim,
    /// Elected contract with a seated charter (`ModerationTeam::contains`).
    ElectedSeated,
}

/// Which wallet identities may claim each fee pot of a contract (recipient-based, not key-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractFeeClaimEligibility {
    /// The contract asked about.
    pub contract_id: Identifier,
    /// Wallet identities that may claim the owner pot.
    pub owner_pot_claimants: BTreeSet<Identifier>,
    /// Wallet identities that may claim the moderators pot.
    pub moderators_pot_claimants: BTreeSet<Identifier>,
    /// Who the moderators pot belongs to.
    pub moderators_pot_team: ModeratorsPotTeam,
}

impl IdentityWallet {
    /// Claim `pot` of `contract_id` signed by `claimant_identity_id`, keeping every proved
    /// wallet identity balance from the response metadata. The wallet lock is released before signing.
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

    /// Which of this wallet's signing identities may claim each fee pot of `contract_id`.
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

    /// Clone a signing identity from this handle's current wallet generation so the lock is
    /// released before signing.
    pub(super) async fn wallet_signing_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        info.identity_manager
            .wallet_identity(&self.wallet_id, identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// The ids of the signing identities this wallet holds.
    pub(super) async fn wallet_signing_identity_ids(
        &self,
    ) -> Result<Vec<Identifier>, PlatformWalletError> {
        self.read_wallet_info(|info| info.identity_manager.wallet_identity_ids(&self.wallet_id))
            .await
    }

    /// Run a moderation or fee-claim transition for `identity_id` using `signing_key_for_moderation`,
    /// retrying with the next usable key on signer refusal and re-reading the identity on each attempt.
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
        let chosen = Mutex::new(None);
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
                    *lock_unpoisoned(chosen) = Some(identity);
                    Ok::<_, PlatformWalletError>(key)
                },
                |key| {
                    let identity = lock_unpoisoned(chosen).clone();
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

    /// Fetch `contract_id` and, when it declares elected moderation, its seated charter team.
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

/// Who moderates `contract` and shares its moderators pot given its optional seated team.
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

/// Whether `contract` declares elected moderation.
pub(super) fn declares_elected_moderation(contract: &DataContract) -> bool {
    contract
        .config()
        .moderation()
        .and_then(|moderation| moderation.moderators.elected())
        .is_some()
}

/// Recipient-based fee pot claim eligibility for `candidates` on `contract`.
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
    use super::super::decision_proposal::tests::{owner, proposals_sdk};
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, lock_checking_signer, wallet_with_signing_keys_on,
        MismatchedStoredKeys,
    };
    use super::*;
    use crate::test_support::doubles::ScriptedIdentitySigner;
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
    const OWNER: u8 = 0x0A;

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    fn ids(bytes: &[u8]) -> BTreeSet<Identifier> {
        bytes.iter().copied().map(id).collect()
    }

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

    fn seated(leader: u8, members: &[u8]) -> ModerationTeam {
        ModerationTeam {
            elected_charter_id: id(0xC1),
            submitted_charter_id: id(0xC2),
            leader_id: id(leader),
            members: ids(members),
            elected_members: members.iter().copied().map(id).collect(),
        }
    }

    fn charters_index_query(
        charters: &Arc<DataContract>,
        doc_type: &str,
        field: &str,
        value: Identifier,
    ) -> DocumentQuery {
        DocumentQuery::new(Arc::clone(charters), doc_type)
            .expect("charters document type")
            .with_where(WhereClause {
                field: field.to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(value.to_buffer()),
            })
    }

    async fn elected_contract_sdk(
        contract: &DataContract,
        seated: Option<Document>,
    ) -> dash_sdk::Sdk {
        let charters = Arc::new(
            load_system_data_contract(
                SystemDataContract::ModerationCharters,
                PlatformVersion::latest(),
            )
            .expect("moderation charters contract"),
        );
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("contract read")
            .expect_fetch(MODERATION_CHARTERS_CONTRACT_ID, Some((*charters).clone()))
            .await
            .expect("charters read");

        let mut seated_docs = Documents::new();
        if let Some(doc) = &seated {
            seated_docs.insert(doc.id(), Some(doc.clone()));
        }
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                charters_index_query(
                    &charters,
                    ELECTED_CHARTER_DOCUMENT_TYPE_NAME,
                    property_names::TARGET_CONTRACT_ID,
                    contract.id(),
                )
                .with_limit(1),
                Some(seated_docs),
            )
            .await
            .expect("seated charter read");

        if let Some(doc) = &seated {
            for doc_type in [
                ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
            ] {
                let query = charters_index_query(
                    &charters,
                    doc_type,
                    property_names::ELECTED_CHARTER_ID,
                    doc.id(),
                )
                .with_limit(MAX_DOCUMENTS_PAGE_SIZE)
                .with_order_by(OrderClause {
                    field: property_names::MEMBER_ID.to_string(),
                    ascending: true,
                });
                sdk.mock()
                    .expect_fetch_many::<Identifier, Document, _, Documents>(
                        query,
                        Some(Documents::new()),
                    )
                    .await
                    .expect("team changes read");
            }
        }
        sdk
    }

    #[test]
    fn should_compute_eligibility_across_all_moderation_modes() {
        // Owner pot & no moderation
        let none = contract_with(None);
        let held = contract_fee_claim_eligibility(&none, None, [id(OWNER), id(2)]);
        assert_eq!(held.contract_id, none.id());
        assert_eq!(held.owner_pot_claimants, ids(&[OWNER]));
        assert_eq!(held.moderators_pot_team, ModeratorsPotTeam::NoModeration);
        assert!(held.moderators_pot_claimants.is_empty());
        assert!(contract_fee_claim_eligibility(&none, None, [id(2), id(3)])
            .owner_pot_claimants
            .is_empty());

        // Declared owner & appointed
        let owner_mod = contract_with(Some(ContractModerators::ContractOwner));
        let e = contract_fee_claim_eligibility(&owner_mod, None, [id(OWNER), id(2)]);
        assert_eq!(e.moderators_pot_team, ModeratorsPotTeam::Declared);
        assert_eq!(e.moderators_pot_claimants, ids(&[OWNER]));

        // Seated team ignored when not elected
        let ignored = contract_fee_claim_eligibility(
            &owner_mod,
            Some(&seated(5, &[6])),
            [id(OWNER), id(5), id(6)],
        );
        assert_eq!(ignored.moderators_pot_team, ModeratorsPotTeam::Declared);
        assert_eq!(ignored.moderators_pot_claimants, ids(&[OWNER]));

        let appointed = contract_with(Some(ContractModerators::AppointedModerators(ids(&[2, 3]))));
        let e = contract_fee_claim_eligibility(&appointed, None, [id(OWNER), id(2), id(4)]);
        assert_eq!(e.moderators_pot_team, ModeratorsPotTeam::Declared);
        assert_eq!(e.moderators_pot_claimants, ids(&[2]));

        // Elected interim (appointed & unmoderated)
        let interim = contract_with(Some(elected(InterimModerators::AppointedModerators(ids(
            &[2],
        )))));
        let e = contract_fee_claim_eligibility(&interim, None, [id(OWNER), id(2)]);
        assert_eq!(e.moderators_pot_team, ModeratorsPotTeam::ElectedInterim);
        assert_eq!(e.moderators_pot_claimants, ids(&[2]));

        let unmod_interim = contract_with(Some(elected(InterimModerators::NoModeration)));
        let e = contract_fee_claim_eligibility(&unmod_interim, None, [id(OWNER), id(2)]);
        assert_eq!(e.moderators_pot_team, ModeratorsPotTeam::ElectedInterim);
        assert!(e.moderators_pot_claimants.is_empty());

        // Elected seated overrides interim while owner pot stays owner's
        let seated_c = contract_with(Some(elected(InterimModerators::ContractOwner)));
        let e = contract_fee_claim_eligibility(
            &seated_c,
            Some(&seated(5, &[6, 7])),
            [id(OWNER), id(5), id(6), id(8)],
        );
        assert_eq!(e.moderators_pot_team, ModeratorsPotTeam::ElectedSeated);
        assert_eq!(e.moderators_pot_claimants, ids(&[5, 6]));
        assert_eq!(e.owner_pot_claimants, ids(&[OWNER]));
    }

    #[tokio::test]
    async fn should_report_contract_fee_claim_eligibility_via_sdk() {
        // 1. Missing contract -> ContractNotFound
        let missing = id(0xEE);
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(missing, None::<DataContract>)
            .await
            .unwrap();
        let w = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        assert!(
            matches!(w.identity().contract_fee_claim_eligibility(&missing).await.unwrap_err(), PlatformWalletError::ContractNotFound { contract_id } if contract_id == missing)
        );

        // 2. Declared, elected seated, and elected interim eligibility via SDK
        let mut declared = contract_with(Some(ContractModerators::ContractOwner));
        declared.set_owner_id(owner());
        let did = declared.id();
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(did, Some(declared.clone()))
            .await
            .unwrap();
        let e = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence))
            .await
            .identity()
            .contract_fee_claim_eligibility(&did)
            .await
            .unwrap();
        assert_eq!(
            (e.contract_id, e.moderators_pot_team),
            (did, ModeratorsPotTeam::Declared)
        );
        assert_eq!(
            (e.owner_pot_claimants, e.moderators_pot_claimants),
            (BTreeSet::from([owner()]), BTreeSet::from([owner()]))
        );

        let elected_c = contract_with(Some(elected(InterimModerators::AppointedModerators(ids(
            &[2],
        )))));
        let seated_doc: Document = DocumentV0 {
            id: id(0xC1),
            owner_id: id(5),
            properties: ElectedCharter {
                target_contract_id: elected_c.id(),
                submitted_charter_id: id(0xC2),
                members: vec![owner(), id(6)],
            }
            .to_document_properties(),
            ..Default::default()
        }
        .into();
        let e = wallet_with_signing_keys_on(
            elected_contract_sdk(&elected_c, Some(seated_doc)).await,
            Arc::new(NoPlatformPersistence),
        )
        .await
        .identity()
        .contract_fee_claim_eligibility(&elected_c.id())
        .await
        .unwrap();
        assert_eq!(
            (e.moderators_pot_team, e.moderators_pot_claimants),
            (ModeratorsPotTeam::ElectedSeated, BTreeSet::from([owner()]))
        );
        assert!(e.owner_pot_claimants.is_empty());

        let interim_c = contract_with(Some(elected(InterimModerators::AppointedModerators(
            BTreeSet::from([owner(), id(2)]),
        ))));
        let e = wallet_with_signing_keys_on(
            elected_contract_sdk(&interim_c, None).await,
            Arc::new(NoPlatformPersistence),
        )
        .await
        .identity()
        .contract_fee_claim_eligibility(&interim_c.id())
        .await
        .unwrap();
        assert_eq!(
            (e.moderators_pot_team, e.moderators_pot_claimants),
            (ModeratorsPotTeam::ElectedInterim, BTreeSet::from([owner()]))
        );
    }

    #[tokio::test]
    async fn should_broadcast_fee_claims_and_fallback_to_next_signing_key() {
        let mut declared = contract_with(Some(ContractModerators::ContractOwner));
        declared.set_owner_id(owner());
        let did = declared.id();

        // 3. Unknown claimant & lock release when asking signer
        let w = wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let fixed = ScriptedIdentitySigner::fixed();
        assert!(
            matches!(w.identity().claim_contract_fees_with_signer(&id(5), &id(0xEE), ContractFeePot::Owner, &fixed).await.unwrap_err(), PlatformWalletError::IdentityNotFound(m) if m == id(5))
        );
        assert!(matches!(
            w.identity().claim_contract_fees_with_signer(&owner(), &id(0xEE), ContractFeePot::Moderators, &lock_checking_signer(w.identity())).await.unwrap_err(),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(ref m)) if m.contains("CRITICAL authentication key")
        ));

        // 4. Broadcasts signed claim & falls back to next key
        let claim_sdk = || async {
            let mut sdk = proposals_sdk();
            sdk.mock()
                .expect_fetch(did, Some(declared.clone()))
                .await
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    (owner(), did),
                    Some(IdentityContractNonceFetcher(STORED_NONCE)),
                )
                .await
                .unwrap();
            sdk
        };
        let mut sdk = claim_sdk().await;
        let w = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let err = w
            .identity()
            .claim_contract_fees_with_signer(&owner(), &did, ContractFeePot::Owner, &fixed)
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::Sdk(_)));
        let claimant = w
            .identity()
            .wallet_signing_identity(&owner())
            .await
            .unwrap();
        let signing_key_id = claimant
            .public_keys()
            .values()
            .find(|k| {
                k.purpose() == Purpose::AUTHENTICATION
                    && k.security_level() == SecurityLevel::CRITICAL
                    && k.contract_bounds().is_none()
            })
            .unwrap()
            .id();
        let broadcast = ContractFeeClaimTransition::try_from_identity_with_signer(
            &claimant,
            &signing_key_id,
            did,
            ContractFeePot::Owner,
            STORED_NONCE + 1,
            0,
            &fixed,
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap()
        .broadcast_request_for_state_transition()
        .unwrap();
        assert!(sdk.mock().request_count(&broadcast).await > 0);

        let w =
            wallet_with_signing_keys_on(claim_sdk().await, Arc::new(NoPlatformPersistence)).await;
        let s = MismatchedStoredKeys::new(&[1]);
        let err = w
            .identity()
            .claim_contract_fees_with_signer(&owner(), &did, ContractFeePot::Owner, &s)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&s, &[1], 2, &err);
    }

    #[tokio::test]
    async fn should_persist_claimed_balances_for_wallet_identities_and_preserve_consensus_error() {
        // 5. Persists proved balance only for wallet identities & preserves consensus error
        let w = wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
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
        w.identity()
            .persist_claimed_balances(&claimed, &metadata)
            .await;
        let wm = w.identity().wallet_manager.read().await;
        let mgr = &wm.get_wallet_info(&w.wallet_id()).unwrap().identity_manager;
        assert_eq!(
            mgr.wallet_identity(&w.wallet_id(), &owner())
                .unwrap()
                .identity
                .balance(),
            777_000
        );
        assert!(mgr.identity(&id(5)).is_none());

        let cause =
            ConsensusError::StateError(StateError::ContractFeesAlreadyClaimedThisEpochError(
                ContractFeesAlreadyClaimedThisEpochError::new(id(0xEE), ContractFeePot::Owner, 3),
            ));
        let err = PlatformWalletError::from(dash_sdk::Error::StateTransitionBroadcastError(
            StateTransitionBroadcastError {
                code: 41111,
                message: cause.to_string(),
                cause: Some(cause),
            },
        ));
        assert!(matches!(
            err.consensus_error(),
            Some(ConsensusError::StateError(
                StateError::ContractFeesAlreadyClaimedThisEpochError(_)
            ))
        ));
    }
}
