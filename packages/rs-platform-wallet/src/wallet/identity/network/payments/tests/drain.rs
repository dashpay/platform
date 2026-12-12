//! External contact registration, account labels, shielded addresses, and
//! deferred contact-crypto drain tests.

use std::sync::Arc;

use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::identity::{KeyType, Purpose};
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::bip32::{ChildIndex, DerivationPath, ExtendedPubKey};
use key_wallet::Network;
use orchard::keys::{FullViewingKey, Scope, SpendingKey};
use platform_encryption::{encrypt_account_label, encrypt_shielded_address};
use zeroize::Zeroizing;

use super::harness::{
    add_owner, bare_identity, identity_with_key, make_wallet, test_encrypted_xpub,
    test_receiving_xpub, test_seed, DashPayTestPersister,
};
use crate::changeset::{PendingContactCrypto, PendingContactCryptoKind, PendingContactCryptoOp};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::crypto::provider::{
    ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed, SeedCryptoProvider,
};
use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
use crate::wallet::identity::{ContactRequest, EstablishedContact};
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

fn orchard_address(seed: u8) -> [u8; 43] {
    let sk = SpendingKey::from_bytes([seed; 32]).expect("valid spending key");
    FullViewingKey::from(&sk)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes()
}

struct UnusedProvider;

#[async_trait::async_trait]
impl ContactCryptoProvider for UnusedProvider {
    async fn receiving_xpub(
        &self,
        _: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
    async fn ecdh_shared_secret(
        &self,
        _: &DerivationPath,
        _: &secp256k1::PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
    async fn export_auto_accept_private_key(
        &self,
        _: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
    async fn account_reference(
        &self,
        _: &DerivationPath,
        _: &[u8],
        _: u32,
        _: u32,
    ) -> Result<u32, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
    async fn unmask_account_reference(
        &self,
        _: &DerivationPath,
        _: &[u8],
        _: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
    async fn contact_info_seal(
        &self,
        _: &DerivationPath,
        _: u32,
        _: &[u8; 32],
        _: &[u8],
        _: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
    async fn contact_info_open(
        &self,
        _: &DerivationPath,
        _: u32,
        _: &[u8; 32],
        _: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData("unused".into()))
    }
}

async fn setup_contact_with_requests(
    incoming_label: Option<Vec<u8>>,
    outgoing_label: Option<Vec<u8>>,
    incoming_shielded: Option<Vec<u8>>,
    outgoing_shielded: Option<Vec<u8>>,
    incoming_xpub: Vec<u8>,
) -> (
    Arc<PlatformWalletManager<DashPayTestPersister>>,
    Arc<DashPayTestPersister>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        let mut out = ContactRequest::new(owner, contact, 0, 0, 0, vec![0; 96], 100, 1);
        out.encrypted_account_label = outgoing_label;
        out.encrypted_shielded_address = outgoing_shielded;
        let mut inc = ContactRequest::new(contact, owner, 0, 0, 0, incoming_xpub, 100, 2);
        inc.encrypted_account_label = incoming_label;
        inc.encrypted_shielded_address = incoming_shielded;
        managed.apply_established_contact(EstablishedContact::new(contact, out, inc));
    }
    (manager, persister, wallet_id, owner, contact)
}

#[tokio::test]
async fn should_surface_incoming_account_labels_and_suppress_invalid_ones() {
    let shared = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let cases = [
        (
            Some(encrypt_account_label(&shared, &iv, "Main wallet")),
            None,
            Some("Main wallet".to_string()),
        ),
        (
            Some(encrypt_account_label(&shared, &iv, "Their account")),
            Some(encrypt_account_label(&shared, &iv, "My own account")),
            Some("Their account".to_string()),
        ),
        (None, None, None),
        (Some(vec![0u8; 50]), None, None),
        (
            Some(encrypt_account_label(&shared, &iv, "bad\u{07}label")),
            None,
            None,
        ),
    ];
    for (inc_lbl, out_lbl, expected) in cases {
        let (manager, _p, wallet_id, owner, contact) =
            setup_contact_with_requests(inc_lbl, out_lbl, None, None, vec![0; 96]).await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        wallet
            .identity()
            .dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;
        let wm = wallet.identity().wallet_manager.read().await;
        let actual = wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .established_contacts()[&contact]
            .contact_account_label
            .clone();
        assert_eq!(actual, expected);
    }
}

#[tokio::test]
async fn should_store_incoming_shielded_address_atomically_and_ignore_stale_or_outgoing() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = encrypt_shielded_address(&shared, &[0x11; 16], &address).to_vec();

    // Direction-specific & unreadable handling
    for (inc, out, xpub_arg, expected) in [
        (Some(field.clone()), None, [0u8; 96], Some(address)),
        (None, Some(field.clone()), [0u8; 96], None),
        (Some(vec![0u8; 64]), None, [0u8; 96], None),
        (Some(field.clone()), None, [0x99u8; 96], None),
    ] {
        let (manager, _p, wallet_id, owner, contact) =
            setup_contact_with_requests(None, None, inc, out, vec![0; 96]).await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        wallet
            .identity()
            .dashpay()
            .store_contact_shielded_address(&owner, &contact, &xpub_arg, &shared)
            .await;
        let wm = wallet.identity().wallet_manager.read().await;
        let stored = wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .established_contacts()[&contact]
            .contact_shielded_address;
        assert_eq!(stored, expected);
    }

    // Stored in the same round as the external account, and re-read on retry after transient store error.
    let encrypted = test_encrypted_xpub(
        &Identifier::from([0xAA; 32]),
        &Identifier::from([0xBB; 32]),
        shared,
    );
    let (manager, persister, wallet_id, owner, contact) =
        setup_contact_with_requests(None, None, Some(field), None, encrypted.clone()).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    *lock_unpoisoned(&persister.fail_stores) = true;
    assert!(dashpay
        .register_external_contact_account(
            &owner,
            &bare_identity([0xBB; 32]),
            &encrypted,
            Zeroizing::new(shared),
        )
        .await
        .is_err());
    *lock_unpoisoned(&persister.fail_stores) = false;
    assert_eq!(
        dashpay
            .register_external_contact_account(
                &owner,
                &bare_identity([0xBB; 32]),
                &encrypted,
                Zeroizing::new(shared),
            )
            .await
            .unwrap(),
        ExternalAccountRegistration::Built
    );
    let wm = wallet.identity().wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .established_contacts()[&contact]
            .contact_shielded_address,
        Some(address)
    );
}

#[tokio::test]
async fn should_drain_receiving_and_handle_out_of_wallet_and_key_policy_in_drain() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    let provider = SeedCryptoProvider::from_seed(test_seed(), Network::Testnet);

