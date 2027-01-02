//! A contract's fee shares declaration (`config.feeShares`) at contract create and update,
//! through `check_tx` and block processing: the declaration is held to its pure-data rules,
//! the identities it names must exist, and the holdings are stored. Fee shares exist from
//! protocol version 16: these run under the latest protocol version, and show that every
//! earlier one refuses such a contract as not active.

use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{
    check_and_process, check_and_process_at, Outcome,
};
use crate::execution::validation::state_transition::processor::v1::tests::signed_with;
use crate::execution::validation::state_transition::state_transitions::tests::{
    process_state_transitions_with_results, setup_identity,
};
use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::TokenConfigurationConventionV0Getters;
use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShares, FeeShareReleaseRule, GradualFeeShareRelease,
    CONTRACT_FEE_SHARES_FEATURE_NAME,
};
use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use dpp::data_contract::config::v0::{
    DataContractConfigGettersV0, DataContractConfigSettersV0,
};
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::group::v0::GroupV0;
use dpp::data_contract::group::Group;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::tests::json_document::written_for_protocol_version;
use drive::drive::contract::fee_pots::types::ContractFeeShareHolding;
use drive::util::storage_flags::StorageFlags;
use platform_version::version::PlatformVersion;
use simple_signer::signer::SimpleSigner;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The identity nonce a create is signed with.
const CREATE_NONCE: u64 = 1;
/// The contract nonce an update is signed with.
const UPDATE_NONCE: u64 = 2;

/// The latest protocol version, which selects fee shares.
fn fee_shares_version() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

/// A platform at `platform_version` with the owner of the contracts and two partners, all
/// existing identities.
struct Setup {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    partners: [Identifier; 2],
    platform_version: &'static PlatformVersion,
}

impl Setup {
    fn new(platform_version: &'static PlatformVersion) -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            // The first block of a new protocol version reads the masternode list from Core
            .with_no_core_masternodes()
            .set_genesis_state();
        let (owner, signer, key) = setup_identity(&mut platform, 6101, dash_to_credits!(1.0));
        let (first, _, _) = setup_identity(&mut platform, 6102, dash_to_credits!(0.1));
        let (second, _, _) = setup_identity(&mut platform, 6103, dash_to_credits!(0.1));
        Self {
            platform,
            owner,
            signer,
            key,
            partners: [first.id(), second.id()],
            platform_version,
        }
    }

