use super::*;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::Network;
use key_wallet_manager::WalletManager;

const WALLET: WalletId = [3u8; 32];
const ACCOUNT: u32 = 0;

fn test_xpub() -> ExtendedPubKey {
    let seed = [42u8; 32];
    let xprv = ExtendedPrivKey::new_master(Network::Testnet, &seed).expect("master xprv");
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

/// Regression for the top-up reconciliation: a spent platform address
/// that exists only in the persisted index bijection (restored from
/// disk — not in any live derived pool) must still be resolved to its
/// derivation index and recorded with the proof's post-spend balance.
/// The original fix scanned only the live pool, so it left restored
/// rows stale, preserving the phantom Platform Balance the PR targets.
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

    assert_eq!(
        entries.len(),
        1,
        "a restored spent address must still be reconciled"
    );
    let e = &entries[0];
    assert_eq!(e.address, restored);
    assert_eq!(e.account_index, ACCOUNT);
    assert_eq!(
        e.address_index, 3,
        "index resolved from the persisted bijection, not the live pool"
    );
    assert_eq!(
        e.funds.balance, 5,
        "records the proof's post-spend balance, not a stale value"
    );
    assert_eq!(e.funds.nonce, 4, "records the bumped nonce");
}

/// `transfer_address_funds` returns address info for the full
/// `inputs ∪ outputs` set, including external recipients the wallet
/// does not own. The builder must keep entries only for addresses the
/// resolver recognises — persisting a recipient under a fabricated
/// derivation index would poison the account's address map on restore.
/// Missing per-address info maps to zero funds (the post-transition
/// state for a fully consumed input elided from the proved set).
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

    assert_eq!(entries.len(), 1, "external recipient must be filtered out");
    let e = &entries[0];
    assert_eq!(e.address, owned);
    assert_eq!(e.address_index, 7);
    assert_eq!(e.funds.balance, 0, "missing info means removed from state");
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

/// `sync_finished`'s scratch merge applies height-pin freshness: a
/// pass that ran against a lagging node stages a stale-but-valid
/// absolute (older pin) for a row a fresher reconcile committed —
/// the committed entry must survive, mirroring the persist diff's
/// guard so memory and disk agree. A same-or-newer pin still lands.
#[tokio::test]
async fn sync_finished_keeps_fresher_pinned_committed_entry() {
    let addr = p2pkh(1);
    // Committed by the reconcile seam at the funding proof height.
    let mut provider = provider_with_one_funded_address(addr, funds_at(9_985_071_720, 0, 379_731));

    // A lagging pass stages the pre-funding absolute at an older pin.
    stage_found(&mut provider, addr, funds_at(0, 0, 379_728));
    provider.sync_finished().await;

    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(
        seed[0].2,
        funds_at(9_985_071_720, 0, 379_731),
        "a stale-pinned scratch entry must not clobber a fresher \
             committed row"
    );

    // A genuinely newer pass replaces it.
    stage_found(&mut provider, addr, funds_at(5, 1, 379_740));
    provider.sync_finished().await;
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed[0].2, funds_at(5, 1, 379_740));
}

/// `sync_finished` must drop an address proven absent this pass from
/// the committed `found` map so it stops seeding the next pass and
/// `current_balances()` no longer yields it. This is what keeps a stale
/// balance from surviving a chain reset.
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
    assert!(
        after.is_empty(),
        "absent address must be removed from current_balances seed"
    );

    let account_state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .expect("account state present");
    assert!(
        !account_state.found().contains_key(&addr),
        "absent address must be removed from committed found map"
    );
    // The point-in-time absent set carries it for this pass.
    assert!(account_state.absent.contains(&addr));
}

/// A found address in the same pass survives; only the absent one is
/// dropped. Found and absent are disjoint per pass — this pins that
/// the removal doesn't clobber unrelated funded entries.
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
        .expect("account state present");
    // `kept` survives with its refreshed funds; `dropped` is gone.
    assert_eq!(account_state.found().get(&kept), Some(&funds(150, 2)));
    assert!(!account_state.found().contains_key(&dropped));
}

/// An address can land in BOTH per-pass sets: proven absent at the
/// full-scan checkpoint, then re-found by incremental catch-up. The
/// find reflects the chain tip, so it must win — the committed
/// `found` keeps the fresh funds and the committed `absent` must not
/// list the address.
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
        .expect("account state present");
    assert_eq!(
        account_state.found().get(&addr),
        Some(&funds(250, 2)),
        "catch-up find must survive the checkpoint absent proof"
    );
    assert!(
        !account_state.absent.contains(&addr),
        "an address found at tip must not be committed as absent"
    );
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(250, 2));
}

