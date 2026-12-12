//! Per-contact shielded address derivation via the identity wallet + `ContactCryptoProvider`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dash_sdk::SdkBuilder;
use dashcore::Network;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::{Identity, IdentityV0};
use dpp::prelude::Identifier;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{DerivationPath, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::Mnemonic;
use secp256k1::PublicKey;
use tempfile::TempDir;
use tokio::sync::RwLock;
use zeroize::Zeroizing;

use super::keys::OrchardKeySet;
use super::test_kit::TEST_SEED;
use super::viewing_key_bind_tests::{
    add_identity_at_slot, coordinator_at, seed_master_key, wallet_from_mgr, CapturingPersistence,
};
use super::{shielded_identity_account_index, AccountViewingKeys};
use crate::error::PlatformWalletError as E;
use crate::test_support::{mnemonic_wallet_manager, MESSAGE_SIGNING_TEST_MNEMONIC};
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::{
    derive_identity_auth_key_hash_from_master, ContactCryptoProvider, ContactInfoOpened,
    ContactInfoSealed, SeedCryptoProvider, MASTER_KEY_INDEX,
};
use crate::wallet::platform_wallet::PlatformWallet;

const IDX: u32 = 2;
const BOB: [u8; 32] = [0x22; 32];
const CAROL: [u8; 32] = [0x33; 32];
const ACC_REF: u32 = 0x0123_4567;
const NET: Network = Network::Testnet;

type BoundKeys = Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>;
type DPath = DerivationPath;
type Z32 = Zeroizing<[u8; 32]>;
type Sealed = ContactInfoSealed;
type Opened = ContactInfoOpened;

async fn replace_identity(w: &PlatformWallet, id: Identifier, seed: &[u8], slot: u32, key: u32) {
    let public_keys = seed_master_key(seed, key);
    let ident = Identity::V0(IdentityV0 {
        id,
        public_keys,
        balance: 0,
        revision: 0,
    });
    let mut wm = w.wallet_manager.write().await;
    let mgr = &mut wm
        .get_wallet_info_mut(&w.wallet_id())
        .unwrap()
        .identity_manager;
    mgr.remove_identity(&id, w.persister()).unwrap();
    mgr.add_identity(ident, slot, w.wallet_id(), w.persister())
        .unwrap();
}

async fn fixture(pv: u32, bind: bool) -> (PlatformWallet, [u8; 64], Identifier, TempDir) {
    let phrase = MESSAGE_SIGNING_TEST_MNEMONIC;
    let seed = Mnemonic::from_phrase(phrase).unwrap().to_seed("");
    let (wm, wid, _, _) = mnemonic_wallet_manager(phrase).await;
    let gen = wm
        .read()
        .await
        .get_wallet_info(&wid)
        .unwrap()
        .generation
        .clone();
    let dir = tempfile::tempdir().unwrap();
    let mut sdk = SdkBuilder::new_mock()
        .with_network(NET)
        .with_dump_dir(dir.path())
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let ver = PlatformVersion::get(pv).unwrap();
    let dp = load_system_data_contract(SystemDataContract::Dashpay, ver).unwrap();
    sdk.mock()
        .expect_fetch(SystemDataContract::Dashpay.id(), Some(dp))
        .await
        .unwrap();
    let p = Arc::new(CapturingPersistence::default());
    let w = wallet_from_mgr(Arc::new(sdk), wm, wid, gen, p);
    let id = add_identity_at_slot(&w, &*seed, 0x66, IDX).await;
    if bind {
        let c = coordinator_at(dir.path());
        w.bind_shielded(&*seed, &[0], &c).await.unwrap();
    }
    (w, *seed, id, dir)
}

fn provider(seed: &[u8; 64]) -> SeedCryptoProvider {
    SeedCryptoProvider::from_seed(*seed, NET)
}

fn contact_raw(keys: &AccountViewingKeys, owner: &Identifier) -> [u8; 43] {
    let addr = keys.contact_address(owner.as_bytes(), &BOB, u64::from(ACC_REF));
    addr.to_raw_address_bytes()
}

async fn addr_for<C: ContactCryptoProvider + Sync>(
    w: &PlatformWallet,
    owner: &Identifier,
    to: [u8; 32],
    acc_ref: u32,
    crypto: &C,
) -> Option<[u8; 43]> {
    let dst = Identifier::from(to);
    let d = w
        .identity()
        .contact_shielded_address(owner, &dst, acc_ref, crypto)
        .await
        .unwrap();
    d.map(|x| x.address)
}

async fn bob<C: ContactCryptoProvider + Sync>(
    w: &PlatformWallet,
    id: &Identifier,
    c: &C,
) -> Option<[u8; 43]> {
    addr_for(w, id, BOB, ACC_REF, c).await
}

enum OnDerive {
    Answer,
    Fail,
    Replace(PlatformWallet, Identifier, [u8; 64], u32, u32),
    ReplaceKeys(BoundKeys, u32, Option<AccountViewingKeys>),
}

struct SlotProvider {
    inner: SeedCryptoProvider,
    on_derive: Mutex<Option<OnDerive>>,
}

impl SlotProvider {
    fn new(seed: &[u8; 64], on: OnDerive) -> Self {
        Self {
            inner: provider(seed),
            on_derive: Mutex::new(Some(on)),
        }
    }
}

#[async_trait::async_trait]
impl ContactCryptoProvider for SlotProvider {
    async fn receiving_xpub(&self, path: &DPath) -> Result<ExtendedPubKey, E> {
        let action = lock_unpoisoned(&self.on_derive).take();
        match action {
            None | Some(OnDerive::Answer) => {}
            Some(OnDerive::Fail) => return Err(E::InvalidIdentityData("seed unavailable".into())),
            Some(OnDerive::Replace(w, id, seed, slot, key)) => {
                replace_identity(&w, id, &seed, slot, key).await;
            }
            Some(OnDerive::ReplaceKeys(keys, account, with)) => {
                let mut bound = keys.write().await;
                let map = bound.as_mut().unwrap();
                match with {
                    Some(v) => map.insert(account, v),
                    None => map.remove(&account),
                };
            }
        }
        self.inner.receiving_xpub(path).await
    }

    async fn ecdh_shared_secret(&self, p: &DPath, k: &PublicKey) -> Result<Z32, E> {
        self.inner.ecdh_shared_secret(p, k).await
    }
    async fn export_auto_accept_private_key(&self, p: &DPath) -> Result<EcdsaSecretKey, E> {
        self.inner.export_auto_accept_private_key(p).await
    }
    async fn account_reference(&self, p: &DPath, x: &[u8], a: u32, v: u32) -> Result<u32, E> {
        self.inner.account_reference(p, x, a, v).await
    }
    async fn unmask_account_reference(&self, p: &DPath, x: &[u8], r: u32) -> Result<(u32, u32), E> {
        self.inner.unmask_account_reference(p, x, r).await
    }
    async fn contact_info_seal(
        &self,
        p: &DPath,
        i: u32,
        c: &[u8; 32],
        m: &[u8],
        iv: &[u8; 16],
    ) -> Result<Sealed, E> {
        self.inner.contact_info_seal(p, i, c, m, iv).await
    }
    async fn contact_info_open(
        &self,
        p: &DPath,
        i: u32,
        e: &[u8; 32],
        b: &[u8],
    ) -> Result<Opened, E> {
        self.inner.contact_info_open(p, i, e, b).await
    }
}

#[tokio::test]
async fn should_derive_contact_address_and_enforce_preconditions() {
    let (w, seed, id, _d) = fixture(15, true).await;
    let crypto = provider(&seed);
    assert_eq!(w.prepared_shielded_identity_account(&id).await, None);

    let to_bob = bob(&w, &id, &crypto).await.unwrap();
    let acct = shielded_identity_account_index(IDX).unwrap();
    let ks = OrchardKeySet::from_seed(&seed, NET, acct)
        .unwrap()
        .viewing_keys();
    assert_eq!(to_bob, contact_raw(&ks, &id));
    assert_eq!(bob(&w, &id, &crypto).await, Some(to_bob));
    assert_ne!(
        addr_for(&w, &id, CAROL, ACC_REF, &crypto).await.unwrap(),
        to_bob
    );
    let bumped = addr_for(&w, &id, BOB, ACC_REF + (1 << 28), &crypto).await;
    assert_ne!(bumped.unwrap(), to_bob);

    assert_eq!(bob(&w, &id, &provider(&TEST_SEED)).await, None);
    assert_eq!(bob(&w, &Identifier::from([0x77; 32]), &crypto).await, None);
    assert_eq!(
        bob(&w, &id, &SlotProvider::new(&seed, OnDerive::Fail)).await,
        None
    );
    assert!(bob(&w, &id, &SlotProvider::new(&seed, OnDerive::Answer))
        .await
        .is_some());

    let (unbound, u_seed, u_id, _d2) = fixture(15, false).await;
    assert_eq!(bob(&unbound, &u_id, &provider(&u_seed)).await, None);
    let (v14, v14_seed, v14_id, _d3) = fixture(14, true).await;
    assert_eq!(bob(&v14, &v14_id, &provider(&v14_seed)).await, None);

    let master = ExtendedPrivKey::new_master(NET, &u_seed).unwrap();
    let u_crypto = provider(&u_seed);
    for slot in [0, IDX, 7, 1000] {
        let got = unbound
            .identity()
            .seed_master_key_hash(&u_id, slot, &u_crypto)
            .await
            .unwrap();
        let want = derive_identity_auth_key_hash_from_master(&master, NET, slot, MASTER_KEY_INDEX)
            .unwrap();
        assert_eq!(got, want);
    }
}

#[tokio::test]
async fn should_revalidate_identity_slot_and_bound_keys_across_mutations_and_clear() {
    let (w, seed, id, _d) = fixture(15, true).await;
    let crypto = provider(&seed);
    let orig = bob(&w, &id, &crypto).await;
    assert!(orig.is_some());

    let moved = IDX + 1;
    replace_identity(&w, id, &seed, moved, moved).await;
    let moved_acct = shielded_identity_account_index(moved).unwrap();
    assert!(!w.shielded_account_indices().await.contains(&moved_acct));
    assert_eq!(bob(&w, &id, &crypto).await, None);

    for (key_slot, exp) in [(IDX + 3, None), (IDX, orig)] {
        replace_identity(&w, id, &seed, IDX, key_slot).await;
        assert_eq!(bob(&w, &id, &crypto).await, exp);
    }

    for (slot, key, exp) in [
        (IDX, IDX + 3, None),
        (IDX + 1, IDX + 1, None),
        (IDX, IDX, orig),
    ] {
        let on = OnDerive::Replace(w.clone(), id, seed, slot, key);
        assert_eq!(bob(&w, &id, &SlotProvider::new(&seed, on)).await, exp);
        replace_identity(&w, id, &seed, IDX, IDX).await;
    }

    let acct = shielded_identity_account_index(IDX).unwrap();
    let other_keys = OrchardKeySet::from_seed(&TEST_SEED, NET, acct)
        .unwrap()
        .viewing_keys();
    let other_addr = contact_raw(&other_keys, &id);
    assert_ne!(Some(other_addr), orig);
    for (with, exp) in [(Some(other_keys), Some(other_addr)), (None, None)] {
        let on = OnDerive::ReplaceKeys(Arc::clone(&w.shielded_keys), acct, with);
        assert_eq!(bob(&w, &id, &SlotProvider::new(&seed, on)).await, exp);
    }

    let (w, seed, id, dir) = fixture(15, false).await;
    let c = coordinator_at(dir.path());
    let err = w
        .bind_shielded(&TEST_SEED, &[0], &c)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not belong to this wallet") && !w.is_shielded_bound().await);
    assert_eq!(bob(&w, &id, &provider(&seed)).await, None);

    w.bind_shielded(&seed, &[0], &c).await.unwrap();
    let before = bob(&w, &id, &provider(&seed)).await.unwrap();
    c.clear().await.unwrap();
    assert!(c.registered_subwallets().await.is_empty() && w.is_shielded_bound().await);
    assert_eq!(bob(&w, &id, &provider(&seed)).await, Some(before));
}
