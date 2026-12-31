use super::super::decision_proposal::tests::{owner, proposals_sdk, FixedSignatureSigner};
use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{lock_checking_signer, wallet_with_signing_keys_on};
use crate::write_evidence::test_waits::full_wait;
use dash_sdk::platform::transition::contract_fee_claim::{
    ClaimedContractFees, SharedOwnerPotClaim, SharedOwnerPotPayout,
};
use dash_sdk::{
    drive::query::{OrderClause, WhereClause, WhereOperator},
    error::StateTransitionBroadcastError,
    platform::{
        documents::page::MAX_DOCUMENTS_PAGE_SIZE,
        transition::broadcast_request::BroadcastRequestForStateTransition, DocumentQuery,
    },
    query_types::{Documents, IdentityContractNonceFetcher},
};
use dpp::{
    consensus::{
        state::{
            contract_moderation::ContractFeesAlreadyClaimedThisEpochError, state_error::StateError,
        },
        ConsensusError,
    },
    data_contract::{
        accessors::v0::DataContractV0Setters,
        config::{
            fee_shares::{
                v0::ContractFeeSharesV0, ContractFeeShareAllocation, ContractFeeShareClaimState,
                ContractFeeShareHolding, ContractFeeShares,
            },
            moderation::{
                elected::{ElectedModerators, InterimModerators},
                ContractModerationConfig, ContractModerators,
            },
            DataContractConfig,
        },
        document_type::action_fees::ContractFeePotLastClaim,
    },
    document::{Document, DocumentV0, DocumentV0Getters},
    moderation_charter::{
        property_names, ElectedCharter, ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
        ELECTED_CHARTER_DOCUMENT_TYPE_NAME, MODERATION_CHARTERS_CONTRACT_ID,
        REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
    },
    platform_value::Value,
    state_transition::contract_fee_claim_transition::{
        methods::ContractFeeClaimTransitionMethodsV0, ContractFeeClaimTransition,
    },
    system_data_contracts::{load_system_data_contract, SystemDataContract},
    tests::fixtures::get_data_contract_fixture,
};

const STORED_NONCE: u64 = 9;

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

const OWNER: u8 = 0x0A;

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
        members: members.iter().copied().map(id).collect(),
        elected_members: members.iter().copied().map(id).collect(),
    }
}

fn ids(bytes: &[u8]) -> BTreeSet<Identifier> {
    bytes.iter().copied().map(id).collect()
}

/// The eligibility of `candidates` when no holding of fee shares was read.
fn eligibility_of(
    contract: &DataContract,
    seated_team: Option<&ModerationTeam>,
    candidates: impl IntoIterator<Item = Identifier>,
) -> ContractFeeClaimEligibility {
    contract_fee_claim_eligibility(contract, seated_team, &BTreeMap::new(), candidates)
        .expect("expected the eligibility")
}

/// `contract` with all of its fee shares allocated to identity 1
fn with_fee_shares(mut contract: DataContract) -> DataContract {
    let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
        total: 100,
        locked_until: None,
        allocations: vec![ContractFeeShareAllocation {
            identity: id(1),
            shares: 100,
            release: None,
        }],
    });
    let config = contract.config().clone();
    contract.set_config(config.with_fee_shares(Some(fee_shares)));
    contract
}

#[test]
fn should_let_only_the_owner_claim_the_owner_pot() {
    let contract = contract_with(None);
    let held = eligibility_of(&contract, None, [id(OWNER), id(2)]);
    assert_eq!(held.owner_pot_claimants, ids(&[OWNER]));
    assert_eq!(held.contract_id, contract.id());

    let not_held = eligibility_of(&contract, None, [id(2), id(3)]);
    assert!(not_held.owner_pot_claimants.is_empty());
}

/// The owner pot of a contract with fee shares belongs to its shareholders, so the contract
/// owner is not offered it, and the moderators pot stays the team's. Without a read of the
/// holdings nobody is named, not even the identity the declaration allocated the shares to.
#[test]
fn should_not_offer_the_owner_a_pot_that_belongs_to_shareholders() {
    let contract = with_fee_shares(contract_with(Some(ContractModerators::ContractOwner)));

    let eligibility = eligibility_of(&contract, None, ids(&[OWNER, 1]));

    assert_eq!(eligibility.owner_pot_claimants, BTreeSet::new());
    assert_eq!(eligibility.fee_share_owed, BTreeMap::new());
    assert_eq!(eligibility.moderators_pot_claimants, ids(&[OWNER]));
}

