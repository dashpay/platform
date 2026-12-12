//! Integration tests for `P2pqkh` addresses on a registered `PlatformWallet`.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressRecord, P2PQKH_GAP_LIMIT};
use super::derivation::{P2pqkhAddressBranch, P2pqkhAddressSlot, DEFAULT_P2PQKH_KEY_TYPE};
use crate::changeset::{
    ClientStartState, Merge, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
    PlatformAddressChangeSet, PlatformAddressSyncStartState, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::PlatformEventHandler;
use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
use crate::test_support::persisters::RecordingPersister;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_addresses::test_harness::{
    funds_at, register_mnemonic_wallet, single_info, test_seed,
};
use crate::wallet::platform_addresses::AddressFunds;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

const FIRST_ADDRESS: &str = "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45";

fn branch() -> P2pqkhAddressBranch {
    P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE)
}

fn p2pqkh_persister() -> RecordingPersister {
    RecordingPersister::new().attesting(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
}

fn accepted_count(persister: &RecordingPersister, wallet_id: WalletId) -> usize {
    persister.committed(&wallet_id).len() + persister.buffered(&wallet_id).len()
}

fn stored_p2pqkh(
    persister: &RecordingPersister,
    wallet_id: WalletId,
    skip: usize,
) -> Vec<P2pqkhAddressEntry> {
    persister
        .committed(&wallet_id)
        .into_iter()
        .chain(persister.buffered(&wallet_id))
        .skip(skip)
        .filter_map(|cs| cs.platform_addresses)
        .flat_map(|pa| pa.p2pqkh_addresses)
        .collect()
}

fn stored_book(stored: &[P2pqkhAddressEntry]) -> P2pqkhAddressBook {
    let mut book = P2pqkhAddressBook::default();
    for entry in stored {
        book.restore(entry.slot, entry.hash, entry.funds, entry.used);
    }
    book
}

async fn wallet_with_sdk(sdk: dash_sdk::Sdk) -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    let p = Arc::new(p2pqkh_persister());
    let (_, w) = register_mnemonic_wallet(sdk, Arc::clone(&p)).await;
    (w, p)
}

async fn registered_wallet() -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    wallet_with_sdk(mock_testnet_sdk()).await
}

async fn sdk_answering(
    addrs: &[PlatformAddress],
    answer: AddressInfos,
    height: u64,
) -> dash_sdk::Sdk {
    let mut sdk = mock_testnet_sdk();
    let mut mock = sdk.mock();
    mock.set_response_height(height);
    let keys: BTreeSet<_> = addrs.iter().copied().collect();
    mock.expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(keys, Some(answer))
        .await
        .expect("expect_fetch_many");
    drop(mock);
    sdk
}

fn p2pqkh_entry(
    wallet_id: WalletId,
    slot: P2pqkhAddressSlot,
    hash: [u8; 32],
    funds: Option<AddressFunds>,
    used: bool,
) -> P2pqkhAddressEntry {
    P2pqkhAddressEntry {
        wallet_id,
        slot,
        hash,
        funds,
        used,
    }
}

async fn restore_book(w: &PlatformWallet, p2pqkh: P2pqkhAddressBook) {
    let start = PlatformAddressSyncStartState {
        p2pqkh,
        ..Default::default()
    };
    w.platform()
        .initialize_from_persisted(start)
        .await
        .expect("restore");
}

struct ResettingPersister {
    inner: RecordingPersister,
    log: Mutex<Vec<&'static str>>,
    refusing_resets: AtomicBool,
}

impl ResettingPersister {
    fn new() -> Self {
        Self {
            inner: p2pqkh_persister(),
            log: Mutex::default(),
            refusing_resets: AtomicBool::new(false),
        }
    }

    fn log(&self) -> Vec<&'static str> {
        lock_unpoisoned(&self.log).clone()
    }
}

impl PlatformWalletPersistence for ResettingPersister {
    fn store(&self, wid: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        if cs.platform_addresses.is_some() {
            lock_unpoisoned(&self.log).push("write");
        }
        self.inner.store(wid, cs)
    }

