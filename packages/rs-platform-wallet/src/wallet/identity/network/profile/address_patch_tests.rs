use super::*;
use crate::{PaymentAddressUpdate, ProfileUpdate};

/// A wallet whose SDK fetches `dashpay` as the network's DashPay contract.
async fn wallet_on_network_with(dashpay: DataContract) -> crate::PlatformWallet {
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    sdk.mock()
        .expect_fetch(SystemDataContract::Dashpay.id(), Some(dashpay))
        .await
        .unwrap();
    let (wm, wallet_id, generation, _) = crate::test_support::funded_wallet_manager(
        key_wallet::account::StandardAccountType::BIP44Account,
    )
    .await;
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        wm.clone(),
        Arc::new(crate::events::PlatformEventManager::new(vec![])),
    ));
    crate::PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wm,
        generation,
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(crate::wallet::persister::NoPlatformPersistence),
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    )
}

#[tokio::test]
async fn should_report_no_payment_address_before_the_network_contract_has_them() {
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    let contract = load_system_data_contract(
        SystemDataContract::Dashpay,
        PlatformVersion::get(13).unwrap(),
    )
    .unwrap();
    let wallet = wallet_on_network_with(contract).await;

    let support = wallet
        .identity()
        .dashpay()
        .payment_address_support()
        .await
        .unwrap();

    assert_eq!(support, ProfilePaymentAddressSupport::default());
}

#[tokio::test]
async fn should_report_each_payment_address_the_network_contract_has() {
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    // Protocol version 14's DashPay contract (v2) is the first with the three fields.
    let contract = load_system_data_contract(
        SystemDataContract::Dashpay,
        PlatformVersion::get(14).unwrap(),
    )
    .unwrap();
    let wallet = wallet_on_network_with(contract).await;

    let support = wallet
        .identity()
        .dashpay()
        .payment_address_support()
        .await
        .unwrap();

    assert_eq!(
        support,
        ProfilePaymentAddressSupport {
            core: true,
            platform: true,
            // The shielded address also needs a build that can publish it.
            shielded: cfg!(feature = "shielded"),
        }
    );
}

#[tokio::test]
async fn should_allow_removal_without_contract_activation_but_reject_unsupported_set() {
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    let contract = load_system_data_contract(
        SystemDataContract::Dashpay,
        PlatformVersion::get(13).unwrap(),
    )
    .unwrap();
    let wallet = wallet_on_network_with(contract).await;
    let remove = ProfileUpdate {
        display_name: Some("Alice II".into()),
        core_payment_address: PaymentAddressUpdate::Remove,
        platform_payment_address: PaymentAddressUpdate::Remove,
        shielded_address: PaymentAddressUpdate::Remove,
        ..Default::default()
    };
    wallet
        .identity()
        .dashpay()
        .validate_payment_address_update(&remove)
        .await
        .unwrap();
    let fields = profile_fields(remove).unwrap();
    assert_eq!(fields.display_name.as_deref(), Some("Alice II"));
    assert_eq!(fields.core_payment_address, PaymentAddressUpdate::Remove);
    assert_eq!(
        fields.platform_payment_address,
        PaymentAddressUpdate::Remove
    );
    assert_eq!(fields.shielded_address, PaymentAddressUpdate::Remove);
    // Removal must not bypass activation checks on a simultaneously set field.
    let mixed = ProfileUpdate {
        core_payment_address: PaymentAddressUpdate::Set(vec![0; 21]),
        shielded_address: PaymentAddressUpdate::Remove,
        ..Default::default()
    };
    let error = wallet
        .identity()
        .dashpay()
        .validate_payment_address_update(&mixed)
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("does not support corePaymentAddress"));
}

