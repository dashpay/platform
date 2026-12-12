//! Viewing-key bind, seedless rebind, Clear/removal serialization, tip-account
//! preparation, and DashPay shielded-address publication tests.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::future::Future;
use std::io;
use std::iter::once;
use std::mem;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dash_sdk::{Sdk, SdkBuilder};
use dashcore::{Address, Network};
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{
    Identity, IdentityPublicKey, IdentityV0, KeyID, KeyType, Purpose, SecurityLevel,
};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use futures::FutureExt;
use grovedb_commitment_tree::Scope;
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::Mnemonic;
use key_wallet_manager::WalletManager;
use simple_signer::signer::SimpleSigner;
use tempfile::{tempdir, TempDir};
use tokio::sync::{oneshot, Notify, OwnedRwLockWriteGuard, RwLock};
use tokio::time::{sleep, timeout};

use super::test_kit::{mock_testnet_sdk, note, open_file_store, redrive, UnreachableProver};
use super::tips::test_hooks;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    ClientStartState, DurableCursors, PersistenceCapabilities, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence, ShieldedSubwalletStartState,
};
use crate::events::PlatformEventManager;
use crate::spv::SpvRuntime;
use crate::test_support::{
    funded_wallet_manager_from_seed, mnemonic_wallet_manager, MESSAGE_SIGNING_TEST_MNEMONIC,
};
use crate::util::lock_unpoisoned;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::{
    derive_ecdsa_identity_auth_keypair_from_master, MASTER_KEY_INDEX,
};
use crate::wallet::identity::state::manager::IdentityManager;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo, WalletId};
use crate::wallet::shielded::keys::OrchardKeySet;
use crate::wallet::shielded::store::{ShieldedNote, ShieldedStore};
use crate::wallet::shielded::{
    is_shielded_identity_account, NetworkShieldedCoordinator, ShieldedBalanceSource as Src,
    ShieldedLocalBalanceState as BalState, SubwalletId,
};
use crate::{
    shielded_identity_account_index as tip_acct, PaymentAddressUpdate, PlatformWalletError as E,
    ProfileUpdate, SHIELDED_IDENTITY_ACCOUNT_BASE,
};

type WResult<T = ()> = Result<T, E>;
type Coord = Arc<NetworkShieldedCoordinator>;

macro_rules! assert_err {
    ($r:expr, $p:pat $(if $g:expr)?) => {
        assert!(matches!($r, Err($p) $(if $g)?))
    };
}

#[derive(Default)]
struct CapState {
    stored: Vec<PlatformWalletChangeSet>,
    events: Vec<&'static str>,
    fail_flush: bool,
    serve: BTreeMap<SubwalletId, Vec<u8>>,
    serve_subs: BTreeMap<SubwalletId, ShieldedSubwalletStartState>,
    loads: usize,
    load_gate: Option<mpsc::Receiver<()>>,
    fail_next_load: bool,
}

/// Persister double capturing queued changesets and serving staged viewing keys/snapshots.
#[derive(Default)]
pub(crate) struct CapturingPersistence {
    st: Mutex<CapState>,
    gated_load_entered: Notify,
}

impl CapturingPersistence {
    fn with<R>(&self, f: impl FnOnce(&mut CapState) -> R) -> R {
        f(&mut lock_unpoisoned(&self.st))
    }
    fn fvks(&self) -> BTreeMap<SubwalletId, Vec<u8>> {
        self.with(|s| {
            s.stored
                .iter()
                .filter_map(|cs| cs.shielded.as_ref())
                .flat_map(|sh| sh.viewing_keys.iter().map(|(id, k)| (*id, k.clone())))
                .collect()
        })
    }
    fn serve_fvks(&self, rows: BTreeMap<SubwalletId, Vec<u8>>) {
        self.with(|s| s.serve = rows);
    }
    fn serve_subs(&self, rows: BTreeMap<SubwalletId, ShieldedSubwalletStartState>) {
        self.with(|s| s.serve_subs = rows);
    }
    fn loads(&self) -> usize {
        self.with(|s| s.loads)
    }
    fn stored(&self) -> usize {
        self.with(|s| s.stored.len())
    }
    fn gate_load(&self) -> mpsc::Sender<()> {
        let (tx, rx) = mpsc::channel();
        self.with(|s| s.load_gate = Some(rx));
        tx
    }
    async fn wait_gate(&self) {
        let dur = Duration::from_secs(60);
        timeout(dur, self.gated_load_entered.notified())
            .await
            .expect("gate entered");
    }
}

impl PlatformWalletPersistence for CapturingPersistence {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::SHIELDED_FVK_RESTART
    }
    fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        self.with(|s| {
            s.events.push("store");
            s.stored.push(cs);
        });
        Ok(())
    }
    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        let fail = self.with(|s| {
            s.events.push("flush");
            s.fail_flush
        });
        if fail {
            return Err(PersistenceError::backend(io::Error::other(
                "injected flush failure",
            )));
        }
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let rx = self.with(|s| {
            if mem::take(&mut s.fail_next_load) {
                return Err(PersistenceError::backend(
                    "injected local restore load failure",
                ));
            }
            Ok(s.load_gate.take())
        })?;
        if let Some(rx) = rx {
            self.gated_load_entered.notify_one();
            let _ = rx.recv();
        }
        Ok(self.with(|s| {
            s.loads += 1;
            let mut out = ClientStartState::default();
            out.shielded.viewing_keys = s.serve.clone();
            out.shielded.per_subwallet = s.serve_subs.clone();
            out
        }))
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("viewing_key_bind_test_{tag}_{ns}_{seq}"))
}

pub(super) fn coordinator_at(dir: &Path) -> Coord {
    coordinator_for(dir, Network::Testnet)
}

fn coordinator_for(dir: &Path, net: Network) -> Coord {
    std::fs::create_dir_all(dir).expect("create temp dir");
    let sdk = Arc::new(SdkBuilder::new_mock().with_network(net).build().unwrap());
    let db = dir.join("tree.sqlite");
    Arc::new(NetworkShieldedCoordinator::new(
        sdk,
        net,
        db,
        open_file_store(dir),
    ))
}

pub(super) fn wallet_from_mgr(
    sdk: Arc<Sdk>,
    wm: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    id: WalletId,
    gen: Arc<WalletGeneration>,
    persister: Arc<dyn PlatformWalletPersistence>,
) -> PlatformWallet {
    let ev = Arc::new(PlatformEventManager::new(vec![]));
    let spv = Arc::new(SpvRuntime::new(Arc::clone(&wm), ev));
    let bc = Arc::new(SpvBroadcaster::new(spv));
    let (n, fl, dc) = (
        Arc::new(Notify::new()),
        Arc::new(AtomicBool::new(false)),
        DurableCursors::default(),
    );
    PlatformWallet::new(sdk, id, wm, gen, n, persister, bc, fl, dc)
}

