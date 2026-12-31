use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::OrchardAddress;
use crate::fee::Credits;
use crate::serialization::PlatformSerializable;
use crate::shielded::SerializedAction;
use crate::shielded::{
    compute_private_document_create_from_shielded_pool_fee,
    compute_private_document_create_targets_fee,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::validate_private_document_create_entries;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    validate_private_document_create_targets, PrivateDocumentEntriesTarget,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use crate::state_transition::{validate_state_transition_size, StateTransition};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::{BinaryData, Identifier};
use platform_version::version::PlatformVersion;

use super::split_form::{prove_and_sign_split, single_bundle, UnprovenBundle};
use super::{
    build_spend_bundle, serialize_authorized_bundle, spend_builder, OrchardProver, SpendableNote,
};

/// Refuses `state_transition` if its serialized bytes are over the protocol's
/// `max_state_transition_size`, as every node and DAPI would.
fn check_size(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let size = state_transition.serialize_to_bytes()?.len() as u64;
    validate_state_transition_size(size, platform_version)
        .map_err(|error| ProtocolError::ShieldedBuildError(error.to_string()))
}

/// What a private document create appends, which decides the version of the transition a
/// build makes: version 0's one type, or version 1's targets.
#[derive(Clone)]
pub(super) enum Appended {
    /// Entries of one type, appended to its bucket 0: version 0, at every protocol version.
    ToType {
        data_contract_id: Identifier,
        document_type_name: String,
        entries: Vec<BinaryData>,
    },
    /// Entries of one or several stores, each named with its bucket: version 1, from protocol
    /// version 16.
    ToTargets(Vec<PrivateDocumentEntriesTarget>),
}

impl Appended {
    /// Version 0 for no bucket, and version 1 with the one target naming `bucket` otherwise.
    pub(super) fn to_type_or_bucket(
        data_contract_id: Identifier,
        document_type_name: String,
        bucket: Option<u16>,
        entries: Vec<BinaryData>,
    ) -> Self {
        match bucket {
            None => Self::ToType {
                data_contract_id,
                document_type_name,
                entries,
            },
            Some(bucket) => Self::ToTargets(vec![PrivateDocumentEntriesTarget {
                data_contract_id,
                document_type_name,
                bucket,
                entries,
            }]),
        }
    }

    /// The first error of the checks basic structure makes of what is appended, so that
    /// nothing is proved for entries or targets consensus refuses.
    ///
    /// Consensus judges the entries of each target as it judges a transition of version 0, so
    /// its error for them counts entries within their target and does not say which target
    /// that is. For targets the message here says it: whether consensus refuses is still its
    /// own check's to say (`validate_private_document_create_targets`), and this only looks
    /// for the target that check refused.
    fn refusal(&self, platform_version: &PlatformVersion) -> Option<String> {
        let first_error = |result: SimpleConsensusValidationResult| {
            result
                .errors
                .into_iter()
                .next()
                .map(|error| error.to_string())
        };
        match self {
            Self::ToType { entries, .. } => first_error(validate_private_document_create_entries(
                entries,
                platform_version,
            )),
            Self::ToTargets(targets) => {
                let refusal = first_error(validate_private_document_create_targets(
                    targets,
                    platform_version,
                ))?;
                let of_target = targets.iter().position(|target| {
                    first_error(validate_private_document_create_entries(
                        &target.entries,
                        platform_version,
                    ))
                    .is_some_and(|of_entries| of_entries == refusal)
                });
                Some(match of_target {
                    Some(target_index) => format!("target {target_index}: {refusal}"),
                    None => refusal,
                })
            }
        }
    }

    /// The fee before the archive charge: the bundle once, and every entry at its size.
    fn flat_fee(
        &self,
        num_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        // Every entry of a type, or of a target, takes its first one's size once
        // `Self::refusal` found nothing.
        let size_of =
            |entries: &[BinaryData]| entries.first().map_or(0, |entry| entry.len() as u32);
        match self {
            Self::ToType { entries, .. } => compute_private_document_create_from_shielded_pool_fee(
                num_actions,
                entries.len(),
                size_of(entries),
                platform_version,
            ),
            Self::ToTargets(targets) => {
                let sizes: Vec<(usize, u32)> = targets
                    .iter()
                    .map(PrivateDocumentEntriesTarget::fee_input)
                    .collect();
                compute_private_document_create_targets_fee(num_actions, &sizes, platform_version)
            }
        }
    }

    /// What a quote of the archive charge is made for.
    fn spend(&self) -> PoolSpend<'_> {
        match self {
            Self::ToType {
                document_type_name,
                entries,
                ..
            } => PoolSpend::Document {
                name: document_type_name,
                bucket: None,
                entries,
            },
            Self::ToTargets(targets) => PoolSpend::DocumentTargets(targets),
        }
    }

    /// The transition appending this, from the bundle's parts.
    pub(super) fn into_transition(
        self,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        match self {
            Self::ToType {
                data_contract_id,
                document_type_name,
                entries,
            } => PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
                data_contract_id,
                document_type_name,
                entries,
                actions,
                value_balance,
                anchor,
                proof,
                binding_signature,
                platform_version,
            ),
            Self::ToTargets(targets) => {
                PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_with_targets(
                    targets,
                    actions,
                    value_balance,
                    anchor,
                    proof,
                    binding_signature,
                    platform_version,
                )
            }
        }
    }
}