/// What `identity` holds of the fee shares of `contract`, with 1,000 credits in the pot and
/// 200 paid out so far: 12 credits a share have come in for the hundred shares.
fn holding_state(
    contract: &DataContract,
    shares: u32,
    settled_index: u128,
    unclaimed: Credits,
) -> ContractFeeShareHoldingState {
    ContractFeeShareHoldingState {
        contract_id: contract.id(),
        holding: Some(ContractFeeShareHolding {
            shares,
            settled_index,
            unclaimed,
        }),
        pot_credits: 1_000,
        paid_out: Some(200),
    }
}

/// The owner pot of a contract with fee shares is offered to the wallet's identities that hold
/// a holding now, whoever the declaration allocated the shares to and whoever owns the
/// contract, each with what a claim would pay it.
#[test]
fn should_offer_the_owner_pot_to_the_identities_that_hold_fee_shares_now() {
    let contract = with_fee_shares(contract_with(Some(ContractModerators::ContractOwner)));
    // The declaration gave every share to identity 1, which has since handed 60 of them to
    // identity 4 and the rest to identity 6, keeping 9 credits it had not claimed. The owner
    // and identity 5 hold none.
    let holdings = BTreeMap::from([
        (id(1), holding_state(&contract, 0, 12, 9)),
        (id(4), holding_state(&contract, 60, 10, 0)),
        (id(6), holding_state(&contract, 40, 12, 0)),
    ]);

    let eligibility =
        contract_fee_claim_eligibility(&contract, None, &holdings, ids(&[OWNER, 1, 4, 5, 6]))
            .expect("expected the holdings to be accounted");

    assert_eq!(eligibility.owner_pot_claimants, ids(&[1, 4, 6]));
    assert_eq!(
        eligibility.fee_share_owed,
        BTreeMap::from([
            // A holding without shares still claims what it has unclaimed.
            (id(1), 9),
            // 60 shares, settled at 10, at index 12.
            (id(4), 120),
            // Settled at the index: owed nothing until a fee reaches the pot, and still named.
            (id(6), 0),
        ])
    );
    // The moderators pot is the team's, whatever the shares are.
    assert_eq!(eligibility.moderators_pot_claimants, ids(&[OWNER]));

    // A holder this wallet does not hold is not offered the pot.
    let eligibility = contract_fee_claim_eligibility(&contract, None, &holdings, ids(&[OWNER, 5]))
        .expect("expected the holdings to be accounted");
    assert!(eligibility.owner_pot_claimants.is_empty());
    assert!(eligibility.fee_share_owed.is_empty());
}

/// The holdings are read only for a contract that declares fee shares: on any other the owner
/// pot is the owner's, whatever is passed.
#[test]
fn should_ignore_holdings_for_a_contract_without_fee_shares() {
    let contract = contract_with(None);
    let holdings = BTreeMap::from([(id(4), holding_state(&contract, 60, 10, 0))]);

    let eligibility = contract_fee_claim_eligibility(&contract, None, &holdings, ids(&[OWNER, 4]))
        .expect("expected the eligibility");

    assert_eq!(eligibility.owner_pot_claimants, ids(&[OWNER]));
    assert!(eligibility.fee_share_owed.is_empty());
}

/// A holding read for another contract, or one that holds what nothing writes, is an error
/// and not an amount made up.
#[test]
fn should_refuse_a_holding_that_cannot_be_accounted() {
    let contract = with_fee_shares(contract_with(None));
    let of_another_contract = ContractFeeShareHoldingState {
        contract_id: id(0x99),
        ..holding_state(&contract, 60, 10, 0)
    };
    let settled_above_the_index = holding_state(&contract, 60, 13, 0);
    for state in [of_another_contract, settled_above_the_index] {
        let error = contract_fee_claim_eligibility(
            &contract,
            None,
            &BTreeMap::from([(id(4), state)]),
            ids(&[4]),
        )
        .expect_err("expected the holding to be refused");
        assert_matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Generic(ref message))
            if message.contains("cannot be accounted"));
    }
}

/// The wallet reads what each of its signing identities holds, with a proof, and offers the
/// owner pot to the ones that hold something.
#[tokio::test]
async fn should_read_the_holdings_of_the_wallet_identities_of_a_contract_with_fee_shares() {
    let mut contract = with_fee_shares(contract_with(None));
    contract.set_owner_id(id(7));
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
    let wallet_identities = wallet
        .identity()
        .wallet_signing_identity_ids()
        .await
        .unwrap();
    assert!(wallet_identities.contains(&owner()));
    for identity_id in &wallet_identities {
        // The wallet's first identity holds 60 shares; any other holds none.
        let state = if *identity_id == owner() {
            holding_state(&contract, 60, 10, 0)
        } else {
            ContractFeeShareHoldingState {
                holding: None,
                ..holding_state(&contract, 0, 0, 0)
            }
        };
        sdk.mock()
            .expect_fetch(
                ContractFeeShareHoldingQuery {
                    contract_id: contract.id(),
                    identity_id: *identity_id,
                },
                Some(state),
            )
            .await
            .unwrap();
    }

    let eligibility = wallet
        .identity()
        .contract_fee_claim_eligibility(&contract.id())
        .await
        .unwrap();

    assert_eq!(eligibility.owner_pot_claimants, BTreeSet::from([owner()]));
    assert_eq!(eligibility.fee_share_owed, BTreeMap::from([(owner(), 120)]));
}

