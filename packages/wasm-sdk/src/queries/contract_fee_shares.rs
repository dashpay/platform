//! The fee shares of a data contract: what one identity holds of them, with what says what that
//! is owed (`getContractFeeShareHolding`), who holds them, paged
//! (`getContractFeeShareHolders`), and which of them are offered for sale, paged
//! (`getContractFeeShareOffers`) or for one seller (`getContractFeeShareOffer`).

use crate::error::WasmSdkError;
use crate::queries::utils::deserialize_required_query_with_identifiers;
use crate::queries::ProofMetadataResponseWasm;
use crate::sdk::WasmSdk;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::contract_fee_shares::{
    offer_of_seller, ContractFeeShareHolders, ContractFeeShareHoldersPageQuery,
    ContractFeeShareHolding, ContractFeeShareHoldingQuery, ContractFeeShareHoldingState,
    ContractFeeShareOffer, ContractFeeShareOffers, ContractFeeShareOffersPageQuery,
};
use dash_sdk::platform::{Fetch, FetchMany, Identifier};
use js_sys::{Array, BigInt, Object, Reflect};
use serde::Deserialize;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::identifier::IdentifierWasm;
use wasm_dpp2::serialization;
use wasm_dpp2::DataContractWasm;

#[wasm_bindgen(typescript_custom_section)]
const CONTRACT_FEE_SHARES_TS: &'static str = r#"
/** Query parameters for one identity's holding of a contract's fee shares. */
export interface ContractFeeShareHoldingQuery {
  /** The contract. */
  contractId: IdentifierLike;
  /** The identity. It need not exist: one that does not holds none. */
  identityId: IdentifierLike;
}

/** What one identity holds of a contract's fee shares. */
export interface ContractFeeShareHolding {
  /** How many of the contract's shares the identity holds. */
  shares: number;
  /**
   * The credits one share had earned when the holding was last settled, up to 128 bits. 0 for a
   * holding that was never settled.
   */
  settledIndex: bigint;
  /** The credits the holding earned up to its last settle and has not claimed. */
  unclaimed: bigint;
}

/** `ContractFeeShareHoldingState` as a plain object, with `contractId` in base58. */
export interface ContractFeeShareHoldingStateObject {
  contractId: string;
  holding?: ContractFeeShareHolding;
  potCredits: bigint;
  paidOut?: bigint;
}

/** `ContractFeeShareHoldingState` as JSON: every amount of credits is a decimal string. */
export interface ContractFeeShareHoldingStateJSON {
  contractId: string;
  holding?: { shares: number; settledIndex: string; unclaimed: string };
  potCredits: string;
  paidOut?: string;
}

/** Query parameters for one page of the holders of a contract's fee shares. */
export interface ContractFeeShareHoldersQuery {
  /** The contract. */
  contractId: IdentifierLike;
  /** Continue after this identity; omit for the first page. Use the page's `nextStartAfter`. */
  startAfter?: IdentifierLike;
  /**
   * Maximum number of holders to return, 1 to 100.
   * @default 100
   */
  limit?: number;
}

/** One holder of a contract's fee shares. */
export interface ContractFeeShareHolder extends ContractFeeShareHolding {
  /** The identity that holds the shares, base58. */
  identityId: string;
}

/**
 * One page of the holders of a contract's fee shares, in identity id order. `nextStartAfter` is
 * the cursor of the next page and is absent when this page holds fewer holders than the limit,
 * which makes it the last one. A contract that declares no fee shares has an empty page.
 */
export interface ContractFeeShareHoldersPage {
  holders: ContractFeeShareHolder[];
  nextStartAfter?: string;
}

/** Query parameters for one page of the open offers of a contract's fee shares for sale. */
export interface ContractFeeShareOffersQuery {
  /** The contract. */
  contractId: IdentifierLike;
  /** Continue after this seller; omit for the first page. Use the page's `nextStartAfter`. */
  startAfter?: IdentifierLike;
  /**
   * Maximum number of offers to return, 1 to 100.
   * @default 100
   */
  limit?: number;
}