    /// A million shares: 600,000 to the owner, 300,000 to the first partner under a release
    /// rule, and 100,000 to `third`.
    fn declaration_with(&self, third: Identifier) -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: Some(1_798_761_600_000),
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: self.owner.id(),
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: self.partners[0],
                    shares: 300_000,
                    release: Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                        start: 1_798_761_600_000,
                        first_release: 1_830_297_600_000,
                        end: 1_924_992_000_000,
                    })),
                },
                ContractFeeShareAllocation {
                    identity: third,
                    shares: 100_000,
                    release: None,
                },
            ],
        })
    }

    /// The declaration naming the owner and both partners, who all exist.
    fn declaration(&self) -> ContractFeeShares {
        self.declaration_with(self.partners[1])
    }

    /// The fixture contract owned by the owner, declaring `fee_shares`.
    fn contract(&self, fee_shares: Option<ContractFeeShares>) -> DataContract {
        let mut contract = get_data_contract_fixture(
            Some(self.owner.id()),
            CREATE_NONCE,
            self.platform_version.protocol_version,
        )
        .data_contract_owned();
        contract.set_config(contract.config().clone().with_fee_shares(fee_shares));
        contract
    }

    /// [`Self::contract`] declaring, beside `fee_shares`, everything else a contract holds
    /// outside its document types: a moderation declaration appointing the first partner, a
    /// token, and a group of the owner and the first partner.
    fn rich_contract(&self, fee_shares: Option<ContractFeeShares>) -> DataContract {
        let mut contract = self.contract(fee_shares);
        contract.set_config(contract.config().clone().with_moderation(Some(
            ContractModerationConfig {
                banlist: true,
                suspensions: false,
                moderators: ContractModerators::AppointedModerators(BTreeSet::from([
                    self.partners[0],
                ])),
                warnings: false,
            },
        )));
        let mut token = TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        token.conventions_mut().localizations_mut().insert(
            "en".to_string(),
            TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                should_capitalize: true,
                singular_form: "point".to_string(),
                plural_form: "points".to_string(),
            }),
        );
        contract.add_token(0, token);
        contract.set_groups(BTreeMap::from([(
            0,
            Group::V0(GroupV0 {
                members: [(self.owner.id(), 1), (self.partners[0], 1)].into(),
                required_power: 2,
            }),
        )]));
        contract
    }

    /// The transition creating `contract`.
    async fn create_transition(&self, contract: DataContract) -> StateTransition {
        DataContractCreateTransition::new_from_data_contract(
            contract,
            CREATE_NONCE,
            &self.owner.clone().into_partial_identity_info(),
            self.key.id(),
            &self.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected to create the contract create transition")
    }

    /// Creates `contract` through `check_tx` and one block.
    async fn create(&self, contract: DataContract) -> Outcome {
        let transition = self.create_transition(contract).await;
        let owner_id = self.owner.id();
        check_and_process(
            &self.platform,
            owner_id,
            transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition"),
            |platform| {
                platform
                    .drive
                    .fetch_identity_nonce(owner_id.to_buffer(), true, None, self.platform_version)
                    .expect("expected to fetch the identity nonce")
            },
            self.platform_version,
        )
    }

    /// Stores `contract` as if it had been created earlier.
    fn store(&self, contract: &DataContract) {
        self.platform
            .drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                self.platform_version,
            )
            .expect("expected to store the contract");
    }

    /// One share for each of the most identities a declaration may name, all existing.
    fn most_allocations(&self) -> ContractFeeShares {
        let limit = self
            .platform_version
            .system_limits
            .max_contract_fee_share_allocations;
        let allocations = (0..u64::from(limit))
            .map(|index| {
                let identity =
                    Identity::random_identity(1, Some(7000 + index), self.platform_version)
                        .expect("expected an identity");
                let identity_id = identity.id();
                self.platform
                    .drive
                    .add_new_identity(
                        identity,
                        false,
                        &BlockInfo::default(),
                        true,
                        None,
                        self.platform_version,
                    )
                    .expect("expected to add the identity");
                ContractFeeShareAllocation {
                    identity: identity_id,
                    shares: 1,
                    release: None,
                }
            })
            .collect();
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: u32::from(limit),
            locked_until: None,
            allocations,
        })
    }

    /// Gives the owner exactly `balance` credits.
    fn set_owner_balance(&self, balance: u64) {
        let owner_id = self.owner.id().to_buffer();
        let drive = &self.platform.drive;
        let held = drive
            .fetch_identity_balance(owner_id, None, self.platform_version)
            .expect("expected to fetch the owner's balance")
            .expect("expected the owner to exist");
        if balance > held {
            drive
                .add_to_identity_balance(
                    owner_id,
                    balance - held,
                    &BlockInfo::default(),
                    true,
                    None,
                    self.platform_version,
                )
                .expect("expected to add to the owner's balance");
        } else if held > balance {
            drive
                .remove_from_identity_balance(
                    owner_id,
                    held - balance,
                    &BlockInfo::default(),
                    true,
                    None,
                    self.platform_version,
                )
                .expect("expected to take from the owner's balance");
        }
    }

    /// The transition updating the stored `contract` to its next version with the config
    /// `config`.
    async fn update_transition(
        &self,
        contract: &DataContract,
        config: DataContractConfig,
    ) -> StateTransition {
        self.update_transition_written_at(contract, config, self.platform_version)
            .await
    }

    /// [`Self::update_transition`] as `platform_version` writes it, which need not be the
    /// version the platform runs.
    async fn update_transition_written_at(
        &self,
        contract: &DataContract,
        config: DataContractConfig,
        platform_version: &PlatformVersion,
    ) -> StateTransition {
        let mut updated = contract.clone();
        updated.set_version(contract.version() + 1);
        updated.set_config(config);
        // From protocol version 16 an update names the type each integer property is stored as
        let updated = written_for_protocol_version(updated, platform_version)
            .expect("expected the contract to name its integer types");
        DataContractUpdateTransition::new_from_data_contract(
            updated,
            &self.owner.clone().into_partial_identity_info(),
            self.key.id(),
            UPDATE_NONCE,
            0,
            &self.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create the contract update transition")
    }

    /// The owner's transfer of `shares` of the fee shares of the contract `contract_id` to
    /// `recipient`, signed with the contract nonce `nonce`.
    async fn transfer_transition(
        &self,
        contract_id: Identifier,
        nonce: u64,
        recipient: Identifier,
        shares: u32,
    ) -> StateTransition {
        let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
            owner_id: self.owner.id(),
            transitions: vec![BatchedTransition::Share(ShareTransition::Transfer(
                ShareTransferTransition::V0(ShareTransferTransitionV0 {
                    base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                        identity_contract_nonce: nonce,
                        data_contract_id: contract_id,
                    }),
                    recipient_id: recipient,
                    shares,
                }),
            ))],
            user_fee_increase: 0,
            signature_public_key_id: self.key.id(),
            signature: Default::default(),
        })
        .into();
        signed_with(transition, &self.signer, &self.key).await
    }

    /// The codes `check_tx` refuses `transition_bytes` with under `platform_version`, on
    /// arrival and on recheck.
    fn check_tx_codes(
        &self,
        transition_bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> [Vec<u32>; 2] {
        let state = self.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &self.platform.drive,
            state: &state,
            config: &self.platform.config,
            core_rpc: &self.platform.core_rpc,
        };
        [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck].map(|level| {
            self.platform
                .check_tx(transition_bytes, level, &platform_ref, platform_version)
                .expect("expected check tx to judge the transition")
                .errors
                .iter()
                .map(|error| error.code())
                .collect()
        })
    }

    /// Updates the stored `contract` to its next version with the config `config`, through
    /// `check_tx` and one block.
    async fn update(&self, contract: &DataContract, config: DataContractConfig) -> Outcome {
        let transition = self.update_transition(contract, config).await;
        let owner_id = self.owner.id();
        let contract_id = contract.id();
        check_and_process(
            &self.platform,
            owner_id,
            transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition"),
            |platform| {
                platform
                    .drive
                    .fetch_identity_contract_nonce(
                        owner_id.to_buffer(),
                        contract_id.to_buffer(),
                        true,
                        None,
                        self.platform_version,
                    )
                    .expect("expected to fetch the contract nonce")
            },
            self.platform_version,
        )
    }

    fn holding(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
    ) -> Option<ContractFeeShareHolding> {
        self.platform
            .drive
            .fetch_contract_fee_share_holding(contract_id, identity_id, None, self.platform_version)
            .expect("expected to read the holding")
    }

    fn paid_out(&self, contract_id: Identifier) -> Option<u128> {
        self.platform
            .drive
            .fetch_contract_fee_shares_paid_out(contract_id, None, self.platform_version)
            .expect("expected to read what was paid out")
    }

    fn stored_contract(&self, contract_id: Identifier) -> Option<DataContract> {
        self.platform
            .drive
            .fetch_contract(
                contract_id.to_buffer(),
                None,
                None,
                None,
                self.platform_version,
            )
            .unwrap()
            .expect("expected to read the contract")
            .map(|fetch_info| fetch_info.contract.clone())
    }

    /// One holding per allocation of `fee_shares`, with its shares, nothing settled and
    /// nothing unclaimed, adding up to the total, and nothing paid out.
    fn assert_holdings_as_declared(&self, contract_id: Identifier, fee_shares: &ContractFeeShares) {
        let mut held = 0u64;
        for allocation in fee_shares.allocations() {
            assert_eq!(
                self.holding(contract_id, allocation.identity),
                Some(ContractFeeShareHolding {
                    shares: allocation.shares,
                    settled_index: 0,
                    unclaimed: 0,
                })
            );
            held += u64::from(allocation.shares);
        }
        assert_eq!(held, u64::from(fee_shares.total()));
        assert_eq!(self.paid_out(contract_id), Some(0));
    }

    /// Nothing of fee shares is stored for the contract.
    fn assert_no_holdings(&self, contract_id: Identifier, fee_shares: &ContractFeeShares) {
        for allocation in fee_shares.allocations() {
            assert_eq!(self.holding(contract_id, allocation.identity), None);
        }
        assert_eq!(self.paid_out(contract_id), None);
    }
}

