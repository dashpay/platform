//! The transfer of fee shares of a contract from the signer to another identity.

use crate::error::WasmDppResult;
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::state_transitions::batch::share_base_transition::ShareBaseTransitionWasm;
use crate::utils::{try_from_options, try_from_options_with, try_to_u32};
use dpp::state_transition::batch_transition::ShareTransferTransition;
use dpp::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use dpp::state_transition::batch_transition::share_transfer_transition::ShareTransferTransitionV0;
use dpp::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const SHARE_TRANSFER_TRANSITION_TS: &str = r#"
export interface ShareTransferTransitionOptions {
    base: ShareBaseTransition;
    /** The identity that receives the shares. */
    recipientId: IdentifierLike;
    /** How many of the signer's shares move. */
    shares: number;
}

/** ShareTransferTransition serialized as a plain object. */
export interface ShareTransferTransitionObject {
    $formatVersion: string;
    $baseFormatVersion: string;
    "$identity-contract-nonce": bigint;
    $dataContractId: Uint8Array;
    recipientId: Uint8Array;
    shares: number;
}

/** ShareTransferTransition serialized as JSON. */
export interface ShareTransferTransitionJSON {
    $formatVersion: string;
    $baseFormatVersion: string;
    "$identity-contract-nonce": number | string;
    $dataContractId: string;
    recipientId: string;
    shares: number;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ShareTransferTransitionOptions")]
    pub type ShareTransferTransitionOptionsJs;

    #[wasm_bindgen(typescript_type = "ShareTransferTransitionObject")]
    pub type ShareTransferTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "ShareTransferTransitionJSON")]
    pub type ShareTransferTransitionJSONJs;
}

/// The transfer of fee shares of a contract from the signer to another identity (protocol
/// version 16). The sender keeps what the shares earned up to the transfer.
#[derive(Debug, Clone, PartialEq)]
#[wasm_bindgen(js_name = "ShareTransferTransition")]
pub struct ShareTransferTransitionWasm(ShareTransferTransition);

impl From<ShareTransferTransition> for ShareTransferTransitionWasm {
    fn from(transition: ShareTransferTransition) -> Self {
        Self(transition)
    }
}

impl From<ShareTransferTransitionWasm> for ShareTransferTransition {
    fn from(transition: ShareTransferTransitionWasm) -> Self {
        transition.0
    }
}

#[wasm_bindgen(js_class = ShareTransferTransition)]
impl ShareTransferTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        options: ShareTransferTransitionOptionsJs,
    ) -> WasmDppResult<ShareTransferTransitionWasm> {
        let base: ShareBaseTransitionWasm = try_from_options(&options, "base")?;
        let recipient_id: IdentifierWasm = try_from_options(&options, "recipientId")?;
        let shares = try_from_options_with(&options, "shares", |v| try_to_u32(v, "shares"))?;

        Ok(ShareTransferTransitionWasm(ShareTransferTransition::V0(
            ShareTransferTransitionV0 {
                base: base.into(),
                recipient_id: recipient_id.into(),
                shares,
            },
        )))
    }

    #[wasm_bindgen(getter = "base")]
    pub fn base(&self) -> ShareBaseTransitionWasm {
        self.0.base().clone().into()
    }

    #[wasm_bindgen(getter = "recipientId")]
    pub fn recipient_id(&self) -> IdentifierWasm {
        self.0.recipient_id().into()
    }

    #[wasm_bindgen(getter = "shares")]
    pub fn shares(&self) -> u32 {
        self.0.shares()
    }

    /// Sets the base to a copy of `base`, which stays usable: one base may be given to
    /// several transitions.
    #[wasm_bindgen(setter = "base")]
    pub fn set_base(&mut self, base: &ShareBaseTransitionWasm) {
        self.0.set_base(base.clone().into())
    }

    #[wasm_bindgen(setter = "recipientId")]
    pub fn set_recipient_id(
        &mut self,
        #[wasm_bindgen(js_name = "recipientId")] recipient_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        self.0.set_recipient_id(recipient_id.try_into()?);
        Ok(())
    }

    /// Sets the number of shares. The value is read as it was written: one that is no whole
    /// number of 32 bits is refused, and the number is left as it was.
    #[wasm_bindgen(setter = "shares")]
    pub fn set_shares(&mut self, shares: &js_sys::Number) -> WasmDppResult<()> {
        self.0.set_shares(try_to_u32(shares, "shares")?);
        Ok(())
    }
}

impl_wasm_conversions_inner!(
    ShareTransferTransitionWasm,
    ShareTransferTransition,
    ShareTransferTransition,
    ShareTransferTransitionObjectJs,
    ShareTransferTransitionJSONJs
);
impl_try_from_js_value!(ShareTransferTransitionWasm, "ShareTransferTransition");
impl_wasm_type_info!(ShareTransferTransitionWasm, ShareTransferTransition);
