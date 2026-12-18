use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{
    Anchor, Builder, BundleType, DashMemo, FullViewingKey, NoteValue, PaymentAddress, Scope,
    SpendAuthorizingKey,
};

use crate::address_funds::OrchardAddress;
use crate::fee::Credits;
use crate::shielded::compute_minimum_shielded_fee;
use crate::state_transition::shielded_transfer_transition::methods::ShieldedTransferTransitionMethodsV0;
use crate::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{prove_and_sign_split, single_bundle, UnprovenBundle};
use super::{prove_and_sign_bundle, serialize_authorized_bundle, OrchardProver, SpendableNote};

/// Builds a ShieldedTransfer state transition (shielded pool -> shielded pool).
///
/// Spends existing notes and creates a new note for the recipient. The shielded
/// fee is deducted from the spent notes. Any remaining change is returned to
/// the `change_address`.
///
/// Both real outputs are encrypted with the sender's External-scope OVK
/// (derived from `fvk`), so the sender can recover its own send history
/// (recipient, value, memo) from chain data via OVK recovery.
///
/// # Parameters
/// - `spends` - Notes to spend with their Merkle paths
/// - `recipient` - Orchard address to receive the transferred note
/// - `transfer_amount` - Amount to transfer to the recipient
/// - `change_address` - Orchard address for change output (if any)
/// - `fvk` - Full viewing key for spend authorization
/// - `ask` - Spend authorizing key for RedPallas signatures
/// - `anchor` - Sinsemilla root of the note commitment tree (Orchard Anchor)
/// - `prover` - Orchard prover (holds the Halo 2 proving key)
/// - `memo` - 36-byte structured memo for the recipient (4-byte type tag + 32-byte payload)
/// - `platform_version` - Protocol version
///
/// The transfer's value balance must equal the flat fee plus the archive
/// charge. Returns the built transition and that fee in credits.
#[allow(clippy::too_many_arguments)]
pub fn build_shielded_transfer_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    recipient: &OrchardAddress,
    transfer_amount: u64,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let (builder, quote) = transfer_builder(
        spends,
        recipient,
        transfer_amount,
        change_address,
        fvk,
        anchor,
        memo,
        StateTransitionForm::Legacy,
        platform_version,
    )?;

    // ShieldedTransfer has no extra_data in sighash
    let bundle = prove_and_sign_bundle(builder, prover, std::slice::from_ref(ask), &[])?;
    let sb = serialize_authorized_bundle(&bundle);

    // value_balance = fee (the amount leaving the shielded pool as fee)
    let state_transition = ShieldedTransferTransition::try_from_bundle(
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

/// Builds the split form of a ShieldedTransfer: the transaction and its witness, with the
/// bundle signed over its split sighash ([`split_bundle_sighash`] of bundle index 0). The
/// parameters, the outputs and the fee are those of [`build_shielded_transfer_transition`].
/// Returns the pair together with the fee that was applied. The split form must be available at
/// `platform_version`; that is checked before proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_shielded_transfer_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    recipient: &OrchardAddress,
    transfer_amount: u64,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let (builder, quote) = transfer_builder(
        spends,
        recipient,
        transfer_amount,
        change_address,
        fvk,
        anchor,
        memo,
        StateTransitionForm::Split,
        platform_version,
    )?;
    let bundle = UnprovenBundle::build(builder, std::slice::from_ref(ask))?;
    let raw = prove_and_sign_split(
        vec![bundle],
        prover,
        |bundles| {
            let sb = single_bundle(bundles)?;
            ShieldedTransferTransition::try_from_bundle(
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

/// The Orchard builder of a shielded transfer and its fee: spends `spends`, pays
/// `transfer_amount` to `recipient` and returns the change, after the fee, to `change_address`.
#[allow(clippy::too_many_arguments)]
fn transfer_builder(
    spends: Vec<SpendableNote>,
    recipient: &OrchardAddress,
    transfer_amount: u64,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    anchor: Anchor,
    memo: [u8; 36],
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<(Builder<DashMemo>, Quote), ProtocolError> {
    let total_spent = spends
        .iter()
        .try_fold(0u64, |total, s| total.checked_add(s.note.value().inner()))
        .ok_or(ProtocolError::Overflow("shielded notes total"))?;

    // Conservative action count: at least (spends, 2) since we always have
    // a recipient output and likely a change output.
    let num_actions = spends.len().max(2);
    // The fee is fixed at the minimum: a transfer's `value_balance` IS the fee and consensus
    // pins it to exactly this amount (overpayment buys nothing and would leak a distinguishing
    // fee fingerprint that breaks shielded uniformity).
    let fee = compute_minimum_shielded_fee(num_actions, platform_version)?;

    let quote = PoolSpend::Transfer.quote(
        num_actions,
        fee,
        SpendAmount::Net(0),
        form,
        platform_version,
    )?;
    let fee = quote.fee;
    let required = transfer_amount.checked_add(fee).ok_or_else(|| {
        ProtocolError::ShieldedBuildError("fee + transfer_amount overflows u64".to_string())
    })?;
    if required > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "transfer amount {} + fee {} = {} exceeds total spendable value {}",
            transfer_amount, fee, required, total_spent
        )));
    }

    let change_amount = total_spent - required;

    let recipient_payment = PaymentAddress::from(recipient);

    let mut builder = Builder::<DashMemo>::new(BundleType::DEFAULT, anchor);

    for spend in spends {
        builder
            .add_spend(fvk.clone(), spend.note, spend.merkle_path)
            .map_err(|e| {
                ProtocolError::ShieldedBuildError(format!("failed to add spend: {:?}", e))
            })?;
    }

    // Both real outputs carry an `out_ciphertext` encrypted under the sender's
    // External-scope OVK (the Zcash outgoing-transaction-history convention),
    // so the sender can recover its own send history — recipient, value, memo —
    // from chain data alone. Without it, the outgoing cipher key is random and
    // the sent note is unrecoverable by anyone, including the sender.
    let sender_ovk = fvk.to_ovk(Scope::External);

    // Primary output to recipient
    builder
        .add_output(
            Some(sender_ovk.clone()),
            recipient_payment,
            NoteValue::from_raw(transfer_amount),
            memo,
        )
        .map_err(|e| ProtocolError::ShieldedBuildError(format!("failed to add output: {:?}", e)))?;

    // Change output (if any)
    if change_amount > 0 {
        let change_payment = PaymentAddress::from(change_address);
        builder
            .add_output(
                Some(sender_ovk),
                change_payment,
                NoteValue::from_raw(change_amount),
                [0u8; 36],
            )
            .map_err(|e| {
                ProtocolError::ShieldedBuildError(format!("failed to add change output: {:?}", e))
            })?;
    }

    Ok((builder, quote))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::builder::test_helpers::{
        test_orchard_address, test_spendable_note, TestProver,
    };

    #[test]
    fn test_shielded_transfer_insufficient_funds() {
        let platform_version = PlatformVersion::latest();
        let recipient = test_orchard_address();
        let change_address = test_orchard_address();

        // Note with only 100 credits
        let note = test_spendable_note(100);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_shielded_transfer_transition(
            spends,
            &recipient,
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
    // Extra coverage — error/overflow branches
    // --------------------------------------------------------------

    #[test]
    fn test_shielded_transfer_fee_plus_amount_overflow_errors() {
        // transfer_amount + fee overflows u64 → dedicated error branch.
        let platform_version = PlatformVersion::latest();
        let recipient = test_orchard_address();
        let change_address = test_orchard_address();

        let note = test_spendable_note(u64::MAX);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        // transfer_amount = u64::MAX so amount + the (internally-computed) minimum fee
        // overflows u64, hitting the checked_add error branch.
        let result = build_shielded_transfer_transition(
            spends,
            &recipient,
            u64::MAX,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );

        assert!(result.is_err(), "overflow case should error");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("fee + transfer_amount overflows u64"),
            "expected checked_add overflow branch, got: {}",
            err
        );
    }

    #[test]
    fn test_shielded_transfer_zero_spends_total_is_zero_errors() {
        // Empty spends → total_spent = 0. Any non-zero transfer will fail
        // with "exceeds total spendable value". This exercises the
        // `num_actions = max(0, 2) = 2` branch.
        let platform_version = PlatformVersion::latest();
        let recipient = test_orchard_address();
        let change_address = test_orchard_address();

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_shielded_transfer_transition(
            vec![],
            &recipient,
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
    fn test_shielded_transfer_uses_min_fee() {
        // The fee is always the minimum. Verify that a note *exactly* equal to
        // `transfer_amount + min_fee` proceeds past the "exceeds total" check (it then
        // fails later in add_spend due to anchor mismatch).
        let platform_version = PlatformVersion::latest();
        let recipient = test_orchard_address();
        let change_address = test_orchard_address();

        let min_fee = crate::shielded::compute_minimum_shielded_fee(2, platform_version)
            .expect("fee computation should not overflow");
        let transfer_amount = 10u64;
        let fee = PoolSpend::Transfer
            .quote(
                2,
                min_fee,
                SpendAmount::Net(0),
                StateTransitionForm::Legacy,
                platform_version,
            )
            .unwrap()
            .fee;
        let note = test_spendable_note(transfer_amount + fee);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_shielded_transfer_transition(
            spends,
            &recipient,
            transfer_amount,
            &change_address,
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            platform_version,
        );

        // With a valid fee/amount relationship, the builder proceeds past
        // the amount checks and hits the add_spend AnchorMismatch.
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