/// The seed of the wallet [`platform_wallet_with`] builds.
pub(super) const BIND_SEED: [u8; 64] = [0x42; 64];

pub(super) async fn platform_wallet_with<P: PlatformWalletPersistence + 'static>(
    persister: Arc<P>,
) -> PlatformWallet {
    let ty = StandardAccountType::BIP44Account;
    let (wm, id, gen, _) = funded_wallet_manager_from_seed(BIND_SEED, ty).await;
    wallet_from_mgr(Arc::new(mock_testnet_sdk()), wm, id, gen, persister)
}

fn keyset(seed: &[u8], acct: u32) -> OrchardKeySet {
    OrchardKeySet::from_seed(seed, Network::Testnet, acct).unwrap()
}
fn def_raw(seed: &[u8], acct: u32) -> [u8; 43] {
    keyset(seed, acct).default_address.to_raw_address_bytes()
}
fn int_raw(k: &OrchardKeySet, idx: u32) -> [u8; 43] {
    k.full_viewing_key
        .address_at(idx, Scope::Internal)
        .to_raw_address_bytes()
}
fn fvk_bytes(seed: &[u8], net: Network, acct: u32) -> Vec<u8> {
    OrchardKeySet::from_seed(seed, net, acct)
        .unwrap()
        .full_viewing_key
        .to_bytes()
        .to_vec()
}
fn inv_id<T: Debug>(res: WResult<T>, needle: &str) {
    assert_err!(res, E::InvalidIdentityData(ref m) if m.contains(needle));
}
fn inv_param<T: Debug>(res: WResult<T>) {
    assert_err!(res, E::InvalidParameter(_));
}
fn not_bound<T: Debug>(res: WResult<T>) {
    assert_err!(res, E::ShieldedNotBound);
}
async fn remove_id(w: &PlatformWallet, id: &Identifier) {
    with_id_mgr(w, |m, _, p| {
        m.remove_identity(id, p).unwrap();
    })
    .await;
}

struct BindFx {
    w: PlatformWallet,
    p: Arc<CapturingPersistence>,
    c: Coord,
    _dir: TempDir,
}

impl BindFx {
    async fn new() -> Self {
        let dir = tempdir().unwrap();
        let p = Arc::new(CapturingPersistence::default());
        let w = platform_wallet_with(Arc::clone(&p)).await;
        let c = coordinator_at(dir.path());
        Self { w, p, c, _dir: dir }
    }
    async fn bound(accounts: &[u32]) -> Self {
        let fx = Self::new().await;
        fx.bind(accounts).await.unwrap();
        fx
    }
    fn sub(&self, acct: u32) -> SubwalletId {
        SubwalletId::new(self.w.wallet_id(), acct)
    }
    async fn bind(&self, accts: &[u32]) -> WResult {
        self.w.bind_shielded(&BIND_SEED, accts, &self.c).await
    }
    async fn rebind(&self, accts: &[u32]) -> WResult<bool> {
        self.w.bind_shielded_from_persisted(accts, &self.c).await
    }
    async fn add(&self, acct: u32) -> WResult {
        self.w.shielded_add_account(&BIND_SEED, acct).await
    }
    async fn accts(&self) -> Vec<u32> {
        self.w.shielded_account_indices().await
    }
    async fn reg(&self) -> Vec<SubwalletId> {
        self.c.registered_subwallets().await
    }
    async fn is_bound(&self) -> bool {
        self.w.is_shielded_bound().await
    }
    fn serve_fvks(&self, entries: &[(u32, &[u8])]) {
        let net = self.w.sdk().network;
        let rows = entries
            .iter()
            .map(|&(a, s)| (self.sub(a), fvk_bytes(s, net, a)))
            .collect();
        self.p.serve_fvks(rows);
    }
}

async fn mnemonic_wallet_with(
    phrase: &str,
    p: Arc<CapturingPersistence>,
    dump_dir: Option<&Path>,
) -> (PlatformWallet, [u8; 64]) {
    let seed = Mnemonic::from_phrase(phrase).unwrap().to_seed("");
    let (wm, id, _, _) = mnemonic_wallet_manager(phrase).await;
    let gen = wm
        .read()
        .await
        .get_wallet_info(&id)
        .unwrap()
        .generation
        .clone();
    let mut b = SdkBuilder::new_mock().with_network(Network::Testnet);
    if let Some(dir) = dump_dir {
        std::fs::create_dir_all(dir).unwrap();
        b = b.with_dump_dir(dir).with_version(PlatformVersion::latest());
    }
    let sdk = Arc::new(b.build().unwrap());
    (wallet_from_mgr(sdk, wm, id, gen, p), *seed)
}

/// The MASTER authentication key this seed derives for `identity_index` on testnet.
pub(super) fn seed_master_key(seed: &[u8], idx: u32) -> BTreeMap<KeyID, IdentityPublicKey> {
    let m = ExtendedPrivKey::new_master(Network::Testnet, seed).unwrap();
    let d =
        derive_ecdsa_identity_auth_keypair_from_master(&m, Network::Testnet, idx, MASTER_KEY_INDEX)
            .unwrap();
    let pk = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(d.public_key.to_vec()),
        disabled_at: None,
    });
    BTreeMap::from([(0, pk)])
}

async fn with_id_mgr(
    w: &PlatformWallet,
    f: impl FnOnce(&mut IdentityManager, WalletId, &WalletPersister),
) {
    let mut wm = w.wallet_manager.write().await;
    let mgr = &mut wm
        .get_wallet_info_mut(&w.wallet_id())
        .unwrap()
        .identity_manager;
    f(mgr, w.wallet_id(), w.persister());
}

async fn insert_identity(
    w: &PlatformWallet,
    id: Identifier,
    pks: BTreeMap<KeyID, IdentityPublicKey>,
    slot: u32,
) {
    with_id_mgr(w, |mgr, wid, p| {
        let ident = Identity::V0(IdentityV0 {
            id,
            public_keys: pks,
            balance: 0,
            revision: 0,
        });
        mgr.add_identity(ident, slot, wid, p).unwrap();
    })
    .await;
}

/// Add a wallet-owned identity to `wallet` at `slot` carrying the seed's derived MASTER key.
pub(super) async fn add_identity_at_slot(
    wallet: &PlatformWallet,
    seed: &[u8],
    b: u8,
    slot: u32,
) -> Identifier {
    let id = Identifier::from([b; 32]);
    insert_identity(wallet, id, seed_master_key(seed, slot), slot).await;
    id
}

