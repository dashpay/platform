//! A `P2pkh` balance that comes with its height reaches a running wallet by one step, whoever
//! brings it: a transition's proof, a replayed changeset, a stored state loaded again. These
//! tests run those writers against each other and against a sync pass in flight.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider, AddressSyncResult};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use key_wallet::bip32::ChildIndex;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};

use super::p2pqkh::P2pqkhAddressEntry;
use super::provider::{PerAccountPlatformAddressState, PlatformPaymentAddressProvider};
use super::sync::compute_address_balance_diff;
use super::{PlatformAddressTag, PlatformAddressWallet};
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

/// A store that takes every write and holds nothing. It counts the writes that carried
/// platform address state.
#[derive(Default)]
struct NoStore {
    platform_address_writes: AtomicUsize,
}

impl PlatformWalletPersistence for NoStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if changeset.platform_addresses.is_some() {
            self.platform_address_writes.fetch_add(1, Ordering::SeqCst);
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
/// provider tracks its first platform payment account.
async fn running_wallet() -> Arc<PlatformWallet> {
    let (manager, _store) = manager();
    register(&manager).await
}

/// A wallet manager on a mock SDK, and its store.
fn manager() -> (Arc<PlatformWalletManager<NoStore>>, Arc<NoStore>) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let store = Arc::new(NoStore::default());
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&store),
        event_handler,
    ));
    (manager, store)
}

/// Registers the wallet of [`MNEMONIC`] with `manager`: the same wallet id every time.
async fn register(manager: &PlatformWalletManager<NoStore>) -> Arc<PlatformWallet> {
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
            .is_some_and(|provider| provider.tracks_account(&wallet.wallet_id(), ACCOUNT)),
        "the fixture's provider tracks the account"
    );
    wallet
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

/// What the seed holds for `address`.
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

/// The wallet's sync cursor: the height its next pass catches up from.
async fn sync_height(wallet: &PlatformWallet) -> u64 {
    let guard = wallet.platform().provider.read().await;
    guard.as_ref().expect("provider").last_sync_height()
}

fn funds_at(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

fn tag(wallet: &PlatformWallet, index: u32) -> PlatformAddressTag {
    (wallet.wallet_id(), ACCOUNT, index)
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

/// What a transition's proof at `height` says of `address`.
async fn prove(wallet: &PlatformWallet, address: PlatformP2PKHAddress, funds: AddressFunds) {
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
fn proof_of(address: PlatformP2PKHAddress, funds: AddressFunds) -> AddressInfos {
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

/// A changeset of balance rows and, when given, a sync cursor, as a host replays one.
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

/// A stored state of the wallet's account holding `rows`, with the cursor at `sync_height`.
async fn stored_state(
    wallet: &PlatformWallet,
    rows: &[(u32, PlatformP2PKHAddress, AddressFunds)],
    sync_height: u64,
) -> PlatformAddressSyncStartState {
    let mut account = stored_account(wallet).await;
    for &(index, address, funds) in rows {
        account.insert_persisted_entry(index, address, funds);
    }
    PlatformAddressSyncStartState {
        per_account: BTreeMap::from([(ACCOUNT, account)]),
        sync_height,
        ..Default::default()
    }
}

/// A stored state of the wallet's account that holds no address yet.
async fn stored_account(wallet: &PlatformWallet) -> PerAccountPlatformAddressState {
    let extended_public_key = {
        let guard = wallet.platform().provider.read().await;
        *guard
            .as_ref()
            .expect("provider")
            .per_wallet_state(&wallet.wallet_id())
            .expect("wallet state")[&ACCOUNT]
            .extended_public_key()
    };
    PerAccountPlatformAddressState::from_persisted(
        extended_public_key,
        Default::default(),
        Default::default(),
    )
}

/// The balances a pass is compared with: what the provider holds before it.
fn before_a_pass(
    provider: &PlatformPaymentAddressProvider,
) -> BTreeMap<PlatformAddressTag, AddressFunds> {
    provider
        .current_balances()
        .map(|(tag, _, funds)| (tag, funds))
        .collect()
}

/// How a pass that succeeded ends, after its callbacks: the SDK tells the provider it is
/// finished, which commits what the callbacks staged to the seed, and `sync_balances` takes
/// the cursor of the result and settles the addresses the pass proved absent.
async fn end_a_pass(
    provider: &mut PlatformPaymentAddressProvider,
    before: &BTreeMap<PlatformAddressTag, AddressFunds>,
    result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
) {
    provider.sync_finished().await;
    provider.update_sync_state(result);
    provider.settle_absences(before, result);
}

/// Lets tasks that are ready run, so that one that could finish has.
async fn let_others_run() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// A full scan answered by a node that lags confirms the 100 credits the wallet holds from
/// block 50, and calls back for the address, before it waits for its catch-up. During that
/// wait the host replays a changeset with a spend at block 60. The catch-up does not reach the
/// spend.
///
/// The replay waits for the pass, and is then published by the height rule: the spend is later
/// than what the pass confirmed, so the wallet ends with the balance after the spend, in the
/// seed and in the managed account. Before, the replay wrote the managed account at once and
/// the seed never, so whichever of the two wrote the account last won.
#[tokio::test]
async fn should_keep_a_spend_replayed_while_a_lagging_pass_runs() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let paid = address_at(&wallet, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&wallet, paid, funded).await;
    assert_eq!(account_balance(&wallet, &paid).await, 100);

    // The pass in flight: it holds the provider lock, and its scan has called back.
    let mut pass = platform.provider.write().await;
    let provider = pass.as_mut().expect("provider");
    let before = before_a_pass(provider);
    provider
        .on_address_found(tag(&wallet, 0), &paid, funded)
        .await;

    let after_spend = funds_at(0, 1, 60);
    let replay = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move {
            wallet
                .apply(changeset(
                    vec![entry(&wallet, 0, paid, after_spend)],
                    Some(61),
                ))
                .await
        })
    };
    let_others_run().await;
    assert!(!replay.is_finished(), "the replay waits for the pass");

    // The pass ends: its catch-up reached block 55 and saw no change.
    let mut result = AddressSyncResult::new();
    result.found.insert((tag(&wallet, 0), paid), funded);
    result.new_sync_height = 56;
    end_a_pass(provider, &before, &result).await;
    drop(pass);

    replay.await.expect("the replay task").expect("the replay");
    assert_eq!(account_balance(&wallet, &paid).await, 0);
    assert_eq!(seed_of(&wallet, &paid).await, Some(after_spend));
    assert_eq!(sync_height(&wallet).await, 61);
}

/// A pass proves an address absent at its checkpoint and calls back, which zeroes the managed
/// account. Before the pass ends, the host loads a stored state that holds a credit to that
/// address from a later block.
///
/// The load waits for the pass and is then published by the height rule: the credit is later
/// than the checkpoint, so the wallet ends with it in the seed and in the managed account.
/// Before, the load wrote the managed account first and waited for the pass afterwards, to
/// replace the provider.
#[tokio::test]
async fn should_keep_a_newer_credit_loaded_while_a_pass_that_proved_the_address_absent_runs() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let credited = address_at(&wallet, 0).await;
    let credit = funds_at(70, 0, 80);
    let stored = stored_state(&wallet, &[(0, credited, credit)], 81).await;

    // The pass in flight: it holds the provider lock, and its scan has called back.
    let mut pass = platform.provider.write().await;
    let provider = pass.as_mut().expect("provider");
    let before = before_a_pass(provider);
    provider.on_address_absent(tag(&wallet, 0), &credited).await;
    assert_eq!(account_balance(&wallet, &credited).await, 0);

    let load = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.platform().initialize_from_persisted(stored).await })
    };
    let_others_run().await;
    assert!(!load.is_finished(), "the load waits for the pass");

    // The pass ends: the address was proven absent at checkpoint 60.
    let mut result = AddressSyncResult::new();
    result.absent.insert((tag(&wallet, 0), credited));
    result.checkpoint_height = 60;
    result.new_sync_height = 61;
    end_a_pass(provider, &before, &result).await;
    drop(pass);

    load.await.expect("the load task").expect("the load");
    assert_eq!(account_balance(&wallet, &credited).await, 70);
    assert_eq!(seed_of(&wallet, &credited).await, Some(credit));
    assert_eq!(sync_height(&wallet).await, 81);
}

