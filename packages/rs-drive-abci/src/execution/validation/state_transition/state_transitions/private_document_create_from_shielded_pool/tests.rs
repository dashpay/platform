use crate::execution::validation::state_transition::processor::v1::shielded_tests::notes;
use crate::execution::validation::state_transition::processor::v1::tests::archive_settlement::{
    assert_pool_spend, split::assert_exact_spend,
};
use crate::execution::validation::state_transition::state_transitions::shielded_common::compute_platform_sighash;
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_dummy_serialized_action, get_proving_key, insert_anchor_into_state,
    insert_dummy_encrypted_notes, process_transition, serialize_authorized_bundle_i64,
    set_pool_total_balance, setup_platform, setup_platform_at_protocol_version,
};
use crate::execution::validation::state_transition::state_transitions::tests::process_state_transitions;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::address_funds::OrchardAddress;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::data_contracts::SystemDataContract;
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::{BinaryData, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::pricing::{PoolSpend, SpendAmount};
use dpp::shielded::builder::{
    build_private_document_create_from_shielded_pool_transition,
    build_split_private_document_create_from_shielded_pool_transition, OrchardProver,
    SpendableNote,
};
use dpp::shielded::max_shielded_actions_per_transition;
use dpp::shielded::{
    compute_minimum_shielded_fee, compute_private_document_create_from_shielded_pool_fee,
    compute_private_document_create_targets_fee, SerializedAction,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::split_form::StateTransitionForm;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::TryFromPlatformVersioned;
use drive::drive::{Drive, RootTree};
use grovedb_commitment_tree::{
    Builder, BundleType, ClientMemoryCommitmentTree, DashMemo, ExtractedNoteCommitment,
    FullViewingKey, Note, NoteValue, Position, ProvingKey, RandomSeed, Retention, Rho, Scope,
    SpendAuthorizingKey, SpendingKey,
};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::SeedableRng;
use serde_json::json;

const NOTE_VALUE: u64 = 5_000_000_000;
const CONTRACT_ID: [u8; 32] = [7; 32];
const ENTRY_SIZE: u32 = 24;
/// A bundle with one spend and one change output carries two actions.
const BUNDLE_ACTIONS: usize = 2;

fn entries(count: u8, size: u32) -> Vec<BinaryData> {
    (0..count)
        .map(|i| BinaryData::new(vec![i + 1; size as usize]))
        .collect()
}

fn fee(entries: &[BinaryData]) -> u64 {
    fee_at(entries, PlatformVersion::latest())
}

fn fee_at(entries: &[BinaryData], platform_version: &PlatformVersion) -> u64 {
    compute_private_document_create_from_shielded_pool_fee(
        BUNDLE_ACTIONS,
        entries.len(),
        entries.first().map(|e| e.len() as u32).unwrap_or(0),
        platform_version,
    )
    .expect("fee")
}

fn transition(
    data_contract_id: Identifier,
    document_type_name: &str,
    entries: Vec<BinaryData>,
    actions: Vec<SerializedAction>,
    value_balance: u64,
    anchor: [u8; 32],
    proof: Vec<u8>,
    binding_signature: [u8; 64],
) -> StateTransition {
    PrivateDocumentCreateFromShieldedPoolTransition::V0(
        PrivateDocumentCreateFromShieldedPoolTransitionV0 {
            data_contract_id,
            document_type_name: document_type_name.to_string(),
            entries,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
        },
    )
    .into()
}

/// A transition whose bundle is never proven: for the checks that run before the proof.
fn dummy_transition(entries: Vec<BinaryData>, value_balance: u64) -> StateTransition {
    transition(
        Identifier::from(CONTRACT_ID),
        "secret",
        entries,
        vec![create_dummy_serialized_action()],
        value_balance,
        [42u8; 32],
        vec![7u8; 100],
        [0u8; 64],
    )
}

/// A transition with a real bundle (one note of `NOTE_VALUE` in, its change out) paying the
/// fee for `entries`, whose sighash binds `data_contract_id`, `document_type_name` and the
/// entries. Returns it with its anchor.
fn proven_transition(
    data_contract_id: Identifier,
    document_type_name: &str,
    entries: Vec<BinaryData>,
) -> (StateTransition, [u8; 32]) {
    proven_transition_in(data_contract_id, document_type_name, None, entries)
}

/// [`proven_transition`], of version 1 naming `bucket` when it is given, its sighash binding
/// the bucket too.
fn proven_transition_in(
    data_contract_id: Identifier,
    document_type_name: &str,
    bucket: Option<u16>,
    entries: Vec<BinaryData>,
) -> (StateTransition, [u8; 32]) {
    proven_transition_at(
        data_contract_id,
        document_type_name,
        bucket,
        entries,
        PlatformVersion::latest(),
    )
}

/// [`proven_transition_in`], paying the fee `platform_version` charges.
fn proven_transition_at(
    data_contract_id: Identifier,
    document_type_name: &str,
    bucket: Option<u16>,
    entries: Vec<BinaryData>,
    platform_version: &PlatformVersion,
) -> (StateTransition, [u8; 32]) {
    let appended = match bucket {
        None => Appended::ToType {
            data_contract_id,
            document_type_name: document_type_name.to_string(),
            entries,
        },
        Some(bucket) => Appended::ToTargets(vec![PrivateDocumentEntriesTarget {
            data_contract_id,
            document_type_name: document_type_name.to_string(),
            bucket,
            entries,
        }]),
    };
    proven(appended, platform_version)
}

/// A transition of version 1 with a real bundle paying the fee for `targets`, whose sighash
/// binds every one of them in order. Returns it with its anchor.
fn proven_transition_for_targets(
    targets: Vec<PrivateDocumentEntriesTarget>,
) -> (StateTransition, [u8; 32]) {
    proven(Appended::ToTargets(targets), PlatformVersion::latest())
}

/// What a test's transition appends: version 0's one type, or version 1's targets.
enum Appended {
    ToType {
        data_contract_id: Identifier,
        document_type_name: String,
        entries: Vec<BinaryData>,
    },
    ToTargets(Vec<PrivateDocumentEntriesTarget>),
}

impl Appended {
    /// The fee before the archive charge.
    fn flat_fee(&self, platform_version: &PlatformVersion) -> u64 {
        match self {
            Self::ToType { entries, .. } => fee_at(entries, platform_version),
            Self::ToTargets(targets) => targets_fee_at(targets, platform_version),
        }
    }

    /// The transition appending this, with the bundle's parts.
    fn transition(
        &self,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    ) -> PrivateDocumentCreateFromShieldedPoolTransition {
        match self {
            Self::ToType {
                data_contract_id,
                document_type_name,
                entries,
            } => PrivateDocumentCreateFromShieldedPoolTransition::V0(
                PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                    data_contract_id: *data_contract_id,
                    document_type_name: document_type_name.clone(),
                    entries: entries.clone(),
                    actions,
                    value_balance,
                    anchor,
                    proof,
                    binding_signature,
                },
            ),
            Self::ToTargets(targets) => PrivateDocumentCreateFromShieldedPoolTransition::V1(
                PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                    targets: targets.clone(),
                    actions,
                    value_balance,
                    anchor,
                    proof,
                    binding_signature,
                },
            ),
        }
    }
}

