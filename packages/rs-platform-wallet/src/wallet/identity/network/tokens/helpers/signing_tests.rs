use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{
    assert_no_usable_key, assert_sent_once_with_the_next_key, identity as identity_with_keys,
    lock_checking_signer, wallet_with_identity, wallet_with_identity_on, wallet_with_signing_keys,
    wallet_with_signing_keys_on, KeyFilter, MismatchedStoredKeys,
};
use crate::{
    error::{PaymentDelivery, SIGNER_KEY_UNAVAILABLE_PREFIX},
    wallet::identity::network::key_selection::tests::{
        bound_key, identity, key, refused_purposes, signature_refusal_of,
    },
};
use dash_sdk::dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dash_sdk::platform::tokens::builders::emergency_action::TokenEmergencyActionTransitionBuilder;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::{
    consensus::{signature::SignatureError, ConsensusError},
    data_contract::{
        associated_token::{
            token_configuration::{v0::TokenConfigurationV0, v1::TokenConfigurationV1},
            token_configuration_item::TokenConfigurationChangeItem,
            token_distribution_key::TokenDistributionType,
        },
        config::DataContractConfig,
        v1::DataContractV1,
        TokenConfiguration,
    },
    data_contracts::SystemDataContract,
    identity::{
        accessors::IdentitySettersV0,
        identity_public_key::{
            accessors::v0::IdentityPublicKeySettersV0, contract_bounds::ContractBounds,
        },
    },
    system_data_contracts::load_system_data_contract,
    ProtocolError,
};
use std::sync::atomic::AtomicUsize;

fn some_contract() -> Arc<DataContract> {
    Arc::new(
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap(),
    )
}

fn transfer_key(security_level: SecurityLevel) -> IdentityPublicKey {
    let mut key = key(1, security_level);
    key.set_purpose(Purpose::TRANSFER);
    key
}

#[tokio::test]
async fn should_accept_an_explicit_transfer_key_for_a_lone_token_transfer_or_claim() {
    let wallet = wallet_with_signing_keys().await;
    let identity = wallet.identity();
    let signer = KeyFilter(|_| true);
    let owner = identifier(1);
    let critical = transfer_key(SecurityLevel::CRITICAL);
    let transfer = identity
        .token_transfer_with_signer(
            some_contract(),
            0,
            owner,
            identifier(2),
            1,
            &critical,
            &signer,
            None,
            None,
        )
        .await
        .err()
        .unwrap();
    assert_matches!(transfer, dash_sdk::Error::DapiClientError(_));
    let claim = identity
        .token_claim_with_signer(
            some_contract(),
            0,
            owner,
            TokenDistributionType::Perpetual,
            &critical,
            &signer,
            None,
            None,
        )
        .await
        .err()
        .unwrap();
    assert_matches!(claim, dash_sdk::Error::DapiClientError(_));
    let high = transfer_key(SecurityLevel::HIGH);
    let transfer = identity
        .token_transfer_with_signer(
            some_contract(),
            0,
            owner,
            identifier(2),
            1,
            &high,
            &signer,
            None,
            None,
        )
        .await
        .err()
        .unwrap();
    assert_matches!(
        signature_refusal_of(&transfer),
        Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
            _
        ))
    );
    let burn = identity
        .token_burn_with_signer(
            some_contract(),
            0,
            owner,
            1,
            &critical,
            &signer,
            None,
            None,
            None,
        )
        .await
        .err()
        .unwrap();
    assert_eq!(refused_purposes(&burn), Some(vec![Purpose::AUTHENTICATION]));
}

#[tokio::test]
async fn should_accept_an_explicit_token_key_of_any_type_platform_verifies() {
    let wallet = wallet_with_signing_keys().await;
    let mut hash160 = key(1, SecurityLevel::CRITICAL);
    hash160.set_key_type(KeyType::ECDSA_HASH160);
    let burn = wallet
        .identity()
        .token_burn_with_signer(
            some_contract(),
            0,
            identifier(1),
            1,
            &hash160,
            &KeyFilter(|_| true),
            None,
            None,
            None,
        )
        .await
        .err()
        .unwrap();
    assert_matches!(burn, dash_sdk::Error::DapiClientError(_));
}

