use super::*;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::Network;
use key_wallet_manager::WalletManager;

const WALLET: WalletId = [3u8; 32];
const ACCOUNT: u32 = 0;

fn test_xpub() -> ExtendedPubKey {
    let seed = [42u8; 32];
    let xprv = ExtendedPrivKey::new_master(Network::Testnet, &seed).unwrap();
    ExtendedPubKey::from_priv(&xprv)
}

fn p2pkh(byte: u8) -> PlatformP2PKHAddress {
    PlatformP2PKHAddress::new([byte; 20])
}

fn funds(balance: u64, nonce: u32) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height: 0,
    }
}

fn funds_at(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

#[test]
fn build_entries_resolves_restored_address_outside_live_pool() {
    use dash_sdk::query_types::AddressInfo;

    // Present in the persisted bijection at index 3, but NOT in a live
    // derived address pool.
    let restored = p2pkh(0x11);
    let mut bimap: BiBTreeMap<AddressIndex, PlatformP2PKHAddress> = BiBTreeMap::new();
    bimap.insert(3, restored);

    // The top-up spent it; the proof attests post-spend balance 5,
    // nonce bumped to 4.
    let restored_addr = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        restored_addr,
        Some(AddressInfo {
            address: restored_addr,
            nonce: 4,
            balance: 5,
        }),
    );

    let entries = build_address_balance_entries(
        WALLET,
        |p2pkh| bimap.get_by_right(p2pkh).map(|&idx| (ACCOUNT, idx)),
        &address_infos,
        42,
    );

    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.address, restored);
    assert_eq!(e.account_index, ACCOUNT);
    assert_eq!(e.address_index, 3);
    assert_eq!(e.funds.balance, 5);
    assert_eq!(e.funds.nonce, 4);
}

#[test]
fn build_entries_drops_unresolved_and_zeroes_missing_info() {
    use dash_sdk::query_types::AddressInfo;

    let owned = p2pkh(0x01);
    let mut bimap: BiBTreeMap<AddressIndex, PlatformP2PKHAddress> = BiBTreeMap::new();
    bimap.insert(7, owned);

    let owned_addr = PlatformAddress::P2pkh([0x01; 20]);
    let external_addr = PlatformAddress::P2pkh([0xEE; 20]);
    let mut address_infos = AddressInfos::new();
    // Fully consumed input: drive elides the info.
    address_infos.insert(owned_addr, None);
    // External recipient: resolver won't know it.
    address_infos.insert(
        external_addr,
        Some(AddressInfo {
            address: external_addr,
            nonce: 0,
            balance: 5_000_000,
        }),
    );

    let entries = build_address_balance_entries(
        WALLET,
        |p2pkh| bimap.get_by_right(p2pkh).map(|&idx| (ACCOUNT, idx)),
        &address_infos,
        42,
    );

    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.address, owned);
    assert_eq!(e.address_index, 7);
    assert_eq!(e.funds.balance, 0);
    assert_eq!(e.funds.nonce, 0);
}

/// Build a provider whose committed `per_wallet` tracks a single
/// account on `wallet_id` with one funded address (index 0), backed
/// by the supplied wallet manager.
fn provider_tracking_address(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    addr: PlatformP2PKHAddress,
    f: AddressFunds,
) -> PlatformPaymentAddressProvider {
    let mut account_state = PerAccountPlatformAddressState::from_persisted(
        test_xpub(),
        BiBTreeMap::new(),
        BTreeMap::new(),
    );
    account_state.insert_persisted_entry(0, addr, f);

    let mut wallet_state = PerWalletPlatformAddressState::new();
    wallet_state.insert(ACCOUNT, account_state);

    let mut per_wallet = BTreeMap::new();
    per_wallet.insert(wallet_id, wallet_state);

    let mut pending = BiBTreeMap::new();
    pending.insert((wallet_id, ACCOUNT, 0u32), addr);

    PlatformPaymentAddressProvider {
        wallet_manager,
        per_wallet,
        per_wallet_in_sync: BTreeMap::new(),
        registration: None,
        pending,
        sync_height: 0,
        sync_timestamp: 0,
        last_known_recent_block: 0,
    }
}

