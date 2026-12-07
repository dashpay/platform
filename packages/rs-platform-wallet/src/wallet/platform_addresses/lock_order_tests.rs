//! A writer of platform address balances takes the provider lock first and the wallet-manager
//! lock second, and writes its two places, the seed a sync pass is compared with and the
//! managed account the total is read from, under one hold of the second.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use key_wallet::bip32::ChildIndex;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};

use super::provider::PerAccountPlatformAddressState;
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PlatformAddressBalanceEntry,
    PlatformAddressChangeSet, PlatformAddressSyncStartState, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

// key-wallet's `derivation_hardened` test mnemonic
pub(super) const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
pub(super) const ACCOUNT: u32 = 0;

/// A store that takes every write and holds nothing. It counts the writes that carry platform
/// address state and keeps the last of them, and can be told to stay inside the next such
/// write until it is let go.
#[derive(Default)]
pub(super) struct CountingStore {
    address_writes: AtomicUsize,
    last_address_write: Mutex<Option<PlatformAddressChangeSet>>,
    hold_next_address_write: Mutex<Option<(Sender<()>, Receiver<()>)>>,
}

impl CountingStore {
    pub(super) fn address_writes(&self) -> usize {
        self.address_writes.load(Ordering::SeqCst)
    }

    /// The platform address state of the last write that carried any.
    pub(super) fn last_address_write(&self) -> Option<PlatformAddressChangeSet> {
        self.last_address_write.lock().expect("lock").clone()
    }

    /// Has the next write of platform address state say on `entered` that it has begun, and
    /// then stay in the store until `release` is sent to or dropped.
    pub(super) fn hold_next_address_write(&self, entered: Sender<()>, release: Receiver<()>) {
        *self.hold_next_address_write.lock().expect("lock") = Some((entered, release));
    }
}

impl PlatformWalletPersistence for CountingStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(addresses) = changeset.platform_addresses {
            self.address_writes.fetch_add(1, Ordering::SeqCst);
            *self.last_address_write.lock().expect("lock") = Some(addresses);
            let hold = self.hold_next_address_write.lock().expect("lock").take();
            if let Some((entered, release)) = hold {
                let _ = entered.send(());
                let _ = release.recv_timeout(std::time::Duration::from_secs(30));
            }
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// A testnet wallet registered with a manager on a mock SDK, running: its platform address
/// provider tracks its first platform payment account. With the store it writes to.
async fn running_wallet() -> (Arc<PlatformWallet>, Arc<CountingStore>) {
    let (manager, store) = manager();
    (register(&manager).await, store)
}

/// A wallet manager on a mock SDK, and its store.
pub(super) fn manager() -> (
    Arc<PlatformWalletManager<CountingStore>>,
    Arc<CountingStore>,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let store = Arc::new(CountingStore::default());
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&store),
        event_handler,
    ));
    (manager, store)
}

/// Registers the wallet of [`MNEMONIC`] with `manager`: the same wallet id every time.
pub(super) async fn register(
    manager: &PlatformWalletManager<CountingStore>,
) -> Arc<PlatformWallet> {
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("the wallet registers");
    assert!(
        wallet
            .platform()
            .provider
            .read()
            .await
            .as_ref()
            .and_then(|provider| provider.per_wallet_state(&wallet.wallet_id()))
            .is_some_and(|state| state.contains_key(&ACCOUNT)),
        "the fixture's provider tracks the account"
    );
    wallet
}

/// The `P2pkh` address at `index` of the wallet's platform payment account.
pub(super) async fn address_at(wallet: &PlatformWallet, index: u32) -> PlatformP2PKHAddress {
    let wm = wallet.platform().wallet_manager.read().await;
    let account = wm
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet info")
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("platform payment account");
    PlatformP2PKHAddress::from_address(&account.addresses.addresses()[&index].address)
        .expect("a P2PKH address")
}

/// What the managed account holds for `address`: what `total_credits` and input selection
/// read.
pub(super) async fn account_balance(
    wallet: &PlatformWallet,
    address: &PlatformP2PKHAddress,
) -> u64 {
    let wm = wallet.platform().wallet_manager.read().await;
    wm.get_wallet_info(&wallet.wallet_id())
        .expect("wallet info")
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("platform payment account")
        .address_credit_balance(address)
}

