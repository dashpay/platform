use crate::error::WasmSdkError;
use crate::queries::utils::deserialize_required_query;
use crate::queries::ProofMetadataResponseWasm;
use crate::sdk::WasmSdk;
use dash_sdk::dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dash_sdk::dpp::dashcore::ProTxHash;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::types::finalized_epoch::FinalizedEpochsPage;
use dash_sdk::platform::types::proposed_blocks::ProposedBlockCountEx;
use dash_sdk::platform::{FetchMany, LimitQuery, QueryStartInfo};
use js_sys::{BigInt, Map, Number};
use serde::Deserialize;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::epoch::{ExtendedEpochInfoWasm, FinalizedEpochInfoWasm};
use wasm_dpp2::utils::try_from_options_optional;
use wasm_dpp2::utils::try_to_vec;
use wasm_dpp2::utils::JsMapExt;
use wasm_dpp2::{ProTxHashLikeArrayJs, ProTxHashWasm};

#[wasm_bindgen(typescript_custom_section)]
const EPOCHS_QUERY_TS: &'static str = r#"
/**
 * Query parameters for retrieving epoch information.
 */
export interface EpochsQuery {
  /**
   * Starting epoch index.
   * @default undefined (uses platform default)
   */
  startEpoch?: number;

  /**
   * Maximum number of epochs to return.
   * @default undefined
   */
  count?: number;

  /**
   * Whether to read up from `startEpoch`, oldest first, or down from it, newest
   * first. While the SDK verifies with a protocol version below 16, the epochs
   * read down are listed oldest first too. That version follows the network's,
   * unless the SDK was set to a higher one.
   * @default true
   */
  ascending?: boolean;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "EpochsQuery")]
    pub type EpochsQueryJs;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpochsQueryInput {
    #[serde(default)]
    start_epoch: Option<u16>,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    ascending: Option<bool>,
}

struct EpochsQueryParsed {
    start_epoch: Option<u16>,
    count: Option<u32>,
    ascending: bool,
}

fn parse_epochs_query(query: EpochsQueryJs) -> Result<EpochsQueryParsed, WasmSdkError> {
    let input: EpochsQueryInput =
        deserialize_required_query(query, "Query object is required", "epochs query")?;

    Ok(EpochsQueryParsed {
        start_epoch: input.start_epoch,
        count: input.count,
        ascending: input.ascending.unwrap_or(true),
    })
}

#[wasm_bindgen(typescript_custom_section)]
const FINALIZED_EPOCHS_QUERY_TS: &'static str = r#"
/**
 * Query parameters for retrieving finalized epoch information.
 */
export interface FinalizedEpochsQuery {
  /**
   * Starting epoch index (required).
   */
  startEpoch: number;

  /**
   * How many consecutive epochs to look at, at least 1 and at most 100. Those
   * not finalized are left out.
   * @default 100
   */
  count?: number;

  /**
   * Sort order for returned epochs.
   * @default true
   */
  ascending?: boolean;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "FinalizedEpochsQuery")]
    pub type FinalizedEpochsQueryJs;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizedEpochsQueryInput {
    start_epoch: Option<u16>,
    #[serde(default)]
    count: Option<u16>,
    #[serde(default)]
    ascending: Option<bool>,
}

fn parse_finalized_epochs_query(
    query: FinalizedEpochsQueryJs,
) -> Result<FinalizedEpochsPage, WasmSdkError> {
    let input: FinalizedEpochsQueryInput =
        deserialize_required_query(query, "Query object is required", "finalized epochs query")?;

    let start_epoch = input.start_epoch.ok_or_else(|| {
        WasmSdkError::invalid_argument("startEpoch is required for finalized epoch queries")
    })?;

    Ok(FinalizedEpochsPage {
        start: Some(start_epoch),
        count: input.count.map(u32::from),
        ascending: input.ascending.unwrap_or(true),
    })
}

#[wasm_bindgen(typescript_custom_section)]
const EVONODE_RANGE_QUERY_TS: &'static str = r#"
/**
 * Query parameters for retrieving proposed block counts by range for an epoch.
 */
export interface EvonodeProposedBlocksRangeQuery {
  /**
   * Epoch index to query.
   */
  epoch: number;

  /**
   * Maximum number of items to return.
   * @default undefined
   */
  limit?: number;

  /**
   * ProTxHash to resume from (exclusive by default).
   * @default undefined
   */
  startAfter?: ProTxHashLike;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "EvonodeProposedBlocksRangeQuery")]
    pub type EvonodeProposedBlocksRangeQueryJs;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvonodeProposedBlocksRangeQueryInput {
    epoch: u16,
    #[serde(default)]
    limit: Option<u32>,
}

struct EvonodeProposedBlocksRangeQueryParsed {
    epoch: u16,
    limit: Option<u32>,
    start_info: Option<QueryStartInfo>,
}

