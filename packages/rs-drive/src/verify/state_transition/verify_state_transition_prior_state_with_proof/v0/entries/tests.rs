//! The state before a state transition read as entries, for each kind the reader covers.

use crate::drive::balances::balance_path_vec;
use crate::drive::Drive;
use crate::drive::tokens::paths::token_balances_path_vec;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use crate::verify::state_transition::verify_state_transition_was_executed_with_proof::multi_item_tests::Fixture as TokenFixture;
use crate::verify::RootHash;
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::Identity;
use dpp::platform_value::BinaryData;
use dpp::prelude::{DataContract, Identifier};
use dpp::shielded::SerializedAction;
use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::{
    ContractUserModerationAction, ContractUserModerationTransition,
};
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::proof_result::{
    EntryState, StateEntry, StateKey, StateTransitionProofGuarantee, StateTransitionProofOutcome,
    StateTransitionProofResult, StateValue,
};
use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::v0::UnshieldTransitionV0;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::{get_data_contract_fixture, instant_asset_lock_proof_fixture};
use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};
use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dpp::voting::votes::resource_vote::ResourceVote;
use dpp::voting::votes::yes_no_vote::v0::YesNoVoteV0;
use dpp::voting::votes::yes_no_vote::YesNoVote;
use dpp::voting::votes::Vote;
use dpp::withdrawal::Pooling;
use grovedb::Element;
use std::collections::BTreeMap;
use std::sync::Arc;

const OWNER: Identifier = Identifier::new([41; 32]);
const OTHER: Identifier = Identifier::new([42; 32]);
const ADDRESS_A: PlatformAddress = PlatformAddress::P2pkh([51; 20]);
const ADDRESS_B: PlatformAddress = PlatformAddress::P2pkh([52; 20]);

/// A drive that holds one contract, with that contract.
struct Fixture {
    drive: Drive,
    contract: Arc<DataContract>,
    version: &'static PlatformVersion,
}

impl Fixture {
    fn new() -> Self {
        let version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(version));
        let contract =
            get_data_contract_fixture(None, 0, version.protocol_version).data_contract_owned();
        drive
            .apply_contract(&contract, BlockInfo::default(), true, None, None, version)
            .expect("expected to store the contract");
        Self {
            drive,
            contract: Arc::new(contract),
            version,
        }
    }

    /// The proof a node makes of `state_transition` in the fixture's state as it stands.
    fn proof(&self, state_transition: &StateTransition) -> Vec<u8> {
        let result = self
            .drive
            .prove_state_transition(state_transition, None, self.version)
            .expect("expected the prover to answer");
        assert!(result.is_valid(), "{:?}", result.errors);
        result.into_data().expect("expected a proof")
    }

    fn read(
        &self,
        state_transition: &StateTransition,
        proof: &[u8],
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        Drive::verify_state_transition_prior_state_with_proof(
            state_transition,
            &BlockInfo::default(),
            proof,
            &|id| Ok((*id == self.contract.id()).then(|| self.contract.clone())),
            self.version,
            self.version,
        )
    }

    /// The entries the reader finds in the proof a node makes of `state_transition`, with the
    /// owner's balance reported beside them.
    fn entries(&self, state_transition: &StateTransition) -> (Vec<StateEntry>, Option<u64>) {
        let proof = self.proof(state_transition);
        let (root_hash, outcome) = self
            .read(state_transition, &proof)
            .expect("expected the proof to verify")
            .expect("expected the state transition to be read");
        assert_eq!(
            root_hash,
            self.drive
                .grove
                .root_hash(None, &self.version.drive.grove_version)
                .unwrap()
                .unwrap()
        );
        // The state before a state transition is no evidence that it executed
        assert_eq!(
            outcome.guarantee(),
            StateTransitionProofGuarantee::AffectedState
        );
        let owner_balance = outcome.owner_balance();
        let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result()
        else {
            panic!("expected entries");
        };
        (entries, owner_balance)
    }

    /// Stores what an address holds.
    fn fund(&self, address: PlatformAddress, nonce: u32, balance: u64) {
        let mut operations = vec![];
        self.drive
            .set_balance_to_address(
                address,
                nonce,
                balance,
                &mut None,
                &mut operations,
                self.version,
            )
            .expect("expected the balance operations");
        self.drive
            .apply_batch_low_level_drive_operations(
                None,
                None,
                operations,
                &mut vec![],
                &self.version.drive,
            )
            .expect("expected to store the balance");
    }

    /// A document of the contract's `niceDocument` type, as a restore carries it.
    fn nice_document_bytes(&self) -> Vec<u8> {
        let document_type = self
            .contract
            .document_type_for_name("niceDocument")
            .expect("expected the document type");
        document_type
            .random_document(Some(5), self.version)
            .expect("expected a document")
            .serialize(document_type, &self.contract, self.version)
            .expect("expected to serialize the document")
    }

    fn contract_in_transition_format(&self) -> DataContractInSerializationFormat {
        (*self.contract)
            .clone()
            .try_into_platform_versioned(self.version)
            .expect("expected to serialize the contract")
    }
}