#[tokio::test]
async fn should_refuse_an_explicit_token_key_before_any_network_call() {
    let wallet = wallet_with_signing_keys().await;
    let contract = some_contract();
    let burn = |signing_key: IdentityPublicKey| {
        let wallet = &wallet;
        let contract = Arc::clone(&contract);
        async move {
            wallet
                .identity()
                .token_burn_with_signer(
                    contract,
                    0,
                    identifier(1),
                    1,
                    &signing_key,
                    &KeyFilter(|_| true),
                    None,
                    None,
                    None,
                )
                .await
                .err()
                .unwrap()
        }
    };
    let error = burn(key(1, SecurityLevel::HIGH)).await;
    assert_matches!(
        signature_refusal_of(&error),
        Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
            _
        ))
    );
    let bound_to_one_document_type = bound_key(
        1,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContractDocumentType {
            id: contract.id(),
            document_type_name: "domain".to_string(),
        }),
    );
    let error = burn(bound_to_one_document_type).await;
    assert_matches!(
    &error,
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(consensus))
        if matches!(
            consensus.as_ref(),
            ConsensusError::SignatureError(
                SignatureError::ContractBoundedKeyOutOfBoundsError(_)
            )
        ));
}

#[tokio::test]
async fn should_report_no_usable_token_key_as_a_typed_error() {
    let identity = identity_with_keys(
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        KeyType::ECDSA_SECP256K1,
    );
    let identity_id = identity.id();
    let wallet = wallet_with_identity(identity).await;
    let error = wallet
        .identity()
        .token_resolve_signing_key(
            &identity_id,
            Identifier::default(),
            0,
            &KeyFilter(|_| true),
            TokenTransitionActionType::Burn,
        )
        .await
        .unwrap_err();
    assert_no_usable_key(error, identity_id, SecurityLevel::CRITICAL);
}

#[tokio::test]
async fn should_report_every_accepted_purpose_when_no_token_key_is_usable() {
    let identity = identity_with_keys(
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        KeyType::ECDSA_SECP256K1,
    );
    let identity_id = identity.id();
    let wallet = wallet_with_identity(identity).await;
    let with_transfer = [Purpose::AUTHENTICATION, Purpose::TRANSFER];
    let authentication_only = [Purpose::AUTHENTICATION];
    for (action, expected) in [
        (TokenTransitionActionType::Transfer, &with_transfer[..]),
        (TokenTransitionActionType::Claim, &with_transfer[..]),
        (TokenTransitionActionType::Burn, &authentication_only[..]),
    ] {
        let error = wallet
            .identity()
            .token_resolve_signing_key(
                &identity_id,
                Identifier::default(),
                0,
                &KeyFilter(|_| true),
                action,
            )
            .await
            .unwrap_err();
        assert_matches!(
                &error,
                PlatformWalletError::NoUsableSigningKey { purposes, .. }
                    if purposes.as_slice() == expected,
            "{action:?}: {error:?}");
        let message = error.to_string();
        assert!(message.contains("AUTHENTICATION"), "{message}");
        assert_eq!(
            message.contains("TRANSFER"),
            expected.contains(&Purpose::TRANSFER)
        );
    }
}

async fn wallet_with_group_bound_key(sdk: dash_sdk::Sdk, group: Identifier) -> Arc<PlatformWallet> {
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap();
        managed.identity.add_public_key(
            IdentityPublicKeyV0 {
                id: 3,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::CRITICAL,
                key_type: KeyType::ECDSA_SECP256K1,
                data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                contract_bounds: Some(ContractBounds::ContractGroup { id: group }),
                ..Default::default()
            }
            .into(),
        );
        managed.identity.set_revision(1);
    }
    wallet
}

#[tokio::test]
async fn should_choose_an_unbound_key_without_reading_the_contract_groups() {
    let sdk = dash_sdk::Sdk::new_mock();
    let wallet = wallet_with_group_bound_key(sdk, identifier(0x77)).await;
    let chosen = wallet
        .identity()
        .token_resolve_signing_key(
            &Identifier::default(),
            identifier(0x31),
            0,
            &KeyFilter(|_: &IdentityPublicKey| true),
            TokenTransitionActionType::Burn,
        )
        .await;
    assert_eq!(chosen.as_ref().ok().map(|key| key.id()), Some(1));
}

