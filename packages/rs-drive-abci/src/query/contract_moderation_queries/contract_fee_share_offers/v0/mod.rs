use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::contract_moderation_queries::identifier_from_request;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_contract_fee_share_offers_request::GetContractFeeShareOffersRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_offers_response::{
    get_contract_fee_share_offers_response_v0, ContractFeeShareOffer as ContractFeeShareOfferProto,
    ContractFeeShareOffers as ContractFeeShareOffersProto, GetContractFeeShareOffersResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::contract::fee_pots::types::{
    ContractFeeShareOffersQuery, ContractFeeShareSellerOffer,
};
use drive::drive::Drive;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    /// Returns one page of the open offers of a contract's fee shares for sale, in seller id
    /// order, each with the shares offered and the price of one. The page is empty when the
    /// contract declares no fee shares, and the proved form proves that.
    ///
    /// The offers are stored under their sellers and nowhere else, so the page is not in the
    /// order of the prices, and nothing here sorts it: a client that wants the cheapest offer
    /// reads every page.
    ///
    /// The contract has to exist: a proof under a contract that is not there would read as one
    /// of a contract without fee shares.
    pub(super) fn query_contract_fee_share_offers_v0(
        &self,
        GetContractFeeShareOffersRequestV0 {
            contract_id,
            start_after,
            limit,
            prove,
        }: GetContractFeeShareOffersRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetContractFeeShareOffersResponseV0>, Error> {
        let contract_id =
            check_validation_result_with_data!(identifier_from_request(contract_id, "contract_id"));
        let query = ContractFeeShareOffersQuery {
            start_after: check_validation_result_with_data!(start_after
                .map(|bytes| identifier_from_request(bytes, "start_after"))
                .transpose()),
            // The page size when the request names none: the largest page, the number the proof
            // verifier assumes as well. A limit no u16 holds is past every bound, and is refused
            // below as the largest u16 is.
            limit: limit.map_or(
                platform_version.drive_abci.query.max_returned_elements,
                |limit| u16::try_from(limit).unwrap_or(u16::MAX),
            ),
        };
        // The bounds of a page are Drive's, which the proof verifier calls too. Refused here as
        // an invalid argument: left to the fetch or the proof below, the same refusal would
        // reach the client as an unknown node failure.
        if let Err(error) = Drive::check_contract_fee_share_offers_query(&query, platform_version) {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(error.to_string()),
            ));
        }
        check_validation_result_with_data!(
            self.fetch_queried_contract(contract_id, platform_version)?
        );

        // Before protocol version 16 the Drive reads are not active, which every node at this
        // height shares, so they are refused as a query error rather than an internal one.
        let result = if prove {
            let proof = check_validation_result_with_data!(self
                .drive
                .prove_contract_fee_share_offers(contract_id, &query, None, platform_version));
            get_contract_fee_share_offers_response_v0::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let offers = check_validation_result_with_data!(self
                .drive
                .fetch_contract_fee_share_offers(contract_id, &query, None, platform_version));
            get_contract_fee_share_offers_response_v0::Result::Offers(ContractFeeShareOffersProto {
                offers: offers.into_iter().map(offer_to_response).collect(),
            })
        };

        Ok(QueryValidationResult::new_with_data(
            GetContractFeeShareOffersResponseV0 {
                result: Some(result),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            },
        ))
    }
}

