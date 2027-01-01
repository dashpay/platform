//! The fee shares of a data contract: what one identity holds of them and what that is owed
//! (`getContractFeeShareHolding`), who holds them, paged (`getContractFeeShareHolders`), and
//! which of them are offered for sale, paged (`getContractFeeShareOffers`).
//!
//! A contract may divide its owner fee pot into shares (`config.feeShares`). Each holder claims
//! what its own shares earned, whenever it is owed something, with a claim of the `owner` pot
//! (see [`ClaimContractFees`](crate::platform::transition::contract_fee_claim)), hands shares
//! on and sells them (see [`fee_shares`](crate::platform::transition::fee_shares)). A contract
//! may declare fee shares from protocol version 16.
//!
//! * [`ContractFeeShareHoldingState::fetch`] with a [`ContractFeeShareHoldingQuery`] returns the
//!   identity's holding, the credits in the pot and what the shareholders were paid out of it,
//!   proved together. [`ContractFeeShareHoldingState::owed`] computes what the holding is owed
//!   from them and the contract the caller holds, and refuses any other contract.
//! * [`ContractFeeShareHolding::fetch_many`] with a [`ContractFeeShareHoldersPageQuery`] returns
//!   one page of the holders in identity id order; the query's
//!   [`after`](ContractFeeShareHoldersPageQuery::after) is the query of the next page.
//! * [`ContractFeeShareOffer::fetch_many`] with a [`ContractFeeShareOffersPageQuery`] returns
//!   one page of the open offers, each under its seller's id, **in seller id order**. That is
//!   the only order the offers are stored in. No page comes sorted by price, and the SDK does
//!   not sort one: the cheapest offer of a contract is found by reading every page.
//! * [`Sdk::fetch_contract_fee_share_offer`] returns one seller's offer, or `None` when it has
//!   none, with a proof either way. It is the page of one that starts right before the seller
//!   ([`ContractFeeShareOffersPageQuery::of_seller`]), so no request of its own exists for it.
//!
//! What is not there has an answer of its own:
//!
//! * an identity that holds none has no [`holding`](ContractFeeShareHoldingState::holding), and
//!   is owed 0;
//! * a contract that declares no fee shares has no
//!   [`paid_out`](ContractFeeShareHoldingState::paid_out) either
//!   ([`declares_fee_shares`](ContractFeeShareHoldingState::declares_fee_shares)), an empty
//!   page of holders and an empty page of offers;
//! * a contract nobody sells shares of has an empty page of offers;
//! * a contract the network does not hold is an error on the node, not an absent result.
//!
//! The three results also implement [`FetchUnproved`] for the unverified fast path. The SDK
//! sends none of the requests before the network has proven protocol version 16.
//!
//! ```rust,no_run
//! # use dash_sdk::{Sdk, Error};
//! # use dash_sdk::platform::{DataContract, Fetch, FetchMany, Identifier};
//! # use dash_sdk::platform::contract_fee_shares::{
//! #     ContractFeeShareHolding, ContractFeeShareHoldingQuery, ContractFeeShareHoldingState,
//! #     ContractFeeShareHoldersPageQuery,
//! # };
//! # use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
//! # async fn example(
//! #     sdk: &Sdk,
//! #     contract: &DataContract,
//! #     identity_id: Identifier,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! let query = ContractFeeShareHoldingQuery {
//!     contract_id: contract.id(),
//!     identity_id,
//! };
//! if let Some(state) = ContractFeeShareHoldingState::fetch(sdk, query).await? {
//!     println!("{identity_id} is owed {} credits", state.owed(contract)?);
//! }
//!
//! let mut next = Some(ContractFeeShareHoldersPageQuery::new(contract.id(), sdk.version()));
//! while let Some(query) = next {
//!     let page = ContractFeeShareHolding::fetch_many(sdk, query).await?;
//!     for (holder, holding) in &page {
//!         println!("{holder} holds {} shares", holding.map_or(0, |holding| holding.shares));
//!     }
//!     next = query.after(&page);
//! }
//! # Ok(())
//! # }
//! ```

