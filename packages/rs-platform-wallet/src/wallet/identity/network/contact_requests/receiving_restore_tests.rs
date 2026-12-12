use super::*;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    PendingContactCryptoOp, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::test_support::noop_persistence;

use crate::test_support::NoopTestEventHandler as NoopEventHandler;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::{ContextProvider, DocumentQuery};
use dash_sdk::query_types::Documents;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::document::{Document, DocumentV0};
use dpp::identity::v0::IdentityV0;
use dpp::version::PlatformVersion;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::Network;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RecordingPersistence(Mutex<Vec<PlatformWalletChangeSet>>);

impl PlatformWalletPersistence for RecordingPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.lock().unwrap().push(changeset);
        Ok(())
    }

    noop_persistence!(flush, load);
}

enum RestoreState {
    SentOnly,
    Established {
        has_external: bool,
        payment_channel_broken: bool,
    },
}

struct DashpayContractProvider(Arc<DataContract>);

impl ContextProvider for DashpayContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Config(
            "no quorum keys in this test".into(),
        ))
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(1)
    }
}

#[tokio::test]
async fn should_discover_sent_only_account_and_backfill_without_reciprocal_request() {
    assert_receiving_recovery(RestoreState::SentOnly).await;
}

#[tokio::test]
async fn should_recover_receiving_account_when_external_account_exists() {
    assert_receiving_recovery(RestoreState::Established {
        has_external: true,
        payment_channel_broken: false,
    })
    .await;
}

#[tokio::test]
async fn should_recover_receiving_account_when_payment_channel_is_broken() {
    assert_receiving_recovery(RestoreState::Established {
        has_external: false,
        payment_channel_broken: true,
    })
    .await;
}

#[tokio::test]
async fn should_recover_receiving_account_when_broken_channel_has_external_account() {
    assert_receiving_recovery(RestoreState::Established {
        has_external: true,
        payment_channel_broken: true,
    })
    .await;
}

async fn assert_receiving_recovery(state: RestoreState) {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let document_id = Identifier::from([0xCC; 32]);
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        PlatformVersion::latest(),
    )
    .unwrap();
    let contract = Arc::new(contract);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .with_context_provider(DashpayContractProvider(Arc::clone(&contract)))
        .build()
        .unwrap();
    let document = Document::V0(DocumentV0 {
        id: document_id,
        owner_id: owner,
        properties: BTreeMap::from([
            ("toUserId".into(), Value::Identifier(contact.to_buffer())),
            ("senderKeyIndex".into(), Value::U32(0)),
            ("recipientKeyIndex".into(), Value::U32(0)),
            ("accountReference".into(), Value::U32(0)),
            ("encryptedPublicKey".into(), Value::Bytes(vec![1; 96])),
        ]),
        created_at: Some(100),
        created_at_core_block_height: Some(200),
        ..Default::default()
    });
    for field in ["toUserId", "$ownerId"] {
        let mut query = DocumentQuery::new(Arc::clone(&contract), "contactRequest").unwrap();
        query.where_clauses = vec![WhereClause {
            field: field.into(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(owner.to_buffer()),
        }];
        query.order_by_clauses = vec![OrderClause {
            field: "$createdAt".into(),
            ascending: true,
        }];
        query.limit = 100;
        let mut documents = Documents::new();
        if field == "$ownerId" {
            documents.insert(document_id, Some(document.clone()));
        }
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
            .await
            .unwrap();
    }

    let persister = Arc::new(RecordingPersistence::default());
    let manager = PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler),
    );
    let seed = Mnemonic::from_phrase(
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
    )
    .unwrap()
    .to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();
    let iw = wallet.identity();
    let has_external = matches!(
        state,
        RestoreState::Established {
            has_external: true,
            ..
        }
    );
    let channel_broken = matches!(
        state,
        RestoreState::Established {
            payment_channel_broken: true,
            ..
        }
    );
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let (core_wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id: owner,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                wallet_id,
                &iw.persister,
            )
            .unwrap();
        if let RestoreState::Established { .. } = state {
            let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![1; 96], 200, 100);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![2; 96], 300, 100);
            let mut established = EstablishedContact::new(contact, outgoing, incoming);
            established.payment_channel_broken = channel_broken;
            established.external_account_reference = has_external.then_some(0);
            managed.apply_established_contact(established);
        }
        if has_external {
            let account_type = AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            let account_xpub = ExtendedPubKey::from_priv(
                &ExtendedPrivKey::new_master(Network::Testnet, &*seed).unwrap(),
            );
            core_wallet
                .add_account(account_type, Some(account_xpub))
                .unwrap();
            let account = key_wallet::Account {
                parent_wallet_id: Some(wallet_id),
                account_type,
                network: Network::Testnet,
                account_xpub,
                is_watch_only: true,
            };
            info.core_wallet
                .accounts
                .insert_funds_bearing_account(
                    ManagedCoreFundsAccount::from_account(&account).unwrap(),
                )
                .unwrap();
        }
        info.core_wallet.update_synced_height(1000);
    }
    let report = iw
        .dashpay()
        .sync_contact_requests_reporting()
        .await
        .unwrap();
    assert!(
        report.is_complete(),
        "mock must answer both query directions: {report:?}"
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity(&owner).unwrap();
        assert_eq!(
            managed.dashpay().established_contacts().len(),
            usize::from(!matches!(state, RestoreState::SentOnly))
        );
        assert_eq!(
            managed.dashpay().sent_contact_requests().len(),
            usize::from(matches!(state, RestoreState::SentOnly))
        );
        let queue = &managed.dashpay().pending_contact_crypto;
        assert_eq!(queue.len(), 1);
        std::assert_matches!(queue[0].op, PendingContactCryptoOp::RegisterReceiving);
        assert!(info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .is_empty());
    }
    {
        let writes = persister.0.lock().unwrap();
        let queued: Vec<_> = writes
            .iter()
            .flat_map(|cs| &cs.pending_contact_crypto_added)
            .collect();
        assert_eq!(queued.len(), 1);
        std::assert_matches!(queued[0].op, PendingContactCryptoOp::RegisterReceiving);
    }
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    assert_eq!(
        iw.dashpay()
            .drain_pending_contact_crypto_verified(&provider, None)
            .await
            .expect("verified drain"),
        1
    );
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan"),
        Some(200)
    );
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(info.core_wallet.synced_height(), 200);
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        }));
    assert_eq!(
        info.core_wallet.accounts.dashpay_external_accounts.len(),
        usize::from(has_external)
    );
    let managed = info.identity_manager.managed_identity(&owner).unwrap();
    assert!(managed.dashpay().pending_contact_crypto.is_empty());
    if let Some(contact) = managed.dashpay().established_contacts().get(&contact) {
        assert_eq!(contact.payment_channel_broken, channel_broken);
    }
    let writes = persister.0.lock().unwrap();
    assert_eq!(
        writes
            .iter()
            .flat_map(|cs| &cs.pending_contact_crypto_cleared)
            .count(),
        1
    );
    assert!(
        DashPayView::<SpvBroadcaster>::collect_account_build_candidates(info, &owner).is_empty()
    );
}