#[tokio::test]
async fn should_sync_address_only_profile_and_retain_it_in_snapshots() {
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::{platform::DocumentQuery, query_types::Documents};
    use dpp::document::DocumentV0;
    use dpp::identity::IdentityV0;
    use dpp::version::PlatformVersion;

    let owner = Identifier::from([0x61; 32]);
    let key = orchard::keys::SpendingKey::from_bytes([42; 32]).unwrap();
    let raw = orchard::keys::FullViewingKey::from(&key)
        .address_at(19u32, orchard::keys::Scope::External)
        .to_raw_address_bytes();
    let contract = super::super::dashpay_contract().unwrap();
    let query = DocumentQuery::new(contract, "profile")
        .unwrap()
        .with_where(WhereClause {
            field: "$ownerId".into(),
            operator: WhereOperator::In,
            value: Value::Array(vec![owner.into()]),
        })
        .with_order_by(OrderClause {
            field: "$ownerId".into(),
            ascending: true,
        })
        .with_limit(100);
    let document = Document::V0(DocumentV0 {
        id: Identifier::from([0x62; 32]),
        owner_id: owner,
        revision: Some(1),
        properties: [("shieldedAddress".into(), Value::Bytes(raw.to_vec()))].into(),
        ..Default::default()
    });
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(key_wallet::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            query,
            Some([(document.id(), Some(document))].into()),
        )
        .await
        .unwrap();
    let (wm, wallet_id, generation, _) = crate::test_support::funded_wallet_manager(
        key_wallet::account::StandardAccountType::BIP44Account,
    )
    .await;
    let persister: Arc<dyn crate::changeset::PlatformWalletPersistence> =
        Arc::new(crate::wallet::persister::NoPlatformPersistence);
    wm.write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .unwrap()
        .identity_manager
        .add_identity(
            Identity::V0(IdentityV0 {
                id: owner,
                public_keys: Default::default(),
                balance: 0,
                revision: 0,
            }),
            0,
            wallet_id,
            &crate::wallet::persister::WalletPersister::new(wallet_id, persister.clone()),
        )
        .unwrap();
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        wm.clone(),
        Arc::new(crate::events::PlatformEventManager::new(vec![])),
    ));
    let wallet = crate::PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wm.clone(),
        generation,
        Arc::new(tokio::sync::Notify::new()),
        persister,
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    );
    assert_eq!(
        wallet.identity().dashpay().sync_profiles().await.unwrap(),
        1
    );
    let manager = wm.read().await;
    let managed = manager
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap();
    let snapshot = crate::changeset::IdentityEntry::from_managed(managed);
    assert_eq!(
        snapshot.dashpay_profile.unwrap().shielded_address,
        Some(raw.to_vec())
    );
}

#[test]
fn should_ignore_invalid_addresses_without_losing_profile() {
    let profile = profile_from_properties(&std::collections::BTreeMap::from([
        ("displayName".into(), Value::Text("Alice".into())),
        ("shieldedAddress".into(), Value::Bytes(vec![255; 43])),
        ("corePaymentAddress".into(), Value::Bytes(vec![255; 21])),
    ]));
    assert_eq!(profile.display_name.as_deref(), Some("Alice"));
    assert!(profile.shielded_address.is_none());
    assert!(profile.core_payment_address.is_none());
}

#[cfg(feature = "shielded")]
#[test]
fn should_accept_external_addresses_with_nondefault_diversifiers() {
    let keys = crate::wallet::shielded::OrchardKeySet::from_seed(
        &[9; 64],
        key_wallet::Network::Testnet,
        7,
    )
    .unwrap();
    let raw = keys.address_at(19).to_raw_address_bytes();
    assert_ne!(raw, keys.default_address.to_raw_address_bytes());
    let profile = profile_from_properties(&std::collections::BTreeMap::from([(
        "shieldedAddress".into(),
        Value::Bytes(raw.to_vec()),
    )]));
    assert_eq!(profile.shielded_address, Some(raw.to_vec()));
    assert!(crate::validated_shielded_address(&raw[..42]).is_none());
}
