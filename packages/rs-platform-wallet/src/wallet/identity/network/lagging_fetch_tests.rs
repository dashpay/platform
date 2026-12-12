//! End-to-end tests for network ordering and fetch folds across lagging nodes and updates.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dash_sdk::platform::transition::update_identity_key_limits::raised_key_limits;
use dash_sdk::query_types::IdentityNonceFetcher;
use dash_sdk::SdkBuilder;
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::Signable;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::StateTransition;
use dpp::util::ml_dsa_65;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, MASTER_KEY_INDEX,
};
use super::super::master_key_lookup::test_support::expect_index_lookups;
use super::super::signing_key::tests::{CapturingStore, MismatchedStoredKeys};
use super::IdentityWallet;
use crate::changeset::{
    Merge, PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::test_support::doubles::{NoopEventHandler, ScriptedIdentitySigner};
use crate::test_support::persisters::RecordingPersister;
use crate::util::lock_unpoisoned;
use crate::wallet::persister::NoPlatformPersistence;
use crate::{BlockTime, PlatformWallet, PlatformWalletManager};

const SEED: [u8; 64] = [7; 64];
const BALANCE_BEFORE: u64 = 10_000_000;
const BALANCE_AFTER: u64 = 9_000_000;
const LANDED_AT: u64 = 100;
const CHAIN_NONCE: u64 = 7;

fn master() -> ExtendedPrivKey {
    ExtendedPrivKey::new_master(Network::Testnet, &SEED).unwrap()
}

fn key(id: u32, level: SecurityLevel) -> IdentityPublicKey {
    let data = if id == MASTER_KEY_INDEX {
        derive_ecdsa_identity_auth_keypair_from_master(&master(), Network::Testnet, 0, id)
            .unwrap()
            .public_key
            .to_vec()
    } else {
        vec![id as u8 + 1; KeyType::ECDSA_SECP256K1.default_size()]
    };
    IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: level,
        key_type: KeyType::ECDSA_SECP256K1,
        data: data.into(),
        ..Default::default()
    }
    .into()
}

fn identity_at_revision_1() -> Identity {
    let mut id = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    id.add_public_key(key(0, SecurityLevel::MASTER));
    id.add_public_key(key(1, SecurityLevel::HIGH));
    id.add_public_key(key(2, SecurityLevel::CRITICAL));
    id.set_revision(1);
    id.set_balance(BALANCE_BEFORE);
    id
}

fn identity_at_revision_2() -> Identity {
    let mut id = identity_at_revision_1();
    let mut key_1 = id.public_keys()[&1].clone();
    key_1.set_disabled_at(1_700_000_000_000);
    id.add_public_key(key_1);
    id.add_public_key(key(3, SecurityLevel::HIGH));
    id.set_revision(2);
    id.set_balance(BALANCE_AFTER);
    id
}

fn update_payload() -> (Vec<IdentityPublicKey>, Vec<u32>) {
    (vec![key(3, SecurityLevel::HIGH)], vec![1])
}

async fn wallet_on(sdk: dash_sdk::Sdk) -> Arc<PlatformWallet> {
    wallet_storing_to(sdk, Arc::new(NoPlatformPersistence)).await
}

async fn wallet_storing_to<P: PlatformWalletPersistence + 'static>(
    sdk: dash_sdk::Sdk,
    persistence: Arc<P>,
) -> Arc<PlatformWallet> {
    let manager =
        PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    wallet
        .identity()
        .write_wallet_info(|info| {
            info.identity_manager.add_identity(
                identity_at_revision_1(),
                0,
                wallet.wallet_id(),
                &wallet.identity().persister,
            )
        })
        .await
        .unwrap()
        .unwrap();
    wallet
}

async fn cached(wallet: &IdentityWallet) -> Identity {
    wallet.clone_identity(&Identifier::default()).await.unwrap()
}