/// The fee, before the archive charge, of one bundle appending to `targets`.
fn targets_fee_at(
    targets: &[PrivateDocumentEntriesTarget],
    platform_version: &PlatformVersion,
) -> u64 {
    let sizes: Vec<(usize, u32)> = targets
        .iter()
        .map(|target| {
            (
                target.entries.len(),
                target.entries.first().map(|e| e.len() as u32).unwrap_or(0),
            )
        })
        .collect();
    compute_private_document_create_targets_fee(BUNDLE_ACTIONS, &sizes, platform_version)
        .expect("fee")
}

thread_local! {
    /// Tells the notes apart that the transitions of one test spend.
    static NOTE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// A transition appending `appended` with a real bundle (one note of `NOTE_VALUE` in, its
/// change out) paying exactly the fee `platform_version` charges, signed over the sighash the
/// transition's version commits to. Returns it with its anchor.
fn proven(appended: Appended, platform_version: &PlatformVersion) -> (StateTransition, [u8; 32]) {
    let spend = match &appended {
        Appended::ToType {
            document_type_name,
            entries,
            ..
        } => PoolSpend::Document {
            name: document_type_name,
            bucket: None,
            entries,
        },
        Appended::ToTargets(targets) => PoolSpend::DocumentTargets(targets),
    };
    let fee = spend
        .quote(
            BUNDLE_ACTIONS,
            appended.flat_fee(platform_version),
            SpendAmount::Net(0),
            StateTransitionForm::Legacy,
            platform_version,
        )
        .unwrap()
        .fee;
    let mut rng = StdRng::seed_from_u64(NOTE.get().into());
    let pk = get_proving_key();

    let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let recipient = fvk.address_at(0u32, Scope::External);
    let ask = SpendAuthorizingKey::from(&sk);

    let mut rho_bytes = [0u8; 32];
    rho_bytes[0] = 1 + NOTE.get();
    let rho = Rho::from_bytes(&rho_bytes).unwrap();
    let rseed = RandomSeed::from_bytes([42u8; 32], &rho).unwrap();
    let note = Note::from_parts(recipient, NoteValue::from_raw(NOTE_VALUE), rho, rseed).unwrap();

    let cmx = ExtractedNoteCommitment::from(note.commitment());
    let mut tree = ClientMemoryCommitmentTree::new(100);
    tree.append(cmx.to_bytes(), Retention::Marked).unwrap();
    tree.checkpoint(0u32).unwrap();
    let anchor = tree.anchor().unwrap();
    let merkle_path = tree.witness(Position::from(0u64), 0).unwrap().unwrap();

    let mut builder = Builder::<DashMemo>::new(BundleType::DEFAULT, anchor);
    builder.add_spend(fvk.clone(), note, merkle_path).unwrap();
    builder
        .add_output(
            None,
            recipient,
            NoteValue::from_raw(NOTE_VALUE - fee),
            [0u8; 36],
        )
        .unwrap();
    let (unauthorized, _) = builder.build::<i64>(&mut rng).unwrap().unwrap();

    // What the transition's version commits to beside the bundle, which does not depend on
    // the bundle's own parts
    let extra_sighash_data = appended
        .transition(vec![], 0, [0; 32], vec![], [0; 64])
        .extra_sighash_data(platform_version)
        .expect("sighash data");
    let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
    let sighash = compute_platform_sighash(&bundle_commitment, &extra_sighash_data);
    let proven = unauthorized.create_proof(pk, &mut rng).unwrap();
    let bundle = proven.apply_signatures(rng, sighash, &[ask]).unwrap();

    let (actions, value_balance, anchor, proof, binding_signature) =
        serialize_authorized_bundle_i64(&bundle);
    assert_eq!(actions.len(), BUNDLE_ACTIONS);
    assert_eq!(value_balance as u64, fee, "the bundle pays exactly the fee");
    let st = appended
        .transition(
            actions,
            value_balance as u64,
            anchor,
            proof,
            binding_signature,
        )
        .into();
    (st, anchor)
}

/// Registers the contract of [`register_contract`], its private `secret` type spreading its
/// entries over `buckets`, as a contract carries it from protocol version 16: as typed
/// definitions, the only form that declares buckets.
fn register_contract_in_buckets(
    platform: &TempPlatform<MockCoreRPCLike>,
    buckets: u16,
) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let contract = DataContract::from_value(
        dpp::platform_value::to_value(json!({
            "$formatVersion": "1",
            "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
            "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
            "version": 1,
            "documentSchemas": {
                "secret": {
                    "type": "object",
                    "private": { "entrySize": ENTRY_SIZE },
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "accountReference": { "type": "u32", "position": 0 }
                    },
                    "additionalProperties": false
                }
            }
        }))
        .expect("the contract converts"),
        true,
        platform_version,
    )
    .expect("the contract registers");
    let mut definitions =
        DataContractInSerializationFormat::try_from_platform_versioned(contract, platform_version)
            .expect("the contract serializes")
            .try_as_definitions(platform_version)
            .expect("the schemas read as definitions");
    match definitions.document_definitions.get_mut("secret") {
        Some(DocumentTypeDefinition::V0(secret)) => {
            secret.private.as_mut().expect("private").buckets = Some(buckets)
        }
        other => panic!("expected the secret type's definition, got {other:?}"),
    }
    let contract = DataContract::try_from_platform_versioned(
        DataContractInSerializationFormat::V3(definitions),
        true,
        &mut vec![],
        platform_version,
    )
    .expect("the contract registers");
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to register the contract");
    contract
}

/// Registers the contract holding the private `secret` type of `ENTRY_SIZE`-byte entries and
/// the public `note` type.
fn register_contract(platform: &TempPlatform<MockCoreRPCLike>) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let contract = DataContract::from_value(
        dpp::platform_value::to_value(json!({
            "$formatVersion": "1",
            "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
            "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
            "version": 1,
            "documentSchemas": {
                "secret": {
                    "type": "object",
                    "private": { "entrySize": ENTRY_SIZE },
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "accountReference": {
                            "type": "integer", "minimum": 0, "maximum": 4294967295u64,
                            "position": 0
                        }
                    },
                    "additionalProperties": false
                },
                "note": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "additionalProperties": false
                }
            }
        }))
        .expect("the contract converts"),
        true,
        platform_version,
    )
    .expect("the contract registers");
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to register the contract");
    contract
}

/// The contract of [`register_closed_contract`].
const CLOSED_CONTRACT_ID: [u8; 32] = [6; 32];

