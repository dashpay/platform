//! Every writer of platform address balances takes the provider lock first and the
//! wallet-manager lock second. A sync pass holds the provider lock while it runs, so a replayed
//! changeset and a stored state loaded again wait for one instead of writing between its
//! callbacks and its commit, and a proof's reconciliation writes the seed and the managed
//! account under one hold of the wallet-manager lock.
//!
//! The first tests pin what a replay and a load write, which is what they wrote before they
//! took the locks in this order. The rest are about the order.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use key_wallet::bip32::ChildIndex;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};

use super::p2pqkh::P2pqkhAddressEntry;
use super::provider::PerAccountPlatformAddressState;
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PlatformAddressBalanceEntry,
    PlatformAddressChangeSet, PlatformAddressSyncStartState, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const ACCOUNT: u32 = 0;

/// A store that takes every write and counts the ones that carry platform address state. It
/// holds only the platform address state a test hands it to be loaded.
#[derive(Default)]
struct CountingStore {
    address_writes: AtomicUsize,
    stored_state: Mutex<Option<(WalletId, PlatformAddressSyncStartState)>>,
}

impl CountingStore {
    fn address_writes(&self) -> usize {
        self.address_writes.load(Ordering::SeqCst)
    }
}

impl PlatformWalletPersistence for CountingStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if changeset.platform_addresses.is_some() {
            self.address_writes.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let mut state = ClientStartState::default();
        if let Some((wallet_id, stored)) = self.stored_state.lock().expect("lock").take() {
            state.platform_addresses.insert(wallet_id, stored);
        }
        Ok(state)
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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let store = Arc::new(CountingStore::default());
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&store),
        event_handler,
    ));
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
    (wallet, store)
}