/// A wallet bound to account 0 whose identity at index 2 can prepare a tip address.
pub(super) async fn tip_race_fixture(tag: &str) -> (PlatformWallet, [u8; 64], Identifier, Coord) {
    let p = Arc::new(CapturingPersistence::default());
    let dump = temp_dir(tag);
    let (w, seed) = mnemonic_wallet_with(MESSAGE_SIGNING_TEST_MNEMONIC, p, Some(&dump)).await;
    let id = add_identity_at_slot(&w, &seed, 0x66, 2).await;
    let c = coordinator_at(&temp_dir(tag));
    w.bind_shielded(&seed, &[0], &c).await.unwrap();
    (w, seed, id, c)
}

struct TipFx {
    w: PlatformWallet,
    seed: [u8; 64],
    id: Identifier,
    c: Coord,
}

impl TipFx {
    async fn new(tag: &str) -> Self {
        let (w, seed, id, c) = tip_race_fixture(tag).await;
        Self { w, seed, id, c }
    }
    async fn prep(&self, id: &Identifier) -> WResult<[u8; 43]> {
        self.w
            .prepare_shielded_identity_address(&self.seed, id, &self.c)
            .await
    }
    async fn prep_id(&self) -> [u8; 43] {
        self.prep(&self.id).await.unwrap()
    }
    async fn prepared(&self, id: &Identifier) -> Option<u32> {
        self.w.prepared_shielded_identity_account(id).await
    }
    async fn pid(&self) -> Option<u32> {
        self.prepared(&self.id).await
    }
    async fn check_pub(&self, id: &Identifier, addr: &[u8; 43]) -> WResult {
        self.w.check_shielded_address_publication(id, addr).await
    }
    async fn pub_err(&self, addr: &[u8; 43], needle: &str) {
        inv_id(self.check_pub(&self.id, addr).await, needle);
    }
    async fn bind(&self, accts: &[u32]) -> WResult {
        self.w.bind_shielded(&self.seed, accts, &self.c).await
    }
}

async fn write_profile(
    w: &PlatformWallet,
    id: &Identifier,
    addr: [u8; 43],
    create: bool,
) -> WResult {
    let upd = ProfileUpdate {
        shielded_address: PaymentAddressUpdate::Set(addr.to_vec()),
        ..Default::default()
    };
    w.write_dashpay_profile(id, upd, &SimpleSigner::default(), create)
        .await
        .map(|_| ())
}

async fn finish_removal(
    w: &PlatformWallet,
    c: &NetworkShieldedCoordinator,
    td: OwnedRwLockWriteGuard<()>,
) {
    w.mark_shielded_detached();
    c.unregister_wallet(w.wallet_id()).await;
    drop(td);
}

async fn assert_clear_refused_now(c: &NetworkShieldedCoordinator, on_pending: impl FnOnce()) {
    let res = match futures::poll!(pin!(c.clear())) {
        Poll::Ready(r) => r,
        Poll::Pending => {
            on_pending();
            panic!("Clear waited for the operation in flight");
        }
    };
    assert_err!(res, E::ShieldedOperationInProgress);
}

async fn assert_clear_refused_in_flight<F>(
    p: &CapturingPersistence,
    c: &NetworkShieldedCoordinator,
    op: F,
) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (gen, reg) = (c.clear_generation(), c.registered_subwallets().await);
    let rel = p.gate_load();
    let task = tokio::spawn(op);
    p.wait_gate().await;
    assert_clear_refused_now(c, || {
        let _ = rel.send(());
    })
    .await;
    assert_eq!(
        (c.clear_generation(), c.registered_subwallets().await),
        (gen, reg)
    );
    rel.send(()).unwrap();
    let out = task.await.unwrap();
    c.clear().await.unwrap();
    out
}

async fn race_tip_prep<F, Fut>(fx: &TipFx, writer: F)
where
    F: FnOnce(PlatformWallet) -> Fut,
    Fut: Future<Output = WResult> + Send + 'static,
{
    let (reached, resume) = test_hooks::pause_after_snapshot(&fx.w);
    let (w, c, seed, id) = (fx.w.clone(), Arc::clone(&fx.c), fx.seed, fx.id);
    let prep =
        tokio::spawn(async move { w.prepare_shielded_identity_address(&seed, &id, &c).await });
    reached.await.unwrap();
    let mut writing = tokio::spawn(writer(fx.w.clone()));
    assert!(timeout(Duration::from_millis(500), &mut writing)
        .await
        .is_err());
    resume.send(()).unwrap();
    prep.await.unwrap().unwrap();
    writing.await.unwrap().unwrap();
}

async fn move_id_to_slot3(w: &PlatformWallet, seed: &[u8], id: &Identifier) {
    let mut second = seed_master_key(seed, 3).remove(&0).unwrap();
    second.set_id(1);
    with_id_mgr(w, |mgr, wid, p| {
        let mut ident = mgr.remove_identity(id, p).unwrap();
        ident.add_public_key(second);
        mgr.add_identity(ident, 3, wid, p).unwrap();
    })
    .await;
}

#[tokio::test]
async fn should_reject_zero_amount_spends_before_reserving_notes() {
    let fx = BindFx::bound(&[0]).await;
    let net = fx.w.network();
    let rcpt = keyset(&[0x43; 64], 0)
        .default_address
        .to_raw_address_bytes();
    let p_addr = PlatformAddress::P2pkh([0x11; 20]).to_bech32m_string(net);
    let c_addr = Address::dummy(net, 1).to_string();
    let id_id = Identifier::from([0x11; 32]);
    let pv = PlatformVersion::latest();
    let (k, _) = IdentityPublicKey::random_ecdsa_master_authentication_key(0, Some(1), pv).unwrap();
    let signer = SimpleSigner::default();
    let (w, c, s) = (&fx.w, &fx.c, &BIND_SEED);
    let p = UnreachableProver;

    for spend in 0u8..5 {
        for held in 0u8..3 {
            let _sg = match held {
                0 => Some(c.store().write().await),
                _ => None,
            };
            let _wg = match held {
                1 => Some(w.shield_guard.lock().await),
                _ => None,
            };
            let res = async {
                match spend {
                    0 => w.shielded_transfer_to(c, s, 0, &rcpt, 0, [0; 36], p).await,
                    1 => w.shielded_unshield_to(c, s, 0, &p_addr, 0, p).await,
                    2 => w.shielded_withdraw_to(c, s, 0, &c_addr, 0, 1, p).await,
                    3 => w
                        .shielded_identity_top_up_from_pool(c, s, 0, &id_id, 0, p)
                        .await
                        .map(|_| ()),
                    _ => {
                        let pk = vec![(k.clone(), IdentityPublicKeyInCreation::from(&k))];
                        let out = PlatformAddress::P2pkh([0x11; 20]);
                        let r = w
                            .shielded_identity_create_from_pool(c, s, 0, 0, pk, 0, out, &signer, p);
                        r.await.map(|_| ())
                    }
                }
            }
            .now_or_never()
            .unwrap_or_else(|| panic!("spend {spend} waited while lock {held} held"));
            let want =
                ["amount must be > 0", "denomination 0 is not a member"][(spend == 4) as usize];
            let err = res.expect_err("zero amount refused");
            assert!(
                matches!(err.dispatched_source(), E::ShieldedBuildError(m) if m.starts_with(want))
            );
        }
    }
}

