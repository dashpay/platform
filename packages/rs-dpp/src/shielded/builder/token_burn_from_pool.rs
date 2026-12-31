use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::OrchardAddress;
use crate::balances::credits::TokenAmount;
use crate::group::{GroupStateTransitionInfo, GroupStateTransitionInfoStatus};
use crate::identity::signer::Signer;
use crate::identity::IdentityPublicKey;
use crate::prelude::{Identifier, IdentityNonce, UserFeeIncrease};
use crate::shielded::{token_burn_from_pool_extra_sighash_data, OrchardBundleParams};
use crate::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use crate::state_transition::batch_transition::BatchTransition;
use crate::state_transition::batch_transition::batched_transition::TokenTransition;
use crate::state_transition::batch_transition::token_base_transition::token_base_transition_accessors::TokenBaseTransitionAccessors;
use crate::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use crate::state_transition::batch_transition::token_burn_from_pool_transition::{
    TokenBurnFromPoolTransition, TokenBurnFromPoolTransitionV0,
};
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{
    check_pool_amount, check_value_balance, prove_and_sign_batch_bundles,
    require_split_token_batch, sign_split_batch, single_bundle, spend_change, token_base,
    unsigned_token_batch, UnprovenBundle,
};
use super::{
    build_spend_bundle, serialize_authorized_bundle, spend_builder, OrchardProver, SpendableNote,
};

/// Builds a `TokenBurnFromPool` batch transition: spends `spends` inside the token's shielded
/// pool, destroys `amount` and returns the remainder to `change_address`, then wraps the bundle
/// in a batch transition signed by `owner_id`, who must be authorized to burn and pays the fee
/// in credits. The token id, owner id and amount are bound into the Orchard sighash.
///
/// A group action burn is proven once, by the proposer
/// (`GroupStateTransitionInfoProposer`): the group action pins the digest of the actions and
/// the sighash binds the proposer, so every other signer submits the proposer's bundle unchanged
/// through `new_token_burn_from_pool_transition` with `GroupStateTransitionInfoOtherSigner`.
/// Asking this builder for a fresh bundle on behalf of another signer is refused, since consensus
/// would reject it as a modification of the group action.
#[allow(clippy::too_many_arguments)]
pub async fn build_token_burn_from_pool_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    token_id: Identifier,
    owner_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: u16,
    spends: Vec<SpendableNote>,
    amount: TokenAmount,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    memo: [u8; 36],
    public_note: Option<String>,
    using_group_info: Option<GroupStateTransitionInfoStatus>,
    identity_public_key: &IdentityPublicKey,
    identity_contract_nonce: IdentityNonce,
    user_fee_increase: UserFeeIncrease,
    signer: &S,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "token burn from pool amount must be greater than zero".to_string(),
        ));
    }
    if amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token burn from pool amount {} exceeds maximum allowed value {}",
            amount,
            i64::MAX as u64
        )));
    }
    if matches!(
        using_group_info,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(_))
    ) {
        return Err(ProtocolError::ShieldedBuildError(
            "a group action burn from pool is proven once by the proposer; another signer submits the proposer's bundle unchanged instead of building its own".to_string(),
        ));
    }

    let total_spent: u64 = spends
        .iter()
        .try_fold(0u64, |total, spend| {
            total.checked_add(spend.note.value().inner())
        })
        .ok_or_else(|| {
            ProtocolError::ShieldedBuildError("total spendable value overflows u64".to_string())
        })?;
    if amount > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token burn from pool amount {} exceeds total spendable value {}",
            amount, total_spent
        )));
    }
    let change_amount = total_spent - amount;

    let extra_sighash_data = token_burn_from_pool_extra_sighash_data(
        &token_id.to_buffer(),
        &owner_id.to_buffer(),
        amount,
        platform_version,
    )?;

    let bundle = build_spend_bundle(
        spends,
        change_address,
        change_amount,
        memo,
        fvk,
        ask,
        anchor,
        prover,
        &extra_sighash_data,
    )?;
    let sb = serialize_authorized_bundle(&bundle);

    if sb.value_balance != amount as i64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token burn from pool bundle value balance {} does not equal the amount {}",
            sb.value_balance, amount
        )));
    }

    BatchTransition::new_token_burn_from_pool_transition(
        token_id,
        owner_id,
        data_contract_id,
        token_contract_position,
        amount,
        OrchardBundleParams {
            actions: sb.actions,
            anchor: sb.anchor,
            proof: sb.proof,
            binding_signature: sb.binding_signature,
        },
        public_note,
        using_group_info,
        identity_public_key,
        identity_contract_nonce,
        user_fee_increase,
        signer,
        platform_version,
        None,
    )
    .await
}