/// Like [`provider_tracking_address`] but with an empty wallet
/// manager — `sync_finished` and `current_balances` only touch the
/// in-memory `per_wallet` / `per_wallet_in_sync` maps.
fn provider_with_one_funded_address(
    addr: PlatformP2PKHAddress,
    f: AddressFunds,
) -> PlatformPaymentAddressProvider {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    provider_tracking_address(wallet_manager, WALLET, addr, f)
}

/// Stage `addr` as absent in the in-sync scratch — the shape
/// `on_address_absent` produces (without the wallet-manager write,
/// which needs a registered managed account).
fn stage_absent(provider: &mut PlatformPaymentAddressProvider, addr: PlatformP2PKHAddress) {
    provider
        .per_wallet_in_sync
        .entry(WALLET)
        .or_default()
        .entry(ACCOUNT)
        .or_default()
        .absent
        .insert(addr);
}

/// Stage `addr` as found with `f` in the in-sync scratch — the shape
/// `on_address_found` produces (without the wallet-manager write).
fn stage_found(
    provider: &mut PlatformPaymentAddressProvider,
    addr: PlatformP2PKHAddress,
    f: AddressFunds,
) {
    provider
        .per_wallet_in_sync
        .entry(WALLET)
        .or_default()
        .entry(ACCOUNT)
        .or_default()
        .found
        .insert(addr, f);
}

#[tokio::test]
async fn sync_finished_keeps_fresher_pinned_committed_entry() {
    let addr = p2pkh(1);
    // Committed by the reconcile seam at the funding proof height.
    let mut provider = provider_with_one_funded_address(addr, funds_at(9_985_071_720, 0, 379_731));

    // A lagging pass stages the pre-funding absolute at an older pin.
    stage_found(&mut provider, addr, funds_at(0, 0, 379_728));
    provider.sync_finished().await;

    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed[0].2, funds_at(9_985_071_720, 0, 379_731));

    // A genuinely newer pass replaces it.
    stage_found(&mut provider, addr, funds_at(5, 1, 379_740));
    provider.sync_finished().await;
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed[0].2, funds_at(5, 1, 379_740));
}

#[tokio::test]
async fn sync_finished_removes_absent_from_committed_found() {
    let addr = p2pkh(1);
    let mut provider = provider_with_one_funded_address(addr, funds(294_627_247_940, 5));

    // Sanity: before the pass, the funded address is part of the seed.
    let before: Vec<_> = provider.current_balances().collect();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].1, addr);

    // Prove it absent and flush.
    stage_absent(&mut provider, addr);
    provider.sync_finished().await;

    // The committed `found` no longer contains it; the next-pass seed
    // is empty.
    let after: Vec<_> = provider.current_balances().collect();
    assert!(after.is_empty());

    let account_state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .unwrap();
    assert!(!account_state.found().contains_key(&addr));
    // The point-in-time absent set carries it for this pass.
    assert!(account_state.absent.contains(&addr));
}

#[tokio::test]
async fn sync_finished_keeps_found_drops_absent() {
    let kept = p2pkh(1);
    let dropped = p2pkh(2);
    let mut provider = provider_with_one_funded_address(kept, funds(100, 1));

    // Register a second address (index 1) as tracked + funded so it's
    // part of the committed seed alongside the one that goes absent.
    if let Some(account_state) = provider
        .per_wallet
        .get_mut(&WALLET)
        .and_then(|s| s.get_mut(&ACCOUNT))
    {
        account_state.insert_persisted_entry(1, dropped, funds(999, 3));
    }

    // Stage a fresh balance for `kept` via the found-scratch and mark
    // `dropped` absent.
    provider
        .per_wallet_in_sync
        .entry(WALLET)
        .or_default()
        .entry(ACCOUNT)
        .or_default()
        .found
        .insert(kept, funds(150, 2));
    stage_absent(&mut provider, dropped);

    provider.sync_finished().await;

    let account_state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .unwrap();
    // `kept` survives with its refreshed funds; `dropped` is gone.
    assert_eq!(account_state.found().get(&kept), Some(&funds(150, 2)));
    assert!(!account_state.found().contains_key(&dropped));
}

