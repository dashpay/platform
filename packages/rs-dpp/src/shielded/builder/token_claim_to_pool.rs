use grovedb_commitment_tree::OutgoingViewingKey;

use crate::address_funds::OrchardAddress;
use crate::balances::credits::TokenAmount;
use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use crate::identity::signer::Signer;
use crate::identity::IdentityPublicKey;
use crate::prelude::{Identifier, IdentityNonce, UserFeeIncrease};
use crate::shielded::{
    token_pool_output_only_extra_sighash_data, OrchardBundleParams, TokenClaimToPoolBundle,
};
use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use crate::state_transition::batch_transition::batched_transition::TokenTransition;
use crate::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use crate::state_transition::batch_transition::token_claim_to_pool_transition::{
    TokenClaimToPoolTransition, TokenClaimToPoolTransitionV1,
};
use crate::state_transition::batch_transition::BatchTransition;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{
    check_pool_amount, check_value_balance, prove_and_sign_batch_bundles,
    require_split_token_batch, sign_split_batch, single_bundle, token_base, unsigned_token_batch,
    UnprovenBundle,
};
use super::{
    build_output_only_bundle, output_only_bundle_builder, serialize_authorized_bundle,
    OrchardProver,
};

/// Builds a `TokenClaimToPool` batch transition: proves an outputs-only Orchard bundle creating
/// `amount` of the token as a note for `recipient` inside the token's shielded pool, then wraps
/// it in a batch transition signed by `owner_id`, the claimant, who pays the fee in credits.
///
/// `amount` must be exactly what consensus will pay out: the next pre-programmed release, or for
/// a perpetual distribution the rewards from the last claim up to `claim_up_to` (a cycle-aligned
/// moment in the distribution's own unit, not after the current interval). A mismatch is a paid
/// failure, so the client should compute the amount from the same state it read the moment from.
#[allow(clippy::too_many_arguments)]
pub async fn build_token_claim_to_pool_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    token_id: Identifier,
    owner_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: u16,
    recipient: &OrchardAddress,
    amount: TokenAmount,
    distribution_type: TokenDistributionType,
    claim_up_to: Option<u64>,
    memo: [u8; 36],
    sender_ovk: Option<OutgoingViewingKey>,
    public_note: Option<String>,
    identity_public_key: &IdentityPublicKey,
    identity_contract_nonce: IdentityNonce,
    user_fee_increase: UserFeeIncrease,
    signer: &S,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "token claim to pool amount must be greater than zero".to_string(),
        ));
    }
    if amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token claim to pool amount {} exceeds maximum allowed value {}",
            amount,
            i64::MAX as u64
        )));
    }
    if distribution_type == TokenDistributionType::Perpetual && claim_up_to.is_none() {
        return Err(ProtocolError::ShieldedBuildError(
            "a perpetual claim into the pool must name the moment it claims up to".to_string(),
        ));
    }

    let signed_amount = match platform_version
        .dpp
        .state_transition_serialization_versions
        .token_claim_to_pool_state_transition
        .default_current_version
    {
        0 => None,
        1 => Some(amount),
        version => {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "build_token_claim_to_pool_transition".to_string(),
                known_versions: vec![0, 1],
                received: version,
            });
        }
    };

    let extra_sighash_data = token_pool_output_only_extra_sighash_data(
        TokenTransitionActionType::ClaimToPool,
        token_id.as_bytes(),
        owner_id.as_bytes(),
        platform_version,
    )?;
    let bundle = build_output_only_bundle(
        recipient,
        amount,
        memo,
        sender_ovk,
        0,
        &extra_sighash_data,
        prover,
    )?;
    let sb = serialize_authorized_bundle(&bundle);

    if sb.value_balance != -(amount as i64) {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token claim to pool amount bundle value balance {} does not equal -{}",
            sb.value_balance, amount
        )));
    }

    BatchTransition::new_token_claim_to_pool_transition(
        token_id,
        owner_id,
        data_contract_id,
        token_contract_position,
        distribution_type,
        claim_up_to,
        TokenClaimToPoolBundle {
            amount: signed_amount,
            bundle: OrchardBundleParams {
                actions: sb.actions,
                anchor: sb.anchor,
                proof: sb.proof,
                binding_signature: sb.binding_signature,
            },
        },
        public_note,
        identity_public_key,
        identity_contract_nonce,
        user_fee_increase,
        signer,
        platform_version,
        None,
    )
    .await
}