use crate::platform::{Fetch, FetchMany, FetchUnproved, Identifier, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_offers_request::GetContractFeeShareOffersRequestV0;
use dapi_grpc::platform::v0::{
    get_contract_fee_share_holders_request, get_contract_fee_share_holding_request,
    get_contract_fee_share_offers_request, GetContractFeeShareHoldersRequest,
    GetContractFeeShareHoldingRequest, GetContractFeeShareOffersRequest,
};
use dpp::version::PlatformVersion;
pub use drive_proof_verifier::types::contract_fee_shares::{
    default_contract_fee_share_holders_limit, default_contract_fee_share_offers_limit,
    offer_of_seller, ContractFeeShareHolders, ContractFeeShareHoldersQuery,
    ContractFeeShareHolding, ContractFeeShareHoldingState, ContractFeeShareOffer,
    ContractFeeShareOffers, ContractFeeShareOffersQuery, ContractFeeShareOwedError,
    FeeSharesAccountingError, FeeSharesIndex, FeeSharesPaidOut,
};

/// Query for one identity's holding of a contract's fee shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareHoldingQuery {
    /// The contract.
    pub contract_id: Identifier,
    /// The identity. It need not exist: one that does not holds none.
    pub identity_id: Identifier,
}

impl Query<GetContractFeeShareHoldingRequest> for ContractFeeShareHoldingQuery {
    fn query(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<GetContractFeeShareHoldingRequest, Error> {
        Ok(GetContractFeeShareHoldingRequest {
            version: Some(get_contract_fee_share_holding_request::Version::V0(
                GetContractFeeShareHoldingRequestV0 {
                    contract_id: self.contract_id.to_vec(),
                    identity_id: self.identity_id.to_vec(),
                    prove: settings.prove,
                },
            )),
        })
    }
}

impl Fetch for ContractFeeShareHoldingState {
    type Query = GetContractFeeShareHoldingRequest;
    type Request = GetContractFeeShareHoldingRequest;
}

impl FetchUnproved for ContractFeeShareHoldingState {
    type Request = GetContractFeeShareHoldingRequest;
}

/// Query for one page of the holders of a contract's fee shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareHoldersPageQuery {
    /// The contract.
    pub contract_id: Identifier,
    /// The cursor and the limit.
    pub query: ContractFeeShareHoldersQuery,
}

impl ContractFeeShareHoldersPageQuery {
    /// The first page, up to the page cap of `platform_version`: the version of the network
    /// queried (`Sdk::version`), whose cap is the one the node enforces.
    pub fn new(contract_id: Identifier, platform_version: &PlatformVersion) -> Self {
        Self {
            contract_id,
            query: ContractFeeShareHoldersQuery {
                start_after: None,
                limit: default_contract_fee_share_holders_limit(platform_version),
            },
        }
    }

    /// Bounds the page to `limit` holders.
    pub fn with_limit(mut self, limit: u16) -> Self {
        self.query.limit = limit;
        self
    }

    /// Continues after the identity `start_after`, which need not hold shares.
    pub fn with_start_after(mut self, start_after: Identifier) -> Self {
        self.query.start_after = Some(start_after);
        self
    }

    /// The query for the page after `page`, or `None` when `page` holds fewer holders than the
    /// limit and so was the last.
    pub fn after(&self, page: &ContractFeeShareHolders) -> Option<Self> {
        if page.len() < usize::from(self.query.limit) {
            return None;
        }
        page.last()
            .map(|(identity_id, _)| self.with_start_after(*identity_id))
    }
}

impl Query<GetContractFeeShareHoldersRequest> for ContractFeeShareHoldersPageQuery {
    fn query(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<GetContractFeeShareHoldersRequest, Error> {
        Ok(GetContractFeeShareHoldersRequest {
            version: Some(get_contract_fee_share_holders_request::Version::V0(
                GetContractFeeShareHoldersRequestV0 {
                    contract_id: self.contract_id.to_vec(),
                    start_after: self.query.start_after.map(|id| id.to_vec()),
                    limit: Some(u32::from(self.query.limit)),
                    prove: settings.prove,
                },
            )),
        })
    }
}

/// Fetch one page of the holders of a contract's fee shares, in identity id order.
///
/// ## Supported query types
///
/// * [`ContractFeeShareHoldersPageQuery`] - the contract, the cursor and the limit
/// * `GetContractFeeShareHoldersRequest` - a request built by hand
impl FetchMany<Identifier, ContractFeeShareHolders> for ContractFeeShareHolding {
    type Query = GetContractFeeShareHoldersRequest;
    type Request = GetContractFeeShareHoldersRequest;
}

impl FetchUnproved for ContractFeeShareHolders {
    type Request = GetContractFeeShareHoldersRequest;
}

/// Query for one page of the open offers of a contract's fee shares for sale.
///
/// A page is in seller id order, the order the offers are stored in. Nothing sorts it by
/// price, on the node or here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareOffersPageQuery {
    /// The contract.
    pub contract_id: Identifier,
    /// The cursor and the limit.
    pub query: ContractFeeShareOffersQuery,
}

