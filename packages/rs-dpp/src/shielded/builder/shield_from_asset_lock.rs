#[cfg(feature = "core_key_wallet")]
use dashcore::OutPoint;

use crate::address_funds::{OrchardAddress, PlatformAddress};
#[cfg(feature = "core_key_wallet")]
use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use crate::prelude::AssetLockProof;
use crate::shielded::shield_from_asset_lock_extra_sighash_data;
use crate::state_transition::shield_from_asset_lock_transition::methods::ShieldFromAssetLockTransitionMethodsV0;
use crate::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use crate::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::split_form::{
    require_split_form, split_signed_part, RawStateTransition,
};
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{
    check_pool_amount, check_value_balance, prove_and_sign_bundles, single_bundle, UnprovenBundle,
};
use super::{
    build_output_only_bundle, output_only_bundle_builder, serialize_authorized_bundle,
    serialized_envelope_bytes, shielded_bundle_action_count, OrchardProver, SerializedBundle,
};
#[cfg(feature = "core_key_wallet")]
use super::{prove_bundle_with, SignBundleFn};

/// A `ShieldFromAssetLock` Orchard bundle, proved for a locked outpoint but not yet wrapped into
/// a transition. Proved by [`Self::prove`]; wrapped any number of times by
/// [`Self::build_transition_with_signer`].
///
/// The bundle's sighash binds the locked outpoint (see
/// [`shield_from_asset_lock_extra_sighash_data`]), not the proof that presents it, so the Halo 2
/// proof can be made before the InstantSend lock arrives and reused under a ChainLock proof of the
/// same outpoint. Only the outer ECDSA signature covers the asset-lock proof.
///
/// Each assembly re-signs the bundle with fresh randomness, so a resubmission never repeats a
/// rejected transition's hash (Tenderdash caches those and drops repeats). To allow that, the value
/// holds the bundle's signing secrets, with which its holder could re-bind the proof to another
/// asset lock and fund the same note twice: keep it in memory, and drop it once the transition has
/// landed or been abandoned.
#[cfg(feature = "core_key_wallet")]
pub struct ProvedShieldFromAssetLockBundle {
    /// Signs the proved bundle (see `prove_bundle_with`). The proved-but-unsigned bundle type is
    /// not re-exported by `grovedb-commitment-tree`, so it lives inside this closure.
    sign: Box<SignBundleFn>,
    /// The outpoint the bundle was proved for. Checked on its own, because at versions that bind
    /// nothing the sighash would accept a proof of any outpoint.
    asset_lock_out_point: OutPoint,
    /// The asset-lock binding the sighash committed to; empty at versions that bind nothing.
    extra_sighash_data: Vec<u8>,
}

#[cfg(feature = "core_key_wallet")]
impl ProvedShieldFromAssetLockBundle {
    /// Proves the outputs-only bundle of a `ShieldFromAssetLock` that the asset lock at
    /// `asset_lock_out_point` will fund: the CPU-heavy half (seconds of Halo 2 proving) of
    /// [`build_shield_from_asset_lock_transition_with_signer`], whose parameters it shares. It does
    /// no I/O and no signing, so it can run on a blocking thread while the lock's InstantSend lock
    /// is awaited.
    #[allow(clippy::too_many_arguments)]
    pub fn prove<P: OrchardProver>(
        recipient: &OrchardAddress,
        shield_amount: u64,
        asset_lock_out_point: OutPoint,
        prover: &P,
        memo: [u8; 36],
        sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
        dummy_outputs: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        // The binding depends on the locked outpoint alone, never on the proof kind or the
        // chain-lock height, so a chain proof of the outpoint stands in for the proof that does
        // not exist yet. Assembly re-derives the binding from the real proof.
        let lock_placeholder = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 0,
            out_point: asset_lock_out_point,
        });
        let extra_sighash_data =
            shield_from_asset_lock_extra_sighash_data(&lock_placeholder, platform_version)?;
        let builder =
            output_only_bundle_builder(recipient, shield_amount, memo, sender_ovk, dummy_outputs)?;
        let bound = extra_sighash_data.clone();
        let sign = prove_bundle_with(builder, prover, move |_| Ok(bound))?;
        Ok(Self {
            sign,
            asset_lock_out_point,
            extra_sighash_data,
        })
    }

    /// Whether [`Self::build_transition_with_signer`] accepts `asset_lock_proof` at
    /// `platform_version`: a proof of the outpoint the bundle was proved for, under a version
    /// that binds the same asset-lock data into the sighash as the proving version did.
    pub fn is_bound_to(
        &self,
        asset_lock_proof: &AssetLockProof,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        Ok(
            asset_lock_proof.out_point() == Some(self.asset_lock_out_point)
                && shield_from_asset_lock_extra_sighash_data(asset_lock_proof, platform_version)?
                    == self.extra_sighash_data,
        )
    }

    /// Wraps the proved bundle into a `ShieldFromAssetLock` transition funded by
    /// `asset_lock_proof`: signs the bundle afresh and has `asset_lock_signer` produce the outer
    /// ECDSA signature. Does not consume the proved bundle, so a rejected transition can be
    /// re-assembled, with a new asset-lock proof or the same one, without proving again.
    ///
    /// Errors when `asset_lock_proof` is for another outpoint, even at versions whose sighash
    /// binds nothing (one proved bundle around two locks would fund the same note twice), and,
    /// rather than produce a transition consensus would reject, when `platform_version` binds
    /// differently from the version the bundle was proved at.
    pub async fn build_transition_with_signer<AS>(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        surplus_output: Option<PlatformAddress>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError>
    where
        AS: ::key_wallet::signer::Signer,
    {
        if !self.is_bound_to(&asset_lock_proof, platform_version)? {
            return Err(ProtocolError::ShieldedBuildError(
                "shield_from_asset_lock: the asset lock proof does not match the binding the \
                 bundle was proved with (different outpoint or protocol version)"
                    .to_string(),
            ));
        }
        let sb = serialize_authorized_bundle(&(self.sign)(&[])?);
        let value_balance = pool_inflow(&sb)?;

        ShieldFromAssetLockTransition::try_from_asset_lock_with_bundle_and_signer(
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            sb.actions,
            value_balance,
            sb.anchor,
            sb.proof,
            sb.binding_signature,
            surplus_output,
            platform_version,
        )
        .await
    }
}

