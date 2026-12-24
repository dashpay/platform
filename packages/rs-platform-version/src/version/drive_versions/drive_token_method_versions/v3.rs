use crate::version::drive_versions::drive_token_method_versions::{
    DriveTokenMethodVersions, DriveTokenOrderEscrowMethodVersions,
};
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;

/// Drive token methods with the token marketplace, which starts with protocol version 17
/// (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`). No protocol version selects them yet: the
/// mock version `TEST_PLATFORM_V6` does.
///
/// Identical to protocol version 16's token methods (`DRIVE_VERSION_V11`, which are
/// [`super::v2::DRIVE_TOKEN_METHOD_VERSIONS_V2`] with `fetch.pre_programmed_distributions` 1)
/// except `calculate_total_tokens_balance` is bumped to `2`: the tokens the token marketplace
/// holds in escrow for open listings join the identity balances and the shielded pools on the
/// balance side of the token conservation check; and the token marketplace's escrow methods,
/// `None` before, are active.
pub const DRIVE_TOKEN_METHOD_VERSIONS_V3: DriveTokenMethodVersions = DriveTokenMethodVersions {
    calculate_total_tokens_balance: 2,
    order_escrow: DriveTokenOrderEscrowMethodVersions {
        add_tokens: Some(0),
        set_tokens: Some(0),
        remove_tokens: Some(0),
        fetch_tokens: Some(0),
        add_credits: Some(0),
        set_credits: Some(0),
        remove_credits: Some(0),
        fetch_credits: Some(0),
        estimated_costs_for_tokens: Some(0),
        estimated_costs_for_credits: Some(0),
    },
    ..DRIVE_VERSION_V11.methods.token
};
