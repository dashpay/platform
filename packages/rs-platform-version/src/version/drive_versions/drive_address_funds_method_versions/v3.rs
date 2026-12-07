use crate::version::drive_versions::drive_group_method_versions::{
    DriveAddressFundsCostEstimationMethodVersions, DriveAddressFundsMethodVersions,
};

/// V3, introduced in protocol version 16 with post-quantum platform addresses. Differs from
/// V2 in:
///
/// - `store_address_public_key`, `fetch_address_public_keys` and `prove_address_public_keys`,
///   `Some(0)` rather than `None`: the stored public keys of `P2pqkh` addresses, in the tree
///   beside the balances, are written, read and proved.
/// - `cost_estimation.for_address_public_key_insert`, `Some(0)` rather than `None`: the layers
///   a stored public key is written through.
/// - `cost_estimation.for_address_balance_update`, 2 rather than 1: the balances layer is
///   described with the 33 byte key of a `P2pqkh` address, where generation 1 describes the 21
///   byte key of the two earlier address types, and the layer above it with the tree of the
///   stored public keys it holds from this version.
pub const DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3: DriveAddressFundsMethodVersions =
    DriveAddressFundsMethodVersions {
        set_balance_to_address: 0,
        add_balance_to_address: 0,
        remove_balance_from_address: 0,
        fetch_balance_and_nonce: 0,
        fetch_balances_with_nonces: 0,
        prove_balance_and_nonce: 0,
        prove_balances_with_nonces: 0,
        prove_address_funds_trunk_query: 0,
        prove_address_funds_branch_query: 0,
        address_funds_query_min_depth: 6,
        address_funds_query_max_depth: 9,
        store_address_public_key: Some(0),
        fetch_address_public_keys: Some(0),
        prove_address_public_keys: Some(0),
        cost_estimation: DriveAddressFundsCostEstimationMethodVersions {
            for_address_balance_update: 2,
            for_address_public_key_insert: Some(0),
        },
    };