/// A stored state loaded into a wallet that is running does not replace what the wallet has
/// learned since it was stored. Row by row the later height stands, in the seed and in the
/// managed account; a row the wallet holds nothing of is taken; and the cursor does not move
/// back.
#[tokio::test]
async fn should_keep_what_the_wallet_learned_when_an_older_state_is_loaded_into_it() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let (spent, credited, unknown) = (
        address_at(&wallet, 0).await,
        address_at(&wallet, 1).await,
        address_at(&wallet, 2).await,
    );
    let after_spend = funds_at(40, 2, 105);
    prove(&wallet, spent, after_spend).await;
    prove(&wallet, credited, funds_at(7, 0, 90)).await;
    wallet
        .apply(changeset(Vec::new(), Some(106)))
        .await
        .expect("the cursor");

    let later_credit = funds_at(9, 0, 120);
    let stored = stored_state(
        &wallet,
        &[
            // From before the spend the wallet has seen.
            (0, spent, funds_at(100, 1, 90)),
            // Later than what the wallet holds.
            (1, credited, later_credit),
            // An address the wallet holds nothing of.
            (2, unknown, funds_at(5, 0, 95)),
        ],
        91,
    )
    .await;
    platform
        .initialize_from_persisted(stored)
        .await
        .expect("the load");

    assert_eq!(seed_of(&wallet, &spent).await, Some(after_spend));
    assert_eq!(account_balance(&wallet, &spent).await, 40);
    assert_eq!(seed_of(&wallet, &credited).await, Some(later_credit));
    assert_eq!(account_balance(&wallet, &credited).await, 9);
    assert_eq!(seed_of(&wallet, &unknown).await, Some(funds_at(5, 0, 95)));
    assert_eq!(account_balance(&wallet, &unknown).await, 5);
    assert_eq!(sync_height(&wallet).await, 106);
}

/// A replay names an address whose managed account a failed pass left behind the seed. The
/// replayed row is the one the seed already holds, so nothing changes in the seed, and the
/// managed account is put right: the step writes it from the seed.
#[tokio::test]
async fn should_bring_the_account_back_to_the_seed_when_a_replayed_row_changes_nothing() {
    let wallet = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    let held = funds_at(100, 0, 100);
    prove(&wallet, address, held).await;
    {
        // A pass answered by a lagging node calls back, then fails.
        let mut pass = wallet.platform().provider.write().await;
        pass.as_mut()
            .expect("provider")
            .on_address_found(tag(&wallet, 0), &address, funds_at(50, 0, 90))
            .await;
    }
    assert_eq!(account_balance(&wallet, &address).await, 50);

    wallet
        .apply(changeset(vec![entry(&wallet, 0, address, held)], None))
        .await
        .expect("the replay");

    assert_eq!(account_balance(&wallet, &address).await, 100);
    assert_eq!(seed_of(&wallet, &address).await, Some(held));
}