fn offer_to_response(entry: ContractFeeShareSellerOffer) -> ContractFeeShareOfferProto {
    ContractFeeShareOfferProto {
        seller_id: entry.seller_id.to_vec(),
        shares: entry.offer.shares,
        price_per_share: entry.offer.price_per_share,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::contract_moderation_queries::tests::{
        store_contract, store_contract_with_fee_shares, store_fee_share_offer,
        FEE_SHARES_PROTOCOL_VERSION,
    };
    use crate::query::tests::setup_platform;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::dashcore::Network;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identifier::Identifier;
    use drive::drive::contract::fee_pots::types::ContractFeeShareOffer;

    fn request(
        contract_id: Vec<u8>,
        start_after: Option<Vec<u8>>,
        limit: Option<u32>,
        prove: bool,
    ) -> GetContractFeeShareOffersRequestV0 {
        GetContractFeeShareOffersRequestV0 {
            contract_id,
            start_after,
            limit,
            prove,
        }
    }

    /// The page the query answers with, unproved and proved, checked to agree. The proof is
    /// verified for the limit the request names, or the largest page when it names none.
    fn answered(
        platform: &TempPlatform<MockCoreRPCLike>,
        state: &PlatformState,
        contract_id: Identifier,
        start_after: Option<Identifier>,
        limit: Option<u32>,
        platform_version: &PlatformVersion,
    ) -> Vec<ContractFeeShareSellerOffer> {
        let query = |prove| {
            let result = platform
                .query_contract_fee_share_offers_v0(
                    request(
                        contract_id.to_vec(),
                        start_after.map(|id| id.to_vec()),
                        limit,
                        prove,
                    ),
                    state,
                    platform_version,
                )
                .expect("expected query to succeed");
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            let response = result.data.expect("expected a response");
            assert!(response.metadata.is_some());
            response.result.expect("expected a result")
        };
        let get_contract_fee_share_offers_response_v0::Result::Offers(unproved) = query(false)
        else {
            panic!("expected the offers");
        };
        let get_contract_fee_share_offers_response_v0::Result::Proof(proof) = query(true) else {
            panic!("expected a proof");
        };
        let (_, proved) = Drive::verify_contract_fee_share_offers(
            &proof.grovedb_proof,
            contract_id,
            &ContractFeeShareOffersQuery {
                start_after,
                limit: limit.map_or(
                    platform_version.drive_abci.query.max_returned_elements,
                    |limit| limit as u16,
                ),
            },
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(
            unproved.offers,
            proved
                .iter()
                .copied()
                .map(offer_to_response)
                .collect::<Vec<_>>()
        );
        proved
    }

    #[test]
    fn should_refuse_malformed_requests_and_an_unknown_contract() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let id = vec![1; 32];
        for prove in [false, true] {
            for (malformed, needle) in [
                (request(vec![0; 8], None, None, prove), "contract_id"),
                (
                    request(id.clone(), Some(vec![0; 8]), None, prove),
                    "start_after",
                ),
                (
                    request(id.clone(), None, Some(0), prove),
                    "between 1 and 100",
                ),
                (
                    request(id.clone(), None, Some(101), prove),
                    "between 1 and 100",
                ),
                (
                    request(id.clone(), None, Some(65_537), prove),
                    "between 1 and 100",
                ),
            ] {
                let result = platform
                    .query_contract_fee_share_offers_v0(malformed, &state, version)
                    .expect("expected query to succeed");
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [QueryError::InvalidArgument(message)] if message.contains(needle)
                    ),
                    "expected a refusal naming {needle}, got {:?}",
                    result.errors
                );
            }

            let result = platform
                .query_contract_fee_share_offers_v0(
                    request(id.clone(), None, None, prove),
                    &state,
                    version,
                )
                .expect("expected query to succeed");
            assert!(
                matches!(result.errors.as_slice(), [QueryError::NotFound(_)]),
                "{:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_answer_with_an_empty_page_where_there_are_no_offers() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let without_fee_shares = store_contract(&platform, true, false, version);
        let without_offers = store_contract_with_fee_shares(&platform, &[([4; 32], 9)], version);
        for contract in [&without_fee_shares, &without_offers] {
            for (start_after, limit) in [
                (None, None),
                (None, Some(1)),
                (Some(Identifier::from([3; 32])), Some(100)),
            ] {
                let page = answered(
                    &platform,
                    &state,
                    contract.id(),
                    start_after,
                    limit,
                    version,
                );
                assert!(page.is_empty(), "{page:?}");
            }
        }
    }

    #[test]
    fn should_page_over_every_offer_once_in_seller_order() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let holders: Vec<([u8; 32], u32)> = (1..=7u8).rev().map(|n| ([n; 32], 100)).collect();
        let contract = store_contract_with_fee_shares(&platform, &holders, version);
        // The dearest offer is the first seller's: a page is not in the order of the prices.
        let offer_of = |n: u8| ContractFeeShareOffer {
            shares: u32::from(n),
            price_per_share: 1_000 - u64::from(n),
        };
        for n in (1..=7u8).rev() {
            store_fee_share_offer(&platform, &contract, [n; 32], offer_of(n), version);
        }

        for limit in [1u32, 3, 7, 8] {
            let mut found = vec![];
            let mut start_after = None;
            loop {
                let page = answered(
                    &platform,
                    &state,
                    contract.id(),
                    start_after,
                    Some(limit),
                    version,
                );
                let was_last = page.len() < limit as usize;
                start_after = page.last().map(|entry| entry.seller_id);
                found.extend(page.into_iter().map(|entry| (entry.seller_id, entry.offer)));
                if was_last {
                    break;
                }
            }
            let expected: Vec<(Identifier, ContractFeeShareOffer)> = (1..=7u8)
                .map(|n| (Identifier::from([n; 32]), offer_of(n)))
                .collect();
            assert_eq!(found, expected, "pages of {limit}");
        }
        // Without a limit, the largest page.
        assert_eq!(
            answered(&platform, &state, contract.id(), None, None, version).len(),
            7
        );
    }

    /// One seller's offer is the page of one that starts right before it.
    #[test]
    fn should_answer_for_one_seller_through_a_page_of_one() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let contract =
            store_contract_with_fee_shares(&platform, &[([3; 32], 50), ([9; 32], 50)], version);
        let offer = ContractFeeShareOffer {
            shares: 20,
            price_per_share: u64::MAX,
        };
        store_fee_share_offer(&platform, &contract, [9; 32], offer, version);

        let offer_of = |seller: [u8; 32]| {
            let seller_id = Identifier::from(seller);
            let query = ContractFeeShareOffersQuery::of_seller(seller_id);
            answered(
                &platform,
                &state,
                contract.id(),
                query.start_after,
                Some(u32::from(query.limit)),
                version,
            )
            .into_iter()
            .find(|entry| entry.seller_id == seller_id)
            .map(|entry| entry.offer)
        };
        assert_eq!(offer_of([9; 32]), Some(offer));
        // A holder without an offer, an identity before the seller and one after it.
        for seller in [[3; 32], [0; 32], [0xff; 32]] {
            assert_eq!(offer_of(seller), None);
        }
    }
}
