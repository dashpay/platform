//! Core names a payout by a key hash (P2PKH) or a script hash (P2SH). Neither the
//! address network nor equality of addresses decides a payout.
//!
//! From generation 3 of `update_state_masternode_list`, identity updates read the
//! kind from Core's diff before it is reduced to the stored form. The TRANSFER
//! key type in GroveDB records the kind. The platform state keeps only the 20
//! bytes of a scalar payout, so a running node sees what a restarted node reads.
//! Never infer a destination from an address in the stored masternode list.

use dpp::dashcore::address::{NetworkUnchecked, Payload};
use dpp::dashcore::{Address, Network, PubkeyHash, Script};
use dpp::dashcore_rpc::json::{DMNPayout, DMNState, DMNStateDiff, MasternodeListDiff};
use dpp::identity::KeyType;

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

/// A masternode payout to one destination, with its kind: the 20 bytes are the hash of a key
/// (P2PKH) or of a script (P2SH). Read from Dash Core's answer, used to choose the type of
/// the identity key that holds the payout, and never kept in the platform state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MasternodePayout {
    /// Pays the key with this hash.
    P2pkh([u8; 20]),
    /// Pays the script with this hash.
    P2sh([u8; 20]),
}

impl MasternodePayout {
    /// The 20 bytes, which are the data of the TRANSFER key that holds the payout.
    pub fn hash(&self) -> [u8; 20] {
        match self {
            Self::P2pkh(hash) | Self::P2sh(hash) => *hash,
        }
    }

    /// `ECDSA_HASH160` for a key hash, `BIP13_SCRIPT_HASH` for a script hash.
    pub fn key_type(&self) -> KeyType {
        match self {
            Self::P2pkh(_) => KeyType::ECDSA_HASH160,
            Self::P2sh(_) => KeyType::BIP13_SCRIPT_HASH,
        }
    }
}

/// The payout an address names, from its payload alone: the network is not read.
/// `None` without an address and for a payload that is neither kind.
pub fn typed_payout(address: Option<&Address<NetworkUnchecked>>) -> Option<MasternodePayout> {
    match address?.payload() {
        Payload::PubkeyHash(hash) => Some(MasternodePayout::P2pkh(hash.to_byte_array())),
        Payload::ScriptHash(hash) => Some(MasternodePayout::P2sh(hash.to_byte_array())),
        _ => None,
    }
}

/// The payout a script pays, when the script is exactly the pay-to-public-key-hash or the
/// pay-to-script-hash template. `None` for every other script.
pub fn typed_payout_of_script(script: &Script) -> Option<MasternodePayout> {
    if script.is_p2pkh() {
        Some(MasternodePayout::P2pkh(
            script.as_bytes().get(3..23)?.try_into().ok()?,
        ))
    } else if script.is_p2sh() {
        Some(MasternodePayout::P2sh(
            script.as_bytes().get(2..22)?.try_into().ok()?,
        ))
    } else {
        None
    }
}

/// The one destination a masternode's owner reward is paid to: its payout address, or the
/// only entry of a payout list with one entry. `None` for a list with no entry or several,
/// for an entry whose script is neither template, and for a masternode with neither field.
/// Meaningful only for a state as Core reported it: the stored list keeps no payout list.
pub fn owner_payout(state: &DMNState) -> Option<MasternodePayout> {
    match (state.payout_address.as_ref(), state.payouts.as_deref()) {
        (Some(address), _) => typed_payout(Some(address)),
        (None, Some([payout])) => typed_payout_of_script(&payout.script),
        _ => None,
    }
}

/// The owner payout a diff changes to: `None` when the diff carries neither a payout address
/// nor a payout list, `Some(None)` when it changes to something no single key can hold.
pub fn owner_payout_change(state_diff: &DMNStateDiff) -> Option<Option<MasternodePayout>> {
    match (
        state_diff.payout_address.as_ref(),
        state_diff.payouts.as_deref(),
    ) {
        (Some(address), _) => Some(typed_payout(Some(address))),
        (None, Some(payouts)) => Some(match payouts {
            [payout] => typed_payout_of_script(&payout.script),
            _ => None,
        }),
        (None, None) => None,
    }
}