#[tokio::test]
async fn sync_finished_found_wins_over_absent_for_same_address() {
    let addr = p2pkh(1);
    let mut provider = provider_with_one_funded_address(addr, funds(100, 1));

    // Checkpoint proves it absent, catch-up re-finds it funded.
    stage_absent(&mut provider, addr);
    provider
        .per_wallet_in_sync
        .entry(WALLET)
        .or_default()
        .entry(ACCOUNT)
        .or_default()
        .found
        .insert(addr, funds(250, 2));

    provider.sync_finished().await;

    let account_state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .unwrap();
    assert_eq!(account_state.found().get(&addr), Some(&funds(250, 2)));
    assert!(!account_state.absent.contains(&addr));
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(250, 2));
}

#[tokio::test]
async fn prepare_for_sync_clears_stale_scratch() {
    let addr = p2pkh(1);
    let mut provider = provider_with_one_funded_address(addr, funds(100, 1));

    // Simulate a pass that staged an absent proof and then aborted
    // before `sync_finished`.
    stage_absent(&mut provider, addr);
    assert!(!provider.per_wallet_in_sync.is_empty());

    provider.prepare_for_sync().await.unwrap();
    assert!(provider.per_wallet_in_sync.is_empty());

    // The next successful pass with no absent proof keeps the
    // committed balance intact.
    provider.sync_finished().await;
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(100, 1));
}

#[tokio::test]
async fn on_address_absent_zeroes_managed_account_balance() {
    use key_wallet::bip32::{ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
    use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    let addr = p2pkh(1);
    let stale_balance = 294_627_247_940u64;

    // Real wallet manager with a registered wallet carrying a
    // platform payment managed account whose in-memory balance holds
    // the stale value.
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .unwrap();
    {
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        let pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        let platform_account =
            ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
        let account = info
            .core_wallet
            .platform_payment_managed_account_at_index_mut(ChildIndex::new_const(ACCOUNT))
            .unwrap();
        account.set_address_credit_balance(addr, stale_balance, None);
        assert_eq!(account.address_credit_balance(&addr), stale_balance);
    }
    let wallet_manager = Arc::new(RwLock::new(wm));

    let mut provider = provider_tracking_address(
        wallet_manager.clone(),
        wallet_id,
        addr,
        funds(stale_balance, 5),
    );

    provider
        .on_address_absent((wallet_id, ACCOUNT, 0), &addr)
        .await;

    // The absent proof is staged in the per-pass scratch...
    let staged = provider
        .per_wallet_in_sync
        .get(&wallet_id)
        .and_then(|s| s.get(&ACCOUNT))
        .unwrap();
    assert!(staged.absent.contains(&addr));

    // ...and the managed account's in-memory balance is zeroed.
    let wm = wallet_manager.read().await;
    let account = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .unwrap();
    assert_eq!(account.address_credit_balance(&addr), 0);
}

/// Records every changeset handed to `store`, so a test can assert what
/// the reconciliation actually persisted.
#[derive(Default)]
struct CapturingPersister {
    stored: std::sync::Mutex<Vec<crate::changeset::PlatformWalletChangeSet>>,
}

impl crate::changeset::PlatformWalletPersistence for CapturingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn load(
        &self,
    ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError> {
        Ok(crate::changeset::ClientStartState::default())
    }
}

/// Wallet wired to a capturing persister — the shared fixture for the
/// reconciliation-seam tests below. `reconcile_address_infos` only
/// touches provider / wallet_manager / persister; the rest mirrors the
/// short-circuit fixture.
async fn reconcile_seam_wallet(
    recorder: Arc<CapturingPersister>,
) -> (
    crate::wallet::platform_addresses::PlatformAddressWallet,
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
) {
    use crate::broadcaster::SpvBroadcaster;
    use crate::events::PlatformEventManager;
    use crate::spv::SpvRuntime;
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_addresses::PlatformAddressWallet;
    use tokio::sync::Notify;

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let wallet_manager = Arc::new(RwLock::new(WalletManager::new(sdk.network)));
    let persister = WalletPersister::new(WALLET, recorder);
    let event_manager = Arc::new(PlatformEventManager::new(Vec::new()));
    let spv = Arc::new(SpvRuntime::new(Arc::clone(&wallet_manager), event_manager));
    let broadcaster = Arc::new(SpvBroadcaster::new(spv));
    let asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&sdk),
        Arc::clone(&wallet_manager),
        WALLET,
        Arc::new(Notify::new()),
        broadcaster,
        persister.clone(),
    ));
    let wallet = PlatformAddressWallet::new_unbound(
        sdk,
        Arc::clone(&wallet_manager),
        WALLET,
        asset_locks,
        persister,
    );
    (wallet, wallet_manager)
}

