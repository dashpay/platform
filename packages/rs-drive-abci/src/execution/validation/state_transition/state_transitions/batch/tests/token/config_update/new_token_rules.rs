//! From protocol version 16 a token configuration update is held to the rule of a new token
//! that the change touches, and a contract update checks only the tokens it adds.

use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::data_contract::associated_token::token_configuration_convention::TokenConfigurationConvention;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContract;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::platform_value;
use dpp::prelude::IdentityNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::PlatformVersion;
use rand::Rng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;

/// An identity with the signer and key it signs with, and its next contract nonce.
struct Member {
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    next_nonce: IdentityNonce,
}

/// The basic token contract in state at one protocol version. Its owner, or group 0 (the owner
/// and a second identity, both needed), may change the token's names, the recipient of new
/// tokens and whether a minter may choose one.
struct TokenContract {
    platform: TempPlatform<MockCoreRPCLike>,
    platform_version: &'static PlatformVersion,
    members: [Member; 2],
    contract_id: Identifier,
    token_id: Identifier,
    controlled_by_group: bool,
}

impl TokenContract {
    /// `configure` changes the token before the contract is placed in state, unchecked, as an
    /// earlier protocol version may have stored it.
    fn in_state(
        controlled_by_group: bool,
        configure: impl FnOnce(&mut TokenConfiguration, Identifier),
        platform_version: &'static PlatformVersion,
    ) -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut rng = StdRng::seed_from_u64(33016);
        let members = [(); 2].map(|_| {
            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(1.0));
            Member {
                identity,
                signer,
                key,
                next_nonce: 2,
            }
        });
        let owner_id = members[0].identity.id();

        let takers = if controlled_by_group {
            AuthorizedActionTakers::Group(0)
        } else {
            AuthorizedActionTakers::ContractOwner
        };
        let rules = ChangeControlRules::V0(ChangeControlRulesV0 {
            authorized_to_make_change: takers,
            admin_action_takers: takers,
            changing_authorized_action_takers_to_no_one_allowed: true,
            changing_admin_action_takers_to_no_one_allowed: true,
            self_changing_admin_action_takers_allowed: true,
        });
        let groups = controlled_by_group.then(|| {
            [(
                0,
                Group::V0(GroupV0 {
                    members: members
                        .iter()
                        .map(|member| (member.identity.id(), 1))
                        .collect(),
                    required_power: 2,
                }),
            )]
            .into()
        });
        let (contract, token_id) = create_token_contract_with_owner_identity(
            &mut platform,
            owner_id,
            Some(|token: &mut TokenConfiguration| {
                token.set_conventions_change_rules(rules.clone());
                let distribution_rules = token.distribution_rules_mut();
                distribution_rules.set_new_tokens_destination_identity(Some(owner_id));
                distribution_rules.set_new_tokens_destination_identity_rules(rules.clone());
                distribution_rules.set_minting_allow_choosing_destination(true);
                distribution_rules.set_minting_allow_choosing_destination_rules(rules);
                configure(token, owner_id);
            }),
            None,
            groups,
            None,
            platform_version,
        );

        Self {
            platform,
            platform_version,
            members,
            contract_id: contract.id(),
            token_id,
            controlled_by_group,
        }
    }

    fn contract(&self) -> DataContract {
        self.platform
            .drive
            .fetch_contract(
                self.contract_id.to_buffer(),
                None,
                None,
                None,
                self.platform_version,
            )
            .unwrap()
            .expect("expected to fetch the contract")
            .expect("expected the contract")
            .contract
            .clone()
    }

    fn token(&self) -> TokenConfiguration {
        self.contract()
            .expected_token_configuration(0)
            .expect("expected token 0")
            .clone()
    }

    fn check_tx_errors(&self, raw: &[u8]) -> Vec<ConsensusError> {
        let platform_state = self.platform.state.load();
        self.platform
            .check_tx(
                raw,
                CheckTxLevel::FirstTimeCheck,
                &PlatformRef {
                    drive: &self.platform.drive,
                    state: &platform_state,
                    config: &self.platform.config,
                    core_rpc: &self.platform.core_rpc,
                },
                self.platform_version,
            )
            .expect("expected check_tx to run")
            .errors
    }

    /// Processes `raw` as a validator does a block holding it, and commits the result.
    fn process(&self, raw: Vec<u8>) -> StateTransitionExecutionResult {
        let transaction = self.platform.drive.grove.start_transaction();
        let result = self
            .platform
            .platform
            .process_raw_state_transitions(
                &[raw],
                &self.platform.state.load(),
                &BlockInfo::default(),
                &transaction,
                self.platform_version,
                false,
                None,
            )
            .expect("expected to process the state transition");
        self.platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the transaction");
        let [result] = result.execution_results().as_slice() else {
            panic!("expected one result");
        };
        result.clone()
    }

    /// A change of the token signed by `members[member]`: its own, or its vote on the group
    /// action `joining`, or, on a token its group controls, the proposal of one.
    async fn signed_change(
        &self,
        member: usize,
        item: TokenConfigurationChangeItem,
        joining: Option<Identifier>,
    ) -> Vec<u8> {
        let group_info = self.controlled_by_group.then_some(match joining {
            None => GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0),
            Some(action_id) => GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                GroupStateTransitionInfo {
                    group_contract_position: 0,
                    action_id,
                    action_is_proposer: false,
                },
            ),
        });
        let member = &self.members[member];
        BatchTransition::new_token_config_update_transition(
            self.token_id,
            member.identity.id(),
            self.contract_id,
            0,
            item,
            None,
            group_info,
            &member.key,
            member.next_nonce,
            0,
            &member.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected a token configuration update")
        .serialize_to_bytes()
        .expect("expected to serialize the update")
    }

    /// The owner's change of the token, processed.
    async fn change(
        &mut self,
        item: TokenConfigurationChangeItem,
    ) -> StateTransitionExecutionResult {
        let raw = self.signed_change(0, item, None).await;
        self.process_from(0, raw)
    }

    /// Processes `raw`, and moves the member's nonce on when the block took it.
    fn process_from(&mut self, member: usize, raw: Vec<u8>) -> StateTransitionExecutionResult {
        let result = self.process(raw);
        if matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
                | StateTransitionExecutionResult::PaidConsensusError { .. }
        ) {
            self.members[member].next_nonce += 1;
        }
        result
    }

    /// The owner's update of the stored contract, changed by `modify`.
    async fn signed_update(&self, modify: impl FnOnce(&mut DataContract)) -> Vec<u8> {
        let mut contract = self.contract();
        contract.increment_version();
        modify(&mut contract);
        let owner = &self.members[0];
        DataContractUpdateTransition::new_from_data_contract(
            contract,
            &owner.identity.clone().into_partial_identity_info(),
            owner.key.id(),
            owner.next_nonce,
            0,
            &owner.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected a contract update")
        .serialize_to_bytes()
        .expect("expected to serialize the update")
    }

    /// The owner's update adding a document type, processed.
    async fn add_document_type(&mut self) -> StateTransitionExecutionResult {
        let platform_version = self.platform_version;
        let raw = self
            .signed_update(|contract| {
                contract
                    .set_document_schema(
                        "note",
                        platform_value!({
                            "type": "object",
                            "properties": {
                                "text": { "type": "string", "maxLength": 63, "position": 0 }
                            },
                            "additionalProperties": false,
                        }),
                        true,
                        &mut vec![],
                        platform_version,
                    )
                    .expect("expected to add the document type");
            })
            .await;
        self.process_from(0, raw)
    }
}

