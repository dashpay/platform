use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::OrchardAddress;
use crate::consensus::ConsensusError;
use crate::fee::Credits;
use crate::identity::core_script::CoreScript;
use crate::shielded::compute_shielded_withdrawal_fee;
use crate::state_transition::identity_credit_withdrawal_transition::methods::check_withdrawal_output_script_kind;
use crate::state_transition::shielded_withdrawal_transition::methods::ShieldedWithdrawalTransitionMethodsV0;
use crate::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::StateTransition;
use crate::withdrawal::{preflight_shielded_withdrawal, Pooling};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{prove_and_sign_split, single_bundle, UnprovenBundle};
use super::{
    build_spend_bundle, serialize_authorized_bundle, spend_builder, OrchardProver, SpendableNote,
};

/// Builds a ShieldedWithdrawal state transition (shielded pool -> core L1 address).
///
/// Spends existing notes and withdraws value to a core chain script output.
/// The shielded fee is deducted from the spent notes. Any remaining value is
/// returned to the shielded `change_address`; the change note is encrypted
/// with the sender's External-scope OVK (derived from `fvk`) so the wallet
/// can recover it — including the structured memo — via OVK recovery.
///
/// # Parameters
/// - `spends` - Notes to spend with their Merkle paths
/// - `withdrawal_amount` - Amount to withdraw to the core chain
/// - `output_script` - Core chain script to receive the funds
/// - `core_fee_per_byte` - Core chain fee rate
/// - `pooling` - Withdrawal pooling strategy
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
pub fn build_shielded_withdrawal_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    withdrawal_amount: impl Into<SpendAmount>,
    output_script: CoreScript,
    core_fee_per_byte: u32,
    pooling: Pooling,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let (quote, required, change_amount) = withdrawal_amounts(
        &spends,
        withdrawal_amount.into(),
        PoolSpend::Withdrawal {
            script: &output_script,
            rate: core_fee_per_byte,
            pooling,
        },
        StateTransitionForm::Legacy,
        platform_version,
    )?;

    // Bind every Core-facing withdrawal field into the Orchard sighash (output_script,
    // unshielding_amount == required, core_fee_per_byte, pooling) so the binding signature
    // authorizes them. Shared with the consensus verifier in shielded_proof.rs.
    let extra_sighash_data = crate::shielded::shielded_withdrawal_extra_sighash_data(
        output_script.as_bytes(),
        required,
        core_fee_per_byte,
        pooling,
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

    let state_transition = ShieldedWithdrawalTransition::try_from_bundle(
        sb.actions,
        sb.value_balance as u64,
        sb.anchor,
        sb.proof,
        sb.binding_signature,
        core_fee_per_byte,
        pooling,
        output_script,
        platform_version,
    )?;
    quote.verify_legacy(&state_transition)?;
    Ok((state_transition, quote.fee))
}

/// Builds the split form of a ShieldedWithdrawal: the transaction and its witness, with the
/// bundle signed over its split sighash ([`split_bundle_sighash`] of bundle index 0), which
/// binds the output script, the unshielding amount, the core fee rate and the pooling through
/// the signed part. The parameters, the outputs and the fee are those of
/// [`build_shielded_withdrawal_transition`]. Returns the pair together with the fee that was
/// applied. The split form must be available at `platform_version`; that is checked before
/// proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_shielded_withdrawal_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    withdrawal_amount: impl Into<SpendAmount>,
    output_script: CoreScript,
    core_fee_per_byte: u32,
    pooling: Pooling,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    memo: [u8; 36],
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let (quote, _, change_amount) = withdrawal_amounts(
        &spends,
        withdrawal_amount.into(),
        PoolSpend::Withdrawal {
            script: &output_script,
            rate: core_fee_per_byte,
            pooling,
        },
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
            ShieldedWithdrawalTransition::try_from_bundle(
                sb.actions,
                sb.value_balance as u64,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                core_fee_per_byte,
                pooling,
                output_script.clone(),
                platform_version,
            )
        },
        platform_version,
    )?;
    quote.verify_split(&raw, platform_version)?;
    Ok((raw, quote.fee))
}