/** Query parameters for one seller's open offer of a contract's fee shares. */
export interface ContractFeeShareOfferQuery {
  /** The contract. */
  contractId: IdentifierLike;
  /** The identity whose offer is asked for. It need not hold shares. */
  sellerId: IdentifierLike;
}

/** One identity's open offer of fee shares for sale. A seller has at most one. */
export interface ContractFeeShareOpenOffer {
  /** The identity that offers the shares, base58. */
  sellerId: string;
  /** How many of its shares it offers. */
  shares: number;
  /** The credits a buyer pays for one share. */
  pricePerShare: bigint;
}

/**
 * One page of the open offers of a contract's fee shares, in seller id order: the only order
 * the offers are stored in. No page is sorted by price, so the cheapest offer is found by
 * reading every page. `nextStartAfter` is the cursor of the next page and is absent when this
 * page holds fewer offers than the limit, which makes it the last one. A contract that declares
 * no fee shares, and one nobody sells shares of, have an empty page.
 */
export interface ContractFeeShareOffersPage {
  offers: ContractFeeShareOpenOffer[];
  nextStartAfter?: string;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ContractFeeShareHoldingQuery")]
    pub type ContractFeeShareHoldingQueryJs;

    #[wasm_bindgen(typescript_type = "ContractFeeShareHoldersQuery")]
    pub type ContractFeeShareHoldersQueryJs;

    #[wasm_bindgen(typescript_type = "ContractFeeShareOffersQuery")]
    pub type ContractFeeShareOffersQueryJs;

