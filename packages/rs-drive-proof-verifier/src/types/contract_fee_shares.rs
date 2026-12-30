//! Contract fee share query results and the wire conversions the proved and unproved paths share:
//! one identity's holding of a contract's fee shares with everything that says what it is owed
//! ([`ContractFeeShareHoldingState`]), and one page of the holders of a contract
//! ([`ContractFeeShareHolders`], read with a [`ContractFeeShareHoldersQuery`]).

use crate::types::contract_moderation::{identifier_from_request, identifier_from_response};
use crate::types::RetrievedObjects;
use crate::Error;
use dapi_grpc::platform::v0::get_contract_fee_share_holders_response::ContractFeeShareHolder as ContractFeeShareHolderProto;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_response::ContractFeeShareHoldingState as ContractFeeShareHoldingStateProto;
use dapi_grpc::platform::v0::ContractFeeShareHolding as ContractFeeShareHoldingProto;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
pub use drive::drive::contract::fee_pots::types::{
    ContractFeeShareHolder, ContractFeeShareHoldersQuery, ContractFeeShareHolding,
    ContractFeeShareHoldingState, ContractFeeShareOwedError, FeeSharesAccountingError,
    FeeSharesIndex, FeeSharesPaidOut,
};
use drive::drive::Drive;

/// One page of the holders of a contract's fee shares, in identity id order, each with what it
/// holds. A page shorter than the limit is the last one. A contract that declares no fee shares
/// has an empty first page, and one that declares them never does.
pub type ContractFeeShareHolders = RetrievedObjects<Identifier, ContractFeeShareHolding>;

/// The page size a holders request without a limit asks for, which is also the largest page a
/// node returns: the platform version's `max_returned_elements`, the number the node reads too.
pub fn default_contract_fee_share_holders_limit(platform_version: &PlatformVersion) -> u16 {
    platform_version.drive_abci.query.max_returned_elements
}

/// The Drive query of a holders request.
pub fn holders_query_from_request(
    start_after: Option<&[u8]>,
    limit: Option<u32>,
    platform_version: &PlatformVersion,
) -> Result<ContractFeeShareHoldersQuery, Error> {
    let query = ContractFeeShareHoldersQuery {
        start_after: start_after
            .map(|bytes| identifier_from_request(bytes, "start_after"))
            .transpose()?,
        // A limit no u16 holds is past every bound, and is refused as the largest u16 is.
        limit: limit.map_or(
            default_contract_fee_share_holders_limit(platform_version),
            |limit| u16::try_from(limit).unwrap_or(u16::MAX),
        ),
    };
    // The bounds the node enforced, from the one place they are written.
    Drive::check_contract_fee_share_holders_query(&query, platform_version).map_err(|error| {
        Error::RequestError {
            error: error.to_string(),
        }
    })?;
    Ok(query)
}

/// A page of holders as the collection the SDK returns.
pub fn holders_from_page(page: Vec<ContractFeeShareHolder>) -> ContractFeeShareHolders {
    page.into_iter()
        .map(|holder| (holder.identity_id, Some(holder.holding)))
        .collect()
}

/// The u128 a response field holds, 16 bytes big-endian, naming the field in the error.
fn u128_from_response(bytes: &[u8], what: &str) -> Result<u128, Error> {
    <[u8; 16]>::try_from(bytes)
        .map(u128::from_be_bytes)
        .map_err(|_| Error::ResponseDecodeError {
            error: format!("{what} must be 16 bytes, got {}", bytes.len()),
        })
}

fn holding_from_response(
    holding: ContractFeeShareHoldingProto,
) -> Result<ContractFeeShareHolding, Error> {
    Ok(ContractFeeShareHolding {
        shares: holding.shares,
        settled_index: u128_from_response(
            &holding.settled_index,
            "fee share holding settled index",
        )?,
        unclaimed: holding.unclaimed,
    })
}