async fn land_update(
    wallet: &IdentityWallet,
    transition_revision: u64,
    added: Vec<IdentityPublicKey>,
    disabled: Vec<u32>,
) {
    wallet
        .apply_landed_update(
            &Identifier::default(),
            Some(0),
            transition_revision,
            added,
            disabled,
        )
        .await
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Fetch {
    Load,
    Refresh,
}

async fn sdk_answering(fetch: Fetch, answer: Identity) -> dash_sdk::Sdk {
    let mut sdk = SdkBuilder::new_mock().build().unwrap();
    match fetch {
        Fetch::Load => {
            expect_index_lookups(
                &mut sdk,
                &SEED,
                Network::Testnet,
                0,
                &[(KeyType::ECDSA_SECP256K1, answer)],
            )
            .await;
        }
        Fetch::Refresh => {
            sdk.mock()
                .expect_fetch(Identifier::default(), Some(answer))
                .await
                .unwrap();
        }
    }
    sdk
}

async fn run_fetch(wallet: &IdentityWallet, fetch: Fetch) {
    match fetch {
        Fetch::Load => {
            wallet
                .load_identity_by_index_from_seed(0, &SEED)
                .await
                .unwrap()
                .unwrap();
        }
        Fetch::Refresh => {
            wallet
                .refresh_identity(&Identifier::default())
                .await
                .unwrap();
        }
    }
}

async fn sdk_for_update(answer: Option<Identity>, reach: bool) -> dash_sdk::Sdk {
    let mut sdk = SdkBuilder::new_mock().build().unwrap();
    if reach {
        sdk.mock()
            .expect_fetch(Identifier::default(), answer)
            .await
            .unwrap();
    }
    sdk.mock()
        .expect_fetch(
            Identifier::default(),
            Some(IdentityNonceFetcher(CHAIN_NONCE)),
        )
        .await
        .unwrap();
    sdk
}

fn signable_update(revision: u64, add: &[IdentityPublicKey], disable: &[u32]) -> Vec<u8> {
    let transition: StateTransition = IdentityUpdateTransitionV0 {
        signature: Default::default(),
        signature_public_key_id: 0,
        identity_id: Identifier::default(),
        revision,
        nonce: CHAIN_NONCE + 1,
        add_public_keys: add.iter().map(Into::into).collect(),
        disable_public_keys: disable.to_vec(),
        user_fee_increase: 0,
    }
    .into();
    transition.signable_bytes().unwrap()
}

type RecordedSignature = (u32, Vec<u8>);
type RecordingSignerParts = (
    ScriptedIdentitySigner,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<RecordedSignature>>>,
);

fn recording_signer(signable: &[u32]) -> RecordingSignerParts {
    let signable = signable.to_vec();
    let asked = Arc::new(AtomicUsize::new(0));
    let signed = Arc::new(Mutex::new(Vec::new()));
    let (asked_c, signed_c) = (Arc::clone(&asked), Arc::clone(&signed));
    let signer = ScriptedIdentitySigner::fixed()
        .with_filter(move |k| {
            asked_c.fetch_add(1, Ordering::SeqCst);
            signable.contains(&k.id())
        })
        .with_sign(move |k, data| {
            lock_unpoisoned(&signed_c).push((k.id(), data.to_vec()));
            Ok(BinaryData::new(vec![1; 65]))
        });
    (signer, asked, signed)
}

async fn update_until_broadcast(
    wallet: &IdentityWallet,
    add: Vec<IdentityPublicKey>,
    disable: Vec<u32>,
    signer: &ScriptedIdentitySigner,
) {
    let err = wallet
        .update_identity_with_external_signer(&Identifier::default(), add, disable, signer, None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PlatformWalletError::InvalidIdentityData(t) if t.starts_with("Failed to broadcast identity update")),
        "{err:?}"
    );
}