    #[wasm_bindgen(typescript_type = "ContractFeeShareOfferQuery")]
    pub type ContractFeeShareOfferQueryJs;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContractFeeShareHoldingQueryInput {
    contract_id: IdentifierWasm,
    identity_id: IdentifierWasm,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContractFeeShareHoldersQueryInput {
    contract_id: IdentifierWasm,
    #[serde(default)]
    start_after: Option<IdentifierWasm>,
    #[serde(default)]
    limit: Option<u32>,
}

fn parse_holding_query(
    query: ContractFeeShareHoldingQueryJs,
) -> Result<ContractFeeShareHoldingQuery, WasmSdkError> {
    let input: ContractFeeShareHoldingQueryInput = deserialize_required_query_with_identifiers(
        query,
        "Query object is required",
        "contract fee share holding query",
        &[&["contractId"], &["identityId"]],
        &[],
    )?;
    Ok(ContractFeeShareHoldingQuery {
        contract_id: input.contract_id.into(),
        identity_id: input.identity_id.into(),
    })
}

fn parse_holders_query(
    query: ContractFeeShareHoldersQueryJs,
    platform_version: &PlatformVersion,
) -> Result<ContractFeeShareHoldersPageQuery, WasmSdkError> {
    let input: ContractFeeShareHoldersQueryInput = deserialize_required_query_with_identifiers(
        query,
        "Query object is required",
        "contract fee share holders query",
        &[&["contractId"], &["startAfter"]],
        &[],
    )?;
    let mut page_query =
        ContractFeeShareHoldersPageQuery::new(input.contract_id.into(), platform_version);
    if let Some(start_after) = input.start_after {
        page_query = page_query.with_start_after(Identifier::from(start_after));
    }
    if let Some(limit) = input.limit {
        let limit = u16::try_from(limit).map_err(|_| {
            WasmSdkError::invalid_argument(format!("limit {limit} exceeds maximum of {}", u16::MAX))
        })?;
        page_query = page_query.with_limit(limit);
    }
    Ok(page_query)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContractFeeShareOffersQueryInput {
    contract_id: IdentifierWasm,
    #[serde(default)]
    start_after: Option<IdentifierWasm>,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContractFeeShareOfferQueryInput {
    contract_id: IdentifierWasm,
    seller_id: IdentifierWasm,
}

fn parse_offers_query(
    query: ContractFeeShareOffersQueryJs,
    platform_version: &PlatformVersion,
) -> Result<ContractFeeShareOffersPageQuery, WasmSdkError> {
    let input: ContractFeeShareOffersQueryInput = deserialize_required_query_with_identifiers(
        query,
        "Query object is required",
        "contract fee share offers query",
        &[&["contractId"], &["startAfter"]],
        &[],
    )?;
    let mut page_query =
        ContractFeeShareOffersPageQuery::new(input.contract_id.into(), platform_version);
    if let Some(start_after) = input.start_after {
        page_query = page_query.with_start_after(Identifier::from(start_after));
    }
    if let Some(limit) = input.limit {
        let limit = u16::try_from(limit).map_err(|_| {
            WasmSdkError::invalid_argument(format!("limit {limit} exceeds maximum of {}", u16::MAX))
        })?;
        page_query = page_query.with_limit(limit);
    }
    Ok(page_query)
}

/// The query of one seller's offer and the seller it names: the page of one the Rust SDK reads
/// a single offer through.
fn parse_offer_query(
    query: ContractFeeShareOfferQueryJs,
) -> Result<(ContractFeeShareOffersPageQuery, Identifier), WasmSdkError> {
    let input: ContractFeeShareOfferQueryInput = deserialize_required_query_with_identifiers(
        query,
        "Query object is required",
        "contract fee share offer query",
        &[&["contractId"], &["sellerId"]],
        &[],
    )?;
    let seller_id = Identifier::from(input.seller_id);
    Ok((
        ContractFeeShareOffersPageQuery::of_seller(input.contract_id.into(), seller_id),
        seller_id,
    ))
}

fn set(target: &Object, key: &str, value: JsValue) -> Result<(), WasmSdkError> {
    Reflect::set(target, &key.into(), &value)
        .map(|_| ())
        .map_err(|_| WasmSdkError::generic(format!("failed to set `{key}` on the fee shares")))
}

fn set_holding_fields(
    target: &Object,
    holding: &ContractFeeShareHolding,
) -> Result<(), WasmSdkError> {
    set(target, "shares", JsValue::from(holding.shares))?;
    set(
        target,
        "settledIndex",
        BigInt::from(holding.settled_index).into(),
    )?;
    set(target, "unclaimed", BigInt::from(holding.unclaimed).into())
}

fn holding_to_js(holding: &ContractFeeShareHolding) -> Result<JsValue, WasmSdkError> {
    let result = Object::new();
    set_holding_fields(&result, holding)?;
    Ok(result.into())
}

/// What one identity holds of a contract's fee shares, with the credits in the contract's owner
/// fee pot and what the shareholders were paid out of it: with the contract's number of shares,
/// everything that says what the holding is owed.
#[wasm_bindgen(js_name = "ContractFeeShareHoldingState")]
#[derive(Clone)]
pub struct ContractFeeShareHoldingStateWasm(ContractFeeShareHoldingState);

#[wasm_bindgen(js_class = ContractFeeShareHoldingState)]
impl ContractFeeShareHoldingStateWasm {
    /// The contract the holding was read for, base58.
    #[wasm_bindgen(getter = "contractId")]
    pub fn contract_id(&self) -> String {
        IdentifierWasm::from(self.0.contract_id).to_base58()
    }

    /// The holding; undefined when the identity holds no fee shares of the contract.
    #[wasm_bindgen(getter, unchecked_return_type = "ContractFeeShareHolding | undefined")]
    pub fn holding(&self) -> Result<JsValue, WasmSdkError> {
        self.0
            .holding
            .as_ref()
            .map_or(Ok(JsValue::UNDEFINED), holding_to_js)
    }

    /// The credits in the contract's owner fee pot, on a contract without fee shares too.
    #[wasm_bindgen(getter = "potCredits")]
    pub fn pot_credits(&self) -> BigInt {
        BigInt::from(self.0.pot_credits)
    }

    /// The credits the shareholders were ever paid out of the pot, up to 128 bits; undefined
    /// when the contract declares no fee shares.
    #[wasm_bindgen(getter = "paidOut")]
    pub fn paid_out(&self) -> Option<BigInt> {
        self.0.paid_out.map(BigInt::from)
    }

    /// The credits the identity is owed: what a claim of the `owner` pot would pay it. 0 for an
    /// identity that holds none.
    ///
    /// `contract` is the contract the holding was read for, which holds the number of its
    /// shares. Throws for any other contract, and when there is a holding and `contract` declares
    /// no fee shares, as a version from before it declared them does not.
    #[wasm_bindgen]
    pub fn owed(&self, contract: &DataContractWasm) -> Result<BigInt, WasmSdkError> {
        self.0
            .owed(contract.as_ref())
            .map(BigInt::from)
            .map_err(|error| WasmSdkError::invalid_argument(error.to_string()))
    }

    #[wasm_bindgen(
        js_name = "toObject",
        unchecked_return_type = "ContractFeeShareHoldingStateObject"
    )]
    pub fn to_object(&self) -> Result<JsValue, WasmSdkError> {
        let result = Object::new();
        set(
            &result,
            "contractId",
            JsValue::from_str(&self.contract_id()),
        )?;
        if let Some(holding) = &self.0.holding {
            set(&result, "holding", holding_to_js(holding)?)?;
        }
        set(&result, "potCredits", self.pot_credits().into())?;
        if let Some(paid_out) = self.paid_out() {
            set(&result, "paidOut", paid_out.into())?;
        }
        Ok(result.into())
    }

    /// The state as JSON, every amount of credits as a decimal string.
    #[wasm_bindgen(
        js_name = "toJSON",
        unchecked_return_type = "ContractFeeShareHoldingStateJSON"
    )]
    pub fn to_json(&self) -> Result<JsValue, WasmSdkError> {
        let json = serialization::js_value_to_json(&self.to_object()?)?;
        Ok(serialization::json_to_js_value(&json)?)
    }
}