#[tokio::test]
async fn reconcile_address_infos_persists_decremented_balance() {
    use dash_sdk::query_types::AddressInfo;

    let recorder = Arc::new(CapturingPersister::default());
    let (wallet, wallet_manager) = reconcile_seam_wallet(recorder.clone()).await;

    // The provider knows the spent address via its persisted bijection
    // (pre-spend balance 100).
    let addr = p2pkh(0x11);
    let provider =
        provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(100, 1));
    *wallet.provider.write().await = Some(provider);

    // The top-up spent it; the proof attests post-spend balance 5, nonce 4.
    let spent = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 4,
            balance: 5,
        }),
    );

    wallet
        .reconcile_address_infos(&address_infos, 42, "test top-up")
        .await;

    // The reconciliation must have PERSISTED the decremented entry — the
    // contract the original bug broke by discarding `address_infos`.
    // Scope the std mutex guard so it isn't held across the provider
    // read await below.
    {
        let stored = recorder.stored.lock().unwrap();
        let entry = stored
            .iter()
            .filter_map(|cs| cs.platform_addresses.as_ref())
            .flat_map(|pa| pa.addresses.iter())
            .find(|e| e.address == addr)
            .expect("a persisted platform-address entry for the spent address");
        assert_eq!(entry.account_index, ACCOUNT);
        assert_eq!(entry.funds.balance, 5);
        assert_eq!(entry.funds.nonce, 4);
    }

    // ...and the provider's committed `found` seed — the sync-diff
    // baseline and the seed `current_balances()` hands the SDK — must
    // agree with what was just applied, so reconciliation and the
    // background sync stop diverging.
    let guard = wallet.provider.read().await;
    let seed: Vec<_> = guard.as_ref().unwrap().current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds_at(5, 4, 42));
}

#[tokio::test]
async fn reconcile_pins_committed_credit_and_keeps_watermark() {
    use dash_sdk::query_types::AddressInfo;

    let recorder = Arc::new(CapturingPersister::default());
    let (wallet, wallet_manager) = reconcile_seam_wallet(recorder).await;

    // Mid-incremental-sync provider: non-zero watermark, pre-credit
    // seed balance 100 at nonce 1.
    let addr = p2pkh(0x11);
    let mut provider =
        provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(100, 1));
    provider.set_stored_sync_state(10, 20, 30);
    *wallet.provider.write().await = Some(provider);

    // A transition credited the address (delta on-chain); the proof
    // attests the post-credit ABSOLUTE balance 600. Output credits
    // leave the address nonce untouched, so it stays at 1.
    let credited = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        credited,
        Some(AddressInfo {
            address: credited,
            nonce: 1,
            balance: 600,
        }),
    );
    let cs = wallet
        .reconcile_address_infos(&address_infos, 42, "test credit")
        .await;
    assert_eq!(cs.addresses.len(), 1);
    assert_eq!(cs.addresses[0].funds, funds_at(600, 1, 42));

    let guard = wallet.provider.read().await;
    let provider = guard.as_ref().unwrap();
    assert_eq!(provider.last_sync_timestamp(), Some(20));
    assert_eq!(provider.last_sync_height(), 10);
    assert_eq!(provider.last_known_recent_block(), 30);
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds_at(600, 1, 42));
}