fn action(nullifier: u8) -> SerializedAction {
    SerializedAction {
        nullifier: [nullifier; 32],
        rk: [0; 32],
        cmx: [0; 32],
        encrypted_note: vec![],
        cv_net: [0; 32],
        spend_auth_sig: [0; 64],
    }
}

fn vote(vote: Vote) -> StateTransition {
    MasternodeVoteTransition::V0(MasternodeVoteTransitionV0 {
        pro_tx_hash: OWNER,
        voter_identity_id: OTHER,
        vote,
        nonce: 1,
        signature_public_key_id: 0,
        signature: Default::default(),
    })
    .into()
}

fn moderation_of(
    contract_id: Identifier,
    name: &'static str,
    action: ContractUserModerationAction,
) -> (&'static str, StateTransition) {
    (
        name,
        ContractUserModerationTransition::V0(ContractUserModerationTransitionV0 {
            owner_id: OWNER,
            data_contract_id: contract_id,
            identity_contract_nonce: 1,
            action,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::default(),
        })
        .into(),
    )
}

/// The keys a new identity is created with.
fn new_identity_keys(version: &PlatformVersion) -> Vec<IdentityPublicKeyInCreation> {
    Identity::random_identity(3, Some(33), version)
        .expect("expected an identity")
        .public_keys()
        .values()
        .map(Into::into)
        .collect()
}

