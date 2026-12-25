use super::{
    checks::{latest, sdk},
    shielded::actions,
};
use crate::platform::transition::validation::structure::structure_refusal;
use dpp::state_transition::{
    batch_transition::{
        batched_transition::{BatchedTransition, TokenTransition},
        token_base_transition::{
            token_base_transition_accessors::TokenBaseTransitionAccessors,
            v0::{v0_methods::TokenBaseTransitionV0Methods, TokenBaseTransitionV0},
            TokenBaseTransition,
        },
        token_config_update_transition::TokenConfigUpdateTransitionV0,
        token_mint_to_pool_transition::{TokenMintToPoolTransition, TokenMintToPoolTransitionV0},
        BatchTransition, BatchTransitionV1,
    },
    split_form::StateTransitionForm,
    StateTransition,
};
use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem,
    group::GroupStateTransitionInfo,
    prelude::Identifier,
    tokens::calculate_token_id,
    version::PlatformVersion,
};
const OWNER: Identifier = Identifier::new([8; 32]);
fn base() -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: 1,
        token_contract_position: 0,
        data_contract_id: Identifier::new([3; 32]),
        token_id: Identifier::new(calculate_token_id(&[3; 32], 0)),
        using_group_info: None,
    })
}

fn batch(token: TokenTransition) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions: vec![BatchedTransition::Token(token)],
        ..Default::default()
    }))
}

#[tokio::test]
async fn should_refuse_a_perpetual_distribution_change_the_node_reports_as_unsupported() {
    let transition = batch(TokenTransition::ConfigUpdate(
        TokenConfigUpdateTransitionV0 {
            base: base(),
            update_token_configuration_item: TokenConfigurationChangeItem::PerpetualDistribution(
                None,
            ),
            public_note: None,
        }
        .into(),
    ));
    let error = sdk(latest(), latest())
        .ensure_valid_state_transition(&transition, None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::UnsupportedFeatureError(_)
            ))
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_accept_a_split_group_mint_proposal() {
    let sdk = sdk(latest(), latest());
    let mut mint = TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
        base: base(),
        amount: 1000,
        actions: actions(),
        anchor: [7; 32],
        proof: vec![7; 4992],
        ..Default::default()
    });
    let action_id = mint.calculate_split_action_id(OWNER).unwrap();
    mint.base_mut()
        .set_using_group_info(Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id,
            action_is_proposer: true,
        }));
    let transition = batch(TokenTransition::MintToPool(mint));
    assert!(structure_refusal(
        &transition,
        StateTransitionForm::Legacy,
        None,
        sdk.version()
    )
    .is_some());
    sdk.ensure_valid_state_transition(&transition, None)
        .await
        .unwrap();
    sdk.ensure_sendable(&transition, StateTransitionForm::Split, None, None)
        .await
        .unwrap();
}

/// A pool amount out of range leaves the split bundle with no digest. The node answers that
/// with the mint's own structure refusal, so the split form is not left unjudged.
#[test]
fn should_refuse_a_split_group_mint_whose_bundle_has_no_digest() {
    let mut mint = TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
        base: base(),
        amount: u64::MAX,
        actions: actions(),
        anchor: [7; 32],
        proof: vec![7; 4992],
        ..Default::default()
    });
    mint.base_mut()
        .set_using_group_info(Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: Identifier::new([1; 32]),
            action_is_proposer: true,
        }));
    assert!(mint.split_bundle_digest().is_err());
    let refusal = structure_refusal(
        &batch(TokenTransition::MintToPool(mint)),
        StateTransitionForm::Split,
        None,
        PlatformVersion::latest(),
    )
    .and_then(|error| error.consensus_error().cloned());
    assert!(
        matches!(refusal, Some(ConsensusError::BasicError(_))),
        "{refusal:?}"
    );
}