/// Scratch staged by an aborted pass (the SDK only calls
/// `sync_finished` on success) must not leak into the next pass —
/// `prepare_for_sync` clears it. Without the clear, a stale staged
/// absent would remove a committed balance the new pass never
/// re-proved absent.
#[tokio::test]
async fn prepare_for_sync_clears_stale_scratch() {
    let addr = p2pkh(1);
    let mut provider = provider_with_one_funded_address(addr, funds(100, 1));

    // Simulate a pass that staged an absent proof and then aborted
    // before `sync_finished`.
    stage_absent(&mut provider, addr);
    assert!(!provider.per_wallet_in_sync.is_empty());

    provider.prepare_for_sync().await.expect("prepare");
    assert!(
        provider.per_wallet_in_sync.is_empty(),
        "aborted-pass scratch must be dropped before a new pass"
    );

    // The next successful pass with no absent proof keeps the
    // committed balance intact.
    provider.sync_finished().await;
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(100, 1));
}

/// End-to-end `on_address_absent` against a real wallet manager: the
/// managed platform account's in-memory credit balance must be
/// zeroed, since that map is what spend paths (identity-creation
/// funding enumeration) read.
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
        .expect("create wallet");
    {
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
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
            .expect("platform payment account");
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
        .expect("scratch staged");
    assert!(staged.absent.contains(&addr));

    // ...and the managed account's in-memory balance is zeroed.
    let wm = wallet_manager.read().await;
    let account = wm
        .get_wallet_info(&wallet_id)
        .expect("wallet info")
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("platform payment account");
    assert_eq!(
        account.address_credit_balance(&addr),
        0,
        "on_address_absent must zero the in-memory managed-account balance"
    );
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
        self.stored.lock().expect("persister mutex").push(changeset);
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

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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

/// Integration regression for the reconciliation *contract* — not
/// just the pure entry builder. `reconcile_address_infos` must build
/// AND **persist** a `PlatformAddressChangeSet` carrying the proof's
/// post-spend balance for a spent address resolved via the provider's
/// persisted state. The reported bug was the *missing persist* (the SDK's
/// `address_infos` were discarded), so this pins that `store` actually
/// fires with the decremented entry — a helper-only test would still pass
/// if `reconcile_address_infos` stopped persisting.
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
        let stored = recorder.stored.lock().expect("persister mutex");
        let entry = stored
            .iter()
            .filter_map(|cs| cs.platform_addresses.as_ref())
            .flat_map(|pa| pa.addresses.iter())
            .find(|e| e.address == addr)
            .expect("a persisted platform-address entry for the spent address");
        assert_eq!(entry.account_index, ACCOUNT);
        assert_eq!(
            entry.funds.balance, 5,
            "persists the proof's post-spend balance, not the stale pre-spend value"
        );
        assert_eq!(entry.funds.nonce, 4, "persists the bumped nonce");
    }

    // ...and the provider's committed `found` seed — the sync-diff
    // baseline and the seed `current_balances()` hands the SDK — must
    // agree with what was just applied, so reconciliation and the
    // background sync stop diverging.
    let guard = wallet.provider.read().await;
    let seed: Vec<_> = guard
        .as_ref()
        .expect("provider present")
        .current_balances()
        .collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(
        seed[0].2,
        funds_at(5, 4, 42),
        "committed found seed must carry the reconciled funds pinned \
             at the proof height"
    );
}

/// ADDR-09, credit side: a committed credit is pinned at the proof
/// height (`AddressFunds::as_of_height`), which is what stops the
/// sync's delta replay from re-applying the on-chain `AddToCredits`
/// on top of the just-committed absolute — so the seam does not
/// need to invalidate the incremental watermark (a forced full
/// rescan could not protect the rescan itself from the same
/// replay). The fast incremental cadence is preserved for every
/// flow.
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
    assert_eq!(cs.addresses.len(), 1, "the credit must be committed");
    assert_eq!(
        cs.addresses[0].funds,
        funds_at(600, 1, 42),
        "the persisted entry must carry the proof-height pin — the \
             sync's replay gate reads it to drop the on-chain credit delta"
    );

    let guard = wallet.provider.read().await;
    let provider = guard.as_ref().expect("provider present");
    assert_eq!(
        provider.last_sync_timestamp(),
        Some(20),
        "a committed credit must keep the incremental watermark — the \
             pin, not a forced full rescan, is what prevents the ADDR-09 \
             double-count"
    );
    assert_eq!(provider.last_sync_height(), 10);
    assert_eq!(provider.last_known_recent_block(), 30);
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(
        seed[0].2,
        funds_at(600, 1, 42),
        "the committed found seed must carry the pinned funds"
    );
}