/// The sync cursor is taken whole or not at all. A wallet whose last scan left an address
/// unresolved holds a cursor without a timestamp: its next pass has to scan again. A stored
/// state from before that scan, loaded now, has a lower height and a timestamp. Nothing of it
/// is taken: the height of one cursor with the timestamp of the other would tell the next
/// pass the scan it owes has been made. A cursor that is ahead is taken with all its parts.
#[tokio::test]
async fn should_take_a_replayed_or_loaded_cursor_whole_or_not_at_all() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    {
        let mut guard = platform.provider.write().await;
        guard
            .as_mut()
            .expect("provider")
            .set_stored_sync_state(121, 0, 121);
    }
    let cursor = |wallet: Arc<PlatformWallet>| async move {
        let guard = wallet.platform().provider.read().await;
        let provider = guard.as_ref().expect("provider");
        (
            provider.last_sync_height(),
            provider.last_sync_timestamp(),
            provider.last_known_recent_block(),
        )
    };

    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            sync_height: 91,
            sync_timestamp: 1_700_000_000,
            last_known_recent_block: 90,
            ..Default::default()
        })
        .await
        .expect("the load");
    assert_eq!(cursor(Arc::clone(&wallet)).await, (121, None, 121));

    let ahead = PlatformAddressChangeSet {
        sync_height: Some(130),
        sync_timestamp: Some(1_700_000_500),
        last_known_recent_block: Some(129),
        ..Default::default()
    };
    wallet.apply(ahead.into()).await.expect("the replay");
    assert_eq!(
        cursor(Arc::clone(&wallet)).await,
        (130, Some(1_700_000_500), 129)
    );
}

/// An address the wallet saw removed keeps the height of the removal. A replay of the funding
/// from before it, and a load of a stored state from before it, change nothing: the spent
/// credits do not come back into the seed or the managed account. A credit after the removal
/// is taken.
#[tokio::test]
async fn should_not_bring_back_a_balance_from_before_a_removal() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&wallet, address, funded).await;
    let removed = funds_at(0, 0, 60);
    prove(&wallet, address, removed).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(removed));

    wallet
        .apply(changeset(vec![entry(&wallet, 0, address, funded)], None))
        .await
        .expect("the replay");
    platform
        .initialize_from_persisted(stored_state(&wallet, &[(0, address, funded)], 0).await)
        .await
        .expect("the load");
    assert_eq!(seed_of(&wallet, &address).await, Some(removed));
    assert_eq!(account_balance(&wallet, &address).await, 0);

    let credited = funds_at(7, 0, 70);
    wallet
        .apply(changeset(vec![entry(&wallet, 0, address, credited)], None))
        .await
        .expect("the replay");
    assert_eq!(seed_of(&wallet, &address).await, Some(credited));
    assert_eq!(account_balance(&wallet, &address).await, 7);
}

/// How many addresses the pool of the wallet's account has derived, and the highest index
/// it counts as used.
async fn pool_state(wallet: &PlatformWallet) -> (usize, Option<u32>) {
    let wm = wallet.platform().wallet_manager.read().await;
    let account = wm
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet info")
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("platform payment account");
    (
        account.addresses.addresses().len(),
        account.addresses.highest_used(),
    )
}

/// What an incremental pass hands back for the balances the provider gave it and it learned
/// nothing about: the SDK copies each into its result, and calls back for none of them.
fn carried_by_an_incremental_pass(
    before: &BTreeMap<PlatformAddressTag, AddressFunds>,
    provider: &PlatformPaymentAddressProvider,
    new_sync_height: u64,
) -> AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress> {
    let mut result = AddressSyncResult::new();
    for (tag, address, funds) in provider.current_balances() {
        assert_eq!(before.get(&tag), Some(&funds));
        result.found.insert((tag, address), funds);
    }
    result.new_sync_height = new_sync_height;
    result
}

/// The sequence the height of a removal exists for. An address is funded, and a scan then
/// proves it absent: its credits were spent. The host replays the changeset of the funding.
/// Later incremental passes carry what the wallet holds.
///
/// The spent credits come back nowhere: not into the seed, not into the managed account, and
/// not into a row the passes hand the store.
#[tokio::test]
async fn should_not_bring_back_a_balance_a_scan_proved_gone_when_its_funding_is_replayed() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&wallet, address, funded).await;

    // A scan at checkpoint 60 proves the address absent.
    {
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        provider.on_address_absent(tag(&wallet, 0), &address).await;
        let mut result = AddressSyncResult::new();
        result.absent.insert((tag(&wallet, 0), address));
        result.checkpoint_height = 60;
        result.new_sync_height = 61;
        end_a_pass(provider, &before, &result).await;
    }
    let gone = funds_at(0, 0, 60);
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));
    assert_eq!(account_balance(&wallet, &address).await, 0);

    // The funding is replayed.
    wallet
        .apply(changeset(
            vec![entry(&wallet, 0, address, funded)],
            Some(51),
        ))
        .await
        .expect("the replay");
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));
    assert_eq!(account_balance(&wallet, &address).await, 0);

    // Two incremental passes carry what the wallet holds. Nothing of the address is stored.
    for new_sync_height in [70, 80] {
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        let result = carried_by_an_incremental_pass(&before, provider, new_sync_height);
        let to_store = compute_address_balance_diff(
            &before,
            &result.found,
            &result.absent,
            result.checkpoint_height,
        );
        assert!(to_store.is_empty(), "{to_store:?}");
        end_a_pass(provider, &before, &result).await;
    }
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));
    assert_eq!(account_balance(&wallet, &address).await, 0);
    assert_eq!(platform.total_credits().await, 0);
}