    fn flush(&self, wid: WalletId) -> Result<(), PersistenceError> {
        self.inner.flush(wid)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.inner.persistence_capabilities()
    }

    fn reset_platform_address_state(&self, _wid: WalletId) -> Result<(), PersistenceError> {
        if self.refusing_resets.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                std::io::Error::other("the store refuses the reset"),
            ));
        }
        lock_unpoisoned(&self.log).push("reset");
        Ok(())
    }
}

async fn rec(
    w: &PlatformWallet,
    addr: PlatformAddress,
    bal: u64,
    nonce: u32,
    h: u64,
) -> (PlatformAddressChangeSet, bool) {
    let info = single_info(addr, bal, nonce);
    w.platform()
        .reconcile_address_infos_with_persistence(&info, h, "t")
        .await
}

async fn derive_kt(
    w: &PlatformWallet,
    kt: KeyType,
) -> Result<Vec<P2pqkhAddressRecord>, PlatformWalletError> {
    w.platform().derive_p2pqkh_addresses(&test_seed(), kt).await
}

async fn funded_wallet_on<P: PlatformWalletPersistence + 'static>(
    persister: Arc<P>,
) -> (Arc<PlatformWallet>, Arc<P>) {
    let (_, w) = register_mnemonic_wallet(mock_testnet_sdk(), Arc::clone(&persister)).await;
    let p = w.platform();
    let addr = p.p2pqkh_addresses()[0].address();
    rec(&w, addr, 10, 0, 500).await;
    p.restore_sync_state(500, 1_700_000_000, 490).await;
    assert_eq!(p.p2pqkh_balance().proven, 10);
    assert_eq!(p.sync_watermark().await, Some(490));
    (w, persister)
}

#[tokio::test]
async fn should_hold_and_store_initial_addresses_and_reject_unsupported_backends() {
    let (wallet, persister) = registered_wallet().await;
    let p = wallet.platform();
    let (seedless, accounts) = {
        let wm = wallet.wallet_manager().read().await;
        let core = wm.get_wallet(&wallet.wallet_id()).expect("wallet");
        let n = core.accounts.platform_payment_accounts.len();
        (core.wallet_seed_bytes().is_none(), n)
    };
    assert!(seedless && accounts > 0);
    let addrs = p.p2pqkh_addresses();
    assert_eq!(addrs.len(), accounts * P2PQKH_GAP_LIMIT as usize);
    assert_eq!(addrs[0].slot, branch().slot(0));
    assert_eq!(hex::encode(addrs[0].hash), FIRST_ADDRESS);
    assert!(addrs.iter().all(|r| r.funds.is_none()));

    let recv = p
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .expect("r");
    assert!(recv == addrs[0].address() && p.holds_p2pqkh_address(&recv));
    assert_eq!(
        p.p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("n"),
        0
    );
    let stored = stored_p2pqkh(&persister, wallet.wallet_id(), 0);
    assert_eq!(stored.len(), addrs.len());
    assert!(stored
        .iter()
        .all(|e| e.wallet_id == wallet.wallet_id() && e.funds.is_none()));

    // Backend without PLATFORM_P2PQKH_ADDRESSES holds nothing and rejects derivation/replay/restore.
    let no_cap = Arc::new(RecordingPersister::new());
    let (_, w2) = register_mnemonic_wallet(mock_testnet_sdk(), Arc::clone(&no_cap)).await;
    let p2 = w2.platform();
    assert!(
        p2.p2pqkh_addresses().is_empty() && stored_p2pqkh(&no_cap, w2.wallet_id(), 0).is_empty()
    );
    let kt = DEFAULT_P2PQKH_KEY_TYPE;
    assert!(matches!(
        p2.p2pqkh_receive_address(0, kt),
        Err(PlatformWalletError::AddressNotFound(_))
    ));
    assert!(matches!(
        derive_kt(&w2, kt).await,
        Err(PlatformWalletError::Persistence(_))
    ));
    assert!(matches!(
        p2.p2pqkh_addresses_to_derive(kt).await,
        Err(PlatformWalletError::Persistence(_))
    ));
    let entry = p2pqkh_entry(w2.wallet_id(), branch().slot(0), [0x61; 32], None, false);
    w2.apply(
        PlatformAddressChangeSet {
            p2pqkh_addresses: vec![entry],
            ..Default::default()
        }
        .into(),
    )
    .await
    .expect("applies");
    let mut b = P2pqkhAddressBook::default();
    assert!(b.restore(branch().slot(0), [0x61; 32], None, false));
    restore_book(&w2, b).await;
    assert!(p2.p2pqkh_addresses().is_empty());
}