/// Drain side: an input-only reconciliation (e.g. an
/// external-recipient transfer or a withdrawal) keeps the incremental
/// watermark, exactly as before the pin existed. Inputs are recorded
/// on-chain as absolute `SetBalanceToAddress` ops; the pin makes them
/// (and any future change output) replay-safe without touching the
/// sync cadence.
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
    assert_eq!(cs.addresses.len(), 1, "the drain must be committed");

    let guard = wallet.provider.read().await;
    let provider = guard.as_ref().expect("provider present");
    assert_eq!(
        provider.last_sync_timestamp(),
        Some(20),
        "input-only reconciliation must keep the incremental watermark"
    );
    assert_eq!(provider.last_sync_height(), 10);
    assert_eq!(provider.last_known_recent_block(), 30);
}

/// No-op skip: a proof entry identical to the committed seed —
/// including the pin — is dropped (`unchanged_skipped`) instead of
/// re-committed, avoiding persister churn when a background sync
/// already applied this credit at the same height.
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
    assert!(
        cs.addresses.is_empty(),
        "unchanged entry must be skipped, not re-committed"
    );

    let guard = wallet.provider.read().await;
    let provider = guard.as_ref().expect("provider present");
    assert_eq!(
        provider.last_sync_timestamp(),
        Some(20),
        "a no-op reconcile must leave the sync watermark untouched"
    );
}

/// Freshness guard: an entry whose nonce is below the committed seed's
/// (a background sync — or a later transition — already committed
/// fresher state) must be dropped, not applied over the fresher value.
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
    assert!(
        outcome.entries.is_empty(),
        "stale entry must not be applied"
    );
    // The fresher committed funds survive.
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1);
    assert_eq!(seed[0].2, funds(700, 5));
}

/// A zero-funds removal that pool-resolves to an `address_index`
/// already paired to a DIFFERENT address in the bijection must still
/// zero the in-memory `found` row AND be emitted downstream —
/// otherwise a durable persister row for the removed address would
/// resurrect after restart. The bijection stays untouched so the
/// pre-existing `(index -> other addr)` pairing isn't evicted.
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
            .expect("account state present");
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
    assert_eq!(outcome.entries.len(), 1, "removal survives the guard");
    assert_eq!(outcome.entries[0].address, removed);
    assert_eq!(outcome.entries[0].funds, funds_at(0, 0, 42));

    let state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .expect("account state present");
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

/// A CREDIT (non-zero funds) that pool-resolves to an already-taken
/// derivation index must be dropped outright: neither applied to
/// `found` nor emitted, and the bijection untouched. Committing it
/// would either evict the existing pairing or persist a seed
/// `current_balances` can't round-trip.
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
            .expect("account state present");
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

    assert!(
        outcome.entries.is_empty(),
        "a credit under a conflicting index is dropped, not emitted"
    );
    let state = provider
        .per_wallet
        .get(&WALLET)
        .and_then(|s| s.get(&ACCOUNT))
        .expect("account state present");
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

/// Restore-side guard for the index-conflicting removal. The write
/// side is [`commit_reconciliation`](PlatformPaymentAddressProvider::commit_reconciliation):
/// when a reconcile removal pool-resolves to an index already owned by
/// a different, funded address it leaves the in-memory bijection
/// untouched but still emits the zero so the balance can't resurrect —
/// which persists a zeroed row that can collide with the funded row on
/// disk. A durable store can therefore hold a funded row and a zeroed
/// *removal remnant* that both claim the same derivation index. On
/// restart the rows load in arbitrary fetch order and seed the account
/// bijection one at a time; a naive `BiBTreeMap::insert` would let the
/// zero remnant evict the funded `(index -> address)` pairing,
/// orphaning its balance from `current_balances` for one of the two
/// orders. `insert_persisted_entry` must land on the same correct state
/// in BOTH orders: the funded pairing survives, so the balance the
/// engine reads back (the intersection of `found` and the bijection,
/// i.e. what `current_balances` yields) is exactly the funded one — the
/// remnant's inert zero `found` row is never paired, so it can't be
/// yielded.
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

/// A zero-balance/zero-nonce row is indistinguishable from a legitimate
/// freshly-derived, never-funded address (both are `{0, 0}`). With a
/// free index it must restore *normally* — into both `found` and the
/// bijection — so the guard against index-conflicting removals never
/// swallows a real unfunded address. (The `platform-wallet-storage`
/// SQLite reconstruction test pins the same expectation end to end.)
#[test]
fn insert_persisted_entry_unfunded_derived_address_restores_normally() {
    let unfunded = p2pkh(0x22);
    let mut state = PerAccountPlatformAddressState::from_persisted(
        test_xpub(),
        BiBTreeMap::new(),
        BTreeMap::new(),
    );

    state.insert_persisted_entry(7, unfunded, funds(0, 0));

    assert_eq!(
        state.found.get(&unfunded).copied(),
        Some(funds(0, 0)),
        "a never-funded derived address must still seed found (balance 0)"
    );
    assert_eq!(
        state.addresses.get_by_left(&7u32).copied(),
        Some(unfunded),
        "a free-slot row extends the bijection normally"
    );
}