/// The asset-lock proof's envelope contribution BEYOND the measured baseline.
///
/// [`crate::shielded::SHIELDED_TRANSITION_WIRE_OVERHEAD_BYTES`] was calibrated from complete
/// `ShieldFromAssetLock` transitions that already carried a chain asset-lock proof, so the
/// baseline ALREADY contains one proof's worth of bytes. A supplied proof REPLACES that field
/// rather than adding to it; only the difference grows the transition. Modelling
/// `baseline + full proof` instead is conservative, but it can reject valid transitions at an
/// action boundary — the proof-size window between two action counts is only a few dozen bytes
/// wide (#4312 review finding b6f78dd76eb7).
///
/// Saturating: a chain proof at or below the baseline's own size yields `0` and leaves the
/// baseline ceiling untouched, while an instant proof's multi-KiB delta still tightens it.
///
/// Both builders below route their pre-proving size gate through this one function, so the gate
/// and its boundary tests cannot drift apart.
fn asset_lock_proof_envelope_delta_bytes(
    asset_lock_proof: &AssetLockProof,
) -> Result<u64, ProtocolError> {
    Ok(
        serialized_envelope_bytes(asset_lock_proof, "the asset-lock proof")?
            .saturating_sub(crate::shielded::SHIELDED_BASELINE_ASSET_LOCK_PROOF_BYTES),
    )
}

/// Builds a ShieldFromAssetLock state transition (core asset lock -> shielded pool).
///
/// Like Shield, constructs an output-only Orchard bundle. The funds come from
/// a core asset lock proof rather than platform address inputs.
///
/// # Parameters
/// - `recipient` - Orchard address to receive the shielded note
/// - `shield_amount` - Amount of credits to shield (from the asset lock)
/// - `asset_lock_proof` - Proof that funds are locked on core chain
/// - `asset_lock_private_key` - Private key for the asset lock (signs the transition)
/// - `prover` - Orchard prover (holds the Halo 2 proving key)
/// - `memo` - 36-byte structured memo for the recipient (4-byte type tag + 32-byte payload)
/// - `sender_ovk` - The sender's outgoing viewing key (External scope). With `Some`, the
///   recipient output's `out_ciphertext` is encrypted under it so the sender can later
///   recover the sent note (recipient, value, memo) from chain data via OVK recovery —
///   the Zcash outgoing-transaction-history convention. With `None`, a random outgoing
///   cipher key is used and the sent note is unrecoverable by anyone.
/// - `surplus_output` - Optional platform address that receives the asset-lock surplus
///   (`asset_lock_value − shield_amount − fee`); when `None`, the surplus is added to the fee
///   pools, capped at `shielded_implicit_fee_cap`
/// - `dummy_outputs` - Number of extra zero-value anonymity-set filler outputs to append after
///   the real recipient output (unrecoverable random addresses, `None` OVK, empty memo). `0`
///   reproduces the historical single-output bundle exactly. The on-wire action count becomes
///   `max(1 + dummy_outputs, 2)`, which consensus prices the fee from — see the pool-seeding flow.
/// - `platform_version` - Protocol version
#[allow(clippy::too_many_arguments)]
pub fn build_shield_from_asset_lock_transition<P: OrchardProver>(
    recipient: &OrchardAddress,
    shield_amount: u64,
    asset_lock_proof: AssetLockProof,
    asset_lock_private_key: &[u8],
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    surplus_output: Option<PlatformAddress>,
    dummy_outputs: usize,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    let (sb, value_balance) = build_bound_bundle(
        recipient,
        shield_amount,
        &asset_lock_proof,
        prover,
        memo,
        sender_ovk,
        dummy_outputs,
        platform_version,
    )?;

    ShieldFromAssetLockTransition::try_from_asset_lock_with_bundle(
        asset_lock_proof,
        asset_lock_private_key,
        sb.actions,
        value_balance,
        sb.anchor,
        sb.proof,
        sb.binding_signature,
        surplus_output,
        platform_version,
    )
}