/// One state transition of each kind read as entries, with a name for failures.
fn every_kind(fixture: &Fixture) -> Vec<(&'static str, StateTransition)> {
    let contract_id = fixture.contract.id();
    let inputs = BTreeMap::from([(ADDRESS_A, (1, 1000))]);
    let outputs = BTreeMap::from([(ADDRESS_B, 500)]);
    vec![
        (
            "contract create",
            DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
                data_contract: fixture.contract_in_transition_format(),
                identity_nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: BinaryData::default(),
            })
            .into(),
        ),
        (
            "contract update",
            DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
                identity_contract_nonce: 1,
                data_contract: fixture.contract_in_transition_format(),
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: BinaryData::default(),
            })
            .into(),
        ),
        (
            "contract user moderation",
            ContractUserModerationTransition::V0(ContractUserModerationTransitionV0 {
                owner_id: OWNER,
                data_contract_id: contract_id,
                identity_contract_nonce: 1,
                action: ContractUserModerationAction::Unban { identity_id: OTHER },
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: BinaryData::default(),
            })
            .into(),
        ),
        moderation_of(
            contract_id,
            "unsuspend",
            ContractUserModerationAction::Unsuspend { identity_id: OTHER },
        ),
        moderation_of(
            contract_id,
            "clear warnings",
            ContractUserModerationAction::ClearWarnings { identity_id: OTHER },
        ),
        moderation_of(
            contract_id,
            "restore document",
            ContractUserModerationAction::RestoreDocument {
                document_type_name: "niceDocument".to_string(),
                document: BinaryData::new(fixture.nice_document_bytes()),
            },
        ),
        moderation_of(
            contract_id,
            "ban",
            ContractUserModerationAction::Ban {
                identity_id: OTHER,
                reason: Default::default(),
            },
        ),
        moderation_of(
            contract_id,
            "suspend",
            ContractUserModerationAction::Suspend {
                identity_id: OTHER,
                until: 5,
                reason: Default::default(),
            },
        ),
        moderation_of(
            contract_id,
            "warn",
            ContractUserModerationAction::Warn {
                identity_id: OTHER,
                reason: Default::default(),
            },
        ),
        moderation_of(
            contract_id,
            "delete document",
            ContractUserModerationAction::DeleteDocument {
                document_type_name: "niceDocument".to_string(),
                document_id: OTHER,
                reason: Default::default(),
            },
        ),
        moderation_of(
            contract_id,
            "change document fields",
            ContractUserModerationAction::ChangeDocumentFields {
                document_type_name: "niceDocument".to_string(),
                document_id: OTHER,
                fields: Default::default(),
                reason: Default::default(),
            },
        ),
        moderation_of(
            contract_id,
            "delete settled document",
            ContractUserModerationAction::DeleteSettledDocument {
                document_type_name: "niceDocument".to_string(),
                document_id: OTHER,
                reason: Default::default(),
            },
        ),
        moderation_of(
            contract_id,
            "approve team action",
            ContractUserModerationAction::ApproveTeamAction { action_id: OTHER },
        ),
        (
            "masternode resource vote",
            vote(Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
                vote_poll: VotePoll::ContestedDocumentResourceVotePoll(
                    ContestedDocumentResourceVotePoll {
                        contract_id,
                        document_type_name: "niceDocument".to_string(),
                        index_name: "idx".to_string(),
                        index_values: vec![],
                    },
                ),
                resource_vote_choice: ResourceVoteChoice::Abstain,
            }))),
        ),
        (
            "contract fee claim",
            ContractFeeClaimTransition::V0(ContractFeeClaimTransitionV0 {
                owner_id: OWNER,
                data_contract_id: contract_id,
                identity_contract_nonce: 1,
                pot: ContractFeePot::Owner,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: BinaryData::default(),
            })
            .into(),
        ),
        (
            "identity key limits update",
            IdentityKeyLimitsUpdateTransition::V0(IdentityKeyLimitsUpdateTransitionV0 {
                identity_id: OWNER,
                key_id: 3,
                ..Default::default()
            })
            .into(),
        ),
        (
            "identity credit transfer to addresses",
            IdentityCreditTransferToAddressesTransition::V0(
                IdentityCreditTransferToAddressesTransitionV0 {
                    identity_id: OWNER,
                    recipient_addresses: outputs.clone(),
                    ..Default::default()
                },
            )
            .into(),
        ),
        (
            "identity top up from addresses",
            IdentityTopUpFromAddressesTransition::V0(IdentityTopUpFromAddressesTransitionV0 {
                inputs: inputs.clone(),
                identity_id: OWNER,
                ..Default::default()
            })
            .into(),
        ),
        (
            "address funds transfer",
            AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs: inputs.clone(),
                outputs: outputs.clone(),
                ..Default::default()
            })
            .into(),
        ),
        (
            "address funding from asset lock",
            AddressFundingFromAssetLockTransition::V0(AddressFundingFromAssetLockTransitionV0 {
                inputs: inputs.clone(),
                ..Default::default()
            })
            .into(),
        ),
        (
            "address credit withdrawal",
            AddressCreditWithdrawalTransition::V0(AddressCreditWithdrawalTransitionV0 {
                inputs: inputs.clone(),
                ..Default::default()
            })
            .into(),
        ),
        (
            "masternode yes/no vote",
            vote(Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
                vote_poll_id: Identifier::new([61; 32]),
                vote_choice: YesNoAbstainVoteChoice::Yes,
            }))),
        ),
        (
            "masternode emergency switch vote",
            vote(Vote::EmergencySwitchVote(EmergencySwitchVote::new(
                EmergencySwitch::StopTransfersToCore,
                true,
            ))),
        ),
        (
            "shield",
            StateTransition::Shield(ShieldTransition::V0(ShieldTransitionV0 {
                inputs: inputs.clone(),
                actions: vec![action(1)],
                amount: 1,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
                fee_strategy: Default::default(),
                user_fee_increase: 0,
                input_witnesses: vec![],
            })),
        ),
        (
            "shield from identity",
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(
                ShieldFromIdentityTransitionV0 {
                    identity_id: OWNER,
                    amount: 1,
                    actions: vec![action(2)],
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    nonce: 1,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: BinaryData::default(),
                },
            )),
        ),
        (
            "shield from asset lock",
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(
                ShieldFromAssetLockTransitionV0 {
                    asset_lock_proof: instant_asset_lock_proof_fixture(None, None),
                    actions: vec![action(3)],
                    value_balance: 0,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    surplus_output: Some(ADDRESS_A),
                    signature: BinaryData::default(),
                },
            )),
        ),
        (
            "shielded transfer",
            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
                ShieldedTransferTransitionV0 {
                    actions: vec![action(4), action(5)],
                    value_balance: 0,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                },
            )),
        ),
        (
            "unshield",
            StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
                output_address: ADDRESS_B,
                actions: vec![action(6)],
                unshielding_amount: 0,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
            })),
        ),
        (
            "shielded withdrawal",
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(
                ShieldedWithdrawalTransitionV0 {
                    actions: vec![action(7)],
                    unshielding_amount: 0,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: CoreScript::from_bytes(vec![1, 2, 3]),
                },
            )),
        ),
        (
            "private document create from the shielded pool",
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                PrivateDocumentCreateFromShieldedPoolTransition::V0(
                    PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                        data_contract_id: contract_id,
                        document_type_name: "niceDocument".to_string(),
                        entries: vec![],
                        actions: vec![action(8)],
                        value_balance: 0,
                        anchor: [0; 32],
                        proof: vec![],
                        binding_signature: [0; 64],
                    },
                ),
            ),
        ),
        (
            "token shielded transfer with a shielded fee",
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(
                    TokenShieldedTransferWithShieldedFeeTransitionV0 {
                        data_contract_id: contract_id,
                        token_contract_position: 0,
                        token_id: Identifier::new([71; 32]),
                        token_actions: vec![action(9)],
                        token_anchor: [0; 32],
                        token_proof: vec![],
                        token_binding_signature: [0; 64],
                        fee_actions: vec![action(10)],
                        fee_anchor: [0; 32],
                        fee_proof: vec![],
                        fee_binding_signature: [0; 64],
                        credit_amount: 0,
                    },
                ),
            ),
        ),
        (
            "token unshield with a shielded fee",
            StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(
                    TokenUnshieldWithShieldedFeeTransitionV0 {
                        data_contract_id: contract_id,
                        token_contract_position: 0,
                        token_id: Identifier::new([71; 32]),
                        recipient_id: OTHER,
                        amount: 1,
                        token_actions: vec![action(11)],
                        token_anchor: [0; 32],
                        token_proof: vec![],
                        token_binding_signature: [0; 64],
                        fee_actions: vec![action(12)],
                        fee_anchor: [0; 32],
                        fee_proof: vec![],
                        fee_binding_signature: [0; 64],
                        credit_amount: 0,
                    },
                ),
            ),
        ),
        (
            "token purchase from a shielded pool",
            StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(
                    TokenPurchaseFromShieldedPoolTransitionV0 {
                        data_contract_id: contract_id,
                        token_contract_position: 0,
                        token_id: Identifier::new([71; 32]),
                        token_count: 1,
                        total_agreed_price: 1,
                        token_actions: vec![action(13)],
                        token_anchor: [0; 32],
                        token_proof: vec![],
                        token_binding_signature: [0; 64],
                        fee_actions: vec![action(14)],
                        fee_anchor: [0; 32],
                        fee_proof: vec![],
                        fee_binding_signature: [0; 64],
                        credit_amount: 0,
                    },
                ),
            ),
        ),
        (
            "identity create",
            StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                IdentityCreateTransitionV0 {
                    identity_id: OTHER,
                    public_keys: new_identity_keys(fixture.version),
                    ..Default::default()
                },
            )),
        ),
        (
            "identity create from addresses",
            StateTransition::IdentityCreateFromAddresses(
                IdentityCreateFromAddressesTransition::V0(
                    IdentityCreateFromAddressesTransitionV0 {
                        public_keys: new_identity_keys(fixture.version),
                        inputs: inputs.clone(),
                        output: None,
                        fee_strategy: vec![],
                        user_fee_increase: 0,
                        input_witnesses: vec![],
                    },
                ),
            ),
        ),
        (
            "identity create from the shielded pool",
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(
                    IdentityCreateFromShieldedPoolTransitionV0 {
                        public_keys: new_identity_keys(fixture.version),
                        denomination: 1,
                        actions: vec![action(15)],
                        anchor: [0; 32],
                        proof: vec![],
                        binding_signature: [0; 64],
                        send_to_address_on_creation_failure: ADDRESS_A,
                        identity_id: OTHER,
                    },
                ),
            ),
        ),
        (
            "identity update",
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    identity_id: OTHER,
                    revision: 1,
                    add_public_keys: new_identity_keys(fixture.version),
                    disable_public_keys: vec![7],
                    ..Default::default()
                },
            )),
        ),
        (
            "identity top up from the shielded pool",
            StateTransition::IdentityTopUpFromShieldedPool(
                IdentityTopUpFromShieldedPoolTransition::V0(
                    IdentityTopUpFromShieldedPoolTransitionV0 {
                        identity_id: OTHER,
                        actions: vec![action(16)],
                        top_up_amount: 1,
                        anchor: [0; 32],
                        proof: vec![],
                        binding_signature: [0; 64],
                    },
                ),
            ),
        ),
    ]
}