/// The `P2pkh` address at `index` of the wallet's platform payment account.
async fn address_at(wallet: &PlatformWallet, index: u32) -> PlatformP2PKHAddress {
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
async fn account_balance(wallet: &PlatformWallet, address: &PlatformP2PKHAddress) -> u64 {
    let wm = wallet.platform().wallet_manager.read().await;
    wm.get_wallet_info(&wallet.wallet_id())
        .expect("wallet info")
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("platform payment account")
        .address_credit_balance(address)
}

/// What the seed holds for `address`: what a sync pass is compared with.
async fn seed_of(wallet: &PlatformWallet, address: &PlatformP2PKHAddress) -> Option<AddressFunds> {
    let guard = wallet.platform().provider.read().await;
    let held = guard
        .as_ref()
        .expect("provider")
        .current_balances()
        .find(|(_, held, _)| held == address)
        .map(|(_, _, funds)| funds);
    held
}

/// The wallet's sync cursor: the height its next pass catches up from, the time of its last
/// scan if it has one, and the recent block it knows.
async fn cursor(wallet: &PlatformWallet) -> (u64, Option<u64>, u64) {
    let guard = wallet.platform().provider.read().await;
    let provider = guard.as_ref().expect("provider");
    (
        provider.last_sync_height(),
        provider.last_sync_timestamp(),
        provider.last_known_recent_block(),
    )
}

fn funds_at(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

fn entry(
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
async fn prove(wallet: &PlatformWallet, address: PlatformP2PKHAddress, funds: AddressFunds) {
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
    wallet
        .platform()
        .reconcile_address_infos_with_persistence(&infos, funds.as_of_height, "test")
        .await;
}

/// A changeset of balance rows and, when given, the height of a sync cursor, as a host
/// replays one.
fn changeset(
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
async fn stored_state(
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
async fn let_others_run() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

// ---- what a replay and a load write: as before ---------------------------------------------

/// A replayed changeset writes its `P2pkh` balances to the managed accounts as they are given,
/// whatever their height, and leaves the seed alone. Its cursor replaces the wallet's, a part
/// it does not carry counting as zero; a changeset without a cursor leaves the wallet's.
/// Nothing is stored.
///
/// So a replay of an older changeset still rolls the managed account back, and the account
/// and the seed can disagree afterwards. That is as it was. Taking a replayed balance by its
/// height needs more than this change holds (the managed account has no height, and neither
/// has an address proven absent), and is not attempted here.
#[tokio::test]
async fn should_replay_a_changeset_into_the_accounts_alone_and_take_its_cursor_as_given() {
    let (wallet, store) = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    prove(&wallet, address, funds_at(100, 0, 50)).await;
    wallet.platform().restore_sync_state(120, 999, 119).await;
    assert_eq!(cursor(&wallet).await, (120, Some(999), 119));
    let stored_before = store.address_writes();

    // Older than what the wallet holds, with a cursor that carries a height only.
    wallet
        .apply(changeset(
            vec![entry(&wallet, 0, address, funds_at(40, 1, 30))],
            Some(77),
        ))
        .await
        .expect("the replay");
    assert_eq!(account_balance(&wallet, &address).await, 40);
    assert_eq!(seed_of(&wallet, &address).await, Some(funds_at(100, 0, 50)));
    assert_eq!(cursor(&wallet).await, (77, None, 0));

    // Newer than what the wallet holds, without a cursor.
    wallet
        .apply(changeset(
            vec![entry(&wallet, 0, address, funds_at(10, 2, 60))],
            None,
        ))
        .await
        .expect("the replay");
    assert_eq!(account_balance(&wallet, &address).await, 10);
    assert_eq!(seed_of(&wallet, &address).await, Some(funds_at(100, 0, 50)));
    assert_eq!(cursor(&wallet).await, (77, None, 0));

    assert_eq!(
        store.address_writes(),
        stored_before,
        "a replay stores nothing"
    );
}

/// A stored state loaded into a running wallet replaces the wallet's seed and cursor whole,
/// and writes each stored balance to its managed account. The managed account of an address
/// the stored state does not name is left as it is. Nothing is stored.
///
/// So loading a state from before the wallet's last payment still brings the earlier balance
/// back, and drops from the seed what the wallet learned since. That is as it was; see the
/// replay's test above for why it is not changed here.
#[tokio::test]
async fn should_replace_the_seed_and_cursor_with_a_loaded_state_and_write_its_balances() {
    let (wallet, store) = running_wallet().await;
    let named = address_at(&wallet, 0).await;
    let not_named = address_at(&wallet, 1).await;
    prove(&wallet, named, funds_at(100, 0, 50)).await;
    prove(&wallet, not_named, funds_at(7, 0, 55)).await;
    wallet.platform().restore_sync_state(120, 999, 119).await;
    let stored = stored_state(&wallet, &[(0, named, funds_at(60, 0, 40))], 81).await;
    let stored_before = store.address_writes();

    wallet
        .platform()
        .initialize_from_persisted(stored)
        .await
        .expect("the load");

    assert_eq!(seed_of(&wallet, &named).await, Some(funds_at(60, 0, 40)));
    assert_eq!(seed_of(&wallet, &not_named).await, None);
    assert_eq!(account_balance(&wallet, &named).await, 60);
    assert_eq!(account_balance(&wallet, &not_named).await, 7);
    assert_eq!(cursor(&wallet).await, (81, None, 0));
    assert_eq!(
        store.address_writes(),
        stored_before,
        "a load stores nothing"
    );
}

/// A wallet without a provider has no lock holder to wait for and no cursor to set: a
/// replayed balance is written to the managed account.
#[tokio::test]
async fn should_write_a_replayed_balance_to_the_account_of_a_wallet_without_a_provider() {
    let (wallet, _) = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    *wallet.platform().provider.write().await = None;

    wallet
        .apply(changeset(
            vec![entry(&wallet, 0, address, funds_at(30, 0, 10))],
            Some(11),
        ))
        .await
        .expect("the replay");

    assert_eq!(account_balance(&wallet, &address).await, 30);
}

/// A transfer from a `P2pkh` address to a `P2pqkh` address of the same wallet is one
/// changeset with both sides in it. A replay takes both, so the total after it is the total
/// after the transfer.
#[tokio::test]
async fn should_take_both_sides_of_a_replayed_transfer_between_the_two_kinds_of_addresses() {
    let (wallet, _) = running_wallet().await;
    let platform = wallet.platform();
    let source = address_at(&wallet, 0).await;
    let destination = platform.p2pqkh_addresses()[0];
    prove(&wallet, source, funds_at(100, 0, 50)).await;
    assert_eq!(platform.total_credits().await, 100);

    let mut replayed = PlatformAddressChangeSet {
        addresses: vec![entry(&wallet, 0, source, funds_at(10, 1, 60))],
        ..Default::default()
    };
    replayed.p2pqkh_addresses.push(P2pqkhAddressEntry {
        wallet_id: wallet.wallet_id(),
        slot: destination.slot,
        hash: destination.hash,
        funds: Some(funds_at(85, 0, 60)),
        used: true,
    });
    wallet.apply(replayed.into()).await.expect("the replay");

    assert_eq!(account_balance(&wallet, &source).await, 10);
    assert_eq!(platform.p2pqkh_balance().proven, 85);
    assert_eq!(platform.total_credits().await, 95);
}

// ---- the order ------------------------------------------------------------------------------

/// A replay that speaks of platform addresses waits for a sync pass that is running, and has
/// written nothing while it waits: not the managed account, which a pass's callbacks write
/// too, and not the cursor. A replay dropped while it waits has applied nothing. Before, it
/// wrote the managed account at once and only then waited, for the cursor.
#[tokio::test]
async fn should_make_a_replay_wait_for_a_pass_and_write_nothing_until_it_ends() {
    let (wallet, _) = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    prove(&wallet, address, funds_at(100, 0, 50)).await;
    let replay = |wallet: &Arc<PlatformWallet>| {
        let wallet = Arc::clone(wallet);
        tokio::spawn(async move {
            let replayed = changeset(
                vec![entry(&wallet, 0, address, funds_at(40, 1, 60))],
                Some(77),
            );
            wallet.apply(replayed).await
        })
    };

    // A pass is running: it holds the provider lock.
    let pass = wallet.platform().provider.write().await;

    let dropped = replay(&wallet);
    let_others_run().await;
    assert!(!dropped.is_finished(), "the replay waits for the pass");
    assert_eq!(account_balance(&wallet, &address).await, 100);
    dropped.abort();
    assert!(dropped.await.expect_err("aborted").is_cancelled());
    assert_eq!(account_balance(&wallet, &address).await, 100);

    let waiting = replay(&wallet);
    let_others_run().await;
    assert!(!waiting.is_finished(), "the replay waits for the pass");
    assert_eq!(account_balance(&wallet, &address).await, 100);
    assert_eq!(pass.as_ref().expect("provider").last_sync_height(), 0);

    drop(pass);
    waiting.await.expect("the replay task").expect("the replay");
    assert_eq!(account_balance(&wallet, &address).await, 40);
    assert_eq!(cursor(&wallet).await, (77, None, 0));
}

/// A changeset with nothing of platform addresses in it does not wait for a balance sync
/// pass, also when it carries an empty platform address section.
#[tokio::test]
async fn should_replay_a_changeset_without_address_state_while_a_pass_runs() {
    let (wallet, _) = running_wallet().await;
    let pass = wallet.platform().provider.write().await;

    let replay = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.apply(changeset(Vec::new(), None)).await })
    };
    let_others_run().await;
    assert!(replay.is_finished(), "nothing to wait for");
    replay.await.expect("the replay task").expect("the replay");
    drop(pass);
}

/// A stored state loaded into a running wallet by the load that waits
/// (`initialize_from_persisted`, as a Rust caller may use it) waits for a sync pass that is
/// running, and has written nothing while it waits. Before, it wrote the stored balances to the managed
/// accounts at once and only then waited, to replace the provider.
#[tokio::test]
async fn should_make_a_load_wait_for_a_pass_and_write_nothing_until_it_ends() {
    let (wallet, _) = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    prove(&wallet, address, funds_at(100, 0, 50)).await;
    let stored = stored_state(&wallet, &[(0, address, funds_at(60, 0, 40))], 81).await;

    // A pass is running: it holds the provider lock.
    let pass = wallet.platform().provider.write().await;

    let load = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.platform().initialize_from_persisted(stored).await })
    };
    let_others_run().await;
    assert!(!load.is_finished(), "the load waits for the pass");
    assert_eq!(account_balance(&wallet, &address).await, 100);

    drop(pass);
    load.await.expect("the load task").expect("the load");
    assert_eq!(account_balance(&wallet, &address).await, 60);
    assert_eq!(seed_of(&wallet, &address).await, Some(funds_at(60, 0, 40)));
}

