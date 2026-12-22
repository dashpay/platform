use super::batch::snapshot;
use crate::native;
use crate::utils::getters::VecU8ToUint8Array;
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::AddressNonce;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::query::ContractLookupFn;
use js_sys::{Object, Reflect, Uint8Array};
use serde::Serialize;
use serde_wasm_bindgen::{from_value, to_value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

// Import the partial identity serialization function from the identity module
use crate::identity::verify_identity_keys_by_identity_id::partial_identity_to_js;

/// Computed state root and proof contents. No quorum signature is checked.
/// Authenticate rootHash and the producer metadata independently before use.
#[wasm_bindgen]
pub struct VerifyStateTransitionWasExecutedWithProofResult {
    root_hash: Vec<u8>,
    guarantee: StateTransitionProofGuarantee,
    batch: bool,
    proof_result: JsValue,
    owner_balance: Option<u64>,
}

#[wasm_bindgen]
impl VerifyStateTransitionWasExecutedWithProofResult {
    /// The computed GroveDB root. This verifier does not authenticate a quorum signature.
    #[wasm_bindgen(getter = rootHash)]
    pub fn root_hash(&self) -> Uint8Array {
        self.root_hash.to_uint8array()
    }

    /// Preserve the original snake_case property for existing callers.
    #[wasm_bindgen(getter = root_hash)]
    pub fn legacy_root_hash(&self) -> Uint8Array {
        self.root_hash()
    }

    #[wasm_bindgen(getter, unchecked_return_type = "'ExecutionProved' | 'AffectedState'")]
    pub fn guarantee(&self) -> String {
        self.guarantee.to_string()
    }

    #[wasm_bindgen(getter = batchFinalState, unchecked_return_type = "VerifiedBatchFinalState | undefined")]
    pub fn batch_final_state(&self) -> JsValue {
        if self.batch {
            self.proof_result.clone()
        } else {
            JsValue::UNDEFINED
        }
    }

    /// The credit balance of the transition's owner at the proof height, when
    /// the proof carried it (from protocol version 14, for owned fee-paying
    /// transitions), as a decimal string; `undefined` otherwise. A snapshot at
    /// the proof's block.
    #[wasm_bindgen(getter, js_name = ownerBalance, unchecked_return_type = "string | undefined")]
    pub fn owner_balance(&self) -> JsValue {
        match self.owner_balance {
            Some(owner_balance) => JsValue::from_str(&owner_balance.to_string()),
            None => JsValue::UNDEFINED,
        }
    }

    /// Whether the proof established that this specific transition executed.
    /// When `false`, `proof_result` is a verified snapshot of the state the
    /// transition affects at the proof's block (transition families whose
    /// proofs cannot be bound to execution: balance top-ups, credit
    /// transfers/withdrawals, address funds movements, shields, no-history
    /// token operations, document deletes from protocol version 16), NOT
    /// evidence that the transition executed.
    #[wasm_bindgen(getter)]
    pub fn execution_proved(&self) -> bool {
        self.guarantee == StateTransitionProofGuarantee::ExecutionProved
    }

    #[wasm_bindgen(getter)]
    pub fn proof_result(&self) -> JsValue {
        self.proof_result.clone()
    }
}

/// Computes a root from a state proof, including generation 2 merged batches.
/// Verify the quorum signature separately. A batch authenticates affected state only.
#[wasm_bindgen(js_name = "verifyStateTransitionWasExecutedWithProof")]
pub fn verify_state_transition_was_executed_with_proof(
    state_transition_js: &JsValue,
    block_height: u64,
    block_time_ms: u64,
    block_core_height: u32,
    proof: &Uint8Array,
    known_contracts_js: &JsValue,
    platform_version_number: u32,
) -> Result<VerifyStateTransitionWasExecutedWithProofResult, JsValue> {
    let proof_vec = proof.to_vec();

    // Parse state transition from JS
    let state_transition = parse_state_transition(state_transition_js)?;

    // Create block info
    let block_info = BlockInfo {
        time_ms: block_time_ms,
        height: block_height,
        core_height: block_core_height,
        epoch: Default::default(),
    };

    // Parse known contracts from JS object
    let known_contracts = parse_known_contracts(known_contracts_js)?;

    // Create contract lookup function
    let contract_lookup_fn: Box<ContractLookupFn> =
        Box::new(move |identifier: &Identifier| Ok(known_contracts.get(identifier).cloned()));

    let platform_version = PlatformVersion::get(platform_version_number)
        .map_err(|e| JsValue::from_str(&format!("Invalid platform version: {:?}", e)))?;

    let (root_hash, outcome) = native::verify_state_transition_was_executed_with_proof(
        &state_transition,
        &block_info,
        &proof_vec,
        contract_lookup_fn.as_ref(),
        platform_version,
    )
    .map_err(|e| JsValue::from_str(&format!("Verification failed: {:?}", e)))?;

    let guarantee = outcome.guarantee();
    let owner_balance = outcome.owner_balance();

    // Convert proof result to JS value
    let proof_result_js = convert_proof_result_to_js(outcome.result())?;

    Ok(VerifyStateTransitionWasExecutedWithProofResult {
        root_hash: root_hash.to_vec(),
        guarantee,
        batch: matches!(
            outcome.result(),
            StateTransitionProofResult::VerifiedBatchFinalState(_)
        ),
        proof_result: proof_result_js,
        owner_balance,
    })
}

/// The root hash a contract create, update or merged batch computes to, with no contract
/// built; `undefined` for a transition of any other kind.
///
/// `verifyStateTransitionWasExecutedWithProof` builds the contract such a proof carries
/// before it returns, so before its caller can check the root hash against a signed one. A
/// caller that checks the root hash itself calls this first, checks the root hash it gives,
/// and verifies the proof after: the contract is then built from a proof the network signed.
#[wasm_bindgen(js_name = "verifyStateTransitionProofRootBeforeContractBuild")]
pub fn verify_state_transition_proof_root_before_contract_build(
    state_transition_js: &JsValue,
    proof: &Uint8Array,
    platform_version_number: u32,
) -> Result<Option<Uint8Array>, JsValue> {
    let state_transition = parse_state_transition(state_transition_js)?;
    let platform_version = PlatformVersion::get(platform_version_number)
        .map_err(|e| JsValue::from_str(&format!("Invalid platform version: {:?}", e)))?;
    let root_hash = crate::native::verify_state_transition_proof_root_before_contract_build(
        &state_transition,
        &proof.to_vec(),
        platform_version,
    )
    .map_err(|e| JsValue::from_str(&format!("Verification failed: {:?}", e)))?;
    Ok(root_hash.map(|root_hash| root_hash.to_uint8array()))
}

fn parse_state_transition(state_transition_js: &JsValue) -> Result<StateTransition, JsValue> {
    // Parse the state transition from JS value
    // The JS side should provide the state transition as a JS object
    from_value::<StateTransition>(state_transition_js.clone())
        .map_err(|e| JsValue::from_str(&format!("Failed to parse state transition: {:?}", e)))
}

fn parse_known_contracts(
    known_contracts_js: &JsValue,
) -> Result<HashMap<Identifier, Arc<DataContract>>, JsValue> {
    let mut contracts = HashMap::new();

    if known_contracts_js.is_null() || known_contracts_js.is_undefined() {
        return Ok(contracts);
    }

    let obj: Object = known_contracts_js
        .clone()
        .dyn_into()
        .map_err(|_| JsValue::from_str("known_contracts must be an object"))?;

    let keys = Object::keys(&obj);

    for i in 0..keys.length() {
        let key = keys.get(i);
        let key_str = key
            .as_string()
            .ok_or_else(|| JsValue::from_str("Contract ID must be a string"))?;

        // Parse identifier from hex string
        use dpp::platform_value::string_encoding::Encoding;
        let identifier = Identifier::from_string(&key_str, Encoding::Hex)
            .map_err(|e| JsValue::from_str(&format!("Invalid contract ID: {:?}", e)))?;

        let contract_js =
            Reflect::get(&obj, &key).map_err(|_| JsValue::from_str("Failed to get contract"))?;

        let contract: DataContract = from_value(contract_js)
            .map_err(|e| JsValue::from_str(&format!("Failed to parse contract: {:?}", e)))?;

        let (embedded_id, contract) =
            bind_known_contract(identifier, contract).map_err(|error| JsValue::from_str(&error))?;
        contracts.insert(embedded_id, contract);
    }

    Ok(contracts)
}

fn bind_known_contract(
    identifier: Identifier,
    contract: DataContract,
) -> Result<(Identifier, Arc<DataContract>), String> {
    let embedded_id = contract.id();
    if identifier != embedded_id {
        return Err(format!(
            "Contract key {} does not match embedded contract ID {}",
            identifier, embedded_id
        ));
    }

    Ok((embedded_id, Arc::new(contract)))
}

fn convert_proof_result_to_js(
    proof_result: &StateTransitionProofResult,
) -> Result<JsValue, JsValue> {
    // Convert the proof result to a JS object
    // This will need to handle the various StateTransitionProofResult variants
    let obj = Object::new();

    match proof_result {
        StateTransitionProofResult::VerifiedBatchFinalState(state) => {
            return snapshot(state)
                .map_err(|e| JsValue::from_str(&e.to_string()))?
                .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .map_err(Into::into);
        }
        StateTransitionProofResult::VerifiedDataContract(_contract) => {
            Reflect::set(
                &obj,
                &JsValue::from_str("type"),
                &JsValue::from_str("VerifiedDataContract"),
            )
            .map_err(|_| JsValue::from_str("Failed to set type"))?;

            let contract_js = to_value(_contract).map_err(|e| {
                JsValue::from_str(&format!("Failed to serialize data contract: {:?}", e))
            })?;
            Reflect::set(&obj, &JsValue::from_str("dataContract"), &contract_js)
                .map_err(|_| JsValue::from_str("Failed to set dataContract"))?;
        }
        StateTransitionProofResult::VerifiedIdentity(_identity) => {
            Reflect::set(
                &obj,
                &JsValue::from_str("type"),
                &JsValue::from_str("VerifiedIdentity"),
            )
            .map_err(|_| JsValue::from_str("Failed to set type"))?;

            let identity_js = to_value(_identity).map_err(|e| {
                JsValue::from_str(&format!("Failed to serialize identity: {:?}", e))
            })?;
            Reflect::set(&obj, &JsValue::from_str("identity"), &identity_js)
                .map_err(|_| JsValue::from_str("Failed to set identity"))?;
        }
        StateTransitionProofResult::VerifiedDocuments(_documents) => {
            Reflect::set(
                &obj,
                &JsValue::from_str("type"),
                &JsValue::from_str("VerifiedDocuments"),
            )
            .map_err(|_| JsValue::from_str("Failed to set type"))?;

            let documents_js = to_value(_documents).map_err(|e| {
                JsValue::from_str(&format!("Failed to serialize documents: {:?}", e))
            })?;
            Reflect::set(&obj, &JsValue::from_str("documents"), &documents_js)
                .map_err(|_| JsValue::from_str("Failed to set documents"))?;
        }
        StateTransitionProofResult::VerifiedPartialIdentity(_partial_identity) => {
            Reflect::set(
                &obj,
                &JsValue::from_str("type"),
                &JsValue::from_str("VerifiedPartialIdentity"),
            )
            .map_err(|_| JsValue::from_str("Failed to set type"))?;

            let partial_identity_js = partial_identity_to_js(_partial_identity)?;
            Reflect::set(
                &obj,
                &JsValue::from_str("partialIdentity"),
                &partial_identity_js,
            )
            .map_err(|_| JsValue::from_str("Failed to set partialIdentity"))?;
        }
        // An identity create from a producer whose proof names the keys it creates: those
        // keys, the balance and the revision, not the identity's whole key set
        StateTransitionProofResult::VerifiedCreatedIdentity(created_identity) => {
            Reflect::set(
                &obj,
                &JsValue::from_str("type"),
                &JsValue::from_str("VerifiedCreatedIdentity"),
            )
            .map_err(|_| JsValue::from_str("Failed to set type"))?;

            let partial_identity_js = partial_identity_to_js(created_identity)?;
            Reflect::set(
                &obj,
                &JsValue::from_str("partialIdentity"),
                &partial_identity_js,
            )
            .map_err(|_| JsValue::from_str("Failed to set partialIdentity"))?;
        }
        // An identity create from addresses, as `VerifiedCreatedIdentity`, with what its
        // addresses hold
        StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(
            created_identity,
            address_infos,
        ) => {
            set_property(
                &obj,
                "type",
                &JsValue::from_str("VerifiedCreatedIdentityWithAddressInfos"),
            )?;
            set_property(
                &obj,
                "partialIdentity",
                &partial_identity_to_js(created_identity)?,
            )?;
            set_property(&obj, "addressInfos", &address_infos_to_js(address_infos)?)?;
        }
        // An identity create from the shielded pool, as `VerifiedCreatedIdentity`, with whether
        // each funding nullifier is spent
        StateTransitionProofResult::VerifiedCreatedIdentityWithShieldedNullifiers(
            created_identity,
            nullifiers,
        ) => {
            set_property(
                &obj,
                "type",
                &JsValue::from_str("VerifiedCreatedIdentityWithShieldedNullifiers"),
            )?;
            set_property(
                &obj,
                "partialIdentity",
                &partial_identity_to_js(created_identity)?,
            )?;
            set_property(&obj, "nullifiers", &nullifiers_to_js(nullifiers)?)?;
        }
        _ => {
            Reflect::set(
                &obj,
                &JsValue::from_str("type"),
                &JsValue::from_str("Unknown"),
            )
            .map_err(|_| JsValue::from_str("Failed to set type"))?;

            Reflect::set(
                &obj,
                &JsValue::from_str("message"),
                &JsValue::from_str("This proof result type is not yet implemented"),
            )
            .map_err(|_| JsValue::from_str("Failed to set message"))?;
        }
    }

    Ok(obj.into())
}

fn set_property(obj: &Object, name: &str, value: &JsValue) -> Result<(), JsValue> {
    Reflect::set(obj, &JsValue::from_str(name), value)
        .map(|_| ())
        .map_err(|_| JsValue::from_str(&format!("Failed to set {name}")))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What each address holds, keyed by the address's bytes in hex: its nonce and its credits as
/// a decimal string, or `null` for an address that holds nothing.
fn address_infos_to_js(
    address_infos: &BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    for (address, info) in address_infos {
        let value = match info {
            Some((nonce, credits)) => {
                let entry = Object::new();
                set_property(&entry, "nonce", &JsValue::from(*nonce))?;
                set_property(&entry, "credits", &JsValue::from_str(&credits.to_string()))?;
                entry.into()
            }
            None => JsValue::NULL,
        };
        set_property(&obj, &to_hex(&address.to_bytes()), &value)?;
    }
    Ok(obj.into())
}

/// Whether each nullifier is spent, keyed by the nullifier in hex.
fn nullifiers_to_js(nullifiers: &[(Vec<u8>, bool)]) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    for (nullifier, spent) in nullifiers {
        set_property(&obj, &to_hex(nullifier), &JsValue::from_bool(*spent))?;
    }
    Ok(obj.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::tests::fixtures::get_data_contract_fixture;

    #[test]
    fn rejects_known_contract_under_an_alias_identifier() {
        let platform_version = PlatformVersion::latest();
        let contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let alias = Identifier::new([0x5a; 32]);
        assert_ne!(alias, contract.id());

        let error = bind_known_contract(alias, contract).expect_err("alias must be rejected");

        assert!(error.contains("does not match embedded contract ID"));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod merged_tests {
    use super::*;
    use crate::native::verify_state_transition_proof_root_before_contract_build;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use dpp::state_transition::batch_transition::batched_transition::TokenTransition;
    use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use drive::drive::RootTree;
    use drive::grovedb::Element;
    use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;

    #[test]
    fn should_compute_the_root_and_owner_balance_for_a_real_merged_batch_proof() {
        let mut version = PlatformVersion::latest().clone();
        version.system_limits.max_transitions_in_documents_batch = 2;
        let drive = setup_drive_with_initial_state_structure(Some(&version));
        let json = serde_json::from_str(include_str!(
            "../../../rs-drive/tests/supporting_files/contract/tokens/token-example-contract.json"
        ))
        .unwrap();
        let contract = Arc::new(DataContract::from_json(json, true, &version).unwrap());
        let block = BlockInfo::default();
        drive
            .apply_contract(&contract, block, true, None, None, &version)
            .unwrap();
        let owner = Identifier::new([37; 32]);
        drive
            .grove
            .insert(
                &[&[RootTree::Balances as u8][..]][..],
                owner.as_bytes(),
                Element::new_sum_item(1234),
                None,
                None,
                &version.drive.grove_version,
            )
            .unwrap()
            .unwrap();
        let transitions = [1u8, 2]
            .into_iter()
            .map(|nonce| {
                TokenTransition::Mint(
                    TokenMintTransitionV0 {
                        base: TokenBaseTransitionV0 {
                            identity_contract_nonce: nonce.into(),
                            token_contract_position: 0,
                            data_contract_id: contract.id(),
                            token_id: contract.token_id(0).unwrap(),
                            using_group_info: None,
                        }
                        .into(),
                        issued_to_identity_id: Some(Identifier::new([nonce; 32])),
                        amount: 1,
                        public_note: None,
                    }
                    .into(),
                )
                .into()
            })
            .collect();
        let st = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: owner,
            transitions,
            ..Default::default()
        }));
        let proof = drive
            .prove_state_transition(&st, None, &version)
            .unwrap()
            .into_data()
            .unwrap();
        let expected = drive
            .grove
            .root_hash(None, &version.drive.grove_version)
            .unwrap()
            .unwrap();
        assert_eq!(
            verify_state_transition_proof_root_before_contract_build(&st, &proof, &version)
                .unwrap(),
            Some(expected)
        );
        let (root, outcome) = native::verify_state_transition_was_executed_with_proof(
            &st,
            &block,
            &proof,
            &|id| Ok((*id == contract.id()).then(|| contract.clone())),
            &version,
        )
        .unwrap();
        assert_eq!(root, expected);
        assert_eq!(outcome.owner_balance(), Some(1234));
        assert_eq!(
            outcome.guarantee(),
            StateTransitionProofGuarantee::AffectedState
        );
        let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.result() else {
            panic!("expected merged proof")
        };
        let result = snapshot(state).unwrap();
        assert_eq!(result["type"], "VerifiedBatchFinalState");
        assert_eq!(result["items"][1]["itemIndex"], 1);
        assert_eq!(result["items"][0]["kind"]["type"], "TokenMint");
        let entry = &result["items"][0]["entries"][0];
        assert_eq!(entry["state"]["type"], "absent");
        assert_eq!(entry["key"]["type"], "TokenBalance");
        assert!(entry["key"]["token_id"].is_string(), "{entry}");
        assert_eq!(result["batchEntries"], serde_json::json!([]));
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod wasm_tests {
    use super::*;
    use dpp::identity::PartialIdentity;
    use dpp::state_transition::proof_result::{
        BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey, StateValue,
        VerifiedBatchFinalState,
    };
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn should_deliver_a_kind_the_sdk_does_not_model_as_other() {
        let proof = StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
            items: vec![BatchItemResult {
                item_index: 0,
                kind: BatchItemKind::Other(222),
                entries: vec![StateEntry {
                    key: StateKey::Other {
                        path: vec![vec![7]],
                        key: vec![8],
                    },
                    state: EntryState::Value(StateValue::Other {
                        tag: 223,
                        bytes: vec![9],
                    }),
                }],
            }],
            batch_entries: vec![StateEntry {
                key: StateKey::Other {
                    path: vec![],
                    key: vec![10],
                },
                state: EntryState::Value(StateValue::Credits(u64::MAX)),
            }],
        });
        let js = convert_proof_result_to_js(&proof).unwrap();
        let result: serde_json::Value = from_value(js).unwrap();
        let item = &result["items"][0];
        assert_eq!(item["kind"]["type"], "other");
        assert_eq!(item["kind"]["tag"], 222);
        let entry = &item["entries"][0];
        assert_eq!(entry["key"]["type"], "other");
        assert_eq!(entry["key"]["path"][0][0], 7);
        assert_eq!(entry["state"]["value"]["tag"], 223);
        assert_eq!(
            result["batchEntries"][0]["state"]["value"]["value"],
            u64::MAX.to_string()
        );
    }

    /// The keys a protocol 16 identity create names, with its balance and revision.
    fn created_identity() -> PartialIdentity {
        PartialIdentity {
            id: Identifier::new([3; 32]),
            loaded_public_keys: Default::default(),
            balance: Some(u64::MAX),
            revision: Some(0),
            not_found_public_keys: Default::default(),
        }
    }

    /// The property at `path` of `value`.
    fn at(value: &JsValue, path: &[&str]) -> JsValue {
        path.iter().fold(value.clone(), |value, name| {
            Reflect::get(&value, &JsValue::from_str(name)).unwrap()
        })
    }

    /// Each of the three identity creates a protocol 16 producer proves as the keys it names
    /// keeps its data, rather than becoming `Unknown`.
    #[wasm_bindgen_test]
    fn should_deliver_every_created_identity_with_its_data() {
        let created = convert_proof_result_to_js(
            &StateTransitionProofResult::VerifiedCreatedIdentity(created_identity()),
        )
        .unwrap();
        assert_eq!(
            at(&created, &["type"]).as_string().as_deref(),
            Some("VerifiedCreatedIdentity")
        );
        assert_eq!(
            at(&created, &["partialIdentity", "balance"]).as_string(),
            Some(u64::MAX.to_string())
        );

        let address = PlatformAddress::P2pkh([0x11; 20]);
        let empty = PlatformAddress::P2sh([0x22; 20]);
        let with_addresses = convert_proof_result_to_js(
            &StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(
                created_identity(),
                BTreeMap::from([(address, Some((7, u64::MAX))), (empty, None)]),
            ),
        )
        .unwrap();
        assert_eq!(
            at(&with_addresses, &["type"]).as_string().as_deref(),
            Some("VerifiedCreatedIdentityWithAddressInfos")
        );
        assert_eq!(
            at(&with_addresses, &["partialIdentity", "revision"])
                .as_string()
                .as_deref(),
            Some("0")
        );
        let held = to_hex(&address.to_bytes());
        assert_eq!(
            at(&with_addresses, &["addressInfos", &held, "nonce"]).as_f64(),
            Some(7.0)
        );
        assert_eq!(
            at(&with_addresses, &["addressInfos", &held, "credits"]).as_string(),
            Some(u64::MAX.to_string())
        );
        assert!(at(
            &with_addresses,
            &["addressInfos", &to_hex(&empty.to_bytes())]
        )
        .is_null());

        let with_nullifiers = convert_proof_result_to_js(
            &StateTransitionProofResult::VerifiedCreatedIdentityWithShieldedNullifiers(
                created_identity(),
                vec![(vec![0xab; 32], true), (vec![0xcd; 32], false)],
            ),
        )
        .unwrap();
        assert_eq!(
            at(&with_nullifiers, &["type"]).as_string().as_deref(),
            Some("VerifiedCreatedIdentityWithShieldedNullifiers")
        );
        assert_eq!(
            at(&with_nullifiers, &["partialIdentity", "balance"]).as_string(),
            Some(u64::MAX.to_string())
        );
        assert_eq!(
            at(&with_nullifiers, &["nullifiers", &"ab".repeat(32)]).as_bool(),
            Some(true)
        );
        assert_eq!(
            at(&with_nullifiers, &["nullifiers", &"cd".repeat(32)]).as_bool(),
            Some(false)
        );
    }
}
