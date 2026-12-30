//! What every fee share transition carries: the contract whose fee shares it acts on and the
//! signer's nonce for that contract.

use crate::error::WasmDppResult;
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::utils::{try_from_options, try_from_options_with, try_to_u64};
use dpp::prelude::IdentityNonce;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const SHARE_BASE_TRANSITION_OPTIONS_TS: &str = r#"
export interface ShareBaseTransitionOptions {
    /**
     * The signer's nonce for the contract. 0 in an item handed to a batch builder, which
     * numbers the items itself.
     */
    identityContractNonce: bigint;
    /** The contract whose fee shares the transition acts on. */
    dataContractId: IdentifierLike;
}

/** ShareBaseTransition serialized as a plain object. */
export interface ShareBaseTransitionObject {
    $baseFormatVersion: string;
    "$identity-contract-nonce": bigint;
    $dataContractId: Uint8Array;
}

/** ShareBaseTransition serialized as JSON. */
export interface ShareBaseTransitionJSON {
    $baseFormatVersion: string;
    "$identity-contract-nonce": number | string;
    $dataContractId: string;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ShareBaseTransitionOptions")]
    pub type ShareBaseTransitionOptionsJs;

    #[wasm_bindgen(typescript_type = "ShareBaseTransitionObject")]
    pub type ShareBaseTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "ShareBaseTransitionJSON")]
    pub type ShareBaseTransitionJSONJs;
}

/// The base of a fee share transition (protocol version 16): the contract and the signer's
/// nonce for it.
#[derive(Debug, Clone, PartialEq)]
#[wasm_bindgen(js_name = "ShareBaseTransition")]
pub struct ShareBaseTransitionWasm(ShareBaseTransition);

impl From<ShareBaseTransition> for ShareBaseTransitionWasm {
    fn from(base: ShareBaseTransition) -> Self {
        ShareBaseTransitionWasm(base)
    }
}

impl From<ShareBaseTransitionWasm> for ShareBaseTransition {
    fn from(base: ShareBaseTransitionWasm) -> Self {
        base.0
    }
}

#[wasm_bindgen(js_class = ShareBaseTransition)]
impl ShareBaseTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        options: ShareBaseTransitionOptionsJs,
    ) -> WasmDppResult<ShareBaseTransitionWasm> {
        let identity_contract_nonce =
            try_from_options_with(&options, "identityContractNonce", |v| {
                try_to_u64(v, "identityContractNonce")
            })?;
        let data_contract_id: IdentifierWasm = try_from_options(&options, "dataContractId")?;

        Ok(ShareBaseTransitionWasm(ShareBaseTransition::V0(
            ShareBaseTransitionV0 {
                identity_contract_nonce,
                data_contract_id: data_contract_id.into(),
            },
        )))
    }

    #[wasm_bindgen(getter = identityContractNonce)]
    pub fn identity_contract_nonce(&self) -> IdentityNonce {
        self.0.identity_contract_nonce()
    }

    #[wasm_bindgen(getter = dataContractId)]
    pub fn data_contract_id(&self) -> IdentifierWasm {
        self.0.data_contract_id().into()
    }

    /// Sets the nonce. The value is read as it was written: one that is no whole number of
    /// 64 bits is refused, and the nonce is left as it was.
    #[wasm_bindgen(setter = identityContractNonce)]
    pub fn set_identity_contract_nonce(
        &mut self,
        #[wasm_bindgen(js_name = "identityContractNonce")] identity_contract_nonce: &js_sys::BigInt,
    ) -> WasmDppResult<()> {
        self.0.set_identity_contract_nonce(try_to_u64(
            identity_contract_nonce,
            "identityContractNonce",
        )?);
        Ok(())
    }

    #[wasm_bindgen(setter = dataContractId)]
    pub fn set_data_contract_id(
        &mut self,
        #[wasm_bindgen(js_name = "dataContractId")] data_contract_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        self.0.set_data_contract_id(data_contract_id.try_into()?);
        Ok(())
    }
}

impl_wasm_conversions_inner!(
    ShareBaseTransitionWasm,
    ShareBaseTransition,
    ShareBaseTransition,
    ShareBaseTransitionObjectJs,
    ShareBaseTransitionJSONJs
);
impl_try_from_js_value!(ShareBaseTransitionWasm, "ShareBaseTransition");
impl_wasm_type_info!(ShareBaseTransitionWasm, ShareBaseTransition);