/// An entry identical to the committed seed is a no-op and is dropped
/// to avoid persister churn.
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

/// A fresh entry (nonce at or above the seed's) is applied and
/// committed to `found`, replacing the older funds.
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

/// Zero funds (balance 0, nonce 0) means the address was removed from
/// Platform state (fully consumed input). Pinned at a height above the
/// committed seed's, the removal wins by height authority (nonces
/// cannot order a "gone" state) and drops the address from the
/// committed `found` seed, mirroring the sync's absent handling.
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
    assert!(
        provider.current_balances().next().is_none(),
        "consumed address must be dropped from the found seed"
    );
}

/// The live-pool fallback must NOT resolve addresses belonging to an
/// account the provider doesn't track: there is no per-account state
/// to commit the funds into, so emitting the entry would violate the
/// contract that every emitted entry is committed to the `found` seed
/// (the applied balance would silently diverge from the sync-diff
/// baseline).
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

    assert_eq!(
        outcome.resolved, 0,
        "an untracked account's pool address must stay unresolved"
    );
    assert!(outcome.entries.is_empty());
}

/// External-recipient asset-lock funding (Alice pays Bob): the
/// proof carries BOTH Bob's third-party output and Alice's own
/// remainder/change output. Reconciliation must credit Alice's
/// address and quietly ignore Bob's — the partial resolve is the
/// normal, expected outcome, not an error.
///
/// This is the provider-level half of the guarantee that
/// `fund_from_asset_lock_external` needs no persistence changes:
/// `resolved > 0`, so
/// `reconcile_address_infos_with_persistence` takes its normal
/// apply-and-persist path (and therefore reports `persisted =
/// true`, which is what gates `consume_asset_lock`), while the
/// stranger's address never enters the committed seed.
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

    assert_eq!(
        outcome.resolved, 1,
        "exactly the sender-owned remainder output must resolve"
    );
    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].address, alice);
    assert_eq!(outcome.entries[0].funds, funds_at(5_000, 3, 77));

    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(seed.len(), 1, "the third party must not enter the seed");
    assert_eq!(seed[0].2, funds_at(5_000, 3, 77));
}

/// Height authority: an absolute pinned at a LATER height is
/// authoritative even when it revises the balance DOWNWARD — this is
/// the ADDR-09 healing property. A poisoned legacy row (e.g. a
/// double-counted balance persisted before the pin existed, pin 0)
/// must yield to a proof-attested absolute at any real height.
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

    assert_eq!(outcome.entries.len(), 1, "the downward revision commits");
    assert_eq!(outcome.stale_skipped, 0);
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(
        seed[0].2,
        funds_at(9_985_071_720, 0, 379_395),
        "the later-pinned single-counted absolute replaces the 2x row"
    );
}

/// Height authority, stale side: an absolute pinned BELOW the
/// committed seed's pin is stale — a sync pass or later transition
/// already committed state attested at a later block — and must be
/// dropped even though its nonce is not below the seed's (nonces
/// cannot order receive-only states across blocks).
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

    assert_eq!(outcome.stale_skipped, 1, "older-pinned absolute is stale");
    assert!(outcome.entries.is_empty());
    let seed: Vec<_> = provider.current_balances().collect();
    assert_eq!(
        seed[0].2,
        funds_at(1_000, 0, 100),
        "the fresher committed funds survive"
    );
}

/// An address missing from the provider bijection (derived since the
/// last sync, e.g. a fresh change address) resolves through the
/// live-pool fallback, and the pair is merged into the bijection so
/// `current_balances` can yield its committed funds.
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
    assert_eq!(
        outcome.entries[0].address_index, 9,
        "index resolved from the live-pool fallback"
    );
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

/// `reset_sync_state` must zero the incremental watermark AND drop
/// the cached `found` seed, so the next pass is a full rescan rather
/// than an incremental catch-up. This is the core of the platform
/// "Clear" fix — without the seed drop, a non-empty `found` would
/// re-seed the balances the next incremental round, and a non-zero
/// `sync_timestamp` would keep the SDK out of full-scan mode.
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
    assert_eq!(
        provider.current_balances().count(),
        0,
        "reset must drop the cached `found` seed"
    );
}
