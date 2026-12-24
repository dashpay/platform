use crate::error::WasmSdkError;
use crate::impl_wasm_serde_conversions;
use crate::queries::utils::deserialize_required_query;
use crate::queries::ProofMetadataResponseWasm;
use crate::sdk::WasmSdk;
use dapi_grpc::tonic::Code;
use dash_sdk::dpp::identity::identities_contract_keys::IdentitiesContractKeys;
use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dash_sdk::dpp::identity::identity_public_key::IdentityPublicKey;
use dash_sdk::dpp::identity::{KeyID, Purpose, SecurityLevel};
use dash_sdk::platform::identities_contract_keys_query::IdentitiesContractKeysQuery;
use dash_sdk::platform::identity_keys_remaining_budgets::{
    IdentityKeysRemainingBudgets, IdentityKeysRemainingBudgetsQuery,
};
use dash_sdk::platform::proto::{Proof, ResponseMetadata};
use dash_sdk::platform::{Fetch, FetchMany, Identifier, Identity, IdentityKeysQuery};
use dash_sdk::Sdk;
use drive_proof_verifier::types::IdentityPublicKeys;
use js_sys::{Array, BigInt, Map};
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::{DapiClientError, ExecutionError, IntoInner};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::identifier::{
    IdentifierLikeArrayJs, IdentifierLikeJs, IdentifierLikeOrUndefinedJs, IdentifierWasm,
};
use wasm_dpp2::identity::public_key::IdentityPublicKeyWasm;
use wasm_dpp2::identity::IdentityWasm;
use wasm_dpp2::{public_key_hash_from_js, PublicKeyHashLikeJs};

#[wasm_bindgen(js_name = "IdentityContractKeys")]
pub struct IdentityContractKeysWasm {
    #[wasm_bindgen(getter_with_clone, js_name = "identityId")]
    pub identity_id: IdentifierWasm,
    #[wasm_bindgen(getter_with_clone)]
    pub keys: Vec<IdentityPublicKeyWasm>,
}

impl IdentityContractKeysWasm {
    pub(crate) fn new(identity_id: IdentifierWasm, keys: Vec<IdentityPublicKeyWasm>) -> Self {
        IdentityContractKeysWasm { identity_id, keys }
    }
}

#[dpp_json_convertible_derive::json_safe_fields(crate = "dash_sdk::dpp")]
#[wasm_bindgen(js_name = "IdentityBalanceAndRevision")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityBalanceAndRevisionWasm {
    balance: u64,
    revision: u64,
}

impl IdentityBalanceAndRevisionWasm {
    fn new(balance: u64, revision: u64) -> Self {
        IdentityBalanceAndRevisionWasm { balance, revision }
    }
}

#[wasm_bindgen(js_class = IdentityBalanceAndRevision)]
impl IdentityBalanceAndRevisionWasm {
    #[wasm_bindgen(getter = "balance")]
    pub fn balance(&self) -> BigInt {
        BigInt::from(self.balance)
    }

    #[wasm_bindgen(getter = "revision")]
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl_wasm_serde_conversions!(IdentityBalanceAndRevisionWasm, IdentityBalanceAndRevision);
#[wasm_bindgen(typescript_custom_section)]
const IDENTITIES_CONTRACT_KEYS_QUERY_TS: &'static str = r#"
/**
 * Query parameters for fetching identities' public keys for a contract.
 */
export interface IdentitiesContractKeysQuery {
  /**
   * Identity identifiers to fetch keys for.
   */
  identityIds: Array<IdentifierLike>;

  /**
   * Data contract identifier (reserved for future filtering).
   */
  contractId: IdentifierLike;

  /**
   * Optional list of purposes to include.
   * @default undefined
   */
  purposes?: number[];
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentitiesContractKeysQuery")]
    pub type IdentitiesContractKeysQueryJs;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentitiesContractKeysQueryInput {
    #[serde(rename = "identityIds")]
    identity_ids: Vec<IdentifierWasm>,
    #[serde(rename = "contractId")]
    contract_id: IdentifierWasm,
    #[serde(default)]
    purposes: Option<Vec<u32>>,
}

struct IdentitiesContractKeysQueryParsed {
    identity_ids: Vec<Identifier>,
    contract_id: Identifier,
    purposes: Vec<Purpose>,
}

impl TryInto<IdentitiesContractKeysQuery> for IdentitiesContractKeysQueryParsed {
    type Error = WasmSdkError;