fn stored_nonce(nonce: Option<u64>) -> Option<u64> {
    nonce.map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER)
}

fn assert_admitted_and_executed(outcome: &Outcome) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the transition is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

/// A paid refusal for an identity that does not exist: the block charges the owner and bumps
/// the nonce to `bumped_nonce`. `check_tx` validates no state for a contract create or update,
/// the moderators a contract names included, so it admits the transition and the block
/// refuses it.
fn assert_paid_identity_not_found(
    outcome: &Outcome,
    contract_id: Identifier,
    identity_id: Identifier,
    bumped_nonce: u64,
) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::ContractFeeShareIdentityNotFoundError(
                error
            )),
            ..
        } if error.contract_id() == contract_id && error.identity_id() == identity_id,
        "block: {:?}",
        outcome.block
    );
    assert_eq!(
        stored_nonce(outcome.nonce_after),
        Some(bumped_nonce),
        "the refusal bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the refusal is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

/// An unpaid refusal of a declaration that breaks a rule, the same from `check_tx` and from the
/// block: the owner's nonce and balance stay as they were.
fn assert_refused_unpaid_as_invalid_fee_shares(outcome: &Outcome, needle: &str) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::InvalidContractFeeSharesError(error))])
            if error.to_string().contains(needle),
        "check_tx: {:?}",
        outcome.check_tx
    );
    let StateTransitionExecutionResult::UnpaidConsensusError(error) = &outcome.block else {
        panic!("expected an unpaid refusal, got {:?}", outcome.block);
    };
    assert_eq!(outcome.check_tx.as_deref(), Ok(std::slice::from_ref(error)));
    assert_eq!(outcome.nonce_after, outcome.nonce_before);
    assert_eq!(outcome.balance_after, outcome.balance_before);
}

/// The declaration with the last allocation one share short, so that they do not add up.
fn not_adding_up(fee_shares: &ContractFeeShares) -> ContractFeeShares {
    let ContractFeeShares::V0(mut v0) = fee_shares.clone();
    let last = v0.allocations.last_mut().expect("expected an allocation");
    last.shares -= 1;
    ContractFeeShares::V0(v0)
}

#[tokio::test]
async fn should_store_one_holding_per_allocation_when_a_contract_declaring_fee_shares_is_created() {
    let setup = Setup::new(fee_shares_version());
    let fee_shares = setup.declaration();
    let contract = setup.contract(Some(fee_shares.clone()));
    let contract_id = contract.id();

    let outcome = setup.create(contract).await;

    assert_admitted_and_executed(&outcome);
    assert_eq!(stored_nonce(outcome.nonce_after), Some(CREATE_NONCE));
    setup.assert_holdings_as_declared(contract_id, &fee_shares);
    assert_eq!(
        setup
            .stored_contract(contract_id)
            .expect("expected the contract to be stored")
            .config()
            .fee_shares(),
        Some(&fee_shares)
    );
    // An identity the declaration does not name holds nothing.
    assert_eq!(
        setup.holding(contract_id, Identifier::from([0x77; 32])),
        None
    );
}

/// The holdings are paid for: creating the contract with fee shares costs more storage and
/// more processing than creating it without.
#[tokio::test]
async fn should_charge_a_create_for_the_holdings_it_stores() {
    let fee_of = |outcome: &Outcome| match &outcome.block {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
            fee_result.clone()
        }
        other => panic!("expected a successful create, got {other:?}"),
    };

    let with = Setup::new(fee_shares_version());
    let with_fee = fee_of(&with.create(with.contract(Some(with.declaration()))).await);
    let without = Setup::new(fee_shares_version());
    let without_fee = fee_of(&without.create(without.contract(None)).await);

    assert!(
        with_fee.storage_fee > without_fee.storage_fee,
        "{with_fee:?} {without_fee:?}"
    );
    assert!(
        with_fee.processing_fee > without_fee.processing_fee,
        "{with_fee:?} {without_fee:?}"
    );
}