#[tokio::test]
async fn bind_validation_capabilities_load_failure_rebind_and_fvk_change() {
    let fx = BindFx::new().await;
    let before = fx.p.stored();
    let r = fx.w.bind_shielded(&[0x99; 64], &[0], &fx.c).await;
    assert_err!(r, E::ShieldedKeyDerivation(m) if m.contains("does not belong to this wallet"));
    assert!(!fx.is_bound().await && fx.p.stored() == before && fx.p.fvks().is_empty());
    assert!(fx.reg().await.is_empty());

    fx.bind(&[0]).await.unwrap();
    let before = fx.p.stored();
    let r = fx.w.shielded_add_account(&[0x99; 64], 1).await;
    assert_err!(r, E::ShieldedKeyDerivation(m) if m.contains("does not belong to this wallet"));
    assert!(fx.p.stored() == before && !fx.accts().await.contains(&1));
    fx.add(1).await.unwrap();
    assert!(fx.accts().await.contains(&1));

    let dir = tempdir().unwrap();
    let w = platform_wallet_with(Arc::new(NoPlatformPersistence)).await;
    let err = w
        .bind_shielded(&BIND_SEED, &[0], &coordinator_at(dir.path()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("shielded_viewing_keys") && !w.is_shielded_bound().await);

    let fx = BindFx::new().await;
    fx.p.with(|s| s.fail_next_load = true);
    let msg = fx.bind(&[0]).await.unwrap_err().to_string();
    assert!(msg.contains("injected local restore load failure") && !fx.is_bound().await);
    let snap0 = fx.c.local_balance_snapshot(fx.w.wallet_id()).await.unwrap();
    assert_eq!(snap0, BalState::Unbound);
    fx.bind(&[0]).await.unwrap();
    let BalState::Ready(snap) = fx.c.local_balance_snapshot(fx.w.wallet_id()).await.unwrap() else {
        panic!("retry must hydrate");
    };
    assert_eq!(snap.accounts[&0].source, Src::NoHistory);

    let accts = [0u32, 1u32];
    let fx1 = BindFx::bound(&accts).await;
    let orig = fx1.w.shielded_default_addresses().await;
    let cap = fx1.p.fvks();
    assert!(
        orig.len() == 2 && cap.len() == 2 && accts.iter().all(|&a| cap[&fx1.sub(a)].len() == 96)
    );

    let fx2 = BindFx::new().await;
    fx2.p.serve_fvks(
        accts
            .iter()
            .map(|&a| (fx2.sub(a), cap[&fx1.sub(a)].clone()))
            .collect(),
    );
    let sub0 = fx2.sub(0);
    let notes: Vec<_> = [100, 200]
        .into_iter()
        .enumerate()
        .map(|(i, val)| {
            let b = i as u8 + 1;
            ShieldedNote {
                cmx: [b; 32],
                nullifier: [b; 32],
                block_height: 12,
                ..note(i as u64, val, 0)
            }
        })
        .collect();
    let s0 = ShieldedSubwalletStartState {
        notes,
        has_sync_state: true,
        last_synced_index: 2,
        ..Default::default()
    };
    fx2.p.serve_subs(BTreeMap::from([(sub0, s0)]));
    let rd = redrive([7; 32], [8; 32], vec![[2; 32]], vec![9; 32]);
    fx2.c.store().write().await.arm_redrive(sub0, rd).unwrap();
    let dir2 = fx2._dir;
    drop(fx2.c);
    let c2 = coordinator_at(dir2.path());
    assert!(fx2
        .w
        .bind_shielded_from_persisted(&accts, &c2)
        .await
        .unwrap());
    assert!(fx2.p.loads() >= 1 && fx2.w.is_shielded_bound().await && fx2.p.fvks().is_empty());
    assert_eq!(fx2.w.shielded_default_addresses().await, orig);
    let bals = fx2.w.shielded_balances(&c2).await.unwrap();
    assert_eq!((bals.get(&0), bals.get(&1)), (Some(&100), Some(&0)));
    let BalState::Ready(local) = c2.local_balance_snapshot(fx2.w.wallet_id()).await.unwrap() else {
        panic!("seedless bind must hydrate");
    };
    let (a0, a1) = (local.accounts[&0], local.accounts[&1]);
    assert_eq!(
        (a0.spendable_credits, a0.last_scanned_index, a0.source),
        (100, Some(2), Src::Restored)
    );
    assert_eq!(
        (a1.spendable_credits, a1.last_scanned_index, a1.source),
        (0, None, Src::NoHistory)
    );

    let fx = BindFx::new().await;
    fx.serve_fvks(&[(0, &[0x99; 64])]);
    assert!(fx
        .bind(&[0])
        .await
        .unwrap_err()
        .to_string()
        .contains("differs"));
    assert!(!fx.is_bound().await && fx.p.fvks().is_empty() && fx.reg().await.is_empty());

    let fx = BindFx::new().await;
    fx.serve_fvks(&[(0, &BIND_SEED), (1, &[0x99; 64])]);
    fx.bind(&[0]).await.unwrap();
    let before = fx.p.stored();
    assert!(fx.add(1).await.unwrap_err().to_string().contains("differs"));
    assert_eq!((fx.accts().await, fx.p.stored()), (vec![0], before));

    let fx = BindFx::new().await;
    assert!(!fx.rebind(&[0]).await.unwrap() && !fx.is_bound().await);
    fx.serve_fvks(&[(0, &BIND_SEED)]);
    assert!(!fx.rebind(&[0, 1]).await.unwrap() && !fx.is_bound().await);
    fx.p.serve_fvks(BTreeMap::from([(fx.sub(0), vec![0; 5])]));
    assert!(fx.rebind(&[0]).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_clear_and_in_flight_serialization_invariants() {
    let fx = BindFx::bound(&[0]).await;
    assert_eq!(fx.reg().await.len(), 1);
    fx.w.mark_shielded_detached();
    fx.c.unregister_wallet(fx.w.wallet_id()).await;
    let before = fx.p.stored();
    let msg = fx.bind(&[0]).await.unwrap_err().to_string();
    assert!(msg.contains("removed from the manager"));
    assert!(fx.reg().await.is_empty() && fx.p.stored() == before);

    for prebound in [false, true] {
        let fx = if prebound {
            BindFx::bound(&[0]).await
        } else {
            BindFx::new().await
        };
        let before = fx.p.stored();
        let td = fx.w.generation().teardown_guard().await;
        let fut = async {
            if prebound {
                fx.add(1).await
            } else {
                fx.bind(&[0]).await
            }
        };
        let mut fut = pin!(fut);
        assert!(futures::poll!(fut.as_mut()).is_pending());
        finish_removal(&fx.w, &fx.c, td).await;
        assert_err!(fut.await, E::WalletNotFound(_));
        if prebound {
            assert_eq!((fx.p.stored(), fx.accts().await), (before, vec![0]));
        } else {
            assert!(fx.p.stored() == 0 && fx.reg().await.is_empty());
        }
    }

    let fx = BindFx::new().await;
    let rel = fx.p.gate_load();
    let (w, c) = (fx.w.clone(), Arc::clone(&fx.c));
    let binder = tokio::spawn(async move { w.bind_shielded(&BIND_SEED, &[0], &c).await });
    fx.p.wait_gate().await;
    let mut removal = pin!(fx.w.generation().teardown_guard());
    assert!(futures::poll!(removal.as_mut()).is_pending());
    rel.send(()).unwrap();
    binder.await.unwrap().unwrap();
    let stored = fx.p.stored();
    assert!(fx.p.fvks().contains_key(&fx.sub(0)));
    finish_removal(&fx.w, &fx.c, removal.await).await;
    assert!(fx.p.stored() == stored && fx.reg().await.is_empty());

    let fx = BindFx::new().await;
    let (w, c) = (fx.w.clone(), Arc::clone(&fx.c));
    let op = async move { w.bind_shielded(&BIND_SEED, &[0], &c).await };
    assert_clear_refused_in_flight(&fx.p, &fx.c, op)
        .await
        .unwrap();
    assert!(!fx.p.fvks().is_empty() && fx.reg().await.is_empty());

    let fx = BindFx::bound(&[0]).await;
    fx.p.serve_fvks(fx.p.fvks());
    let (w, c) = (fx.w.clone(), Arc::clone(&fx.c));
    let op = async move { w.bind_shielded_from_persisted(&[0], &c).await };
    let ok = assert_clear_refused_in_flight(&fx.p, &fx.c, op)
        .await
        .unwrap();
    assert!(ok && fx.reg().await.is_empty());

    let fx = BindFx::bound(&[0]).await;
    let w = fx.w.clone();
    let op = async move { w.shielded_add_account(&BIND_SEED, 1).await };
    assert_clear_refused_in_flight(&fx.p, &fx.c, op)
        .await
        .unwrap();
    assert!(fx.p.fvks().contains_key(&fx.sub(1)));

    let fx = BindFx::bound(&[0]).await;
    let rel = fx.p.gate_load();
    let w = fx.w.clone();
    let adder = tokio::spawn(async move { w.shielded_add_account(&BIND_SEED, 1).await });
    fx.p.wait_gate().await;
    let got = timeout(Duration::from_millis(500), fx.accts())
        .await
        .unwrap();
    assert_eq!(got, vec![0]);
    rel.send(()).unwrap();
    adder.await.unwrap().unwrap();
    assert_eq!(fx.accts().await, vec![0, 1]);
}

#[tokio::test]
async fn clear_snapshot_second_coordinator_redrive_guard_and_address_checks() {
    let fx = BindFx::new().await;
    let id = fx.sub(0);
    let n = ShieldedNote {
        cmx: [0x2A; 32],
        nullifier: [0xE0; 32],
        ..note(7, 1_000, 0)
    };
    let st = ShieldedSubwalletStartState {
        notes: vec![n],
        last_synced_index: 900_000,
        ..Default::default()
    };
    fx.p.serve_subs(BTreeMap::from([(id, st)]));
    let inst = fx.c.begin_install(fx.w.wallet_id()).await;
    let (cl, bd, ()) = tokio::join!(fx.c.clear(), fx.bind(&[0]), async move { drop(inst) });
    cl.unwrap();
    bd.unwrap();
    assert!(fx.p.loads() > 0);
    let s = fx.c.store().read().await;
    assert!(s.get_all_notes(id).unwrap().is_empty() && s.last_synced_note_index(id).unwrap() == 0);
    drop(s);

    let fx = BindFx::bound(&[0]).await;
    let stored = fx.p.stored();
    fx.c.clear().await.unwrap();
    not_bound(fx.add(1).await);
    assert_eq!((fx.p.stored(), fx.accts().await), (stored, vec![0]));
    let (ct, id11) = (Identifier::from([0x66; 32]), Identifier::from([0x11; 32]));
    let rcpt = OrchardAddress::from(keyset(&[0x43; 64], 0).default_address);
    let (w, c, s, p) = (&fx.w, &fx.c, &BIND_SEED, UnreachableProver);
    not_bound(
        w.shielded_token_transfer(c, s, 0, &ct, 0, &rcpt, 5, p)
            .await,
    );
    not_bound(
        w.shielded_token_unshield(c, s, 0, &ct, 0, &id11, 5, p)
            .await,
    );
    fx.bind(&[0]).await.unwrap();
    fx.add(1).await.unwrap();
    assert_eq!(fx.accts().await, vec![0, 1]);

    let fx = BindFx::bound(&[0]).await;
    let stored = fx.p.stored();
    let inst = fx.c.begin_install(fx.w.wallet_id()).await;
    let (cl, added, ()) = tokio::join!(fx.c.clear(), fx.add(1), async move { drop(inst) });
    cl.unwrap();
    not_bound(added);
    assert_eq!(fx.p.stored(), stored);

    for dropped in [false, true] {
        let fx = if dropped {
            BindFx::new().await
        } else {
            BindFx::bound(&[0]).await
        };
        let d2 = tempdir().unwrap();
        let second = coordinator_at(d2.path());
        if dropped {
            let reader = fx.w.shielded_keys.read().await;
            let mut fut = Box::pin(fx.bind(&[0]));
            assert!(futures::poll!(fut.as_mut()).is_pending());
            drop((fut, reader));
        }
        let (stored, loads) = (fx.p.stored(), fx.p.loads());
        inv_param(fx.w.bind_shielded(&BIND_SEED, &[0], &second).await);
        if !dropped {
            inv_param(fx.w.bind_shielded_from_persisted(&[0], &second).await);
            assert_eq!((fx.p.stored(), fx.p.loads()), (stored, loads));
        }
        assert!(second.registered_subwallets().await.is_empty());
        assert!(fx.reg().await.contains(&fx.sub(0)));
        fx.bind(&[0]).await.unwrap();
    }

    let fx = BindFx::bound(&[0]).await;
    let id = fx.sub(0);
    let rd = redrive([1; 32], [2; 32], vec![], vec![]);
    fx.c.store().write().await.arm_redrive(id, rd).unwrap();
    assert!(fx.bind(&[1]).await.is_err());
    assert_eq!((fx.accts().await, fx.reg().await), (vec![0], vec![id]));
    let s = fx.c.store().read().await;
    assert_eq!(s.pending_redrives(id).unwrap().len(), 1);
    drop(s);

    let fx = BindFx::new().await;
    assert_eq!(fx.w.shielded_fresh_address(0).await.unwrap(), None);
    assert_eq!(fx.w.is_own_shielded_address(0, &[0; 43]).await, None);
    fx.bind(&[0]).await.unwrap();
    let def = fx.w.shielded_default_address(0).await.unwrap();
    let fresh = fx.w.shielded_fresh_address(0).await.unwrap().unwrap();
    let foreign = def_raw(&[0x24; 64], 0);
    assert!(fresh != def && fx.w.shielded_fresh_address(1).await.unwrap().is_none());
    for (acct, addr, exp) in [
        (0, &fresh[..], Some(true)),
        (0, &def[..], Some(true)),
        (0, &foreign[..], Some(false)),
        (0, &fresh[..42], Some(false)),
        (1, &fresh[..], None),
    ] {
        assert_eq!(fx.w.is_own_shielded_address(acct, addr).await, exp);
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn concurrent_binds_and_tip_preparation_serialization() {
    let fx = BindFx::new().await;
    let wid = fx.w.wallet_id();
    let wp = WalletPersister::new(wid, fx.p.clone());
    let views = BTreeMap::from([(0, keyset(&BIND_SEED, 0).viewing_keys())]);
    fx.c.register_wallet(wid, views, wp).await.unwrap();
    let s0 = ShieldedSubwalletStartState {
        last_synced_index: 1,
        ..Default::default()
    };
    fx.p.serve_subs(BTreeMap::from([(fx.sub(0), s0)]));

    let guard = fx.c.store().write().await;
    let (w1, c1) = (fx.w.clone(), Arc::clone(&fx.c));
    let bind_a = tokio::spawn(async move { w1.bind_shielded(&BIND_SEED, &[0], &c1).await });
    for _ in 0..200 {
        if !fx.accts().await.is_empty() {
            break;
        }
        sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fx.reg().await.len(), 1);
    let (w2, c2) = (fx.w.clone(), Arc::clone(&fx.c));
    let bind_b = tokio::spawn(async move { w2.bind_shielded(&BIND_SEED, &[0, 1], &c2).await });
    sleep(Duration::from_millis(200)).await;
    assert_eq!(fx.reg().await.len(), 1);
    drop(guard);
    bind_a.await.unwrap().unwrap();
    bind_b.await.unwrap().unwrap();
    let reg: Vec<u32> = fx
        .reg()
        .await
        .into_iter()
        .map(|i| i.account_index)
        .collect();
    assert_eq!((&reg, &fx.accts().await), (&vec![0, 1], &vec![0, 1]));

    let tip = tip_acct(2).unwrap();
    for add_only in [false, true] {
        let fx = TipFx::new(if add_only {
            "tips_c_add"
        } else {
            "tips_c_bind"
        })
        .await;
        let (c, seed) = (Arc::clone(&fx.c), fx.seed);
        race_tip_prep(&fx, move |w| async move {
            if add_only {
                w.shielded_add_account(&seed, 1).await
            } else {
                w.bind_shielded(&seed, &[0, 1], &c).await
            }
        })
        .await;
        let bound = fx.w.shielded_account_indices().await;
        let reg = fx.c.registered_subwallets().await;
        let wid = fx.w.wallet_id();
        assert!([0, 1, tip].iter().all(|&a| bound.contains(&a)));
        if !add_only {
            assert!([0, 1, tip]
                .iter()
                .all(|&a| reg.contains(&SubwalletId::new(wid, a))));
        }
    }
}

#[tokio::test]
async fn tip_account_restoration_retired_rebind_network_and_reserved_account_rules() {
    let dir = tempdir().unwrap();
    let p = Arc::new(CapturingPersistence::default());
    let (w, seed) = mnemonic_wallet_with(MESSAGE_SIGNING_TEST_MNEMONIC, p, None).await;
    let id = Identifier::from([0x55; 32]);
    insert_identity(&w, id, seed_master_key(&seed, 5), 0).await;
    let c = coordinator_at(dir.path());
    w.bind_shielded(&seed, &[0], &c).await.unwrap();
    let tip0 = w
        .shielded_default_address(tip_acct(0).unwrap())
        .await
        .unwrap();
    let r = w.prepare_shielded_identity_address(&seed, &id, &c).await;
    inv_id(r, "not verified");
    with_id_mgr(&w, |mgr, wid, p| {
        let ident = mgr.remove_identity(&id, p).unwrap();
        mgr.add_identity(ident, 5, wid, p).unwrap();
    })
    .await;
    let addr = w
        .prepare_shielded_identity_address(&seed, &id, &c)
        .await
        .unwrap();
    let tip5 = tip_acct(5).unwrap();
    assert!(addr != tip0 && w.shielded_default_address(tip5).await == Some(addr));
    assert_eq!(w.prepared_shielded_identity_account(&id).await, Some(tip5));

    let (id, acct) = (Identifier::from([0x33; 32]), tip_acct(3).unwrap());
    let mut original = None;
    for _ in 0..2 {
        let dir = tempdir().unwrap();
        let p = Arc::new(CapturingPersistence::default());
        let (w, seed) =
            mnemonic_wallet_with(MESSAGE_SIGNING_TEST_MNEMONIC, Arc::clone(&p), None).await;
        insert_identity(&w, id, seed_master_key(&seed, 3), 3).await;
        let bad_id = Identifier::from([0x44; 32]);
        insert_identity(&w, bad_id, BTreeMap::new(), SHIELDED_IDENTITY_ACCOUNT_BASE).await;
        let c = coordinator_at(dir.path());
        async fn prep(
            w: &PlatformWallet,
            c: &Arc<NetworkShieldedCoordinator>,
            s: &[u8],
            i: &Identifier,
        ) -> WResult<[u8; 43]> {
            w.prepare_shielded_identity_address(s, i, c).await
        }

        assert!(!w.bind_shielded_from_persisted(&[0], &c).await.unwrap());
        let fvk0 = fvk_bytes(&seed, Network::Testnet, 0);
        p.serve_fvks(BTreeMap::from([(SubwalletId::new(w.wallet_id(), 0), fvk0)]));
        assert!(!w.bind_shielded_from_persisted(&[0], &c).await.unwrap());
        assert!(!w.is_shielded_bound().await && prep(&w, &c, &[0x11; 64], &id).await.is_err());
        not_bound(prep(&w, &c, &seed, &id).await);
        assert!(!w.is_shielded_bound().await && p.fvks().is_empty());
        assert!(c.registered_subwallets().await.is_empty());

        w.bind_shielded(&seed, &[0], &c).await.unwrap();
        let sub_a = SubwalletId::new(w.wallet_id(), acct);
        assert!(c.registered_subwallets().await.contains(&sub_a));
        assert!(prep(&w, &c, &[0x11; 64], &id).await.is_err());

        p.with(|s| {
            s.events.clear();
            s.fail_flush = true;
        });
        assert_err!(prep(&w, &c, &seed, &id).await, E::PersisterFlush(_));
        assert_eq!(p.with(|s| s.events.clone()), ["store", "flush"]);
        assert!(w.shielded_default_address(acct).await.is_some());

        p.with(|s| {
            s.events.clear();
            s.fail_flush = false;
        });
        let addr = prep(&w, &c, &seed, &id).await.unwrap();
        assert!(prep(&w, &c, &seed, &bad_id).await.is_err());
        assert_eq!(p.with(|s| s.events.clone()), ["store", "flush"]);
        assert!(w.shielded_default_address(0).await.unwrap() != addr);
        assert_eq!(prep(&w, &c, &seed, &id).await.unwrap(), addr);
        assert!(p.fvks().contains_key(&sub_a) && *original.get_or_insert(addr) == addr);
    }

    let fx = BindFx::new().await;
    let acct = tip_acct(7).unwrap();
    fx.serve_fvks(&[(0, &BIND_SEED), (acct, &BIND_SEED)]);
    assert!(fx.rebind(&[0]).await.unwrap());
    assert_eq!(
        fx.w.shielded_default_address(acct).await,
        Some(def_raw(&BIND_SEED, acct))
    );
    assert!(fx.reg().await.contains(&fx.sub(acct)));

    let tips: Vec<u32> = (0..70).map(|i| tip_acct(i).unwrap()).collect();
    for seeded in [false, true] {
        let fx = BindFx::new().await;
        let entries: Vec<_> = once(0)
            .chain(tips.iter().copied())
            .map(|a| (a, &BIND_SEED[..]))
            .collect();
        fx.serve_fvks(&entries);
        if seeded {
            fx.bind(&[0]).await.unwrap();
        } else {
            assert!(fx.rebind(&[0]).await.unwrap());
        }
        let bound = fx.accts().await;
        let ord: Vec<_> = bound
            .iter()
            .copied()
            .filter(|&a| !is_shielded_identity_account(a))
            .collect();
        let reg = fx.reg().await;
        assert!(bound.len() == 71 && ord == vec![0]);
        assert!(tips.iter().all(|&a| reg.contains(&fx.sub(a))));
    }

    let dir = tempdir().unwrap();
    let fx = TipFx::new("tips_other_network").await;
    let mainnet = coordinator_for(dir.path(), Network::Mainnet);
    let before = fx.w.shielded_account_indices().await;
    let r =
        fx.w.prepare_shielded_identity_address(&fx.seed, &fx.id, &mainnet)
            .await;
    inv_param(r);
    assert!(fx.w.shielded_account_indices().await == before && fx.pid().await.is_none());

    for mislabelled in [false, true] {
        let fx = BindFx::new().await;
        let d2 = tempdir().unwrap();
        let bad = if mislabelled {
            let sdk = Arc::new(
                SdkBuilder::new_mock()
                    .with_network(Network::Mainnet)
                    .build()
                    .unwrap(),
            );
            let (db, st) = (d2.path().join("tree.sqlite"), open_file_store(d2.path()));
            Arc::new(NetworkShieldedCoordinator::new(sdk, fx.w.network(), db, st))
        } else {
            coordinator_for(d2.path(), Network::Mainnet)
        };
        inv_param(fx.w.bind_shielded(&BIND_SEED, &[0], &bad).await);
        inv_param(fx.w.bind_shielded_from_persisted(&[0], &bad).await);
        assert!(fx.accts().await.is_empty() && bad.registered_subwallets().await.is_empty());
        assert_eq!((fx.p.stored(), fx.p.loads()), (0, 0));
    }

    let fx = BindFx::new().await;
    let resv = tip_acct(0).unwrap();
    assert_eq!(resv, SHIELDED_IDENTITY_ACCOUNT_BASE);
    inv_param(fx.bind(&[0, resv]).await);
    inv_param(fx.rebind(&[0, resv + 7]).await);
    assert!(fx.accts().await.is_empty() && fx.reg().await.is_empty());
    assert_eq!((fx.p.stored(), fx.p.loads()), (0, 0));
    fx.bind(&[0]).await.unwrap();
    let stored = fx.p.stored();
    inv_param(fx.add(resv + 1).await);
    assert_eq!((fx.p.stored(), fx.accts().await), (stored, vec![0]));
    fx.add(SHIELDED_IDENTITY_ACCOUNT_BASE - 1).await.unwrap();
}

#[tokio::test]
async fn tip_key_gating_publication_invalidation_and_ordinary_indices() {
    let fx = TipFx::new("tips_not_master_key").await;
    let mut hash_only = seed_master_key(&fx.seed, 3);
    let h = hash_only[&0].public_key_hash().unwrap();
    if let Some(IdentityPublicKey::V0(k)) = hash_only.get_mut(&0) {
        (k.key_type, k.data) = (KeyType::ECDSA_HASH160, BinaryData::new(h.to_vec()));
    }
    assert_eq!(hash_only[&0].public_key_hash().unwrap(), h);
    let mut below = seed_master_key(&fx.seed, 4);
    if let Some(IdentityPublicKey::V0(k)) = below.get_mut(&0) {
        k.security_level = SecurityLevel::HIGH;
    }
    for (b, idx, keys) in [(0x71, 3, hash_only), (0x72, 4, below)] {
        let id = Identifier::from([b; 32]);
        insert_identity(&fx.w, id, keys, idx).await;
        inv_id(fx.prep(&id).await, "not verified");
        assert_eq!(fx.prepared(&id).await, None);
    }

    let fx = TipFx::new("tips_behind_clear").await;
    let inst = fx.c.begin_install(fx.w.wallet_id()).await;
    let (cl, pr, ()) = tokio::join!(fx.c.clear(), fx.prep(&fx.id), async move { drop(inst) });
    cl.unwrap();
    not_bound(pr);
    assert!(fx.pid().await.is_none() && fx.c.registered_subwallets().await.is_empty());

    let fx = TipFx::new("tips_clear").await;
    let addr = fx.prep_id().await;
    let acct = fx.pid().await.unwrap();
    assert_eq!(fx.w.shielded_default_address(acct).await, Some(addr));
    fx.c.clear().await.unwrap();
    assert_eq!(fx.pid().await, None);
    not_bound(fx.prep(&fx.id).await);
    assert!(fx.c.registered_subwallets().await.is_empty());
    fx.bind(&[0]).await.unwrap();
    assert!(fx.pid().await.is_none() && fx.prep_id().await == addr);
    assert_eq!(fx.pid().await, Some(acct));

    let fx = TipFx::new("profile_publication").await;
    fx.bind(&[0, 1]).await.unwrap();
    let prepared = fx.prep_id().await;
    for acct in [0, 1] {
        let k = keyset(&fx.seed, acct);
        let addrs = [
            k.default_address.to_raw_address_bytes(),
            k.address_at(17).to_raw_address_bytes(),
            int_raw(&k, 3),
        ];
        for a in addrs {
            fx.pub_err(&a, "ordinary shielded accounts").await;
        }
    }
    let ord = def_raw(&fx.seed, 0);
    for create in [true, false] {
        let r = write_profile(&fx.w, &fx.id, ord, create).await;
        inv_id(r, "ordinary shielded accounts");
    }
    let own = keyset(&fx.seed, tip_acct(2).unwrap());
    for idx in [0u32, 17] {
        fx.pub_err(&int_raw(&own, idx), "external receiving addresses")
            .await;
    }
    let a17 = own.address_at(17).to_raw_address_bytes();
    fx.pub_err(&a17, "reserved for contacts").await;
    let other_id = add_identity_at_slot(&fx.w, &fx.seed, 0x67, 7).await;
    let other = fx.prep(&other_id).await.unwrap();
    fx.pub_err(&other, "was not prepared").await;
    fx.check_pub(&other_id, &other).await.unwrap();
    let ext = keyset(&[9; 64], 0);
    let ok = [
        prepared,
        ext.default_address.to_raw_address_bytes(),
        ext.address_at(17).to_raw_address_bytes(),
        int_raw(&ext, 17),
    ];
    for a in ok {
        fx.check_pub(&fx.id, &a).await.unwrap();
    }
    fx.c.clear().await.unwrap();
    fx.pub_err(&prepared, "was not prepared").await;
    fx.bind(&[0]).await.unwrap();
    fx.prep_id().await;
    fx.check_pub(&fx.id, &prepared).await.unwrap();

    let fx = TipFx::new("tips_identity_moved").await;
    let (reached, resume) = test_hooks::pause_after_snapshot(&fx.w);
    let (w, c, seed, id) = (fx.w.clone(), Arc::clone(&fx.c), fx.seed, fx.id);
    let prep =
        tokio::spawn(async move { w.prepare_shielded_identity_address(&seed, &id, &c).await });
    reached.await.unwrap();
    move_id_to_slot3(&fx.w, &fx.seed, &fx.id).await;
    resume.send(()).unwrap();
    inv_id(prep.await.unwrap(), "moved to another slot");
    assert_eq!(fx.pid().await, None);
    let addr = fx.prep_id().await;
    let tip3 = tip_acct(3).unwrap();
    assert_eq!(fx.w.shielded_default_address(tip3).await, Some(addr));
    assert_eq!(fx.pid().await, Some(tip3));

    let fx = TipFx::new("tips_identity_left_slot").await;
    fx.prep_id().await;
    assert_eq!(fx.pid().await, Some(tip_acct(2).unwrap()));
    move_id_to_slot3(&fx.w, &fx.seed, &fx.id).await;
    assert_eq!(fx.pid().await, None);
    remove_id(&fx.w, &fx.id).await;
    assert_eq!(fx.pid().await, None);

    let fx = TipFx::new("tips_identity_added_back").await;
    fx.prep_id().await;
    let acct = tip_acct(2).unwrap();
    assert_eq!(fx.pid().await, Some(acct));
    for (slot, exp) in [(5, None), (2, Some(acct))] {
        remove_id(&fx.w, &fx.id).await;
        insert_identity(&fx.w, fx.id, seed_master_key(&fx.seed, slot), 2).await;
        assert_eq!(fx.pid().await, exp);
    }

    let fx = TipFx::new("tips_wallet_removed").await;
    fx.prep_id().await;
    assert!(fx.pid().await.is_some());
    finish_removal(&fx.w, &fx.c, fx.w.generation().teardown_guard().await).await;
    assert_eq!(fx.pid().await, None);

    let unbound = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
    assert!(unbound.shielded_ordinary_account_indices().await.is_empty());
    let fx = BindFx::bound(&[0]).await;
    fx.p.with(|s| s.fail_next_load = true);
    assert_err!(fx.add(1).await, E::PersisterLoad(_));
    assert_eq!(fx.accts().await, vec![0]);

    let fx = TipFx::new("ordinary_accounts_bound").await;
    fx.prep_id().await;
    fx.bind(&[2, 1]).await.unwrap();
    assert!(fx
        .w
        .shielded_account_indices()
        .await
        .contains(&tip_acct(2).unwrap()));
    assert_eq!(fx.w.shielded_ordinary_account_indices().await, vec![1, 2]);

    let fx = BindFx::bound(&[1, 2]).await;
    fx.c.clear().await.unwrap();
    let accts = fx.w.shielded_ordinary_account_indices().await;
    assert!(fx.reg().await.is_empty() && accts == vec![1, 2]);
    fx.bind(&accts).await.unwrap();
    let reg = fx.reg().await;
    assert!(reg.contains(&fx.sub(1)) && reg.contains(&fx.sub(2)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_serialize_profile_write_against_clear_and_first_preparation() {
    async fn assert_blocks_clear(
        c: &NetworkShieldedCoordinator,
        resume: oneshot::Sender<()>,
    ) -> oneshot::Sender<()> {
        let mut opt = Some(resume);
        assert_clear_refused_now(c, || {
            if let Some(tx) = opt.take() {
                let _ = tx.send(());
            }
        })
        .await;
        opt.unwrap()
    }
    fn spawn_write(fx: &TipFx, addr: [u8; 43]) -> tokio::task::JoinHandle<WResult> {
        let (w, id) = (fx.w.clone(), fx.id);
        tokio::spawn(async move { write_profile(&w, &id, addr, false).await })
    }
    async fn run_paused_clear(fx: &TipFx, addr: [u8; 43]) -> WResult {
        let (reached, resume) = test_hooks::pause_after_publication_check(&fx.w);
        let task = spawn_write(fx, addr);
        reached.await.unwrap();
        let resume = assert_blocks_clear(&fx.c, resume).await;
        assert!(fx.pid().await.is_some());
        resume.send(()).unwrap();
        let res = task.await.unwrap();
        fx.c.clear().await.unwrap();
        res
    }

    let fx = TipFx::new("profile_write_clear").await;
    let addr = fx.prep_id().await;
    let res = run_paused_clear(&fx, addr).await;
    assert!(!matches!(res, Err(E::InvalidIdentityData(ref m)) if m.contains("was not prepared")));
    assert_eq!(fx.pid().await, None);

    let fx = TipFx::new("profile_write_first_prep").await;
    assert_eq!(fx.pid().await, None);
    let addr = def_raw(&fx.seed, tip_acct(2).unwrap());
    let (reached, resume) = test_hooks::pause_before_publication_check(&fx.w);
    let task = spawn_write(&fx, addr);
    reached.await.unwrap();
    assert_eq!(fx.prep_id().await, addr);
    resume.send(()).unwrap();
    let res = task.await.unwrap();
    inv_id(res, "was prepared while this profile write was starting");

    run_paused_clear(&fx, addr).await.unwrap_err();
}
