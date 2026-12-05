//! Contract proofs verified without building the contract.
//!
//! `verifyContract`, `verifyContractHistory` and `verifyContractsByRange` build each contract
//! a proof carries before they return, so before their caller can check the root hash against
//! a signed one. The functions here give the root hash and each contract's bytes, not read.
//! A caller checks the root hash, then builds the contracts it wants with
//! `dataContractFromProvedBytes`, or `dataContractFromProvedRangeRow` for a row of a page:
//! nothing is built from a proof the network did not sign.
//!
//! These functions marshal. What verifies and what builds is Drive's and DPP's, through
//! [`crate::native`].

use crate::native;
use crate::utils::getters::VecU8ToUint8Array;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;
use js_sys::{Array, Object, Reflect, Uint8Array};
use serde_wasm_bindgen::to_value;
use wasm_bindgen::prelude::*;

fn platform_version_of(platform_version_number: u32) -> Result<&'static PlatformVersion, JsValue> {
    PlatformVersion::get(platform_version_number)
        .map_err(|e| JsValue::from_str(&format!("Invalid platform version: {:?}", e)))
}

fn contract_id_of(contract_id: &Uint8Array) -> Result<[u8; 32], JsValue> {
    contract_id
        .to_vec()
        .try_into()
        .map_err(|_| JsValue::from_str("Invalid contract_id length. Expected 32 bytes."))
}

fn verification_failed(error: drive::error::Error) -> JsValue {
    JsValue::from_str(&format!("Verification failed: {:?}", error))
}

#[wasm_bindgen]
pub struct VerifyContractBytesResult {
    root_hash: Vec<u8>,
    contract_bytes: Option<Vec<u8>>,
}

#[wasm_bindgen]
impl VerifyContractBytesResult {
    #[wasm_bindgen(getter)]
    pub fn root_hash(&self) -> Uint8Array {
        self.root_hash.to_uint8array()
    }

    /// The bytes the contract is stored in, not read, to hand to
    /// `dataContractFromProvedBytes` once the root hash is checked; `undefined` where the
    /// proof shows the contract absent.
    #[wasm_bindgen(getter)]
    pub fn contract_bytes(&self) -> Option<Uint8Array> {
        self.contract_bytes
            .as_ref()
            .map(|bytes| bytes.to_uint8array())
    }
}

/// Verifies a contract proof as `verifyContract` does, and gives the contract's bytes, not
/// read, in place of the contract.
#[wasm_bindgen(js_name = "verifyContractBytes")]
pub fn verify_contract_bytes(
    proof: &Uint8Array,
    contract_known_keeps_history: Option<bool>,
    is_proof_subset: bool,
    in_multiple_contract_proof_form: bool,
    contract_id: &Uint8Array,
    platform_version_number: u32,
) -> Result<VerifyContractBytesResult, JsValue> {
    let contract_id = contract_id_of(contract_id)?;
    let platform_version = platform_version_of(platform_version_number)?;
    let (root_hash, contract_bytes) = native::verify_contract_bytes(
        &proof.to_vec(),
        contract_known_keeps_history,
        is_proof_subset,
        in_multiple_contract_proof_form,
        contract_id,
        platform_version,
    )
    .map_err(verification_failed)?;
    Ok(VerifyContractBytesResult {
        root_hash: root_hash.to_vec(),
        contract_bytes,
    })
}

#[wasm_bindgen]
pub struct VerifyContractHistoryBytesResult {
    root_hash: Vec<u8>,
    contract_history_bytes: JsValue,
}

#[wasm_bindgen]
impl VerifyContractHistoryBytesResult {
    #[wasm_bindgen(getter)]
    pub fn root_hash(&self) -> Uint8Array {
        self.root_hash.to_uint8array()
    }

    /// The bytes of each revision, not read, under the date it is stored at, as an object of
    /// `Uint8Array`s keyed as `contract_history` of `verifyContractHistory` is; `null` where
    /// that one is.
    #[wasm_bindgen(getter)]
    pub fn contract_history_bytes(&self) -> JsValue {
        self.contract_history_bytes.clone()
    }
}

/// Verifies a contract history proof as `verifyContractHistory` does, and gives each
/// revision's bytes, not read, in place of the revision.
#[wasm_bindgen(js_name = "verifyContractHistoryBytes")]
pub fn verify_contract_history_bytes(
    proof: &Uint8Array,
    contract_id: &Uint8Array,
    start_at_date: u64,
    limit: Option<u16>,
    offset: Option<u16>,
    platform_version_number: u32,
) -> Result<VerifyContractHistoryBytesResult, JsValue> {
    let contract_id = contract_id_of(contract_id)?;
    let platform_version = platform_version_of(platform_version_number)?;
    let (root_hash, history) = native::verify_contract_history_bytes(
        &proof.to_vec(),
        contract_id,
        start_at_date,
        limit,
        offset,
        platform_version,
    )
    .map_err(verification_failed)?;

    let contract_history_bytes = match history {
        Some(revisions) => {
            let object = Object::new();
            for (date, bytes) in revisions {
                Reflect::set(
                    &object,
                    &JsValue::from_str(&date.to_string()),
                    &bytes.to_uint8array().into(),
                )
                .map_err(|_| JsValue::from_str("Failed to set contract in history object"))?;
            }
            object.into()
        }
        None => JsValue::NULL,
    };
    Ok(VerifyContractHistoryBytesResult {
        root_hash: root_hash.to_vec(),
        contract_history_bytes,
    })
}