impl From<ContractFeeShareHoldingState> for ContractFeeShareHoldingStateWasm {
    fn from(state: ContractFeeShareHoldingState) -> Self {
        Self(state)
    }
}

/// The state a fetch answered with. An answer always holds one, an identity without shares and a
/// contract without them included, so there is no state to make up when it does not.
fn answered(
    state: Option<ContractFeeShareHoldingState>,
) -> Result<ContractFeeShareHoldingStateWasm, WasmSdkError> {
    state
        .map(ContractFeeShareHoldingStateWasm::from)
        .ok_or_else(|| WasmSdkError::not_found("the node answered without a fee share holding"))
}

fn holders_to_js(
    page: ContractFeeShareHolders,
    query: &ContractFeeShareHoldersPageQuery,
) -> Result<JsValue, WasmSdkError> {
    let result = Object::new();
    let holders = Array::new();
    for (identity_id, holding) in &page {
        let Some(holding) = holding else {
            continue;
        };
        let holder = Object::new();
        set(
            &holder,
            "identityId",
            JsValue::from_str(&IdentifierWasm::from(*identity_id).to_base58()),
        )?;
        set_holding_fields(&holder, holding)?;
        holders.push(&holder);
    }
    set(&result, "holders", holders.into())?;
    // A page shorter than the limit is the last one, so it carries no cursor.
    if let Some(start_after) = query.after(&page).and_then(|next| next.query.start_after) {
        set(
            &result,
            "nextStartAfter",
            JsValue::from_str(&IdentifierWasm::from(start_after).to_base58()),
        )?;
    }
    Ok(result.into())
}

fn offer_to_js(
    seller_id: &Identifier,
    offer: &ContractFeeShareOffer,
) -> Result<JsValue, WasmSdkError> {
    let result = Object::new();
    set(
        &result,
        "sellerId",
        JsValue::from_str(&IdentifierWasm::from(*seller_id).to_base58()),
    )?;
    set(&result, "shares", JsValue::from(offer.shares))?;
    set(
        &result,
        "pricePerShare",
        BigInt::from(offer.price_per_share).into(),
    )?;
    Ok(result.into())
}