    // Enqueue RegisterReceiving -> drain builds receiving account & clears queue.
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        managed
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 1,
            });
    }
    assert_eq!(dashpay.pending_contact_crypto_count().await, 1);
    assert_eq!(
        dashpay
            .drain_pending_contact_crypto_until(&provider, None)
            .await,
        1
    );
    assert_eq!(dashpay.pending_contact_crypto_count().await, 0);
    {
        let wm = wallet.identity().wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .contains_key(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            }));
    }

    // ContactInfoDecrypt rejects non-owned identity.
    let non_owned = Identifier::from([0xDD; 32]);
    assert!(dashpay
        .drain_contact_info_decrypt(&non_owned, &provider)
        .await
        .is_err());

    // Seedless sync_contact_infos enqueues ContactInfoDecrypt instead of deriving inline.
    lock_unpoisoned(&persister.stores).clear();
    assert_eq!(dashpay.sync_contact_infos().await.unwrap(), 0);
    {
        let wm = wallet.identity().wallet_manager.read().await;
        let queue = &wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .pending_contact_crypto;
        assert!(queue
            .iter()
            .any(|e| e.key().kind == PendingContactCryptoKind::ContactInfoDecrypt));
    }

    // Unaccepted recipient purpose (e.g. VOTING) stays queued (not broken) and never fetches.
    // Permanent key-type fault (BLS12_381) marks channel broken and clears entry without fetching.
    for (key_type, purpose, expect_broken, expect_drained) in [
        (KeyType::ECDSA_SECP256K1, Purpose::VOTING, false, 0),
        (KeyType::BLS12_381, Purpose::ENCRYPTION, true, 1),
    ] {
        let (m2, _p2, w2id) = make_wallet().await;
        let o2 = Identifier::from([0xCC; 32]);
        let c2 = Identifier::from([0xDD; 32]);
        let w2 = m2.get_wallet(&w2id).await.unwrap();
        {
            let mut wm = w2.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&w2id).unwrap();
            info.identity_manager
                .add_identity(
                    identity_with_key([0xCC; 32], 0, key_type, purpose),
                    0,
                    w2id,
                    &w2.identity().persister,
                )
                .unwrap();
            let managed = info.identity_manager.managed_identity_mut(&o2).unwrap();
            let out = ContactRequest::new(o2, c2, 0, 0, 0, vec![0; 96], 100, 1);
            let inc = ContactRequest::new(c2, o2, 0, 0, 0, vec![1; 96], 100, 2);
            managed.apply_established_contact(EstablishedContact::new(c2, out, inc));
            managed
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: o2,
                    contact_id: c2,
                    op: PendingContactCryptoOp::RegisterExternal {
                        encrypted_public_key: vec![1; 96],
                        our_decryption_key_index: 0,
                        contact_encryption_key_index: 0,
                    },
                    enqueued_at_ms: 1,
                });
        }
        let drained = w2
            .identity()
            .dashpay()
            .drain_pending_contact_crypto_until(&UnusedProvider, None)
            .await;
        assert_eq!(drained, expect_drained);
        let wm = w2.identity().wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&w2id)
                .unwrap()
                .identity_manager
                .managed_identity(&o2)
                .unwrap()
                .dashpay()
                .established_contacts()[&c2]
                .payment_channel_broken,
            expect_broken
        );
    }

    // Registration with precomputed xpub builds account and does not rewind when rebuilding external.
    let (m3, _p3, w3id) = make_wallet().await;
    let o3 = add_owner(&m3, w3id, [0xAA; 32], 0).await;
    let c3 = Identifier::from([0xEE; 32]);
    let w3 = m3.get_wallet(&w3id).await.unwrap();
    w3.identity()
        .dashpay()
        .register_contact_account(&o3, &c3, 0, test_receiving_xpub(&o3, &c3))
        .await
        .unwrap();
    let wm = w3.identity().wallet_manager.read().await;
    assert!(wm
        .get_wallet_info(&w3id)
        .unwrap()
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: o3.to_buffer(),
            friend_identity_id: c3.to_buffer(),
        }));
}
