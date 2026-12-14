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
        #[cfg(feature = "shielded")]
        Default::default(),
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
        #[cfg(feature = "shielded")]
        Default::default(),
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

/// A wallet holding the identity `Identifier::default()` with signing
/// keys, on a network at `platform_version`: its DashPay contract is that
/// version's, and the identity's stored profile there has `stored` as its
/// properties.
async fn wallet_with_a_stored_profile_on_a_network_at(
    platform_version: &'static dpp::version::PlatformVersion,
    stored: std::collections::BTreeMap<String, Value>,
) -> Arc<crate::PlatformWallet> {
    use super::super::signing_key::tests::wallet_with_signing_keys_on;
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
    use dash_sdk::{platform::DocumentQuery, Sdk};
    use dpp::document::DocumentV0;
    use dpp::system_data_contracts::load_system_data_contract;

    let owner = Identifier::default();
    let contract =
        load_system_data_contract(SystemDataContract::Dashpay, platform_version).unwrap();
    let query = DocumentQuery::new(Arc::new(contract.clone()), "profile")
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
        properties: stored,
        ..Default::default()
    });
    let mut sdk: Sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(key_wallet::Network::Testnet)
        .with_version(platform_version)
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(SystemDataContract::Dashpay.id(), Some(contract.clone()))
        .await
        .expect("expects the contract read");
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            query,
            Some([(document.id(), Some(document))].into()),
        )
        .await
        .expect("expects the profile read");
    sdk.mock()
        .expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .expect("expects the nonce read");
    wallet_with_signing_keys_on(
        sdk,
        Arc::new(crate::wallet::persister::NoPlatformPersistence),
    )
    .await
}

/// The stored profile of an owner who published a P2SH Platform address.
fn profile_with_an_older_platform_address() -> std::collections::BTreeMap<String, Value> {
    [
        ("displayName".to_string(), Value::Text("Alice".into())),
        (
            "platformPaymentAddress".to_string(),
            Value::Bytes(dpp::address_funds::PlatformAddress::P2sh([1; 20]).to_bytes()),
        ),
    ]
    .into()
}

/// Whether the write went as far as its one broadcast, which the mock
/// refuses: it was built, passed every check made before signing, and was
/// signed.
fn reached_the_broadcast(error: &PlatformWalletError) -> bool {
    format!("{error:?}").contains("BroadcastStateTransitionRequest")
}

/// On a network whose DashPay is v4 (protocol version 16), a profile
/// keeps the P2PKH or P2SH Platform address it holds and cannot change
/// it or publish a new one. The wallet refuses both before anything is
/// signed, with the rule of the network's contract that refuses them, and
/// lets the owner send the stored address back, or replace it with a
/// post-quantum one.
#[tokio::test]
async fn should_refuse_a_new_older_platform_address_before_signing_on_a_dashpay_v4_network() {
    use super::super::signing_key::tests::MismatchedStoredKeys;
    use dpp::address_funds::PlatformAddress;
    use dpp::version::PlatformVersion;

    let owner = Identifier::default();
    let update = |address: PlatformAddress| ProfileUpdate {
        platform_payment_address: PaymentAddressUpdate::Set(address.to_bytes()),
        ..Default::default()
    };

    for (changed_to, kept) in [
        (PlatformAddress::P2sh([2; 20]), false),
        (PlatformAddress::P2pkh([1; 20]), false),
        // The address the profile holds
        (PlatformAddress::P2sh([1; 20]), true),
        (PlatformAddress::P2pqkh([3; 32]), true),
        (PlatformAddress::P2pqsh([3; 32]), true),
    ] {
        let wallet = wallet_with_a_stored_profile_on_a_network_at(
            PlatformVersion::latest(),
            profile_with_an_older_platform_address(),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[]);
        let error = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(&owner, update(changed_to), &signer)
            .await
            .unwrap_err();
        if kept {
            assert!(reached_the_broadcast(&error), "{changed_to:?}: {error:?}");
            assert_eq!(signer.asked(), vec![1], "{changed_to:?}");
        } else {
            assert!(
                error.to_string().contains("platformPaymentAddressKept"),
                "{changed_to:?}: {error}"
            );
            assert!(
                signer.asked().is_empty(),
                "{changed_to:?}: nothing is signed"
            );
        }
    }

    // A new profile has no address to keep.
    for (address, taken) in [
        (PlatformAddress::P2pkh([1; 20]), false),
        (PlatformAddress::P2pqkh([3; 32]), true),
    ] {
        let wallet = wallet_with_a_stored_profile_on_a_network_at(
            PlatformVersion::latest(),
            Default::default(),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[]);
        let error = wallet
            .identity()
            .dashpay()
            .create_profile_with_external_signer(&owner, update(address), &signer)
            .await
            .unwrap_err();
        if taken {
            assert!(reached_the_broadcast(&error), "{address:?}: {error:?}");
        } else {
            assert!(
                error.to_string().contains("platformPaymentAddressKept"),
                "{address:?}: {error}"
            );
            assert!(signer.asked().is_empty(), "{address:?}: nothing is signed");
        }
    }
}