#[tokio::test]
async fn should_keep_landed_updates_disables_key_limits_and_avoid_double_bump_on_fetches() {
    for fetch in [Fetch::Load, Fetch::Refresh] {
        // 1. Lagging fetch after landed update keeps revision, keys, and newer balance
        let w = wallet_on(sdk_answering(fetch, identity_at_revision_1()).await).await;
        let iw = w.identity();
        let rev = cached(iw).await.revision() + 1;
        let (added, disabled) = update_payload();
        land_update(iw, rev, added, disabled).await;
        iw.write_managed(&Identifier::default(), |m| {
            m.persist_refreshed_balance(
                BALANCE_AFTER,
                BlockTime::new(LANDED_AT, 0, 1_700_000_000_000),
                &iw.persister,
            )
            .unwrap();
        })
        .await
        .unwrap();
        run_fetch(iw, fetch).await;
        let held = cached(iw).await;
        assert_eq!(held.revision(), 2);
        assert!(held.public_keys()[&1].is_disabled() && held.public_keys().contains_key(&3));
        assert_eq!(held.balance(), BALANCE_AFTER);

        // 2. Two lagging fetches keep second disable timestamp
        let w = wallet_on(sdk_answering(fetch, identity_at_revision_2()).await).await;
        let iw = w.identity();
        iw.write_managed(&Identifier::default(), |m| {
            m.identity = identity_at_revision_2()
        })
        .await
        .unwrap();
        land_update(iw, 3, vec![], vec![1]).await;
        let ts = cached(iw).await.public_keys()[&1].disabled_at();
        for _ in 0..2 {
            run_fetch(iw, fetch).await;
            let held = cached(iw).await;
            assert_eq!(held.revision(), 3);
            assert_eq!(held.public_keys()[&1].disabled_at(), ts);
        }

        // 3. Raised key limits survive lagging fetch at same revision
        const T1: u64 = 1_800_000_000_000;
        const T2: u64 = 1_900_000_000_000;
        let limited = |b, e| key(3, SecurityLevel::HIGH).with_limits(Some(b), Some(e));
        let mut before = identity_at_revision_1();
        before.add_public_key(limited(1_000, T1));
        let w = wallet_on(sdk_answering(fetch, before.clone()).await).await;
        let iw = w.identity();
        iw.write_managed(&Identifier::default(), |m| {
            m.identity = before;
            m.replace_key(limited(5_000, T2), &iw.persister).unwrap();
        })
        .await
        .unwrap();
        run_fetch(iw, fetch).await;
        let held = cached(iw).await;
        assert_eq!(held.public_keys()[&3].total_budget(), Some(5_000));
        assert_eq!(held.public_keys()[&3].expires_at(), Some(T2));
        assert_eq!(
            raised_key_limits(&held, 3, Some(500), None).unwrap().0,
            Some(5_500)
        );

        // 4. Up-to-date fetch before landed apply does not double-bump or overwrite on-chain disable time
        let w = wallet_on(sdk_answering(fetch, identity_at_revision_2()).await).await;
        let iw = w.identity();
        let rev = cached(iw).await.revision() + 1;
        run_fetch(iw, fetch).await;
        let (added, disabled) = update_payload();
        land_update(iw, rev, added, disabled).await;
        let held = cached(iw).await;
        assert_eq!(held.revision(), 2);
        assert_eq!(
            held.public_keys()[&1].disabled_at(),
            identity_at_revision_2().public_keys()[&1].disabled_at()
        );
        assert!(held.public_keys().contains_key(&3));
    }
}

#[tokio::test]
async fn should_refresh_before_update_use_chain_or_cache_revision_and_new_master_key() {
    // 1. Behind cache refreshes from chain, builds at chain + 1, stores chain keys
    let chain = identity_at_revision_2();
    let store = Arc::new(CapturingStore::default());
    let w = wallet_storing_to(
        sdk_for_update(Some(chain.clone()), true).await,
        store.clone(),
    )
    .await;
    let iw = w.identity();
    store.take();
    let added = vec![key(4, SecurityLevel::HIGH)];
    let (signer, _, signed) = recording_signer(&[0, 4]);
    update_until_broadcast(iw, added.clone(), vec![2], &signer).await;
    let (signing_key, bytes) = lock_unpoisoned(&signed).last().cloned().unwrap();
    assert_eq!(signing_key, 0);
    assert_eq!(bytes, signable_update(3, &added, &[2]));
    let held = cached(iw).await;
    assert_eq!(
        (held.revision(), held.public_keys()),
        (2, chain.public_keys())
    );
    assert_eq!(
        store
            .stored_key(Identifier::default(), 3)
            .unwrap()
            .public_key,
        chain.public_keys()[&3]
    );
    assert_eq!(
        store
            .stored_key(Identifier::default(), 1)
            .unwrap()
            .public_key
            .disabled_at(),
        chain.public_keys()[&1].disabled_at()
    );

    // 2. Replaced MASTER key from another device authorizes update
    let mut rotated = identity_at_revision_1();
    let mut old_master = rotated.public_keys()[&0].clone();
    old_master.set_disabled_at(1_700_000_000_000);
    rotated.add_public_key(old_master);
    rotated.add_public_key(key(4, SecurityLevel::MASTER));
    rotated.set_revision(2);
    let w = wallet_on(sdk_for_update(Some(rotated), true).await).await;
    let (signer, _, signed) = recording_signer(&[4]);
    update_until_broadcast(w.identity(), vec![], vec![1], &signer).await;
    assert_eq!(
        lock_unpoisoned(&signed).last().cloned().unwrap(),
        (4, signable_update(3, &[], &[1]))
    );

    // 3. Lagging refresh keeps cache revision 2 and builds at 3
    let w = wallet_on(sdk_for_update(Some(identity_at_revision_1()), true).await).await;
    let iw = w.identity();
    let (a, d) = update_payload();
    land_update(iw, 2, a, d).await;
    let before = cached(iw).await;
    let (signer, _, signed) = recording_signer(&[0]);
    update_until_broadcast(iw, vec![], vec![2], &signer).await;
    assert_eq!(
        lock_unpoisoned(&signed).last().unwrap().1,
        signable_update(3, &[], &[2])
    );
    assert_eq!(cached(iw).await.public_keys(), before.public_keys());
}