/// The fee shares tree holds no credits, so the sum of all credits the end of a block checks
/// still balances after a contract with fee shares is created: the block-end check runs here,
/// and a credit imbalance fails it.
#[tokio::test]
async fn should_keep_the_total_credits_balanced_in_the_block_creating_a_contract_with_fee_shares() {
    let setup = Setup::new(fee_shares_version());
    let platform_version = setup.platform_version;
    let fee_shares = setup.declaration();
    let contract = setup.contract(Some(fee_shares.clone()));
    let contract_id = contract.id();
    let transition = setup.create_transition(contract).await;
    let drive = &setup.platform.drive;
    let total_credits = || {
        drive
            .calculate_total_credits_balance(None, &platform_version.drive)
            .expect("expected to sum the credits")
    };
    let balanced = || total_credits().ok().expect("expected the sum to be judged");
    // The test identities were given their balances without the platform being told, so the
    // platform first accounts for every credit there is.
    let opening = total_credits();
    let held = opening.total_in_pools
        + opening.total_identity_balances
        + opening.total_specialized_balances
        + opening.total_in_addresses
        + opening.total_in_shielded_balances;
    let unaccounted = u64::try_from(held).expect("expected credits to be held")
        - opening.total_credits_in_platform;
    drive
        .add_to_system_credits(unaccounted, None, platform_version)
        .expect("expected to add to the system credits");
    assert!(balanced());

    let platform_state = setup.platform.state.load();
    assert_eq!(
        platform_state
            .current_platform_version()
            .expect("expected the state's platform version")
            .protocol_version,
        platform_version.protocol_version
    );
    let (results, _) = process_state_transitions_with_results(
        &setup.platform,
        &[transition],
        BlockInfo::default(),
        &platform_state,
    );

    assert_matches!(
        results.as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }],
        "{results:?}"
    );
    assert!(balanced());
    setup.assert_holdings_as_declared(contract_id, &fee_shares);
}

#[tokio::test]
async fn should_refuse_with_a_fee_a_create_allocating_fee_shares_to_an_identity_that_does_not_exist(
) {
    let setup = Setup::new(fee_shares_version());
    let missing = Identifier::from([0x66; 32]);
    let fee_shares = setup.declaration_with(missing);
    let contract = setup.contract(Some(fee_shares.clone()));
    let contract_id = contract.id();

    let outcome = setup.create(contract).await;

    assert_paid_identity_not_found(&outcome, contract_id, missing, CREATE_NONCE);
    assert!(setup.stored_contract(contract_id).is_none());
    setup.assert_no_holdings(contract_id, &fee_shares);
}

#[tokio::test]
async fn should_refuse_without_a_fee_a_create_whose_fee_shares_do_not_add_up() {
    let setup = Setup::new(fee_shares_version());
    let fee_shares = not_adding_up(&setup.declaration());
    let contract = setup.contract(Some(fee_shares.clone()));
    let contract_id = contract.id();

    let outcome = setup.create(contract).await;

    assert_refused_unpaid_as_invalid_fee_shares(&outcome, "add up");
    assert!(setup.stored_contract(contract_id).is_none());
    setup.assert_no_holdings(contract_id, &fee_shares);
}

/// A lock written in seconds would lie in January 1970 and lock nothing, for good: a create
/// declaring it, and an update adding it, are refused unpaid with the time named.
#[tokio::test]
async fn should_refuse_without_a_fee_a_fee_shares_lock_written_in_seconds() {
    let setup = Setup::new(fee_shares_version());
    let mut fee_shares = setup.declaration();
    let ContractFeeShares::V0(declaration) = &mut fee_shares;
    declaration.locked_until = Some(1_798_761_600);
    let refusal = "lockedUntil is 1798761600, it must be a time in milliseconds";

    let created = setup.contract(Some(fee_shares.clone()));
    let created_id = created.id();
    let outcome = setup.create(created).await;
    assert_refused_unpaid_as_invalid_fee_shares(&outcome, refusal);
    assert!(setup.stored_contract(created_id).is_none());

    let contract = setup.contract(None);
    setup.store(&contract);
    let outcome = setup
        .update(
            &contract,
            contract
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        )
        .await;
    assert_refused_unpaid_as_invalid_fee_shares(&outcome, refusal);
    setup.assert_no_holdings(contract.id(), &fee_shares);
}

/// Fee shares may be added once, by an update, to a contract that declares none, also one
/// stored with a version 2 config: the update stores the holdings a create would.
#[tokio::test]
async fn should_store_the_holdings_when_an_update_adds_fee_shares_to_a_contract_with_none() {
    for stored_as_version_3 in [false, true] {
        let setup = Setup::new(fee_shares_version());
        let mut contract = setup.contract(None);
        if stored_as_version_3 {
            contract.set_config(DataContractConfig::V3(Default::default()));
        }
        assert_eq!(
            matches!(contract.config(), DataContractConfig::V3(_)),
            stored_as_version_3
        );
        assert_eq!(
            matches!(contract.config(), DataContractConfig::V2(_)),
            !stored_as_version_3
        );
        setup.store(&contract);
        let fee_shares = setup.declaration();
        setup.assert_no_holdings(contract.id(), &fee_shares);

        let outcome = setup
            .update(
                &contract,
                contract
                    .config()
                    .clone()
                    .with_fee_shares(Some(fee_shares.clone())),
            )
            .await;

        assert_admitted_and_executed(&outcome);
        assert_eq!(stored_nonce(outcome.nonce_after), Some(UPDATE_NONCE));
        setup.assert_holdings_as_declared(contract.id(), &fee_shares);
        let stored = setup
            .stored_contract(contract.id())
            .expect("expected the contract to be stored");
        assert_eq!(stored.version(), 2);
        assert_eq!(stored.config().fee_shares(), Some(&fee_shares));
    }
}