/// Builds a ShieldFromAssetLock state transition where the
/// asset-lock-proof signature is produced by an external
/// [`key_wallet::signer::Signer`] (Swift / hardware-wallet / HSM
/// flow). The raw private key never crosses the FFI boundary;
/// derive + sign + zeroise happen inside the signer.
///
/// # Parameters
/// - `recipient` - Orchard address to receive the shielded note
/// - `shield_amount` - Amount of credits to shield (from the asset lock)
/// - `asset_lock_proof` - Proof that funds are locked on core chain
/// - `asset_lock_proof_path` - BIP32 path to the asset-lock key inside `asset_lock_signer`
/// - `asset_lock_signer` - External signer that produces the outer ECDSA signature
/// - `prover` - Orchard prover (holds the Halo 2 proving key)
/// - `memo` - 36-byte structured memo for the recipient (4-byte type tag + 32-byte payload)
/// - `sender_ovk` - The sender's outgoing viewing key (External scope). With `Some`, the
///   recipient output's `out_ciphertext` is encrypted under it so the sender can later
///   recover the sent note (recipient, value, memo) from chain data via OVK recovery —
///   the Zcash outgoing-transaction-history convention. With `None`, a random outgoing
///   cipher key is used and the sent note is unrecoverable by anyone.
/// - `surplus_output` - Optional platform address that receives the asset-lock surplus
///   (`asset_lock_value − shield_amount − fee`); when `None`, the surplus is added to the fee
///   pools, capped at `shielded_implicit_fee_cap`
/// - `dummy_outputs` - Number of extra zero-value anonymity-set filler outputs to append after
///   the real recipient output (unrecoverable random addresses, `None` OVK, empty memo). `0`
///   reproduces the historical single-output bundle exactly. The on-wire action count becomes
///   `max(1 + dummy_outputs, 2)`, which consensus prices the fee from — see the pool-seeding flow.
/// - `platform_version` - Protocol version
#[cfg(feature = "core_key_wallet")]
#[allow(clippy::too_many_arguments)]
pub async fn build_shield_from_asset_lock_transition_with_signer<P, AS>(
    recipient: &OrchardAddress,
    shield_amount: u64,
    asset_lock_proof: AssetLockProof,
    asset_lock_proof_path: &::key_wallet::bip32::DerivationPath,
    asset_lock_signer: &AS,
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    surplus_output: Option<PlatformAddress>,
    dummy_outputs: usize,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError>
where
    P: OrchardProver,
    AS: ::key_wallet::signer::Signer,
{
    // The same proof-then-assembly a client proving ahead of the lock proof goes through.
    let asset_lock_out_point = asset_lock_proof.out_point().ok_or_else(|| {
        ProtocolError::IdentifierError(String::from("No output at a given index"))
    })?;
    ProvedShieldFromAssetLockBundle::prove(
        recipient,
        shield_amount,
        asset_lock_out_point,
        prover,
        memo,
        sender_ovk,
        dummy_outputs,
        platform_version,
    )?
    .build_transition_with_signer(
        asset_lock_proof,
        asset_lock_proof_path,
        asset_lock_signer,
        surplus_output,
        platform_version,
    )
    .await
}

/// Builds the split form of a `ShieldFromAssetLock`: the transaction and its witness. The
/// parameters and the outputs-only bundle are those of
/// [`build_shield_from_asset_lock_transition`], and `asset_lock_private_key` is the key of the
/// asset lock's credit output. The signed part declares the hash of the proof, so the bundle is
/// proved first; it then signs the split sighash of its slot, which binds the asset lock proof
/// and the surplus output, and the asset lock key signs the signed part. The split form must be
/// available at `platform_version`; that is checked before proving.
#[allow(clippy::too_many_arguments)]
pub fn build_split_shield_from_asset_lock_transition<P: OrchardProver>(
    recipient: &OrchardAddress,
    shield_amount: u64,
    asset_lock_proof: AssetLockProof,
    asset_lock_private_key: &[u8; 32],
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    surplus_output: Option<PlatformAddress>,
    dummy_outputs: usize,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_form(platform_version)?;
    check_pool_amount("shield amount", shield_amount)?;
    let builder =
        output_only_bundle_builder(recipient, shield_amount, memo, sender_ovk, dummy_outputs)?;
    let bundle = UnprovenBundle::build(builder, &[])?;
    check_value_balance("shield from asset lock", &bundle, -(shield_amount as i64))?;
    let (mut transition, _) = prove_and_sign_bundles(
        vec![bundle],
        prover,
        |bundles| {
            unsigned_shield_from_asset_lock(
                asset_lock_proof.clone(),
                shield_amount,
                single_bundle(bundles)?,
                surplus_output,
                platform_version,
            )
        },
        |transition| split_signed_part(transition, platform_version),
        platform_version,
    )?;
    transition.sign_asset_lock_split(asset_lock_private_key, platform_version)?;
    RawStateTransition::split(&transition, None, platform_version)
}

/// The `ShieldFromAssetLock` of `bundle`, at the version `platform_version` builds, without its
/// asset lock signature.
fn unsigned_shield_from_asset_lock(
    asset_lock_proof: AssetLockProof,
    value_balance: u64,
    bundle: SerializedBundle,
    surplus_output: Option<PlatformAddress>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    match platform_version
        .dpp
        .state_transition_serialization_versions
        .shield_from_asset_lock_state_transition
        .default_current_version
    {
        0 => Ok(ShieldFromAssetLockTransitionV0 {
            asset_lock_proof,
            actions: bundle.actions,
            value_balance,
            anchor: bundle.anchor,
            proof: bundle.proof,
            binding_signature: bundle.binding_signature,
            surplus_output,
            signature: Default::default(),
        }
        .into()),
        1 => Ok(ShieldFromAssetLockTransitionV1 {
            asset_lock_proof,
            actions: bundle.actions,
            value_balance,
            anchor: bundle.anchor,
            proof: bundle.proof,
            binding_signature: bundle.binding_signature,
            surplus_output,
            signature: Default::default(),
        }
        .into()),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "build_split_shield_from_asset_lock_transition".to_string(),
            known_versions: vec![0, 1],
            received: version,
        }),
    }
}