#[test]
fn should_read_every_kind_as_entries_from_the_proof_a_node_makes() {
    let fixture = Fixture::new();
    for (name, state_transition) in every_kind(&fixture) {
        assert!(
            Drive::state_transition_prior_state_is_readable(&state_transition, fixture.version)
                .unwrap(),
            "{name}"
        );
        // A node proves the kinds a client reads
        assert!(
            Drive::state_transition_proof_has_fixed_keys(&state_transition, fixture.version)
                .unwrap(),
            "{name}"
        );

        let (entries, _) = fixture.entries(&state_transition);

        assert!(!entries.is_empty(), "{name}");
        // The fixture holds the contract and nothing else the transitions name
        for entry in &entries {
            assert!(
                matches!(entry.state, EntryState::Absent | EntryState::Value(_)),
                "{name}: {entry:?}"
            );
        }
    }
}

#[test]
fn should_read_the_funds_of_an_address_and_the_absence_of_another() {
    let fixture = Fixture::new();
    fixture.fund(ADDRESS_A, 3, 1000);
    let transfer: StateTransition =
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(ADDRESS_A, (4, 600))]),
            outputs: BTreeMap::from([(ADDRESS_B, 600)]),
            ..Default::default()
        })
        .into();

    let (entries, owner_balance) = fixture.entries(&transfer);

    assert_eq!(
        entries,
        vec![
            StateEntry {
                key: StateKey::AddressBalance { address: ADDRESS_A },
                state: EntryState::Value(StateValue::AddressFunds {
                    nonce: 3,
                    balance: 1000,
                }),
            },
            StateEntry {
                key: StateKey::AddressBalance { address: ADDRESS_B },
                state: EntryState::Absent,
            },
        ]
    );
    // An address pays for itself: no identity owns the transfer
    assert_eq!(owner_balance, None);
}

