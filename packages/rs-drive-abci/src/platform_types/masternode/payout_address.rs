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
//! So the payout address and the operator payout address of a masternode in the platform state
//! (`full_masternode_list`, `hpmn_masternode_list`) do not name where Core pays: they carry the
//! 20 bytes. Ask Core for an address to pay to.
//!
//! A generation that tells a script hash payout from a key hash payout has to read the kind
//! from Core's answer before that step, and cannot keep it in the platform state without a
//! stored form that holds it.

use dpp::dashcore::address::{NetworkUnchecked, Payload};
use dpp::dashcore::{Address, Network, PubkeyHash};
use dpp::dashcore_rpc::json::{DMNPayout, DMNState, MasternodeListDiff};

/// The network of every payout address the platform state holds. The stored masternode list
/// keeps no network, and nothing reads one.
const STORED_NETWORK: Network = Network::Mainnet;

/// The 20 bytes of a payout address: the key hash of a P2PKH address or the script hash of a
/// P2SH address, which this does not tell apart. `None` without an address, and for an address
/// of a kind without such bytes, which reads as no payout; every address Dash Core lists is one
/// of the two kinds above.
pub fn payout_hash(address: Option<&Address<NetworkUnchecked>>) -> Option<[u8; 20]> {
    match address?.payload() {
        Payload::PubkeyHash(hash) => Some(hash.to_byte_array()),
        Payload::ScriptHash(hash) => Some(hash.to_byte_array()),
        _ => None,
    }
}

/// The address a payout has when it is read back from the stored masternode list, which keeps
/// only its 20 bytes: always a mainnet P2PKH address, whatever kind and network the address
/// Core listed had. It carries the 20 bytes and nothing else; read it with [`payout_hash`].
pub fn stored_payout_address(hash: [u8; 20]) -> Address<NetworkUnchecked> {
    Address::new(
        STORED_NETWORK,
        Payload::PubkeyHash(PubkeyHash::from_byte_array(hash)),
    )
}

/// A payout address as the stored masternode list gives it back.
fn as_stored(address: &mut Option<Address<NetworkUnchecked>>) {
    *address = payout_hash(address.as_ref()).map(stored_payout_address);
}

/// The address of each entry of a payout list on the network of the stored addresses, with its
/// kind kept. The stored masternode list does not keep payout lists, so an entry has no stored
/// form to match, and its `script`, which is compared with it wherever the entry is, already
/// gives the kind: keeping it adds nothing a comparison can see, and leaves the address the one
/// its script pays, as Core's RPC client requires of an entry it decodes.
fn entries_on_the_stored_network(payouts: &mut Option<Vec<DMNPayout>>) {
    for payout in payouts.iter_mut().flatten() {
        payout.address = payout
            .address
            .as_ref()
            .filter(|address| payout_hash(Some(address)).is_some())
            .map(|address| Address::new(STORED_NETWORK, address.payload().clone()));
    }
}

/// Leaves of a masternode state from Dash Core what the platform state holds of its payouts:
/// the 20 bytes of the payout address and of the operator payout address, as the stored
/// masternode list gives them back, and each payout list entry on the same network.
fn store_payout_addresses(state: &mut DMNState) {
    as_stored(&mut state.payout_address);
    as_stored(&mut state.operator_payout_address);
    entries_on_the_stored_network(&mut state.payouts);
}

/// A masternode list diff from Dash Core holding of each payout what the platform state holds.
/// Every generation of `update_state_masternode_list` passes Core's answer through this before
/// anything reads it, so the lists in the platform state, and every diff the identity updates
/// work on, hold the 20 bytes of each payout address and nothing else of it: a masternode a
/// running node holds is then the one a restarted node reads back.
pub(crate) fn with_stored_payout_addresses(
    mut list_diff: MasternodeListDiff,
) -> MasternodeListDiff {
    for masternode in &mut list_diff.added_mns {
        store_payout_addresses(&mut masternode.state);
    }
    for (_, state_diff) in &mut list_diff.updated_mns {
        as_stored(&mut state_diff.payout_address);
        if let Some(operator_payout_address) = &mut state_diff.operator_payout_address {
            as_stored(operator_payout_address);
        }
        entries_on_the_stored_network(&mut state_diff.payouts);
    }
    list_diff
}

#[cfg(test)]
mod tests {
    use super::{payout_hash, stored_payout_address, with_stored_payout_addresses};
    use dpp::dashcore::address::NetworkUnchecked;
    use dpp::dashcore::Address;
    use dpp::dashcore_rpc::json::{DMNPayout, MasternodeListDiff};
    use serde_json::json;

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

    /// A payout list entry keeps the kind its script gives, so it is still the address of its
    /// script and decodes again, on whatever network Core printed it.
    #[test]
    fn should_leave_a_payout_list_entry_the_address_of_its_script() {
        let hash = "a1".repeat(20);
        for (printed, script, stored) in [
            (
                "yb45GS2r4K4wtMN8eER2PTToFRyUzsehET",
                format!("76a914{hash}88ac"),
                "XqRUFUxQcmQsYcSb5P6dMS3Sy9V7WGcQZs",
            ),
            (
                "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm",
                format!("a914{hash}87"),
                "7h9HAy581wcJUc5PcD7WFuiFCt2Wr6NSPN",
            ),
        ] {
            let entry = json!({ "address": printed, "script": script, "reward": 10000 });
            let list_diff: MasternodeListDiff = serde_json::from_value(json!({
                "baseHeight": 1,
                "blockHeight": 2,
                "addedMNs": [],
                "removedMNs": [],
                "updatedMNs": [{ "11".repeat(32): { "payouts": [entry] } }],
            }))
            .expect("expected a list diff");

            let stored_diff = with_stored_payout_addresses(list_diff);
            let payouts = stored_diff.updated_mns[0]
                .1
                .payouts
                .as_ref()
                .expect("expected the payout list");
            assert_eq!(payouts[0].address, Some(address(stored)));
            assert_eq!(payout_hash(payouts[0].address.as_ref()), Some(HASH));
            let decoded_again: DMNPayout = serde_json::from_value(
                serde_json::to_value(&payouts[0]).expect("expected to encode the entry"),
            )
            .expect("expected the entry to decode again");
            assert_eq!(decoded_again, payouts[0]);
        }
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
