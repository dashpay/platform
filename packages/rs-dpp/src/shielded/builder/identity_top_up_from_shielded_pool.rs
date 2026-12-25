use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::OrchardAddress;
use crate::fee::Credits;
use crate::shielded::{
    compute_shielded_identity_top_up_fee, identity_top_up_from_shielded_extra_sighash_data,
};
use crate::state_transition::identity_top_up_from_shielded_pool_transition::methods::IdentityTopUpFromShieldedPoolTransitionMethodsV0;
use crate::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

use super::split_form::{prove_and_sign_split, single_bundle, UnprovenBundle};
use super::{
    build_spend_bundle, serialize_authorized_bundle, spend_builder, OrchardProver, SpendableNote,
};

/// Top up an identity by the requested net amount, returning any change to
/// `change_address`. With `SpendAmount::Gross` the entire selected value leaves
/// the pool. The returned fee includes both the flat and archive charges.
#[allow(clippy::too_many_arguments)]
pub fn build_identity_top_up_from_shielded_pool_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    identity_id: Identifier,
    top_up_amount: impl Into<SpendAmount>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let (quote, required, change_amount) = top_up_amounts(
        &spends,
        top_up_amount.into(),
        StateTransitionForm::Legacy,
        platform_version,
    )?;

    let extra_sighash_data = identity_top_up_from_shielded_extra_sighash_data(
        &identity_id.to_buffer(),
        required,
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

    let state_transition = IdentityTopUpFromShieldedPoolTransition::try_from_bundle(
        identity_id,
        sb.actions,
        sb.value_balance as u64,
        sb.anchor,
        sb.proof,
        sb.binding_signature,
        platform_version,
    )?;
    quote.verify_legacy(&state_transition)?;
    Ok((state_transition, quote.fee))
}

/// Builds the split form of an `IdentityTopUpFromShieldedPool`: the transaction and its
/// witness, with the bundle signed over its split sighash ([`split_bundle_sighash`] of bundle
/// index 0), which binds the identity and the top up amount through the signed part. The
/// parameters, the outputs and the fee are those of
/// [`build_identity_top_up_from_shielded_pool_transition`]. Returns the pair together with the
/// fee used. The split form must be available at `platform_version`; that is checked before
/// proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_identity_top_up_from_shielded_pool_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    identity_id: Identifier,
    top_up_amount: impl Into<SpendAmount>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let (quote, _, change_amount) = top_up_amounts(
        &spends,
        top_up_amount.into(),
        StateTransitionForm::Split,
        platform_version,
    )?;
    let builder = spend_builder(spends, change_address, change_amount, memo, fvk, anchor)?;
    let bundle = UnprovenBundle::build(builder, std::slice::from_ref(ask))?;
    let raw = prove_and_sign_split(
        vec![bundle],
        prover,
        |bundles| {
            let sb = single_bundle(bundles)?;
            IdentityTopUpFromShieldedPoolTransition::try_from_bundle(
                identity_id,
                sb.actions,
                sb.value_balance as u64,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                platform_version,
            )
        },
        platform_version,
    )?;
    quote.verify_split(&raw, platform_version)?;
    Ok((raw, quote.fee))
}

/// Checks a top up of `top_up_amount` paid from `spends`, and returns its fee, the value that
/// leaves the pool (amount plus fee) and the change.
fn top_up_amounts(
    spends: &[SpendableNote],
    request: SpendAmount,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<(Quote, u64, u64), ProtocolError> {
    let top_up_amount = match request {
        SpendAmount::Net(x) | SpendAmount::Gross(x) => x,
    };
    if top_up_amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "top up amount {} exceeds maximum allowed value {}",
            top_up_amount,
            i64::MAX as u64
        )));
    }

    let total_spent = spends
        .iter()
        .try_fold(0u64, |total, s| total.checked_add(s.note.value().inner()))
        .ok_or(ProtocolError::Overflow("shielded notes total"))?;

    let num_actions = spends.len().max(2);
    let fee = compute_shielded_identity_top_up_fee(num_actions, platform_version)?;

    if matches!(request, SpendAmount::Gross(value) if value != total_spent) {
        return Err(ProtocolError::ShieldedBuildError(
            "whole-note gross must equal the selected notes".into(),
        ));
    }
    let quote = PoolSpend::TopUp.quote(num_actions, fee, request, form, platform_version)?;
    let fee = quote.fee;
    let required = quote.gross;
    if required < fee {
        return Err(ProtocolError::ShieldedBuildError(
            "pool amount below fee".into(),
        ));
    }
    if required > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "top up amount {} + fee {} = {} exceeds total spendable value {}",
            top_up_amount, fee, required, total_spent
        )));
    }

    let change_amount = total_spent - required;

    Ok((quote, required, change_amount))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::builder::test_helpers::{
        test_orchard_address, test_spendable_note, TestProver,
    };

    #[test]
    fn test_identity_top_up_insufficient_funds() {
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();
        let spends = vec![test_spendable_note(100)];
        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_identity_top_up_from_shielded_pool_transition(
            spends,
            Identifier::from([1u8; 32]),
            1_000_000,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );
        let err = result
            .expect_err("must fail on insufficient funds")
            .to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {err}"
        );
    }
}