type SignedEntry = (u32, Vec<u8>, Vec<u8>);

#[derive(Debug, Default)]
struct PrivateKeySigner {
    private_keys: Vec<(u32, [u8; 32])>,
    signed: Mutex<Vec<SignedEntry>>,
}

#[async_trait]
impl Signer<IdentityPublicKey> for PrivateKeySigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let (_, pk) = self
            .private_keys
            .iter()
            .find(|(id, _)| *id == key.id())
            .unwrap();
        let sig = key.sign_with_private_key(pk, data, Network::Testnet)?;
        lock_unpoisoned(&self.signed).push((key.id(), data.to_vec(), sig.to_vec()));
        Ok(sig)
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("no witness")
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.private_keys.iter().any(|(id, _)| *id == key.id())
    }
}

#[tokio::test]
async fn should_authorize_update_with_pq_master_key_that_replaced_ecdsa() {
    let ml_dsa_seed = [0x44u8; 32];
    let ml_dsa_master: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 4,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        key_type: KeyType::ML_DSA_65,
        data: ml_dsa_65::public_key_from_seed(&ml_dsa_seed).into(),
        ..Default::default()
    }
    .into();
    let mut chain = identity_at_revision_1();
    let mut old_master = chain.public_keys()[&0].clone();
    old_master.set_disabled_at(1_700_000_000_000);
    chain.add_public_key(old_master);
    chain.add_public_key(ml_dsa_master.clone());
    chain.set_revision(2);
    let w = wallet_on(sdk_for_update(Some(chain), true).await).await;
    let signer = PrivateKeySigner {
        private_keys: vec![(0, [0x11; 32]), (4, ml_dsa_seed)],
        ..Default::default()
    };
    let err = w
        .identity()
        .update_identity_with_external_signer(
            &Identifier::default(),
            vec![],
            vec![1],
            &signer,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PlatformWalletError::InvalidIdentityData(t) if t.starts_with("Failed to broadcast identity update"))
    );
    let signed = lock_unpoisoned(&signer.signed).clone();
    let (kid, bytes, sig) = signed.last().unwrap();
    assert_eq!((*kid, sig.len()), (4, ml_dsa_65::SIGNATURE_SIZE));
    assert_eq!(*bytes, signable_update(3, &[], &[1]));
    ml_dsa_65::verify_data_signature(bytes, sig, ml_dsa_master.data().as_slice()).unwrap();
}