/// A page of offers in the order it came in, the sellers'. Nothing is sorted here.
fn offers_to_js(
    page: ContractFeeShareOffers,
    query: &ContractFeeShareOffersPageQuery,
) -> Result<JsValue, WasmSdkError> {
    let result = Object::new();
    let offers = Array::new();
    for (seller_id, offer) in &page {
        let Some(offer) = offer else {
            continue;
        };
        offers.push(&offer_to_js(seller_id, offer)?);
    }
    set(&result, "offers", offers.into())?;
    // A page shorter than the limit is the last one, so it carries no cursor.
    if let Some(start_after) = query.after(&page).and_then(|next| next.query.start_after) {
        set(
            &result,
            "nextStartAfter",
            JsValue::from_str(&IdentifierWasm::from(start_after).to_base58()),
        )?;
    }
    Ok(result.into())
}

/// The offer of `seller_id` in the page read for it, undefined when the seller has none.
fn offer_of_seller_to_js(
    page: &ContractFeeShareOffers,
    seller_id: &Identifier,
) -> Result<JsValue, WasmSdkError> {
    offer_of_seller(page, seller_id).map_or(Ok(JsValue::UNDEFINED), |offer| {
        offer_to_js(seller_id, &offer)
    })
}

#[wasm_bindgen]
impl WasmSdk {
    /// What one identity holds of a contract's fee shares, with the credits in the contract's
    /// owner fee pot and what the shareholders were paid out of it (protocol version 16). Pass
    /// the contract to `owed` to know what a claim of the `owner` pot would pay the identity.
    /// For a contract that declares no fee shares `holding` and `paidOut` are undefined.
    ///
    /// # Example
    /// ```javascript
    /// const state = await sdk.getContractFeeShareHolding({ contractId, identityId });
    /// const contract = await sdk.getDataContract(contractId);
    /// if (state.owed(contract) > 0n) console.log('there are fees to claim');
    /// ```
    #[wasm_bindgen(js_name = "getContractFeeShareHolding")]
    pub async fn get_contract_fee_share_holding(
        &self,
        query: ContractFeeShareHoldingQueryJs,
    ) -> Result<ContractFeeShareHoldingStateWasm, WasmSdkError> {
        let query = parse_holding_query(query)?;
        answered(ContractFeeShareHoldingState::fetch(self.as_ref(), query).await?)
    }