#[test]
fn should_read_the_balance_and_the_revision_of_an_identity() {
    let fixture = Fixture::new();
    let identity = Identity::random_identity(3, Some(7), fixture.version).unwrap();
    fixture
        .drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            fixture.version,
        )
        .expect("expected to store the identity");
    let transfer: StateTransition = IdentityCreditTransferToAddressesTransition::V0(
        IdentityCreditTransferToAddressesTransitionV0 {
            identity_id: identity.id(),
            recipient_addresses: BTreeMap::from([(ADDRESS_B, 500)]),
            ..Default::default()
        },
    )
    .into();

    let (entries, _) = fixture.entries(&transfer);

    // In the order the proof's query lists its keys
    assert_eq!(
        entries,
        vec![
            StateEntry {
                key: StateKey::IdentityRevision {
                    identity_id: identity.id(),
                },
                state: EntryState::Value(StateValue::Revision(identity.revision())),
            },
            StateEntry {
                key: StateKey::AddressBalance { address: ADDRESS_B },
                state: EntryState::Absent,
            },
            StateEntry {
                key: StateKey::IdentityCreditBalance {
                    identity_id: identity.id(),
                },
                state: EntryState::Value(StateValue::Credits(identity.balance())),
            },
        ]
    );
}

#[test]
fn should_read_a_contract_as_its_stored_bytes_with_its_owners_balance_beside_it() {
    let fixture = Fixture::new();
    let owner = fixture.contract.owner_id();
    fixture
        .drive
        .grove
        .insert(
            balance_path_vec().as_slice(),
            owner.as_slice(),
            Element::new_sum_item(4321),
            None,
            None,
            &fixture.version.drive.grove_version,
        )
        .unwrap()
        .unwrap();
    let update: StateTransition =
        DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
            identity_contract_nonce: 1,
            data_contract: fixture.contract_in_transition_format(),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::default(),
        })
        .into();

    let (entries, owner_balance) = fixture.entries(&update);

    // The owner's balance is reported as such, and is not among the entries
    assert_eq!(owner_balance, Some(4321));
    let [StateEntry {
        key: StateKey::Other { .. },
        state: EntryState::Value(StateValue::RawBytes(bytes)),
    }] = entries.as_slice()
    else {
        panic!("expected the stored contract, got {entries:?}");
    };
    assert!(!bytes.is_empty());
}