/// A zero row with a height is, for every reader of the seed but the height rule, what a
/// missing entry was. The readers, and what each sees for an address that was never used and
/// for which the wallet took a removal:
///
/// * totals and input selection read the managed account: it holds no credits, and the
///   address is not among the ones with a balance to spend;
/// * the used marker and the gap limit: the address is not marked used, and the pool derives
///   no further address;
/// * a pass's result: the SDK copies the row into it as a balance of zero, which its own
///   rule for "seen used" (credits, or a nonce) does not count, and it calls back for
///   nothing, so nothing is stored and nothing is written;
/// * a later proof: one that shows the address funded is taken, and one that shows it gone
///   again moves the height.
///
/// The height rule is the one reader for which the row differs from a missing entry: a row
/// from before it is refused.
#[tokio::test]
async fn should_read_a_zero_row_with_a_height_as_no_balance_everywhere_but_the_height_rule() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 3).await;
    let pool_before = pool_state(&wallet).await;
    let with_balances_before = platform.addresses_with_balances().await;
    assert_eq!(pool_before.1, None, "nothing is used in a fresh wallet");

    // A removal of an address the wallet never held anything of.
    let gone = funds_at(0, 0, 60);
    prove(&wallet, address, gone).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));

    // Totals and input selection.
    assert_eq!(platform.total_credits().await, 0);
    assert_eq!(account_balance(&wallet, &address).await, 0);
    let spendable = |balances: Vec<(PlatformAddress, u64)>| {
        balances
            .into_iter()
            .filter(|(_, balance)| *balance > 0)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        spendable(platform.addresses_with_balances().await),
        spendable(with_balances_before)
    );
    // The used marker and the gap limit.
    assert_eq!(pool_state(&wallet).await, pool_before);

    // A pass that carries the row: nothing to store, nothing changes, nothing becomes used.
    {
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        let result = carried_by_an_incremental_pass(&before, provider, 70);
        let carried = result.found[&(tag(&wallet, 3), address)];
        assert_eq!((carried.balance, carried.nonce), (0, 0));
        assert!(compute_address_balance_diff(
            &before,
            &result.found,
            &result.absent,
            result.checkpoint_height
        )
        .is_empty());
        end_a_pass(provider, &before, &result).await;
    }
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));
    assert_eq!(pool_state(&wallet).await, pool_before);

    // The height rule: a funding from before the removal is refused.
    prove(&wallet, address, funds_at(100, 0, 50)).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));
    assert_eq!(account_balance(&wallet, &address).await, 0);

    // A later proof of presence is taken, and marks the address used as any funding does.
    let funded = funds_at(8, 0, 70);
    prove(&wallet, address, funded).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(funded));
    assert_eq!(account_balance(&wallet, &address).await, 8);
    assert_eq!(pool_state(&wallet).await.1, Some(3));
    // And a later proof of absence moves the height.
    prove(&wallet, address, funds_at(0, 0, 80)).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(funds_at(0, 0, 80)));
    assert_eq!(account_balance(&wallet, &address).await, 0);
}

/// The state this change keeps within a running wallet is the one a wallet has always
/// started with: the store keeps a removed address as a zero row, and startup loads it into
/// the seed as it is. A wallet started from such a row runs its passes with it: an
/// incremental pass carries it and stores nothing, a scan that proves the address absent
/// again stores nothing, and a credit proven later is taken.
#[tokio::test]
async fn should_run_passes_from_a_zero_row_loaded_at_startup() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    let gone = funds_at(0, 0, 80);
    let stored = stored_state(&wallet, &[(0, address, gone)], 81).await;
    // Startup: the wallet has no provider yet, and builds it from the stored state.
    *platform.provider.write().await = None;
    platform
        .initialize_from_persisted(stored)
        .await
        .expect("the startup load");
    assert_eq!(seed_of(&wallet, &address).await, Some(gone));
    assert_eq!(account_balance(&wallet, &address).await, 0);
    assert_eq!(sync_height(&wallet).await, 81);

    {
        // An incremental pass.
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        let result = carried_by_an_incremental_pass(&before, provider, 90);
        assert!(compute_address_balance_diff(&before, &result.found, &result.absent, 0).is_empty());
        end_a_pass(provider, &before, &result).await;
    }
    {
        // A scan at checkpoint 95 that proves the address absent again.
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        provider.on_address_absent(tag(&wallet, 0), &address).await;
        let mut result = AddressSyncResult::new();
        result.absent.insert((tag(&wallet, 0), address));
        result.checkpoint_height = 95;
        result.new_sync_height = 96;
        assert!(
            compute_address_balance_diff(&before, &result.found, &result.absent, 95).is_empty()
        );
        end_a_pass(provider, &before, &result).await;
    }
    assert_eq!(seed_of(&wallet, &address).await, Some(funds_at(0, 0, 95)));
    assert_eq!(account_balance(&wallet, &address).await, 0);
    assert_eq!(platform.total_credits().await, 0);

    let credited = funds_at(12, 0, 100);
    prove(&wallet, address, credited).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(credited));
    assert_eq!(account_balance(&wallet, &address).await, 12);
}

/// A stored state holds an address as removed at block 80, and is loaded into a wallet that
/// holds nothing of the address. A scan answered by a node at block 70, where the address was
/// still funded, does not put the funding into the seed: the loaded removal kept its height.
#[tokio::test]
async fn should_keep_a_loaded_removal_against_a_scan_from_before_it() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    let removed = funds_at(0, 0, 80);
    platform
        .initialize_from_persisted(stored_state(&wallet, &[(0, address, removed)], 0).await)
        .await
        .expect("the load");
    assert_eq!(seed_of(&wallet, &address).await, Some(removed));

    let mut pass = platform.provider.write().await;
    let provider = pass.as_mut().expect("provider");
    let before = before_a_pass(provider);
    let funded = funds_at(100, 0, 70);
    provider
        .on_address_found(tag(&wallet, 0), &address, funded)
        .await;
    let mut result = AddressSyncResult::new();
    result.found.insert((tag(&wallet, 0), address), funded);
    result.checkpoint_height = 70;
    result.new_sync_height = 71;
    end_a_pass(provider, &before, &result).await;
    drop(pass);

    assert_eq!(seed_of(&wallet, &address).await, Some(removed));
}