fn parse_evonode_range_query(
    query: EvonodeProposedBlocksRangeQueryJs,
) -> Result<EvonodeProposedBlocksRangeQueryParsed, WasmSdkError> {
    let query_js: JsValue = query.into();

    // Extract startAfter before serde since it accepts ProTxHashLike (string, Uint8Array, or ProTxHash object)
    let start_after: Option<ProTxHashWasm> = try_from_options_optional(&query_js, "startAfter")?;

    let input: EvonodeProposedBlocksRangeQueryInput = deserialize_required_query(
        query_js,
        "Query object is required",
        "evonode proposed blocks range query",
    )?;

    let start_info = if let Some(pro_tx_hash_wasm) = start_after {
        let pro_tx_hash: ProTxHash = pro_tx_hash_wasm.into();
        Some(QueryStartInfo {
            start_key: pro_tx_hash.to_byte_array().to_vec(),
            start_included: false,
        })
    } else {
        None
    };

    Ok(EvonodeProposedBlocksRangeQueryParsed {
        epoch: input.epoch,
        limit: input.limit,
        start_info,
    })
}

#[wasm_bindgen]
impl WasmSdk {
    #[wasm_bindgen(
        js_name = "getEpochsInfo",
        unchecked_return_type = "Map<number, ExtendedEpochInfo | undefined>"
    )]
    pub async fn get_epochs_info(&self, query: EpochsQueryJs) -> Result<Map, WasmSdkError> {
        use dash_sdk::platform::types::epoch::EpochQuery;

        let EpochsQueryParsed {
            start_epoch,
            count,
            ascending,
        } = parse_epochs_query(query)?;

        let query = LimitQuery {
            query: EpochQuery {
                start: start_epoch,
                ascending,
            },
            limit: count,
            start_info: None,
        };

        let epochs_result: drive_proof_verifier::types::ExtendedEpochInfos =
            ExtendedEpochInfo::fetch_many(self.as_ref(), query).await?;

        Ok(Map::from_entries(epochs_result.into_iter().map(
            |(epoch_index, epoch_info)| {
                let key: JsValue = Number::from(epoch_index as u32).into();
                let value = JsValue::from(epoch_info.map(ExtendedEpochInfoWasm::from));
                (key, value)
            },
        )))
    }

    #[wasm_bindgen(
        js_name = "getFinalizedEpochInfos",
        unchecked_return_type = "Map<number, FinalizedEpochInfo | undefined>"
    )]
    pub async fn get_finalized_epoch_infos(
        &self,
        query: FinalizedEpochsQueryJs,
    ) -> Result<Map, WasmSdkError> {
        let epochs_result = parse_finalized_epochs_query(query)?
            .fetch(self.as_ref())
            .await?;

        Ok(Map::from_entries(epochs_result.into_iter().map(
            |(epoch_index, epoch_info)| {
                let key: JsValue = Number::from(epoch_index as u32).into();
                let value = JsValue::from(epoch_info.map(FinalizedEpochInfoWasm::from));
                (key, value)
            },
        )))
    }

    #[wasm_bindgen(
        js_name = "getEvonodesProposedEpochBlocksByIds",
        unchecked_return_type = "Map<string, bigint>"
    )]
    pub async fn get_evonodes_proposed_epoch_blocks_by_ids(
        &self,
        epoch: u16,
        ids: ProTxHashLikeArrayJs,
    ) -> Result<Map, WasmSdkError> {
        use drive_proof_verifier::types::ProposerBlockCountById;

        // Parse the ProTxHash values using helper function
        let pro_tx_hashes: Vec<ProTxHash> =
            try_to_vec::<ProTxHashWasm, _, _>(ids, "proTxHashes", "proTxHash")?;

        // Use FetchMany to get block counts for specific IDs
        let counts =
            ProposerBlockCountById::fetch_many(self.as_ref(), (epoch, pro_tx_hashes)).await?;

        Ok(Map::from_entries(counts.0.into_iter().map(
            |(identifier, count)| {
                let key: JsValue = ProTxHashWasm::from(identifier).to_hex().into();
                let value = JsValue::from(BigInt::from(count));
                (key, value)
            },
        )))
    }

    #[wasm_bindgen(
        js_name = "getEvonodesProposedEpochBlocksByRange",
        unchecked_return_type = "Map<string, bigint>"
    )]
    pub async fn get_evonodes_proposed_epoch_blocks_by_range(
        &self,
        query: EvonodeProposedBlocksRangeQueryJs,
    ) -> Result<Map, WasmSdkError> {
        use drive_proof_verifier::types::ProposerBlockCounts;

        let EvonodeProposedBlocksRangeQueryParsed {
            epoch,
            limit,
            start_info,
        } = parse_evonode_range_query(query)?;

        let counts_result = ProposerBlockCounts::fetch_proposed_blocks_by_range(
            self.as_ref(),
            Some(epoch),
            limit,
            start_info,
        )
        .await?;

        Ok(Map::from_entries(counts_result.0.into_iter().map(
            |(identifier, count)| {
                let key: JsValue = ProTxHashWasm::from(identifier).to_hex().into();
                let value = JsValue::from(BigInt::from(count));
                (key, value)
            },
        )))
    }

    #[wasm_bindgen(js_name = "getCurrentEpoch")]
    pub async fn get_current_epoch(&self) -> Result<ExtendedEpochInfoWasm, WasmSdkError> {
        let epoch = ExtendedEpochInfo::fetch_current(self.as_ref()).await?;

        Ok(ExtendedEpochInfoWasm::from(epoch))
    }

    #[wasm_bindgen(
        js_name = "getEpochsInfoWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<number, ExtendedEpochInfo | undefined>>"
    )]
    pub async fn get_epochs_info_with_proof_info(
        &self,
        query: EpochsQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::types::epoch::EpochQuery;

        let EpochsQueryParsed {
            start_epoch,
            count,
            ascending,
        } = parse_epochs_query(query)?;

        let query = LimitQuery {
            query: EpochQuery {
                start: start_epoch,
                ascending,
            },
            limit: count,
            start_info: None,
        };

        let (epochs_result, metadata, proof) =
            ExtendedEpochInfo::fetch_many_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;

        let epochs_map =
            Map::from_entries(epochs_result.into_iter().map(|(epoch_index, epoch_info)| {
                let key: JsValue = Number::from(epoch_index as u32).into();
                let value = JsValue::from(epoch_info.map(ExtendedEpochInfoWasm::from));
                (key, value)
            }));

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            epochs_map, metadata, proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getCurrentEpochWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<ExtendedEpochInfo>"
    )]
    pub async fn get_current_epoch_with_proof_info(
        &self,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let (epoch, metadata, proof) =
            ExtendedEpochInfo::fetch_current_with_metadata_and_proof(self.as_ref()).await?;

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            ExtendedEpochInfoWasm::from(epoch),
            metadata,
            proof,
        ))
    }

    // Additional proof info versions for epoch queries

    #[wasm_bindgen(
        js_name = "getFinalizedEpochInfosWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<number, FinalizedEpochInfo | undefined>>"
    )]
    pub async fn get_finalized_epoch_infos_with_proof_info(
        &self,
        query: FinalizedEpochsQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let (epochs_result, metadata, proof) = parse_finalized_epochs_query(query)?
            .fetch_with_metadata_and_proof(self.as_ref())
            .await?;

        let epochs_map =
            Map::from_entries(epochs_result.into_iter().map(|(epoch_index, epoch_info)| {
                let key: JsValue = Number::from(epoch_index as u32).into();
                let value = JsValue::from(epoch_info.map(FinalizedEpochInfoWasm::from));
                (key, value)
            }));

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            epochs_map, metadata, proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getEvonodesProposedEpochBlocksByIdsWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, bigint>>"
    )]
    pub async fn get_evonodes_proposed_epoch_blocks_by_ids_with_proof_info(
        &self,
        epoch: u16,
        #[wasm_bindgen(js_name = "proTxHashes")] pro_tx_hashes: ProTxHashLikeArrayJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use drive_proof_verifier::types::ProposerBlockCountById;

        // Parse the ProTxHash values using helper function
        let parsed_hashes: Vec<ProTxHash> =
            try_to_vec::<ProTxHashWasm, _, _>(pro_tx_hashes, "proTxHashes", "proTxHash")?;

        // Use FetchMany with proof to get block counts for specific IDs
        let (counts, metadata, proof) = ProposerBlockCountById::fetch_many_with_metadata_and_proof(
            self.as_ref(),
            (epoch, parsed_hashes),
            None,
        )
        .await?;

        let map = Map::from_entries(counts.0.into_iter().map(|(identifier, count)| {
            let key: JsValue = ProTxHashWasm::from(identifier).to_hex().into();
            let value = JsValue::from(BigInt::from(count));
            (key, value)
        }));

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            map, metadata, proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getEvonodesProposedEpochBlocksByRangeWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, bigint>>"
    )]
    pub async fn get_evonodes_proposed_epoch_blocks_by_range_with_proof_info(
        &self,
        query: EvonodeProposedBlocksRangeQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use drive_proof_verifier::types::ProposerBlockCountByRange;

        let EvonodeProposedBlocksRangeQueryParsed {
            epoch,
            limit,
            start_info,
        } = parse_evonode_range_query(query)?;

        // Create a LimitQuery for the range request
        let limit_query = LimitQuery {
            query: Some(epoch),
            limit,
            start_info,
        };

        let (counts, metadata, proof) =
            ProposerBlockCountByRange::fetch_many_with_metadata_and_proof(
                self.as_ref(),
                limit_query,
                None,
            )
            .await?;

        let map = Map::from_entries(counts.0.into_iter().map(|(identifier, count)| {
            let key: JsValue = ProTxHashWasm::from(identifier).to_hex().into();
            let value = JsValue::from(BigInt::from(count));
            (key, value)
        }));

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            map, metadata, proof,
        ))
    }
}
