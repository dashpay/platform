use crate::drive::contract::fee_pots::types::{
    ContractFeeShareHoldersQuery, ContractFeeShareOffersQuery,
};
use crate::drive::contract::paths::{
    contract_fee_pots_path_vec, contract_fee_share_holdings_path_vec,
    contract_fee_share_offers_path_vec, contract_fee_shares_path_vec, contract_last_fee_claim_key,
    contract_other_path_vec, CONTRACT_FEE_SHARES_KEY, CONTRACT_FEE_SHARES_PAID_OUT_KEY,
    CONTRACT_FEE_SHARE_HOLDINGS_KEY, CONTRACT_FEE_SHARE_OFFERS_KEY,
};
use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::identifier::Identifier;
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

    /// The query for the holdings several identities have of a contract's fee shares:
    /// `[64, contract id, 2, 80, H] -> identity ids`. Its proof shows each holding, or that
    /// the identity holds none. The keys follow from the identifiers alone: whether the
    /// contract declares fee shares, or exists, changes nothing about them.
    pub fn contract_fee_share_holdings_query(
        contract_id: [u8; 32],
        identity_ids: &[[u8; 32]],
    ) -> PathQuery {
        let mut query = Query::new();
        for identity_id in identity_ids {
            query.insert_key(identity_id.to_vec());
        }
        PathQuery::new(
            contract_fee_share_holdings_path_vec(&contract_id),
            SizedQuery::new(query, None, None),
        )
    }

    /// The query for one identity's offer of a contract's fee shares for sale:
    /// `[64, contract id, 2, 80, O] -> seller id`. Its proof shows the offer, or that the
    /// identity offers none. The key follows from the identifiers alone: whether the contract
    /// declares fee shares, or exists, changes nothing about it.
    pub fn contract_fee_share_offer_query(contract_id: [u8; 32], seller_id: [u8; 32]) -> PathQuery {
        let mut query = Query::new();
        query.insert_key(seller_id.to_vec());
        PathQuery::new(
            contract_fee_share_offers_path_vec(&contract_id),
            SizedQuery::new(query, None, None),
        )
    }

    /// The parts of the query the proof of a transfer of fee shares is of: the holdings of
    /// the sender and of the recipient, and the sender's offer of shares for sale, which a
    /// transfer lowers when it leaves the sender with fewer shares than it offers.
    ///
    /// Every key follows from the transfer and its signer alone, so the query is the same
    /// whatever the contract declares: a contract may gain its fee shares in the block the
    /// proof is of, and whoever verifies holds one copy of it.
    pub fn contract_fee_share_transfer_queries(
        contract_id: [u8; 32],
        sender_id: [u8; 32],
        recipient_id: [u8; 32],
    ) -> Vec<PathQuery> {
        vec![
            Self::contract_fee_share_holdings_query(contract_id, &[sender_id, recipient_id]),
            Self::contract_fee_share_offer_query(contract_id, sender_id),
        ]
    }

    /// The parts of the query the proof of a purchase of fee shares is of: the holdings of
    /// the buyer and of the seller, the seller's offer, and the credit balances of both, which
    /// the price moves between.
    ///
    /// Every key follows from the purchase and its signer alone, as for a transfer.
    pub fn contract_fee_share_purchase_queries(
        contract_id: [u8; 32],
        buyer_id: [u8; 32],
        seller_id: [u8; 32],
    ) -> Vec<PathQuery> {
        vec![
            Self::contract_fee_share_holdings_query(contract_id, &[buyer_id, seller_id]),
            Self::contract_fee_share_offer_query(contract_id, seller_id),
            Self::balances_for_identity_ids_query(&[buyer_id, seller_id]),
        ]
    }

    /// The query for what the holders of a contract's fee shares were ever paid out of its
    /// owner fee pot: `[64, contract id, 2, 80] -> P`. Its proof shows the total, or that the
    /// contract has no fee shares: the item is written with the fee shares tree and never
    /// removed, so it is there exactly when the contract declares fee shares.
    pub fn contract_fee_shares_paid_out_query(contract_id: [u8; 32]) -> PathQuery {
        let mut query = Query::new();
        query.insert_key(CONTRACT_FEE_SHARES_PAID_OUT_KEY.to_vec());
        PathQuery::new(
            contract_fee_shares_path_vec(&contract_id),
            SizedQuery::new(query, None, None),
        )
    }

    /// The parts of the query the proof of a claim of a contract's owner fee pot is of, from
    /// the producers that can hold a contract with fee shares (generation 2 of
    /// `prove_state_transition`, protocol version 16):
    ///
    /// * `[96] -> claimant id`: the claimant's balance;
    /// * `[40, 64] -> contract id`: the owner pot;
    /// * `[64, contract id, 2] -> 32`: the pot's last claim;
    /// * `[64, contract id, 2, 80] -> P`: what the holders of the fee shares were paid out;
    /// * `[64, contract id, 2, 80, H] -> claimant id`: the claimant's holding.
    ///
    /// Every key follows from the transition alone, the contract's id and the claimant, so the
    /// query is the same whatever the contract declares and whichever revision of it a reader
    /// holds. That is the point of it: an update may add fee shares to a contract in the very
    /// block that pays its owner pot out, and a query that depended on the declaration would
    /// then be one query for the state before that block and another for the state after it.
    /// A key that does not exist is proved absent, the fee shares tree as a whole included.
    ///
    /// It holds what either kind of claim needs. An ordinary claim pays the contract owner,
    /// who is then the claimant, and records the pot's last claim. The claim of a holding pays
    /// the claimant what the holding is owed, which the pot, what was paid out and the holding
    /// say with dpp's accounting. The contract owner's balance is not proved when somebody
    /// else signs: no claim by another identity pays the owner.
    pub fn contract_owner_pot_claim_queries(
        contract_id: [u8; 32],
        claimant_id: [u8; 32],
    ) -> Vec<PathQuery> {
        vec![
            Self::balances_for_identity_ids_query(&[claimant_id]),
            Self::contract_fee_pot_query(contract_id, ContractFeePot::Owner),
            Self::contract_last_fee_claims_query(contract_id, &[ContractFeePot::Owner]),
            Self::contract_fee_shares_paid_out_query(contract_id),
            Self::contract_fee_share_holding_query(contract_id, claimant_id),
        ]
    }

    /// [`Self::contract_owner_pot_claim_queries`] merged into the one query the prover proves
    /// and the reader of the state before a block lists the keys of.
    pub fn contract_owner_pot_claim_query(
        contract_id: [u8; 32],
        claimant_id: [u8; 32],
        grove_version: &GroveVersion,
    ) -> Result<PathQuery, Error> {
        let queries = Self::contract_owner_pot_claim_queries(contract_id, claimant_id);
        Ok(PathQuery::merge(queries.iter().collect(), grove_version)?)
    }

    /// The query for everything that says what one identity's holding of a contract's fee shares
    /// is owed, merged into one proof: the holding, the contract's owner fee pot and what the
    /// shareholders were paid out of it. Each is proved present or absent, and on a contract
    /// that declares no fee shares the tree the holding and what was paid out live in is.
    ///
    /// It is of three of the five keys of [`Self::contract_owner_pot_claim_queries`]: a balance
    /// and a last claim say nothing about what a holding is owed.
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
        Self::contract_fee_shares_page_query(
            contract_id,
            CONTRACT_FEE_SHARE_HOLDINGS_KEY,
            holders_query.start_after,
            holders_query.limit,
        )
    }

    /// The query for one page of the open offers of a contract's fee shares for sale, in
    /// seller id order: `[64, contract id, 2] -> 80 -> O -> seller ids`.
    ///
    /// It starts above the fee shares tree, as the query of the holders does and for the same
    /// reason: a contract that declares no fee shares has no such tree, and its page is then
    /// proved empty by the absence of the tree.
    ///
    /// The offers are keyed by their sellers and kept nowhere else, so no page comes in the
    /// order of the prices.
    pub fn contract_fee_share_offers_query(
        contract_id: [u8; 32],
        offers_query: &ContractFeeShareOffersQuery,
    ) -> PathQuery {
        Self::contract_fee_shares_page_query(
            contract_id,
            CONTRACT_FEE_SHARE_OFFERS_KEY,
            offers_query.start_after,
            offers_query.limit,
        )
    }

    /// One page of the entries of `tree_key`, a tree of the contract's fee shares keyed by
    /// identity id: at most `limit` of them after `start_after`.
    fn contract_fee_shares_page_query(
        contract_id: [u8; 32],
        tree_key: &[u8; 1],
        start_after: Option<Identifier>,
        limit: u16,
    ) -> PathQuery {
        let mut entries = Query::new();
        match start_after {
            None => entries.insert_all(),
            Some(identity_id) => entries.insert_range_after(identity_id.to_vec()..),
        }
        let mut query = Query::new();
        query.insert_key(vec![CONTRACT_FEE_SHARES_KEY]);
        query.set_subquery_path(vec![tree_key.to_vec()]);
        query.set_subquery(entries);
        PathQuery::new(
            contract_other_path_vec(&contract_id),
            SizedQuery::new(query, Some(limit), None),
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
        Self::check_contract_fee_shares_page_limit(query.limit, "holders", platform_version)
    }

    /// A page of offers has the bounds a page of holders has, written in the same place and
    /// called by the same three: Drive, the node's query handler and the proof verifier.
    pub fn check_contract_fee_share_offers_query(
        query: &ContractFeeShareOffersQuery,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        Self::check_contract_fee_shares_page_limit(query.limit, "offers", platform_version)
    }

    fn check_contract_fee_shares_page_limit(
        limit: u16,
        what: &str,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let max_limit = platform_version.drive_abci.query.max_returned_elements;
        if limit == 0 || limit > max_limit {
            return Err(Error::Query(QuerySyntaxError::InvalidLimit(format!(
                "contract fee share {} limit must be between 1 and {}, got {}",
                what, max_limit, limit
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