/// What the seed holds for `address`: what a sync pass is compared with.
pub(super) async fn seed_of(
    wallet: &PlatformWallet,
    address: &PlatformP2PKHAddress,
) -> Option<AddressFunds> {
    let guard = wallet.platform().provider.read().await;
    let held = guard
        .as_ref()
        .expect("provider")
        .current_balances()
        .find(|(_, held, _)| held == address)
        .map(|(_, _, funds)| funds);
    held
}

pub(super) fn funds_at(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

pub(super) fn entry(
    wallet: &PlatformWallet,
    index: u32,
    address: PlatformP2PKHAddress,
    funds: AddressFunds,
) -> PlatformAddressBalanceEntry {
    PlatformAddressBalanceEntry {
        wallet_id: wallet.wallet_id(),
        account_index: ACCOUNT,
        address_index: index,
        address,
        funds,
    }
}

/// What a transition's proof says of `address`, at the height of `funds`.
pub(super) async fn prove(
    wallet: &PlatformWallet,
    address: PlatformP2PKHAddress,
    funds: AddressFunds,
) {
    wallet
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds),
            funds.as_of_height,
            "test",
        )
        .await;
}

/// A proof's statement that `address` holds `funds`.
pub(super) fn proof_of(address: PlatformP2PKHAddress, funds: AddressFunds) -> AddressInfos {
    let platform_address = PlatformAddress::P2pkh(address.to_bytes());
    let mut infos = AddressInfos::new();
    infos.insert(
        platform_address,
        Some(AddressInfo {
            address: platform_address,
            nonce: funds.nonce,
            balance: funds.balance,
        }),
    );
    infos
}

/// A changeset of balance rows and, when given, the height of a sync cursor, as a host
/// replays one.
pub(super) fn changeset(
    entries: Vec<PlatformAddressBalanceEntry>,
    sync_height: Option<u64>,
) -> PlatformWalletChangeSet {
    PlatformAddressChangeSet {
        addresses: entries,
        sync_height,
        ..Default::default()
    }
    .into()
}

/// A stored state of the wallet's account holding `rows`, with the cursor at `sync_height`
/// and no scan time or recent block.
pub(super) async fn stored_state(
    wallet: &PlatformWallet,
    rows: &[(u32, PlatformP2PKHAddress, AddressFunds)],
    sync_height: u64,
) -> PlatformAddressSyncStartState {
    let extended_public_key = {
        let guard = wallet.platform().provider.read().await;
        *guard
            .as_ref()
            .expect("provider")
            .per_wallet_state(&wallet.wallet_id())
            .expect("wallet state")[&ACCOUNT]
            .extended_public_key()
    };
    let mut account = PerAccountPlatformAddressState::from_persisted(
        extended_public_key,
        Default::default(),
        Default::default(),
    );
    for &(index, address, funds) in rows {
        account.insert_persisted_entry(index, address, funds);
    }
    PlatformAddressSyncStartState {
        per_account: BTreeMap::from([(ACCOUNT, account)]),
        sync_height,
        ..Default::default()
    }
}

/// Lets tasks that are ready run, so that one that could finish has.
pub(super) async fn let_others_run() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// A proof's reconciliation that is dropped while it waits for the wallet-manager lock has
/// written nothing. Before, it wrote the seed first and waited for the lock afterwards, so a
/// caller that gave up left the seed holding a balance the managed account never got; a later
/// pass that only confirmed that balance did not repair the account.
#[tokio::test]
async fn should_write_nothing_when_a_proof_is_dropped_while_it_waits_for_the_wallet_manager() {
    let (wallet, store) = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    let stored_before = store.address_writes();

    // Something else reads the wallet manager, so the reconciliation waits for its write.
    let reader = wallet.platform().wallet_manager.read().await;
    let proof = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { prove(&wallet, address, funds_at(100, 0, 50)).await })
    };
    let_others_run().await;
    assert!(
        !proof.is_finished(),
        "the proof waits for the wallet manager"
    );
    proof.abort();
    assert!(proof.await.expect_err("aborted").is_cancelled());
    drop(reader);

    assert_eq!(seed_of(&wallet, &address).await, None);
    assert_eq!(account_balance(&wallet, &address).await, 0);
    assert_eq!(store.address_writes(), stored_before);

    // The proof given again is taken whole.
    prove(&wallet, address, funds_at(100, 0, 50)).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(funds_at(100, 0, 50)));
    assert_eq!(account_balance(&wallet, &address).await, 100);
    assert_eq!(store.address_writes(), stored_before + 1);
}