/// A sync pass's callbacks write the managed account without the height rule, so a pass
/// that fails after a callback leaves the account behind the seed. A load puts it right: for
/// a stored row the seed already holds the winning state of, the managed account is brought
/// to the seed, though nothing changes in the seed.
#[tokio::test]
async fn should_bring_the_account_back_to_the_seed_when_a_stored_row_changes_nothing() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    let held = funds_at(100, 0, 100);
    prove(&wallet, address, held).await;
    {
        // A pass answered by a lagging node calls back, then fails.
        let mut pass = platform.provider.write().await;
        pass.as_mut()
            .expect("provider")
            .on_address_found(tag(&wallet, 0), &address, funds_at(50, 0, 90))
            .await;
    }
    assert_eq!(account_balance(&wallet, &address).await, 50);

    // The same row as the seed holds, and then an older one.
    for stored in [held, funds_at(70, 0, 95)] {
        platform
            .initialize_from_persisted(stored_state(&wallet, &[(0, address, stored)], 0).await)
            .await
            .expect("the load");
        assert_eq!(account_balance(&wallet, &address).await, 100);
        assert_eq!(seed_of(&wallet, &address).await, Some(held));
    }
}

/// A load into a running wallet keeps the addresses the stored state knows, also one with no
/// balance row that the wallet's pool no longer derives: it stays watched. And a stored zero
/// row, the remnant of a removal, clears a balance the wallet holds from an earlier block
/// though the stored state pairs it with no index: the wallet's own pairing is used.
#[tokio::test]
async fn should_take_stored_addresses_without_a_balance_and_removals_without_an_index() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let removed = address_at(&wallet, 0).await;
    prove(&wallet, removed, funds_at(100, 0, 50)).await;
    let outside_pool = PlatformP2PKHAddress::new([0x77; 20]);

    let mut account = stored_account(&wallet).await;
    account.insert_persisted_entry(900, outside_pool, funds_at(0, 0, 0));
    let mut account = PerAccountPlatformAddressState::from_persisted(
        *account.extended_public_key(),
        account.addresses().clone(),
        BTreeMap::from([(removed, funds_at(0, 0, 60))]),
    );
    // The stored state pairs the removed address with no index.
    assert!(account.addresses().get_by_right(&removed).is_none());
    account.insert_persisted_entry(
        901,
        PlatformP2PKHAddress::new([0x78; 20]),
        funds_at(3, 0, 60),
    );
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            per_account: BTreeMap::from([(ACCOUNT, account)]),
            ..Default::default()
        })
        .await
        .expect("the load");

    let guard = platform.provider.read().await;
    let provider = guard.as_ref().expect("provider");
    assert_eq!(
        provider.address_index(&wallet.wallet_id(), ACCOUNT, &outside_pool),
        Some(900)
    );
    drop(guard);
    // The removal stays in the seed with its height.
    assert_eq!(seed_of(&wallet, &removed).await, Some(funds_at(0, 0, 60)));
    assert_eq!(account_balance(&wallet, &removed).await, 0);
}

/// The stored state of an account the wallet has no managed account for is not taken: the
/// seed would hold balances nothing can spend.
#[tokio::test]
async fn should_not_take_a_stored_account_the_wallet_has_no_managed_account_for() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let mut account = stored_account(&wallet).await;
    account.insert_persisted_entry(0, PlatformP2PKHAddress::new([0x66; 20]), funds_at(9, 0, 10));

    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            per_account: BTreeMap::from([(7, account)]),
            ..Default::default()
        })
        .await
        .expect("the load");

    let guard = platform.provider.read().await;
    assert!(!guard
        .as_ref()
        .expect("provider")
        .tracks_account(&wallet.wallet_id(), 7));
}

/// The step takes no balance for an account the wallet has no managed account for, though
/// the provider keeps a seed for that account: the seed would hold credits nothing can
/// spend, and would call them held from then on.
#[tokio::test]
async fn should_not_take_a_balance_the_wallet_has_no_managed_account_for() {
    let wallet = running_wallet().await;
    let platform = wallet.platform();
    let address = PlatformP2PKHAddress::new([0x66; 20]);
    {
        let account = stored_account(&wallet).await;
        let mut guard = platform.provider.write().await;
        guard
            .as_mut()
            .expect("provider")
            .adopt_account(wallet.wallet_id(), 7, account);
    }

    let mut replayed = entry(&wallet, 0, address, funds_at(9, 0, 10));
    replayed.account_index = 7;
    wallet
        .apply(changeset(vec![replayed], None))
        .await
        .expect("the replay");

    let guard = platform.provider.read().await;
    assert_eq!(
        guard
            .as_ref()
            .expect("provider")
            .seed_balance(&wallet.wallet_id(), 7, &address),
        None
    );
}