#[test]
fn should_let_nobody_claim_the_moderators_pot_of_a_contract_without_moderation() {
    let contract = contract_with(None);
    let eligibility = eligibility_of(&contract, None, [id(OWNER), id(2)]);
    assert_eq!(
        eligibility.moderators_pot_team,
        ModeratorsPotTeam::NoModeration
    );
    assert!(eligibility.moderators_pot_claimants.is_empty());
}

#[test]
fn should_let_the_declared_team_claim_the_moderators_pot() {
    let owner_moderated = contract_with(Some(ContractModerators::ContractOwner));
    let eligibility = eligibility_of(&owner_moderated, None, [id(OWNER), id(2)]);
    assert_eq!(eligibility.moderators_pot_team, ModeratorsPotTeam::Declared);
    assert_eq!(eligibility.moderators_pot_claimants, ids(&[OWNER]));

    let appointed = contract_with(Some(ContractModerators::AppointedModerators(ids(&[2, 3]))));
    let eligibility = eligibility_of(&appointed, None, [id(OWNER), id(2), id(4)]);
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

#[test]
fn should_ignore_a_seated_team_for_a_contract_that_is_not_elected() {
    let contract = contract_with(Some(ContractModerators::ContractOwner));
    let team = seated(5, &[6]);
    let eligibility = eligibility_of(&contract, Some(&team), [id(OWNER), id(5), id(6)]);
    assert_eq!(eligibility.moderators_pot_team, ModeratorsPotTeam::Declared);
    assert_eq!(eligibility.moderators_pot_claimants, ids(&[OWNER]));
}

#[test]
fn should_let_the_interim_team_claim_until_a_charter_is_seated() {
    let contract = contract_with(Some(elected(InterimModerators::AppointedModerators(ids(
        &[2],
    )))));
    let eligibility = eligibility_of(&contract, None, [id(OWNER), id(2)]);
    assert_eq!(
        eligibility.moderators_pot_team,
        ModeratorsPotTeam::ElectedInterim
    );
    assert_eq!(eligibility.moderators_pot_claimants, ids(&[2]));

    let unmoderated_interim = contract_with(Some(elected(InterimModerators::NoModeration)));
    let eligibility = eligibility_of(&unmoderated_interim, None, [id(OWNER), id(2)]);
    assert_eq!(
        eligibility.moderators_pot_team,
        ModeratorsPotTeam::ElectedInterim
    );
    assert!(eligibility.moderators_pot_claimants.is_empty());
}

#[test]
fn should_let_the_seated_leader_and_active_members_claim_and_not_the_interim_team() {
    let contract = contract_with(Some(elected(InterimModerators::ContractOwner)));
    let team = seated(5, &[6, 7]);
    let eligibility = eligibility_of(&contract, Some(&team), [id(OWNER), id(5), id(6), id(8)]);
    assert_eq!(
        eligibility.moderators_pot_team,
        ModeratorsPotTeam::ElectedSeated
    );
    assert_eq!(eligibility.moderators_pot_claimants, ids(&[5, 6]));
    assert_eq!(eligibility.owner_pot_claimants, ids(&[OWNER]));
}

#[tokio::test]
async fn should_report_a_contract_platform_does_not_hold() {
    let contract_id = id(0xEE);
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, None::<DataContract>)
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .contract_fee_claim_eligibility(&contract_id)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::ContractNotFound { contract_id: missing }
            if missing == contract_id);
}