/// Builds the split form of a `TokenBurnFromPool` batch transition: the transaction and its
/// witness. The bundle, the outputs and the checks are those of
/// [`build_token_burn_from_pool_transition`].
///
/// Without group information the bundle signs the split sighash of its slot, which binds
/// through the signed part the token, the owner, the nonce and the amount. A group proposal
/// (`GroupStateTransitionInfoProposer`) states the split-form action id, computed from the
/// bundle commitment ([`TokenBurnFromPoolTransition::calculate_split_action_id`]), and its
/// bundle signs the group sighash ([`split_group_bundle_sighash`]), which is known once the
/// bundle is proved and holds nothing of the proposer's batch but the action id. The bundle is
/// signed once: every other signer sends it unchanged with
/// [`build_split_token_burn_from_pool_group_confirmation`]. Asking this builder for a fresh
/// bundle on behalf of another signer is refused. The identity key signs its slot message last.
/// The split form must be available at `platform_version`; that is checked before proving.
///
/// [`split_group_bundle_sighash`]: crate::shielded::split_group_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub async fn build_split_token_burn_from_pool_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    token_id: Identifier,
    owner_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: u16,
    spends: Vec<SpendableNote>,
    amount: TokenAmount,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    memo: [u8; 36],
    public_note: Option<String>,
    using_group_info: Option<GroupStateTransitionInfoStatus>,
    identity_public_key: &IdentityPublicKey,
    identity_contract_nonce: IdentityNonce,
    user_fee_increase: UserFeeIncrease,
    signer: &S,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_token_batch(platform_version)?;
    check_pool_amount("token burn from pool amount", amount)?;
    let group_contract_position = match using_group_info {
        None => None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(position)) => {
            Some(position)
        }
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(_)) => {
            return Err(ProtocolError::ShieldedBuildError(
                "a group action burn from pool is proven once by the proposer; another signer confirms it with the proposer's bundle instead of building its own".to_string(),
            ));
        }
    };
    let change_amount = spend_change("token burn from pool amount", &spends, amount)?;
    // The unproved bundle is not `Send`; it ends with this block, before the signer is
    // awaited, so the future stays `Send`.
    let transition = {
        let builder = spend_builder(spends, change_address, change_amount, memo, fvk, anchor)?;
        let bundle = UnprovenBundle::build(builder, std::slice::from_ref(ask))?;
        check_value_balance("token burn from pool", &bundle, amount as i64)?;
        let commitment = bundle.commitment();
        prove_and_sign_batch_bundles(
            vec![bundle],
            prover,
            |bundles| {
                let sb = single_bundle(bundles)?;
                let mut transition =
                    TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
                        base: token_base(
                            token_id,
                            data_contract_id,
                            token_contract_position,
                            identity_contract_nonce,
                            None,
                        ),
                        amount,
                        actions: sb.actions,
                        anchor: sb.anchor,
                        proof: sb.proof,
                        binding_signature: sb.binding_signature,
                        public_note: public_note.clone(),
                    });
                if let Some(group_contract_position) = group_contract_position {
                    // The action id and the group sighash take the commitment from the content.
                    if transition.split_bundle_digest()? != commitment {
                        return Err(ProtocolError::ShieldedBuildError(
                            "the bundle digest of the content differs from the Orchard commitment"
                                .to_string(),
                        ));
                    }
                    let action_id = transition.calculate_split_action_id(owner_id)?;
                    transition
                        .base_mut()
                        .set_using_group_info(Some(GroupStateTransitionInfo {
                            group_contract_position,
                            action_id,
                            action_is_proposer: true,
                        }));
                }
                unsigned_token_batch(
                    owner_id,
                    TokenTransition::BurnFromPool(transition),
                    user_fee_increase,
                    platform_version,
                )
            },
            identity_public_key,
            platform_version,
        )?
    };
    sign_split_batch(
        transition,
        None,
        identity_public_key,
        signer,
        platform_version,
    )
    .await
}