#[tokio::test]
async fn should_validate_seed_key_type_and_account_for_derivation_and_signer() {
    let (wallet, persister) = registered_wallet().await;
    let p = wallet.platform();
    let before = p.p2pqkh_addresses();
    let skip = accepted_count(&persister, wallet.wallet_id());

    let mut other = *test_seed();
    other[0] ^= 1;
    for kt in [DEFAULT_P2PQKH_KEY_TYPE, KeyType::SLH_DSA_SHA2_128S] {
        let err = p.derive_p2pqkh_addresses(&other, kt).await;
        assert!(matches!(err, Err(PlatformWalletError::SeedMismatch { .. })));
    }
    assert!(matches!(
        p.p2pqkh_signer(&other).await,
        Err(PlatformWalletError::SeedMismatch { .. })
    ));
    assert!(matches!(
        derive_kt(&wallet, KeyType::ECDSA_SECP256K1).await,
        Err(PlatformWalletError::KeyDerivation(_))
    ));
    assert_eq!(p.p2pqkh_addresses(), before);
    assert!(stored_p2pqkh(&persister, wallet.wallet_id(), skip).is_empty());

    let signer = p.p2pqkh_signer(&test_seed()).await.expect("signer");
    for rec in [before[0], before[19]] {
        let addr = rec.address();
        assert!(signer.can_sign_with(&addr));
        let witness = signer
            .sign_create_witness(&addr, b"data")
            .await
            .expect("sign");
        addr.verify_bytes_against_witness(&witness, None, b"data", PlatformVersion::latest())
            .expect("verifies");
    }
    assert!(!signer.can_sign_with(&PlatformAddress::P2pqkh([9; 32])));

    // Wallet without a platform payment account refuses any seed.
    let mgr = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet_sdk()),
        Arc::new(p2pqkh_persister()),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    ));
    let opts = WalletAccountCreationOptions::BIP44AccountsOnly([ChildIndex::ZERO].into());
    let no_pp = mgr
        .create_wallet_from_seed_bytes(Network::Testnet, &test_seed(), opts, Some(0))
        .await
        .expect("register");
    for seed in [*test_seed(), other] {
        assert!(matches!(
            no_pp.platform().p2pqkh_signer(&seed).await,
            Err(PlatformWalletError::AccountNotFound(_))
        ));
        let res = no_pp
            .platform()
            .derive_p2pqkh_addresses(&seed, DEFAULT_P2PQKH_KEY_TYPE)
            .await;
        assert!(matches!(res, Err(PlatformWalletError::AccountNotFound(_))));
    }
}