/// Proves and signs the outputs-only bundle of a `ShieldFromAssetLock` funded by
/// `asset_lock_proof` and returns it with the amount it moves into the pool, for the raw-key
/// builder. It binds the same preimage as [`ProvedShieldFromAssetLockBundle::prove`], which the
/// external-signer builder goes through.
#[allow(clippy::too_many_arguments)]
fn build_bound_bundle<P: OrchardProver>(
    recipient: &OrchardAddress,
    shield_amount: u64,
    asset_lock_proof: &AssetLockProof,
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    dummy_outputs: usize,
    platform_version: &PlatformVersion,
) -> Result<(SerializedBundle, u64), ProtocolError> {
    // Bound to the funding asset lock, so nobody can re-wrap the proved bundle around a lock
    // of their own; empty at protocol versions whose verifier predates the binding.
    let extra_sighash_data =
        shield_from_asset_lock_extra_sighash_data(asset_lock_proof, platform_version)?;

    // Gate the on-wire action count (1 real output + the anonymity-set fillers) against both
    // consensus ceilings — the structural action cap and the transition-size-derived one —
    // BEFORE the ~30 s-per-bundle Halo 2 proof. Both builders come through here, so one gate
    // covers both. The seeding flow's `MAX_ACTIONS_PER_BATCH` stays within this, but the
    // parameter is caller-controlled. Checked: `usize::MAX` dummies must not wrap past the gate
    // in release builds.
    //
    // The size side must price THIS transition's embedded asset-lock proof: an instant proof
    // carries its funding transaction and `InstantLock` (both hold input vectors — DPP admits
    // up to 100 inputs), which can consume the slack the baseline envelope leaves under
    // `max_state_transition_size`.
    //
    // Price the DELTA, not the whole proof: the baseline envelope was measured from
    // `ShieldFromAssetLock` transitions that already carried a chain asset-lock proof, and this
    // proof REPLACES that field rather than adding to it. Passing the full serialized size
    // would model `baseline + full proof` and reject valid transitions at an action boundary
    // (#4312 review finding b6f78dd76eb7).
    let num_outputs = dummy_outputs.checked_add(1).ok_or_else(|| {
        ProtocolError::ShieldedBuildError("dummy_outputs overflows the output count".to_string())
    })?;
    let proof_envelope_delta_bytes = asset_lock_proof_envelope_delta_bytes(asset_lock_proof)?;
    shielded_bundle_action_count(0, num_outputs, proof_envelope_delta_bytes, platform_version)?;

    let bundle = build_output_only_bundle(
        recipient,
        shield_amount,
        memo,
        sender_ovk,
        dummy_outputs,
        &extra_sighash_data,
        prover,
    )?;
    let sb = serialize_authorized_bundle(&bundle);
    let value_balance = pool_inflow(&sb)?;
    Ok((sb, value_balance))
}