#[tokio::test]
async fn should_refuse_with_a_fee_an_update_adding_fee_shares_for_an_identity_that_does_not_exist()
{
    let setup = Setup::new(fee_shares_version());
    let contract = setup.contract(None);
    setup.store(&contract);
    let missing = Identifier::from([0x66; 32]);
    let fee_shares = setup.declaration_with(missing);

    let outcome = setup
        .update(
            &contract,
            contract
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        )
        .await;

    assert_paid_identity_not_found(&outcome, contract.id(), missing, UPDATE_NONCE);
    let stored = setup
        .stored_contract(contract.id())
        .expect("expected the contract to be stored");
    assert_eq!(stored.version(), 1);
    assert_eq!(stored.config().fee_shares(), None);
    setup.assert_no_holdings(contract.id(), &fee_shares);
}

#[tokio::test]
async fn should_refuse_without_a_fee_an_update_whose_fee_shares_do_not_add_up() {
    let setup = Setup::new(fee_shares_version());
    let contract = setup.contract(None);
    setup.store(&contract);
    let fee_shares = not_adding_up(&setup.declaration());

    let outcome = setup
        .update(
            &contract,
            contract
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        )
        .await;

    assert_refused_unpaid_as_invalid_fee_shares(&outcome, "add up");
    setup.assert_no_holdings(contract.id(), &fee_shares);
}

/// A declaration the contract holds never changes and is never removed: such an update is
/// refused with a fee, and the holdings stay as they were.
#[tokio::test]
async fn should_refuse_an_update_that_changes_or_removes_the_fee_shares() {
    for removes in [false, true] {
        let setup = Setup::new(fee_shares_version());
        let fee_shares = setup.declaration();
        let contract = setup.contract(Some(fee_shares.clone()));
        setup.store(&contract);
        setup.assert_holdings_as_declared(contract.id(), &fee_shares);

        let config = if removes {
            contract.config().clone().with_fee_shares(None)
        } else {
            // The same total and identities, with shares moved from the owner to a partner.
            let ContractFeeShares::V0(mut changed) = fee_shares.clone();
            changed.allocations[0].shares -= 1;
            changed.allocations[2].shares += 1;
            contract
                .config()
                .clone()
                .with_fee_shares(Some(ContractFeeShares::V0(changed)))
        };
        let outcome = setup.update(&contract, config).await;

        assert_matches!(
            &outcome.block,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DataContractConfigUpdateError(_)),
                ..
            },
            "removes {removes}, block: {:?}",
            outcome.block
        );
        assert_eq!(stored_nonce(outcome.nonce_after), Some(UPDATE_NONCE));
        assert!(outcome.balance_after < outcome.balance_before);
        setup.assert_holdings_as_declared(contract.id(), &fee_shares);
        let stored = setup
            .stored_contract(contract.id())
            .expect("expected the contract to be stored");
        assert_eq!(stored.version(), 1);
        assert_eq!(stored.config().fee_shares(), Some(&fee_shares));
    }
}

/// An update of a contract that has fee shares, keeping them, is accepted and leaves the
/// holdings alone: nobody is looked up again, so it passes though a holder was never an
/// identity, as holdings later transfers leave may not match the declaration either.
#[tokio::test]
async fn should_accept_an_update_keeping_the_fee_shares_and_leave_the_holdings_alone() {
    let setup = Setup::new(fee_shares_version());
    let fee_shares = setup.declaration_with(Identifier::from([0x66; 32]));
    let contract = setup.contract(Some(fee_shares.clone()));
    setup.store(&contract);

    let outcome = setup.update(&contract, contract.config().clone()).await;

    assert_admitted_and_executed(&outcome);
    setup.assert_holdings_as_declared(contract.id(), &fee_shares);
    assert_eq!(
        setup
            .stored_contract(contract.id())
            .expect("expected the contract to be stored")
            .version(),
        2
    );
}

/// Fee shares exist from protocol version 16. A contract create and a contract update that
/// declare them, as protocol version 16 writes them, are refused as not active by every
/// earlier protocol version, without a fee, in `check_tx` and in a block, and store nothing:
/// what released software, which cannot decode a contract in format 3, gives.
#[tokio::test]
async fn should_refuse_fee_shares_as_not_active_before_protocol_version_16() {
    let version_16 = PlatformVersion::get(16).expect("a known version");
    // The transitions are built once, where they can be: nothing earlier writes format 3
    let built = Setup::new(version_16);
    let fee_shares = built.declaration();
    let created = built.contract(Some(fee_shares.clone()));
    let create = built
        .create_transition(created.clone())
        .await
        .serialize_to_bytes()
        .expect("expected to serialize the create");
    let stored = built.contract(None);
    let update = built
        .update_transition(
            &stored,
            stored
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        )
        .await
        .serialize_to_bytes()
        .expect("expected to serialize the update");

    for protocol_version in 1..version_16.protocol_version {
        let platform_version = PlatformVersion::get(protocol_version).expect("a known version");
        for (bytes, contract_id) in [(&create, created.id()), (&update, stored.id())] {
            let setup = Setup::new(platform_version);
            // The same identity signs on every version: the owner is made from one seed
            assert_eq!(setup.owner.id(), built.owner.id());
            let owner_id = setup.owner.id();
            let outcome = check_and_process(
                &setup.platform,
                owner_id,
                bytes.clone(),
                |platform| {
                    platform
                        .drive
                        .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                        .expect("expected to fetch the identity nonce")
                },
                platform_version,
            );
            // Named for the format that carries the declaration, as before fee shares
            // existed: only a format 3 contract holds a version 3 config
            assert_matches!(
                outcome.check_tx.as_deref(),
                Ok([ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(error)
                )]) if error.required_protocol_version() == 16
                    && error.current_protocol_version() == protocol_version,
                "protocol version {protocol_version}, check_tx: {:?}",
                outcome.check_tx
            );
            let StateTransitionExecutionResult::UnpaidConsensusError(error) = &outcome.block else {
                panic!(
                    "protocol version {protocol_version}: expected an unpaid refusal, got {:?}",
                    outcome.block
                );
            };
            assert_eq!(outcome.check_tx.as_deref(), Ok(std::slice::from_ref(error)));
            assert_eq!(outcome.nonce_after, outcome.nonce_before);
            assert_eq!(outcome.balance_after, outcome.balance_before);
            assert!(
                setup
                    .platform
                    .drive
                    .fetch_contract(contract_id.to_buffer(), None, None, None, platform_version)
                    .unwrap()
                    .expect("expected to look the contract up")
                    .is_none(),
                "protocol version {protocol_version}"
            );
        }
    }
}