#[tokio::test]
async fn should_reconcile_derive_gap_and_add_new_key_type_branch() {
    let (wallet, persister) = registered_wallet().await;
    let p = wallet.platform();
    let addrs = p.p2pqkh_addresses();
    let wid = wallet.wallet_id();
    let mut skip = accepted_count(&persister, wid);

    let credited = addrs[3];
    let (cs, _) = rec(&wallet, credited.address(), 50_000, 0, 100).await;
    let proven = funds_at(50_000, 0, 100);
    assert_eq!(cs.p2pqkh_addresses.len(), 1);
    assert_eq!(cs.p2pqkh_addresses[0].funds, Some(proven));
    assert_eq!(stored_p2pqkh(&persister, wid, skip), cs.p2pqkh_addresses);
    skip = accepted_count(&persister, wid);
    assert_eq!(p.p2pqkh_balance().proven, 50_000);
    assert_eq!(p.total_credits().await, 50_000);

    for (addr, amt, h) in [
        (credited.address(), 1, 90),
        (PlatformAddress::P2pqkh([9; 32]), 7, 101),
    ] {
        assert!(rec(&wallet, addr, amt, 0, h)
            .await
            .0
            .p2pqkh_addresses
            .is_empty());
    }
    assert!(stored_p2pqkh(&persister, wid, skip).is_empty());

    assert_eq!(
        p.p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("n"),
        4
    );
    let derived = derive_kt(&wallet, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("d");
    let idxs: Vec<_> = derived.iter().map(|r| r.slot.address_index).collect();
    assert_eq!(idxs, vec![20, 21, 22, 23]);
    assert_eq!(stored_p2pqkh(&persister, wid, skip).len(), 4);
    skip = accepted_count(&persister, wid);
    assert!(derive_kt(&wallet, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("id")
        .is_empty());
    assert!(stored_p2pqkh(&persister, wid, skip).is_empty());

    let slh = KeyType::SLH_DSA_SHA2_128S;
    assert!(matches!(
        p.p2pqkh_receive_address(0, slh),
        Err(PlatformWalletError::AddressNotFound(_))
    ));
    assert!(!derive_kt(&wallet, slh).await.expect("slh").is_empty());
    assert_ne!(
        p.p2pqkh_receive_address(0, slh).expect("slh"),
        p.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .expect("ml")
    );
}

#[tokio::test]
async fn should_restore_replay_and_gate_derivation_on_durable_storage() {
    let (wallet, _persister) = registered_wallet().await;
    let p = wallet.platform();
    let addrs = p.p2pqkh_addresses();
    let proven = funds_at(9_000, 1, 77);

    let mut stored = P2pqkhAddressBook::default();
    assert!(stored.restore(addrs[2].slot, addrs[2].hash, Some(proven), true));
    assert!(stored.restore(addrs[5].slot, [0xEE; 32], Some(proven), true));
    restore_book(&wallet, stored).await;
    assert_eq!(p.p2pqkh_addresses()[2].funds, Some(proven));
    assert_eq!(p.p2pqkh_addresses()[5].hash, addrs[5].hash);

    rec(&wallet, addrs[2].address(), 0, 2, 90).await;
    let mut stale = P2pqkhAddressBook::default();
    assert!(stale.restore(addrs[2].slot, addrs[2].hash, Some(proven), true));
    restore_book(&wallet, stale).await;
    assert_eq!(p.p2pqkh_addresses()[2].funds, Some(funds_at(0, 2, 90)));

    let wid = wallet.wallet_id();
    let slh_b = P2pqkhAddressBranch::new(0, KeyType::SLH_DSA_SHA2_128S);
    let entries = vec![
        p2pqkh_entry(
            wid,
            addrs[1].slot,
            addrs[1].hash,
            Some(funds_at(1_234, 0, 60)),
            true,
        ),
        p2pqkh_entry(wid, slh_b.slot(0), [0x51; 32], None, false),
        p2pqkh_entry([0xEE; 32], slh_b.slot(1), [0x52; 32], None, false),
        p2pqkh_entry(wid, addrs[0].slot, [0x53; 32], Some(proven), true),
    ];
    let cs = PlatformAddressChangeSet {
        p2pqkh_addresses: entries,
        ..Default::default()
    };
    wallet.apply(cs.into()).await.expect("apply");
    assert!(p.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x51; 32])));
    assert!(!p.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x52; 32])));
    assert!(!p.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x53; 32])));

    // Failed store or flush prevents derived addresses from entering memory.
    let (w2, p2) = registered_wallet().await;
    let first_addr = w2.platform().p2pqkh_addresses()[0].address();
    rec(&w2, first_addr, 1, 0, 10).await;
    let before = w2.platform().p2pqkh_addresses();
    let kt = DEFAULT_P2PQKH_KEY_TYPE;
    p2.fail_next_store(PersistenceErrorKind::Transient);
    assert!(matches!(
        derive_kt(&w2, kt).await,
        Err(PlatformWalletError::PersisterStore(_))
    ));
    assert_eq!(w2.platform().p2pqkh_addresses(), before);

    p2.fail_next_write(PersistenceErrorKind::Transient);
    assert!(matches!(
        derive_kt(&w2, kt).await,
        Err(PlatformWalletError::PersisterFlush(_))
    ));
    assert_eq!(w2.platform().p2pqkh_addresses(), before);
    let derived = derive_kt(&w2, kt).await.expect("ok");
    assert_eq!(derived.len(), 1);
    assert_eq!(w2.platform().p2pqkh_addresses().len(), before.len() + 1);
}