#[tokio::test]
async fn should_report_a_failed_contract_groups_read_as_not_sent() {
    let sdk = dash_sdk::Sdk::new_mock();
    let wallet = wallet_with_group_bound_key(sdk, identifier(0x77)).await;
    let error = wallet
        .identity()
        .token_resolve_signing_key(
            &Identifier::default(),
            identifier(0x31),
            0,
            &KeyFilter(|key: &IdentityPublicKey| key.id() == 3),
            TokenTransitionActionType::Burn,
        )
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A token write reads its contract before it signs anything: a read that fails, or a contract
/// Platform does not hold, is refused as not sent, and the signer is never asked.
#[tokio::test]
async fn should_refuse_a_token_write_whose_contract_cannot_be_read_as_not_sent() {
    let token_contract_id = identifier(0x31);
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch::<DataContract, _>(token_contract_id, None)
        .await
        .unwrap();
    for (what, sdk) in [
        ("a contract Platform does not hold", sdk),
        ("a contract read that fails", dash_sdk::Sdk::new_mock()),
    ] {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let error = wallet
            .identity()
            .token_update_config_with_external_signer(
                Identifier::default(),
                token_contract_id,
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
                None,
                None,
                &KeyFilter(|_: &IdentityPublicKey| panic!("{what}: must not query the signer")),
            )
            .await
            .map(drop)
            .unwrap_err();

        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent, "{what}");
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::TokenError(_) | PlatformWalletError::Sdk(_),
            "{what}"
        );
    }
}

#[tokio::test]
async fn should_check_token_key_availability_outside_wallet_lock() {
    let wallet = wallet_with_signing_keys().await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .token_resolve_signing_key(
            &Identifier::default(),
            Identifier::default(),
            0,
            &signer,
            TokenTransitionActionType::Burn,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("available to signer"), "{error}");
}

#[test]
fn should_sign_a_token_operation_with_a_key_that_covers_the_whole_contract() {
    use crate::wallet::identity::network::key_selection::tests::{bound_key, identity, key};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;

    let token_contract = identifier(0x70);
    let identity = identity(vec![
        bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContractDocumentType {
                id: token_contract,
                document_type_name: "note".to_string(),
            }),
        ),
        key(2, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(3, SecurityLevel::CRITICAL),
    ]);
    let chosen = token_key_authorized_outright(
        &identity,
        &KeyFilter(|_| true),
        token_contract,
        0,
        &TOKEN_SIGNING_LEVELS,
        &WALLET_SIGNING_KEY_TYPES,
    )
    .unwrap();
    assert_eq!(chosen.map(|key| key.id()), Some(3));
}
#[tokio::test]
async fn should_prefer_an_authentication_key_over_a_transfer_key_for_a_lone_token_transfer() {
    let identity = identity(vec![
        transfer_key(SecurityLevel::CRITICAL),
        key(2, SecurityLevel::CRITICAL),
    ]);
    let identity_id = identity.id();
    let wallet = wallet_with_identity(identity).await;
    let pick = |signer: KeyFilter<fn(&IdentityPublicKey) -> bool>| {
        let wallet = &wallet;
        async move {
            wallet
                .identity()
                .token_resolve_signing_key(
                    &identity_id,
                    Identifier::default(),
                    0,
                    &signer,
                    TokenTransitionActionType::Transfer,
                )
                .await
                .map(|key| key.id())
        }
    };
    assert_eq!(pick(KeyFilter(|_| true)).await.unwrap(), 2);
    let unreachable = pick(KeyFilter(|key| key.purpose() == Purpose::TRANSFER))
        .await
        .unwrap_err();
    assert_matches!(&unreachable, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
            ProtocolError::Generic(message)
        )) if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
            && message.contains("Signing key 2 "));
}