/// An ordinary contract, declaring no fee shares, is created and updated on protocol version
/// 16, stores nothing of fee shares, and is charged what the same version charges for it where
/// it does not select fee shares.
#[tokio::test]
async fn should_create_and_update_an_ordinary_contract_as_before() {
    let mut not_selecting = fee_shares_version().clone();
    not_selecting
        .dpp
        .contract_versions
        .methods
        .validate_fee_shares = None;
    let not_selecting: &'static PlatformVersion = Box::leak(Box::new(not_selecting));
    assert!(!ContractFeeShares::is_active_at(not_selecting));

    let mut fees = vec![];
    for platform_version in [not_selecting, fee_shares_version()] {
        let setup = Setup::new(platform_version);
        let contract = setup.contract(None);
        let created = setup.create(contract.clone()).await;
        assert_admitted_and_executed(&created);
        let updated = setup
            .update(
                &setup
                    .stored_contract(contract.id())
                    .expect("expected the contract to be stored"),
                contract.config().clone(),
            )
            .await;
        assert_admitted_and_executed(&updated);
        setup.assert_no_holdings(contract.id(), &setup.declaration());
        fees.push((
            created.balance_before.zip(created.balance_after),
            updated.balance_before.zip(updated.balance_after),
        ));
    }
    assert_eq!(fees[0], fees[1]);
}

/// How many credits a block asks for beyond the least balance `check_tx` admits a contract
/// create, or an update, with, when the contract declares as many fee shares holders as it may
/// or none.
async fn credits_short_in_the_block(updating: bool, declaring: bool, rich: bool) -> u64 {
    let setup = Setup::new(fee_shares_version());
    let platform_version = setup.platform_version;
    let fee_shares = declaring.then(|| setup.most_allocations());
    let contract_declaring = |fee_shares| {
        if rich {
            setup.rich_contract(fee_shares)
        } else {
            setup.contract(fee_shares)
        }
    };
    let transition = if updating {
        let stored = contract_declaring(None);
        setup.store(&stored);
        let config = stored.config().clone().with_fee_shares(fee_shares);
        setup.update_transition(&stored, config).await
    } else {
        setup
            .create_transition(contract_declaring(fee_shares))
            .await
    };
    let transition_bytes = transition
        .serialize_to_bytes()
        .expect("expected to serialize the transition");
    let state = setup.platform.state.load();
    let platform_ref = PlatformRef {
        drive: &setup.platform.drive,
        state: &state,
        config: &setup.platform.config,
        core_rpc: &setup.platform.core_rpc,
    };
    let admitted = |balance: u64| {
        setup.set_owner_balance(balance);
        setup
            .platform
            .check_tx(
                &transition_bytes,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected check tx to judge the transition")
            .errors
            .is_empty()
    };

    let (mut refused, mut enough) = (0, dash_to_credits!(1.0));
    assert!(admitted(enough));
    while enough - refused > 1 {
        let middle = refused + (enough - refused) / 2;
        if admitted(middle) {
            enough = middle;
        } else {
            refused = middle;
        }
    }

    setup.set_owner_balance(enough);
    let outcome = check_and_process(
        &setup.platform,
        setup.owner.id(),
        transition_bytes,
        |_| None,
        platform_version,
    );
    match outcome.block {
        StateTransitionExecutionResult::SuccessfulExecution { .. } => 0,
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
            StateError::IdentityInsufficientBalanceError(error),
        )) => error.required_balance() - enough,
        other => panic!("expected the balance alone to be judged, got {other:?}"),
    }
}

/// `check_tx` validates no state for a contract create or update, so it reserves the reads a
/// block bills to judge the fee shares: an owner it admits is no shorter of credits in the
/// block than with a contract declaring none, for as many holders as a declaration may name.
/// The same for a contract that also declares moderation, a token and a group.
#[tokio::test]
async fn should_hold_an_owner_to_the_reads_of_the_fee_shares_before_admitting_the_contract() {
    for rich in [false, true] {
        for updating in [false, true] {
            let without = credits_short_in_the_block(updating, false, rich).await;
            let with = credits_short_in_the_block(updating, true, rich).await;
            assert!(
                with <= without,
                "updating {updating}, rich {rich}: {with} credits short with fee shares, \
                 {without} without"
            );
        }
    }
}