#[tokio::test]
async fn should_abort_preserve_refresh_keys_and_fallback_master_keys() {
    // 1. Refresh failure aborts before key selection or nonce reservation
    for (reach, expected) in [
        (false, "Failed to fetch identity"),
        (true, "not found on Platform"),
    ] {
        let w = wallet_on(sdk_for_update(None, reach).await).await;
        let iw = w.identity();
        let before = cached(iw).await;
        let (signer, asked, signed) = recording_signer(&[0]);
        let err = iw
            .update_identity_with_external_signer(
                &Identifier::default(),
                vec![],
                vec![1],
                &signer,
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::InvalidIdentityData(t) if t.contains(expected))
        );
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert!(lock_unpoisoned(&signed).is_empty() && cached(iw).await == before);
        assert_eq!(
            iw.sdk
                .get_identity_nonce(Identifier::default(), false, None)
                .await
                .unwrap(),
            CHAIN_NONCE
        );
    }

    // 2. Refresh persistence failure aborts cleanly and succeeds on retry
    let persister = Arc::new(RecordingPersister::new());
    let w = wallet_storing_to(
        sdk_for_update(Some(identity_at_revision_2()), true).await,
        persister.clone(),
    )
    .await;
    let iw = w.identity();
    let before = cached(iw).await;
    let buf_before = persister.buffered(&w.wallet_id()).len();
    persister.fail_next_store(PersistenceErrorKind::Fatal);
    let (signer, asked, signed) = recording_signer(&[0]);
    let err = iw
        .update_identity_with_external_signer(
            &Identifier::default(),
            vec![],
            vec![2],
            &signer,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PlatformWalletError::PersisterStore(s) if s.kind() == Some(PersistenceErrorKind::Fatal))
    );
    assert!(asked.load(Ordering::SeqCst) == 0 && lock_unpoisoned(&signed).is_empty());
    assert_eq!(
        iw.sdk
            .get_identity_nonce(Identifier::default(), false, None)
            .await
            .unwrap(),
        CHAIN_NONCE
    );
    assert_eq!(persister.buffered(&w.wallet_id()).len(), buf_before);
    assert_eq!(cached(iw).await, before);
    update_until_broadcast(iw, vec![], vec![2], &signer).await;
    assert_eq!(
        persister
            .buffered(&w.wallet_id())
            .last()
            .unwrap()
            .identity_keys
            .as_ref()
            .unwrap()
            .upserts[&(Identifier::default(), 3)]
            .public_key,
        identity_at_revision_2().public_keys()[&3]
    );

    // 3. Persisted refresh keys survive both landed and rejected updates
    for landed in [true, false] {
        let chain = identity_at_revision_2();
        let store = Arc::new(CapturingStore::default());
        let w = wallet_storing_to(
            sdk_for_update(Some(chain.clone()), true).await,
            store.clone(),
        )
        .await;
        let iw = w.identity();
        store.take();
        let added = vec![key(4, SecurityLevel::HIGH)];
        let (signer, _, signed) = recording_signer(&[0, 4]);
        update_until_broadcast(iw, added.clone(), vec![2], &signer).await;
        assert_eq!(
            lock_unpoisoned(&signed).last().unwrap().1,
            signable_update(3, &added, &[2])
        );
        if landed {
            land_update(iw, 3, added.clone(), vec![2]).await;
        }
        let writes = store.take();
        assert_eq!(writes.len(), if landed { 2 } else { 1 });
        let mut persisted = PlatformWalletChangeSet::default();
        for wr in writes {
            persisted.merge(wr);
        }
        let id = Identifier::default();
        let rev = if landed { 3 } else { 2 };
        assert_eq!(persisted.identities.unwrap().identities[&id].revision, rev);
        let keys = persisted.identity_keys.unwrap().upserts;
        assert_eq!(
            (&keys[&(id, 3)].public_key, &keys[&(id, 1)].public_key),
            (&chain.public_keys()[&3], &chain.public_keys()[&1])
        );
        let held = cached(iw).await;
        assert_eq!(held.revision(), rev);
        if landed {
            assert!(
                keys[&(id, 4)].public_key == added[0] && keys[&(id, 2)].public_key.is_disabled()
            );
            assert!(held.public_keys()[&4] == added[0] && held.public_keys()[&2].is_disabled());
        } else {
            assert!(
                !keys.contains_key(&(id, 4))
                    && !keys.contains_key(&(id, 2))
                    && held.public_keys() == chain.public_keys()
            );
        }
    }

    // 4. Master fallback, unavailable added key, and exhausted master keys
    let assert_unavail = |e: &PlatformWalletError, kid: u32| {
        assert!(
            matches!(e, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(t))) if t.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) && t.contains(&format!("is not key {kid}'s")))
        );
    };
    let mut chain = identity_at_revision_1();
    chain.add_public_key(key(4, SecurityLevel::MASTER));

    let w = wallet_on(sdk_for_update(Some(chain.clone()), true).await).await;
    let s = MismatchedStoredKeys::new(&[0]);
    let err = w
        .identity()
        .update_identity_with_external_signer(&Identifier::default(), vec![], vec![1], &s, None)
        .await
        .unwrap_err();
    assert_eq!(s.asked(), vec![0, 4]);
    assert!(
        matches!(&err, PlatformWalletError::InvalidIdentityData(t) if t.starts_with("Failed to broadcast identity update"))
    );

    let w = wallet_on(sdk_for_update(Some(chain.clone()), true).await).await;
    let s = MismatchedStoredKeys::new(&[3]);
    let err = w
        .identity()
        .update_identity_with_external_signer(
            &Identifier::default(),
            vec![key(3, SecurityLevel::HIGH)],
            vec![],
            &s,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(s.asked(), vec![3]);
    assert_unavail(&err, 3);

    let w = wallet_on(sdk_for_update(Some(chain), true).await).await;
    let s = MismatchedStoredKeys::new(&[0, 4]);
    let err = w
        .identity()
        .update_identity_with_external_signer(&Identifier::default(), vec![], vec![1], &s, None)
        .await
        .unwrap_err();
    assert_eq!(s.asked(), vec![0, 4]);
    assert_unavail(&err, 4);
}