/// The amount an outputs-only bundle moves into the pool. Its Orchard value_balance is negative
/// (value flowing in); this is the absolute amount, as a `u64`.
fn pool_inflow(sb: &SerializedBundle) -> Result<u64, ProtocolError> {
    sb.value_balance
        .checked_neg()
        .and_then(|v| u64::try_from(v).ok())
        .ok_or_else(|| {
            ProtocolError::ShieldedBuildError(
                "shield_from_asset_lock: bundle value_balance is not negative".to_string(),
            )
        })
}

#[cfg(test)]
mod envelope_gate_tests {
    //! Serialized-size boundary coverage for the transition-specific envelope
    //! in the pre-proving gate (#4312 review finding e90e9cf15f52): a chain
    //! proof keeps the baseline ceiling, while a realistic multi-input
    //! instant proof consumes the slack and must tighten the ceiling BEFORE
    //! any Halo 2 work.
    use std::str::FromStr;

    use dashcore::bls_sig_utils::BLSSignature;
    use dashcore::hash_types::CycleHash;
    use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::transaction::special_transaction::TransactionPayload;
    use dashcore::{InstantLock, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
    use platform_version::version::PlatformVersion;

    use super::asset_lock_proof_envelope_delta_bytes;
    use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use crate::identity::state_transition::asset_lock_proof::{
        AssetLockProof, InstantAssetLockProof,
    };
    use crate::shielded::builder::{serialized_envelope_bytes, shielded_bundle_action_count};
    use crate::shielded::{
        max_shielded_actions_for_envelope, max_shielded_actions_per_transition,
        SHIELDED_BASELINE_ASSET_LOCK_PROOF_BYTES,
    };

    fn txid() -> Txid {
        Txid::from_str("a477af6b2667c29670467e4e0728b685ee07b240235771862318e29ddbe58458").unwrap()
    }

    /// An instant asset-lock proof whose funding transaction and
    /// `InstantLock` both carry `num_inputs` inputs — the DPP-admitted shape
    /// (up to 100 inputs) that the fixed baseline envelope cannot cover.
    /// Script sigs are sized like real signed P2PKH inputs (~107 bytes).
    fn instant_proof_with_inputs(num_inputs: usize) -> AssetLockProof {
        instant_proof_with_padded_input(num_inputs, 0)
    }

    /// [`instant_proof_with_inputs`] with `pad` extra bytes on the FIRST input's script sig, so
    /// the proof's serialized size can be tuned a byte at a time. Whole inputs move the size in
    /// ~190-byte steps, which is far coarser than the boundary windows the gate tests probe.
    fn instant_proof_with_padded_input(num_inputs: usize, pad: usize) -> AssetLockProof {
        let inputs: Vec<TxIn> = (0..num_inputs)
            .map(|i| TxIn {
                previous_output: OutPoint::new(txid(), i as u32),
                script_sig: ScriptBuf::from(vec![0u8; 107 + if i == 0 { pad } else { 0 }]),
                sequence: 0,
                witness: Default::default(),
            })
            .collect();
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: inputs,
            output: vec![TxOut {
                value: 100_000_000,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            }],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload {
                    version: 0,
                    credit_outputs: vec![TxOut {
                        value: 100_000_000,
                        script_pubkey: ScriptBuf::from(vec![0u8; 25]),
                    }],
                },
            )),
        };
        let instant_lock = InstantLock {
            version: 1,
            inputs: (0..num_inputs)
                .map(|i| OutPoint::new(txid(), i as u32))
                .collect(),
            txid: transaction.txid(),
            cyclehash: CycleHash::from_str(
                "7c30826123d0f29fe4c4a8895d7ba4eb469b1fafa6ad7b23896a1a591766a536",
            )
            .unwrap(),
            signature: BLSSignature::from_str(
                "8967c46529a967b3822e1ba8a173066296d02593f0f59b3a78a30a7eef9c8a120847729e62e\
                 4a32954339286b79fe7590221331cd28d576887a263f45b595d499272f656c3f5176987c976\
                 239cac16f972d796ad82931d532102a4f95eec7d80",
            )
            .unwrap(),
        };
        AssetLockProof::Instant(InstantAssetLockProof::new(instant_lock, transaction, 0))
    }

    /// A chain proof serializes to a few dozen bytes, so pricing it into the
    /// gate must NOT move the ceiling off the baseline.
    #[test]
    fn chain_proof_envelope_keeps_the_baseline_ceiling() {
        let platform_version = PlatformVersion::latest();
        let baseline = usize::from(max_shielded_actions_per_transition(platform_version));

        let proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1_042_000,
            out_point: OutPoint::new(txid(), 0),
        });
        let bytes =
            serialized_envelope_bytes(&proof, "the asset-lock proof").expect("measurable proof");
        assert!(
            bytes < 128,
            "a chain proof must serialize to a few dozen bytes, got {bytes}"
        );
        assert_eq!(
            max_shielded_actions_for_envelope(platform_version, bytes),
            baseline,
            "a chain-proof envelope must keep the baseline ceiling"
        );
        // The full baseline-ceiling output shape still passes the gate.
        shielded_bundle_action_count(0, baseline, bytes, platform_version)
            .expect("a chain-proof shield at the baseline ceiling must pass the pre-proving gate");
    }

    /// A realistic multi-input instant proof consumes more than the slack the
    /// baseline ceiling leaves under `max_state_transition_size`, so the gate
    /// must reject the baseline-ceiling shape BEFORE proving — the exact
    /// scenario the fixed envelope let through.
    #[test]
    fn multi_input_instant_proof_envelope_tightens_the_ceiling() {
        let platform_version = PlatformVersion::latest();
        let baseline = usize::from(max_shielded_actions_per_transition(platform_version));

        // 20 inputs is well inside DPP's 100-input admission and already
        // costs ~3.5 KiB of envelope — more than the ~1.4 KiB slack.
        let proof = instant_proof_with_inputs(20);
        let bytes =
            serialized_envelope_bytes(&proof, "the asset-lock proof").expect("measurable proof");
        let ceiling = max_shielded_actions_for_envelope(platform_version, bytes);
        assert!(
            ceiling < baseline,
            "a {bytes}-byte instant-proof envelope must tighten the ceiling below the \
             baseline {baseline}"
        );

        // The shape that passes with a chain proof must now fail, pre-proving,
        // with the size-derived message naming the envelope.
        let err = shielded_bundle_action_count(0, baseline, bytes, platform_version).expect_err(
            "the baseline-ceiling shape must be rejected pre-proving under a multi-input \
             instant-proof envelope",
        );
        let msg = err.to_string();
        assert!(
            msg.contains("max_state_transition_size") && msg.contains("transition-specific"),
            "unexpected error: {msg}"
        );

        // At the tightened ceiling the gate accepts again — the gate tightens,
        // it does not shut.
        shielded_bundle_action_count(0, ceiling.max(1), bytes, platform_version)
            .expect("the tightened ceiling itself must pass");

        // And a DPP-maximal 100-input proof must tighten further, never panic.
        let max_proof = instant_proof_with_inputs(100);
        let max_bytes = serialized_envelope_bytes(&max_proof, "the asset-lock proof")
            .expect("measurable proof");
        assert!(max_bytes > bytes);
        assert!(max_shielded_actions_for_envelope(platform_version, max_bytes) <= ceiling);
    }

    /// `SHIELDED_BASELINE_ASSET_LOCK_PROOF_BYTES` must equal the encoded size of the very proof
    /// the baseline envelope was calibrated with — the chain proof from
    /// `shield_from_asset_lock_transition/signing_tests.rs::make_chain_asset_lock_proof`, whose
    /// transitions produced the 2-, 6- and 7-action measurements behind
    /// `SHIELDED_TRANSITION_WIRE_OVERHEAD_BYTES`. If the encoding moves, this fails instead of
    /// silently biasing the gate.
    #[test]
    fn baseline_asset_lock_proof_bytes_matches_the_calibration_proof() {
        let calibration_proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::from([11u8; 36]),
        });
        let measured = serialized_envelope_bytes(&calibration_proof, "the asset-lock proof")
            .expect("measurable proof");
        assert_eq!(
            measured, SHIELDED_BASELINE_ASSET_LOCK_PROOF_BYTES,
            "the baseline proof allowance must equal the calibration proof's encoded size"
        );

        // The calibration proof itself must therefore cost NOTHING extra: it is exactly what the
        // baseline already models.
        assert_eq!(
            asset_lock_proof_envelope_delta_bytes(&calibration_proof).expect("measurable proof"),
            0,
            "the calibration proof must not be charged twice"
        );
        assert_eq!(
            max_shielded_actions_for_envelope(PlatformVersion::latest(), 0),
            usize::from(max_shielded_actions_per_transition(
                PlatformVersion::latest()
            )),
        );
    }

    /// The fix, at the boundary it actually matters: a proof whose FULL serialized size pushes
    /// the action ceiling down by one, but whose DELTA above the baseline does not.
    ///
    /// Under the old `baseline + full proof` model such a transition was rejected pre-proving
    /// even though the real transition — which carries the proof INSTEAD of the baseline's own
    /// chain proof — fits under `max_state_transition_size`. The window is only
    /// `SHIELDED_BASELINE_ASSET_LOCK_PROOF_BYTES` wide, so it is searched for rather than
    /// hardcoded: a limits change moves it, and the test follows.
    #[test]
    fn proof_envelope_prices_only_the_delta_above_the_baseline() {
        let platform_version = PlatformVersion::latest();
        let baseline = usize::from(max_shielded_actions_per_transition(platform_version));

        // Whole inputs step ~190 B at a time — far coarser than the ~40 B window where the two
        // models disagree — so widen by whole inputs first, then by SINGLE script bytes. Take
        // the largest input count still below the ceiling drop, then pad one byte at a time
        // until the FULL size first costs an action; that first crossing is by construction
        // within a byte or two of the threshold, hence inside the window.
        let full_bytes = |proof: &AssetLockProof| {
            serialized_envelope_bytes(proof, "the asset-lock proof").expect("measurable proof")
        };
        let costs_an_action =
            |bytes: u64| max_shielded_actions_for_envelope(platform_version, bytes) < baseline;

        let mut num_inputs = 1;
        while num_inputs < 100
            && !costs_an_action(full_bytes(&instant_proof_with_inputs(num_inputs + 1)))
        {
            num_inputs += 1;
        }
        assert!(
            !costs_an_action(full_bytes(&instant_proof_with_inputs(num_inputs))),
            "the starting input count must still afford the baseline ceiling"
        );

        let mut boundary = None;
        for pad in 0..1_024 {
            let proof = instant_proof_with_padded_input(num_inputs, pad);
            let full = full_bytes(&proof);
            if costs_an_action(full) {
                boundary = Some((proof, full));
                break;
            }
        }
        let (proof, full) = boundary.expect("byte-level padding must cross the threshold");
        let delta = asset_lock_proof_envelope_delta_bytes(&proof).expect("measurable proof");

        assert_eq!(
            delta,
            full - SHIELDED_BASELINE_ASSET_LOCK_PROOF_BYTES,
            "the delta must be the full proof minus the baseline's own proof"
        );
        assert_eq!(
            max_shielded_actions_for_envelope(platform_version, delta),
            baseline,
            "at this boundary the delta must still afford the baseline ceiling ({baseline}), \
             while the full proof ({full} bytes) does not — that gap is the double-count"
        );

        // The gate as the BUILDERS call it (same helper) now accepts the baseline-ceiling shape
        // that the old full-proof model rejected pre-proving.
        shielded_bundle_action_count(0, baseline, delta, platform_version).expect(
            "the boundary transition must pass the pre-proving gate once the proof is priced \
             as a delta",
        );
        shielded_bundle_action_count(0, baseline, full, platform_version).expect_err(
            "the old full-proof model rejected this exact shape — that is the regression this \
             test pins",
        );

        // The correction is a bounded credit, not a hole: a proof large enough on its own still
        // tightens the ceiling even after the baseline is subtracted.
        let big = instant_proof_with_inputs(100);
        let big_delta = asset_lock_proof_envelope_delta_bytes(&big).expect("measurable proof");
        assert!(
            max_shielded_actions_for_envelope(platform_version, big_delta) < baseline,
            "a DPP-maximal instant proof must still tighten the ceiling"
        );
        shielded_bundle_action_count(0, baseline, big_delta, platform_version)
            .expect_err("a DPP-maximal instant proof must still be rejected at the baseline shape");
    }
}

