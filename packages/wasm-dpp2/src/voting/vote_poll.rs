use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::utils::{ToSerdeJSONExt, try_from_options, try_from_options_with};
use crate::{
    impl_try_from_js_value, impl_try_from_options, impl_wasm_conversions_inner, impl_wasm_type_info,
};
use dpp::bincode;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use js_sys::Array;
use serde::Deserialize;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VotePollOptions {
    document_type_name: String,
    index_name: String,
}

#[wasm_bindgen(typescript_custom_section)]
const TS_TYPES: &str = r#"
export interface VotePollOptions {
    contractId: IdentifierLike;
    documentTypeName: string;
    indexName: string;
    indexValues: any[];
}

/**
 * A yes/no poll's minimum yes plus no voting power, the same as a plain object
 * and as JSON: a fixed voting power, or a share of the masternode list's total
 * voting power when the poll closes.
 */
export type YesNoMinimumVotingPowerObject =
    | { $type: "absolute"; votingPower: number }
    | {
          $type: "fractionOfTotal";
          numerator: number;
          denominator: number;
          rounding: "up" | "down" | "downPlusOne" | "upMinusOne";
      };

/**
 * What a yes/no poll decides, as a plain object. Internally tagged with
 * `$type`; the poll's id is derived from it alone.
 */
export type YesNoVotePollPurposeObject = {
    $type: "decisionProposal";
    documentId: Uint8Array;
};

/**
 * What a yes/no poll decides, as JSON (the document id in base58).
 */
export type YesNoVotePollPurposeJSON = {
    $type: "decisionProposal";
    documentId: string;
};

/**
 * A yes/no poll's fields as a plain object. The minimum is a fixed voting
 * power or a share of the total voting power of the masternode list when the
 * poll closes, PoSe-banned masternodes left out.
 */
export interface YesNoVotePollFieldsObject {
    purpose: YesNoVotePollPurposeObject;
    supermajorityNumerator: number;
    supermajorityDenominator: number;
    minimumVotingPower: YesNoMinimumVotingPowerObject;
}

/**
 * A yes/no poll's fields as JSON.
 */
export interface YesNoVotePollFieldsJSON {
    purpose: YesNoVotePollPurposeJSON;
    supermajorityNumerator: number;
    supermajorityDenominator: number;
    minimumVotingPower: YesNoMinimumVotingPowerObject;
}

/**
 * VotePoll serialized as a plain object.
 *
 * Internally tagged with `$type`. The inner poll's fields flatten at the
 * same level — no `data` wrapper.
 */
export type VotePollObject =
    | {
          $type: "contestedDocumentResourceVotePoll";
          contractId: Uint8Array;
          documentTypeName: string;
          indexName: string;
          indexValues: any[];
      }
    | ({ $type: "yesNoVotePoll" } & YesNoVotePollFieldsObject);

/**
 * VotePoll serialized as JSON.
 */
export type VotePollJSON =
    | {
          $type: "contestedDocumentResourceVotePoll";
          contractId: string;
          documentTypeName: string;
          indexName: string;
          indexValues: any[];
      }
    | ({ $type: "yesNoVotePoll" } & YesNoVotePollFieldsJSON);
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "VotePollOptions")]
    pub type VotePollOptionsJs;

    #[wasm_bindgen(typescript_type = "VotePollObject")]
    pub type VotePollObjectJs;

    #[wasm_bindgen(typescript_type = "VotePollJSON")]
    pub type VotePollJSONJs;
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
#[wasm_bindgen(js_name = "VotePoll")]
pub struct VotePollWasm(VotePoll);

impl From<VotePoll> for VotePollWasm {
    fn from(poll: VotePoll) -> Self {
        VotePollWasm(poll)
    }
}

impl From<VotePollWasm> for VotePoll {
    fn from(poll: VotePollWasm) -> Self {
        poll.0
    }
}

#[wasm_bindgen(js_class = VotePoll)]
impl VotePollWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(options: VotePollOptionsJs) -> WasmDppResult<VotePollWasm> {
        // Extract contractId (required)
        let contract_id: IdentifierWasm = try_from_options(&options, "contractId")?;

        // Extract indexValues (required)
        let index_values = try_from_options_with(&options, "indexValues", |v| {
            let index_values_value = v.with_serde_to_platform_value()?;
            index_values_value
                .into_array()
                .map_err(|err| WasmDppError::invalid_argument(err.to_string()))
        })?;