impl ContractFeeShareOffersPageQuery {
    /// The first page, up to the page cap of `platform_version`: the version of the network
    /// queried (`Sdk::version`), whose cap is the one the node enforces.
    pub fn new(contract_id: Identifier, platform_version: &PlatformVersion) -> Self {
        Self {
            contract_id,
            query: ContractFeeShareOffersQuery {
                start_after: None,
                limit: default_contract_fee_share_offers_limit(platform_version),
            },
        }
    }

    /// The page of one that holds the offer of `seller_id` when the seller has one: it starts
    /// right before the seller, so it holds the first offer at or after it. Read the answer
    /// with [`offer_of_seller`], which tells the seller's own offer from a later seller's.
    pub fn of_seller(contract_id: Identifier, seller_id: Identifier) -> Self {
        Self {
            contract_id,
            query: ContractFeeShareOffersQuery::of_seller(seller_id),
        }
    }

    /// Bounds the page to `limit` offers.
    pub fn with_limit(mut self, limit: u16) -> Self {
        self.query.limit = limit;
        self
    }

    /// Continues after the identity `start_after`, which need not offer shares.
    pub fn with_start_after(mut self, start_after: Identifier) -> Self {
        self.query.start_after = Some(start_after);
        self
    }

    /// The query for the page after `page`, or `None` when `page` holds fewer offers than the
    /// limit and so was the last.
    pub fn after(&self, page: &ContractFeeShareOffers) -> Option<Self> {
        if page.len() < usize::from(self.query.limit) {
            return None;
        }
        page.last()
            .map(|(seller_id, _)| self.with_start_after(*seller_id))
    }
}

impl Query<GetContractFeeShareOffersRequest> for ContractFeeShareOffersPageQuery {
    fn query(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<GetContractFeeShareOffersRequest, Error> {
        Ok(GetContractFeeShareOffersRequest {
            version: Some(get_contract_fee_share_offers_request::Version::V0(
                GetContractFeeShareOffersRequestV0 {
                    contract_id: self.contract_id.to_vec(),
                    start_after: self.query.start_after.map(|id| id.to_vec()),
                    limit: Some(u32::from(self.query.limit)),
                    prove: settings.prove,
                },
            )),
        })
    }
}

/// Fetch one page of the open offers of a contract's fee shares for sale, in seller id order.
///
/// ## Supported query types
///
/// * [`ContractFeeShareOffersPageQuery`] - the contract, the cursor and the limit
/// * `GetContractFeeShareOffersRequest` - a request built by hand
impl FetchMany<Identifier, ContractFeeShareOffers> for ContractFeeShareOffer {
    type Query = GetContractFeeShareOffersRequest;
    type Request = GetContractFeeShareOffersRequest;
}

impl FetchUnproved for ContractFeeShareOffers {
    type Request = GetContractFeeShareOffersRequest;
}

impl Sdk {
    /// The offer `seller_id` has open of the fee shares of `contract_id`, or `None` when it has
    /// none, proved either way.
    ///
    /// It asks for the page of one that starts right before the seller
    /// ([`ContractFeeShareOffersPageQuery::of_seller`]): the proof of that page shows the first
    /// offer at or after the seller, which is the seller's own or shows there is none at its
    /// id. A contract that declares no fee shares answers `None`, and one the network does not
    /// hold is an error.
    ///
    /// The offer is what the network held when it answered. A caller that buys from it names
    /// the price it agrees to itself
    /// ([`FeeSharePurchaseTransitionBuilder`](crate::platform::transition::fee_shares::FeeSharePurchaseTransitionBuilder)):
    /// nothing here agrees to a price in its name.
    pub async fn fetch_contract_fee_share_offer(
        &self,
        contract_id: Identifier,
        seller_id: Identifier,
    ) -> Result<Option<ContractFeeShareOffer>, Error> {
        let query = ContractFeeShareOffersPageQuery::of_seller(contract_id, seller_id);
        let page = ContractFeeShareOffer::fetch_many(self, query).await?;
        Ok(offer_of_seller(&page, &seller_id))
    }
}