#[test]
fn should_read_the_nullifiers_a_shielded_transfer_spends_as_absent_before_it() {
    let fixture = Fixture::new();
    let transfer = StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
        ShieldedTransferTransitionV0 {
            actions: vec![action(4), action(5)],
            value_balance: 0,
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
        },
    ));

    let (entries, _) = fixture.entries(&transfer);

    assert_eq!(
        entries,
        vec![
            StateEntry {
                key: StateKey::CreditPoolNullifier { nullifier: [4; 32] },
                state: EntryState::Absent,
            },
            StateEntry {
                key: StateKey::CreditPoolNullifier { nullifier: [5; 32] },
                state: EntryState::Absent,
            },
        ]
    );
}

#[test]
fn should_read_a_contract_that_keeps_history_as_its_latest_revision() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut contract =
        get_data_contract_fixture(None, 0, version.protocol_version).data_contract_owned();
    contract.config_mut().set_keeps_history(true);
    drive
        .apply_contract(&contract, BlockInfo::default(), true, None, None, version)
        .expect("expected to store the contract");
    let fixture = Fixture {
        drive,
        contract: Arc::new(contract),
        version,
    };
    let update: StateTransition =
        DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
            identity_contract_nonce: 1,
            data_contract: fixture.contract_in_transition_format(),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::default(),
        })
        .into();

    // Its proof names one key, `[0]` of the history subtree, which holds the latest contract,
    // not the revisions
    let (entries, _) = fixture.entries(&update);

    let [StateEntry {
        key: StateKey::Other { key, .. },
        state: EntryState::Value(StateValue::RawBytes(bytes)),
    }] = entries.as_slice()
    else {
        panic!("expected the latest revision of the contract, got {entries:?}");
    };
    assert_eq!(key, &vec![0]);
    assert!(!bytes.is_empty());
}

#[test]
fn should_refuse_a_proof_of_other_keys_than_the_state_transitions() {
    let fixture = Fixture::new();
    let transfer = |to: PlatformAddress| -> StateTransition {
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(ADDRESS_A, (1, 600))]),
            outputs: BTreeMap::from([(to, 600)]),
            ..Default::default()
        })
        .into()
    };
    // With no address stored, one proof shows the absence of any of them
    fixture.fund(ADDRESS_B, 1, 50);
    let proof = fixture.proof(&transfer(ADDRESS_B));

    // The proof holds another recipient's funds
    fixture
        .read(&transfer(PlatformAddress::P2pkh([53; 20])), &proof)
        .expect_err("a proof of other keys must be refused");
}

#[test]
fn should_not_read_entries_from_a_node_before_the_version_that_introduces_the_proof() {
    let fixture = Fixture::new();
    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let transfer: StateTransition =
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(ADDRESS_A, (1, 600))]),
            ..Default::default()
        })
        .into();
    let proof = fixture.proof(&transfer);

    assert!(!Drive::state_transition_prior_state_is_readable(&transfer, before).unwrap());
    assert!(Drive::verify_state_transition_prior_state_with_proof(
        &transfer,
        &BlockInfo::default(),
        &proof,
        &|_| panic!("no contract is looked up"),
        before,
        fixture.version,
    )
    .expect("expected no error")
    .is_none());
}

#[test]
fn should_read_the_state_before_a_restore_without_knowing_its_contract() {
    let fixture = Fixture::new();
    let (_, restore) = moderation_of(
        fixture.contract.id(),
        "restore document",
        ContractUserModerationAction::RestoreDocument {
            document_type_name: "niceDocument".to_string(),
            document: BinaryData::new(fixture.nice_document_bytes()),
        },
    );
    let proof = fixture.proof(&restore);

    // A client that verifies a restore with quorum keys alone knows no contract: the key of
    // the removal record is the id in the header of the document the restore carries
    let (_, outcome) = Drive::verify_state_transition_prior_state_with_proof(
        &restore,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(None),
        fixture.version,
        fixture.version,
    )
    .expect("expected the proof to verify without a contract")
    .expect("expected the restore to be read");

    let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result() else {
        panic!("expected entries");
    };
    // No record of the document's removal before it was removed
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].state, EntryState::Absent);
}

#[test]
fn should_read_the_state_before_a_moderation_of_a_document_whose_type_keeps_history() {
    let fixture = TokenFixture::new();
    let (_, delete) = moderation_of(
        fixture.contract.id(),
        "delete document",
        ContractUserModerationAction::DeleteDocument {
            document_type_name: "log".to_string(),
            document_id: OTHER,
            reason: Default::default(),
        },
    );
    assert!(Drive::state_transition_proof_has_fixed_keys(&delete, &fixture.version).unwrap());
    let proof = fixture.proof(&delete);

    let (_, outcome) = Drive::verify_state_transition_prior_state_with_proof(
        &delete,
        &BlockInfo::default(),
        &proof,
        &|id| Ok((*id == fixture.contract.id()).then(|| fixture.contract.clone())),
        &fixture.version,
        &fixture.version,
    )
    .expect("expected the proof to verify")
    .expect("expected the moderation to be read");

    let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result() else {
        panic!("expected entries");
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].state, EntryState::Absent);
}

