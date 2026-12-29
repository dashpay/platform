//! The fee shares of a data contract: what one identity holds of them and what that is owed
//! (`getContractFeeShareHolding`), and who holds them, paged (`getContractFeeShareHolders`).
//!
//! A contract may divide its owner fee pot into shares (`config.feeShares`). Each holder claims
//! what its own shares earned, whenever it is owed something, with a claim of the `owner` pot
//! (see [`ClaimContractFees`](crate::platform::transition::contract_fee_claim)). No protocol
//! version admits a contract that declares fee shares yet, so on a network every contract reads
//! as one without them.
//!
//! * [`ContractFeeShareHoldingState::fetch`] with a [`ContractFeeShareHoldingQuery`] returns the
//!   identity's holding, the credits in the pot and what the shareholders were paid out of it,
//!   proved together. [`ContractFeeShareHoldingState::owed`] computes what the holding is owed
//!   from them and the contract the caller holds, and refuses any other contract.
//! * [`ContractFeeShareHolding::fetch_many`] with a [`ContractFeeShareHoldersPageQuery`] returns
//!   one page of the holders in identity id order; the query's
//!   [`after`](ContractFeeShareHoldersPageQuery::after) is the query of the next page.
//!
//! What is not there has an answer of its own:
//!
//! * an identity that holds none has no [`holding`](ContractFeeShareHoldingState::holding), and
//!   is owed 0;
//! * a contract that declares no fee shares has no
//!   [`paid_out`](ContractFeeShareHoldingState::paid_out) either
//!   ([`declares_fee_shares`](ContractFeeShareHoldingState::declares_fee_shares)), and an empty
//!   page of holders;
//! * a contract the network does not hold is an error on the node, not an absent result.
//!
//! Both results also implement [`FetchUnproved`] for the unverified fast path. The SDK sends
//! neither request before the network has proven protocol version 16.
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
use crate::Error;
use dapi_grpc::platform::v0::get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequestV0;
use dapi_grpc::platform::v0::{
    get_contract_fee_share_holders_request, get_contract_fee_share_holding_request,
    GetContractFeeShareHoldersRequest, GetContractFeeShareHoldingRequest,
};
use dpp::version::PlatformVersion;
pub use drive_proof_verifier::types::contract_fee_shares::{
    default_contract_fee_share_holders_limit, ContractFeeShareHolders,
    ContractFeeShareHoldersQuery, ContractFeeShareHolding, ContractFeeShareHoldingState,
    ContractFeeShareOwedError, FeeSharesAccountingError, FeeSharesIndex, FeeSharesPaidOut,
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