/// Fee shares beside everything else a contract may declare outside its document types
/// (moderation with an appointed moderator, a token, a group), created with them and added by
/// an update: the holdings are stored, and the contract reads back from the bytes Drive
/// stored, in a version 3 config, with the declaration and everything beside it.
#[tokio::test]
async fn should_store_the_holdings_of_a_moderated_contract_with_a_token_and_a_group() {
    for updating in [false, true] {
        let setup = Setup::new(fee_shares_version());
        let fee_shares = setup.declaration();
        let contract_id = if updating {
            let stored = setup.rich_contract(None);
            setup.store(&stored);
            let outcome = setup
                .update(
                    &stored,
                    stored
                        .config()
                        .clone()
                        .with_fee_shares(Some(fee_shares.clone())),
                )
                .await;
            assert_admitted_and_executed(&outcome);
            stored.id()
        } else {
            let contract = setup.rich_contract(Some(fee_shares.clone()));
            let contract_id = contract.id();
            assert_admitted_and_executed(&setup.create(contract).await);
            contract_id
        };
        setup.assert_holdings_as_declared(contract_id, &fee_shares);

        // From the bytes in state, not from the cache
        setup.platform.drive.cache.data_contracts.clear();
        let read_back = setup
            .stored_contract(contract_id)
            .expect("expected the contract to be stored");
        assert_matches!(read_back.config(), DataContractConfig::V3(_));
        assert_eq!(read_back.config().fee_shares(), Some(&fee_shares));
        assert_matches!(
            read_back.config().moderation(),
            Some(ContractModerationConfig {
                moderators: ContractModerators::AppointedModerators(moderators),
                ..
            }) if moderators.contains(&setup.partners[0]),
            "updating {updating}"
        );
        assert_eq!(read_back.tokens().len(), 1, "updating {updating}");
        assert_eq!(read_back.groups().len(), 1, "updating {updating}");
    }
}

/// A contract that keeps its history stores every revision of itself. Created with fee shares,
/// or given them by an update, it stores the holdings once, and a later update that keeps the
/// declaration, which every later revision carries, leaves them alone.
#[tokio::test]
async fn should_store_the_holdings_of_a_contract_keeping_its_history() {
    for adding_by_update in [false, true] {
        let setup = Setup::new(fee_shares_version());
        let platform_version = setup.platform_version;
        let owner_id = setup.owner.id();
        let fee_shares = setup.declaration();
        let keeping_history = |fee_shares| {
            let mut contract = setup.contract(fee_shares);
            let mut config = contract.config().clone();
            config.set_keeps_history(true);
            contract.set_config(config);
            contract
        };
        let block = |number: u64| BlockInfo {
            time_ms: number * 1_000,
            height: number,
            ..BlockInfo::default()
        };
        let update_in = |transition: StateTransition, contract_id: Identifier, number: u64| {
            check_and_process_at(
                &setup.platform,
                owner_id,
                transition
                    .serialize_to_bytes()
                    .expect("expected to serialize the transition"),
                |platform| {
                    platform
                        .drive
                        .fetch_identity_contract_nonce(
                            owner_id.to_buffer(),
                            contract_id.to_buffer(),
                            true,
                            None,
                            platform_version,
                        )
                        .expect("expected to fetch the contract nonce")
                },
                &block(number),
                platform_version,
            )
        };

        let contract_id = if adding_by_update {
            let stored = keeping_history(None);
            setup.store(&stored);
            let config = stored
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone()));
            let transition = setup.update_transition(&stored, config).await;
            assert_admitted_and_executed(&update_in(transition, stored.id(), 2));
            stored.id()
        } else {
            let contract = keeping_history(Some(fee_shares.clone()));
            let contract_id = contract.id();
            assert_admitted_and_executed(&setup.create(contract).await);
            contract_id
        };
        setup.assert_holdings_as_declared(contract_id, &fee_shares);

        // A later revision carries the declaration and writes no holding
        setup.platform.drive.cache.data_contracts.clear();
        let stored = setup
            .stored_contract(contract_id)
            .expect("expected the contract to be stored");
        assert!(stored.config().keeps_history());
        assert_eq!(stored.config().fee_shares(), Some(&fee_shares));
        let mut next = stored.clone();
        next.set_version(stored.version() + 1);
        let next = written_for_protocol_version(next, platform_version)
            .expect("expected the contract to name its integer types");
        let transition = DataContractUpdateTransition::new_from_data_contract(
            next,
            &setup.owner.clone().into_partial_identity_info(),
            setup.key.id(),
            UPDATE_NONCE + 1,
            0,
            &setup.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create the contract update transition");
        assert_admitted_and_executed(&update_in(transition, contract_id, 3));
        setup.assert_holdings_as_declared(contract_id, &fee_shares);
        setup.platform.drive.cache.data_contracts.clear();
        let latest = setup
            .stored_contract(contract_id)
            .expect("expected the contract to be stored");
        assert_eq!(latest.version(), stored.version() + 1);
        assert_eq!(latest.config().fee_shares(), Some(&fee_shares));
    }
}

/// A declaration may name `max_contract_fee_share_allocations` identities, 64: that many are
/// stored, one holding each, and one more is refused without a fee, in `check_tx` and in a
/// block.
#[tokio::test]
async fn should_take_the_most_allocations_a_declaration_may_name_and_refuse_one_more() {
    let setup = Setup::new(fee_shares_version());
    let most = setup.most_allocations();
    assert_eq!(most.allocations().len(), 64);
    let contract = setup.contract(Some(most.clone()));
    let contract_id = contract.id();
    assert_admitted_and_executed(&setup.create(contract).await);
    setup.assert_holdings_as_declared(contract_id, &most);

    let setup = Setup::new(fee_shares_version());
    let ContractFeeShares::V0(mut one_more) = setup.most_allocations();
    one_more.allocations.push(ContractFeeShareAllocation {
        identity: setup.partners[0],
        shares: 1,
        release: None,
    });
    one_more.total += 1;
    let one_more = ContractFeeShares::V0(one_more);
    let contract = setup.contract(Some(one_more.clone()));
    let contract_id = contract.id();
    let outcome = setup.create(contract).await;
    assert_refused_unpaid_as_invalid_fee_shares(&outcome, "65 allocations, at most 64 allowed");
    assert!(setup.stored_contract(contract_id).is_none());
    setup.assert_no_holdings(contract_id, &one_more);
}