#[tokio::test]
async fn reconcile_keeps_watermark_on_input_only_drain() {
    use dash_sdk::query_types::AddressInfo;

    let recorder = Arc::new(CapturingPersister::default());
    let (wallet, wallet_manager) = reconcile_seam_wallet(recorder).await;

    let addr = p2pkh(0x11);
    let mut provider =
        provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(100, 1));
    provider.set_stored_sync_state(10, 20, 30);
    *wallet.provider.write().await = Some(provider);

    // A spend drained the address: absolute post-spend balance 5,
    // bumped input nonce 4. No credited outputs declared.
    let spent = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 4,
            balance: 5,
        }),
    );

    let cs = wallet
        .reconcile_address_infos(&address_infos, 42, "test drain")
        .await;
    assert_eq!(cs.addresses.len(), 1);

    let guard = wallet.provider.read().await;
    let provider = guard.as_ref().unwrap();
    assert_eq!(provider.last_sync_timestamp(), Some(20));
    assert_eq!(provider.last_sync_height(), 10);
    assert_eq!(provider.last_known_recent_block(), 30);
}

#[tokio::test]
async fn reconcile_skips_entry_identical_to_committed_seed() {
    use dash_sdk::query_types::AddressInfo;

    let recorder = Arc::new(CapturingPersister::default());
    let (wallet, wallet_manager) = reconcile_seam_wallet(recorder).await;

    // Seed already carries the post-credit state (600, nonce 1)
    // pinned at the same height this reconcile will use — the
    // background sync applied the credit before this reconcile ran.
    let addr = p2pkh(0x11);
    let mut provider = provider_tracking_address(
        Arc::clone(&wallet_manager),
        WALLET,
        addr,
        funds_at(600, 1, 42),
    );
    provider.set_stored_sync_state(10, 20, 30);
    *wallet.provider.write().await = Some(provider);

    let credited = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        credited,
        Some(AddressInfo {
            address: credited,
            nonce: 1,
            balance: 600,
        }),
    );
    let cs = wallet
        .reconcile_address_infos(&address_infos, 42, "test unchanged")
        .await;
    assert!(cs.addresses.is_empty());

    let guard = wallet.provider.read().await;
    let provider = guard.as_ref().unwrap();
    assert_eq!(provider.last_sync_timestamp(), Some(20));
}

#[test]
fn commit_reconciliation_drops_stale_nonce() {
    use dash_sdk::query_types::AddressInfo;

    let addr = p2pkh(0x11);
    // Committed seed already at nonce 5 (e.g. the 15s background sync
    // landed a fresher state while the proof was in flight).
    let mut provider = provider_with_one_funded_address(addr, funds(700, 5));

    let spent = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 3,
            balance: 100,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 0);

    assert_eq!(outcome.resolved, 1);
    assert_eq!(outcome.stale_skipped, 1);
    assert!(outcome.entries.is_empty());
    // The fresher committed funds survive.
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(700, 5));
}