/// A changeset with nothing of platform addresses in it does not wait for a balance sync
/// pass, also when it carries an empty platform address section.
#[tokio::test]
async fn should_replay_a_changeset_without_address_state_while_a_pass_runs() {
    let wallet = running_wallet().await;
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

/// A replayed changeset is taken by the height rule: an entry older than what the wallet
/// holds changes nothing, a row without a height loses to any row with one and is taken where
/// the wallet holds nothing, and the cursor of a replay does not move the wallet's back.
#[tokio::test]
async fn should_not_roll_a_balance_back_when_an_older_changeset_is_replayed() {
    let wallet = running_wallet().await;
    let (held, unknown) = (address_at(&wallet, 0).await, address_at(&wallet, 1).await);
    let after_spend = funds_at(40, 2, 105);
    prove(&wallet, held, after_spend).await;
    wallet
        .apply(changeset(Vec::new(), Some(106)))
        .await
        .expect("the cursor");

    wallet
        .apply(changeset(
            vec![
                entry(&wallet, 0, held, funds_at(100, 1, 90)),
                entry(&wallet, 1, unknown, funds_at(5, 0, 0)),
            ],
            Some(91),
        ))
        .await
        .expect("the replay");
    assert_eq!(seed_of(&wallet, &held).await, Some(after_spend));
    assert_eq!(account_balance(&wallet, &held).await, 40);
    assert_eq!(seed_of(&wallet, &unknown).await, Some(funds_at(5, 0, 0)));
    assert_eq!(account_balance(&wallet, &unknown).await, 5);
    assert_eq!(sync_height(&wallet).await, 106);

    // A row without a height does not stand against one with a height.
    wallet
        .apply(changeset(
            vec![entry(&wallet, 0, held, funds_at(100, 9, 0))],
            None,
        ))
        .await
        .expect("the replay");
    assert_eq!(seed_of(&wallet, &held).await, Some(after_spend));
    assert_eq!(account_balance(&wallet, &held).await, 40);

    // A later one is taken, in both holders.
    let later = funds_at(15, 3, 130);
    wallet
        .apply(changeset(vec![entry(&wallet, 0, held, later)], Some(131)))
        .await
        .expect("the replay");
    assert_eq!(seed_of(&wallet, &held).await, Some(later));
    assert_eq!(account_balance(&wallet, &held).await, 15);
    assert_eq!(sync_height(&wallet).await, 131);
}

/// A changeset of a transfer between the wallet's two kinds of addresses has both sides in
/// it. A replay takes both, under one hold of the lock `total_credits` reads under, so the
/// total after it is the total after the transfer.
#[tokio::test]
async fn should_take_both_sides_of_a_replayed_transfer_between_the_two_kinds_of_addresses() {
    let wallet = running_wallet().await;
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

/// A wallet without a provider has no seed to disagree with: a replayed balance is written to
/// the managed account, as a replay always did.
#[tokio::test]
async fn should_write_a_replayed_balance_to_the_account_of_a_wallet_without_a_provider() {
    let wallet = running_wallet().await;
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

/// The invariant, over every writer in any order.
///
/// Writers: a transition's proof, a replayed changeset and a stored state loaded again, each
/// showing an address at the tip or as it was some blocks ago; and a sync pass answered at
/// the tip or by a node that lags, which either succeeds or fails after its callbacks ran.
///
/// A pass's callbacks write the managed account while the pass runs, without the height
/// rule. So the invariant is stated with the set of addresses a callback wrote and nothing has
/// published since (`dirty`):
///
/// * for every address that is not dirty, the managed account holds the balance the seed holds
///   (nothing, where the seed holds nothing);
/// * the height the seed holds an address at never goes down;
/// * a proof, a replay or a load never moves the sync cursor back. A pass sets the cursor the SDK
///   returns; the passes of this test never return one below where they started.
///
/// An address stops being dirty when the pass whose callback wrote it commits that state to
/// the seed, or when a proof, a replay or a load names it: the step then writes its managed
/// account from the seed, whether or not the seed took the state it was given.
#[tokio::test]
async fn should_keep_the_account_at_the_seeds_balance_whatever_the_order_of_writers() {
    const ADDRESSES: u32 = 4;
    // A small deterministic generator: the test must fail the same way every time.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % below
        }
    }

    let wallet = running_wallet().await;
    let platform: &PlatformAddressWallet = wallet.platform();
    let mut addresses = Vec::new();
    for index in 0..ADDRESSES {
        addresses.push(address_at(&wallet, index).await);
    }

    for seed in 0..150u64 {
        platform.reset_sync_state().await.expect("the reset");
        let mut random = Lcg(seed);
        // The chain: what each address held at each height so far.
        let mut height = 10u64;
        let mut chain: BTreeMap<u32, Vec<AddressFunds>> = BTreeMap::new();
        let mut dirty: BTreeSet<u32> = BTreeSet::new();
        let mut pins: BTreeMap<u32, u64> = BTreeMap::new();
        let mut cursor = 0u64;

        for step in 0..30 {
            let context = format!("seed {seed}, step {step}");
            height += 1 + random.next(3);
            let index = random.next(u64::from(ADDRESSES)) as u32;
            let nonce = chain
                .get(&index)
                .and_then(|states| states.last())
                .map_or(0, |funds| funds.nonce);
            chain.entry(index).or_default().push(AddressFunds {
                balance: 1 + random.next(1_000),
                nonce: nonce + random.next(2) as u32,
                as_of_height: height,
            });
            // What a writer shows: every address as it was at the height it looks from.
            let lag = if random.next(3) == 0 {
                1 + random.next(8)
            } else {
                0
            };
            let seen_from = height.saturating_sub(lag);
            let shown = |index: u32| {
                chain.get(&index).and_then(|states| {
                    states
                        .iter()
                        .rev()
                        .find(|funds| funds.as_of_height <= seen_from)
                        .copied()
                })
            };
            let mut seed_before = BTreeMap::new();
            for (index, address) in (0..ADDRESSES).zip(&addresses) {
                seed_before.insert(index, seed_of(&wallet, address).await);
            }

            match random.next(4) {
                0 => {
                    if let Some(funds) = shown(index) {
                        prove(&wallet, addresses[index as usize], funds).await;
                        dirty.remove(&index);
                    }
                }
                1 => {
                    let entries = (0..ADDRESSES)
                        .filter_map(|index| {
                            shown(index).map(|funds| {
                                entry(&wallet, index, addresses[index as usize], funds)
                            })
                        })
                        .collect();
                    wallet
                        .apply(changeset(entries, Some(seen_from + 1)))
                        .await
                        .expect("the replay");
                    dirty.retain(|index| shown(*index).is_none());
                }
                2 => {
                    let rows: Vec<_> = (0..ADDRESSES)
                        .filter_map(|index| {
                            shown(index).map(|funds| (index, addresses[index as usize], funds))
                        })
                        .collect();
                    let stored = stored_state(&wallet, &rows, seen_from + 1).await;
                    platform
                        .initialize_from_persisted(stored)
                        .await
                        .expect("the load");
                    dirty.retain(|index| shown(*index).is_none());
                }
                _ => {
                    let fails = random.next(4) == 0;
                    let mut pass = platform.provider.write().await;
                    let provider = pass.as_mut().expect("provider");
                    let before = before_a_pass(provider);
                    let mut result = AddressSyncResult::new();
                    for index in 0..ADDRESSES {
                        let Some(funds) = shown(index) else {
                            continue;
                        };
                        let address = addresses[index as usize];
                        provider
                            .on_address_found(tag(&wallet, index), &address, funds)
                            .await;
                        dirty.insert(index);
                        result.found.insert((tag(&wallet, index), address), funds);
                    }
                    if !fails {
                        // A pass never returns a cursor below the one it started from.
                        result.new_sync_height = provider.last_sync_height().max(seen_from + 1);
                        end_a_pass(provider, &before, &result).await;
                        for (&(found_tag, _), funds) in &result.found {
                            let held = provider
                                .current_balances()
                                .find(|(tag, _, _)| *tag == found_tag)
                                .map(|(_, _, funds)| funds);
                            if held == Some(*funds) {
                                dirty.remove(&found_tag.2);
                            }
                        }
                    }
                }
            }

            for (index, address) in (0..ADDRESSES).zip(&addresses) {
                let seed = seed_of(&wallet, address).await;
                if seed != seed_before[&index] {
                    // The seed took a state of it, and with it the account did.
                    dirty.remove(&index);
                }
                if !dirty.contains(&index) {
                    assert_eq!(
                        account_balance(&wallet, address).await,
                        seed.map_or(0, |funds| funds.balance),
                        "{context}: the account of address {index} holds what the seed holds"
                    );
                }
                if let Some(funds) = seed {
                    let pin = pins.entry(index).or_insert(funds.as_of_height);
                    assert!(
                        funds.as_of_height >= *pin,
                        "{context}: the seed's height of address {index} went down"
                    );
                    *pin = funds.as_of_height;
                }
            }
            let now = sync_height(&wallet).await;
            assert!(now >= cursor, "{context}: the cursor went down");
            cursor = now;
        }
    }
}

/// A sync pass keeps its wallet's handle across its network requests. The wallet is removed
/// meanwhile and registered again under the same id, and the wallet registered now learns
/// of a spend. When the old pass comes back, nothing of it reaches the wallet registered
/// now or the store: its callbacks write no managed account, its end stores nothing, and a
/// proof, a replay and a load made through the old handle are refused.
#[tokio::test]
async fn should_write_nothing_for_a_wallet_registered_again_while_its_pass_ran() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&old, address, funded).await;

    // The pass in flight on the old handle.
    let mut pass = old.platform().provider.write().await;
    let provider = pass.as_mut().expect("provider");
    let before: BTreeMap<PlatformAddressTag, AddressFunds> = provider
        .current_balances()
        .map(|(tag, _, funds)| (tag, funds))
        .collect();

    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
    let current = register(&manager).await;
    assert_eq!(current.wallet_id(), old.wallet_id());
    let after_spend = funds_at(40, 1, 60);
    prove(&current, address, after_spend).await;
    let writes = store.platform_address_writes.load(Ordering::SeqCst);

    // The old pass's scan calls back with what it saw before the spend.
    provider
        .on_address_found(tag(&old, 0), &address, funded)
        .await;
    assert_eq!(account_balance(&current, &address).await, 40);
    provider.on_address_absent(tag(&old, 0), &address).await;
    assert_eq!(account_balance(&current, &address).await, 40);

    // The old pass ends.
    let mut result = AddressSyncResult::new();
    result
        .found
        .insert((tag(&old, 0), address), funds_at(70, 0, 55));
    result.new_sync_height = 56;
    let ended = old.platform().finish_pass(provider, &before, &result).await;
    assert!(
        matches!(ended, Err(PlatformWalletError::WalletNotFound(_))),
        "{ended:?}"
    );
    drop(pass);

    // So do a proof, a replay and a load through the old handle.
    let (_, persisted) = old
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 2, 70)),
            70,
            "test",
        )
        .await;
    assert!(!persisted, "a refused reconciliation is not persisted");
    assert!(old
        .apply(changeset(
            vec![entry(&old, 0, address, funds_at(5, 2, 70))],
            Some(71)
        ))
        .await
        .is_err());
    let stored = stored_state(&current, &[(0, address, funds_at(5, 2, 70))], 71).await;
    assert!(old
        .platform()
        .initialize_from_persisted(stored)
        .await
        .is_err());

    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(after_spend));
    assert_eq!(
        store.platform_address_writes.load(Ordering::SeqCst),
        writes,
        "nothing of the removed wallet reached the store"
    );
}