/// The operator payout a diff changes to: `None` unchanged, `Some(None)` cleared.
pub fn operator_payout_change(state_diff: &DMNStateDiff) -> Option<Option<MasternodePayout>> {
    state_diff
        .operator_payout_address
        .as_ref()
        .map(|payout| typed_payout(payout.as_ref()))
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
/// Every generation applies this form to the platform state. From generation 3
/// the identity updates receive the original addresses instead.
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
    use super::*;
    use dpp::dashcore::address::NetworkUnchecked;
    use dpp::dashcore::Address;
    use dpp::dashcore::{ScriptBuf, ScriptHash};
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

    #[test]
    fn should_read_the_kind_of_a_payout_from_the_address_payload_on_any_network() {
        for (printed, kind) in [
            (
                "yb45GS2r4K4wtMN8eER2PTToFRyUzsehET",
                MasternodePayout::P2pkh(HASH),
            ),
            (
                "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm",
                MasternodePayout::P2sh(HASH),
            ),
            (
                "XqRUFUxQcmQsYcSb5P6dMS3Sy9V7WGcQZs",
                MasternodePayout::P2pkh(HASH),
            ),
            (
                "7h9HAy581wcJUc5PcD7WFuiFCt2Wr6NSPN",
                MasternodePayout::P2sh(HASH),
            ),
        ] {
            assert_eq!(typed_payout(Some(&address(printed))), Some(kind));
        }
        assert_eq!(typed_payout(None), None);
    }

    fn entry() -> DMNPayout {
        DMNPayout {
            address: None,
            script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array(HASH)),
            reward: 10000,
        }
    }

    fn change() -> DMNStateDiff {
        serde_json::from_value(json!({})).unwrap()
    }

    #[test]
    fn should_read_the_kind_of_a_list_entry_from_its_script_alone() {
        let mut payout = entry();
        for printed in [None, Some(stored_payout_address(HASH))] {
            payout.address = printed;
            let diff = DMNStateDiff {
                payouts: Some(vec![payout.clone()]),
                ..change()
            };
            assert_eq!(
                owner_payout_change(&diff),
                Some(Some(MasternodePayout::P2sh(HASH)))
            );
        }
        let script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(HASH));
        assert_eq!(
            typed_payout_of_script(&script),
            Some(MasternodePayout::P2pkh(HASH))
        );
    }

    #[test]
    fn should_read_no_payout_from_a_script_that_is_neither_template() {
        let mut short = entry().script.into_bytes();
        short.pop();
        let mut changed = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(HASH)).into_bytes();
        changed[0] = 0;
        let mut p2pk = vec![33, 2];
        p2pk.extend([1; 32]);
        p2pk.push(0xac);
        for bytes in [vec![], vec![0x6a], p2pk, short, changed] {
            assert_eq!(typed_payout_of_script(&ScriptBuf::from_bytes(bytes)), None);
        }
    }

    #[test]
    fn should_read_no_single_owner_payout_from_an_empty_or_a_split_list() {
        for payouts in [vec![], vec![entry(), entry()]] {
            assert_eq!(
                owner_payout_change(&DMNStateDiff {
                    payouts: Some(payouts),
                    ..change()
                }),
                Some(None)
            );
        }
    }

    #[test]
    fn should_tell_an_unchanged_payout_from_a_cleared_one() {
        let mut diff = change();
        assert_eq!(owner_payout_change(&diff), None);
        assert_eq!(operator_payout_change(&diff), None);
        diff.payouts = Some(vec![]);
        diff.operator_payout_address = Some(None);
        assert_eq!(owner_payout_change(&diff), Some(None));
        assert_eq!(operator_payout_change(&diff), Some(None));
    }
}