/// Builds the split form of another signer's confirmation of a `TokenBurnFromPool` group action
/// proposed in the split form: the batch of `owner_id`, with its own nonce and signing key,
/// carrying the proposer's bundle unchanged. `proposer_bundle` is the bundle of the proposal
/// with its proof and its signatures, and `group_info` names the action (`action_id`, from the
/// proposal) and is not the proposer's.
///
/// The bundle signatures sign the group sighash, which holds nothing of this batch but the
/// action id, so the proposer's signatures verify here as they are; only the identity key signs,
/// over this batch's slot zero message. Nothing is proved or signed for the bundle. The caller is
/// expected to have checked that the action was proposed in the split form
/// ([`TokenBurnFromPoolTransition::group_bundle_digests`]) and to have verified the bundle it
/// was given. The split form must be available at `platform_version`.
#[allow(clippy::too_many_arguments)]
pub async fn build_split_token_burn_from_pool_group_confirmation<S: Signer<IdentityPublicKey>>(
    token_id: Identifier,
    owner_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: u16,
    amount: TokenAmount,
    proposer_bundle: OrchardBundleParams,
    group_info: GroupStateTransitionInfo,
    identity_public_key: &IdentityPublicKey,
    identity_contract_nonce: IdentityNonce,
    user_fee_increase: UserFeeIncrease,
    signer: &S,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_token_batch(platform_version)?;
    check_pool_amount("token burn from pool amount", amount)?;
    if group_info.action_is_proposer {
        return Err(ProtocolError::ShieldedBuildError(
            "a confirmation names the proposer's action and is not the proposal".to_string(),
        ));
    }
    let OrchardBundleParams {
        actions,
        anchor,
        proof,
        binding_signature,
    } = proposer_bundle;
    let transition = TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
        base: token_base(
            token_id,
            data_contract_id,
            token_contract_position,
            identity_contract_nonce,
            Some(group_info),
        ),
        amount,
        actions,
        anchor,
        proof,
        binding_signature,
        public_note: None,
    });
    sign_split_batch(
        unsigned_token_batch(
            owner_id,
            TokenTransition::BurnFromPool(transition),
            user_fee_increase,
            platform_version,
        )?,
        None,
        identity_public_key,
        signer,
        platform_version,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group::GroupStateTransitionInfo;
    use crate::shielded::builder::test_helpers::{
        test_identity_key, test_orchard_address, test_spendable_note, DummyIdentitySigner,
        TestProver,
    };
    use grovedb_commitment_tree::SpendingKey;

    #[tokio::test]
    async fn rejects_amount_above_spendable_value() {
        let sk = SpendingKey::from_bytes([42u8; 32]).expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);
        let key = test_identity_key();
        let err = build_token_burn_from_pool_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            Identifier::from([3u8; 32]),
            0,
            vec![test_spendable_note(100)],
            1_000,
            &test_orchard_address(),
            &fvk,
            &ask,
            Anchor::empty_tree(),
            [0u8; 36],
            None,
            None,
            &key,
            1,
            0,
            &DummyIdentitySigner,
            &TestProver,
            PlatformVersion::latest(),
        )
        .await
        .expect_err("overspend must be rejected")
        .to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn rejects_a_fresh_bundle_for_another_group_signer() {
        let sk = SpendingKey::from_bytes([42u8; 32]).expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);
        let key = test_identity_key();
        let err = build_token_burn_from_pool_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            Identifier::from([3u8; 32]),
            0,
            vec![test_spendable_note(1_000)],
            100,
            &test_orchard_address(),
            &fvk,
            &ask,
            Anchor::empty_tree(),
            [0u8; 36],
            None,
            Some(
                GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                    GroupStateTransitionInfo {
                        group_contract_position: 0,
                        action_id: Identifier::from([4u8; 32]),
                        action_is_proposer: false,
                    },
                ),
            ),
            &key,
            1,
            0,
            &DummyIdentitySigner,
            &TestProver,
            PlatformVersion::latest(),
        )
        .await
        .expect_err("another signer must reuse the proposer's bundle")
        .to_string();
        assert!(
            err.contains("proven once by the proposer"),
            "unexpected error: {err}"
        );
    }
}