/// A wallet that was removed and not registered again is refused the same way.
#[tokio::test]
async fn should_write_nothing_for_a_wallet_that_was_removed() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
    let writes = store.platform_address_writes.load(Ordering::SeqCst);

    let (_, persisted) = old
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 2, 70)),
            70,
            "test",
        )
        .await;

    assert!(!persisted);
    assert_eq!(store.platform_address_writes.load(Ordering::SeqCst), writes);
}

/// A removal of the wallet waits for a payment that holds the wallet's lifecycle gate, and
/// may never happen: the wait can be given up. While it waits the wallet is registered, and
/// nothing is refused: a proof is recorded and stored, a sync pass ends and stores, a reset
/// resets. Once the removal has happened, the same handle is refused everything.
#[tokio::test]
async fn should_refuse_nothing_while_a_removal_only_waits_and_everything_once_it_happened() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    prove(&wallet, address, funds_at(100, 0, 50)).await;

    // A payment in flight holds the gate, and a removal waits behind it.
    let gate = wallet.generation().payment_guard().await;
    let removal = {
        let manager = Arc::clone(&manager);
        let wallet_id = wallet.wallet_id();
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await })
    };
    let_others_run().await;
    assert!(!removal.is_finished(), "the removal waits for the payment");

    // A proof.
    let writes = store.platform_address_writes.load(Ordering::SeqCst);
    let (_, persisted) = platform
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(60, 1, 60)),
            60,
            "test",
        )
        .await;
    assert!(persisted);
    assert_eq!(account_balance(&wallet, &address).await, 60);
    assert_eq!(
        store.platform_address_writes.load(Ordering::SeqCst),
        writes + 1
    );

    // A sync pass.
    {
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        let found = funds_at(55, 2, 70);
        provider
            .on_address_found(tag(&wallet, 0), &address, found)
            .await;
        provider.sync_finished().await;
        let mut result = AddressSyncResult::new();
        result.found.insert((tag(&wallet, 0), address), found);
        result.new_sync_height = 71;
        platform
            .finish_pass(provider, &before, &result)
            .await
            .expect("the pass ends");
    }
    assert_eq!(account_balance(&wallet, &address).await, 55);
    assert_eq!(
        store.platform_address_writes.load(Ordering::SeqCst),
        writes + 2,
        "the pass stored its row and its cursor"
    );

    // A reset.
    platform.reset_sync_state().await.expect("the reset");
    assert_eq!(account_balance(&wallet, &address).await, 0);

    // The payment ends, and the removal happens.
    drop(gate);
    removal
        .await
        .expect("the removal task")
        .expect("the wallet is removed");
    let (_, persisted) = platform
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 3, 80)),
            80,
            "test",
        )
        .await;
    assert!(!persisted);
    assert!(matches!(
        platform.reset_sync_state().await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
}

/// A reset names the store's rows and the managed accounts by wallet id. Made through the
/// handle of a wallet that was removed and registered again, it resets nothing: the rows and
/// the accounts under the id are another registration's.
#[tokio::test]
async fn should_reset_nothing_for_a_wallet_registered_again() {
    let (manager, _store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
    let current = register(&manager).await;
    let held = funds_at(40, 1, 60);
    prove(&current, address, held).await;

    let reset = old.platform().reset_sync_state().await;
    assert!(
        matches!(reset, Err(PlatformWalletError::WalletNotFound(_))),
        "{reset:?}"
    );
    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(held));

    // The manager's reset skips a wallet that is gone and resets the one registered.
    manager
        .reset_platform_address_sync_state()
        .await
        .expect("the reset");
    assert_eq!(account_balance(&current, &address).await, 0);
}

/// Deriving addresses stores them. Through the handle of a wallet that was removed it stores
/// nothing: the rows would land under an id that is no longer this wallet's.
#[tokio::test]
async fn should_store_no_derived_address_for_a_wallet_that_was_removed() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
    let current = register(&manager).await;
    let writes = store.platform_address_writes.load(Ordering::SeqCst);

    // A branch the wallet has not derived yet, so there is something to store.
    let derived = old
        .platform()
        .derive_p2pqkh_addresses(&seed, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
        .await;
    assert!(
        matches!(derived, Err(PlatformWalletError::WalletNotFound(_))),
        "{derived:?}"
    );
    assert_eq!(store.platform_address_writes.load(Ordering::SeqCst), writes);

    // The wallet registered now derives and stores them.
    let derived = current
        .platform()
        .derive_p2pqkh_addresses(&seed, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
        .await
        .expect("the registered wallet derives");
    assert!(!derived.is_empty());
    assert!(store.platform_address_writes.load(Ordering::SeqCst) > writes);
}

/// A refresh asks for the rows of the addresses it looked up to be written whatever the
/// proof changes. On a registered wallet the row is written, also when the proof says what
/// the wallet already holds and has stored. On a wallet that was removed nothing is written,
/// and no address is left reported as awaiting storage: nothing was recorded for it.
#[tokio::test]
async fn should_rewrite_a_refreshed_row_only_for_a_registered_wallet() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let platform = wallet.platform();
    let record = platform.p2pqkh_addresses()[0];
    let proof = |balance| {
        let address = record.address();
        let mut infos = AddressInfos::new();
        infos.insert(
            address,
            Some(AddressInfo {
                address,
                nonce: 0,
                balance,
            }),
        );
        infos
    };
    platform
        .reconcile_address_infos_with_persistence(&proof(25), 9, "a transfer")
        .await;
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());

    // The same state again, asked to be rewritten.
    let writes = store.platform_address_writes.load(Ordering::SeqCst);
    let (rewritten, persisted) = platform
        .try_reconcile_address_infos(&proof(25), 9, "a refresh", &[record.hash])
        .await
        .expect("the wallet is registered");
    assert!(persisted);
    assert_eq!(rewritten.p2pqkh_addresses.len(), 1);
    assert_eq!(
        store.platform_address_writes.load(Ordering::SeqCst),
        writes + 1
    );
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());

    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("the wallet is removed");
    let refused = platform
        .try_reconcile_address_infos(&proof(30), 10, "a refresh", &[record.hash])
        .await;
    assert!(refused.is_err());
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());
    assert_eq!(
        store.platform_address_writes.load(Ordering::SeqCst),
        writes + 1
    );
}

/// A refresh whose wallet was removed by the time the answer arrives says so. It is not a
/// store that failed: nothing of the answer was recorded.
#[tokio::test]
async fn should_tell_a_removed_wallet_from_a_failed_store() {
    let (manager, _store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");

    let refused = old
        .platform()
        .try_reconcile_address_infos(&proof_of(address, funds_at(5, 2, 70)), 70, "test", &[])
        .await;
    assert!(refused.is_err(), "{refused:?}");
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
        "wallet/platform_addresses/balance_owner_tests.rs",
        "wallet/platform_addresses/p2pqkh/wallet_tests.rs",
        "wallet/platform_addresses/provider.rs",
        "wallet/platform_addresses/sync.rs",
        "wallet/platform_addresses/wallet.rs",
        // `PlatformWallet::apply`: before its wallet-manager lock.
        "wallet/platform_wallet.rs",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(taking, read_for_the_order);
}