#[test]
fn should_read_a_token_balance_a_pool_total_and_a_spent_nullifier() {
    let fixture = TokenFixture::new();
    let version = &fixture.version;
    let token_id = fixture.contract.token_id(0).expect("expected a token");
    let id = token_id.to_buffer();
    fixture.insert(
        token_balances_path_vec(id),
        OTHER.as_bytes(),
        Element::new_sum_item(17),
    );
    for operations in [
        fixture
            .drive
            .create_token_shielded_pool_trees_operations(id, true, &mut None, None, version)
            .expect("expected the pool operations"),
        Drive::update_token_pool_total_balance_op(id, 27, version).unwrap(),
        Drive::insert_token_pool_nullifiers(id, &[[9; 32]], version).unwrap(),
    ] {
        fixture
            .drive
            .apply_batch_low_level_drive_operations(
                None,
                None,
                operations,
                &mut vec![],
                &version.drive,
            )
            .expect("expected to store the pool");
    }
    let entries_of = |state_transition: StateTransition| {
        let proof = fixture.proof(&state_transition);
        let (_, outcome) = Drive::verify_state_transition_prior_state_with_proof(
            &state_transition,
            &BlockInfo::default(),
            &proof,
            &|_| panic!("a token's keys follow from its id"),
            version,
            version,
        )
        .expect("expected the proof to verify")
        .expect("expected the state transition to be read");
        let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result()
        else {
            panic!("expected entries");
        };
        entries
    };

    let unshield = StateTransition::TokenUnshieldWithShieldedFee(
        TokenUnshieldWithShieldedFeeTransition::V0(TokenUnshieldWithShieldedFeeTransitionV0 {
            data_contract_id: fixture.contract.id(),
            token_contract_position: 0,
            token_id,
            recipient_id: OTHER,
            amount: 1,
            token_actions: vec![action(11)],
            token_anchor: [0; 32],
            token_proof: vec![],
            token_binding_signature: [0; 64],
            fee_actions: vec![action(12)],
            fee_anchor: [0; 32],
            fee_proof: vec![],
            fee_binding_signature: [0; 64],
            credit_amount: 0,
        }),
    );
    assert_eq!(
        entries_of(unshield),
        vec![StateEntry {
            key: StateKey::TokenBalance {
                token_id,
                identity_id: OTHER,
            },
            state: EntryState::Value(StateValue::TokenAmount(17)),
        }]
    );

    let purchase = StateTransition::TokenPurchaseFromShieldedPool(
        TokenPurchaseFromShieldedPoolTransition::V0(TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id: fixture.contract.id(),
            token_contract_position: 0,
            token_id,
            token_count: 1,
            total_agreed_price: 1,
            token_actions: vec![action(13)],
            token_anchor: [0; 32],
            token_proof: vec![],
            token_binding_signature: [0; 64],
            fee_actions: vec![action(14)],
            fee_anchor: [0; 32],
            fee_proof: vec![],
            fee_binding_signature: [0; 64],
            credit_amount: 0,
        }),
    );
    assert_eq!(
        entries_of(purchase),
        vec![StateEntry {
            key: StateKey::TokenPoolState { token_id },
            state: EntryState::Value(StateValue::TokenAmount(27)),
        }]
    );

    let transfer = StateTransition::TokenShieldedTransferWithShieldedFee(
        TokenShieldedTransferWithShieldedFeeTransition::V0(
            TokenShieldedTransferWithShieldedFeeTransitionV0 {
                data_contract_id: fixture.contract.id(),
                token_contract_position: 0,
                token_id,
                token_actions: vec![action(9)],
                token_anchor: [0; 32],
                token_proof: vec![],
                token_binding_signature: [0; 64],
                fee_actions: vec![action(10)],
                fee_anchor: [0; 32],
                fee_proof: vec![],
                fee_binding_signature: [0; 64],
                credit_amount: 0,
            },
        ),
    );
    // A spent nullifier is present, with nothing stored under it
    assert_eq!(
        entries_of(transfer),
        vec![StateEntry {
            key: StateKey::TokenPoolNullifier {
                token_id,
                nullifier: [9; 32],
            },
            state: EntryState::Value(StateValue::RawBytes(vec![])),
        }]
    );
}

