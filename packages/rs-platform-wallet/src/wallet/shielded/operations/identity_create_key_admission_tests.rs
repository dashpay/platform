//! Key-admission checks for `identity_create_from_shielded_pool`: verified at the
//! network's proved protocol version before anything is proved, saved, or dispatched.

use std::sync::Arc;

use dash_sdk::Sdk;
use dpp::address_funds::PlatformAddress;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::util::ml_dsa_65;
use dpp::version::{PlatformVersion, LATEST_VERSION};
use simple_signer::signer::SimpleSigner;
use tokio::sync::RwLock;

use super::identity_create_from_shielded_pool;
use super::test_helpers::{mem_store_with, mock_epoch_latest, sdk_at, unspent_len};
use crate::error::PlatformWalletError as E;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::anchor_cache::RecordedAnchorCache;
use crate::wallet::shielded::store::{InMemoryShieldedStore, SubwalletId};
use crate::wallet::shielded::test_kit::{real_note, test_keys, UnreachableProver};
use crate::PaymentDelivery;

type Store = Arc<RwLock<InMemoryShieldedStore>>;

const WALLET: WalletId = [0x6A; 32];
const ID: SubwalletId = SubwalletId {
    wallet_id: WALLET,
    account_index: 0,
};

fn denom() -> u64 {
    *PlatformVersion::latest()
        .drive_abci
        .validation_and_processing
        .event_constants
        .shielded_identity_create_denominations
        .iter()
        .min()
        .unwrap()
}

fn master_key(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

async fn create_pairs(
    sdk: &Arc<Sdk>,
    store: &Store,
    pairs: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
) -> Result<(Identifier, Identity), E> {
    let k = test_keys(0x42, 0);
    let fail_addr = PlatformAddress::P2pkh([0x11; 20]);
    identity_create_from_shielded_pool(
        sdk,
        store,
        &RecordedAnchorCache::new(),
        None,
        WALLET,
        &k,
        0,
        pairs,
        denom(),
        fail_addr,
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
}

#[tokio::test]
async fn identity_create_key_admission_and_validation_matrix() {
    let mut raw = sdk_at(PlatformVersion::latest());
    mock_epoch_latest(&mut raw).await;
    raw.mock_verified_protocol_version(LATEST_VERSION).unwrap();
    let sdk = Arc::new(raw);

    let note = real_note(&test_keys(0x42, 0), 0, denom(), 1);
    let store = mem_store_with(ID, std::slice::from_ref(&note)).await;
    let ml1 = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[3; 32]),
    );
    let ml2 = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[4; 32]),
    );
    let ecdsa = master_key(KeyType::ECDSA_SECP256K1, vec![0x02; 33]);
    let one = |k: &IdentityPublicKey| vec![(k.clone(), IdentityPublicKeyInCreation::from(k))];

    // Classical master key refused before spend; ML-DSA-65 proceeds past key check to anchors.
    let r = create_pairs(&sdk, &store, one(&ecdsa)).await.unwrap_err();
    assert!(
        matches!(r.dispatched_source(), E::InvalidIdentityData(m) if m.contains("protocol version"))
    );
    assert_eq!(
        (r.payment_delivery(), unspent_len(&store, ID).await),
        (PaymentDelivery::NotSent, 1)
    );

    let e = create_pairs(&sdk, &store, one(&ml1)).await.unwrap_err();
    assert!(
        !matches!(e.dispatched_source(), E::InvalidIdentityData(_))
            && unspent_len(&store, ID).await == 1
    );

    // Unproved network version refuses without spending.
    let unproved = Arc::new(sdk_at(PlatformVersion::latest()));
    let r = create_pairs(&unproved, &store, one(&ml1))
        .await
        .unwrap_err();
    assert_eq!(
        (r.payment_delivery(), unspent_len(&store, ID).await),
        (PaymentDelivery::NotSent, 1)
    );

    // Duplicate key IDs and mismatched (key, in_creation) pairs refused before reserving.
    let dup = create_pairs(
        &sdk,
        &store,
        vec![
            (ml1.clone(), IdentityPublicKeyInCreation::from(&ml1)),
            (ml2.clone(), IdentityPublicKeyInCreation::from(&ml2)),
        ],
    )
    .await
    .unwrap_err();
    let mis = create_pairs(
        &sdk,
        &store,
        vec![(ml1.clone(), IdentityPublicKeyInCreation::from(&ml2))],
    )
    .await
    .unwrap_err();
    for (err, needle) in [(dup, "used twice"), (mis, "differ")] {
        assert!(matches!(err.dispatched_source(), E::InvalidIdentityData(m) if m.contains(needle)));
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(unspent_len(&store, ID).await, 1);
}