#[test]
fn commit_reconciliation_index_conflict_still_emits_removal() {
    let owned = p2pkh(0x11);
    let conflicting = p2pkh(0x77);
    let mut provider = provider_with_one_funded_address(owned, funds(700, 3));
    {
        let state = provider
            .per_wallet
            .get_mut(&WALLET)
            .and_then(|s| s.get_mut(&ACCOUNT))
            .unwrap();
        // Pin `conflicting` at index 5 with a balance we must protect.
        state.insert_persisted_entry(5, conflicting, funds(200, 1));
        // Stale `found` row for the address that will be removed,
        // seeded at the SAME index 5 to force the conflict.
        state.found.insert(p2pkh(0x22), funds(999, 4));
    }

    // The removed address pool-resolves to index 5 — a DIFFERENT
    // address than the bijection holds there.
    let removed = p2pkh(0x22);
    let removed_addr = PlatformAddress::P2pkh([0x22; 20]);
    let mut pool_indexes = BTreeMap::new();
    pool_indexes.insert(removed, (ACCOUNT, 5u32));

    let mut address_infos = AddressInfos::new();
    // Fully-consumed input: Drive elides the info → removal entry.
    address_infos.insert(removed_addr, None);

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

    // The removal is emitted so the durable persister writes the zero.
    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].address, removed);
    assert_eq!(outcome.entries[0].funds, funds_at(0, 0, 42));

    let state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .unwrap();
    // In-memory `found` for the removed address is dropped.
    assert!(!state.found.contains_key(&removed));
    // The bijection is unchanged — pre-existing pairing survives.
    assert_eq!(
        state.addresses.get_by_left(&5u32).copied(),
        Some(conflicting)
    );
    assert!(state.addresses.get_by_right(&removed).is_none());
    // The protected address's balance is untouched.
    assert_eq!(state.found.get(&conflicting).copied(), Some(funds(200, 1)));
}

#[test]
fn commit_reconciliation_index_conflict_drops_credit() {
    use dash_sdk::query_types::AddressInfo;

    let owned = p2pkh(0x11);
    let conflicting = p2pkh(0x77);
    let mut provider = provider_with_one_funded_address(owned, funds(700, 3));
    {
        let state = provider
            .per_wallet
            .get_mut(&WALLET)
            .and_then(|s| s.get_mut(&ACCOUNT))
            .unwrap();
        state.insert_persisted_entry(5, conflicting, funds(200, 1));
    }

    // A credit for a fresh address that pool-resolves to the taken
    // index 5.
    let credited = p2pkh(0x33);
    let credited_addr = PlatformAddress::P2pkh([0x33; 20]);
    let mut pool_indexes = BTreeMap::new();
    pool_indexes.insert(credited, (ACCOUNT, 5u32));

    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        credited_addr,
        Some(AddressInfo {
            address: credited_addr,
            nonce: 2,
            balance: 5_000,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

    assert!(outcome.entries.is_empty());
    let state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .unwrap();
    // `found` never gained the conflicting credit.
    assert!(!state.found.contains_key(&credited));
    // Bijection untouched: index 5 still → conflicting, and the
    // credited address was not inserted.
    assert_eq!(
        state.addresses.get_by_left(&5u32).copied(),
        Some(conflicting)
    );
    assert!(state.addresses.get_by_right(&credited).is_none());
    assert_eq!(state.found.get(&conflicting).copied(), Some(funds(200, 1)));
}

#[test]
fn insert_persisted_entry_removal_remnant_never_orphans_funded_pairing() {
    let funded = p2pkh(0x77);
    let remnant = p2pkh(0x22);
    const INDEX: AddressIndex = 5;

    for funded_first in [true, false] {
        let mut state = PerAccountPlatformAddressState::from_persisted(
            test_xpub(),
            BiBTreeMap::new(),
            BTreeMap::new(),
        );

        // Same two durable rows, opposite restore (fetch) order.
        if funded_first {
            state.insert_persisted_entry(INDEX, funded, funds(200, 3));
            state.insert_persisted_entry(INDEX, remnant, funds(0, 0));
        } else {
            state.insert_persisted_entry(INDEX, remnant, funds(0, 0));
            state.insert_persisted_entry(INDEX, funded, funds(200, 3));
        }

        // The funded pairing survives in the bijection...
        assert_eq!(
            state.addresses.get_by_left(&INDEX).copied(),
            Some(funded),
            "funded (index -> address) pairing must survive (funded_first={funded_first})"
        );
        // ...and the zero remnant never holds the slot it would have to
        // evict the funded pairing to take.
        assert!(
            state.addresses.get_by_right(&remnant).is_none(),
            "removal remnant must not hold a bijection slot (funded_first={funded_first})"
        );

        // What the engine actually reads back is the intersection of
        // `found` and the bijection — precisely `current_balances`. It
        // must be exactly the funded balance; the remnant's inert zero
        // `found` row is unpaired and therefore never yielded.
        let restored: Vec<_> = state
            .found
            .iter()
            .filter_map(|(addr, &f)| state.addresses.get_by_right(addr).map(|_| (*addr, f)))
            .collect();
        assert_eq!(
            restored,
            vec![(funded, funds(200, 3))],
            "only the funded balance may round-trip (funded_first={funded_first})"
        );
    }
}

#[test]
fn insert_persisted_entry_unfunded_derived_address_restores_normally() {
    let unfunded = p2pkh(0x22);
    let mut state = PerAccountPlatformAddressState::from_persisted(
        test_xpub(),
        BiBTreeMap::new(),
        BTreeMap::new(),
    );

    state.insert_persisted_entry(7, unfunded, funds(0, 0));

    assert_eq!(state.found.get(&unfunded).copied(), Some(funds(0, 0)));
    assert_eq!(state.addresses.get_by_left(&7u32).copied(), Some(unfunded));
}

#[test]
fn commit_reconciliation_drops_unchanged_entry() {
    use dash_sdk::query_types::AddressInfo;

    let addr = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(addr, funds(700, 5));

    let same = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        same,
        Some(AddressInfo {
            address: same,
            nonce: 5,
            balance: 700,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 0);

    assert_eq!(outcome.resolved, 1);
    assert_eq!(outcome.unchanged_skipped, 1);
    assert!(outcome.entries.is_empty());
}

#[test]
fn commit_reconciliation_commits_fresh_entry_to_found() {
    use dash_sdk::query_types::AddressInfo;

    let addr = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(addr, funds(700, 3));

    let spent = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 4,
            balance: 50,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 0);

    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].funds, funds(50, 4));
    assert_eq!(outcome.entries[0].address_index, 0);
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(50, 4));
}