/// Build a `PrivateDocumentCreateFromShieldedPool` transition (protocol version 15): append
/// `entries` to the private document type `document_type_name` of `data_contract_id`, paying the
/// fee from `spends` and sending the change back to `change_address`.
///
/// The bundle's value balance is the document fee for this action count and
/// entry count and size, plus the archive charge of the encoded transition. The
/// entries must pass the checks basic structure makes (from 1 to 16, of one size within the cap,
/// no two the same), which run before anything is proved; that they take the type's `entrySize`
/// is for the caller to know, as consensus checks it against the contract. The transition must
/// fit `max_state_transition_size`: one whose entries and actions alone do not is refused before
/// proving, and the built one is checked again with its proof. The contract, the type name and
/// every entry are bound into the bundle's sighash. Returns the built transition together with
/// the fee it pays.
///
/// It builds version 0 of the transition, which appends to bucket 0 of the type, the one store
/// a type without buckets has, at every protocol version.
/// [`build_private_document_create_from_shielded_pool_transition_in_bucket`] names another,
/// and [`build_private_document_create_from_shielded_pool_transition_for_targets`] several
/// stores at once.
#[allow(clippy::too_many_arguments)]
pub fn build_private_document_create_from_shielded_pool_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    data_contract_id: Identifier,
    document_type_name: String,
    entries: Vec<BinaryData>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    build(
        spends,
        Appended::to_type_or_bucket(data_contract_id, document_type_name, None, entries),
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

/// [`build_private_document_create_from_shielded_pool_transition`], appending the entries to
/// bucket `bucket` of the type: version 1 of the transition with that one target, whose sighash
/// binds it (`private_document_create_targets_extra_sighash_data`), from protocol version 16.
/// Before it the build is refused, as version 1 does not exist there. That the type has the
/// bucket is for the caller to know, as consensus checks it against the contract.
#[allow(clippy::too_many_arguments)]
pub fn build_private_document_create_from_shielded_pool_transition_in_bucket<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    data_contract_id: Identifier,
    document_type_name: String,
    bucket: u16,
    entries: Vec<BinaryData>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    build(
        spends,
        Appended::to_type_or_bucket(data_contract_id, document_type_name, Some(bucket), entries),
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

/// [`build_private_document_create_from_shielded_pool_transition`], appending to several
/// stores under one bundle: version 1 of the transition with `targets`, each a bucket of a
/// private document type of a contract with the entries it takes, from protocol version 16.
///
/// The bundle is paid for once and each entry pays what it pays alone
/// (`compute_private_document_create_targets_fee`), so entries that belong together, such as a
/// key exchange and the first document keyed by it, cost one bundle less than sent apart, and
/// land in one block or not at all. The targets must pass the checks basic structure makes
/// (`validate_private_document_create_targets`: from 1 to
/// `max_private_document_targets_per_transition`, no two the same store, each target's entries
/// of one size, at most `max_private_document_entries_per_transition` entries over all), which
/// run before anything is proved. Every target, in order, is bound into the bundle's sighash.
/// Returns the built transition together with the fee it pays.
#[allow(clippy::too_many_arguments)]
pub fn build_private_document_create_from_shielded_pool_transition_for_targets<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    targets: Vec<PrivateDocumentEntriesTarget>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    build(
        spends,
        Appended::ToTargets(targets),
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

/// The transition of version 0 (`bucket` `None`) or of version 1 naming `bucket`, from the
/// bundle's parts.
#[allow(clippy::too_many_arguments)]
pub(super) fn transition_from_bundle(
    data_contract_id: Identifier,
    document_type_name: String,
    bucket: Option<u16>,
    entries: Vec<BinaryData>,
    actions: Vec<SerializedAction>,
    value_balance: u64,
    anchor: [u8; 32],
    proof: Vec<u8>,
    binding_signature: [u8; 64],
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    Appended::to_type_or_bucket(data_contract_id, document_type_name, bucket, entries)
        .into_transition(
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
            platform_version,
        )
}

#[allow(clippy::too_many_arguments)]
fn build<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    appended: Appended,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let (quote, change_amount, extra_sighash_data) = plan(
        &spends,
        &appended,
        StateTransitionForm::Legacy,
        platform_version,
    )?;

    let bundle = build_spend_bundle(
        spends,
        change_address,
        change_amount,
        [0u8; 36],
        fvk,
        ask,
        anchor,
        prover,
        &extra_sighash_data,
    )?;

    let sb = serialize_authorized_bundle(&bundle);

    let state_transition = appended.into_transition(
        sb.actions,
        sb.value_balance as u64,
        sb.anchor,
        sb.proof,
        sb.binding_signature,
        platform_version,
    )?;
    // The proof's own bytes can still take the transition over the limit.
    check_size(&state_transition, platform_version)?;
    quote.verify_legacy(&state_transition)?;
    Ok((state_transition, quote.fee))
}

/// Builds the split form of a `PrivateDocumentCreateFromShieldedPool` of version 0: the
/// transaction and its witness, with the bundle signed over its split sighash
/// ([`split_bundle_sighash`] of bundle index 0), which binds the contract, the type name and
/// every entry through the signed part. The parameters, the checks, the outputs and the fee are
/// those of [`build_private_document_create_from_shielded_pool_transition`]; the pair must fit
/// the size limit of the split form. Returns the pair together with the fee it pays. The split
/// form must be available at `platform_version`; that is checked before proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_private_document_create_from_shielded_pool_transition<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    data_contract_id: Identifier,
    document_type_name: String,
    entries: Vec<BinaryData>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    build_split(
        spends,
        Appended::to_type_or_bucket(data_contract_id, document_type_name, None, entries),
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

/// [`build_split_private_document_create_from_shielded_pool_transition`], appending the entries
/// to bucket `bucket` of the type: the split form of version 1 of the transition, whose content
/// names the bucket. The checks are those of
/// [`build_private_document_create_from_shielded_pool_transition_in_bucket`].
#[allow(clippy::too_many_arguments)]
pub fn build_split_private_document_create_from_shielded_pool_transition_in_bucket<
    P: OrchardProver,
>(
    spends: Vec<SpendableNote>,
    data_contract_id: Identifier,
    document_type_name: String,
    bucket: u16,
    entries: Vec<BinaryData>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    build_split(
        spends,
        Appended::to_type_or_bucket(data_contract_id, document_type_name, Some(bucket), entries),
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

/// [`build_split_private_document_create_from_shielded_pool_transition`], appending to several
/// stores under one bundle: the split form of version 1 of the transition, whose content names
/// every target. The checks are those of
/// [`build_private_document_create_from_shielded_pool_transition_for_targets`].
#[allow(clippy::too_many_arguments)]
pub fn build_split_private_document_create_from_shielded_pool_transition_for_targets<
    P: OrchardProver,
>(
    spends: Vec<SpendableNote>,
    targets: Vec<PrivateDocumentEntriesTarget>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    build_split(
        spends,
        Appended::ToTargets(targets),
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_split<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    appended: Appended,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    // The split form signs its own sighash, over the signed part: the extra data is not used.
    let (quote, change_amount, _) = plan(
        &spends,
        &appended,
        StateTransitionForm::Split,
        platform_version,
    )?;
    let builder = spend_builder(
        spends,
        change_address,
        change_amount,
        [0u8; 36],
        fvk,
        anchor,
    )?;
    let bundle = UnprovenBundle::build(builder, std::slice::from_ref(ask))?;
    // The split form checks the size of the transaction and its witness together.
    let raw = prove_and_sign_split(
        vec![bundle],
        prover,
        |bundles| {
            let sb = single_bundle(bundles)?;
            appended.clone().into_transition(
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

/// Checks a private document create of `appended` paid from `spends`, before anything is
/// proved, and returns its fee, the change and the data its bundle's sighash commits to beside
/// the bundle. A transition that would be over the size limit even without its proof is
/// refused here.
fn plan(
    spends: &[SpendableNote],
    appended: &Appended,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<(Quote, u64, Vec<u8>), ProtocolError> {
    let total_spent = spends
        .iter()
        .try_fold(0u64, |total, spend| {
            total.checked_add(spend.note.value().inner())
        })
        .ok_or_else(|| {
            ProtocolError::ShieldedBuildError("the spent notes' total overflows u64".to_string())
        })?;

    // The bundle holds the spends and one change output, padded to at least two actions.
    let num_actions = spends.len().max(2);

    // Every node refuses a transition over `max_state_transition_size`, and so does DAPI. The
    // transition with these entries and the bundle's actions but no proof is a lower bound of
    // the one this builds, so one already over the limit is refused before anything is proved.
    let placeholder_action = SerializedAction {
        nullifier: [0; 32],
        rk: [0; 32],
        cmx: [0; 32],
        encrypted_note: vec![0; ENCRYPTED_NOTE_SIZE],
        cv_net: [0; 32],
        spend_auth_sig: [0; 64],
    };
    // Version 1 refused here, before anything is proved, where it does not exist: with the
    // error that says so, before its targets are judged by limits that version has none of
    let without_proof = appended.clone().into_transition(
        vec![placeholder_action; num_actions],
        0,
        [0; 32],
        vec![],
        [0; 64],
        platform_version,
    )?;
    // The entries and targets consensus refuses are refused here, before any proving.
    if let Some(refusal) = appended.refusal(platform_version) {
        return Err(ProtocolError::ShieldedBuildError(refusal));
    }
    check_size(&without_proof, platform_version)?;
    // What the bundle's sighash commits to is the transition's to say, by its version: the
    // one place a node reads it from too.
    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = &without_proof else {
        return Err(ProtocolError::ShieldedBuildError(
            "a private document create was built as another transition".to_string(),
        ));
    };
    let extra_sighash_data = transition.extra_sighash_data(platform_version)?;

    let fee = appended.flat_fee(num_actions, platform_version)?;
    let quote = appended.spend().quote(
        num_actions,
        fee,
        SpendAmount::Net(0),
        form,
        platform_version,
    )?;
    let fee = quote.fee;
    if fee > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "private document create fee {fee} exceeds total spendable value {total_spent}"
        )));
    }
    let change_amount = total_spent - fee;
    Ok((quote, change_amount, extra_sighash_data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::archive_fee::private_document_create_fee;
    use crate::shielded::builder::test_helpers::{
        test_orchard_address, test_spendable_note, TestProver,
    };
    use crate::shielded::builder::OrchardProver;
    use crate::shielded::compute_minimum_shielded_fee;
    use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
    use grovedb_commitment_tree::ExtractedNoteCommitment;
    use sha2::{Digest, Sha256};

    fn keys() -> (FullViewingKey, SpendAuthorizingKey) {
        let sk = grovedb_commitment_tree::SpendingKey::from_bytes([42u8; 32])
            .expect("valid spending key bytes");
        (FullViewingKey::from(&sk), SpendAuthorizingKey::from(&sk))
    }

    /// A prover that fails the test if a build ever reaches the proof.
    struct UnreachableProver;

    impl OrchardProver for UnreachableProver {
        fn proving_key(&self) -> &grovedb_commitment_tree::ProvingKey {
            panic!("the build must refuse the entries before proving")
        }
    }

    /// A funded note and the anchor its witness proves it under, so a build gets past
    /// `add_spend` and reaches the prover unless the entries are refused first.
    fn spend_with_its_anchor() -> (SpendableNote, Anchor) {
        let spend = test_spendable_note(1_000_000_000_000);
        let anchor = spend
            .merkle_path
            .root(ExtractedNoteCommitment::from(spend.note.commitment()));
        (spend, anchor)
    }

    fn build_with(entries: Vec<BinaryData>) -> Result<(StateTransition, Credits), ProtocolError> {
        build_with_on(entries, PlatformVersion::latest())
    }

    fn build_with_on(
        entries: Vec<BinaryData>,
        platform_version: &PlatformVersion,
    ) -> Result<(StateTransition, Credits), ProtocolError> {
        build_proving_with(entries, &UnreachableProver, platform_version)
    }

    /// The build of `entries`, proved by `prover`, paid from a funded note.
    fn build_proving_with<P: OrchardProver>(
        entries: Vec<BinaryData>,
        prover: &P,
        platform_version: &PlatformVersion,
    ) -> Result<(StateTransition, Credits), ProtocolError> {
        let (fvk, ask) = keys();
        let (spend, anchor) = spend_with_its_anchor();
        build_private_document_create_from_shielded_pool_transition(
            vec![spend],
            Identifier::from([1u8; 32]),
            "privateContactRequest".to_string(),
            entries,
            &test_orchard_address(),
            &fvk,
            &ask,
            anchor,
            prover,
            platform_version,
        )
    }

    #[test]
    fn should_quote_the_proved_private_document_at_both_fee_schedules() {
        for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            let entries = vec![
                BinaryData::new(vec![1; 1024]),
                BinaryData::new(vec![2; 1024]),
            ];
            let (_, fee) = build_proving_with(entries, &TestProver, pv).unwrap();
            assert_eq!(
                private_document_create_fee(2, "privateContactRequest", 2, 1024, pv).unwrap(),
                fee
            );
        }
    }

    /// Sixteen entries of the largest size, the most a transition appends.
    fn largest_entries(platform_version: &PlatformVersion) -> Vec<BinaryData> {
        let limits = &platform_version.system_limits;
        (0..limits.max_private_document_entries_per_transition.unwrap())
            .map(|i| {
                BinaryData::new(vec![
                    i as u8;
                    limits.max_private_document_entry_size.unwrap() as usize
                ])
            })
            .collect()
    }

    /// The control for the refusals below: with valid entries the fixture reaches the prover.
    #[test]
    #[should_panic(expected = "the build must refuse the entries before proving")]
    fn should_reach_the_prover_with_entries_consensus_accepts() {
        let _ = build_with(vec![BinaryData::new(vec![1u8; 585])]);
    }

    #[test]
    fn should_refuse_entries_consensus_refuses_before_proving() {
        let platform_version = PlatformVersion::latest();
        let limits = &platform_version.system_limits;
        let max_count = limits.max_private_document_entries_per_transition.unwrap();
        let max_size = limits.max_private_document_entry_size.unwrap() as usize;
        let cases: Vec<(&str, Vec<BinaryData>)> = vec![
            ("no entry", vec![]),
            (
                "one entry too many",
                (0..=max_count)
                    .map(|i| BinaryData::new(vec![i as u8; 585]))
                    .collect(),
            ),
            ("an empty entry", vec![BinaryData::new(vec![])]),
            (
                "an entry over the cap",
                vec![BinaryData::new(vec![1u8; max_size + 1])],
            ),
            (
                "entries of two sizes",
                vec![
                    BinaryData::new(vec![1u8; 585]),
                    BinaryData::new(vec![2u8; 584]),
                ],
            ),
            (
                "two identical entries",
                vec![
                    BinaryData::new(vec![1u8; 585]),
                    BinaryData::new(vec![1u8; 585]),
                ],
            ),
        ];
        for (case, entries) in cases {
            let expected = validate_private_document_create_entries(&entries, platform_version)
                .errors
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("{case}: basic structure refuses it"))
                .to_string();
            match build_with(entries) {
                Err(ProtocolError::ShieldedBuildError(message)) => {
                    assert_eq!(message, expected, "{case}")
                }
                other => panic!("{case}: expected the entry refusal, got {other:?}"),
            }
        }
    }

    /// Sixteen entries of the largest size are valid entries, but their bytes alone are over the
    /// size of a transition: 65,536 (16 of 4,096) where protocol version 15 takes 20,480, and
    /// 262,144 (16 of 16,384) where protocol version 16 takes 65,535. The build is refused before
    /// proving.
    #[test]
    fn should_refuse_a_transition_over_the_size_limit_before_proving() {
        for platform_version in [
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ] {
            let protocol_version = platform_version.protocol_version;
            let limits = &platform_version.system_limits;
            let entries = largest_entries(platform_version);
            assert!(
                validate_private_document_create_entries(&entries, platform_version).is_valid()
            );
            match build_with_on(entries, platform_version) {
                Err(ProtocolError::ShieldedBuildError(message)) => assert!(
                    message.contains(&format!("maximum {}", limits.max_state_transition_size)),
                    "protocol version {protocol_version}: {message}"
                ),
                other => panic!(
                    "protocol version {protocol_version}: expected the size refusal, got {other:?}"
                ),
            }
        }
    }

    /// How many entries of the largest size the build fits in one transition at
    /// `platform_version`, with the two actions of a one-note spend and its proof, and the
    /// transition it builds with them. It tries from the most a transition appends down and
    /// takes the first count that builds; every larger count must be refused for its size, most
    /// of them before proving.
    fn build_the_most_largest_entries_that_fit(
        platform_version: &PlatformVersion,
    ) -> (usize, StateTransition) {
        let size_refusal = format!(
            "maximum {}",
            platform_version.system_limits.max_state_transition_size
        );
        let mut entries = largest_entries(platform_version);
        while !entries.is_empty() {
            let count = entries.len();
            match build_proving_with(entries.clone(), &TestProver, platform_version) {
                Ok((state_transition, _)) => return (count, state_transition),
                Err(ProtocolError::ShieldedBuildError(message))
                    if message.contains(&size_refusal) =>
                {
                    entries.pop();
                }
                other => {
                    panic!("{count} entries: expected a build or the size refusal, got {other:?}")
                }
            }
        }
        panic!(
            "no entry of the largest size fits a transition at protocol version {}",
            platform_version.protocol_version
        )
    }

    /// The most entries of the largest size that fit a transition with their two actions and
    /// its proof: two of 4,096 bytes in protocol version 15's 20,480, and three of 16,384 bytes
    /// in the 65,535 of protocol version 16 and later, as v16 notes 9 and 24 say. The count
    /// comes from the build, not from this test: the build proves and returns a transition
    /// within the size of a transition, and one entry more is refused for its size.
    #[test]
    fn should_build_a_transition_of_the_most_entries_of_the_largest_size_that_fit() {
        for (platform_version, expected) in [
            (
                PlatformVersion::get(15).expect("expected protocol version 15"),
                2,
            ),
            (PlatformVersion::latest(), 3),
        ] {
            let protocol_version = platform_version.protocol_version;
            let (count, state_transition) =
                build_the_most_largest_entries_that_fit(platform_version);
            assert_eq!(
                count, expected,
                "protocol version {protocol_version}: entries of the largest size that fit"
            );
            let size = state_transition
                .serialize_to_bytes()
                .expect("expected to serialize")
                .len() as u64;
            assert!(
                size <= platform_version.system_limits.max_state_transition_size,
                "protocol version {protocol_version}: {size} bytes"
            );
        }
    }

    /// A build in a bucket proves version 1, naming the bucket, whose bundle signs the sighash
    /// that binds it; the sighash of version 0 would not verify it.
    #[test]
    fn should_build_version_1_naming_the_bucket() {
        let platform_version = PlatformVersion::latest();
        let (fvk, ask) = keys();
        let (spend, anchor) = spend_with_its_anchor();
        let (state_transition, _) =
            build_private_document_create_from_shielded_pool_transition_in_bucket(
                vec![spend],
                Identifier::from([1u8; 32]),
                "privateContactRequest".to_string(),
                7,
                vec![BinaryData::new(vec![1u8; 585])],
                &test_orchard_address(),
                &fvk,
                &ask,
                anchor,
                &TestProver,
                platform_version,
            )
            .expect("a build in a bucket at the latest version");
        let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = state_transition
        else {
            panic!("expected a private document create");
        };
        let PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) = &transition else {
            panic!("expected version 1, got {transition:?}");
        };
        assert_eq!(v1.targets.len(), 1);
        assert_eq!(v1.targets[0].bucket, 7);
        assert_eq!(
            transition
                .extra_sighash_data(platform_version)
                .expect("sighash data")
                .len(),
            34
        );
    }

    /// A key exchange and the first contact request under it, as two targets of entries of
    /// different sizes in different contracts.
    fn two_targets() -> Vec<PrivateDocumentEntriesTarget> {
        vec![
            PrivateDocumentEntriesTarget {
                data_contract_id: Identifier::from([1u8; 32]),
                document_type_name: "keyExchange".to_string(),
                bucket: 201,
                entries: vec![BinaryData::new(vec![1u8; 1371])],
            },
            PrivateDocumentEntriesTarget {
                data_contract_id: Identifier::from([2u8; 32]),
                document_type_name: "privateContactRequestV2".to_string(),
                bucket: 0,
                entries: vec![BinaryData::new(vec![2u8; 784])],
            },
        ]
    }

    fn build_for_targets<P: OrchardProver>(
        targets: Vec<PrivateDocumentEntriesTarget>,
        prover: &P,
        platform_version: &PlatformVersion,
    ) -> Result<(StateTransition, Credits), ProtocolError> {
        let (fvk, ask) = keys();
        let (spend, anchor) = spend_with_its_anchor();
        build_private_document_create_from_shielded_pool_transition_for_targets(
            vec![spend],
            targets,
            &test_orchard_address(),
            &fvk,
            &ask,
            anchor,
            prover,
            platform_version,
        )
    }

    /// One bundle appends to several stores: the build proves version 1 naming every target in
    /// order, and pays one bundle and each entry at its own size, which is less than the two
    /// transitions that would append them apart by more than one bundle's base fee (the archive
    /// charge of the second transition's bytes is saved with it).
    #[test]
    fn should_build_one_transition_appending_to_several_targets() {
        let platform_version = PlatformVersion::latest();
        let (state_transition, fee) =
            build_for_targets(two_targets(), &TestProver, platform_version)
                .expect("a build for two targets at the latest version");
        let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = &state_transition
        else {
            panic!("expected a private document create");
        };
        let PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) = transition else {
            panic!("expected version 1, got {transition:?}");
        };
        assert_eq!(v1.targets, two_targets());
        assert_eq!(v1.value_balance, fee);
        assert_eq!(v1.actions.len(), 2);

        let flat = compute_private_document_create_targets_fee(
            2,
            &[(1, 1371), (1, 784)],
            platform_version,
        )
        .expect("flat fee");
        assert!(
            fee >= flat,
            "{fee} is the flat fee {flat} and the archive charge"
        );

        let apart: Credits = two_targets()
            .into_iter()
            .map(|target| {
                build_for_targets(vec![target], &TestProver, platform_version)
                    .expect("a build for one target")
                    .1
            })
            .sum();
        let base = compute_minimum_shielded_fee(2, platform_version).expect("base fee");
        assert!(
            apart - fee >= base,
            "together {fee}, apart {apart}: at least one base fee of {base} is saved"
        );
    }

    /// The sighash data commits to the targets in their order: another order, another bucket
    /// or one target fewer is other data, so the bundle pays for these appends and no others.
    #[test]
    fn should_bind_every_target_and_their_order_into_the_sighash() {
        let platform_version = PlatformVersion::latest();
        let data_of = |targets: Vec<PrivateDocumentEntriesTarget>| {
            let transition = PrivateDocumentCreateFromShieldedPoolTransition::V1(
                PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                    targets,
                    actions: vec![],
                    value_balance: 1,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                },
            );
            transition
                .extra_sighash_data(platform_version)
                .expect("sighash data")
        };
        let both = data_of(two_targets());
        assert_eq!(both.len(), 34);
        assert_eq!(&both[..2], &[29, 1]);

        let mut reordered = two_targets();
        reordered.reverse();
        let mut other_bucket = two_targets();
        other_bucket[0].bucket = 202;
        let mut other_entry = two_targets();
        other_entry[1].entries[0] = BinaryData::new(vec![3u8; 784]);
        let mut other_contract = two_targets();
        other_contract[1].data_contract_id = Identifier::from([3u8; 32]);
        let mut other_type = two_targets();
        other_type[1].document_type_name.push('s');
        let first_only = two_targets()[..1].to_vec();
        // An entry moved from one target to the other, with every byte of both lists kept
        let mut moved = two_targets();
        moved[1].entries.clear();
        moved[0].entries.push(BinaryData::new(vec![2u8; 784]));
        for (name, changed) in [
            ("reordered", reordered),
            ("another bucket", other_bucket),
            ("another entry", other_entry),
            ("another contract", other_contract),
            ("another type", other_type),
            ("one target fewer", first_only),
            ("an entry moved between targets", moved),
        ] {
            assert_ne!(data_of(changed), both, "{name}");
        }
    }

    /// The bytes a bundle of version 1 is signed over, built here by hand from the layout
    /// `private_document_create_targets_extra_sighash_data_v0` documents. Builders and nodes
    /// share that function, so nothing else notices when it changes, and every bundle a released
    /// client signs is refused from then on.
    #[test]
    fn should_sign_version_1_over_the_documented_layout() {
        let targets = two_targets();
        let mut preimage = 2u32.to_le_bytes().to_vec();
        for target in &targets {
            preimage.extend_from_slice(target.data_contract_id.as_slice());
            preimage.extend_from_slice(&(target.document_type_name.len() as u32).to_le_bytes());
            preimage.extend_from_slice(target.document_type_name.as_bytes());
            preimage.extend_from_slice(&target.bucket.to_le_bytes());
            preimage.extend_from_slice(&(target.entries.len() as u32).to_le_bytes());
            for entry in &target.entries {
                preimage.extend_from_slice(&(entry.len() as u32).to_le_bytes());
                preimage.extend_from_slice(entry.as_slice());
            }
        }
        let mut expected = vec![29, 1];
        expected.extend_from_slice(&Sha256::digest(&preimage));

        let transition = PrivateDocumentCreateFromShieldedPoolTransition::V1(
            PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                targets,
                actions: vec![],
                value_balance: 1,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
            },
        );
        assert_eq!(
            transition
                .extra_sighash_data(PlatformVersion::latest())
                .expect("sighash data"),
            expected
        );
    }

    /// Targets consensus refuses are refused before anything is proved, and so are targets at
    /// a protocol version without version 1.
    #[test]
    fn should_refuse_targets_consensus_refuses_before_proving() {
        let platform_version = PlatformVersion::latest();
        let mut same_store = two_targets();
        same_store[1] = PrivateDocumentEntriesTarget {
            entries: vec![BinaryData::new(vec![9u8; 1371])],
            ..same_store[0].clone()
        };
        let too_many: Vec<PrivateDocumentEntriesTarget> = (0..5)
            .map(|bucket| PrivateDocumentEntriesTarget {
                bucket,
                ..two_targets()[0].clone()
            })
            .collect();
        let mut mixed_sizes = two_targets();
        mixed_sizes[1].entries.push(BinaryData::new(vec![4u8; 783]));
        for (name, targets, of_target) in [
            ("no target", vec![], None),
            ("the same store twice", same_store, None),
            ("more targets than the limit", too_many, None),
            // The entries of a target are refused with the target they are in
            ("entries of two sizes in one target", mixed_sizes, Some(1)),
        ] {
            let refused = build_for_targets(targets, &UnreachableProver, platform_version);
            let Err(ProtocolError::ShieldedBuildError(message)) = refused else {
                panic!("{name}: {refused:?}");
            };
            assert_eq!(
                message.starts_with("target "),
                of_target.is_some(),
                "{name}: {message}"
            );
            if let Some(target_index) = of_target {
                assert!(
                    message.starts_with(&format!("target {target_index}: ")),
                    "{name}: {message}"
                );
            }
        }
        let before = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(build_for_targets(two_targets(), &UnreachableProver, before).is_err());
    }

    /// Version 1 does not exist at protocol version 15, so a build in a bucket is refused
    /// there before anything is proved.
    #[test]
    fn should_refuse_a_build_in_a_bucket_at_protocol_version_15() {
        let (fvk, ask) = keys();
        let (spend, anchor) = spend_with_its_anchor();
        let result = build_private_document_create_from_shielded_pool_transition_in_bucket(
            vec![spend],
            Identifier::from([1u8; 32]),
            "privateContactRequest".to_string(),
            1,
            vec![BinaryData::new(vec![1u8; 585])],
            &test_orchard_address(),
            &fvk,
            &ask,
            anchor,
            &UnreachableProver,
            PlatformVersion::get(15).expect("expected protocol version 15"),
        );
        assert!(
            matches!(result, Err(ProtocolError::UnknownVersionMismatch { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn should_refuse_to_build_when_the_notes_do_not_cover_the_fee() {
        let (fvk, ask) = keys();
        let err = build_private_document_create_from_shielded_pool_transition(
            vec![test_spendable_note(100)],
            Identifier::from([1u8; 32]),
            "privateContactRequest".to_string(),
            vec![BinaryData::new(vec![7u8; 585])],
            &test_orchard_address(),
            &fvk,
            &ask,
            Anchor::empty_tree(),
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("100 credits do not cover the fee");
        assert!(
            err.to_string().contains("exceeds total spendable value"),
            "{err}"
        );
    }
}