#[tokio::test]
async fn should_reset_proven_states_respect_store_reset_and_order_after_pass() {
    let (wallet, persister) = funded_wallet_on(Arc::new(p2pqkh_persister())).await;
    let p = wallet.platform();
    let addrs = p.p2pqkh_addresses();
    let (s0, f0) = (persister.stored().len(), persister.flush_count());
    persister.fail_next_store(PersistenceErrorKind::Transient);
    persister.fail_next_write(PersistenceErrorKind::Transient);
    p.reset_sync_state().await.expect("default reset");
    assert_eq!(persister.stored().len(), s0);
    assert_eq!(persister.flush_count(), f0);
    let after = p.p2pqkh_addresses();
    assert!(after.iter().all(|r| r.balance().is_none()) && after[0].used);
    assert_eq!(p.p2pqkh_balance().proven, 0);
    assert_eq!(p.sync_watermark().await, None);
    rec(&wallet, addrs[0].address(), 3, 0, 20).await;
    assert_eq!(p.p2pqkh_balance().proven, 3);

    let (wallet, rp) = funded_wallet_on(Arc::new(ResettingPersister::new())).await;
    let p = wallet.platform();
    rp.refusing_resets.store(true, Ordering::SeqCst);
    let err = p.reset_sync_state().await.expect_err("refused");
    assert!(err.is_retryable());
    assert!(matches!(
        err,
        PlatformWalletError::PersisterStore(e) if e.kind() == Some(PersistenceErrorKind::Transient)
    ));
    assert_eq!(p.p2pqkh_balance().proven, 10);
    rp.refusing_resets.store(false, Ordering::SeqCst);
    p.reset_sync_state().await.expect("commits");
    assert_eq!(rp.log().last(), Some(&"reset"));
    assert_eq!(p.p2pqkh_balance().proven, 0);

    let (wallet, rp) = funded_wallet_on(Arc::new(ResettingPersister::new())).await;
    let writes_before = rp.log().len();
    let pass = wallet.platform().provider.write().await;
    let w = Arc::clone(&wallet);
    let resetting = tokio::spawn(async move { w.platform().reset_sync_state().await });
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(!resetting.is_finished() && !rp.log().contains(&"reset"));
    let cs = PlatformAddressChangeSet {
        sync_height: Some(600),
        ..Default::default()
    };
    rp.store(wallet.wallet_id(), cs.into()).expect("pass write");
    drop(pass);
    resetting.await.expect("join").expect("reset ok");
    assert_eq!(rp.log()[writes_before..], ["write", "reset"]);
}

