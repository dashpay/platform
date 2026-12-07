//! The payout addresses of a masternode, as Platform reads them.
//!
//! Dash Core's RPC client gives a payout as an address: 20 bytes, whether they are the hash of a
//! key (P2PKH) or of a script (P2SH), and a network. Platform works on the 20 bytes alone, and
//! always has: they are the data of the TRANSFER key of the owner or operator identity, they are
//! what an existing key is matched by, and they are all the stored masternode list keeps
//! (`MasternodeStateV0`).
//!
//! No consensus decision compares `Address` values, or reads the kind or the network of one.
//! The address Core lists for a payout and the address [`stored_payout_address`] rebuilds from
//! its stored 20 bytes are the same payout and are not equal as addresses, so a decision made on
//! the address would differ between a node that kept running since Core listed the masternode
//! and one that restarted and read it back. Two things keep the address out of every decision:
//!
//! - every generation of `update_state_masternode_list` passes Core's answer through
//!   [`with_stored_payout_addresses`] before anything reads it, so a running node holds what a
//!   restarted node reads back;
//! - code that needs a payout takes its bytes through [`payout_hash`] where it reads the
//!   masternode state or the diff, and passes the bytes on.
//!
//! A generation that tells a script hash payout from a key hash payout has to read the kind
//! from Core's answer before that step, and cannot keep it in the platform state without a
//! stored form that holds it.

use dpp::dashcore::address::{NetworkUnchecked, Payload};
use dpp::dashcore::{Address, Network, PubkeyHash};
use dpp::dashcore_rpc::json::{DMNState, MasternodeListDiff};

/// The 20 bytes of a payout address: the key hash of a P2PKH address or the script hash of a
/// P2SH address, which this does not tell apart. `None` without an address, and for an address
/// that is not 20 bytes, which reads as no payout; every address Dash Core lists is one of the
/// two kinds above.
pub fn payout_hash(address: Option<&Address<NetworkUnchecked>>) -> Option<[u8; 20]> {
    address.and_then(|address| address.payload_to_vec().try_into().ok())
}

/// The address a payout has when it is read back from the stored masternode list, which keeps
/// only its 20 bytes: always a mainnet P2PKH address, whatever kind and network the address
/// Core listed had. It carries the 20 bytes and nothing else; read it with [`payout_hash`].
pub fn stored_payout_address(hash: [u8; 20]) -> Address<NetworkUnchecked> {
    Address::new(
        Network::Mainnet,
        Payload::PubkeyHash(PubkeyHash::from_byte_array(hash)),
    )
}

/// A payout address as the stored masternode list gives it back.
fn as_stored(address: &mut Option<Address<NetworkUnchecked>>) {
    *address = payout_hash(address.as_ref()).map(stored_payout_address);
}

/// A masternode state from Dash Core with each payout address as the stored masternode list
/// gives it back, so that it holds the 20 bytes of each payout and nothing else of its address.
pub(crate) fn state_with_stored_payout_addresses(mut state: DMNState) -> DMNState {
    as_stored(&mut state.payout_address);
    as_stored(&mut state.operator_payout_address);
    for payout in state.payouts.iter_mut().flatten() {
        as_stored(&mut payout.address);
    }
    state
}

/// A masternode list diff from Dash Core with each payout address as the stored masternode list
/// gives it back. Every generation of `update_state_masternode_list` passes Core's answer
/// through this before anything reads it, so the lists in the platform state, and every diff the
/// identity updates work on, hold the 20 bytes of each payout and nothing else of its address:
/// a masternode a running node holds is then the one a restarted node reads back.
pub(crate) fn with_stored_payout_addresses(
    mut list_diff: MasternodeListDiff,
) -> MasternodeListDiff {
    for masternode in &mut list_diff.added_mns {
        masternode.state = state_with_stored_payout_addresses(masternode.state.clone());
    }
    for (_, state_diff) in &mut list_diff.updated_mns {
        as_stored(&mut state_diff.payout_address);
        if let Some(operator_payout_address) = &mut state_diff.operator_payout_address {
            as_stored(operator_payout_address);
        }
        for payout in state_diff.payouts.iter_mut().flatten() {
            as_stored(&mut payout.address);
        }
    }
    list_diff
}

#[cfg(test)]
mod tests {
    use super::{payout_hash, stored_payout_address};
    use dpp::dashcore::address::NetworkUnchecked;
    use dpp::dashcore::Address;

    const HASH: [u8; 20] = [0xa1; 20];

    fn address(address: &str) -> Address<NetworkUnchecked> {
        address.parse().expect("expected an address")
    }

    /// The same 20 bytes as a key hash and as a script hash, on testnet and on mainnet, are four
    /// addresses and one payout.
    #[test]
    fn should_read_the_same_bytes_from_a_key_hash_and_a_script_hash_address() {
        let addresses = [
            "yb45GS2r4K4wtMN8eER2PTToFRyUzsehET",
            "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm",
            "XqRUFUxQcmQsYcSb5P6dMS3Sy9V7WGcQZs",
            "7h9HAy581wcJUc5PcD7WFuiFCt2Wr6NSPN",
        ]
        .map(address);

        for (index, address) in addresses.iter().enumerate() {
            assert_eq!(payout_hash(Some(address)), Some(HASH));
            for other in &addresses[index + 1..] {
                assert_ne!(address, other);
            }
        }
        assert_eq!(payout_hash(None), None);
    }

    /// Whatever address a payout came from, the address rebuilt from its stored bytes is the
    /// same one, and gives the bytes back.
    #[test]
    fn should_rebuild_one_address_from_the_stored_bytes_of_a_payout() {
        let stored = stored_payout_address(HASH);

        assert_eq!(stored, address("XqRUFUxQcmQsYcSb5P6dMS3Sy9V7WGcQZs"));
        assert_eq!(payout_hash(Some(&stored)), Some(HASH));
    }
}