#[cfg(test)]
mod tests {
    use super::super::{build_output_only_bundle, serialize_authorized_bundle};
    use crate::shielded::builder::test_helpers::{test_orchard_address, TestProver};

    /// Verifies that an output-only bundle produces a negative value_balance
    /// (value flowing into the pool), which is the precondition for
    /// shield_from_asset_lock's value_balance conversion.
    #[test]
    fn test_output_only_bundle_value_balance_is_negative() {
        let recipient = test_orchard_address();
        let amount = 50_000u64;

        let bundle =
            build_output_only_bundle(&recipient, amount, [0u8; 36], None, 0, &[], &TestProver)
                .expect("bundle should build successfully");
        let sb = serialize_authorized_bundle(&bundle);

        // Output-only bundles have negative value_balance (value entering the pool)
        assert!(
            sb.value_balance < 0,
            "expected negative value_balance, got {}",
            sb.value_balance
        );

        // The absolute value should match the shield amount
        let abs_balance = sb
            .value_balance
            .checked_neg()
            .and_then(|v| u64::try_from(v).ok())
            .expect("value_balance should be safely negatable");
        assert_eq!(abs_balance, amount);
    }

    /// Consensus prices the shielded fee from the on-wire `actions.len()`, and the wallet reserves
    /// the fee for exactly 2 actions (Orchard's `MIN_ACTIONS`). A single-output, spends-disabled
    /// bundle must therefore serialize to exactly 2 on-wire actions. If a future Orchard or builder
    /// change alters that padding, the hardcoded wallet reservation would diverge from what consensus
    /// charges (a valid client tx would be rejected); this test fails loudly if that invariant breaks.
    #[test]
    fn test_output_only_bundle_serializes_to_min_actions() {
        let recipient = test_orchard_address();
        let bundle =
            build_output_only_bundle(&recipient, 50_000u64, [0u8; 36], None, 0, &[], &TestProver)
                .expect("bundle should build");
        let sb = serialize_authorized_bundle(&bundle);
        assert_eq!(
            sb.actions.len(),
            2,
            "single-output shield bundle must pad to exactly 2 on-wire actions"
        );
    }