/// Registers a contract whose private `retired` type of `ENTRY_SIZE`-byte entries is closed
/// to new entries (`creationRestrictionMode` 2, nobody creates), as a private type may declare
/// from protocol version 16.
fn register_closed_contract(platform: &TempPlatform<MockCoreRPCLike>) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let contract = DataContract::from_value(
        dpp::platform_value::to_value(json!({
            "$formatVersion": "1",
            "id": Identifier::from(CLOSED_CONTRACT_ID).to_string(Encoding::Base58),
            "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
            "version": 1,
            "documentSchemas": {
                "retired": {
                    "type": "object",
                    "private": { "entrySize": ENTRY_SIZE },
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "creationRestrictionMode": 2,
                    "properties": {
                        "accountReference": {
                            "type": "integer", "minimum": 0, "maximum": 4294967295u64,
                            "position": 0
                        }
                    },
                    "additionalProperties": false
                }
            }
        }))
        .expect("the contract converts"),
        true,
        platform_version,
    )
    .expect("the contract registers");
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to register the contract");
    contract
}

/// Seeds the pool the spend needs: enough notes for the minimum-notes floor, the bundle's
/// anchor and the pool's total balance, booked into system credits.
fn seed_pool(platform: &TempPlatform<MockCoreRPCLike>, anchor: &[u8; 32]) {
    insert_dummy_encrypted_notes(platform, 250);
    insert_anchor_into_state(platform, anchor);
    set_pool_total_balance(platform, NOTE_VALUE);
}

fn single_unpaid_error(
    platform: &TempPlatform<MockCoreRPCLike>,
    st: StateTransition,
) -> ConsensusError {
    let result = process_transition(platform, st, PlatformVersion::latest());
    match result.execution_results().as_slice() {
        [StateTransitionExecutionResult::UnpaidConsensusError(error)] => error.clone(),
        results => panic!("expected one unpaid refusal, got {results:?}"),
    }
}

// ==========================================
// Success, fee, conservation, proof
// ==========================================

#[test]
fn should_append_the_entries_behind_the_block_header_and_pay_exactly_the_fee() {
    let platform_version = PlatformVersion::latest();
    let platform = setup_platform();
    let contract = register_contract(&platform);
    let entries = entries(3, ENTRY_SIZE);
    let (st, anchor) = proven_transition(contract.id(), "secret", entries.clone());
    seed_pool(&platform, &anchor);

    let credits_before = platform
        .drive
        .calculate_total_credits_balance(None, &platform_version.drive)
        .expect("total credits before");
    assert!(
        credits_before.ok().expect("no overflow"),
        "fixture must start balanced"
    );

    {
        let guard_bytes = st.serialize_to_bytes().expect("serialize for guard");
        crate::test::helpers::state_mutation_guard::assert_check_tx_valid_at_all_levels(
            &platform,
            &guard_bytes,
            "private document create from shielded pool",
        );
    }

    let block_info = BlockInfo {
        height: 7,
        time_ms: 1_700_000_000_000,
        ..Default::default()
    };
    let platform_state = platform.state.load();
    let (fee_results, _) = process_state_transitions(&platform, &[st], block_info, &platform_state);
    let fee = fee(&entries) + fee_results[0].archive_fee;
    assert_eq!(
        fee_results[0].total_base_fee(),
        fee,
        "the pool-paid fee must be booked exactly"
    );

    let credits_after = platform
        .drive
        .calculate_total_credits_balance(None, &platform_version.drive)
        .expect("total credits after");
    assert!(
        credits_after.ok().expect("no overflow"),
        "credits must stay balanced: {credits_after}"
    );
    assert_eq!(
        credits_after.total_credits_in_platform, credits_before.total_credits_in_platform,
        "paying the fee from the pool must not mint or burn system credits"
    );
    assert_eq!(
        credits_before.total_in_shielded_balances - credits_after.total_in_shielded_balances,
        fee as i64,
        "the pool must lose exactly the fee"
    );

    let secret = contract
        .document_type_for_name("secret")
        .expect("the secret type");
    let page = platform
        .drive
        .fetch_private_document_entries(CONTRACT_ID, secret, 0, 0, None, platform_version)
        .expect("expected to read the store");
    assert_eq!(page.total_count, 3);
    for (i, (stored, entry)) in page.entries.iter().zip(&entries).enumerate() {
        assert_eq!(stored.position, i as u64);
        assert_eq!(stored.block_height, 7);
        assert_eq!(stored.block_time_ms, 1_700_000_000_000);
        assert_eq!(stored.data, entry.to_vec());
    }
}

/// Prove that genesis installed all 256 stores and that an opaque exchange reaches only
/// the bucket named by its shielded transition, at the ordinary private entry fee.
#[test]
fn should_append_a_private_key_exchange_to_the_last_bucket() {
    let platform_version = PlatformVersion::latest();
    let platform = setup_platform();
    let contract = load_system_data_contract(SystemDataContract::KeyExchange, platform_version)
        .expect("key exchange contract");
    let document_type = contract
        .document_type_for_name(key_exchange::NAME)
        .expect("keyExchange");
    let entries = entries(1, key_exchange::ENTRY_SIZE);
    let (st, anchor) = proven_transition_in(
        contract.id(),
        key_exchange::NAME,
        Some(255),
        entries.clone(),
    );
    seed_pool(&platform, &anchor);
    let block = BlockInfo {
        height: 3,
        time_ms: 1_700_000_000_123,
        ..Default::default()
    };
    let (fee_results, _) =
        process_state_transitions(&platform, &[st], block, &platform.state.load());
    assert_eq!(
        fee_results[0].total_base_fee(),
        fee(&entries) + fee_results[0].archive_fee
    );
    // A wallet can verify the counts before deciding which pages to download. Use
    // the same multi-key proof as getPathElements, in batches below the query limit.
    let path = vec![
        vec![RootTree::DataContractDocuments as u8],
        contract.id().to_vec(),
        vec![1],
        key_exchange::NAME.as_bytes().to_vec(),
    ];
    let keys: Vec<_> = (0..=u8::MAX).map(|bucket| vec![bucket]).collect();
    let root = platform
        .drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .value
        .expect("root");
    for batch in keys.chunks(64) {
        let proof = platform
            .drive
            .prove_elements(path.clone(), batch.to_vec(), None, platform_version)
            .expect("prove store counts");
        let (proved_root, stores) =
            Drive::verify_elements(&proof, path.clone(), batch.to_vec(), platform_version)
                .expect("verify store counts");
        assert_eq!(proved_root, root);
        for key in batch {
            let store = stores[key].as_ref().expect("genesis created this store");
            assert_eq!(
                store.non_merk_entry_count(),
                Some(u64::from(key[0] == 255)),
                "bucket {key:?}"
            );
        }
    }
    // A restored wallet judges both keys at the entry's append time. Verify that
    // time and height from the same proof as the ciphertext.
    let proof = platform
        .drive
        .prove_private_document_entries(
            contract.id().to_buffer(),
            document_type,
            255,
            0,
            platform_version,
        )
        .expect("prove changed bucket");
    let (page_root, page) = Drive::verify_private_document_entries(
        &proof,
        contract.id().to_buffer(),
        document_type,
        255,
        0,
        platform_version,
    )
    .expect("verify changed bucket");
    assert_eq!(page_root, root);
    assert_eq!(page.total_count, 1);
    assert_eq!(page.entries[0].block_height, block.height);
    assert_eq!(page.entries[0].block_time_ms, block.time_ms);
    assert_eq!(page.entries[0].data, entries[0].to_vec());
}