    fn try_into(self) -> Result<IdentitiesContractKeysQuery, Self::Error> {
        IdentitiesContractKeysQuery::new(self.identity_ids, self.contract_id, None, self.purposes)
            .map_err(|e| WasmSdkError::generic(format!("Failed to build query: {}", e)))
    }
}

fn parse_identities_contract_keys_query(
    query: IdentitiesContractKeysQueryJs,
) -> Result<IdentitiesContractKeysQueryParsed, WasmSdkError> {
    use dash_sdk::dpp::identity::Purpose;

    let input: IdentitiesContractKeysQueryInput = deserialize_required_query(
        query,
        "Query object is required",
        "identities contract keys query",
    )?;

    let purposes = match input.purposes {
        Some(values) => values
            .into_iter()
            .map(|p| {
                let byte: u8 = p.try_into().map_err(|_| {
                    WasmSdkError::invalid_argument(format!("Invalid purpose value: {}", p))
                })?;
                Purpose::try_from(byte).map_err(|e| {
                    WasmSdkError::invalid_argument(format!("Invalid purpose value {}: {}", p, e))
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        None => vec![
            Purpose::AUTHENTICATION,
            Purpose::ENCRYPTION,
            Purpose::DECRYPTION,
            Purpose::TRANSFER,
            Purpose::SYSTEM,
            Purpose::VOTING,
        ],
    };

    Ok(IdentitiesContractKeysQueryParsed {
        identity_ids: input
            .identity_ids
            .into_iter()
            .map(Identifier::from)
            .collect(),
        contract_id: input.contract_id.into(),
        purposes,
    })
}

#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_KEYS_QUERY_TS: &'static str = r#"
/**
 * Requested key selection strategy.
 */
export type IdentityKeysRequest =
  | {
      /**
       * Fetch all keys associated with the identity.
       */
      type: 'all';
    }
  | {
      /**
       * Fetch only the provided key identifiers.
       */
      type: 'specific';

      /**
       * Public key identifiers to return.
       */
      specificKeyIds: number[];
    }
  | {
      /**
       * Search keys by purpose and security level. Every key of the identity is read with
       * a proof, and the ones asked for are chosen from those.
       */
      type: 'search';

      /**
       * Purpose → security level selector map.
       */
      purposeMap: IdentityKeysPurposeMap;
    };

/**
 * Purpose to security level search map, by the numbers of the `Purpose` and
 * `SecurityLevel` enums: `{ 0: { 0: 'current' } }` is AUTHENTICATION at MASTER.
 */
export type IdentityKeysPurposeMap = {
  [purpose: number]: {
    [securityLevel: number]: IdentityKeysSearchKind;
  };
};

/**
 * Which keys should be returned for a purpose/security level pairing: `current` is the one
 * with the highest key id, `all` is every one. A disabled key counts like any other: check
 * `disabledAt` before using a key.
 */
export type IdentityKeysSearchKind = 'current' | 'all';

/**
 * Query parameters for fetching identity public keys.
 */
export interface IdentityKeysQuery {
  /**
   * Identity identifier.
   */
  identityId: IdentifierLike

  /**
   * Requested key selection strategy.
   */
  request: IdentityKeysRequest;

  /**
   * Maximum number of keys to return after applying request filters; 0 is no limit.
   * Keys are returned in the order of their ids. The limit bounds what is returned, not
   * what is read from the network.
   * @default undefined (no additional limit)
   */
  limit?: number;

  /**
   * Number of keys to skip from the beginning of the result set, before `limit` applies.
   * @default undefined
   */
  offset?: number;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityKeysQuery")]
    pub type IdentityKeysQueryJs;
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityKeysQueryInput {
    identity_id: IdentifierWasm,
    request: IdentityKeysRequestInput,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum IdentityKeysRequestInput {
    #[serde(rename = "all")]
    All,
    #[serde(rename = "specific")]
    Specific {
        #[serde(rename = "specificKeyIds")]
        specific_key_ids: Vec<u32>,
    },
    #[serde(rename = "search")]
    Search {
        #[serde(rename = "purposeMap")]
        // The keys of a JavaScript object are strings, also when they are written as numbers.
        purpose_map: BTreeMap<String, BTreeMap<String, IdentityKeysSearchKind>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum IdentityKeysSearchKind {
    Current,
    All,
}

/// The keys a query asks for.
enum IdentityKeysRequest {
    All,
    Specific(Vec<KeyID>),
    Search(BTreeMap<(Purpose, SecurityLevel), IdentityKeysSearchKind>),
}

struct IdentityKeysQueryParsed {
    identity_id: Identifier,
    request: IdentityKeysRequest,
    limit: Option<u32>,
    offset: Option<u32>,
}

impl TryFrom<IdentityKeysQueryInput> for IdentityKeysQueryParsed {
    type Error = WasmSdkError;

    fn try_from(input: IdentityKeysQueryInput) -> Result<Self, Self::Error> {
        let request = match input.request {
            IdentityKeysRequestInput::All => IdentityKeysRequest::All,
            IdentityKeysRequestInput::Specific { specific_key_ids } => {
                if specific_key_ids.is_empty() {
                    return Err(WasmSdkError::invalid_argument(
                        "specificKeyIds must contain at least one entry",
                    ));
                }
                IdentityKeysRequest::Specific(specific_key_ids)
            }
            IdentityKeysRequestInput::Search { purpose_map } => {
                let mut kinds = BTreeMap::new();
                for (purpose, levels) in purpose_map {
                    let purpose = parse_enum_key::<Purpose>(&purpose, "purpose")?;
                    for (level, kind) in levels {
                        let level = parse_enum_key::<SecurityLevel>(&level, "security level")?;
                        kinds.insert((purpose, level), kind);
                    }
                }
                IdentityKeysRequest::Search(kinds)
            }
        };

        Ok(Self {
            identity_id: input.identity_id.into(),
            request,
            // 0 is no limit, as in the other queries (`convert_optional_limit`).
            limit: input.limit.filter(|limit| *limit > 0),
            offset: input.offset,
        })
    }
}

/// The purpose or security level a key of `purposeMap` names by its number.
fn parse_enum_key<T: TryFrom<u8>>(key: &str, what: &str) -> Result<T, WasmSdkError> {
    key.parse::<u8>()
        .ok()
        .and_then(|number| T::try_from(number).ok())
        .ok_or_else(|| {
            WasmSdkError::invalid_argument(format!(
                "Invalid identity keys query: purposeMap names an unknown {what} {key:?}"
            ))
        })
}

fn parse_identity_keys_query(
    query: IdentityKeysQueryJs,
) -> Result<IdentityKeysQueryParsed, WasmSdkError> {
    let input: IdentityKeysQueryInput =
        deserialize_required_query(query, "Query object is required", "identity keys query")?;
    input.try_into()
}

/// Reads the keys `query` asks for, in the order of their ids, with the metadata and proof of
/// the answer they were taken from.
///
/// A search, `limit` and `offset` are applied here, to verified keys. A node refuses a proof
/// that skips keys, and answers a search with a proof that nothing matches whatever keys the
/// identity has, so neither is sent to it.
async fn read_identity_keys(
    sdk: &Sdk,
    query: IdentityKeysQueryParsed,
) -> Result<(Vec<IdentityPublicKey>, ResponseMetadata, Proof), WasmSdkError> {
    let IdentityKeysQueryParsed {
        identity_id,
        request,
        limit,
        offset,
    } = query;

    let (keys, metadata, proof): (IdentityPublicKeys, _, _) = match &request {
        IdentityKeysRequest::Specific(key_ids) => {
            let query = IdentityKeysQuery::new(identity_id, key_ids.clone());
            IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, query, None).await?
        }
        IdentityKeysRequest::All | IdentityKeysRequest::Search(_) => {
            IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, identity_id, None).await?
        }
    };

    let mut keys: BTreeMap<KeyID, IdentityPublicKey> = keys
        .into_iter()
        .filter_map(|(id, key)| key.map(|key| (id, key)))
        .collect();
    if let IdentityKeysRequest::Search(kinds) = &request {
        keys = search_keys(keys, kinds);
    }

    let keys = keys
        .into_values()
        .skip(offset.map_or(0, |offset| offset as usize))
        .take(limit.map_or(usize::MAX, |limit| limit as usize))
        .collect();
    Ok((keys, metadata, proof))
}

/// The keys of `keys` that are of one of `kinds`: every key of a kind asked for with `All`, the
/// one with the highest id of a kind asked for with `Current`.
fn search_keys(
    keys: BTreeMap<KeyID, IdentityPublicKey>,
    kinds: &BTreeMap<(Purpose, SecurityLevel), IdentityKeysSearchKind>,
) -> BTreeMap<KeyID, IdentityPublicKey> {
    let kind_of = |key: &IdentityPublicKey| (key.purpose(), key.security_level());
    let current: BTreeMap<_, KeyID> = keys.iter().map(|(id, key)| (kind_of(key), *id)).collect();
    keys.into_iter()
        .filter(|(id, key)| match kinds.get(&kind_of(key)) {
            Some(IdentityKeysSearchKind::All) => true,
            Some(IdentityKeysSearchKind::Current) => current.get(&kind_of(key)) == Some(id),
            None => false,
        })
        .collect()
}

fn identity_keys_array(keys: Vec<IdentityPublicKey>) -> Array {
    keys.into_iter()
        .map(|key| JsValue::from(IdentityPublicKeyWasm::from(key)))
        .collect()
}

/// The error of an identity read without a proof. A node answers an identity it does not hold
/// with the gRPC status `NOT_FOUND`.
fn unproved_identity_error(error: ExecutionError<DapiClientError>) -> WasmSdkError {
    match &error.inner {
        DapiClientError::Transport(TransportError::Grpc(status))
            if status.code() == Code::NotFound =>
        {
            WasmSdkError::not_found("Identity not found")
        }
        _ => WasmSdkError::generic(format!("Failed to fetch identity: {}", error)),
    }
}

#[wasm_bindgen]
impl WasmSdk {
    #[wasm_bindgen(js_name = "getIdentity")]
    pub async fn get_identity(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<Option<IdentityWasm>, WasmSdkError> {
        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let identity = Identity::fetch_by_identifier(self.as_ref(), id).await?;

        Ok(identity.map(IdentityWasm::from))
    }

    #[wasm_bindgen(
        js_name = "getIdentityWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Identity | undefined>"
    )]
    pub async fn get_identity_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let (identity, metadata, proof) =
            Identity::fetch_with_metadata_and_proof(self.as_ref(), id, None).await?;

        let data: JsValue = match identity {
            Some(identity) => IdentityWasm::from(identity).into(),
            None => JsValue::NULL,
        };

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            data, metadata, proof,
        ))
    }

    /// Fetch an identity without a proof. Rejects with the kind `NotFound` when the node
    /// answers that it does not hold the identity.
    #[wasm_bindgen(js_name = "getIdentityUnproved")]
    pub async fn get_identity_unproved(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<IdentityWasm, WasmSdkError> {
        use dash_sdk::platform::proto::get_identity_request::{
            GetIdentityRequestV0, Version as GetIdentityRequestVersion,
        };
        use dash_sdk::platform::proto::get_identity_response::{
            get_identity_response_v0, GetIdentityResponseV0, Version,
        };
        use dash_sdk::platform::proto::{GetIdentityRequest, GetIdentityResponse};
        use rs_dapi_client::{DapiRequest, RequestSettings};

        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let request = GetIdentityRequest {
            version: Some(GetIdentityRequestVersion::V0(GetIdentityRequestV0 {
                id: id.to_vec(),
                prove: false, // Request without proof
            })),
        };

        let response: GetIdentityResponse = request
            .execute(self.as_ref(), RequestSettings::default())
            .await
            .map_err(unproved_identity_error)?
            .into_inner();

        match response.version {
            Some(Version::V0(GetIdentityResponseV0 {
                result: Some(get_identity_response_v0::Result::Identity(identity_bytes)),
                ..
            })) => {
                use dash_sdk::dpp::serialization::PlatformDeserializableUntrusted;
                let identity = Identity::deserialize_from_bytes_untrusted(
                    identity_bytes.as_slice(),
                )
                .map_err(|e| {
                    WasmSdkError::serialization(format!("Failed to deserialize identity: {}", e))
                })?;
                Ok(identity.into())
            }
            _ => Err(WasmSdkError::not_found("Identity not found")),
        }
    }

    #[wasm_bindgen(
        js_name = "getIdentityKeys",
        unchecked_return_type = "Array<IdentityPublicKey>"
    )]
    pub async fn get_identity_keys(
        &self,
        query: IdentityKeysQueryJs,
    ) -> Result<Array, WasmSdkError> {
        let query = parse_identity_keys_query(query)?;
        let (keys, _, _) = read_identity_keys(self.as_ref(), query).await?;

        Ok(identity_keys_array(keys))
    }

    #[wasm_bindgen(js_name = "getIdentityNonce")]
    pub async fn get_identity_nonce(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<Option<BigInt>, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityNonceFetcher;

        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let nonce_result = IdentityNonceFetcher::fetch(self.as_ref(), id).await?;

        Ok(nonce_result.map(|fetcher| BigInt::from(fetcher.0)))
    }

    #[wasm_bindgen(
        js_name = "getIdentityNonceWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<bigint | undefined>"
    )]
    pub async fn get_identity_nonce_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityNonceFetcher;

        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let (nonce_result, metadata, proof) =
            IdentityNonceFetcher::fetch_with_metadata_and_proof(self.as_ref(), id, None).await?;

