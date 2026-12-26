//! Offline wallets whose standard accounts 0 hold given coins, to check the harness's Core
//! amounts against the wallet's own fee and coin rules without a network.

use std::sync::Arc;

use dashcore::hashes::Hash;
use dashcore::{OutPoint, TxOut, Txid};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{ChildIndex, Network, Utxo};
use platform_wallet::events::{EventHandler, PlatformEventHandler};
use platform_wallet::{PlatformWallet, PlatformWalletManager};

use super::harness_persister::HarnessPersister;

/// The seed of every [`funded_wallet`].
pub const OFFLINE_SEED: [u8; 64] = [23u8; 64];

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// A wallet manager over `sdk`, a mock SDK, with the harness's persister and no event handling.
pub fn offline_manager(sdk: dash_sdk::Sdk) -> PlatformWalletManager<HarnessPersister> {
    PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(HarnessPersister::open()),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    )
}

/// A coin of an offline wallet: the standard account 0 holding it, its value, and whether it is
/// final (confirmed) or still pending.
#[derive(Clone, Copy, Debug)]
pub struct OfflineCoin {
    pub account: StandardAccountType,
    pub value: u64,
    pub is_final: bool,
}

/// [`funded_wallet`] whose BIP-44 account 0 holds one confirmed coin of each of `values`.
pub async fn funded_bip44_wallet(
    values: &[u64],
) -> (PlatformWalletManager<HarnessPersister>, Arc<PlatformWallet>) {
    let coins: Vec<OfflineCoin> = values
        .iter()
        .map(|&value| OfflineCoin {
            account: StandardAccountType::BIP44Account,
            value,
            is_final: true,
        })
        .collect();
    funded_wallet(&coins).await
}

/// A testnet wallet over a mock SDK holding `coins`, each at a receive address of its own in
/// its account. Keep the manager while using the wallet and shut it down on a multi-thread
/// runtime.
pub async fn funded_wallet(
    coins: &[OfflineCoin],
) -> (PlatformWalletManager<HarnessPersister>, Arc<PlatformWallet>) {
    let manager = offline_manager(dash_sdk::Sdk::new_mock());
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &OFFLINE_SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("an offline wallet");
    for (coin, offline) in (1u8..).zip(coins) {
        let address = match offline.account {
            StandardAccountType::BIP44Account => wallet
                .core()
                .next_receive_address_for_account(0)
                .await
                .expect("a BIP-44 receive address"),
            StandardAccountType::BIP32Account => {
                let mut wm = wallet.wallet_manager().write().await;
                let (key_wallet, info) = wm
                    .get_wallet_and_info_mut(&wallet.wallet_id())
                    .expect("the offline wallet is registered");
                let xpub =
                    key_wallet.accounts.standard_bip32_accounts[&ChildIndex::ZERO].account_xpub;
                info.core_wallet
                    .accounts
                    .standard_bip32_accounts
                    .get_mut(&ChildIndex::ZERO)
                    .expect("BIP-32 account 0")
                    .next_receive_address_and_reserve(Some(&xpub), 0)
                    .expect("a BIP-32 receive address")
            }
        };
        let mut utxo = Utxo::new(
            OutPoint::new(Txid::from_byte_array([coin; 32]), 0),
            TxOut {
                value: offline.value,
                script_pubkey: address.script_pubkey(),
            },
            address,
            1,
            false,
        );
        utxo.is_confirmed = offline.is_final;
        let mut wm = wallet.wallet_manager().write().await;
        let (_, info) = wm
            .get_wallet_and_info_mut(&wallet.wallet_id())
            .expect("the offline wallet is registered");
        let accounts = &mut info.core_wallet.accounts;
        match offline.account {
            StandardAccountType::BIP44Account => &mut accounts.standard_bip44_accounts,
            StandardAccountType::BIP32Account => &mut accounts.standard_bip32_accounts,
        }
        .get_mut(&ChildIndex::ZERO)
        .expect("standard account 0")
        .utxos
        .insert(utxo.outpoint, utxo);
    }
    (manager, wallet)
}