#[tokio::test]
async fn should_offer_the_owner_pot_to_the_wallet_identity_that_owns_the_contract() {
    let mut contract = contract_with(Some(ContractModerators::ContractOwner));
    contract.set_owner_id(owner());
    let contract_id = contract.id();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let eligibility = wallet
        .identity()
        .contract_fee_claim_eligibility(&contract_id)
        .await
        .unwrap();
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

fn charters_index_query(
    charters: &DataContract,
    document_type_name: &str,
    field: &str,
    value: Identifier,
) -> DocumentQuery {
    DocumentQuery::new(Arc::new(charters.clone()), document_type_name)
        .unwrap()
        .with_where(WhereClause {
            field: field.to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(value.to_buffer()),
        })
}

async fn elected_contract_sdk(contract: &DataContract, seated: Option<Document>) -> dash_sdk::Sdk {
    let charters = charters_contract();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap()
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
        .unwrap();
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
                .unwrap();
        }
    }
    sdk
}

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
        .unwrap();
    assert_eq!(
        eligibility.moderators_pot_team,
        ModeratorsPotTeam::ElectedSeated
    );
    assert_eq!(
        eligibility.moderators_pot_claimants,
        BTreeSet::from([owner()])
    );
    assert!(eligibility.owner_pot_claimants.is_empty());
}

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
        .unwrap();
    assert_eq!(
        eligibility.moderators_pot_team,
        ModeratorsPotTeam::ElectedInterim
    );
    assert_eq!(
        eligibility.moderators_pot_claimants,
        BTreeSet::from([owner()])
    );
}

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
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::IdentityNotFound(missing) if missing == stranger);
}

#[tokio::test]
async fn should_ask_the_signer_for_a_key_with_the_wallet_lock_released() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .claim_contract_fees_with_signer(&owner(), &id(0xEE), ContractFeePot::Moderators, &signer)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Generic(ref message))
            if message.contains("CRITICAL authentication key"));
}

#[tokio::test]
async fn should_broadcast_the_claim_of_the_pot_signed_by_the_claimant() {
    let mut contract = contract_with(Some(ContractModerators::ContractOwner));
    contract.set_owner_id(owner());
    let contract_id = contract.id();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner(), contract_id),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .claim_contract_fees_with_signer(
            &owner(),
            &contract_id,
            ContractFeePot::Owner,
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(_));

    let claimant = {
        let wm = wallet.identity().core.wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .wallet_identity(&wallet.wallet_id(), &owner())
            .unwrap()
            .identity
            .clone()
    };
    let signing_key_id = claimant
        .public_keys()
        .values()
        .find(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && key.security_level() == SecurityLevel::CRITICAL
                && key.contract_bounds().is_none()
        })
        .unwrap()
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
    .unwrap();
    let broadcast = claim.broadcast_request_for_state_transition().unwrap();
    assert!(
        sdk.mock().request_count(&broadcast).await > 0,
        "the claim must broadcast the owner pot claim at nonce {}",
        STORED_NONCE + 1
    );
}

/// The claim of a fee share holding is sent as any claim of the owner pot is: it is no longer
/// refused before a nonce is read, now that its result is read.
#[tokio::test]
async fn should_broadcast_the_claim_of_a_fee_share_holding() {
    let mut contract = with_fee_shares(contract_with(None));
    contract.set_owner_id(owner());
    let contract_id = contract.id();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner(), contract_id),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    // The mock network answers neither the broadcast nor the wait.
    let error = wallet
        .identity()
        .claim_contract_fees_with_signer(
            &owner(),
            &contract_id,
            ContractFeePot::Owner,
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(_));

    let claimant = {
        let wm = wallet.identity().core.wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .wallet_identity(&wallet.wallet_id(), &owner())
            .unwrap()
            .identity
            .clone()
    };
    let signing_key_id = claimant
        .public_keys()
        .values()
        .find(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && key.security_level() == SecurityLevel::CRITICAL
                && key.contract_bounds().is_none()
        })
        .unwrap()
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
    .unwrap();
    let broadcast = claim.broadcast_request_for_state_transition().unwrap();
    assert!(
        sdk.mock().request_count(&broadcast).await > 0,
        "the claim of the holding must be broadcast at nonce {}",
        STORED_NONCE + 1
    );
}

/// The balance the proof of a claim of a shared owner pot shows is the claimant's, and is
/// kept, whatever the wait established about the payout: the balance is proved either way.
#[tokio::test]
async fn should_keep_the_proved_balance_of_the_claimant_of_a_shared_owner_pot() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let claimed = ContractFeeClaimResult::SharedOwnerPot(SharedOwnerPotClaim {
        state: ContractFeeShareClaimState {
            contract_id: id(0xEE),
            claimant_id: owner(),
            balance: 888_000,
            holding: Some(ContractFeeShareHolding {
                shares: 60,
                settled_index: 12,
                unclaimed: 0,
            }),
            pot_credits: 880,
            paid_out: 320,
            owed: 0,
            last_claim: None,
        },
        payout: SharedOwnerPotPayout::WholePotOrHolding,
    });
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

    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .identity_manager;
    assert_eq!(
        manager
            .wallet_identity(&wallet.wallet_id(), &owner())
            .unwrap()
            .identity
            .balance(),
        888_000
    );
}

