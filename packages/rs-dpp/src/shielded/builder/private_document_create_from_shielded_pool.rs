use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{Anchor, FullViewingKey, SpendAuthorizingKey};

use crate::address_funds::OrchardAddress;
use crate::fee::Credits;
use crate::serialization::PlatformSerializable;
use crate::shielded::SerializedAction;
use crate::shielded::{
    compute_private_document_create_from_shielded_pool_fee,
    private_document_create_from_shielded_pool_extra_sighash_data,
    private_document_create_in_bucket_extra_sighash_data,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::validate_private_document_create_entries;
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use crate::state_transition::{validate_state_transition_size, StateTransition};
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
/// [`build_private_document_create_from_shielded_pool_transition_in_bucket`] names another.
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
        data_contract_id,
        document_type_name,
        None,
        entries,
        change_address,
        fvk,
        ask,
        anchor,
        prover,
        platform_version,
    )
}

/// [`build_private_document_create_from_shielded_pool_transition`], appending the entries to
/// bucket `bucket` of the type: version 1 of the transition, which names it and whose sighash
/// binds it (`private_document_create_in_bucket_extra_sighash_data`), from protocol version 16.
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
        data_contract_id,
        document_type_name,
        Some(bucket),
        entries,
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
    match bucket {
        None => PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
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
        Some(bucket) => PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_in_bucket(
            data_contract_id,
            document_type_name,
            bucket,
            entries,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
            platform_version,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn build<P: OrchardProver>(
    spends: Vec<SpendableNote>,
    data_contract_id: Identifier,
    document_type_name: String,
    bucket: Option<u16>,
    entries: Vec<BinaryData>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let (quote, change_amount) = plan(
        &spends,
        data_contract_id,
        &document_type_name,
        bucket,
        &entries,
        StateTransitionForm::Legacy,
        platform_version,
    )?;

    let extra_sighash_data = match bucket {
        None => private_document_create_from_shielded_pool_extra_sighash_data(
            &data_contract_id.to_buffer(),
            &document_type_name,
            &entries,
            platform_version,
        )?,
        Some(bucket) => private_document_create_in_bucket_extra_sighash_data(
            &data_contract_id.to_buffer(),
            &document_type_name,
            bucket,
            &entries,
            platform_version,
        )?,
    };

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

    let state_transition = transition_from_bundle(
        data_contract_id,
        document_type_name,
        bucket,
        entries,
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
        data_contract_id,
        document_type_name,
        None,
        entries,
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
        data_contract_id,
        document_type_name,
        Some(bucket),
        entries,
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
    data_contract_id: Identifier,
    document_type_name: String,
    bucket: Option<u16>,
    entries: Vec<BinaryData>,
    change_address: &OrchardAddress,
    fvk: &FullViewingKey,
    ask: &SpendAuthorizingKey,
    anchor: Anchor,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let (quote, change_amount) = plan(
        &spends,
        data_contract_id,
        &document_type_name,
        bucket,
        &entries,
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
            transition_from_bundle(
                data_contract_id,
                document_type_name.clone(),
                bucket,
                entries.clone(),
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

/// Checks a private document create of `entries` paid from `spends`, before anything is proved,
/// and returns its fee and the change. A transition that would be over the size limit even
/// without its proof is refused here.
fn plan(
    spends: &[SpendableNote],
    data_contract_id: Identifier,
    document_type_name: &str,
    bucket: Option<u16>,
    entries: &[BinaryData],
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<(Quote, u64), ProtocolError> {
    // The entries consensus refuses are refused here, before any proving.
    if let Some(error) = validate_private_document_create_entries(entries, platform_version)
        .errors
        .into_iter()
        .next()
    {
        return Err(ProtocolError::ShieldedBuildError(error.to_string()));
    }
    // Every entry now takes the first one's size, at most `max_private_document_entry_size`.
    let entry_size = entries.first().map(|entry| entry.len() as u32).unwrap_or(0);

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
    // Version 1 refused here, before anything is proved, where it does not exist
    let without_proof = transition_from_bundle(
        data_contract_id,
        document_type_name.to_owned(),
        bucket,
        entries.to_vec(),
        vec![placeholder_action; num_actions],
        0,
        [0; 32],
        vec![],
        [0; 64],
        platform_version,
    )?;
    check_size(&without_proof, platform_version)?;
    let fee = compute_private_document_create_from_shielded_pool_fee(
        num_actions,
        entries.len(),
        entry_size,
        platform_version,
    )?;
    let quote = PoolSpend::Document {
        name: document_type_name,
        bucket,
        entries,
    }
    .quote(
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
    Ok((quote, change_amount))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::archive_fee::private_document_create_fee;
    use crate::shielded::builder::test_helpers::{
        test_orchard_address, test_spendable_note, TestProver,
    };
    use crate::shielded::builder::OrchardProver;
    use crate::version::mocks::v9_test::TEST_PLATFORM_V9;
    use grovedb_commitment_tree::ExtractedNoteCommitment;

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
        for pv in [PlatformVersion::latest(), &TEST_PLATFORM_V9] {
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
        assert_eq!(v1.bucket, 7);
        assert_eq!(
            transition
                .extra_sighash_data(platform_version)
                .expect("sighash data")
                .len(),
            34
        );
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