#[test]
fn should_refuse_a_short_private_key_exchange() {
    let platform = setup_platform();
    let (st, anchor) = proven_transition_in(
        SystemDataContract::KeyExchange.id(),
        key_exchange::NAME,
        Some(1),
        entries(1, key_exchange::ENTRY_SIZE - 1),
    );
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::PrivateDocumentEntrySizeMismatchError(e))
            if e.entry_size() == key_exchange::ENTRY_SIZE && e.size() == key_exchange::ENTRY_SIZE - 1
    );
}

/// DashPay's `privateContactRequest` is a private type of 589-byte entries. At protocol
/// version 15, whose DashPay is v3, a transition appending entries to it executes and leaves
/// them in the store.
#[test]
fn should_append_private_contact_requests_to_dashpay_at_protocol_version_15() {
    append_private_contact_requests_to_dashpay(15);
}

/// DashPay v4 keeps `privateContactRequest` as v3 has it and still takes new entries of it
/// from protocol version 16, beside `privateContactRequestV2`: it carries the key Core pays
/// while Core has no post-quantum addresses.
#[test]
fn should_append_private_contact_requests_to_dashpay_from_protocol_version_16() {
    append_private_contact_requests_to_dashpay(PlatformVersion::latest().protocol_version);
}

fn append_private_contact_requests_to_dashpay(protocol_version: u32) {
    let platform_version = PlatformVersion::get(protocol_version).expect("the protocol version");
    let platform = setup_platform_at_protocol_version(protocol_version);
    let dashpay =
        load_system_data_contract(SystemDataContract::Dashpay, platform_version).expect("DashPay");
    let private_contact_request = dashpay
        .document_type_for_name("privateContactRequest")
        .expect("the privateContactRequest type");
    let entry_size = private_contact_request
        .private_document()
        .expect("privateContactRequest is private")
        .entry_size();
    assert_eq!(entry_size, 589);

    let entries = entries(2, entry_size);
    let (st, anchor) = proven_transition_at(
        dashpay.id(),
        "privateContactRequest",
        None,
        entries.clone(),
        platform_version,
    );
    seed_pool(&platform, &anchor);
    let platform_state = platform.state.load();
    let (fee_results, _) = process_state_transitions(
        &platform,
        &[st],
        BlockInfo {
            height: 3,
            time_ms: 1_700_000_000_000,
            ..Default::default()
        },
        &platform_state,
    );
    assert_eq!(
        fee_results[0].total_base_fee(),
        fee_at(&entries, platform_version) + fee_results[0].archive_fee
    );

    let page = platform
        .drive
        .fetch_private_document_entries(
            dashpay.id().to_buffer(),
            private_contact_request,
            0,
            0,
            None,
            platform_version,
        )
        .expect("expected to read DashPay's store");
    assert_eq!(page.total_count, 2);
    assert_eq!(
        page.entries
            .iter()
            .map(|stored| stored.data.clone())
            .collect::<Vec<_>>(),
        entries
            .iter()
            .map(|entry| entry.to_vec())
            .collect::<Vec<_>>()
    );
}