/// The block that activates protocol version 16. A contract registered while protocol version
/// 15 runs, an update adding fee shares to it and a transfer of those shares, both as
/// protocol version 16 writes them:
///
/// * while 15 runs, the mempool refuses both, on arrival and on recheck, and a block holding
///   either refuses it without a fee and writes nothing, so neither waits in a mempool when
///   the version changes;
/// * the first block of 16 takes the update and, after it in the same block, the transfer:
///   the contract's version 2 config becomes version 3, the holdings are stored and the
///   shares move;
/// * from then on the mempool takes a transfer.
///
/// On the proposer's path and on a validator's.
#[tokio::test]
async fn should_take_fee_shares_from_the_first_block_of_protocol_version_16_and_not_before() {
    const NOT_ACTIVE: u32 = 10603;
    let version_15 = PlatformVersion::get(15).expect("a known version");
    let version_16 = PlatformVersion::get(16).expect("a known version");

    for proposing in [true, false] {
        let setup = Setup::new(version_15);
        let owner_id = setup.owner.id();
        let registered = setup.contract(None);
        let contract_id = registered.id();
        assert_admitted_and_executed(&setup.create(registered).await);
        let stored = setup
            .stored_contract(contract_id)
            .expect("expected the contract to be stored");
        assert!(!matches!(stored.config(), DataContractConfig::V3(_)));

        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: None,
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: owner_id,
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: setup.partners[0],
                    shares: 400_000,
                    release: None,
                },
            ],
        });
        let update = setup
            .update_transition_written_at(
                &stored,
                stored
                    .config()
                    .clone()
                    .with_fee_shares(Some(fee_shares.clone())),
                version_16,
            )
            .await
            .serialize_to_bytes()
            .expect("expected to serialize the update");
        let transfer = setup
            .transfer_transition(contract_id, UPDATE_NONCE + 1, setup.partners[1], 100_000)
            .await
            .serialize_to_bytes()
            .expect("expected to serialize the transfer");

        // While protocol version 15 runs
        let root_hash = || {
            setup
                .platform
                .drive
                .grove
                .root_hash(None, &version_15.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        };
        let state_at_15 = root_hash();
        for bytes in [&update, &transfer] {
            assert_eq!(
                setup.check_tx_codes(bytes, version_15),
                [vec![NOT_ACTIVE], vec![NOT_ACTIVE]]
            );
            let outcome = check_and_process(
                &setup.platform,
                owner_id,
                bytes.clone(),
                |platform| {
                    platform
                        .drive
                        .fetch_identity_contract_nonce(
                            owner_id.to_buffer(),
                            contract_id.to_buffer(),
                            true,
                            None,
                            version_15,
                        )
                        .expect("expected to fetch the contract nonce")
                },
                version_15,
            );
            assert_matches!(
                &outcome.block,
                StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))
                ) if error.required_protocol_version() == 16
            );
            assert_eq!(outcome.nonce_after, outcome.nonce_before);
            assert_eq!(outcome.balance_after, outcome.balance_before);
            assert_eq!(root_hash(), state_at_15, "a refusal writes nothing");
        }

        // The first block of protocol version 16
        let mut block_state = setup.platform.state.load().as_ref().clone();
        block_state.set_current_protocol_version_in_consensus(version_16.protocol_version);
        block_state.set_next_epoch_protocol_version(version_16.protocol_version);
        let block_info = BlockInfo {
            height: 2,
            ..BlockInfo::default()
        };
        let transaction = setup.platform.drive.grove.start_transaction();
        setup
            .platform
            .perform_events_on_first_block_of_protocol_change(
                &block_state,
                &mut PlatformState::clone(&block_state),
                &block_info,
                &transaction,
                version_15.protocol_version,
                version_16,
            )
            .expect("expected the first block events of protocol version 16");
        let results = setup
            .platform
            .platform
            .process_raw_state_transitions(
                &[update.clone(), transfer.clone()],
                &block_state,
                &block_info,
                &transaction,
                version_16,
                proposing,
                None,
            )
            .expect("expected the block to be processed")
            .into_execution_results();
        assert_matches!(
            results.as_slice(),
            [
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            ],
            "proposing {proposing}: {results:?}"
        );
        setup
            .platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the block");
        setup.platform.state.store(Arc::new(block_state));

        let held = |identity_id, shares| {
            assert_eq!(
                setup
                    .platform
                    .drive
                    .fetch_contract_fee_share_holding(contract_id, identity_id, None, version_16)
                    .expect("expected to read the holding"),
                Some(ContractFeeShareHolding {
                    shares,
                    settled_index: 0,
                    unclaimed: 0,
                }),
                "proposing {proposing}"
            );
        };
        held(owner_id, 500_000);
        held(setup.partners[0], 400_000);
        held(setup.partners[1], 100_000);
        assert_eq!(
            setup
                .platform
                .drive
                .fetch_contract_fee_shares_paid_out(contract_id, None, version_16)
                .expect("expected to read what was paid out"),
            Some(0)
        );
        setup.platform.drive.cache.data_contracts.clear();
        let updated = setup
            .platform
            .drive
            .fetch_contract(contract_id.to_buffer(), None, None, None, version_16)
            .unwrap()
            .expect("expected to read the contract")
            .expect("expected the contract to be stored")
            .contract
            .clone();
        assert_eq!(updated.version(), 2);
        assert_matches!(updated.config(), DataContractConfig::V3(_));
        assert_eq!(updated.config().fee_shares(), Some(&fee_shares));

        // The mempool of the upgraded chain takes a transfer
        let next = setup
            .transfer_transition(contract_id, UPDATE_NONCE + 2, setup.partners[1], 1)
            .await
            .serialize_to_bytes()
            .expect("expected to serialize the transfer");
        assert_eq!(
            setup.check_tx_codes(&next, version_16),
            [Vec::<u32>::new(), Vec::new()]
        );
    }
}