        let data: JsValue = match nonce_result {
            Some(fetcher) => BigInt::from(fetcher.0).into(),
            None => JsValue::NULL,
        };

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            data, metadata, proof,
        ))
    }

    #[wasm_bindgen(js_name = "getIdentityContractNonce")]
    pub async fn get_identity_contract_nonce(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "contractId")] contract_id: IdentifierLikeJs,
    ) -> Result<Option<BigInt>, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityContractNonceFetcher;

        let identity_id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;
        let contract_id: Identifier = contract_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid contract ID: {}", err))
        })?;

        let nonce_result =
            IdentityContractNonceFetcher::fetch(self.as_ref(), (identity_id, contract_id)).await?;

        Ok(nonce_result.map(|fetcher| BigInt::from(fetcher.0)))
    }

    #[wasm_bindgen(
        js_name = "getIdentityContractNonceWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<bigint | undefined>"
    )]
    pub async fn get_identity_contract_nonce_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "contractId")] contract_id: IdentifierLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityContractNonceFetcher;

        let identity_id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;
        let contract_id: Identifier = contract_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid contract ID: {}", err))
        })?;

        let (nonce_result, metadata, proof) =
            IdentityContractNonceFetcher::fetch_with_metadata_and_proof(
                self.as_ref(),
                (identity_id, contract_id),
                None,
            )
            .await?;

        let data: JsValue = match nonce_result {
            Some(fetcher) => BigInt::from(fetcher.0).into(),
            None => JsValue::NULL,
        };

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            data, metadata, proof,
        ))
    }

    #[wasm_bindgen(js_name = "getIdentityBalance")]
    pub async fn get_identity_balance(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<Option<BigInt>, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityBalance;

        let identity_id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let balance_result = IdentityBalance::fetch(self.as_ref(), identity_id).await?;

        Ok(balance_result.map(BigInt::from))
    }

    #[wasm_bindgen(
        js_name = "getIdentitiesBalances",
        unchecked_return_type = "Map<string, bigint | undefined>"
    )]
    pub async fn get_identities_balances(
        &self,
        #[wasm_bindgen(js_name = "identityIds")] identity_ids: IdentifierLikeArrayJs,
    ) -> Result<Map, WasmSdkError> {
        use drive_proof_verifier::types::IdentityBalance;
        use wasm_dpp2::utils::try_to_vec;

        // Convert JS identifiers to native Identifiers
        let identifiers: Vec<Identifier> =
            try_to_vec::<IdentifierWasm, _, _>(identity_ids, "identityIds", "identifier")?;

        let balances_result: drive_proof_verifier::types::IdentityBalances =
            IdentityBalance::fetch_many(self.as_ref(), identifiers.clone()).await?;

        let results_map = Map::new();

        for identifier in identifiers {
            let key: JsValue = IdentifierWasm::from(identifier).to_base58().into();
            let value = match balances_result.get(&identifier) {
                Some(Some(balance)) => BigInt::from(*balance).into(),
                _ => JsValue::NULL,
            };
            results_map.set(&key, &value);
        }

        Ok(results_map)
    }

    #[wasm_bindgen(js_name = "getIdentityBalanceAndRevision")]
    pub async fn get_identity_balance_and_revision(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<Option<IdentityBalanceAndRevisionWasm>, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityBalanceAndRevision;

        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let result = IdentityBalanceAndRevision::fetch(self.as_ref(), id).await?;

        Ok(
            result
                .map(|(balance, revision)| IdentityBalanceAndRevisionWasm::new(balance, revision)),
        )
    }

    #[wasm_bindgen(js_name = "getIdentityByPublicKeyHash")]
    pub async fn get_identity_by_public_key_hash(
        &self,
        #[wasm_bindgen(js_name = "publicKeyHash")] public_key_hash: PublicKeyHashLikeJs,
    ) -> Result<Option<IdentityWasm>, WasmSdkError> {
        use dash_sdk::platform::types::identity::PublicKeyHash;
        let hash_bytes: Vec<u8> = public_key_hash_from_js(public_key_hash)?;
        if hash_bytes.len() != 20 {
            return Err(WasmSdkError::invalid_argument(
                "Public key hash must be 20 bytes (40 hex characters)",
            ));
        }

        let mut hash_array = [0u8; 20];
        hash_array.copy_from_slice(&hash_bytes);

        let result = Identity::fetch(self.as_ref(), PublicKeyHash(hash_array)).await?;

        Ok(result.map(IdentityWasm::from))
    }

    #[wasm_bindgen(
        js_name = "getIdentitiesContractKeys",
        unchecked_return_type = "Array<IdentityContractKeys>"
    )]
    pub async fn get_identities_contract_keys(
        &self,
        query: IdentitiesContractKeysQueryJs,
    ) -> Result<Array, WasmSdkError> {
        use dash_sdk::platform::Fetch;

        let params = parse_identities_contract_keys_query(query)?;

        let query: IdentitiesContractKeysQuery = params.try_into()?;

        let keys_result: Option<IdentitiesContractKeys> =
            IdentitiesContractKeys::fetch(self.as_ref(), query).await?;

        let array = Array::new();
        if let Some(keys_map) = keys_result {
            for (identity_id, purposes_map) in keys_map {
                let identity_keys: Vec<IdentityPublicKeyWasm> = purposes_map
                    .into_values()
                    .filter_map(|key_opt| key_opt.map(IdentityPublicKeyWasm::from))
                    .collect();

                if !identity_keys.is_empty() {
                    let response = IdentityContractKeysWasm::new(
                        IdentifierWasm::from(identity_id),
                        identity_keys,
                    );
                    array.push(&response.into());
                }
            }
        }

        Ok(array)
    }

    #[wasm_bindgen(
        js_name = "getIdentityByNonUniquePublicKeyHash",
        unchecked_return_type = "Array<Identity>"
    )]
    pub async fn get_identity_by_non_unique_public_key_hash(
        &self,
        #[wasm_bindgen(js_name = "publicKeyHash")] public_key_hash: PublicKeyHashLikeJs,
        #[wasm_bindgen(js_name = "startAfterId")] start_after_id: IdentifierLikeOrUndefinedJs,
    ) -> Result<Array, WasmSdkError> {
        let hash_bytes: Vec<u8> = public_key_hash_from_js(public_key_hash)?;
        if hash_bytes.len() != 20 {
            return Err(WasmSdkError::invalid_argument(
                "Public key hash must be 20 bytes (40 hex characters)",
            ));
        }

        let mut hash_array = [0u8; 20];
        hash_array.copy_from_slice(&hash_bytes);

        // Convert start_after if provided
        let start_id: Option<Identifier> = start_after_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid startAfter identity ID: {}", err))
        })?;

        use dash_sdk::platform::types::identity::NonUniquePublicKeyHashQuery;

        let query = NonUniquePublicKeyHashQuery {
            key_hash: hash_array,
            after: start_id.map(|id| *id.as_bytes()),
        };

        let identity = Identity::fetch(self.as_ref(), query).await?;

        let js_array = Array::new();
        if let Some(identity) = identity {
            js_array.push(&JsValue::from(IdentityWasm::from(identity)));
        }
        Ok(js_array)
    }

    #[wasm_bindgen(
        js_name = "getIdentityTokenBalances",
        unchecked_return_type = "Map<string, bigint>"
    )]
    pub async fn get_identity_token_balances(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "tokenIds")] token_ids: IdentifierLikeArrayJs,
    ) -> Result<Map, WasmSdkError> {
        use dash_sdk::dpp::balances::credits::TokenAmount;
        use dash_sdk::platform::tokens::identity_token_balances::IdentityTokenBalancesQuery;
        use wasm_dpp2::utils::try_to_vec;

        let identity_id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        // Convert token IDs to Identifiers
        let token_identifiers: Vec<Identifier> =
            try_to_vec::<IdentifierWasm, _, _>(token_ids, "tokenIds", "identifier")?;

        let query = IdentityTokenBalancesQuery {
            identity_id,
            token_ids: token_identifiers.clone(),
        };

        // Use FetchMany trait to fetch token balances
        let balances: drive_proof_verifier::types::identity_token_balance::IdentityTokenBalances =
            TokenAmount::fetch_many(self.as_ref(), query).await?;

        let balances_map = Map::new();
        for token_id in token_identifiers {
            if let Some(Some(balance)) = balances.get(&token_id) {
                let key: JsValue = IdentifierWasm::from(token_id).to_base58().into();
                let value = JsValue::from(BigInt::from(*balance));
                balances_map.set(&key, &value);
            }
        }

        Ok(balances_map)
    }

    // Proof info versions for identity queries

    #[wasm_bindgen(
        js_name = "getIdentityKeysWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Array<IdentityPublicKey>>"
    )]
    pub async fn get_identity_keys_with_proof_info(
        &self,
        query: IdentityKeysQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = parse_identity_keys_query(query)?;
        let (keys, metadata, proof) = read_identity_keys(self.as_ref(), query).await?;

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            identity_keys_array(keys),
            metadata,
            proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getIdentityBalanceWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<bigint | undefined>"
    )]
    pub async fn get_identity_balance_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityBalance;

        let identity_id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let (balance_result, metadata, proof) =
            IdentityBalance::fetch_with_metadata_and_proof(self.as_ref(), identity_id, None)
                .await?;

        let data: JsValue = match balance_result {
            Some(balance) => BigInt::from(balance).into(),
            None => JsValue::NULL,
        };

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            data, metadata, proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getIdentitiesBalancesWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, bigint | undefined>>"
    )]
    pub async fn get_identities_balances_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityIds")] identity_ids: IdentifierLikeArrayJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use drive_proof_verifier::types::IdentityBalance;
        use wasm_dpp2::utils::try_to_vec;

        // Convert JS identifiers to native Identifiers
        let identifiers: Vec<Identifier> =
            try_to_vec::<IdentifierWasm, _, _>(identity_ids, "identityIds", "identifier")?;

        let (balances_result, metadata, proof): (
            drive_proof_verifier::types::IdentityBalances,
            _,
            _,
        ) = IdentityBalance::fetch_many_with_metadata_and_proof(
            self.as_ref(),
            identifiers.clone(),
            None,
        )
        .await?;

        let balances_map = Map::new();
        for identifier in identifiers {
            let key: JsValue = IdentifierWasm::from(identifier).to_base58().into();
            let value = match balances_result.get(&identifier) {
                Some(Some(balance)) => BigInt::from(*balance).into(),
                _ => JsValue::NULL,
            };
            balances_map.set(&key, &value);
        }

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            balances_map,
            metadata,
            proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getIdentityBalanceAndRevisionWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<IdentityBalanceAndRevision | undefined>"
    )]
    pub async fn get_identity_balance_and_revision_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        use drive_proof_verifier::types::IdentityBalanceAndRevision;

        let id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        let (result, metadata, proof) =
            IdentityBalanceAndRevision::fetch_with_metadata_and_proof(self.as_ref(), id, None)
                .await?;

        let data: JsValue = match result {
            Some((balance, revision)) => {
                IdentityBalanceAndRevisionWasm::new(balance, revision).into()
            }
            None => JsValue::NULL,
        };

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            data, metadata, proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getIdentityByPublicKeyHashWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Identity | undefined>"
    )]
    pub async fn get_identity_by_public_key_hash_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "publicKeyHash")] public_key_hash: PublicKeyHashLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::types::identity::PublicKeyHash;
        let hash_bytes: Vec<u8> = public_key_hash_from_js(public_key_hash)?;
        if hash_bytes.len() != 20 {
            return Err(WasmSdkError::invalid_argument(
                "Public key hash must be 20 bytes (40 hex characters)",
            ));
        }

        let mut hash_array = [0u8; 20];
        hash_array.copy_from_slice(&hash_bytes);

        let (result, metadata, proof) =
            Identity::fetch_with_metadata_and_proof(self.as_ref(), PublicKeyHash(hash_array), None)
                .await?;

        let data: JsValue = match result {
            Some(identity) => IdentityWasm::from(identity).into(),
            None => JsValue::NULL,
        };

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            data, metadata, proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getIdentityByNonUniquePublicKeyHashWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Array<Identity>>"
    )]
    pub async fn get_identity_by_non_unique_public_key_hash_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "publicKeyHash")] public_key_hash: PublicKeyHashLikeJs,
        #[wasm_bindgen(js_name = "startAfterId")] start_after_id: IdentifierLikeOrUndefinedJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let hash_bytes: Vec<u8> = public_key_hash_from_js(public_key_hash)?;
        if hash_bytes.len() != 20 {
            return Err(WasmSdkError::invalid_argument(
                "Public key hash must be 20 bytes (40 hex characters)",
            ));
        }

        let mut hash_array = [0u8; 20];
        hash_array.copy_from_slice(&hash_bytes);

        // Convert start_after if provided
        let start_id: Option<Identifier> = start_after_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid startAfter identity ID: {}", err))
        })?;

        use dash_sdk::platform::types::identity::NonUniquePublicKeyHashQuery;

        let query = NonUniquePublicKeyHashQuery {
            key_hash: hash_array,
            after: start_id.map(|id| *id.as_bytes()),
        };

        // Fetch identity by non-unique public key hash with proof
        let (identity, metadata, proof) =
            Identity::fetch_with_metadata_and_proof(self.as_ref(), query, None).await?;

        let identities_array = Array::new();
        if let Some(identity) = identity {
            identities_array.push(&JsValue::from(IdentityWasm::from(identity)));
        }

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            identities_array,
            metadata,
            proof,
        ))
    }

    // TODO: This method returns proof only for first identity
    #[wasm_bindgen(
        js_name = "getIdentitiesContractKeysWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Array<IdentityContractKeys>>"
    )]
    pub async fn get_identities_contract_keys_with_proof_info(
        &self,
        query: IdentitiesContractKeysQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::platform::Fetch;
        let params = parse_identities_contract_keys_query(query)?;
        let query: IdentitiesContractKeysQuery = params.try_into()?;

        let (keys_result, metadata, proof): (Option<IdentitiesContractKeys>, _, _) =
            IdentitiesContractKeys::fetch_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;

        let responses_array = Array::new();
        if let Some(keys_map) = keys_result {
            for (identity_id, purposes_map) in keys_map {
                let identity_keys: Vec<IdentityPublicKeyWasm> = purposes_map
                    .into_values()
                    .filter_map(|key_opt| key_opt.map(IdentityPublicKeyWasm::from))
                    .collect();

                if !identity_keys.is_empty() {
                    let response = IdentityContractKeysWasm::new(
                        IdentifierWasm::from(identity_id),
                        identity_keys,
                    );
                    responses_array.push(&response.into());
                }
            }
        }

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            responses_array,
            metadata,
            proof,
        ))
    }

    #[wasm_bindgen(
        js_name = "getIdentityTokenBalancesWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, bigint>>"
    )]
    pub async fn get_identity_token_balances_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "tokenIds")] token_ids: IdentifierLikeArrayJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        use dash_sdk::dpp::balances::credits::TokenAmount;
        use dash_sdk::platform::tokens::identity_token_balances::IdentityTokenBalancesQuery;
        use wasm_dpp2::utils::try_to_vec;

        let identity_id: Identifier = identity_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err))
        })?;

        // Convert token IDs to Identifiers
        let token_identifiers: Vec<Identifier> =
            try_to_vec::<IdentifierWasm, _, _>(token_ids, "tokenIds", "identifier")?;

        let query = IdentityTokenBalancesQuery {
            identity_id,
            token_ids: token_identifiers.clone(),
        };

        // Use FetchMany trait to fetch token balances with proof
        let (balances, metadata, proof): (
            dash_sdk::query_types::identity_token_balance::IdentityTokenBalances,
            _,
            _,
        ) = TokenAmount::fetch_many_with_metadata_and_proof(self.as_ref(), query, None).await?;

        let balances_map = Map::new();
        for token_id in token_identifiers {
            if let Some(Some(balance)) = balances.get(&token_id) {
                let key: JsValue = IdentifierWasm::from(token_id).to_base58().into();
                let value = JsValue::from(BigInt::from(*balance));
                balances_map.set(&key, &value);
            }
        }

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            JsValue::from(balances_map),
            metadata,
            proof,
        ))
    }

    /// What is left of the budgets of several keys of one identity (protocol version 14).
    ///
    /// Every requested key id is in the returned map: a `bigint` for a key with a budget (`0n`
    /// means the key can no longer sign), `null` for a key without a budget or a key that does
    /// not exist.
    #[wasm_bindgen(
        js_name = "getIdentityKeysRemainingBudgets",
        unchecked_return_type = "Map<number, bigint | null>"
    )]
    pub async fn get_identity_keys_remaining_budgets(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "keyIds", unchecked_param_type = "number[]")] key_ids: Array,
    ) -> Result<Map, WasmSdkError> {
        let query = parse_identity_keys_remaining_budgets_query(identity_id, key_ids)?;
        let key_ids = query.key_ids.clone();

        let budgets = IdentityKeysRemainingBudgets::fetch(self.as_ref(), query)
            .await?
            .unwrap_or_default();

        Ok(identity_keys_remaining_budgets_to_map(&key_ids, &budgets))
    }

    /// [`Self::get_identity_keys_remaining_budgets`] with the proof and the response metadata.
    #[wasm_bindgen(
        js_name = "getIdentityKeysRemainingBudgetsWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<number, bigint | null>>"
    )]
    pub async fn get_identity_keys_remaining_budgets_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "identityId")] identity_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "keyIds", unchecked_param_type = "number[]")] key_ids: Array,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = parse_identity_keys_remaining_budgets_query(identity_id, key_ids)?;
        let key_ids = query.key_ids.clone();

        let (budgets, metadata, proof) =
            IdentityKeysRemainingBudgets::fetch_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            JsValue::from(identity_keys_remaining_budgets_to_map(
                &key_ids,
                &budgets.unwrap_or_default(),
            )),
            metadata,
            proof,
        ))
    }
}

