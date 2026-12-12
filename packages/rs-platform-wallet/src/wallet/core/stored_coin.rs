//! Reconcile a restored coin's finality flags against its creating transaction row.

use key_wallet::Utxo;

/// What a store's row for a coin's creating transaction says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredParentState {
    /// No row, placeholder row, or transaction last seen in the mempool.
    Unconfirmed,
    /// The transaction is InstantSend-locked.
    InstantLocked,
    /// The transaction is in the block at `height`.
    InBlock {
        /// Height of the block holding the transaction.
        height: u32,
    },
}

/// Promote a restored coin's flags to match its creating transaction's row.
///
/// Monotonic: never downgrades a coin. Ignores `InBlock` heights above
/// `processed_height` (a shared tx row may come from a further-synced wallet).
pub fn reconcile_with_parent(utxo: &mut Utxo, parent: StoredParentState, processed_height: u32) {
    match parent {
        StoredParentState::Unconfirmed => {}
        StoredParentState::InstantLocked => utxo.is_instantlocked = true,
        StoredParentState::InBlock { height } if height > 0 && height <= processed_height => {
            if !utxo.is_confirmed || utxo.height == 0 {
                utxo.is_confirmed = true;
                utxo.height = height;
            }
        }
        StoredParentState::InBlock { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::{Address, Network, OutPoint, TxOut};

    fn coin(is_confirmed: bool, is_instantlocked: bool, height: u32) -> Utxo {
        let address = Address::dummy(Network::Testnet, 0);
        let mut utxo = Utxo::new(
            OutPoint::null(),
            TxOut {
                value: 1_000,
                script_pubkey: address.script_pubkey(),
            },
            address,
            height,
            false,
        );
        utxo.is_confirmed = is_confirmed;
        utxo.is_instantlocked = is_instantlocked;
        utxo
    }

    #[test]
    fn should_reconcile_coin_flags_monotonically_against_parent_state() {
        let cases = [
            // (init_conf, init_islock, init_h, parent, processed_h, exp_conf, exp_islock, exp_h)
            (
                false,
                false,
                0,
                StoredParentState::InBlock { height: 500 },
                1_000,
                true,
                false,
                500,
            ),
            (
                false,
                false,
                0,
                StoredParentState::InstantLocked,
                1_000,
                false,
                true,
                0,
            ),
            (
                false,
                false,
                0,
                StoredParentState::Unconfirmed,
                1_000,
                false,
                false,
                0,
            ),
            (
                true,
                false,
                400,
                StoredParentState::InBlock { height: 500 },
                1_000,
                true,
                false,
                400,
            ),
            (
                true,
                false,
                0,
                StoredParentState::InBlock { height: 500 },
                1_000,
                true,
                false,
                500,
            ),
            (
                false,
                true,
                0,
                StoredParentState::Unconfirmed,
                1_000,
                false,
                true,
                0,
            ),
            (
                false,
                false,
                0,
                StoredParentState::InBlock { height: 500 },
                499,
                false,
                false,
                0,
            ),
            (
                false,
                false,
                0,
                StoredParentState::InBlock { height: 0 },
                1_000,
                false,
                false,
                0,
            ),
        ];
        for (c, is, h, parent, proc_h, ec, eis, eh) in cases {
            let mut utxo = coin(c, is, h);
            reconcile_with_parent(&mut utxo, parent, proc_h);
            assert_eq!(
                (utxo.is_confirmed, utxo.is_instantlocked, utxo.height),
                (ec, eis, eh),
                "case ({c}, {is}, {h}, {parent:?}, {proc_h})"
            );
        }
    }
}