/// A private type that declares `creationRestrictionMode` 2 (nobody creates) keeps the entries
/// already in its store and takes no new one: an append, valid in every other respect, is
/// refused without a fee and the store stays empty.
#[test]
fn should_refuse_an_append_to_a_private_type_closed_to_new_entries() {
    let platform_version = PlatformVersion::latest();
    let platform = setup_platform();
    let contract = register_closed_contract(&platform);
    let retired = contract
        .document_type_for_name("retired")
        .expect("the retired type");

    let (st, anchor) = proven_transition(contract.id(), "retired", entries(2, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::BasicError(BasicError::DocumentCreationNotAllowedError(error))
            if error.to_string().contains("retired")
    );

    let page = platform
        .drive
        .fetch_private_document_entries(
            contract.id().to_buffer(),
            retired,
            0,
            0,
            None,
            platform_version,
        )
        .expect("expected to read the closed type's store");
    assert_eq!(page.total_count, 0);
}

/// DashPay v4's `privateContactRequestV2` (registered at genesis from protocol version 16)
/// takes 784-byte entries in each of its 256 buckets: a transition appending one to the last
/// bucket executes, leaves it there and in no other bucket, and pays the private entry fee
/// for one 784-byte entry, pinned here.
#[test]
fn should_append_a_private_contact_request_v2_to_dashpay() {
    let platform_version = PlatformVersion::latest();
    let platform = setup_platform();
    let dashpay = load_system_data_contract(SystemDataContract::Dashpay, platform_version)
        .expect("DashPay v4");
    let request = dashpay
        .document_type_for_name("privateContactRequestV2")
        .expect("the privateContactRequestV2 type");
    let private = request
        .private_document()
        .expect("privateContactRequestV2 is private");
    assert_eq!(private.entry_size(), 784);
    assert_eq!(private.buckets(), 256);

    let entries = entries(1, private.entry_size());
    assert_eq!(fee(&entries), 146_498_400);
    let (st, anchor) = proven_transition_in(
        dashpay.id(),
        "privateContactRequestV2",
        Some(255),
        entries.clone(),
    );
    seed_pool(&platform, &anchor);
    let platform_state = platform.state.load();
    let (fee_results, _) = process_state_transitions(
        &platform,
        &[st],
        BlockInfo {
            height: 3,
            time_ms: 1_700_000_000_000,
            ..Default::default()
        },
        &platform_state,
    );
    assert_eq!(
        fee_results[0].total_base_fee(),
        fee(&entries) + fee_results[0].archive_fee
    );

    for (bucket, count) in [(255, 1), (0, 0), (254, 0)] {
        let page = platform
            .drive
            .fetch_private_document_entries(
                dashpay.id().to_buffer(),
                request,
                bucket,
                0,
                None,
                platform_version,
            )
            .expect("expected to read DashPay's store");
        assert_eq!(page.total_count, count, "bucket {bucket}");
        if count == 1 {
            assert_eq!(page.entries[0].data, entries[0].to_vec());
        }
    }
}

#[test]
fn should_prove_the_spent_nullifiers_as_the_affected_state() {
    let platform_version = PlatformVersion::latest();
    let platform = setup_platform();
    let contract = register_contract(&platform);
    let (st, anchor) = proven_transition(contract.id(), "secret", entries(1, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    let StateTransition::PrivateDocumentCreateFromShieldedPool(
        PrivateDocumentCreateFromShieldedPoolTransition::V0(v0),
    ) = &st
    else {
        panic!("expected a private document create");
    };
    let expected_nullifiers: Vec<Vec<u8>> =
        v0.actions.iter().map(|a| a.nullifier.to_vec()).collect();

    let platform_state = platform.state.load();
    process_state_transitions(
        &platform,
        &[st.clone()],
        BlockInfo::default(),
        &platform_state,
    );

    let proof_bytes = platform
        .drive
        .prove_state_transition(&st, None, platform_version)
        .expect("prove")
        .into_data()
        .expect("proof data");
    let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
        &st,
        &BlockInfo::default(),
        &proof_bytes,
        &|_| Ok(None),
        platform_version,
    )
    .expect("verify");
    assert_ne!(root_hash, [0u8; 32]);
    // The spent nullifiers name the notes paying the fee, not the entries, so a competing create
    // spending the same notes for other entries leaves the same evidence.
    assert!(
        !outcome.is_execution_proved(),
        "a private document create proof must be classified as affected state, got {outcome:?}"
    );
    let result = outcome.into_result();
    let StateTransitionProofResult::VerifiedShieldedNullifiers(statuses) = result else {
        panic!("expected VerifiedShieldedNullifiers, got {result:?}");
    };
    assert_eq!(
        statuses
            .iter()
            .map(|(nf, _)| nf.clone())
            .collect::<Vec<_>>(),
        expected_nullifiers
    );
    assert!(statuses.iter().all(|(_, spent)| *spent));
}

struct Prover;

impl OrchardProver for Prover {
    fn proving_key(&self) -> &ProvingKey {
        get_proving_key()
    }
}

/// The SDK builder's transition goes through block processing as is: the fee it returns is the
/// bundle's value balance and the fee for the bundle's actual action count, and its entries are
/// appended.
#[test]
fn should_execute_the_transition_the_sdk_builder_builds() {
    execute_sdk_builder(PlatformVersion::latest());
}

#[test]
fn should_settle_shielded_document_archive_fee() {
    let pv = PlatformVersion::latest();
    execute_sdk_builder(pv);
    let p = setup_platform();
    let contract = register_contract(&p);
    let n = max_shielded_actions_per_transition(pv) as usize;
    let inputs = notes(n as u8);
    inputs.record_in(&p);
    let (st, _) = build_private_document_create_from_shielded_pool_transition(
        (0..n).map(|i| inputs.note(i)).collect(),
        contract.id(),
        "secret".into(),
        entries(2, ENTRY_SIZE),
        &inputs.change_address(),
        &inputs.full_viewing_key,
        &inputs.spend_authorizing_key,
        inputs.anchor,
        &Prover,
        pv,
    )
    .unwrap();
    let flat =
        compute_private_document_create_from_shielded_pool_fee(n, 2, ENTRY_SIZE, pv).unwrap();
    assert_pool_spend(&p, st, flat, 0, true, pv);
}

fn execute_sdk_builder(platform_version: &PlatformVersion) {
    let platform = setup_platform();
    let contract = register_contract(&platform);

    let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let address = fvk.address_at(0u32, Scope::External);
    let mut rho_bytes = [0u8; 32];
    rho_bytes[0] = 1;
    let rho = Rho::from_bytes(&rho_bytes).unwrap();
    let rseed = RandomSeed::from_bytes([42u8; 32], &rho).unwrap();
    let note = Note::from_parts(address, NoteValue::from_raw(NOTE_VALUE), rho, rseed).unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment());
    let mut tree = ClientMemoryCommitmentTree::new(100);
    tree.append(cmx.to_bytes(), Retention::Marked).unwrap();
    tree.checkpoint(0u32).unwrap();
    let anchor = tree.anchor().unwrap();
    let merkle_path = tree.witness(Position::from(0u64), 0).unwrap().unwrap();
    let change_address = OrchardAddress::from_raw_bytes(&address.to_raw_address_bytes())
        .expect("valid orchard address bytes");

    let entries = entries(2, ENTRY_SIZE);
    let (st, fee) = build_private_document_create_from_shielded_pool_transition(
        vec![SpendableNote { note, merkle_path }],
        contract.id(),
        "secret".to_string(),
        entries.clone(),
        &change_address,
        &fvk,
        &ask,
        anchor,
        &Prover,
        platform_version,
    )
    .expect("the builder builds the transition");
    let StateTransition::PrivateDocumentCreateFromShieldedPool(
        PrivateDocumentCreateFromShieldedPoolTransition::V0(v0),
    ) = &st
    else {
        panic!("expected a private document create");
    };
    assert_eq!(v0.value_balance, fee, "the value balance is the fee");
    if platform_version.dpp.methods.archive_fee.is_some() {
        seed_pool(&platform, &anchor.to_bytes());
        let flat = compute_private_document_create_from_shielded_pool_fee(
            v0.actions.len(),
            2,
            ENTRY_SIZE,
            platform_version,
        )
        .unwrap();
        assert_pool_spend(&platform, st, flat, 0, true, platform_version);
        return;
    }
    assert_eq!(
        fee,
        compute_private_document_create_from_shielded_pool_fee(
            v0.actions.len(),
            2,
            ENTRY_SIZE,
            platform_version,
        )
        .expect("fee"),
        "the fee is the one for the bundle's actual action count"
    );
    seed_pool(&platform, &anchor.to_bytes());

    let platform_state = platform.state.load();
    let (fee_results, _) =
        process_state_transitions(&platform, &[st], BlockInfo::default(), &platform_state);
    assert_eq!(fee_results[0].total_base_fee(), fee);
    let secret = contract
        .document_type_for_name("secret")
        .expect("the secret type");
    let page = platform
        .drive
        .fetch_private_document_entries(CONTRACT_ID, secret, 0, 0, None, platform_version)
        .expect("expected to read the store");
    assert_eq!(
        page.entries
            .iter()
            .map(|stored| stored.data.clone())
            .collect::<Vec<_>>(),
        entries
            .iter()
            .map(|entry| entry.to_vec())
            .collect::<Vec<_>>()
    );
}

// ==========================================
// Refusals, all unpaid
// ==========================================

#[test]
fn should_refuse_the_transition_before_protocol_version_15() {
    let platform = setup_platform_at_protocol_version(14);
    let entries = entries(1, ENTRY_SIZE);
    let value_balance = fee(&entries);
    let result = process_transition(
        &platform,
        dummy_transition(entries, value_balance),
        PlatformVersion::get(14).expect("protocol version 14"),
    );
    assert_matches!(
        result.execution_results().as_slice(),
        [StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::StateTransitionNotActiveError(error)
        ))] if error.state_transition_type().starts_with("PrivateDocumentCreateFromShieldedPool")
    );
}

#[test]
fn should_refuse_a_value_balance_below_or_above_the_fee() {
    let platform = setup_platform();
    let entries = entries(2, ENTRY_SIZE);
    // The fee check reads the action count: the dummy bundle has one action.
    let exact = compute_private_document_create_from_shielded_pool_fee(
        1,
        2,
        ENTRY_SIZE,
        PlatformVersion::latest(),
    )
    .expect("fee");
    let exact = exact
        + dummy_transition(entries.clone(), exact)
            .serialize_to_bytes()
            .unwrap()
            .len() as u64
            * 6_750;
    assert_matches!(
        single_unpaid_error(&platform, dummy_transition(entries.clone(), exact - 1)),
        ConsensusError::StateError(StateError::InsufficientShieldedFeeError(_))
    );
    assert_matches!(
        single_unpaid_error(&platform, dummy_transition(entries, exact + 1)),
        ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
    );
}