fn conventions(names: &[(&str, &str)], decimals: u8) -> TokenConfigurationConvention {
    TokenConfigurationConvention::V0(TokenConfigurationConventionV0 {
        localizations: names
            .iter()
            .map(|(language, name)| {
                (
                    language.to_string(),
                    TokenConfigurationLocalizationV0 {
                        should_capitalize: true,
                        singular_form: name.to_string(),
                        plural_form: format!("{name}s"),
                    }
                    .into(),
                )
            })
            .collect(),
        decimals,
    })
}

fn no_english_name() -> TokenConfigurationConvention {
    conventions(&[("fr", "jeton")], 8)
}

fn too_many_decimals() -> TokenConfigurationConvention {
    conventions(&[("en", "token")], 17)
}

fn rules_for_no_one() -> ChangeControlRules {
    ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: AuthorizedActionTakers::NoOne,
        admin_action_takers: AuthorizedActionTakers::NoOne,
        changing_authorized_action_takers_to_no_one_allowed: false,
        changing_admin_action_takers_to_no_one_allowed: false,
        self_changing_admin_action_takers_allowed: false,
    })
}

/// Leaves the token without a recipient for new tokens.
fn without_recipient(token: &mut TokenConfiguration) {
    let distribution_rules = token.distribution_rules_mut();
    distribution_rules.set_new_tokens_destination_identity(None);
    distribution_rules.set_minting_allow_choosing_destination(false);
}