#[tokio::test]
async fn should_retry_unstored_rows_and_refresh_p2pqkh_addresses() {
    let (wallet, persister) = registered_wallet().await;
    let p = wallet.platform();
    let wid = wallet.wallet_id();
    let addrs = p.p2pqkh_addresses();
    let (a0, a1) = (addrs[0].address(), addrs[1].address());
    let skip0 = accepted_count(&persister, wid);

    assert!(rec(&wallet, a0, 10, 0, 5).await.1);
    persister.fail_next_store(PersistenceErrorKind::Transient);
    assert!(!rec(&wallet, a0, 25, 0, 9).await.1);
    assert_eq!(p.p2pqkh_addresses_awaiting_storage(), vec![a0]);
    let on_disk = stored_p2pqkh(&persister, wid, skip0);

    let skip_next = accepted_count(&persister, wid);
    rec(&wallet, a1, 5, 0, 10).await;
    let carried = stored_p2pqkh(&persister, wid, skip_next);
    assert!(carried
        .iter()
        .any(|e| PlatformAddress::P2pqkh(e.hash) == a0 && e.funds == Some(funds_at(25, 0, 9))));
    assert!(carried
        .iter()
        .any(|e| PlatformAddress::P2pqkh(e.hash) == a1 && e.funds == Some(funds_at(5, 0, 10))));
    assert!(p.p2pqkh_addresses_awaiting_storage().is_empty());

    let (w2, p2) = wallet_with_sdk(sdk_answering(&[a0], single_info(a0, 25, 0), 12).await).await;
    restore_book(&w2, stored_book(&on_disk)).await;
    let skip2 = accepted_count(&p2, w2.wallet_id());
    assert_eq!(w2.platform().p2pqkh_balance().proven, 10);
    let r = w2
        .platform()
        .refresh_p2pqkh_addresses([a0])
        .await
        .expect("refresh");
    assert_eq!(w2.platform().p2pqkh_balance().proven, 25);
    assert_eq!(
        stored_p2pqkh(&p2, w2.wallet_id(), skip2),
        r.p2pqkh_addresses
    );

    let (w3, p3) = wallet_with_sdk(sdk_answering(&[a0], single_info(a0, 25, 0), 9).await).await;
    p3.fail_next_store(PersistenceErrorKind::Transient);
    rec(&w3, a0, 25, 0, 9).await;
    let skip3 = accepted_count(&p3, w3.wallet_id());
    w3.platform()
        .refresh_p2pqkh_addresses([a0])
        .await
        .expect("rewrite");
    assert_eq!(stored_p2pqkh(&p3, w3.wallet_id(), skip3).len(), 1);
    assert!(w3.platform().p2pqkh_addresses_awaiting_storage().is_empty());

    for foreign in [
        PlatformAddress::P2pqkh([0xEE; 32]),
        PlatformAddress::P2pkh([0xEE; 20]),
    ] {
        let err = p
            .refresh_p2pqkh_addresses([a0, foreign])
            .await
            .expect_err("foreign");
        assert!(
            matches!(err, PlatformWalletError::AddressOperation(m) if m.contains("no address was looked up"))
        );
    }
    assert!(p
        .refresh_p2pqkh_addresses([])
        .await
        .expect("empty")
        .is_empty());
    assert!(matches!(
        p.refresh_p2pqkh_addresses([a0]).await,
        Err(PlatformWalletError::Sdk(_))
    ));
    assert!(p.p2pqkh_addresses_awaiting_storage().is_empty());

    let (w4, p4) = wallet_with_sdk(sdk_answering(&[a0], single_info(a0, 25, 0), 12).await).await;
    p4.fail_next_store(PersistenceErrorKind::Transient);
    let res = w4.platform().refresh_p2pqkh_addresses([a0]).await;
    assert!(matches!(res, Err(PlatformWalletError::Persistence(_))));
    assert_eq!(w4.platform().p2pqkh_balance().proven, 25);
}

#[test]
fn should_not_refresh_p2pqkh_addresses_on_its_own() {
    let sources = [
        (
            "fund_from_asset_lock.rs",
            include_str!("../fund_from_asset_lock.rs"),
        ),
        ("provider.rs", include_str!("../provider.rs")),
        ("selection.rs", include_str!("../selection.rs")),
        ("sync.rs", include_str!("../sync.rs")),
        ("transfer.rs", include_str!("../transfer.rs")),
        ("wallet.rs", include_str!("../wallet.rs")),
        ("withdrawal.rs", include_str!("../withdrawal.rs")),
        (
            "orchestration.rs",
            include_str!("../../asset_lock/orchestration.rs"),
        ),
        (
            "platform_address_sync.rs",
            include_str!("../../../manager/platform_address_sync.rs"),
        ),
        (
            "wallet_lifecycle.rs",
            include_str!("../../../manager/wallet_lifecycle.rs"),
        ),
    ];
    for (file, source) in sources {
        assert!(
            !source.contains("refresh_p2pqkh_addresses("),
            "{file} calls refresh_p2pqkh_addresses"
        );
    }
}
