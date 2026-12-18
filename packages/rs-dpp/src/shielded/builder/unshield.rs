use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::{OrchardAddress, PlatformAddress};
use crate::fee::Credits;
use crate::shielded::compute_shielded_unshield_fee;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::unshield_transition::methods::UnshieldTransitionMethodsV0;
use crate::state_transition::unshield_transition::UnshieldTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{prove_and_sign_split, single_bundle, UnprovenBundle};
use super::{
    build_spend_bundle, serialize_authorized_bundle, spend_builder, OrchardProver, SpendableNote,
};

/// Refuses an unshield to `output_address` at `platform_version` when that version does not
/// have the address type. The fee of an unshield is the fee of the version it is built at, and
/// its signature commits to the gross amount, not to the fee, so one to an address type a
/// version lacks could only be included at a later version, whose fee may be higher, and the
/// recipient would get the difference less. [`build_unshield_transition`] runs it first; a
/// wallet runs it before it reserves notes or reads an anchor for the unshield, so it reports
/// the address rather than a later failure.
///
/// # Errors
/// `ShieldedBuildError` naming the address type and the first protocol version that has it.
pub fn check_unshield_output_address(
    output_address: &PlatformAddress,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    if output_address.initial_protocol_version() > platform_version.protocol_version {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "the output address is a {} address, which protocol version {} does not have: build the unshield at protocol version {} or later",
            output_address.type_name(),
            platform_version.protocol_version,
            output_address.initial_protocol_version()
        )));
    }
    Ok(())
}