#[test]
fn should_refuse_a_value_of_another_shape_than_its_key_holds() {
    let fixture = Fixture::new();
    // What an address holds is stored as an item with a sum, never as a plain item
    fixture
        .drive
        .grove
        .insert(
            Drive::clear_addresses_path().as_slice(),
            ADDRESS_A.to_bytes().as_slice(),
            Element::new_item(vec![1, 2, 3]),
            None,
            None,
            &fixture.version.drive.grove_version,
        )
        .unwrap()
        .expect("expected to store the malformed entry");
    let transfer: StateTransition =
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(ADDRESS_A, (1, 600))]),
            ..Default::default()
        })
        .into();
    let proof = fixture.proof(&transfer);

    let error = fixture
        .read(&transfer, &proof)
        .expect_err("a value of another shape must be refused");

    assert!(
        matches!(error, Error::Proof(ProofError::IncorrectProof(_))),
        "{error}"
    );
}

#[test]
fn should_read_an_identity_as_absent_before_its_create() {
    let fixture = Fixture::new();
    let keys = new_identity_keys(fixture.version);
    let create =
        StateTransition::IdentityCreate(IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
            identity_id: OTHER,
            public_keys: keys.clone(),
            ..Default::default()
        }));

    let (entries, owner_balance) = fixture.entries(&create);

    // The balance, the revision and each key the create names: none of them yet
    assert_eq!(entries.len(), keys.len() + 2);
    assert!(entries
        .iter()
        .all(|entry| entry.state == EntryState::Absent));
    assert!(entries.contains(&StateEntry {
        key: StateKey::IdentityCreditBalance { identity_id: OTHER },
        state: EntryState::Absent,
    }));
    assert!(entries.contains(&StateEntry {
        key: StateKey::IdentityRevision { identity_id: OTHER },
        state: EntryState::Absent,
    }));
    // An identity that does not exist yet has no balance to report beside the entries
    assert_eq!(owner_balance, None);
}

#[test]
fn should_read_the_keys_an_identity_update_names_before_it() {
    let fixture = Fixture::new();
    let identity = Identity::random_identity(3, Some(34), fixture.version).unwrap();
    fixture
        .drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            fixture.version,
        )
        .expect("expected to store the identity");
    // The update adds key 5, which the identity does not hold yet, and disables key 1, which
    // it holds
    let mut added: IdentityPublicKeyInCreation = identity
        .public_keys()
        .get(&0)
        .expect("expected key 0")
        .into();
    added.set_id(5);
    let update =
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: identity.revision() + 1,
            add_public_keys: vec![added],
            disable_public_keys: vec![1],
            ..Default::default()
        }));

    let (entries, owner_balance) = fixture.entries(&update);

    // The owner's balance is reported beside the entries
    assert_eq!(owner_balance, Some(identity.balance()));
    assert_eq!(entries.len(), 3);
    assert!(entries.contains(&StateEntry {
        key: StateKey::IdentityRevision {
            identity_id: identity.id(),
        },
        state: EntryState::Value(StateValue::Revision(identity.revision())),
    }));
    let absent = entries
        .iter()
        .filter(|entry| entry.state == EntryState::Absent)
        .count();
    let stored = entries
        .iter()
        .filter(|entry| {
            matches!(
                (&entry.key, &entry.state),
                (
                    StateKey::Other { .. },
                    EntryState::Value(StateValue::RawBytes(_))
                )
            )
        })
        .count();
    // Key 5 is not there yet, and key 1 is, as the bytes the identity stores for it
    assert_eq!((absent, stored), (1, 1));
}

#[test]
fn should_not_read_an_identity_update_from_a_producer_that_proves_every_key() {
    let fixture = Fixture::new();
    let mut producer = fixture.version.clone();
    producer.drive.methods.prove.prove_state_transition = 1;
    let update =
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: OTHER,
            revision: 1,
            disable_public_keys: vec![1],
            ..Default::default()
        }));

    // Such a node proves no identity update before its block, and a proof said to be of
    // one is a range, whose keys cannot be listed
    assert!(!Drive::state_transition_proof_has_fixed_keys(&update, &producer).unwrap());
    assert!(Drive::verify_state_transition_prior_state_with_proof(
        &update,
        &BlockInfo::default(),
        &[],
        &|_| panic!("an identity update names no contract"),
        &producer,
        fixture.version,
    )
    .expect("expected no error")
    .is_none());
}