/// Key ids arrive as JS numbers: anything that is not a whole number a key id can hold is
/// refused here rather than silently wrapped into another key's id.
fn parse_identity_keys_remaining_budgets_query(
    identity_id: IdentifierLikeJs,
    key_ids: Array,
) -> Result<IdentityKeysRemainingBudgetsQuery, WasmSdkError> {
    let identity_id: Identifier = identity_id
        .try_into()
        .map_err(|err| WasmSdkError::invalid_argument(format!("Invalid identity ID: {}", err)))?;

    let key_ids = key_ids
        .iter()
        .map(|value| {
            value
                .as_f64()
                .filter(|id| id.fract() == 0.0 && (0.0..=f64::from(KeyID::MAX)).contains(id))
                .map(|id| id as KeyID)
                .ok_or_else(|| {
                    WasmSdkError::invalid_argument(
                        "keyIds must be whole numbers between 0 and 4294967295",
                    )
                })
        })
        .collect::<Result<Vec<KeyID>, WasmSdkError>>()?;

    Ok(IdentityKeysRemainingBudgetsQuery {
        identity_id,
        key_ids,
    })
}

fn identity_keys_remaining_budgets_to_map(
    key_ids: &[KeyID],
    budgets: &IdentityKeysRemainingBudgets,
) -> Map {
    let map = Map::new();
    for key_id in key_ids {
        let value = match budgets.get(key_id) {
            Some(Some(remaining)) => JsValue::from(BigInt::from(*remaining)),
            _ => JsValue::NULL,
        };
        map.set(&JsValue::from(*key_id), &value);
    }
    map
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod identity_keys_tests {
    use super::*;
    use crate::error::WasmSdkErrorKind;
    use dapi_grpc::tonic::Status;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::platform_value::{self, Value};
    use dash_sdk::SdkBuilder;

    const IDENTITY_ID: [u8; 32] = [7; 32];

    fn stored_key(id: KeyID, purpose: Purpose, security_level: SecurityLevel) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            ..Default::default()
        }
        .into()
    }

    /// Seven keys: two MASTER, two HIGH and one CRITICAL for AUTHENTICATION, two for TRANSFER.
    fn stored_keys() -> IdentityPublicKeys {
        [
            stored_key(0, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            stored_key(1, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            stored_key(2, Purpose::TRANSFER, SecurityLevel::CRITICAL),
            stored_key(3, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            stored_key(4, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            stored_key(5, Purpose::TRANSFER, SecurityLevel::CRITICAL),
            stored_key(200, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        ]
        .into_iter()
        .map(|key| (key.id(), Some(key)))
        .collect()
    }

    /// The query as it reaches the binding: the keys of an object are text.
    fn parse(
        request: Value,
        limit: Option<u32>,
        offset: Option<u32>,
    ) -> Result<IdentityKeysQueryParsed, WasmSdkError> {
        let mut query = vec![
            ("identityId", Value::Identifier(IDENTITY_ID)),
            ("request", request),
        ];
        query.extend(limit.map(|limit| ("limit", Value::U32(limit))));
        query.extend(offset.map(|offset| ("offset", Value::U32(offset))));
        platform_value::from_value::<IdentityKeysQueryInput>(object(query))
            .expect("the documented query deserializes")
            .try_into()
    }

    fn object(entries: Vec<(&str, Value)>) -> Value {
        Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| (Value::Text(key.to_string()), value))
                .collect(),
        )
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_string())
    }

    fn all() -> Value {
        object(vec![("type", text("all"))])
    }

    fn search(purpose: &str, levels: Vec<(&str, &str)>) -> Value {
        let levels = levels
            .into_iter()
            .map(|(level, kind)| (level, text(kind)))
            .collect();
        object(vec![
            ("type", text("search")),
            ("purposeMap", object(vec![(purpose, object(levels))])),
        ])
    }

    async fn returned_ids(request: Value, limit: Option<u32>, offset: Option<u32>) -> Vec<KeyID> {
        let mut sdk = SdkBuilder::new_mock().build().expect("a mock SDK");
        sdk.mock()
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(
                Identifier::new(IDENTITY_ID),
                Some(stored_keys()),
            )
            .await
            .expect("the answer is registered");
        let query = parse(request, limit, offset).expect("a valid query");
        let (keys, _, _) = read_identity_keys(&sdk, query).await.expect("the keys");
        keys.iter().map(|key| key.id()).collect()
    }

    #[tokio::test]
    async fn should_return_every_key_when_no_limit_is_given() {
        assert_eq!(returned_ids(all(), Some(0), Some(0)).await.len(), 7);
        assert_eq!(
            returned_ids(all(), None, None).await,
            [0, 1, 2, 3, 4, 5, 200]
        );
    }

    #[tokio::test]
    async fn should_apply_limit_and_offset_to_all_keys() {
        assert_eq!(returned_ids(all(), Some(1), Some(1)).await, [1]);
        assert_eq!(returned_ids(all(), Some(2), None).await, [0, 1]);
        assert_eq!(returned_ids(all(), None, Some(5)).await, [5, 200]);
        assert_eq!(returned_ids(all(), Some(3), Some(6)).await, [200]);
        assert!(returned_ids(all(), Some(3), Some(7)).await.is_empty());
    }

    #[tokio::test]
    async fn should_apply_limit_and_offset_to_specific_keys() {
        let mut sdk = SdkBuilder::new_mock().build().expect("a mock SDK");
        let asked: IdentityPublicKeys = stored_keys().into_iter().take(3).collect();
        sdk.mock()
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(
                IdentityKeysQuery::new(Identifier::new(IDENTITY_ID), vec![0, 1, 2]),
                Some(asked),
            )
            .await
            .expect("the answer is registered");
        let ids = Value::Array(vec![Value::U32(0), Value::U32(1), Value::U32(2)]);
        let request = object(vec![("type", text("specific")), ("specificKeyIds", ids)]);
        let query = parse(request, Some(1), Some(1)).expect("a valid query");

        let (keys, _, _) = read_identity_keys(&sdk, query).await.expect("the keys");

        assert_eq!(keys.iter().map(|key| key.id()).collect::<Vec<_>>(), [1]);
    }

    #[tokio::test]
    async fn should_search_keys_by_purpose_and_security_level() {
        let current_master = search("0", vec![("0", "current")]);
        assert_eq!(returned_ids(current_master, None, None).await, [3]);

        let all_master = search("0", vec![("0", "all")]);
        assert_eq!(returned_ids(all_master, None, None).await, [0, 3]);

        let mixed = search("0", vec![("0", "all"), ("2", "current")]);
        assert_eq!(returned_ids(mixed, None, None).await, [0, 3, 200]);

        let transfer = search("3", vec![("1", "current")]);
        assert_eq!(returned_ids(transfer, None, None).await, [5]);

        let none = search("0", vec![("3", "all")]);
        assert!(returned_ids(none, None, None).await.is_empty());
    }

    #[tokio::test]
    async fn should_apply_limit_and_offset_after_the_search() {
        let all_master = search("0", vec![("0", "all")]);
        assert_eq!(returned_ids(all_master, Some(1), Some(1)).await, [3]);
    }

    #[test]
    fn should_refuse_an_unknown_purpose_or_security_level() {
        for request in [
            search("7", vec![("0", "all")]),
            search("256", vec![("0", "all")]),
            search("0", vec![("4", "all")]),
            search("AUTHENTICATION", vec![("0", "all")]),
        ] {
            let error = parse(request, None, None).err().expect("a refusal");
            assert_eq!(error.kind(), WasmSdkErrorKind::InvalidArgument);
        }
    }

    #[test]
    fn should_tell_an_unknown_identity_from_another_failure() {
        let error_of = |status: Status| {
            unproved_identity_error(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::Transport(TransportError::Grpc(status)),
                retries: 0,
                address: None,
            })
        };

        let unknown = error_of(Status::not_found("identity 5mjGWa9 not found"));
        assert_eq!(unknown.kind(), WasmSdkErrorKind::NotFound);
        assert_eq!(unknown.message(), "Identity not found");

        let unavailable = error_of(Status::unavailable("temporary"));
        assert_eq!(unavailable.kind(), WasmSdkErrorKind::Generic);
        assert!(unavailable.message().contains("temporary"));
    }
}