    // -------------------------------------------------------------
    // Arithmetic edge cases on the value_balance conversion branch
    // (the `checked_neg().and_then(u64::try_from)` chain).
    // -------------------------------------------------------------

    #[test]
    fn test_value_balance_positive_would_fail_conversion() {
        // This is a regression-guard: if a *positive* value_balance ever
        // reached the conversion path, `checked_neg` on i64::MIN would
        // overflow and the `.try_from::<u64>` on a negative value would
        // fail. We simulate by constructing a hypothetical value_balance
        // scenario rather than calling the high-level builder (which
        // requires a real AssetLockProof).
        let positive: i64 = 123;
        let converted = positive.checked_neg().and_then(|v| u64::try_from(v).ok());
        assert!(converted.is_none(), "negative result cannot be u64");

        let zero: i64 = 0;
        let converted_zero = zero.checked_neg().and_then(|v| u64::try_from(v).ok());
        assert_eq!(converted_zero, Some(0));

        let negative: i64 = -42;
        let converted_neg = negative.checked_neg().and_then(|v| u64::try_from(v).ok());
        assert_eq!(converted_neg, Some(42));
    }

    #[test]
    fn test_output_only_various_amounts_negative_balance() {
        // Try several amounts to ensure the helper consistently produces a
        // negative value_balance equal in magnitude to the requested amount.
        for amount in [1u64, 100, 1_000_000, u32::MAX as u64] {
            let recipient = test_orchard_address();
            let bundle =
                build_output_only_bundle(&recipient, amount, [0u8; 36], None, 0, &[], &TestProver)
                    .expect("bundle should build");
            let sb = serialize_authorized_bundle(&bundle);
            assert_eq!(
                sb.value_balance,
                -(amount as i64),
                "value_balance mismatch for amount {}",
                amount
            );
        }
    }