/// The holding, the pot and what was paid out of an unproved response. A contract with a holding
/// always holds what was paid out, so a response with the first alone is refused, as its proof
/// would be. The response does not name the contract: `contract_id` is the one the request does.
pub fn holding_state_from_response(
    contract_id: Identifier,
    state: ContractFeeShareHoldingStateProto,
) -> Result<ContractFeeShareHoldingState, Error> {
    if state.holding.is_some() && state.paid_out.is_none() {
        return Err(Error::ResponseDecodeError {
            error: "contract fee share holding response shows a holding but not what the \
                    shareholders were paid out"
                .to_string(),
        });
    }
    Ok(ContractFeeShareHoldingState {
        contract_id,
        holding: state.holding.map(holding_from_response).transpose()?,
        pot_credits: state.pot_credits,
        paid_out: state
            .paid_out
            .map(|bytes| u128_from_response(&bytes, "credits paid out"))
            .transpose()?,
    })
}

/// The holders of an unproved response. A page is in identity id order, after the cursor and no
/// longer than the limit, so a response that is not is refused: paging over it could miss
/// holders or never end.
pub fn holders_from_response(
    holders: Vec<ContractFeeShareHolderProto>,
    query: &ContractFeeShareHoldersQuery,
) -> Result<ContractFeeShareHolders, Error> {
    if holders.len() > usize::from(query.limit) {
        return Err(Error::ResponseDecodeError {
            error: format!(
                "{} fee share holders returned, the query asked for at most {}",
                holders.len(),
                query.limit
            ),
        });
    }
    let mut previous = query.start_after;
    let page = holders
        .into_iter()
        .map(|holder| {
            let identity_id =
                identifier_from_response(&holder.identity_id, "fee share holder identity id")?;
            if previous.is_some_and(|previous| identity_id <= previous) {
                return Err(Error::ResponseDecodeError {
                    error: format!("fee share holder {identity_id} is out of order"),
                });
            }
            previous = Some(identity_id);
            let holding = holder.holding.ok_or_else(|| Error::ResponseDecodeError {
                error: format!("fee share holder {identity_id} has no holding"),
            })?;
            Ok(ContractFeeShareHolder {
                identity_id,
                holding: holding_from_response(holding)?,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(holders_from_page(page))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(seed: u8) -> Identifier {
        Identifier::from([seed; 32])
    }

    fn holding_proto(shares: u32) -> ContractFeeShareHoldingProto {
        ContractFeeShareHoldingProto {
            shares,
            settled_index: wide(2),
            unclaimed: u64::MAX,
        }
    }

    fn wide(value: u128) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }

    fn holder_proto(seed: u8) -> ContractFeeShareHolderProto {
        ContractFeeShareHolderProto {
            identity_id: vec![seed; 32],
            holding: Some(holding_proto(u32::from(seed))),
        }
    }

    #[test]
    fn should_read_the_state_of_a_holding_of_an_unproved_response() {
        for (holding, paid_out) in [
            (Some(holding_proto(5)), Some(0)),
            (None, Some(7)),
            (None, Some(u128::from(u64::MAX))),
            (Some(holding_proto(5)), Some(u128::from(u64::MAX) + 1)),
            (Some(holding_proto(5)), Some(u128::MAX)),
            (None, None),
        ] {
            let state = holding_state_from_response(
                id(7),
                ContractFeeShareHoldingStateProto {
                    holding: holding.clone(),
                    pot_credits: 11,
                    paid_out: paid_out.map(wide),
                },
            )
            .expect("expected the state to be read");
            assert_eq!(
                state,
                ContractFeeShareHoldingState {
                    contract_id: id(7),
                    holding: holding.map(|_| ContractFeeShareHolding {
                        shares: 5,
                        settled_index: 2,
                        unclaimed: u64::MAX,
                    }),
                    pot_credits: 11,
                    paid_out,
                }
            );
        }

        let error = holding_state_from_response(
            id(7),
            ContractFeeShareHoldingStateProto {
                holding: Some(holding_proto(5)),
                pot_credits: 11,
                paid_out: None,
            },
        )
        .expect_err("expected a holding without what was paid out to be refused");
        assert!(matches!(error, Error::ResponseDecodeError { .. }));

        // A wide value of another size is refused, not padded or cut.
        for bytes in [vec![], vec![0; 8], vec![0; 17]] {
            let short_index = ContractFeeShareHoldingProto {
                settled_index: bytes.clone(),
                ..holding_proto(5)
            };
            for (holding, paid_out) in [(None, bytes), (Some(short_index), wide(0))] {
                let error = holding_state_from_response(
                    id(7),
                    ContractFeeShareHoldingStateProto {
                        holding,
                        pot_credits: 11,
                        paid_out: Some(paid_out),
                    },
                )
                .expect_err("expected the value to be refused");
                assert!(error.to_string().contains("must be 16 bytes"), "{error}");
            }
        }
    }

    /// The settled index is 128 bits wide on the wire and here: nothing narrows it on the way.
    #[test]
    fn should_read_a_settled_index_above_64_bits_whole() {
        let old_limit = u128::from(u64::MAX);
        for index in [old_limit - 1, old_limit, old_limit + 1, u128::MAX] {
            let holding = ContractFeeShareHoldingProto {
                settled_index: wide(index),
                ..holding_proto(5)
            };
            let state = holding_state_from_response(
                id(7),
                ContractFeeShareHoldingStateProto {
                    holding: Some(holding.clone()),
                    pot_credits: 11,
                    paid_out: Some(wide(index)),
                },
            )
            .expect("expected the state to be read");
            assert_eq!(state.holding.map(|held| held.settled_index), Some(index));
            assert_eq!(state.paid_out, Some(index));

            let page = holders_from_response(
                vec![ContractFeeShareHolderProto {
                    identity_id: vec![4; 32],
                    holding: Some(holding),
                }],
                &ContractFeeShareHoldersQuery {
                    start_after: None,
                    limit: 1,
                },
            )
            .expect("expected the page to be read");
            assert_eq!(page[&id(4)].map(|held| held.settled_index), Some(index));
        }
    }

    #[test]
    fn should_read_a_page_of_holders_of_an_unproved_response() {
        let query = ContractFeeShareHoldersQuery {
            start_after: Some(id(3)),
            limit: 2,
        };
        let page = holders_from_response(vec![holder_proto(4), holder_proto(9)], &query)
            .expect("expected the page to be read");
        assert_eq!(page.keys().copied().collect::<Vec<_>>(), [id(4), id(9)]);
        assert_eq!(page[&id(9)].map(|holding| holding.shares), Some(9));
        assert!(holders_from_response(vec![], &query)
            .expect("expected an empty page to be read")
            .is_empty());

        let without_holding = ContractFeeShareHolderProto {
            holding: None,
            ..holder_proto(4)
        };
        let short_id = ContractFeeShareHolderProto {
            identity_id: vec![4; 31],
            ..holder_proto(4)
        };
        for (refused, needle) in [
            (
                vec![holder_proto(4), holder_proto(5), holder_proto(6)],
                "at most 2",
            ),
            (vec![holder_proto(9), holder_proto(4)], "out of order"),
            (vec![holder_proto(4), holder_proto(4)], "out of order"),
            (vec![holder_proto(3)], "out of order"),
            (vec![without_holding], "no holding"),
            (vec![short_id], "32 byte"),
        ] {
            let error = holders_from_response(refused, &query)
                .expect_err("expected the page to be refused");
            assert!(error.to_string().contains(needle), "{needle}: {error}");
        }
    }

    #[test]
    fn should_read_a_holders_request_under_the_bounds_of_the_node() {
        let version = PlatformVersion::latest();
        let most = default_contract_fee_share_holders_limit(version);
        assert_eq!(
            holders_query_from_request(None, None, version).expect("expected a query"),
            ContractFeeShareHoldersQuery {
                start_after: None,
                limit: most,
            }
        );
        assert_eq!(
            holders_query_from_request(Some(&[3; 32]), Some(1), version).expect("expected a query"),
            ContractFeeShareHoldersQuery {
                start_after: Some(id(3)),
                limit: 1,
            }
        );
        for (start_after, limit) in [
            (None, Some(0)),
            (None, Some(u32::from(most) + 1)),
            // Not taken for the 1 its lowest 16 bits hold.
            (None, Some(65_537)),
            (Some([3; 31].as_slice()), None),
        ] {
            let error = holders_query_from_request(start_after, limit, version)
                .expect_err("expected the request to be refused");
            assert!(matches!(error, Error::RequestError { .. }), "{error:?}");
        }
    }
}