/// Builds the split form of a `TokenClaimToPool` batch transition: the transaction and its
/// witness. The bundle, the outputs and the checks are those of
/// [`build_token_claim_to_pool_transition`]. A claim in the split form is version 1, which
/// states the amount its bundle creates; version 0 has no split form, and a protocol version
/// whose claims are built at version 0 is refused. The bundle signs the split sighash of its
/// slot, which binds through the signed part the token, the claimant, the nonce, the
/// distribution, the moment claimed up to and the amount; the identity key signs its slot
/// message. The split form must be available at `platform_version`; that is checked before
/// proving.
#[allow(clippy::too_many_arguments)]
pub async fn build_split_token_claim_to_pool_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    token_id: Identifier,
    owner_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: u16,
    recipient: &OrchardAddress,
    amount: TokenAmount,
    distribution_type: TokenDistributionType,
    claim_up_to: Option<u64>,
    memo: [u8; 36],
    sender_ovk: Option<OutgoingViewingKey>,
    public_note: Option<String>,
    identity_public_key: &IdentityPublicKey,
    identity_contract_nonce: IdentityNonce,
    user_fee_increase: UserFeeIncrease,
    signer: &S,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_token_batch(platform_version)?;
    check_pool_amount("token claim to pool amount", amount)?;
    if distribution_type == TokenDistributionType::Perpetual && claim_up_to.is_none() {
        return Err(ProtocolError::ShieldedBuildError(
            "a perpetual claim into the pool must name the moment it claims up to".to_string(),
        ));
    }
    match platform_version
        .dpp
        .state_transition_serialization_versions
        .token_claim_to_pool_state_transition
        .default_current_version
    {
        1 => {}
        0 => {
            return Err(ProtocolError::ShieldedBuildError(
                "a claim to pool in the split form is version 1, which this protocol version does not build".to_string(),
            ));
        }
        version => {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "build_split_token_claim_to_pool_transition".to_string(),
                known_versions: vec![1],
                received: version,
            });
        }
    }
    // The unproved bundle is not `Send`; it ends with this block, before the signer is
    // awaited, so the future stays `Send`.
    let transition = {
        let builder = output_only_bundle_builder(recipient, amount, memo, sender_ovk, 0)?;
        let bundle = UnprovenBundle::build(builder, &[])?;
        check_value_balance("token claim to pool", &bundle, -(amount as i64))?;
        prove_and_sign_batch_bundles(
            vec![bundle],
            prover,
            |bundles| {
                let sb = single_bundle(bundles)?;
                unsigned_token_batch(
                    owner_id,
                    TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(
                        TokenClaimToPoolTransitionV1 {
                            base: token_base(
                                token_id,
                                data_contract_id,
                                token_contract_position,
                                identity_contract_nonce,
                                None,
                            ),
                            distribution_type,
                            claim_up_to,
                            amount,
                            actions: sb.actions,
                            anchor: sb.anchor,
                            proof: sb.proof,
                            binding_signature: sb.binding_signature,
                            public_note: public_note.clone(),
                        },
                    )),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::builder::test_helpers::{
        test_identity_key, test_orchard_address, DummyIdentitySigner, TestProver,
    };
    use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
    use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
    use crate::state_transition::batch_transition::TokenClaimToPoolTransition;

    const AMOUNT: TokenAmount = 100;

    async fn build_claim(
        claim_up_to: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let key = test_identity_key();
        build_token_claim_to_pool_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            Identifier::from([3u8; 32]),
            0,
            &test_orchard_address(),
            AMOUNT,
            TokenDistributionType::Perpetual,
            claim_up_to,
            [0u8; 36],
            None,
            None,
            &key,
            1,
            0,
            &DummyIdentitySigner,
            &TestProver,
            platform_version,
        )
        .await
    }

    fn claim_from(transition: &StateTransition) -> &TokenClaimToPoolTransition {
        let StateTransition::Batch(batch) = transition else {
            panic!("expected a batch transition");
        };
        let Some(BatchedTransitionRef::Token(TokenTransition::ClaimToPool(claim))) =
            batch.transitions_iter().next()
        else {
            panic!("expected a token claim to pool");
        };
        claim
    }

    #[tokio::test]
    async fn should_build_v0_regardless_of_protocol_number_when_the_table_selects_v0() {
        let v15 = PlatformVersion::get(15).expect("protocol version 15");
        let mut high_protocol = v15.clone();
        high_protocol.protocol_version = 1 << 30;

        for platform_version in [v15, &high_protocol] {
            let transition = build_claim(Some(42), platform_version)
                .await
                .expect("claim");
            assert!(
                matches!(claim_from(&transition), TokenClaimToPoolTransition::V0(_)),
                "expected V0 at protocol version {}",
                platform_version.protocol_version
            );
        }
    }

    #[tokio::test]
    async fn should_build_v1_with_the_proved_amount() {
        let transition = build_claim(Some(42), PlatformVersion::latest())
            .await
            .expect("claim");
        let TokenClaimToPoolTransition::V1(claim) = claim_from(&transition) else {
            panic!("expected a version 1 claim");
        };
        assert_eq!(claim.amount, AMOUNT);
    }

    #[tokio::test]
    async fn should_reject_an_unknown_claim_version() {
        let mut version = PlatformVersion::latest().clone();
        version
            .dpp
            .state_transition_serialization_versions
            .token_claim_to_pool_state_transition
            .default_current_version = 99;
        assert!(matches!(
            build_claim(Some(42), &version).await,
            Err(ProtocolError::UnknownVersionMismatch { method, known_versions, received: 99 })
                if method == "build_token_claim_to_pool_transition" && known_versions == [0, 1]
        ));
    }

    #[tokio::test]
    async fn perpetual_claim_needs_a_moment() {
        let err = build_claim(None, PlatformVersion::latest())
            .await
            .expect_err("perpetual claim without a moment must be rejected")
            .to_string();
        assert!(err.contains("claims up to"), "unexpected error: {err}");
    }
}