#[tokio::test]
async fn should_sign_a_token_operation_with_a_key_of_a_type_no_emergency_switch_stops() {
    use crate::test_support::signing::{sdk_stopping, wallet_with_identity_on};

    let keys = || {
        identity(vec![
            key(1, SecurityLevel::CRITICAL),
            IdentityPublicKeyV0 {
                id: 2,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                key_type: KeyType::ML_DSA_65,
                data: vec![2; KeyType::ML_DSA_65.default_size()].into(),
                ..Default::default()
            }
            .into(),
        ])
    };
    let identity_id = keys().id();
    let chosen = |wallet: Arc<PlatformWallet>, action| async move {
        wallet
            .identity()
            .token_resolve_signing_key(
                &identity_id,
                Identifier::default(),
                0,
                &KeyFilter(|_| true),
                action,
            )
            .await
            .map(|key| key.id())
    };

    let no_switch = wallet_with_identity(keys()).await;
    assert_eq!(
        chosen(no_switch, TokenTransitionActionType::Transfer)
            .await
            .unwrap(),
        1
    );

    let ecdsa_stopped =
        wallet_with_identity_on(sdk_stopping(KeyType::ECDSA_SECP256K1).await, keys()).await;
    assert_eq!(
        chosen(
            Arc::clone(&ecdsa_stopped),
            TokenTransitionActionType::Transfer
        )
        .await
        .unwrap(),
        2
    );
    assert_eq!(
        chosen(ecdsa_stopped, TokenTransitionActionType::Burn)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn should_pick_a_transfer_key_for_a_token_transfer_or_claim_but_not_for_a_mint_or_burn() {
    let identity = identity_with_keys(
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    let identity_id = identity.id();
    let wallet = wallet_with_identity(identity).await;
    let pick = |action| {
        let wallet = &wallet;
        async move {
            wallet
                .identity()
                .token_resolve_signing_key(
                    &identity_id,
                    Identifier::default(),
                    0,
                    &KeyFilter(|_| true),
                    action,
                )
                .await
        }
    };
    for action in [
        TokenTransitionActionType::Transfer,
        TokenTransitionActionType::Claim,
    ] {
        let chosen = pick(action).await;
        assert_eq!(
            chosen.as_ref().ok().map(|key| key.purpose()),
            Some(Purpose::TRANSFER),
            "{action:?}: {chosen:?}"
        );
    }
    for action in [
        TokenTransitionActionType::Mint,
        TokenTransitionActionType::Burn,
    ] {
        let error = pick(action).await.unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_no_usable_key(error, identity_id, SecurityLevel::CRITICAL);
    }
}

#[tokio::test]
async fn should_sign_a_token_transfer_with_a_covering_group_bound_key_before_a_transfer_key() {
    let token_contract_id = identifier(0x31);
    let group = identifier(0x77);
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(
            token_contract_id,
            Some(ContractGroupMembershipsForContract {
                tokens: BTreeMap::from([(0, BTreeSet::from([group]))]),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let identity = identity(vec![
        transfer_key(SecurityLevel::CRITICAL),
        bound_key(
            3,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup { id: group }),
        ),
    ]);
    let identity_id = identity.id();
    let wallet = wallet_with_identity_on(sdk, identity).await;
    let chosen = wallet
        .identity()
        .token_resolve_signing_key(
            &identity_id,
            token_contract_id,
            0,
            &KeyFilter(|_| true),
            TokenTransitionActionType::Transfer,
        )
        .await;
    assert_eq!(chosen.as_ref().ok().map(|key| key.id()), Some(3));
}

#[test]
fn should_accept_an_explicit_transfer_key_for_a_token_transfer_or_claim_but_not_for_a_mint() {
    let contract = some_contract();
    let check = |action| {
        check_token_signing_key(
            &transfer_key(SecurityLevel::CRITICAL),
            &KeyFilter(|_| true),
            &contract,
            0,
            action,
        )
    };
    for action in [
        TokenTransitionActionType::Transfer,
        TokenTransitionActionType::Claim,
    ] {
        assert!(check(action).is_ok(), "{action:?}");
    }
    let mint = check(TokenTransitionActionType::Mint).unwrap_err();
    assert_eq!(refused_purposes(&mint), Some(vec![Purpose::AUTHENTICATION]));
}

#[tokio::test]
async fn should_sign_external_signer_token_transfers_and_claims_with_a_lone_transfer_key() {
    let contract = some_contract();
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
        .await
        .unwrap();
    let identity = identity_with_keys(
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    let identity_id = identity.id();
    let wallet = wallet_with_identity_on(sdk, identity).await;
    let signer = KeyFilter(|_| true);
    let transfer = wallet
        .identity()
        .token_transfer_with_external_signer(
            identity_id,
            contract.id(),
            0,
            identifier(2),
            1,
            None,
            &signer,
        )
        .await
        .err()
        .unwrap();
    assert_matches!(
        transfer,
        PlatformWalletError::TokenOperationFailed {
            source: dash_sdk::Error::DapiClientError(_),
            ..
        }
    );
    let claim = wallet
        .identity()
        .token_claim_with_external_signer(
            identity_id,
            contract.id(),
            0,
            TokenDistributionType::Perpetual,
            None,
            &signer,
        )
        .await
        .err()
        .unwrap();
    assert_matches!(
        claim,
        PlatformWalletError::TokenOperationFailed {
            source: dash_sdk::Error::DapiClientError(_),
            ..
        }
    );
    let burn = wallet
        .identity()
        .token_burn_with_external_signer(identity_id, contract.id(), 0, 1, None, None, &signer)
        .await
        .err()
        .unwrap();
    assert_no_usable_key(burn, identity_id, SecurityLevel::CRITICAL);
}

/// Available for every key; counts signatures.
#[derive(Debug, Default)]
struct SignatureCounter(AtomicUsize);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SignatureCounter {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(vec![0; 65].into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        unreachable!("a token transition takes no address witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

#[tokio::test]
async fn should_report_a_managed_token_key_that_expires_after_selection_as_not_sent() {
    use crate::wallet::identity::network::key_selection::tests::{identity, ScriptedClock};

    let contract = some_contract();
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
        .await
        .unwrap();
    const EXPIRES_AT: u64 = 1_000_000;
    let identity = identity(vec![
        key(1, SecurityLevel::CRITICAL).with_limits(None, Some(EXPIRES_AT))
    ]);
    let identity_id = identity.id();
    let wallet = wallet_with_identity_on(sdk, identity).await;
    let clock = ScriptedClock::install([Some(EXPIRES_AT - 1), Some(EXPIRES_AT)]);
    let signer = SignatureCounter::default();

    let error = wallet
        .identity()
        .token_transfer_with_external_signer(
            identity_id,
            contract.id(),
            0,
            identifier(2),
            1,
            None,
            &signer,
        )
        .await
        .err()
        .unwrap();

    assert_matches!(
    error.dispatched_source(),
    PlatformWalletError::TokenOperationFailed { source, .. }
        if matches!(
            signature_refusal_of(source),
            Some(SignatureError::PublicKeyExpiredError(_))
        ));
    assert_matches!(
        error.consensus_error(),
        Some(ConsensusError::SignatureError(
            SignatureError::PublicKeyExpiredError(_)
        ))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(signer.0.load(Ordering::Relaxed), 0);
    assert!(clock.remaining() == 0);
}

#[tokio::test]
async fn should_offer_a_group_bound_key_only_when_its_group_holds_the_token() {
    let token_contract_id = identifier(0x31);
    let group = identifier(0x77);
    let other_group = identifier(0x78);
    for (memberships, expected) in [
        (
            ContractGroupMembershipsForContract {
                tokens: BTreeMap::from([(0, BTreeSet::from([group]))]),
                ..Default::default()
            },
            true,
        ),
        (
            ContractGroupMembershipsForContract {
                contract: BTreeSet::from([group]),
                ..Default::default()
            },
            true,
        ),
        (
            ContractGroupMembershipsForContract {
                contract: BTreeSet::from([other_group]),
                tokens: BTreeMap::from([(1, BTreeSet::from([group]))]),
                ..Default::default()
            },
            false,
        ),
    ] {
        let mut sdk = dash_sdk::Sdk::new_mock();
        sdk.mock()
            .expect_fetch(token_contract_id, Some(memberships.clone()))
            .await
            .unwrap();
        let wallet = wallet_with_group_bound_key(sdk, group).await;
        let asked = std::sync::Mutex::new(Vec::new());
        let signer = KeyFilter(|key: &IdentityPublicKey| {
            asked.lock().unwrap().push(key.id());
            key.id() == 3
        });
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                token_contract_id,
                0,
                &signer,
                TokenTransitionActionType::Burn,
            )
            .await;
        assert_eq!(
            chosen.as_ref().ok().map(|key| key.id()),
            expected.then_some(3),
            "{memberships:?}: {chosen:?}"
        );
        let expected_asked: Vec<dpp::identity::KeyID> =
            if expected { vec![1, 2, 3] } else { vec![1, 2] };
        assert_eq!(*asked.lock().unwrap(), expected_asked, "{memberships:?}");
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_choose_the_shielded_deposit_signing_key_for_the_token_being_deposited() {
    use crate::wallet::shielded::OrchardKeySet;

    const SHIELDED_ACCOUNT: u32 = 0;
    let bound_to = Identifier::from(TOKEN_CONTRACT);
    let wallet = wallet_with_signing_keys().await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap();
        managed.identity.add_public_key(
            IdentityPublicKeyV0 {
                id: 3,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::CRITICAL,
                key_type: KeyType::ECDSA_SECP256K1,
                data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                contract_bounds: Some(ContractBounds::SingleContract { id: bound_to }),
                ..Default::default()
            }
            .into(),
        );
        managed.identity.set_revision(1);
    }
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, SHIELDED_ACCOUNT)
        .unwrap()
        .viewing_keys();
    *wallet.shielded().keys.write().await = Some(BTreeMap::from([(SHIELDED_ACCOUNT, keys)]));
    let only_the_bound_key = KeyFilter(|key: &IdentityPublicKey| key.id() == 3);

    let signing_key = wallet
        .token_pool_deposit_keys(
            SHIELDED_ACCOUNT,
            &Identifier::default(),
            &bound_to,
            0,
            TokenTransitionActionType::Shield,
            &only_the_bound_key,
        )
        .await
        .map(|(_, signing_key)| signing_key.id())
        .map_err(|error| error.to_string());
    assert_eq!(signing_key, Ok(3));

    let refused = wallet
        .token_pool_deposit_keys(
            SHIELDED_ACCOUNT,
            &Identifier::default(),
            &identifier(0x32),
            0,
            TokenTransitionActionType::Shield,
            &only_the_bound_key,
        )
        .await
        .map(|(_, signing_key)| signing_key.id())
        .unwrap_err();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
}

const TOKEN_CONTRACT: [u8; 32] = [0x31; 32];

fn token_contract() -> DataContract {
    DataContract::V1(DataContractV1 {
        id: Identifier::from(TOKEN_CONTRACT),
        version: 1,
        owner_id: identifier(0x45),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(PlatformVersion::latest()).unwrap(),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::from([(
            0,
            TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                TokenConfigurationV0::default_most_restrictive(),
                false,
            )),
        )]),
        keywords: vec![],
        description: None,
    })
}

async fn token_wallet() -> Arc<PlatformWallet> {
    let mut sdk = fixtures::latest_sdk();
    let contract = token_contract();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (Identifier::default(), contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

#[tokio::test]
async fn should_send_each_token_operation_once_signed_with_the_next_key() {
    let owner = Identifier::default();
    let other = identifier(0x52);
    let contract_id = Identifier::from(TOKEN_CONTRACT);

    macro_rules! assert_next_key_signs {
        ($name:literal, |$wallet:ident, $signer:ident| $operation:expr) => {{
            let wallet = token_wallet().await;
            let $wallet = wallet.identity();
            let signer = MismatchedStoredKeys::new(&[1]);
            let $signer = &signer;
            let error = $operation
                .await
                .map(drop)
                .expect_err(concat!($name, ": the mock answers no broadcast"));
            assert_sent_once_with_the_next_key(&signer, &[1], 2, &($name, error));
        }};
    }

    assert_next_key_signs!("burn", |wallet, signer| wallet
        .token_burn_with_external_signer(owner, contract_id, 0, 5, None, None, signer));
    assert_next_key_signs!("claim", |wallet, signer| wallet
        .token_claim_with_external_signer(
            owner,
            contract_id,
            0,
            TokenDistributionType::Perpetual,
            None,
            signer
        ));
    assert_next_key_signs!("destroy frozen funds", |wallet, signer| wallet
        .token_destroy_frozen_funds_with_external_signer(
            owner,
            contract_id,
            0,
            other,
            None,
            None,
            signer
        ));
    assert_next_key_signs!("freeze", |wallet, signer| wallet
        .token_freeze_with_external_signer(
            owner,
            contract_id,
            0,
            other,
            None,
            None,
            signer
        ));
    assert_next_key_signs!("mint", |wallet, signer| wallet
        .token_mint_with_external_signer(
            owner,
            contract_id,
            0,
            Some(other),
            5,
            None,
            None,
            signer
        ));
    assert_next_key_signs!("pause", |wallet, signer| wallet
        .token_pause_with_external_signer(owner, contract_id, 0, None, None, signer));
    assert_next_key_signs!("purchase", |wallet, signer| wallet
        .token_purchase_with_external_signer(owner, contract_id, 0, 5, 50, signer));
    assert_next_key_signs!("resume", |wallet, signer| wallet
        .token_resume_with_external_signer(owner, contract_id, 0, None, None, signer));
    assert_next_key_signs!("set price", |wallet, signer| wallet
        .token_set_price_with_external_signer(
            owner,
            contract_id,
            0,
            10,
            None,
            None,
            signer
        ));
    assert_next_key_signs!("transfer", |wallet, signer| wallet
        .token_transfer_with_external_signer(
            owner,
            contract_id,
            0,
            other,
            5,
            None,
            signer
        ));
    assert_next_key_signs!("unfreeze", |wallet, signer| wallet
        .token_unfreeze_with_external_signer(
            owner,
            contract_id,
            0,
            other,
            None,
            None,
            signer
        ));
    assert_next_key_signs!("config update", |wallet, signer| wallet
        .token_update_config_with_external_signer(
            owner,
            contract_id,
            0,
            TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
            None,
            None,
            signer
        ));
    assert_next_key_signs!("config update and refresh", |wallet, signer| wallet
        .token_update_config_and_refresh_with_external_signer(
            owner,
            contract_id,
            0,
            TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
            None,
            None,
            signer
        ));
}

#[tokio::test]
async fn should_end_a_token_operation_unavailable_when_no_key_signs() {
    let wallet = token_wallet().await;
    let signer = MismatchedStoredKeys::new(&[1, 2]);
    let error = wallet
        .identity()
        .token_burn_with_external_signer(
            Identifier::default(),
            Identifier::from(TOKEN_CONTRACT),
            0,
            5,
            None,
            None,
            &signer,
        )
        .await
        .map(drop)
        .unwrap_err();
    assert_eq!(signer.asked(), vec![1, 2]);
    assert_matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                dpp::ProtocolError::Generic(message)
            )) if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX));
}

#[tokio::test]
async fn should_end_a_token_operation_on_a_failed_groups_read_after_passing_keys_over() {
    let wallet = token_wallet().await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .add_public_key(
                IdentityPublicKeyV0 {
                    id: 3,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                    contract_bounds: Some(ContractBounds::ContractGroup {
                        id: identifier(0x77),
                    }),
                    ..Default::default()
                }
                .into(),
            );
    }
    let signer = MismatchedStoredKeys::new(&[1, 2]);
    let error = wallet
        .identity()
        .token_burn_with_external_signer(
            Identifier::default(),
            Identifier::from(TOKEN_CONTRACT),
            0,
            5,
            None,
            None,
            &signer,
        )
        .await
        .map(drop)
        .unwrap_err();
    assert_eq!(signer.asked(), vec![1, 2]);
    assert_matches!(error, PlatformWalletError::RefusedBeforeDispatch { .. });
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_end_with_the_signers_report_when_the_refused_key_stops_being_eligible() {
    use crate::test_support::signing::DisablesAKeyWhileRefusingKey1;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;

    let wallet = token_wallet().await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .public_keys_mut()
            .get_mut(&2)
            .unwrap()
            .set_disabled_at(1);
    }
    let signer = DisablesAKeyWhileRefusingKey1 {
        wallet: Arc::clone(&wallet),
        disables: 1,
        asked: Default::default(),
    };
    let error = wallet
        .identity()
        .token_burn_with_external_signer(
            Identifier::default(),
            Identifier::from(TOKEN_CONTRACT),
            0,
            5,
            None,
            None,
            &signer,
        )
        .await
        .map(drop)
        .unwrap_err();
    assert_eq!(*signer.asked.lock().unwrap(), vec![1]);
    assert_matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                dpp::ProtocolError::Generic(message)
            )) if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// The fetched contract has no token at the minted position: the wallet finds that out
/// before the key check latches the witness, so nothing is built, signed or sent.
#[tokio::test]
async fn should_report_a_managed_mint_at_an_unknown_position_as_not_sent() {
    use crate::error::PaymentDelivery;
    use crate::wallet::identity::network::key_selection::tests::identity;
    use crate::wallet::identity::network::signing_key::tests::wallet_with_identity_on;
    use dpp::tokens::errors::TokenError;

    let contract = some_contract();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
        .await
        .unwrap();
    let identity = identity(vec![key(1, SecurityLevel::CRITICAL)]);
    let identity_id = identity.id();
    let wallet = wallet_with_identity_on(sdk, identity).await;
    let signer = SignatureCounter::default();

    let error = wallet
        .identity()
        .token_mint_with_external_signer(
            identity_id,
            contract.id(),
            0,
            None,
            1,
            None,
            None,
            &signer,
        )
        .await
        .err()
        .expect("the contract has no token at position 0");

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::TokenOperationFailed {
                source: dash_sdk::Error::Protocol(ProtocolError::Token(token_error)),
                ..
            } if matches!(
                **token_error,
                TokenError::TokenNotFoundAtPositionError
                    | TokenError::TokenNotFoundOnContractVersion
            )
        ),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert_eq!(signer.0.load(Ordering::Relaxed), 0);
}

/// The broadcast a pause or a resume of [`token_contract`]'s token by the default identity
/// makes, signed with `key` at the nonce after the stored one.
async fn emergency_action_broadcast(
    builder: TokenEmergencyActionTransitionBuilder,
    key: &IdentityPublicKey,
) -> BroadcastStateTransitionRequest {
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(
            (Identifier::default(), Identifier::from(TOKEN_CONTRACT)),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    builder
        .sign(
            &sdk,
            key,
            &MismatchedStoredKeys::holding_every_key(),
            PlatformVersion::latest(),
        )
        .await
        .unwrap()
        .broadcast_request_for_state_transition()
        .unwrap()
}

/// A pause and a resume are one kind of transition, told apart by the action inside it. The
/// wallet's pause sends a pause and its resume a resume. The step in the evidence is read off
/// the builder that made the transition (`write_step`), so it names the one that was sent.
/// The mock answers no wait, so the returned evidence itself cannot be reached here.
#[tokio::test]
async fn should_send_a_pause_for_a_pause_and_a_resume_for_a_resume() {
    let owner = Identifier::default();
    let contract = Arc::new(token_contract());

    for pausing in [true, false] {
        let mut sdk = fixtures::latest_sdk();
        sdk.mock()
            .expect_fetch(
                (owner, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let key = wallet
            .wallet_manager()
            .read()
            .await
            .info(&wallet.wallet_id())
            .managed(&owner)
            .identity
            .public_keys()
            .values()
            .find(|key| {
                key.purpose() == Purpose::AUTHENTICATION
                    && key.security_level() == SecurityLevel::CRITICAL
            })
            .cloned()
            .expect("a critical authentication key");
        let signer = MismatchedStoredKeys::holding_every_key();

        let identity = wallet.identity();
        let sent = if pausing {
            identity
                .token_pause_with_signer(
                    Arc::clone(&contract),
                    0,
                    owner,
                    &key,
                    &signer,
                    None,
                    None,
                    None,
                )
                .await
        } else {
            identity
                .token_resume_with_signer(
                    Arc::clone(&contract),
                    0,
                    owner,
                    &key,
                    &signer,
                    None,
                    None,
                    None,
                )
                .await
        };
        sent.map(drop).expect_err("the mock answers no broadcast");

        let pause = emergency_action_broadcast(
            TokenEmergencyActionTransitionBuilder::pause(Arc::clone(&contract), 0, owner),
            &key,
        )
        .await;
        let resume = emergency_action_broadcast(
            TokenEmergencyActionTransitionBuilder::resume(Arc::clone(&contract), 0, owner),
            &key,
        )
        .await;
        let pauses_sent = sdk.mock().request_count(&pause).await;
        let resumes_sent = sdk.mock().request_count(&resume).await;
        assert_eq!(
            (pauses_sent, resumes_sent),
            if pausing { (1, 0) } else { (0, 1) },
            "pausing: {pausing}"
        );
    }
}