/// Checks a withdrawal of `withdrawal_amount` paid from `spends`, and returns its fee, the
/// value that leaves the pool (amount plus fee) and the change.
fn withdrawal_amounts(
    spends: &[SpendableNote],
    request: SpendAmount,
    spend: PoolSpend<'_>,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<(Quote, u64, u64), ProtocolError> {
    if let PoolSpend::Withdrawal { script, .. } = &spend {
        check_withdrawal_output_script_kind(script).map_err(ConsensusError::from)?;
    }
    let withdrawal_amount = match request {
        SpendAmount::Net(x) | SpendAmount::Gross(x) => x,
    };
    if withdrawal_amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "withdrawal amount {} exceeds maximum allowed value {}",
            withdrawal_amount,
            i64::MAX as u64
        )));
    }

    let total_spent = spends
        .iter()
        .try_fold(0u64, |total, s| total.checked_add(s.note.value().inner()))
        .ok_or(ProtocolError::Overflow("shielded notes total"))?;

    // Orchard's BundleType::DEFAULT pads every bundle to a 2-action minimum
    // (MIN_ACTIONS), so even a single-spend withdrawal is serialized and proven with 2
    // actions. Price the fee against that same floor (matching shielded_transfer);
    // otherwise consensus recomputes min_fee from the on-wire actions.len() == 2 and
    // rejects an honest single-spend withdrawal with InsufficientShieldedFeeError (or,
    // post-fee, WithdrawalBelowMinAmountError).
    let num_actions = spends.len().max(2);
    let fee = compute_shielded_withdrawal_fee(num_actions, platform_version)?;

    if matches!(request, SpendAmount::Gross(value) if value != total_spent) {
        return Err(ProtocolError::ShieldedBuildError(
            "whole-note gross must equal the selected notes".into(),
        ));
    }
    let quote = spend.quote(num_actions, fee, request, form, platform_version)?;
    let fee = quote.fee;
    let required = quote.gross;
    if required < fee {
        return Err(ProtocolError::ShieldedBuildError(
            "pool amount below fee".into(),
        ));
    }
    if platform_version.dpp.methods.archive_fee.is_some()
        || matches!(request, SpendAmount::Gross(_))
    {
        if let PoolSpend::Withdrawal { rate, .. } = spend {
            preflight_shielded_withdrawal(required - fee, rate, platform_version)
                .map_err(|e| ProtocolError::ShieldedBuildError(e.to_string()))?;
        }
    }
    if required > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "withdrawal amount {} + fee {} = {} exceeds total spendable value {}",
            withdrawal_amount, fee, required, total_spent
        )));
    }

    let change_amount = total_spent - required;

    Ok((quote, required, change_amount))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::shielded::builder::test_helpers::{
        test_orchard_address, test_spendable_note, TestProver,
    };
    use dashcore::{ScriptBuf, ScriptMerkleRoot};

    #[test]
    fn test_shielded_withdrawal_insufficient_funds() {
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();

        let note = test_spendable_note(100);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_shielded_withdrawal_transition(
            spends,
            2_000_000,
            CoreScript::new_p2pkh([1u8; 20]),
            1,
            Pooling::Never,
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
    fn should_refuse_a_script_no_withdrawal_pays_before_proving() {
        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        let script = CoreScript::new(ScriptBuf::new_p2mr(&ScriptMerkleRoot::from_byte_array(
            [7; 32],
        )));

        let error = build_shielded_withdrawal_transition(
            vec![test_spendable_note(u32::MAX as u64)],
            2_000_000,
            script,
            1,
            Pooling::Never,
            &test_orchard_address(),
            &fvk,
            &SpendAuthorizingKey::from(&sk),
            Anchor::empty_tree(),
            &TestProver,
            [0u8; 36],
            PlatformVersion::latest(),
        )
        .expect_err("no withdrawal pays a post-quantum output");

        assert!(matches!(
            error,
            ProtocolError::ConsensusError(error)
                if matches!(
                    *error,
                    ConsensusError::BasicError(
                        BasicError::InvalidCreditWithdrawalTransitionOutputScriptError(_)
                    )
                )
        ));
    }

    // --------------------------------------------------------------
    // Extra coverage — upper-bound / overflow / default branches
    // --------------------------------------------------------------

    #[test]
    fn test_shielded_withdrawal_amount_exceeds_i64_max_errors() {
        // `withdrawal_amount > i64::MAX as u64` is the first check and has
        // its own error branch.
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();

        let note = test_spendable_note(u64::MAX);
        let spends = vec![note];

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_shielded_withdrawal_transition(
            spends,
            (i64::MAX as u64) + 1, // exceeds the i64 limit
            CoreScript::new_p2pkh([1u8; 20]),
            1,
            Pooling::Never,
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

    #[test]
    fn test_shielded_withdrawal_zero_spends_errors() {
        // Empty spends vec → total_spent = 0 and num_actions = 2 (max floor).
        let platform_version = PlatformVersion::latest();
        let change_address = test_orchard_address();

        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32]).expect("valid sk");
        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);

        let result = build_shielded_withdrawal_transition(
            vec![],
            2_000_000,
            CoreScript::new_p2pkh([1u8; 20]),
            1,
            Pooling::Never,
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
}