/// Builds an Unshield state transition (shielded pool -> platform address).
///
/// Spends existing notes and sends part of the value to a transparent platform
/// address. The shielded fee is deducted from the spent notes. Any remaining
/// value is returned to the shielded `change_address`; the change note is
/// encrypted with the sender's External-scope OVK (derived from `fvk`) so the
/// wallet can recover it — including the structured memo — via OVK recovery.
///
/// # Parameters
/// - `spends` - Notes to spend with their Merkle paths
/// - `output_address` - Platform address to receive the unshielded funds
/// - `unshield_amount` - Amount to unshield to the platform address
/// - `change_address` - Orchard address for change output
/// - `fvk` - Full viewing key for spend authorization
/// - `ask` - Spend authorizing key for RedPallas signatures
/// - `anchor` - Sinsemilla root of the note commitment tree (Orchard Anchor)
/// - `prover` - Orchard prover (holds the Halo 2 proving key)
/// - `memo` - 36-byte structured memo for the change output (4-byte type tag + 32-byte payload)
/// - `platform_version` - Protocol version
///
/// A credit amount requests a net payment. With `SpendAmount::Gross` the entire
/// selected value leaves the pool and the fee is carved from it. The returned
/// fee includes the flat charge and the archive cost of the encoded transition.
#[allow(clippy::too_many_arguments)]
pub fn build_unshield_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    output_address: PlatformAddress,
    unshield_amount: impl Into<SpendAmount>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let (quote, required, change_amount) = unshield_amounts(
        &spends,
        &output_address,
        unshield_amount.into(),
        StateTransitionForm::Legacy,
        platform_version,
    )?;

    // Bind the transparent fields (output_address, unshielding_amount == required) into the
    // Orchard sighash. Shared with the consensus verifier in shielded_proof.rs so the signed
    // and verified bytes cannot diverge.
    let extra_sighash_data = crate::shielded::unshield_extra_sighash_data(
        &output_address.to_bytes(),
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

    let state_transition = UnshieldTransition::try_from_bundle(
        output_address,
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

/// Builds the split form of an Unshield: the transaction and its witness, with the bundle
/// signed over its split sighash ([`split_bundle_sighash`] of bundle index 0), which binds the
/// output address and the unshielding amount through the signed part. The parameters, the
/// outputs and the fee are those of [`build_unshield_transition`]. Returns the pair together
/// with the fee that was applied. The split form must be available at `platform_version`; that
/// is checked before proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_unshield_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    output_address: PlatformAddress,
    unshield_amount: impl Into<SpendAmount>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let (quote, _, change_amount) = unshield_amounts(
        &spends,
        &output_address,
        unshield_amount.into(),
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
            UnshieldTransition::try_from_bundle(
                output_address,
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

/// Checks an unshield of `unshield_amount` to `output_address` paid from `spends`, and returns
/// its fee, the value that leaves the pool (amount plus fee) and the change.
fn unshield_amounts(
    spends: &[SpendableNote],
    output_address: &PlatformAddress,
    request: SpendAmount,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<(Quote, u64, u64), ProtocolError> {
    let unshield_amount = match request {
        SpendAmount::Net(x) | SpendAmount::Gross(x) => x,
    };
    if unshield_amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "unshield amount {} exceeds maximum allowed value {}",
            unshield_amount,
            i64::MAX as u64
        )));
    }

    check_unshield_output_address(output_address, platform_version)?;

    let total_spent = spends
        .iter()
        .try_fold(0u64, |total, s| total.checked_add(s.note.value().inner()))
        .ok_or(ProtocolError::Overflow("shielded notes total"))?;

    // Orchard's BundleType::DEFAULT pads every bundle to a 2-action minimum
    // (MIN_ACTIONS), so even a single-spend unshield is serialized and proven with 2
    // actions. Price the fee against that same floor (matching shielded_transfer);
    // otherwise consensus recomputes min_fee from the on-wire actions.len() == 2 and
    // rejects an honest single-spend unshield with InsufficientShieldedFeeError.
    let num_actions = spends.len().max(2);
    let fee = compute_shielded_unshield_fee(num_actions, platform_version)?;

    if matches!(request, SpendAmount::Gross(value) if value != total_spent) {
        return Err(ProtocolError::ShieldedBuildError(
            "whole-note gross must equal the selected notes".into(),
        ));
    }
    let quote = PoolSpend::Unshield(*output_address).quote(
        num_actions,
        fee,
        request,
        form,
        platform_version,
    )?;
    let fee = quote.fee;
    let required = quote.gross;
    if required < fee {
        return Err(ProtocolError::ShieldedBuildError(
            "pool amount below fee".into(),
        ));
    }
    if required > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "unshield amount {} + fee {} = {} exceeds total spendable value {}",
            unshield_amount, fee, required, total_spent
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
    fn test_unshield_insufficient_funds() {
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();
        let output_address = PlatformAddress::P2pkh([1u8; 20]);

        let note = test_spendable_note(100);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_unshield_transition(
            spends,
            output_address,
            1_000_000,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );

        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {}",
            err
        );
    }

    // --------------------------------------------------------------
    // Extra coverage — bounds / overflow / empty-spends branches
    // --------------------------------------------------------------

    #[test]
    fn test_unshield_amount_exceeds_i64_max_errors() {
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();
        let output_address = PlatformAddress::P2pkh([1u8; 20]);

        let note = test_spendable_note(u64::MAX);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_unshield_transition(
            spends,
            output_address,
            (i64::MAX as u64) + 1, // overflow the i64 cap
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("exceeds maximum allowed value"),
            "unexpected error: {}",
            err
        );
    }

    /// An unshield built at protocol version 15 is priced with the fee of 15, which a later
    /// version may raise, and its signature does not commit to the fee. One to a `P2pqkh`
    /// address could only be included from protocol version 16, so it is not built at 15.
    #[test]
    fn should_not_build_an_unshield_to_an_address_type_its_protocol_version_lacks() {
        let platform_version = PlatformVersion::get(15).expect("protocol version 15 exists");
        let change_address = test_orchard_address();
        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_unshield_transition(
            vec![test_spendable_note(10_000_000_000)],
            PlatformAddress::P2pqkh([1u8; 32]),
            1_000_000_000,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );
        let err = result
            .expect_err("protocol version 15 has no P2pqkh addresses")
            .to_string();
        assert!(err.contains("protocol version 15 does not have"), "{err}");
    }

    #[test]
    fn test_unshield_amount_exceeds_spendable_with_default_fee() {
        // unshield_amount + default_min_fee > total_spent should surface
        // the "exceeds total spendable value" branch.
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();
        let output_address = PlatformAddress::P2pkh([1u8; 20]);

        let note = test_spendable_note(5_000);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_unshield_transition(
            spends,
            output_address,
            6_000, // more than the note's 5_000
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_unshield_zero_spends_errors() {
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();
        let output_address = PlatformAddress::P2pkh([1u8; 20]);

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_unshield_transition(
            vec![],
            output_address,
            1,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_unshield_fee_default_sufficient_value_reaches_add_spend() {
        // When fee=None and total_spent exactly covers (amount + min_fee),
        // we bypass all amount checks and hit the downstream add_spend
        // AnchorMismatch. This exercises the default-fee branch.
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();
        let output_address = PlatformAddress::P2pkh([1u8; 20]);

        let min_fee = crate::shielded::compute_shielded_unshield_fee(2, platform_version)
            .expect("fee computation should not overflow");
        let unshield_amount = 42u64;
        let fee = PoolSpend::Unshield(output_address)
            .quote(
                2,
                min_fee,
                SpendAmount::Net(unshield_amount),
                StateTransitionForm::Legacy,
                platform_version,
            )
            .unwrap()
            .fee;
        let note = test_spendable_note(unshield_amount + fee);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_unshield_transition(
            spends,
            output_address,
            unshield_amount,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("failed to add spend")
                || err_msg.contains("anchor")
                || err_msg.contains("AnchorMismatch"),
            "expected downstream add_spend error, got: {}",
            err_msg
        );
    }
}