#[test]
fn should_refuse_two_entries_that_are_the_same_before_the_proof() {
    let platform = setup_platform();
    let entries = vec![
        BinaryData::new(vec![1u8; ENTRY_SIZE as usize]),
        BinaryData::new(vec![1u8; ENTRY_SIZE as usize]),
    ];
    let value_balance = fee(&entries);
    assert_matches!(
        single_unpaid_error(&platform, dummy_transition(entries, value_balance)),
        ConsensusError::BasicError(BasicError::DuplicatePrivateDocumentEntryError(_))
    );
}

#[test]
fn should_refuse_entries_changed_after_the_bundle_was_signed() {
    let platform = setup_platform();
    let contract = register_contract(&platform);
    let (mut st, anchor) = proven_transition(contract.id(), "secret", entries(2, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    let StateTransition::PrivateDocumentCreateFromShieldedPool(
        PrivateDocumentCreateFromShieldedPoolTransition::V0(v0),
    ) = &mut st
    else {
        panic!("expected a private document create");
    };
    let mut changed = v0.entries[1].to_vec();
    changed[0] ^= 1;
    v0.entries[1] = BinaryData::new(changed);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
    );
}

#[test]
fn should_refuse_a_target_that_is_no_private_type_taking_the_entries() {
    let platform = setup_platform();
    let contract = register_contract(&platform);

    let (st, anchor) = proven_transition(
        Identifier::from([9u8; 32]),
        "secret",
        entries(1, ENTRY_SIZE),
    );
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::DataContractNotFoundError(_))
    );

    let (st, _) = proven_transition(contract.id(), "missing", entries(1, ENTRY_SIZE));
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::BasicError(BasicError::InvalidDocumentTypeError(_))
    );

    let (st, _) = proven_transition(contract.id(), "note", entries(1, ENTRY_SIZE));
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::DocumentTypeNotPrivateError(e))
            if e.document_type_name() == "note"
    );

    let (st, _) = proven_transition(contract.id(), "secret", entries(1, ENTRY_SIZE + 1));
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::PrivateDocumentEntrySizeMismatchError(e))
            if e.entry_size() == ENTRY_SIZE && e.size() == ENTRY_SIZE + 1
    );
}

// ==========================================
// Buckets (protocol version 16)
// ==========================================