#[test]
fn commit_reconciliation_zero_funds_removes_from_found() {
    let addr = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(addr, funds(700, 5));

    let consumed = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    // Drive elides the info for a fully consumed input.
    address_infos.insert(consumed, None);

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 42);

    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].funds, funds_at(0, 0, 42));
    assert!(provider.current_balances().next().is_none());
}

#[test]
fn commit_reconciliation_pool_fallback_skips_untracked_account() {
    use dash_sdk::query_types::AddressInfo;

    let known = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(known, funds(700, 3));

    // Live-pool address on an account (7) the provider has no state for.
    let untracked = p2pkh(0x33);
    let mut pool_indexes = BTreeMap::new();
    pool_indexes.insert(untracked, (7u32, 0u32));

    let untracked_addr = PlatformAddress::P2pkh([0x33; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        untracked_addr,
        Some(AddressInfo {
            address: untracked_addr,
            nonce: 0,
            balance: 9_999,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

    assert_eq!(outcome.resolved, 0);
    assert!(outcome.entries.is_empty());
}

#[test]
fn commit_reconciliation_mixed_own_and_external_recipients() {
    use dash_sdk::query_types::AddressInfo;

    // Alice's change address, tracked by the provider.
    let alice = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(alice, funds(700, 3));

    let alice_addr = PlatformAddress::P2pkh([0x11; 20]);
    // Bob: a third party. Not in the provider bijection, not in the
    // live pool — the wallet has never seen this address.
    let bob_addr = PlatformAddress::P2pkh([0xBB; 20]);

    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        alice_addr,
        Some(AddressInfo {
            address: alice_addr,
            nonce: 3,
            balance: 5_000,
        }),
    );
    address_infos.insert(
        bob_addr,
        Some(AddressInfo {
            address: bob_addr,
            nonce: 0,
            balance: 9_000,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 77);

    assert_eq!(outcome.resolved, 1);
    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].address, alice);
    assert_eq!(outcome.entries[0].funds, funds_at(5_000, 3, 77));

    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds_at(5_000, 3, 77));
}

#[test]
fn commit_reconciliation_later_pin_revises_balance_downward() {
    use dash_sdk::query_types::AddressInfo;

    let addr = p2pkh(0x11);
    // Poisoned pre-pin seed: 2X with "unknown provenance" (pin 0).
    let mut provider = provider_with_one_funded_address(addr, funds(19_970_143_440, 0));

    let credited = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        credited,
        Some(AddressInfo {
            address: credited,
            nonce: 0,
            balance: 9_985_071_720,
        }),
    );

    let outcome =
        provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 379_395);

    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.stale_skipped, 0);
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed[0].2, funds_at(9_985_071_720, 0, 379_395));
}