/// This build bundles DashPay v4, and a network still at protocol version
/// 15 has v3: an owner there changes a P2PKH or P2SH Platform address as
/// before, and is told that a post-quantum one has no property yet. The
/// write is judged against the network's contract, not the bundled one.
#[tokio::test]
async fn should_change_an_older_platform_address_on_a_network_before_dashpay_v4() {
    use super::super::signing_key::tests::MismatchedStoredKeys;
    use dpp::address_funds::PlatformAddress;
    use dpp::version::PlatformVersion;

    let owner = Identifier::default();
    let version_15 = PlatformVersion::get(15).unwrap();
    let update = |address: PlatformAddress| ProfileUpdate {
        platform_payment_address: PaymentAddressUpdate::Set(address.to_bytes()),
        ..Default::default()
    };

    let wallet = wallet_with_a_stored_profile_on_a_network_at(
        version_15,
        profile_with_an_older_platform_address(),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[]);
    let error = wallet
        .identity()
        .dashpay()
        .update_profile_with_external_signer(
            &owner,
            update(PlatformAddress::P2pkh([2; 20])),
            &signer,
        )
        .await
        .unwrap_err();
    assert!(reached_the_broadcast(&error), "{error:?}");
    assert_eq!(signer.asked(), vec![1]);

    let wallet = wallet_with_a_stored_profile_on_a_network_at(
        version_15,
        profile_with_an_older_platform_address(),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[]);
    let error = wallet
        .identity()
        .dashpay()
        .update_profile_with_external_signer(
            &owner,
            update(PlatformAddress::P2pqkh([3; 32])),
            &signer,
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not support postQuantumPlatformPaymentAddress yet"),
        "{error}"
    );
    assert!(signer.asked().is_empty());
}

/// The Platform address of a profile is the post-quantum one when the
/// profile has it, and a profile whose only property is that address is a
/// profile, not an absent one.
#[test]
fn should_read_the_post_quantum_platform_address_of_a_profile() {
    use dpp::address_funds::PlatformAddress;

    let post_quantum = PlatformAddress::P2pqsh([3; 32]).to_bytes();
    let older = PlatformAddress::P2pkh([1; 20]).to_bytes();
    let properties = |addresses: &[(&str, &Vec<u8>)]| {
        addresses
            .iter()
            .map(|(property, bytes)| (property.to_string(), Value::Bytes((*bytes).clone())))
            .collect::<std::collections::BTreeMap<String, Value>>()
    };

    let only = cacheable_profile(&properties(&[(
        "postQuantumPlatformPaymentAddress",
        &post_quantum,
    )]))
    .expect("a profile with a post-quantum address alone is present");
    assert_eq!(only.platform_payment_address, Some(post_quantum.clone()));

    let both = profile_from_properties(&properties(&[
        ("postQuantumPlatformPaymentAddress", &post_quantum),
        ("platformPaymentAddress", &older),
    ]));
    assert_eq!(both.platform_payment_address, Some(post_quantum));

    let kept = profile_from_properties(&properties(&[("platformPaymentAddress", &older)]));
    assert_eq!(kept.platform_payment_address, Some(older.clone()));

    // Bytes that are not a post-quantum address do not hide the older one, and
    // are not shown on their own.
    let not_an_address = vec![1; 33];
    let beside = profile_from_properties(&properties(&[
        ("postQuantumPlatformPaymentAddress", &not_an_address),
        ("platformPaymentAddress", &older),
    ]));
    assert_eq!(beside.platform_payment_address, Some(older));
    assert_eq!(
        cacheable_profile(&properties(&[(
            "postQuantumPlatformPaymentAddress",
            &not_an_address
        )])),
        None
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
