use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::OrchardAddress;
use crate::balances::credits::TokenAmount;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, SecurityLevel};
use crate::prelude::{Identifier, UserFeeIncrease};
use crate::shielded::document_token_payment_extra_sighash_data;
use crate::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use crate::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use crate::state_transition::split_form::RawStateTransition;
use crate::tokens::token_payment_info::methods::v0::TokenPaymentInfoMethodsV0;
use crate::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use crate::tokens::token_payment_info::v1::{TokenPaymentInfoV1, TokenShieldedPayment};
use crate::tokens::token_payment_info::TokenPaymentInfo;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{
    check_pool_amount, check_value_balance, prove_and_sign_batch_bundles, sign_split_batch,
    single_bundle, spend_change, UnprovenBundle,
};
use super::{
    build_spend_bundle, serialize_authorized_bundle, spend_builder, OrchardProver, SpendableNote,
};

/// Builds the shielded payment of a document action whose token cost is `amount`: spends
/// `spends` from the token's shielded pool, returns the remainder to `change_address` as a
/// new note and binds the token id, the batch owner, the document's contract and id and the
/// amount into the Orchard sighash. Put the result into a `TokenPaymentInfo::V1` on the
/// document transition's base; the identity signing the batch still pays the credit fee.
///
/// For document creation, `document_id` must be the final ID derived from the creation
/// nonce. Call `Document::set_id_for_creation` before building this payment; a document
/// factory's placeholder ID is replaced when the create transition is built.
///
/// `value_balance == amount` exactly; the pool pays the cost, nothing is carved for fees.
#[allow(clippy::too_many_arguments)]
pub fn build_document_shielded_token_payment<P: OrchardProver>(
    token_id: Identifier,
    owner_id: Identifier,
    data_contract_id: Identifier,
    document_id: Identifier,
    spends: Vec<SpendableNote>,
    amount: TokenAmount,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    memo: [u8; 36],
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<TokenShieldedPayment, ProtocolError> {
    if amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "document token payment amount must be greater than zero".to_string(),
        ));
    }
    if amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "document token payment amount {} exceeds maximum allowed value {}",
            amount,
            i64::MAX as u64
        )));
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
            "document token payment amount {} exceeds total spendable value {}",
            amount, total_spent
        )));
    }
    let change_amount = total_spent - amount;

    let extra_sighash_data = document_token_payment_extra_sighash_data(
        &token_id.to_buffer(),
        &owner_id.to_buffer(),
        &data_contract_id.to_buffer(),
        &document_id.to_buffer(),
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
            "document token payment bundle value balance {} does not equal the amount {}",
            sb.value_balance, amount
        )));
    }

    Ok(TokenShieldedPayment {
        amount,
        actions: sb.actions,
        anchor: sb.anchor,
        proof: sb.proof,
        binding_signature: sb.binding_signature,
    })
}