/// The host's reload (`load_and_apply_persisted`, the call behind the FFI) does not wait for
/// a pass: a pass can take as long as its network requests, and the host's thread is blocked
/// in the call. While the wallet's platform address state is in use it loads nothing, has not
/// read the store, and says so with an error that is worth a retry. Loaded again once the pass
/// is over, the stored state is taken.
#[tokio::test]
async fn should_refuse_a_reload_at_once_while_a_pass_runs_and_take_it_afterwards() {
    let (wallet, store) = running_wallet().await;
    let platform = wallet.platform();
    let credited = address_at(&wallet, 0).await;
    let credit = funds_at(70, 0, 80);
    let stored = stored_state(&wallet, &[(0, credited, credit)], 81).await;
    *store.stored_state.lock().expect("lock") = Some((wallet.wallet_id(), stored));

    let pass = platform.provider.write().await;
    // Bounded: a reload that waited for the lock this test holds would never return.
    let refused = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wallet.load_and_apply_persisted(),
    )
    .await
    .expect("the reload does not wait for the pass")
    .expect_err("the state is in use");
    assert!(
        store.stored_state.lock().expect("lock").is_some(),
        "a refused reload has not read the store"
    );
    let refused = refused
        .downcast::<PlatformWalletError>()
        .expect("the wallet's own error");
    assert!(
        matches!(*refused, PlatformWalletError::PlatformAddressStateBusy),
        "{refused:?}"
    );
    assert!(refused.is_retryable());
    drop(pass);
    assert_eq!(account_balance(&wallet, &credited).await, 0);
    assert_eq!(seed_of(&wallet, &credited).await, None);

    wallet
        .load_and_apply_persisted()
        .await
        .expect("nothing holds the state now");
    assert_eq!(account_balance(&wallet, &credited).await, 70);
    assert_eq!(seed_of(&wallet, &credited).await, Some(credit));
    assert_eq!(cursor(&wallet).await, (81, None, 0));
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
}

