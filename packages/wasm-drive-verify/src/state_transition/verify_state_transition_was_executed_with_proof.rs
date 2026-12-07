use crate::utils::getters::VecU8ToUint8Array;
use crate::utils::proof::supported_grovedb_proof;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::query::ContractLookupFn;
use js_sys::{Object, Reflect, Uint8Array};
use serde_wasm_bindgen::{from_value, to_value};
use std::collections::HashMap;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

// Import the partial identity serialization function from the identity module
use crate::identity::verify_identity_keys_by_identity_id::partial_identity_to_js;

#[wasm_bindgen]
pub struct VerifyStateTransitionWasExecutedWithProofResult {
    root_hash: Vec<u8>,
    execution_proved: bool,
    proof_result: JsValue,
    owner_balance: Option<u64>,
}

#[wasm_bindgen]
impl VerifyStateTransitionWasExecutedWithProofResult {
    #[wasm_bindgen(getter)]
    pub fn root_hash(&self) -> Uint8Array {
        self.root_hash.to_uint8array()
    }

    /// The credit balance of the transition's owner after it executed, when
    /// the proof carried it (from protocol version 14, for owned fee-paying
    /// transitions), as a decimal string; `undefined` otherwise. A snapshot at
    /// the proof's block.
    #[wasm_bindgen(getter, js_name = ownerBalance)]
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
    /// token operations) — NOT evidence that the transition executed.
    #[wasm_bindgen(getter)]
    pub fn execution_proved(&self) -> bool {
        self.execution_proved
    }

    #[wasm_bindgen(getter)]
    pub fn proof_result(&self) -> JsValue {
        self.proof_result.clone()
    }
}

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

    let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
        &state_transition,
        &block_info,
        supported_grovedb_proof(&proof_vec)?,
        &contract_lookup_fn,
        platform_version,
    )
    .map_err(|e| JsValue::from_str(&format!("Verification failed: {:?}", e)))?;

    let execution_proved = outcome.is_execution_proved();
    let owner_balance = outcome.owner_balance();

    // Convert proof result to JS value
    let proof_result_js = convert_proof_result_to_js(outcome.result())?;

    Ok(VerifyStateTransitionWasExecutedWithProofResult {
        root_hash: root_hash.to_vec(),
        execution_proved,
        proof_result: proof_result_js,
        owner_balance,
    })
}

/// The root hash the proof of a contract create or update computes to, with no contract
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