        // Extract simple fields via serde
        let opts: VotePollOptions = serde_wasm_bindgen::from_value(options.into())
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))?;

        Ok(VotePollWasm(VotePoll::ContestedDocumentResourceVotePoll(
            ContestedDocumentResourceVotePoll {
                contract_id: contract_id.into(),
                document_type_name: opts.document_type_name,
                index_name: opts.index_name,
                index_values,
            },
        )))
    }

    #[wasm_bindgen(js_name = "toString")]
    pub fn to_string_js(&self) -> String {
        self.0.to_string()
    }

    /// The kind of poll: `contestedDocumentResourceVotePoll` or `yesNoVotePoll`, the `$type`
    /// tag `toJSON()` writes (the specs check they agree).
    #[wasm_bindgen(getter = "kind")]
    pub fn kind(&self) -> String {
        match &self.0 {
            VotePoll::ContestedDocumentResourceVotePoll(_) => {
                "contestedDocumentResourceVotePoll".to_string()
            }
            VotePoll::YesNoVotePoll(_) => "yesNoVotePoll".to_string(),
        }
    }

    #[wasm_bindgen(getter = "contractId")]
    pub fn contract_id(&self) -> WasmDppResult<IdentifierWasm> {
        match &self.0 {
            VotePoll::ContestedDocumentResourceVotePoll(poll) => {
                Ok(IdentifierWasm::from(poll.contract_id))
            }
            VotePoll::YesNoVotePoll(_) => Err(not_a_contested_poll()),
        }
    }

    #[wasm_bindgen(getter = "documentTypeName")]
    pub fn document_type_name(&self) -> WasmDppResult<String> {
        match &self.0 {
            VotePoll::ContestedDocumentResourceVotePoll(poll) => {
                Ok(poll.document_type_name.clone())
            }
            VotePoll::YesNoVotePoll(_) => Err(not_a_contested_poll()),
        }
    }

    #[wasm_bindgen(getter = "indexName")]
    pub fn index_name(&self) -> WasmDppResult<String> {
        match &self.0 {
            VotePoll::ContestedDocumentResourceVotePoll(poll) => Ok(poll.index_name.clone()),
            VotePoll::YesNoVotePoll(_) => Err(not_a_contested_poll()),
        }
    }

    #[wasm_bindgen(getter = "indexValues")]
    pub fn index_values(&self) -> WasmDppResult<Array> {
        let config = PLATFORM_BINCODE_CONFIG;

        match &self.0 {
            VotePoll::ContestedDocumentResourceVotePoll(poll) => {
                let encoded: WasmDppResult<Vec<Vec<u8>>> = poll
                    .index_values
                    .iter()
                    .map(|value| {
                        bincode::encode_to_vec(value, config)
                            .map_err(|err| WasmDppError::serialization(err.to_string()))
                    })
                    .collect();

                let js_array = Array::new();

                for bytes in encoded? {
                    js_array.push(&JsValue::from(bytes));
                }

                Ok(js_array)
            }
            VotePoll::YesNoVotePoll(_) => Err(not_a_contested_poll()),
        }
    }

    #[wasm_bindgen(setter = "contractId")]
    pub fn set_contract_id(
        &mut self,
        #[wasm_bindgen(js_name = "contractId")] contract_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        let contract_id = contract_id.try_into()?;

        self.0 = match self.0.clone() {
            VotePoll::ContestedDocumentResourceVotePoll(mut poll) => {
                poll.contract_id = contract_id;

                VotePoll::ContestedDocumentResourceVotePoll(poll)
            }
            VotePoll::YesNoVotePoll(_) => return Err(not_a_contested_poll()),
        };

        Ok(())
    }

    #[wasm_bindgen(setter = "documentTypeName")]
    pub fn set_document_type_name(
        &mut self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<()> {
        self.0 = match self.0.clone() {
            VotePoll::ContestedDocumentResourceVotePoll(mut poll) => {
                poll.document_type_name = document_type_name;

                VotePoll::ContestedDocumentResourceVotePoll(poll)
            }
            VotePoll::YesNoVotePoll(_) => return Err(not_a_contested_poll()),
        };

        Ok(())
    }

    #[wasm_bindgen(setter = "indexName")]
    pub fn set_index_name(
        &mut self,
        #[wasm_bindgen(js_name = "indexName")] index_name: String,
    ) -> WasmDppResult<()> {
        self.0 = match self.0.clone() {
            VotePoll::ContestedDocumentResourceVotePoll(mut poll) => {
                poll.index_name = index_name;

                VotePoll::ContestedDocumentResourceVotePoll(poll)
            }
            VotePoll::YesNoVotePoll(_) => return Err(not_a_contested_poll()),
        };

        Ok(())
    }

    #[wasm_bindgen(setter = "indexValues")]
    pub fn set_index_values(
        &mut self,
        #[wasm_bindgen(js_name = "indexValues")] index_values: js_sys::Array,
    ) -> WasmDppResult<()> {
        let js_value: JsValue = index_values.into();
        let values = js_value
            .with_serde_to_platform_value()?
            .into_array()
            .map_err(|err| WasmDppError::invalid_argument(err.to_string()))?;

        self.0 = match self.0.clone() {
            VotePoll::ContestedDocumentResourceVotePoll(mut poll) => {
                poll.index_values = values;

                VotePoll::ContestedDocumentResourceVotePoll(poll)
            }
            VotePoll::YesNoVotePoll(_) => return Err(not_a_contested_poll()),
        };

        Ok(())
    }
}

/// The contested index fields exist on a contested document resource poll only.
fn not_a_contested_poll() -> WasmDppError {
    WasmDppError::invalid_argument(
        "this vote poll is a yes/no vote poll, not a contested document resource vote poll"
            .to_string(),
    )
}

impl_try_from_js_value!(VotePollWasm, "VotePoll");
impl_try_from_options!(VotePollWasm);
impl_wasm_conversions_inner!(
    VotePollWasm,
    VotePoll,
    VotePoll,
    VotePollObjectJs,
    VotePollJSONJs;
    holds property values
);
impl_wasm_type_info!(VotePollWasm, VotePoll);
