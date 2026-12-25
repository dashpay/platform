use crate::drive::Drive;
use crate::drive::RootTree;
use dpp::address_funds::PlatformAddress;
use grovedb::{PathQuery, Query, QueryItem, SizedQuery};

/// The subtree that has clear addresses
pub const CLEAR_ADDRESS_POOL: &[u8; 1] = b"c";

/// The subtree that has clear addresses
pub const CLEAR_ADDRESS_POOL_U8: u8 = b'c';

/// The subtree that holds the public keys stored for addresses (protocol version 16): the
/// key type and the public key of each `P2pqkh` address that asked for its key to be stored,
/// under the address. It sits beside the balances and not inside them, as a balance is
/// rewritten on every change and travels in every balance proof.
pub const ADDRESS_PUBLIC_KEYS: &[u8; 1] = b"k";

/// The subtree that holds the public keys stored for addresses
pub const ADDRESS_PUBLIC_KEYS_U8: u8 = b'k';

impl Drive {
    /// Path to address balance storage.
    pub fn addresses_path() -> Vec<Vec<u8>> {
        vec![vec![RootTree::AddressBalances as u8]]
    }

    /// Path to the clear-address pool under address balances.
    pub fn clear_addresses_path() -> Vec<Vec<u8>> {
        vec![
            vec![RootTree::AddressBalances as u8],
            vec![CLEAR_ADDRESS_POOL_U8],
        ]
    }

    /// The query for a single address balance and nonce.
    pub fn balance_for_clear_address_query(address: &PlatformAddress) -> PathQuery {
        let path = Self::clear_addresses_path();
        let mut path_query = PathQuery::new_single_key(path, address.to_bytes());
        path_query.query.limit = Some(1);
        path_query
    }

    /// The query for multiple address balances and nonces.
    pub fn balances_for_clear_addresses_query<'a, I>(addresses: I) -> PathQuery
    where
        I: IntoIterator<Item = &'a PlatformAddress>,
    {
        let path = Self::clear_addresses_path();
        let mut query = Query::new();
        let mut limit: u16 = 0;
        for address in addresses {
            query.insert_item(QueryItem::Key(address.to_bytes()));
            limit = limit.saturating_add(1);
        }
        PathQuery {
            path,
            query: SizedQuery {
                query,
                limit: Some(limit),
                offset: None,
            },
        }
    }

    /// Path to the stored public keys of addresses, under address balances.
    pub fn address_public_keys_path() -> Vec<Vec<u8>> {
        vec![
            vec![RootTree::AddressBalances as u8],
            vec![ADDRESS_PUBLIC_KEYS_U8],
        ]
    }

    /// The query for the stored public keys of multiple addresses.
    pub fn public_keys_for_addresses_query<'a, I>(addresses: I) -> PathQuery
    where
        I: IntoIterator<Item = &'a PlatformAddress>,
    {
        let path = Self::address_public_keys_path();
        let mut query = Query::new();
        let mut limit: u16 = 0;
        for address in addresses {
            query.insert_item(QueryItem::Key(address.to_bytes()));
            limit = limit.saturating_add(1);
        }
        PathQuery {
            path,
            query: SizedQuery {
                query,
                limit: Some(limit),
                offset: None,
            },
        }
    }
}