/// How many entries bucket `bucket` of the `secret` type of `contract` holds.
fn bucket_count(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    bucket: u16,
) -> u64 {
    platform
        .drive
        .fetch_private_document_entries(
            CONTRACT_ID,
            contract
                .document_type_for_name("secret")
                .expect("the secret type"),
            bucket,
            0,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected to read the bucket")
        .total_count
}

/// A transition of version 1 appends its entries to the bucket it names and to no other, and
/// one of version 0 appends to bucket 0 of the same type.
#[test]
fn should_append_to_the_bucket_a_version_1_transition_names() {
    let platform = setup_platform();
    let contract = register_contract_in_buckets(&platform, 16);
    let (st, anchor) =
        proven_transition_in(contract.id(), "secret", Some(5), entries(3, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    let platform_state = platform.state.load();
    let (fee_results, _) =
        process_state_transitions(&platform, &[st], BlockInfo::default(), &platform_state);
    assert_eq!(
        fee_results[0].total_base_fee(),
        fee(&entries(3, ENTRY_SIZE)) + fee_results[0].archive_fee
    );
    assert_eq!(bucket_count(&platform, &contract, 5), 3);
    for bucket in [0, 4, 6, 15] {
        assert_eq!(
            bucket_count(&platform, &contract, bucket),
            0,
            "bucket {bucket}"
        );
    }
}

/// A bucket the type does not have is refused before execution, without a fee, as every
/// other check of the target is.
#[test]
fn should_refuse_a_bucket_the_type_does_not_have() {
    let platform = setup_platform();
    let contract = register_contract_in_buckets(&platform, 16);
    let (st, anchor) =
        proven_transition_in(contract.id(), "secret", Some(16), entries(1, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::PrivateDocumentBucketNotFoundError(e))
            if e.buckets() == 16 && e.bucket() == 16
    );
    // A type without buckets has bucket 0 alone
    let platform = setup_platform();
    let contract = register_contract(&platform);
    let (st, anchor) =
        proven_transition_in(contract.id(), "secret", Some(1), entries(1, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::PrivateDocumentBucketNotFoundError(e))
            if e.buckets() == 1 && e.bucket() == 1
    );
}

/// The bucket is bound into the bundle's sighash: a relay that moves a signed transition to
/// another bucket breaks its proof.
#[test]
fn should_refuse_a_bucket_changed_after_the_bundle_was_signed() {
    let platform = setup_platform();
    let contract = register_contract_in_buckets(&platform, 16);
    let (mut st, anchor) =
        proven_transition_in(contract.id(), "secret", Some(5), entries(1, ENTRY_SIZE));
    seed_pool(&platform, &anchor);
    let StateTransition::PrivateDocumentCreateFromShieldedPool(
        PrivateDocumentCreateFromShieldedPoolTransition::V1(v1),
    ) = &mut st
    else {
        panic!("expected a private document create of version 1");
    };
    v1.targets[0].bucket = 6;
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
    );
}

// ==========================================
// Several targets (protocol version 16)
// ==========================================

fn target(
    data_contract_id: Identifier,
    document_type_name: &str,
    bucket: u16,
    entries: Vec<BinaryData>,
) -> PrivateDocumentEntriesTarget {
    PrivateDocumentEntriesTarget {
        data_contract_id,
        document_type_name: document_type_name.to_string(),
        bucket,
        entries,
    }
}

/// One transition appends a key exchange to the key exchange contract and the first contact
/// request to DashPay: two contracts, two entry sizes, one bundle. Both land in the same
/// block, each in the store its target names and in no other, and the fee is one bundle and
/// the two entries, which is what the two transitions that append them apart pay, less one
/// bundle's base fee and the archive fee of the second transition's own bytes.
#[test]
fn should_append_a_key_exchange_and_the_first_contact_request_in_one_transition() {
    let platform_version = PlatformVersion::latest();
    let platform = setup_platform();
    let key_exchanges =
        load_system_data_contract(SystemDataContract::KeyExchange, platform_version)
            .expect("key exchange contract");
    let dashpay = load_system_data_contract(SystemDataContract::Dashpay, platform_version)
        .expect("DashPay v4");
    let exchange = entries(1, key_exchange::ENTRY_SIZE);
    let request = entries(1, 784);
    let targets = vec![
        target(
            key_exchanges.id(),
            key_exchange::NAME,
            201,
            exchange.clone(),
        ),
        target(dashpay.id(), "privateContactRequestV2", 77, request.clone()),
    ];
    let flat_fee = targets_fee_at(&targets, platform_version);
    let base_fee = compute_minimum_shielded_fee(BUNDLE_ACTIONS, platform_version).expect("base");
    assert_eq!(flat_fee, fee(&exchange) + fee(&request) - base_fee);
    assert_eq!(flat_fee, 194_940_600);

    let (st, anchor) = proven_transition_for_targets(targets);
    seed_pool(&platform, &anchor);
    let block = BlockInfo {
        height: 3,
        time_ms: 1_700_000_000_123,
        ..Default::default()
    };
    let (fee_results, _) =
        process_state_transitions(&platform, &[st], block, &platform.state.load());
    assert_eq!(
        fee_results[0].total_base_fee(),
        flat_fee + fee_results[0].archive_fee
    );

    for (contract, name, appended_to, other, entry) in [
        (
            &key_exchanges,
            key_exchange::NAME,
            201u16,
            77u16,
            &exchange[0],
        ),
        (&dashpay, "privateContactRequestV2", 77, 201, &request[0]),
    ] {
        let document_type = contract.document_type_for_name(name).expect("the type");
        let page = |bucket| {
            platform
                .drive
                .fetch_private_document_entries(
                    contract.id().to_buffer(),
                    document_type,
                    bucket,
                    0,
                    None,
                    platform_version,
                )
                .expect("expected to read the store")
        };
        let appended = page(appended_to);
        assert_eq!(appended.total_count, 1, "{name}");
        assert_eq!(appended.entries[0].data, entry.to_vec(), "{name}");
        assert_eq!(appended.entries[0].block_height, block.height, "{name}");
        assert_eq!(appended.entries[0].block_time_ms, block.time_ms, "{name}");
        assert_eq!(page(other).total_count, 0, "{name}: bucket {other}");
    }
}

/// Several targets of one contract: each bucket takes its own entries, in its own number.
#[test]
fn should_append_to_several_buckets_of_one_type_in_one_transition() {
    let platform = setup_platform();
    let contract = register_contract_in_buckets(&platform, 16);
    let targets = vec![
        target(contract.id(), "secret", 5, entries(2, ENTRY_SIZE)),
        target(contract.id(), "secret", 0, entries(1, ENTRY_SIZE)),
        target(contract.id(), "secret", 15, entries(3, ENTRY_SIZE)),
    ];
    let flat_fee = targets_fee_at(&targets, PlatformVersion::latest());
    let (st, anchor) = proven_transition_for_targets(targets);
    seed_pool(&platform, &anchor);
    let platform_state = platform.state.load();
    let (fee_results, _) =
        process_state_transitions(&platform, &[st], BlockInfo::default(), &platform_state);
    assert_eq!(
        fee_results[0].total_base_fee(),
        flat_fee + fee_results[0].archive_fee
    );
    for (bucket, count) in [(5, 2), (0, 1), (15, 3), (1, 0), (14, 0)] {
        assert_eq!(
            bucket_count(&platform, &contract, bucket),
            count,
            "bucket {bucket}"
        );
    }
}

/// One target the state refuses refuses the whole transition, without a fee, and nothing is
/// appended to the targets before it: a bucket the type does not have, a type the contract
/// does not have, entries of another size than the type takes, and a contract that does not
/// exist.
#[test]
fn should_append_nothing_when_one_target_is_refused() {
    let platform = setup_platform();
    let contract = register_contract_in_buckets(&platform, 16);
    let good = || target(contract.id(), "secret", 3, entries(1, ENTRY_SIZE));

    let (st, anchor) = proven_transition_for_targets(vec![
        good(),
        target(contract.id(), "secret", 16, entries(1, ENTRY_SIZE)),
    ]);
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::PrivateDocumentBucketNotFoundError(e))
            if e.bucket() == 16
    );

    let (st, _) = proven_transition_for_targets(vec![
        good(),
        target(contract.id(), "missing", 0, entries(1, ENTRY_SIZE)),
    ]);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::BasicError(BasicError::InvalidDocumentTypeError(_))
    );

    let (st, _) = proven_transition_for_targets(vec![
        good(),
        target(contract.id(), "secret", 4, entries(1, ENTRY_SIZE + 1)),
    ]);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::PrivateDocumentEntrySizeMismatchError(e))
            if e.entry_size() == ENTRY_SIZE && e.size() == ENTRY_SIZE + 1
    );

    let (st, _) = proven_transition_for_targets(vec![
        good(),
        target(
            Identifier::from([9u8; 32]),
            "secret",
            0,
            entries(1, ENTRY_SIZE),
        ),
    ]);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::DataContractNotFoundError(_))
    );

    // A type closed to new entries is refused behind an open one too, not only as the one
    // target of a transition
    let platform_version = PlatformVersion::latest();
    let closed_contract = register_closed_contract(&platform);
    let closed = closed_contract
        .document_type_for_name("retired")
        .expect("the retired type");
    let (st, _) = proven_transition_for_targets(vec![
        good(),
        target(closed_contract.id(), "retired", 0, entries(1, ENTRY_SIZE)),
    ]);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::BasicError(BasicError::DocumentCreationNotAllowedError(error))
            if error.to_string().contains("retired")
    );
    let page = platform
        .drive
        .fetch_private_document_entries(
            closed_contract.id().to_buffer(),
            closed,
            0,
            0,
            None,
            platform_version,
        )
        .expect("expected to read the closed type's store");
    assert_eq!(page.total_count, 0);

    for bucket in [3, 4] {
        assert_eq!(
            bucket_count(&platform, &contract, bucket),
            0,
            "bucket {bucket}"
        );
    }
}

/// Each target is checked whole before the next, so the first target that is refused gives
/// the refusal, whichever of its checks refuses it: a type that takes no new entries, the
/// last check of a target, is reported before a later target's missing contract, one of the
/// first. With the two targets the other way round, the missing contract is reported.
#[test]
fn should_report_the_first_target_that_is_refused() {
    let platform = setup_platform();
    let closed_contract = register_closed_contract(&platform);
    let closed = || target(closed_contract.id(), "retired", 0, entries(1, ENTRY_SIZE));
    let missing = || {
        target(
            Identifier::from([9u8; 32]),
            "secret",
            0,
            entries(1, ENTRY_SIZE),
        )
    };

    let (st, anchor) = proven_transition_for_targets(vec![closed(), missing()]);
    seed_pool(&platform, &anchor);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::BasicError(BasicError::DocumentCreationNotAllowedError(error))
            if error.to_string().contains("retired")
    );

    let (st, _) = proven_transition_for_targets(vec![missing(), closed()]);
    assert_matches!(
        single_unpaid_error(&platform, st),
        ConsensusError::StateError(StateError::DataContractNotFoundError(_))
    );
}