/// The rule "provider lock first, then the wallet-manager lock" was checked by reading every
/// place that takes the provider lock, and what it holds when it does. Nothing at run time
/// can check it: the wallet-manager lock is a plain tokio lock taken in hundreds of places,
/// and it does not know which task holds it. So this pins the list of files that take the
/// provider lock at all. A new file on it has to be read for the order before it is added
/// here: it must hold no wallet-manager lock when it takes the provider lock.
#[test]
fn should_take_the_provider_lock_only_in_the_files_read_for_the_lock_order() {
    fn visit(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                visit(&path, files);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    // Every way to the lock: the field itself, and the two functions that hand it out.
    let ways = [
        ".provider.write()",
        ".provider.read()",
        ".provider.try_write()",
        ".provider.try_read()",
        ".provider.blocking_write()",
        ".provider.blocking_read()",
        ".lock_provider_for_replay()",
        ".try_lock_for_reload()",
        ".provider_for_diagnostics()",
    ];
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    visit(&source, &mut files);
    let taking: BTreeSet<String> = files
        .into_iter()
        .filter(|path| {
            let text: String = std::fs::read_to_string(path)
                .expect("a source file")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            ways.iter().any(|way| text.contains(way))
        })
        .map(|path| {
            path.strip_prefix(&source)
                .expect("under src")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();

    let read_for_the_order: BTreeSet<String> = [
        // Diagnostics: a blocking read, with no other lock held.
        "manager/accessors.rs",
        "wallet/platform_addresses/lock_order_tests.rs",
        "wallet/platform_addresses/p2pqkh/wallet_tests.rs",
        "wallet/platform_addresses/provider.rs",
        "wallet/platform_addresses/sync.rs",
        "wallet/platform_addresses/wallet.rs",
        // `PlatformWallet::apply` and `load_and_apply_persisted`: a replay and a
        // reload each take it before the wallet-manager lock.
        "wallet/platform_wallet.rs",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(taking, read_for_the_order);
}
