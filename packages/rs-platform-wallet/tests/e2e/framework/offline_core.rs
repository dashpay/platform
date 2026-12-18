//! Offline wallets whose BIP-44 account 0 holds given final coins, to check the harness's
//! Core amounts against the wallet's own fee and coin rules without a network.

use std::sync::Arc;

use dashcore::hashes::Hash;
use dashcore::{OutPoint, TxOut, Txid};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{ChildIndex, Network, Utxo};
use platform_wallet::events::{EventHandler, PlatformEventHandler};
use platform_wallet::{PlatformWallet, PlatformWalletManager};

use super::harness_persister::HarnessPersister;

/// The seed of every [`funded_bip44_wallet`].
pub const OFFLINE_SEED: [u8; 64] = [23u8; 64];

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// A testnet wallet over a mock SDK whose BIP-44 account 0 holds one confirmed coin of each of
/// `values`, each at a receive address of its own. Keep the manager while using the wallet and
/// shut it down on a multi-thread runtime.
pub async fn funded_bip44_wallet(
    values: &[u64],
) -> (PlatformWalletManager<HarnessPersister>, Arc<PlatformWallet>) {
    let manager = PlatformWalletManager::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        Arc::new(HarnessPersister::open()),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &OFFLINE_SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("an offline wallet");
    for (coin, value) in (1u8..).zip(values) {
        let address = wallet
            .core()
            .next_receive_address_for_account(0)
            .await
            .expect("a BIP-44 receive address");
        let mut utxo = Utxo::new(
            OutPoint::new(Txid::from_byte_array([coin; 32]), 0),
            TxOut {
                value: *value,
                script_pubkey: address.script_pubkey(),
            },
            address,
            1,
            false,
        );
        utxo.is_confirmed = true;
        let mut wm = wallet.wallet_manager().write().await;
        let (_, info) = wm
            .get_wallet_and_info_mut(&wallet.wallet_id())
            .expect("the offline wallet is registered");
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("BIP-44 account 0")
            .utxos
            .insert(utxo.outpoint, utxo);
    }
    (manager, wallet)
}