#[tokio::test]
async fn should_keep_the_proved_balance_of_each_wallet_identity_the_claim_paid() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let claimed = ContractFeeClaimResult::WholePot(ClaimedContractFees {
        contract_id: id(0xEE),
        pot: ContractFeePot::Moderators,
        last_claim: ContractFeePotLastClaim {
            epoch_index: 3,
            time_ms: 1_700_000_000_000,
            claimant_id: owner(),
        },
        remaining_credits: 1,
        balances: BTreeMap::from([(owner(), 777_000), (id(5), 555_000)]),
    });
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

    let wm = wallet.identity().core.wallet_manager.read().await;
    let manager = &wm
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .identity_manager;
    assert_eq!(
        manager
            .wallet_identity(&wallet.wallet_id(), &owner())
            .unwrap()
            .identity
            .balance(),
        777_000
    );
    assert!(manager.identity(&id(5)).is_none());
}

/// What the claim's wait established reaches the caller whole, and the balance its proof
/// shows for an identity of this wallet is stored as before.
#[tokio::test]
async fn should_return_the_evidence_of_a_fee_claims_wait_and_store_the_paid_balance() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let claimed = ContractFeeClaimResult::WholePot(ClaimedContractFees {
        contract_id: id(0xEE),
        pot: ContractFeePot::Owner,
        last_claim: ContractFeePotLastClaim {
            epoch_index: 3,
            time_ms: 1_700_000_000_000,
            claimant_id: owner(),
        },
        remaining_credits: 1,
        balances: BTreeMap::from([(owner(), 777_000)]),
    });

    let written = wallet
        .identity()
        .settle_contract_fee_claim(full_wait(claimed.clone()))
        .await;

    assert_eq!(
        written,
        Written {
            value: claimed,
            evidence: WriteEvidence::waited(WriteStep::ContractFeeClaim, full_wait(())),
        }
    );
    assert_eq!(wallet.managed_balance(&owner()).await, 777_000);
}

#[test]
fn should_keep_platforms_refusal_of_a_pot_already_claimed_this_epoch() {
    let cause = ConsensusError::StateError(StateError::ContractFeesAlreadyClaimedThisEpochError(
        ContractFeesAlreadyClaimedThisEpochError::new(id(0xEE), ContractFeePot::Owner, 3),
    ));
    let refusal = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 41111,
        message: cause.to_string(),
        cause: Some(cause),
        receipt: None,
        state_around_block: None,
    });
    let error = PlatformWalletError::from(refusal);
    assert_matches!(
        error.consensus_error(),
        Some(ConsensusError::StateError(
            StateError::ContractFeesAlreadyClaimedThisEpochError(_)
        ))
    );
}

#[tokio::test]
async fn should_claim_with_the_next_key_the_signer_holds() {
    use crate::test_support::signing::{assert_sent_once_with_the_next_key, MismatchedStoredKeys};

    let mut contract = contract_with(Some(ContractModerators::ContractOwner));
    contract.set_owner_id(owner());
    let contract_id = contract.id();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner(), contract_id),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);

    let error = wallet
        .identity()
        .claim_contract_fees_with_signer(&owner(), &contract_id, ContractFeePot::Owner, &signer)
        .await
        .unwrap_err();

    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
}

/// A claim of an owner pot that is shared among the holders of fee shares is the same
/// transition as any other claim: what its wait established comes back under the same step,
/// beside the state of the claimant's holding, and the claimant's proved balance is stored.
#[tokio::test]
async fn should_return_the_evidence_of_a_share_holders_claim_and_store_its_balance() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let claimed = ContractFeeClaimResult::SharedOwnerPot(SharedOwnerPotClaim {
        state: ContractFeeShareClaimState {
            contract_id: id(0xEE),
            claimant_id: owner(),
            balance: 888_000,
            holding: Some(ContractFeeShareHolding {
                shares: 60,
                settled_index: 12,
                unclaimed: 0,
            }),
            pot_credits: 880,
            paid_out: 320,
            owed: 0,
            last_claim: None,
        },
        payout: SharedOwnerPotPayout::WholePotOrHolding,
    });

    let written = wallet
        .identity()
        .settle_contract_fee_claim(full_wait(claimed.clone()))
        .await;

    assert_eq!(
        written,
        Written {
            value: claimed,
            evidence: WriteEvidence::waited(WriteStep::ContractFeeClaim, full_wait(())),
        }
    );
    assert_eq!(wallet.managed_balance(&owner()).await, 888_000);
}