fn epoch_distribution(interval: u16) -> TokenPerpetualDistribution {
    TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
        distribution_type: RewardDistributionType::EpochBasedDistribution {
            interval,
            function: DistributionFunction::FixedAmount { amount: 50 },
        },
        distribution_recipient: TokenDistributionRecipient::ContractOwner,
    })
}

/// Each way a token can break a rule that a contract update holds only its added tokens to.
#[derive(Clone, Copy, Debug)]
enum Fault {
    NoEnglishName,
    TooManyDecimals,
    MissingGroup,
    DistributionInterval,
    NoRecipient,
}

impl Fault {
    const ALL: [Fault; 5] = [
        Fault::NoEnglishName,
        Fault::TooManyDecimals,
        Fault::MissingGroup,
        Fault::DistributionInterval,
        Fault::NoRecipient,
    ];

    fn apply(self, token: &mut TokenConfiguration) {
        match self {
            Fault::NoEnglishName => token.set_conventions(no_english_name()),
            Fault::TooManyDecimals => token.set_conventions(too_many_decimals()),
            Fault::MissingGroup => {
                token.set_max_supply_change_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
                    authorized_to_make_change: AuthorizedActionTakers::Group(7),
                    admin_action_takers: AuthorizedActionTakers::NoOne,
                    changing_authorized_action_takers_to_no_one_allowed: false,
                    changing_admin_action_takers_to_no_one_allowed: false,
                    self_changing_admin_action_takers_allowed: false,
                }))
            }
            Fault::DistributionInterval => token
                .distribution_rules_mut()
                .set_perpetual_distribution(Some(epoch_distribution(0))),
            Fault::NoRecipient => without_recipient(token),
        }
    }

    fn is_named_by(self, error: &ConsensusError) -> bool {
        let ConsensusError::BasicError(error) = error else {
            return false;
        };
        matches!(
            (self, error),
            (
                Fault::NoEnglishName,
                BasicError::MissingDefaultLocalizationError(_)
            ) | (
                Fault::TooManyDecimals,
                BasicError::DecimalsOverLimitError(_)
            ) | (
                Fault::MissingGroup,
                BasicError::GroupPositionDoesNotExistError(_)
            ) | (
                Fault::DistributionInterval,
                BasicError::InvalidTokenDistributionEpochIntervalTooShortError(_)
            ) | (
                Fault::NoRecipient,
                BasicError::NewTokensDestinationIdentityOptionRequiredError(_)
            )
        )
    }
}

fn version_15() -> &'static PlatformVersion {
    PlatformVersion::get(15).expect("expected protocol version 15")
}

fn is_recipient_refusal(error: &ConsensusError) -> bool {
    Fault::NoRecipient.is_named_by(error)
}