/// The checks of the targets that need no state run before the proof: more targets than the
/// limit, and two targets naming the same store.
#[test]
fn should_refuse_too_many_targets_and_a_store_named_twice_before_the_proof() {
    let platform = setup_platform();
    let unproven = |targets: Vec<PrivateDocumentEntriesTarget>| -> StateTransition {
        let value_balance = targets_fee_at(&targets, PlatformVersion::latest());
        PrivateDocumentCreateFromShieldedPoolTransition::V1(
            PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                targets,
                actions: vec![create_dummy_serialized_action()],
                value_balance,
                anchor: [42u8; 32],
                proof: vec![7u8; 100],
                binding_signature: [0u8; 64],
            },
        )
        .into()
    };
    let contract_id = Identifier::from(CONTRACT_ID);
    let five: Vec<_> = (0..5)
        .map(|bucket| target(contract_id, "secret", bucket, entries(1, ENTRY_SIZE)))
        .collect();
    assert_matches!(
        single_unpaid_error(&platform, unproven(five)),
        ConsensusError::BasicError(BasicError::InvalidPrivateDocumentTargetCountError(e))
            if e.target_count() == 5 && e.max_target_count() == 4
    );
    assert_matches!(
        single_unpaid_error(
            &platform,
            unproven(vec![
                target(contract_id, "secret", 2, entries(1, ENTRY_SIZE)),
                target(contract_id, "secret", 2, entries(2, ENTRY_SIZE)),
            ])
        ),
        ConsensusError::BasicError(BasicError::DuplicatePrivateDocumentTargetError(e))
            if e.first_index() == 0 && e.target_index() == 1
    );
    assert_matches!(
        single_unpaid_error(&platform, unproven(vec![])),
        ConsensusError::BasicError(BasicError::InvalidPrivateDocumentTargetCountError(_))
    );
}

/// Every target is bound into the bundle's sighash, in order: a relay that drops a target,
/// swaps two, or moves an entry from one to the other breaks the proof.
#[test]
fn should_refuse_targets_changed_after_the_bundle_was_signed() {
    let platform = setup_platform();
    let contract = register_contract_in_buckets(&platform, 16);
    let targets = || {
        vec![
            target(contract.id(), "secret", 5, entries(1, ENTRY_SIZE)),
            target(
                contract.id(),
                "secret",
                9,
                vec![BinaryData::new(vec![9u8; ENTRY_SIZE as usize])],
            ),
        ]
    };
    let (signed, anchor) = proven_transition_for_targets(targets());
    seed_pool(&platform, &anchor);
    type Change = fn(&mut PrivateDocumentCreateFromShieldedPoolTransitionV1);
    let changes: [(&str, Change); 4] = [
        ("a target dropped", |v1| {
            v1.targets.pop();
        }),
        ("a target moved to another bucket", |v1| {
            v1.targets[1].bucket = 10
        }),
        ("two targets swapped", |v1| v1.targets.swap(0, 1)),
        ("an entry moved to the other target", |v1| {
            let first = v1.targets[0].entries[0].clone();
            let second = v1.targets[1].entries[0].clone();
            v1.targets[0].entries[0] = second;
            v1.targets[1].entries[0] = first;
        }),
    ];
    for (name, change) in changes {
        let mut st = signed.clone();
        let StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1),
        ) = &mut st
        else {
            panic!("expected a private document create of version 1");
        };
        change(v1);
        // The fee is checked before the proof, and dropping a target lowers the fee the
        // transition owes, so that change is refused for a value balance above the fee
        let refusal = single_unpaid_error(&platform, st);
        let expected = if name == "a target dropped" {
            matches!(
                refusal,
                ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
            )
        } else {
            matches!(
                refusal,
                ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
            )
        };
        assert!(expected, "{name}: {refusal:?}");
    }
    for bucket in [5, 9] {
        assert_eq!(
            bucket_count(&platform, &contract, bucket),
            0,
            "bucket {bucket}"
        );
    }
}

/// Version 1 exists from protocol version 16: at protocol version 15 it is refused without a
/// fee, before any proof is verified.
#[test]
fn should_refuse_version_1_before_protocol_version_16() {
    let platform = setup_platform_at_protocol_version(15);
    let entries = entries(1, ENTRY_SIZE);
    let value_balance = fee(&entries);
    let st: StateTransition = PrivateDocumentCreateFromShieldedPoolTransition::V1(
        PrivateDocumentCreateFromShieldedPoolTransitionV1 {
            targets: vec![PrivateDocumentEntriesTarget {
                data_contract_id: Identifier::from(CONTRACT_ID),
                document_type_name: "secret".to_string(),
                bucket: 0,
                entries,
            }],
            actions: vec![create_dummy_serialized_action()],
            value_balance,
            anchor: [42u8; 32],
            proof: vec![7u8; 100],
            binding_signature: [0u8; 64],
        },
    )
    .into();
    let result = process_transition(
        &platform,
        st,
        PlatformVersion::get(15).expect("protocol version 15"),
    );
    assert_matches!(
        result.execution_results().as_slice(),
        [StateTransitionExecutionResult::UnpaidConsensusError(
            ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
        )]
    );
}

#[test]
fn should_verify_split_archive_settlement_for_a_private_document() {
    let pv = &TEST_PLATFORM_V8;
    let p = setup_platform();
    let contract = register_contract(&p);
    let inputs = notes(1);
    inputs.record_in(&p);
    let (raw, _) = build_split_private_document_create_from_shielded_pool_transition(
        vec![inputs.note(0)],
        contract.id(),
        "secret".into(),
        entries(2, ENTRY_SIZE),
        &inputs.change_address(),
        &inputs.full_viewing_key,
        &inputs.spend_authorizing_key,
        inputs.anchor,
        &Prover,
        pv,
    )
    .unwrap();
    let flat =
        compute_private_document_create_from_shielded_pool_fee(2, 2, ENTRY_SIZE, pv).unwrap();
    assert_exact_spend(&p, raw, flat, 0);
}

/// The ledger sees all that could be in their way, so they need not share the little room of those
/// that nobody might pay for.
#[test]
fn should_order_private_documents_like_all_others() {
    use crate::execution::engine::order_rules::tests::{picks, standing};
    use crate::execution::engine::order_rules::Standing;
    use dpp::dashcore::hashes::Hash;
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform_at_protocol_version(platform_version.protocol_version);
    platform
        .core_rpc
        .expect_get_best_chain_lock()
        .returning(|| {
            Ok(dpp::dashcore::ChainLock {
                block_height: 1,
                block_hash: dpp::dashcore::BlockHash::all_zeros(),
                signature: [0; 96].into(),
            })
        });
    let dashpay = load_system_data_contract(SystemDataContract::Dashpay, platform_version).unwrap();
    insert_dummy_encrypted_notes(&platform, 250);
    set_pool_total_balance(&platform, NOTE_VALUE * 10);
    let mut requests = Vec::new();
    for note in 0..4 {
        NOTE.set(note);
        let (request, anchor) = proven_transition_at(
            dashpay.id(),
            "privateContactRequest",
            None,
            entries(1, 589),
            platform_version,
        );
        // Nobody knows the anchor of the last one.
        if note < 3 {
            insert_anchor_into_state(&platform, &anchor);
        }
        requests.push(request.serialize_to_bytes().unwrap());
    }
    assert_eq!(standing(&platform, &requests[0]), Standing::Funded);
    assert_eq!(
        picks(&platform, &requests, &[], &[]),
        [true, true, true, false]
    );
}