#[test]
fn commit_reconciliation_drops_stale_height() {
    use dash_sdk::query_types::AddressInfo;

    let addr = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(addr, funds_at(1_000, 0, 100));

    let credited = PlatformAddress::P2pkh([0x11; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        credited,
        Some(AddressInfo {
            address: credited,
            nonce: 0,
            balance: 600,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 50);

    assert_eq!(outcome.stale_skipped, 1);
    assert!(outcome.entries.is_empty());
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed[0].2, funds_at(1_000, 0, 100));
}

#[test]
fn commit_reconciliation_pool_fallback_extends_bijection() {
    use dash_sdk::query_types::AddressInfo;

    let known = p2pkh(0x11);
    let mut provider = provider_with_one_funded_address(known, funds(700, 3));

    // Fresh change address: NOT in the bijection, only in the live pool.
    let fresh = p2pkh(0x22);
    let mut pool_indexes = BTreeMap::new();
    pool_indexes.insert(fresh, (ACCOUNT, 9u32));

    let fresh_addr = PlatformAddress::P2pkh([0x22; 20]);
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        fresh_addr,
        Some(AddressInfo {
            address: fresh_addr,
            nonce: 0,
            balance: 1_234,
        }),
    );

    let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].address_index, 9);
    // The bijection gained the pair, so the committed funds are part
    // of the next sync's seed.
    let seed: Vec<_> = provider.current_balances().collect();
    let fresh_row = seed
        .iter()
        .find(|(_, a, _)| *a == fresh)
        .expect("fresh address must appear in the found seed");
    assert_eq!(fresh_row.0, (WALLET, ACCOUNT, 9));
    assert_eq!(fresh_row.2, funds_at(1_234, 0, 42));
}

#[tokio::test]
async fn reset_sync_state_clears_watermark_and_seed() {
    let addr = p2pkh(1);
    let mut provider = provider_with_one_funded_address(addr, funds(294_627_247_940, 5));

    // Simulate a wallet mid-incremental-sync: non-zero watermark and
    // a populated balance seed.
    provider.set_stored_sync_state(10, 20, 30);
    assert_eq!(provider.last_sync_height(), 10);
    assert_eq!(provider.last_sync_timestamp(), Some(20));
    assert_eq!(provider.last_known_recent_block(), 30);
    assert_eq!(provider.current_balances().count(), 1);

    provider.reset_sync_state();

    // Watermark fully zeroed → SDK drops back to full-scan mode
    // (`last_sync_timestamp() == None` is the full-scan trigger).
    assert_eq!(provider.last_sync_height(), 0);
    assert_eq!(provider.last_sync_timestamp(), None);
    assert_eq!(provider.last_known_recent_block(), 0);
    // Seed emptied → nothing re-seeds the next incremental pass.
    assert_eq!(provider.current_balances().count(), 0);
}
