use crate::drive::contract::fee_pots::types::ContractFeeShareHoldersQuery;
use crate::drive::contract::paths::{
    contract_fee_pots_path_vec, contract_fee_share_holdings_path_vec, contract_fee_shares_path_vec,
    contract_last_fee_claim_key, contract_other_path_vec, CONTRACT_FEE_SHARES_KEY,
    CONTRACT_FEE_SHARES_PAID_OUT_KEY, CONTRACT_FEE_SHARE_HOLDINGS_KEY,
};
use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::version::PlatformVersion;
use grovedb::{PathQuery, Query, SizedQuery};
use grovedb_version::version::GroveVersion;

impl Drive {
    /// The query for one fee pot of a contract: `[40, 64 | 192] -> contract id`.
    pub fn contract_fee_pot_query(contract_id: [u8; 32], pot: ContractFeePot) -> PathQuery {
        let mut query = Query::new();
        query.insert_key(contract_id.to_vec());
        PathQuery::new(
            contract_fee_pots_path_vec(pot),
            SizedQuery::new(query, None, None),
        )
    }

    /// The query for the last claims of the given pots of a contract:
    /// `[64, contract id, 2] -> 32 | 96`.
    pub fn contract_last_fee_claims_query(
        contract_id: [u8; 32],
        pots: &[ContractFeePot],
    ) -> PathQuery {
        let mut query = Query::new();
        for pot in pots {
            query.insert_key(contract_last_fee_claim_key(*pot).to_vec());
        }
        PathQuery::new(
            contract_other_path_vec(&contract_id),
            SizedQuery::new(query, None, None),
        )
    }

    /// The query for one identity's holding of a contract's fee shares:
    /// `[64, contract id, 2, 80, H] -> identity id`. Its proof shows the holding, or that the
    /// identity holds none.
    pub fn contract_fee_share_holding_query(
        contract_id: [u8; 32],
        identity_id: [u8; 32],
    ) -> PathQuery {
        let mut query = Query::new();
        query.insert_key(identity_id.to_vec());
        PathQuery::new(
            contract_fee_share_holdings_path_vec(&contract_id),
            SizedQuery::new(query, None, None),
        )
    }

    /// The query for what the shareholders of a contract were paid out of its owner fee pot:
    /// `[64, contract id, 2, 80] -> P`.
    pub fn contract_fee_shares_paid_out_query(contract_id: [u8; 32]) -> PathQuery {
        let mut query = Query::new();
        query.insert_key(CONTRACT_FEE_SHARES_PAID_OUT_KEY.to_vec());
        PathQuery::new(
            contract_fee_shares_path_vec(&contract_id),
            SizedQuery::new(query, None, None),
        )
    }

    /// The query for everything that says what one identity's holding of a contract's fee shares
    /// is owed, merged into one proof: the holding, the contract's owner fee pot and what the
    /// shareholders were paid out of it. Each is proved present or absent, and on a contract
    /// that declares no fee shares the tree the holding and what was paid out live in is.
    pub fn contract_fee_share_holding_state_query(
        contract_id: [u8; 32],
        identity_id: [u8; 32],
        grove_version: &GroveVersion,
    ) -> Result<PathQuery, Error> {
        let pot = Self::contract_fee_pot_query(contract_id, ContractFeePot::Owner);
        let holding = Self::contract_fee_share_holding_query(contract_id, identity_id);
        let paid_out = Self::contract_fee_shares_paid_out_query(contract_id);
        Ok(PathQuery::merge(
            vec![&pot, &holding, &paid_out],
            grove_version,
        )?)
    }

    /// The query for one page of the holders of a contract's fee shares, in identity id order:
    /// `[64, contract id, 2] -> 80 -> H -> identity ids`.
    ///
    /// It starts above the fee shares tree, not at the holdings, because a contract that
    /// declares no fee shares has no such tree: its page is then proved empty by the absence of
    /// the tree, where a query that started inside it could not be proved.
    pub fn contract_fee_share_holders_query(
        contract_id: [u8; 32],
        holders_query: &ContractFeeShareHoldersQuery,
    ) -> PathQuery {
        let mut holders = Query::new();
        match holders_query.start_after {
            None => holders.insert_all(),
            Some(identity_id) => holders.insert_range_after(identity_id.to_vec()..),
        }
        let mut query = Query::new();
        query.insert_key(vec![CONTRACT_FEE_SHARES_KEY]);
        query.set_subquery_path(vec![CONTRACT_FEE_SHARE_HOLDINGS_KEY.to_vec()]);
        query.set_subquery(holders);
        PathQuery::new(
            contract_other_path_vec(&contract_id),
            SizedQuery::new(query, Some(holders_query.limit), None),
        )
    }

    /// A page of holders names at least one and at most `max_returned_elements` of them, which
    /// bounds the proof the verifier accepts. The one place the bounds are written: Drive, the
    /// node's query handler and the proof verifier all call it, so a request the node refuses is
    /// one the verifier refuses.
    pub fn check_contract_fee_share_holders_query(
        query: &ContractFeeShareHoldersQuery,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let max_limit = platform_version.drive_abci.query.max_returned_elements;
        if query.limit == 0 || query.limit > max_limit {
            return Err(Error::Query(QuerySyntaxError::InvalidLimit(format!(
                "contract fee share holders limit must be between 1 and {}, got {}",
                max_limit, query.limit
            ))));
        }
        Ok(())
    }

    /// The query for the given pots of a contract and the epochs they were last claimed in,
    /// merged into one proof.
    pub fn contract_fee_pots_query(
        contract_id: [u8; 32],
        pots: &[ContractFeePot],
        grove_version: &GroveVersion,
    ) -> Result<PathQuery, Error> {
        let mut queries: Vec<PathQuery> = pots
            .iter()
            .map(|pot| Self::contract_fee_pot_query(contract_id, *pot))
            .collect();
        queries.push(Self::contract_last_fee_claims_query(contract_id, pots));
        Ok(PathQuery::merge(queries.iter().collect(), grove_version)?)
    }
}