    /// What one identity holds of a contract's fee shares together with its proof and metadata.
    #[wasm_bindgen(
        js_name = "getContractFeeShareHoldingWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<ContractFeeShareHoldingState>"
    )]
    pub async fn get_contract_fee_share_holding_with_proof_info(
        &self,
        query: ContractFeeShareHoldingQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = parse_holding_query(query)?;
        let (state, metadata, proof) =
            ContractFeeShareHoldingState::fetch_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            answered(state)?,
            metadata,
            proof,
        ))
    }

    /// One page of the holders of a contract's fee shares, in identity id order (protocol version
    /// 16). Pass the page's `nextStartAfter` as the next query's `startAfter`; a page without one
    /// is the last. A contract that declares no fee shares has an empty page.
    ///
    /// # Example
    /// ```javascript
    /// let page = await sdk.getContractFeeShareHolders({ contractId, limit: 50 });
    /// while (page.nextStartAfter) {
    ///   page = await sdk.getContractFeeShareHolders({ contractId, limit: 50, startAfter: page.nextStartAfter });
    /// }
    /// ```
    #[wasm_bindgen(
        js_name = "getContractFeeShareHolders",
        unchecked_return_type = "ContractFeeShareHoldersPage"
    )]
    pub async fn get_contract_fee_share_holders(
        &self,
        query: ContractFeeShareHoldersQueryJs,
    ) -> Result<JsValue, WasmSdkError> {
        let query = parse_holders_query(query, self.inner_sdk().version())?;
        let page = ContractFeeShareHolding::fetch_many(self.as_ref(), query).await?;
        holders_to_js(page, &query)
    }

    /// One page of the holders of a contract's fee shares together with its proof and metadata.
    #[wasm_bindgen(
        js_name = "getContractFeeShareHoldersWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<ContractFeeShareHoldersPage>"
    )]
    pub async fn get_contract_fee_share_holders_with_proof_info(
        &self,
        query: ContractFeeShareHoldersQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = parse_holders_query(query, self.inner_sdk().version())?;
        let (page, metadata, proof) =
            ContractFeeShareHolding::fetch_many_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            holders_to_js(page, &query)?,
            metadata,
            proof,
        ))
    }

    /// One page of the open offers of a contract's fee shares for sale (protocol version 16),
    /// in seller id order: the offers are stored under their sellers and in no order of their
    /// prices, so a page is not sorted by price and the cheapest offer is found by reading
    /// every page. Pass the page's `nextStartAfter` as the next query's `startAfter`; a page
    /// without one is the last. A contract that declares no fee shares has an empty page.
    ///
    /// # Example
    /// ```javascript
    /// let page = await sdk.getContractFeeShareOffers({ contractId, limit: 50 });
    /// const offers = [...page.offers];
    /// while (page.nextStartAfter) {
    ///   page = await sdk.getContractFeeShareOffers({ contractId, limit: 50, startAfter: page.nextStartAfter });
    ///   offers.push(...page.offers);
    /// }
    /// offers.sort((a, b) => (a.pricePerShare < b.pricePerShare ? -1 : 1));
    /// ```
    #[wasm_bindgen(
        js_name = "getContractFeeShareOffers",
        unchecked_return_type = "ContractFeeShareOffersPage"
    )]
    pub async fn get_contract_fee_share_offers(
        &self,
        query: ContractFeeShareOffersQueryJs,
    ) -> Result<JsValue, WasmSdkError> {
        let query = parse_offers_query(query, self.inner_sdk().version())?;
        let page = ContractFeeShareOffer::fetch_many(self.as_ref(), query).await?;
        offers_to_js(page, &query)
    }

    /// One page of the open offers of a contract's fee shares together with its proof and
    /// metadata.
    #[wasm_bindgen(
        js_name = "getContractFeeShareOffersWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<ContractFeeShareOffersPage>"
    )]
    pub async fn get_contract_fee_share_offers_with_proof_info(
        &self,
        query: ContractFeeShareOffersQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = parse_offers_query(query, self.inner_sdk().version())?;
        let (page, metadata, proof) =
            ContractFeeShareOffer::fetch_many_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            offers_to_js(page, &query)?,
            metadata,
            proof,
        ))
    }

    /// The offer one identity has open of a contract's fee shares (protocol version 16), or
    /// undefined when it has none, proved either way. The offer is what the network held when
    /// it answered: whoever buys from it names the price it agrees to itself.
    ///
    /// # Example
    /// ```javascript
    /// const offer = await sdk.getContractFeeShareOffer({ contractId, sellerId });
    /// if (offer) console.log(`${offer.shares} shares at ${offer.pricePerShare} credits each`);
    /// ```
    #[wasm_bindgen(
        js_name = "getContractFeeShareOffer",
        unchecked_return_type = "ContractFeeShareOpenOffer | undefined"
    )]
    pub async fn get_contract_fee_share_offer(
        &self,
        query: ContractFeeShareOfferQueryJs,
    ) -> Result<JsValue, WasmSdkError> {
        let (query, seller_id) = parse_offer_query(query)?;
        let page = ContractFeeShareOffer::fetch_many(self.as_ref(), query).await?;
        offer_of_seller_to_js(&page, &seller_id)
    }

    /// The offer one identity has open of a contract's fee shares, or undefined, together
    /// with the proof and metadata of the page of one it was read through.
    #[wasm_bindgen(
        js_name = "getContractFeeShareOfferWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<ContractFeeShareOpenOffer | undefined>"
    )]
    pub async fn get_contract_fee_share_offer_with_proof_info(
        &self,
        query: ContractFeeShareOfferQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let (query, seller_id) = parse_offer_query(query)?;
        let (page, metadata, proof) =
            ContractFeeShareOffer::fetch_many_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            offer_of_seller_to_js(&page, &seller_id)?,
            metadata,
            proof,
        ))
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod wasm_tests {
    use super::*;
    use dash_sdk::dpp::data_contract::accessors::v0::{
        DataContractV0Getters, DataContractV0Setters,
    };
    use dash_sdk::dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use dash_sdk::dpp::data_contract::config::fee_shares::{
        ContractFeeShareAllocation, ContractFeeShares,
    };
    use dash_sdk::dpp::data_contract::DataContract;
    use dash_sdk::dpp::tests::fixtures::get_data_contract_fixture;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::wasm_bindgen_test;

    /// The last value 64 bits hold, one above it, and the last 128 bits hold.
    const WIDE_VALUES: [(u128, &str); 3] = [
        (u64::MAX as u128, "18446744073709551615"),
        (u64::MAX as u128 + 1, "18446744073709551616"),
        (u128::MAX, "340282366920938463463374607431768211455"),
    ];

    /// A contract of `owner` whose one identity holds all of its `shares`, or that declares none.
    fn contract(owner: u8, shares: Option<u32>) -> DataContract {
        let version = PlatformVersion::latest().protocol_version;
        let mut contract =
            get_data_contract_fixture(Some([owner; 32].into()), 0, version).data_contract_owned();
        let fee_shares = shares.map(|shares| {
            ContractFeeShares::V0(ContractFeeSharesV0 {
                total: shares,
                locked_until: None,
                allocations: vec![ContractFeeShareAllocation {
                    identity: [9; 32].into(),
                    shares,
                    release: None,
                }],
            })
        });
        contract.set_config(contract.config().clone().with_fee_shares(fee_shares));
        contract
    }

    fn state(
        contract: &DataContract,
        settled_index: u128,
        paid_out: u128,
    ) -> ContractFeeShareHoldingStateWasm {
        ContractFeeShareHoldingState {
            contract_id: contract.id(),
            holding: Some(ContractFeeShareHolding {
                shares: 1,
                settled_index,
                unclaimed: u64::MAX,
            }),
            pot_credits: 7,
            paid_out: Some(paid_out),
        }
        .into()
    }

    fn get(target: &JsValue, key: &str) -> JsValue {
        Reflect::get(target, &key.into()).unwrap()
    }

    fn assert_bigint(value: JsValue, decimal: &str) {
        assert!(value.is_bigint(), "{value:?} is not a bigint");
        let written = value.unchecked_into::<BigInt>().to_string(10).unwrap();
        assert_eq!(String::from(written), decimal);
    }

    #[wasm_bindgen_test]
    fn should_give_wide_values_as_exact_bigints_and_decimal_strings() {
        let contract = contract(7, Some(1));
        for (value, decimal) in WIDE_VALUES {
            let state = state(&contract, value, value);
            assert_bigint(get(&state.holding().unwrap(), "settledIndex"), decimal);
            assert_bigint(state.paid_out().unwrap().into(), decimal);

            let object = state.to_object().unwrap();
            assert_bigint(get(&get(&object, "holding"), "settledIndex"), decimal);
            assert_bigint(get(&object, "paidOut"), decimal);

            let json = state.to_json().unwrap();
            let holding = get(&json, "holding");
            assert_eq!(get(&json, "paidOut").as_string().unwrap(), decimal);
            assert_eq!(get(&holding, "settledIndex").as_string().unwrap(), decimal);
            assert_eq!(
                get(&holding, "unclaimed").as_string().unwrap(),
                "18446744073709551615"
            );
            assert_eq!(get(&json, "potCredits").as_string().unwrap(), "7");
            assert_eq!(get(&holding, "shares").as_f64(), Some(1.0));
            assert_eq!(
                get(&json, "contractId").as_string().unwrap(),
                state.contract_id()
            );

            // The JSON is JSON: no bigint is left for `JSON.stringify` to throw on.
            js_sys::JSON::stringify(&json).unwrap();

            let page =
                ContractFeeShareHolders::from_iter([(Identifier::from([9; 32]), state.0.holding)]);
            let query =
                ContractFeeShareHoldersPageQuery::new(contract.id(), PlatformVersion::latest());
            let page = holders_to_js(page, &query).unwrap();
            let holder = get(&page, "holders").unchecked_into::<Array>().get(0);
            assert_bigint(get(&holder, "settledIndex"), decimal);
            assert!(get(&page, "nextStartAfter").is_undefined());
        }
    }

    /// A price up to the last value 64 bits hold is an exact bigint, and a page keeps the order
    /// it came in, the sellers', whatever the prices are.
    #[wasm_bindgen_test]
    fn should_give_a_page_of_offers_in_seller_order_with_exact_prices() {
        let id = |seed: u8| Identifier::from([seed; 32]);
        let offer = |seed: u8| ContractFeeShareOffer {
            shares: u32::from(seed),
            price_per_share: u64::MAX - u64::from(seed),
        };
        let page =
            ContractFeeShareOffers::from_iter([(id(3), Some(offer(3))), (id(5), Some(offer(5)))]);
        let query =
            ContractFeeShareOffersPageQuery::new(id(7), PlatformVersion::latest()).with_limit(2);
        let js = offers_to_js(page.clone(), &query).unwrap();
        let offers = get(&js, "offers").unchecked_into::<Array>();
        assert_eq!(offers.length(), 2);
        // The dearest offer is the first: nothing sorted the page by price.
        let first = offers.get(0);
        assert_eq!(
            get(&first, "sellerId").as_string().unwrap(),
            IdentifierWasm::from(id(3)).to_base58()
        );
        assert_eq!(get(&first, "shares").as_f64(), Some(3.0));
        assert_bigint(get(&first, "pricePerShare"), "18446744073709551612");
        assert_bigint(get(&offers.get(1), "pricePerShare"), "18446744073709551610");
        // A full page carries the cursor of the next one, a short page none.
        assert_eq!(
            get(&js, "nextStartAfter").as_string().unwrap(),
            IdentifierWasm::from(id(5)).to_base58()
        );
        let short = offers_to_js(page.clone(), &query.with_limit(3)).unwrap();
        assert!(get(&short, "nextStartAfter").is_undefined());

        // One seller's offer is its own, never the offer of the seller the page starts with.
        let own = offer_of_seller_to_js(&page, &id(5)).unwrap();
        assert_bigint(get(&own, "pricePerShare"), "18446744073709551610");
        assert!(offer_of_seller_to_js(&page, &id(4)).unwrap().is_undefined());
    }

    #[wasm_bindgen_test]
    fn should_tell_what_is_owed_from_the_contract_of_the_holding_alone() {
        let sharing = contract(7, Some(1));
        let above = u128::from(u64::MAX) + 1;
        let mut state = state(&sharing, above, above);
        state.0.holding.as_mut().unwrap().unclaimed = 5;

        // The 7 credits in the pot are what the one share earned since it was settled.
        let owed = state.owed(&sharing.clone().into()).unwrap();
        assert_bigint(owed.into(), "12");

        let refused = |state: &ContractFeeShareHoldingStateWasm, contract: DataContract| {
            let error = state.owed(&contract.into()).unwrap_err();
            assert_eq!(error.name(), "InvalidArgument");
            error.message()
        };
        assert!(refused(&state, contract(8, Some(1))).contains("not of contract"));
        assert!(refused(&state, contract(7, None)).contains("before it declared"));
        state.0.paid_out = None;
        assert!(refused(&state, sharing).contains("no record"));
    }
}