    #[cfg(feature = "core_key_wallet")]
    #[test]
    fn should_sign_a_proved_bundle_afresh_and_verify_against_a_real_lock_proof_binding() {
        // Consensus derives the sighash from the transition's own lock proof, not from what the
        // builder stored: verify against that, for a proof `prove` never saw, after each of two
        // signings (`signing_tests` checks they share the proof but not the signatures).
        use super::ProvedShieldFromAssetLockBundle;
        use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use crate::prelude::AssetLockProof;
        use crate::shielded::{
            compute_platform_sighash, shield_from_asset_lock_extra_sighash_data,
        };
        use dashcore::OutPoint;
        use grovedb_commitment_tree::{BatchValidator, VerifyingKey};
        use platform_version::version::PlatformVersion;
        use rand::rngs::OsRng;

        let platform_version = PlatformVersion::latest();
        let out_point = OutPoint::from([0x55; 36]);
        let proved = ProvedShieldFromAssetLockBundle::prove(
            &test_orchard_address(),
            50_000,
            out_point,
            &TestProver,
            [0u8; 36],
            None,
            0,
            platform_version,
        )
        .expect("bundle should prove");
        let first = (proved.sign)(&[]).expect("bundle should sign");
        let second = (proved.sign)(&[]).expect("bundle should sign again");

        let lock = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point,
        });
        let extra =
            shield_from_asset_lock_extra_sighash_data(&lock, platform_version).expect("binding");
        assert!(!extra.is_empty(), "the latest version binds the asset lock");
        let commitment: [u8; 32] = first.commitment().into();
        let vk = VerifyingKey::build();
        let verifies = |bundle, extra: &[u8]| {
            let mut batch = BatchValidator::new();
            batch.add_bundle(bundle, compute_platform_sighash(&commitment, extra));
            batch.validate(&vk, OsRng)
        };
        assert!(verifies(&first, &extra));
        assert!(verifies(&second, &extra));
        assert!(
            !verifies(&first, &extra[..1]),
            "signatures bind the proving-time sighash"
        );
    }
}