#[wasm_bindgen]
pub struct VerifyContractsByRangeBytesResult {
    root_hash: Vec<u8>,
    contracts_bytes: JsValue,
}

#[wasm_bindgen]
impl VerifyContractsByRangeBytesResult {
    #[wasm_bindgen(getter)]
    pub fn root_hash(&self) -> Uint8Array {
        self.root_hash.to_uint8array()
    }

    /// The page rows in ascending contract id order, as an array of
    /// `[contractId: Uint8Array, contractBytes: Uint8Array | null]` pairs, the bytes not read
    /// and `null` on an ids-only page. Hand a row's contract id and bytes to
    /// `dataContractFromProvedRangeRow`, which holds the contract to the id it was proved
    /// under.
    #[wasm_bindgen(getter)]
    pub fn contracts_bytes(&self) -> JsValue {
        self.contracts_bytes.clone()
    }
}

/// Verifies a `getDataContractsByRange` proof as `verifyContractsByRange` does, and gives
/// each contract's bytes, not read, in place of the contract.
#[wasm_bindgen(js_name = "verifyContractsByRangeBytes")]
pub fn verify_contracts_by_range_bytes(
    proof: &Uint8Array,
    start_after: Option<Uint8Array>,
    start_at: Option<Uint8Array>,
    limit: u16,
    ids_only: bool,
    platform_version_number: u32,
) -> Result<VerifyContractsByRangeBytesResult, JsValue> {
    let cursor = |cursor: &Uint8Array| -> Result<[u8; 32], JsValue> {
        cursor
            .to_vec()
            .try_into()
            .map_err(|_| JsValue::from_str("Invalid contract id length. Expected 32 bytes."))
    };
    let start_at = match (start_after, start_at) {
        (Some(_), Some(_)) => {
            return Err(JsValue::from_str(
                "start_after and start_at are mutually exclusive",
            ))
        }
        (Some(start_after), None) => Some((cursor(&start_after)?, false)),
        (None, Some(start_at)) => Some((cursor(&start_at)?, true)),
        (None, None) => None,
    };
    let platform_version = platform_version_of(platform_version_number)?;
    let (root_hash, page) = native::verify_contracts_by_range_bytes(
        &proof.to_vec(),
        start_at,
        limit,
        ids_only,
        platform_version,
    )
    .map_err(verification_failed)?;

    let rows = Array::new();
    for native::ProvedContractRow {
        contract_id,
        contract_bytes,
    } in page
    {
        let row = Array::new();
        row.push(&contract_id.to_uint8array().into());
        row.push(&match contract_bytes {
            Some(bytes) => bytes.to_uint8array().into(),
            None => JsValue::NULL,
        });
        rows.push(&row);
    }
    Ok(VerifyContractsByRangeBytesResult {
        root_hash: root_hash.to_vec(),
        contracts_bytes: rows.into(),
    })
}

fn contract_to_js(contract: Result<DataContract, drive::error::Error>) -> Result<JsValue, JsValue> {
    let contract =
        contract.map_err(|e| JsValue::from_str(&format!("Failed to build contract: {:?}", e)))?;
    to_value(&contract)
        .map_err(|e| JsValue::from_str(&format!("Failed to serialize contract: {:?}", e)))
}

/// Builds the contract from `contract_bytes` of `verifyContractBytes`, or from one revision of
/// `verifyContractHistoryBytes`, as `verifyContract` gives a contract. Call it once the root
/// hash those bytes were given under is checked against a signed one, with the platform
/// version the bytes were verified with. A row of `verifyContractsByRangeBytes` is built with
/// `dataContractFromProvedRangeRow`.
#[wasm_bindgen(js_name = "dataContractFromProvedBytes")]
pub fn data_contract_from_proved_bytes(
    contract_bytes: &Uint8Array,
    platform_version_number: u32,
) -> Result<JsValue, JsValue> {
    let platform_version = platform_version_of(platform_version_number)?;
    contract_to_js(native::data_contract_from_proved_bytes(
        &contract_bytes.to_vec(),
        platform_version,
    ))
}

/// Builds the contract from one row of `verifyContractsByRangeBytes`, as
/// `verifyContractsByRange` gives a contract: `contract_id` is the row's 32-byte contract id,
/// and a contract carrying another id is refused. Call it once the root hash the page was
/// given under is checked against a signed one, with the platform version the page was
/// verified with.
#[wasm_bindgen(js_name = "dataContractFromProvedRangeRow")]
pub fn data_contract_from_proved_range_row(
    contract_id: &Uint8Array,
    contract_bytes: &Uint8Array,
    platform_version_number: u32,
) -> Result<JsValue, JsValue> {
    let contract_id = contract_id_of(contract_id)?;
    let platform_version = platform_version_of(platform_version_number)?;
    contract_to_js(native::data_contract_from_proved_range_row(
        contract_id,
        &contract_bytes.to_vec(),
        platform_version,
    ))
}