/// Builds the split form of a batch holding one document transition whose token cost is paid
/// from the token's shielded pool: the transaction and its witness. The bundle, the outputs and
/// the checks are those of [`build_document_shielded_token_payment`].
///
/// `document_transition` is the document action, with a base of version 1 or 2 (version 0 has
/// no token payment); its own token payment, if any, is replaced. The payment is
/// `TokenPaymentInfo::V1` of `payment_info` and the built bundle of `amount`, which must lie in
/// the payment's minimum and maximum token cost. The bundle signs
/// the split sighash of its slot, which binds through the signed part the owner, the document
/// action with its contract, id and nonce, the payment terms and the amount; the identity key
/// signs its slot message and must meet `document_security_level`, the security level the
/// document type requires. The batch has the version `platform_version` builds. The split form
/// must be available at `platform_version`; that is checked before proving.
#[allow(clippy::too_many_arguments)]
pub async fn build_split_document_shielded_token_payment_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    owner_id: Identifier,
    document_transition: DocumentTransition,
    payment_info: TokenPaymentInfoV0,
    spends: Vec<SpendableNote>,
    amount: TokenAmount,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    memo: [u8; 36],
    document_security_level: SecurityLevel,
    identity_public_key: &IdentityPublicKey,
    user_fee_increase: UserFeeIncrease,
    signer: &S,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    check_pool_amount("document token payment amount", amount)?;
    if !TokenPaymentInfo::V0(payment_info).is_valid_for_required_cost(amount) {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "document token payment amount {amount} is outside the payment's accepted token cost range"
        )));
    }
    if matches!(document_transition.base(), DocumentBaseTransition::V0(_)) {
        return Err(ProtocolError::ShieldedBuildError(
            "a document transition with a base of version 0 carries no token payment".to_string(),
        ));
    }
    let batch_version = platform_version
        .dpp
        .state_transition_serialization_versions
        .batch_state_transition
        .default_current_version;
    if batch_version > 1 {
        return Err(ProtocolError::UnknownVersionMismatch {
            method: "build_split_document_shielded_token_payment_transition".to_string(),
            known_versions: vec![0, 1],
            received: batch_version,
        });
    }
    let change_amount = spend_change("document token payment amount", &spends, amount)?;
    // The unproved bundle is not `Send`; it ends with this block, before the signer is
    // awaited, so the future stays `Send`.
    let transition = {
        let builder = spend_builder(spends, change_address, change_amount, memo, fvk, anchor)?;
        let bundle = UnprovenBundle::build(builder, std::slice::from_ref(ask))?;
        check_value_balance("document token payment", &bundle, amount as i64)?;
        prove_and_sign_batch_bundles(
            vec![bundle],
            prover,
            |bundles| {
                let sb = single_bundle(bundles)?;
                let mut document_transition = document_transition.clone();
                document_transition
                    .base_mut()
                    .set_token_payment_info(TokenPaymentInfo::V1(TokenPaymentInfoV1::from_v0(
                        payment_info,
                        TokenShieldedPayment {
                            amount,
                            actions: sb.actions,
                            anchor: sb.anchor,
                            proof: sb.proof,
                            binding_signature: sb.binding_signature,
                        },
                    )));
                let batch: BatchTransition = if batch_version == 0 {
                    BatchTransitionV0 {
                        owner_id,
                        transitions: vec![document_transition],
                        user_fee_increase,
                        signature_public_key_id: 0,
                        signature: Default::default(),
                    }
                    .into()
                } else {
                    BatchTransitionV1 {
                        owner_id,
                        transitions: vec![BatchedTransition::Document(document_transition)],
                        user_fee_increase,
                        signature_public_key_id: 0,
                        signature: Default::default(),
                    }
                    .into()
                };
                Ok(batch.into())
            },
            identity_public_key,
            platform_version,
        )?
    };
    sign_split_batch(
        transition,
        Some(document_security_level),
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
        test_orchard_address, test_spendable_note, TestProver,
    };
    use grovedb_commitment_tree::SpendingKey;

    fn keys() -> (FullViewingKey, SpendAuthorizingKey) {
        let sk = SpendingKey::from_bytes([42u8; 32]).expect("valid spending key bytes");
        (FullViewingKey::from(&sk), SpendAuthorizingKey::from(&sk))
    }

    #[test]
    fn rejects_amount_above_spendable_value() {
        let (fvk, ask) = keys();
        let err = build_document_shielded_token_payment(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            Identifier::from([3u8; 32]),
            Identifier::from([4u8; 32]),
            vec![test_spendable_note(100)],
            1_000,
            &test_orchard_address(),
            &fvk,
            &ask,
            Anchor::empty_tree(),
            [0u8; 36],
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("overspend must be rejected")
        .to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_zero_amount() {
        let (fvk, ask) = keys();
        let err = build_document_shielded_token_payment(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            Identifier::from([3u8; 32]),
            Identifier::from([4u8; 32]),
            vec![test_spendable_note(100)],
            0,
            &test_orchard_address(),
            &fvk,
            &ask,
            Anchor::empty_tree(),
            [0u8; 36],
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("zero amount must be rejected")
        .to_string();
        assert!(err.contains("greater than zero"), "unexpected error: {err}");
    }
}