#[tokio::test]
async fn should_refuse_names_and_decimals_a_new_token_may_not_have() {
    for (fault, conventions) in [
        (Fault::NoEnglishName, no_english_name()),
        (Fault::TooManyDecimals, too_many_decimals()),
    ] {
        let mut setup = TokenContract::in_state(false, |_, _| {}, PlatformVersion::latest());
        let before = setup.contract();
        let raw = setup
            .signed_change(
                0,
                TokenConfigurationChangeItem::Conventions(conventions),
                None,
            )
            .await;

        assert_matches!(
            setup.check_tx_errors(&raw).as_slice(),
            [error] if fault.is_named_by(error)
        );
        assert_matches!(
            setup.process_from(0, raw),
            StateTransitionExecutionResult::UnpaidConsensusError(error)
                if fault.is_named_by(&error)
        );
        assert_eq!(setup.contract(), before);
    }
}

#[tokio::test]
async fn should_not_check_the_names_and_decimals_a_change_sets_in_version_15() {
    for conventions in [no_english_name(), too_many_decimals()] {
        let mut setup = TokenContract::in_state(false, |_, _| {}, version_15());
        assert_matches!(
            setup
                .change(TokenConfigurationChangeItem::Conventions(
                    conventions.clone()
                ))
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert_eq!(setup.token().conventions(), &conventions);
    }
}

#[tokio::test]
async fn should_refuse_a_change_leaving_no_recipient_for_new_tokens() {
    let steps = [
        TokenConfigurationChangeItem::NewTokensDestinationIdentity(None),
        TokenConfigurationChangeItem::MintingAllowChoosingDestination(false),
    ];
    for [first, second] in [
        [steps[0].clone(), steps[1].clone()],
        [steps[1].clone(), steps[0].clone()],
    ] {
        let mut setup = TokenContract::in_state(false, |_, _| {}, PlatformVersion::latest());
        assert_matches!(
            setup.change(first).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "the token still has a possible recipient"
        );

        let before = setup.contract();
        let raw = setup.signed_change(0, second, None).await;
        assert_matches!(
            setup.check_tx_errors(&raw).as_slice(),
            [error] if is_recipient_refusal(error)
        );
        assert_matches!(
            setup.process_from(0, raw),
            StateTransitionExecutionResult::PaidConsensusError { error, .. }
                if is_recipient_refusal(&error)
        );
        assert_eq!(setup.contract(), before);
    }
}

#[tokio::test]
async fn should_not_check_the_recipient_a_change_leaves_in_version_15() {
    let mut setup = TokenContract::in_state(false, |_, _| {}, version_15());
    for item in [
        TokenConfigurationChangeItem::NewTokensDestinationIdentity(None),
        TokenConfigurationChangeItem::MintingAllowChoosingDestination(false),
    ] {
        assert_matches!(
            setup.change(item).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }
}

/// As for a new token: one whose minter nobody may ever let choose needs no recipient.
#[tokio::test]
async fn should_remove_the_recipient_when_choosing_one_is_ruled_out() {
    let mut setup = TokenContract::in_state(
        false,
        |token, _| {
            let distribution_rules = token.distribution_rules_mut();
            distribution_rules.set_minting_allow_choosing_destination(false);
            distribution_rules.set_minting_allow_choosing_destination_rules(rules_for_no_one());
        },
        PlatformVersion::latest(),
    );
    assert_matches!(
        setup
            .change(TokenConfigurationChangeItem::NewTokensDestinationIdentity(
                None
            ))
            .await,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
}

/// A change is held to the rule it touches and to no other, so each repair passes while the
/// token still breaks the other rule, in either order.
#[tokio::test]
async fn should_repair_a_token_breaking_two_rules_one_change_at_a_time() {
    let names = conventions(&[("en", "token")], 8);
    for names_first in [true, false] {
        let mut setup = TokenContract::in_state(
            false,
            |token, _| {
                token.set_conventions(too_many_decimals());
                without_recipient(token);
            },
            PlatformVersion::latest(),
        );
        let mut repairs = [
            TokenConfigurationChangeItem::Conventions(names.clone()),
            TokenConfigurationChangeItem::NewTokensDestinationIdentity(Some(
                setup.members[0].identity.id(),
            )),
        ];
        if !names_first {
            repairs.reverse();
        }
        for repair in repairs {
            assert_matches!(
                setup.change(repair).await,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        let token = setup.token();
        assert_eq!(token.conventions(), &names);
        assert!(token
            .validate_new_tokens_recipient(setup.contract_id, 0)
            .is_valid());
    }
}

/// Handing over who may let the minter choose is not held to the recipient rule: where only
/// the admin is left, it is the step before the repair.
#[tokio::test]
async fn should_hand_over_the_recipient_choice_before_repairing_it() {
    let mut setup = TokenContract::in_state(
        false,
        |token, _| {
            without_recipient(token);
            let distribution_rules = token.distribution_rules_mut();
            distribution_rules.set_new_tokens_destination_identity_rules(rules_for_no_one());
            distribution_rules.set_minting_allow_choosing_destination_rules(
                ChangeControlRules::V0(ChangeControlRulesV0 {
                    authorized_to_make_change: AuthorizedActionTakers::NoOne,
                    admin_action_takers: AuthorizedActionTakers::ContractOwner,
                    changing_authorized_action_takers_to_no_one_allowed: false,
                    changing_admin_action_takers_to_no_one_allowed: false,
                    self_changing_admin_action_takers_allowed: false,
                }),
            );
        },
        PlatformVersion::latest(),
    );
    for item in [
        TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
            AuthorizedActionTakers::ContractOwner,
        ),
        TokenConfigurationChangeItem::MintingAllowChoosingDestination(true),
    ] {
        assert_matches!(
            setup.change(item).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }
}

#[tokio::test]
async fn should_refuse_a_group_action_when_it_is_proposed() {
    let mut setup = TokenContract::in_state(
        true,
        |token, _| {
            token
                .distribution_rules_mut()
                .set_new_tokens_destination_identity(None);
        },
        PlatformVersion::latest(),
    );

    let raw = setup
        .signed_change(
            0,
            TokenConfigurationChangeItem::Conventions(too_many_decimals()),
            None,
        )
        .await;
    assert_matches!(
        setup.process_from(0, raw),
        StateTransitionExecutionResult::UnpaidConsensusError(error)
            if Fault::TooManyDecimals.is_named_by(&error)
    );

    let raw = setup
        .signed_change(
            0,
            TokenConfigurationChangeItem::MintingAllowChoosingDestination(false),
            None,
        )
        .await;
    assert_matches!(
        setup.process_from(0, raw),
        StateTransitionExecutionResult::PaidConsensusError { error, .. }
            if is_recipient_refusal(&error)
    );
}

/// Two changes are proposed while each alone leaves a recipient. Once the first is executed
/// the second no longer does, and the vote that would execute it is refused.
#[tokio::test]
async fn should_refuse_a_group_action_when_it_is_executed() {
    let platform_version = PlatformVersion::latest();
    let mut setup = TokenContract::in_state(true, |_, _| {}, platform_version);
    let items = [
        TokenConfigurationChangeItem::NewTokensDestinationIdentity(None),
        TokenConfigurationChangeItem::MintingAllowChoosingDestination(false),
    ];

    let mut action_ids = vec![];
    for item in &items {
        action_ids.push(
            TokenConfigUpdateTransition::calculate_action_id_with_fields(
                setup.token_id.as_bytes(),
                setup.members[0].identity.id().as_bytes(),
                setup.members[0].next_nonce,
                item,
                platform_version,
            )
            .expect("expected the action id"),
        );
        let proposal = setup.signed_change(0, item.clone(), None).await;
        assert_matches!(
            setup.process_from(0, proposal),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    let vote = setup
        .signed_change(1, items[0].clone(), Some(action_ids[0]))
        .await;
    assert_matches!(
        setup.process_from(1, vote),
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    let before = setup.contract();

    let vote = setup
        .signed_change(1, items[1].clone(), Some(action_ids[1]))
        .await;
    assert_matches!(
        setup.check_tx_errors(&vote).as_slice(),
        [error] if is_recipient_refusal(error)
    );
    assert_matches!(
        setup.process_from(1, vote),
        StateTransitionExecutionResult::PaidConsensusError { error, .. }
            if is_recipient_refusal(&error)
    );
    assert_eq!(setup.contract(), before);
}

#[tokio::test]
async fn should_take_stored_tokens_as_they_are_in_a_contract_update() {
    for fault in Fault::ALL {
        let mut setup = TokenContract::in_state(
            false,
            |token, _| fault.apply(token),
            PlatformVersion::latest(),
        );
        assert_matches!(
            setup.add_document_type().await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "{fault:?}"
        );
        assert!(setup.contract().has_document_type_for_name("note"));
    }
}

#[tokio::test]
async fn should_check_every_token_of_a_contract_update_in_version_15() {
    for fault in Fault::ALL {
        let mut setup = TokenContract::in_state(false, |token, _| fault.apply(token), version_15());
        assert_matches!(
            setup.add_document_type().await,
            StateTransitionExecutionResult::UnpaidConsensusError(error)
                if fault.is_named_by(&error),
            "{fault:?}"
        );
    }
}

/// The added token is refused beside a stored one that breaks the same rule, and is added once
/// it keeps the rules.
#[tokio::test]
async fn should_check_the_tokens_a_contract_update_adds() {
    for fault in Fault::ALL {
        let mut setup = TokenContract::in_state(
            false,
            |token, _| fault.apply(token),
            PlatformVersion::latest(),
        );
        let owner_id = setup.members[0].identity.id();
        let mut added = setup.token();
        added.set_conventions(conventions(&[("en", "token")], 8));
        added.set_max_supply_change_rules(rules_for_no_one());
        let distribution_rules = added.distribution_rules_mut();
        distribution_rules.set_perpetual_distribution(Some(epoch_distribution(1)));
        distribution_rules.set_new_tokens_destination_identity(Some(owner_id));
        let mut faulty = added.clone();
        fault.apply(&mut faulty);

        let raw = setup
            .signed_update(|contract| contract.add_token(1, faulty))
            .await;
        // Check tx reads no stored contract, so it cannot tell which tokens are added
        assert_matches!(setup.check_tx_errors(&raw).as_slice(), [], "{fault:?}");
        assert_matches!(
            setup.process_from(0, raw),
            StateTransitionExecutionResult::PaidConsensusError { error, .. }
                if fault.is_named_by(&error),
            "{fault:?}"
        );
        assert_eq!(setup.contract().tokens().len(), 1);

        let raw = setup
            .signed_update(|contract| contract.add_token(1, added))
            .await;
        assert_matches!(
            setup.process_from(0, raw),
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "{fault:?}"
        );
        assert_eq!(setup.contract().tokens().len(), 2);
    }
}

/// What every stored token meets is still checked without the stored contract, and refused
/// without a fee.
#[tokio::test]
async fn should_refuse_an_added_token_without_a_fee_where_no_stored_token_could_break_the_rule() {
    let mut setup = TokenContract::in_state(false, |_, _| {}, PlatformVersion::latest());
    let valid = setup.token();
    let mut over_limit = valid.clone();
    over_limit.set_base_supply(i64::MAX as u64 + 1);

    let raw = setup
        .signed_update(|contract| contract.add_token(1, over_limit))
        .await;
    assert_matches!(
        setup.process_from(0, raw),
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::InvalidTokenBaseSupplyError(_)
        ))
    );

    let raw = setup
        .signed_update(|contract| contract.add_token(2, valid))
        .await;
    assert_matches!(
        setup.process_from(0, raw),
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::NonContiguousContractTokenPositionsError(_)
        ))
    );
}
