use dpp::dashcore::address::{NetworkUnchecked, Payload};
use dpp::dashcore::{Address, Network, PubkeyHash};

/// Projects a Core payout address onto the hash-only format used by the original
/// masternode storage and identity keys.
pub(crate) fn legacy_payout_hash(address: &Address<NetworkUnchecked>) -> Option<[u8; 20]> {
    match address.payload() {
        Payload::PubkeyHash(hash) => Some(hash.to_byte_array()),
        Payload::ScriptHash(hash) => Some(hash.to_byte_array()),
        _ => None,
    }
}

/// Reconstructs a hash-only payout for the auxiliary masternode list. The stored
/// format cannot distinguish original script types or address prefixes.
pub(crate) fn legacy_payout_address(hash: [u8; 20]) -> Address<NetworkUnchecked> {
    Address::new(
        Network::Mainnet,
        Payload::PubkeyHash(PubkeyHash::from_byte_array(hash)),
    )
}
