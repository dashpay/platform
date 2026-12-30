use super::PayoutResolution::{NoUsableKey, Pays, RuleDisagreement, UnsupportedProtocolVersion};
use super::*;
use crate::wallet::platform_wallet::identity_withdrawal::tests::{
    expect_withdrawal_document, WITHDRAWN_AT_MS,
};
use crate::{
    broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses},
    test_support::{prelude::*, test_platform_wallet_manager_on, NoopTestPersister},
    PaymentDelivery,
};
use dash_sdk::platform::proto::get_status_response::{
    get_status_response_v0::{
        version::{protocol::Drive, Protocol},
        Version,
    },
    GetStatusResponseV0,
};
use dash_sdk::{
    dapi_client::{transport::TransportError, DapiClientError},
    dapi_grpc::tonic::{Code, Status},
    error::StateTransitionBroadcastError,
    platform::{
        proto::GetIdentityNonceRequest,
        transition::{batch::VerifiedTransactionReceipt, broadcast::StateBeforeBlockVerification},
        Query,
    },
};
use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSecretKey as SecretKey};
use dpp::{
    consensus::{
        basic::{
            identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError, BasicError,
            UnsupportedFeatureError,
        },
        ConsensusError,
    },
    identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0,
    identity::PartialIdentity,
    state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1,
    state_transition::proof_result::StateTransitionProofGuarantee,
};
use drive_proof_verifier::block_proof::fixtures::TestQuorum;
use std::{cell::Cell, str::FromStr};

const WITHDRAWN_FROM: [u8; 32] = [0x31; 32];
const WITHDRAWN: u64 = 1_000_000;

fn unavailable() -> dash_sdk::Error {
    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        Status::new(Code::Unavailable, "test"),
    )))
}

fn verdict() -> ConsensusError {
    ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
        UnsupportedFeatureError::new("test".to_string(), 1),
    ))
}

fn broadcast_verdict() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(verdict())))
}

fn wait_verdict() -> dash_sdk::Error {
    dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 1,
        message: "rejected".to_string(),
        cause: Some(verdict()),
        receipt: None,
        state_around_block: None,
    })
}

fn wait_timeout() -> dash_sdk::Error {
    dash_sdk::Error::TimeoutReached(Duration::from_secs(80), "waiting".to_string())
}

/// The block the result wait's proof is of.
fn waited_at() -> ResponseMetadata {
    ResponseMetadata {
        height: 100,
        time_ms: WITHDRAWN_AT_MS,
        ..Default::default()
    }
}

/// A wait answered with a proof of `balance`, and with the receipt of the withdrawal's block
/// when `receipt_code` is given.
fn proved_balance(
    balance: Option<u64>,
    receipt_code: Option<u32>,
) -> TypedWaitResult<StateTransitionProofResult> {
    TypedWaitResult {
        value: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::from(WITHDRAWN_FROM),
            loaded_public_keys: Default::default(),
            balance,
            revision: None,
            not_found_public_keys: Default::default(),
        }),
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: None,
        metadata: waited_at(),
        receipt: receipt_code.map(|code| VerifiedTransactionReceipt {
            block_height: 100,
            code,
            gas_used: 0,
        }),
        state_before_block: StateBeforeBlockVerification::NotInResponse,
    }
}

/// The document read of a case that must not come to one.
async fn no_document_read(_: ResponseMetadata) -> WalletResult<bool> {
    panic!("the document was read")
}

fn signed_withdrawal() -> StateTransition {
    IdentityCreditWithdrawalTransitionV1 {
        identity_id: Identifier::from(WITHDRAWN_FROM),
        amount: WITHDRAWN,
        core_fee_per_byte: DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
        nonce: 4,
        ..Default::default()
    }
    .into()
}

fn payout_script() -> CoreScript {
    CoreScript::new_p2pkh([0x51; 20])
}

fn is_unconfirmed(settled: &WalletResult<Written<u64>>) -> bool {
    matches!(
        settled,
        Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed {
            identity_id,
            amount_credits: WITHDRAWN,
            ..
        }) if *identity_id == Identifier::from(WITHDRAWN_FROM)
    )
}

#[tokio::test]
async fn should_report_a_masternode_withdrawal_unconfirmed_once_a_dispatch_may_have_reached_a_node()
{
    let cases = [
        (
            "a node refused the broadcast, the wait timed out",
            BroadcastDelivery::MaybeDelivered(unavailable()),
            wait_timeout(),
        ),
        (
            "the broadcast was answered with a consensus verdict",
            BroadcastDelivery::MaybeDelivered(broadcast_verdict()),
            wait_timeout(),
        ),
        (
            "admitted, the wait was answered with a consensus verdict",
            BroadcastDelivery::Admitted,
            wait_verdict(),
        ),
        (
            "admitted, the wait timed out",
            BroadcastDelivery::Admitted,
            wait_timeout(),
        ),
    ];
    for (case, delivery, wait_error) in cases {
        let broadcast_answer = match &delivery {
            BroadcastDelivery::MaybeDelivered(e) => Some(e.to_string()),
            _ => None,
        };
        let waited = wait_error.to_string();
        let settled = settle_masternode_withdrawal(
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
            delivery,
            || std::future::ready(Err(wait_error)),
            no_document_read,
        )
        .await;
        let Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed { reason, .. }) = settled
        else {
            panic!("{case}: {settled:?}");
        };
        assert!(reason.contains(&waited), "{case}: {reason}");
        if let Some(answer) = broadcast_answer {
            assert!(reason.contains(&answer), "{case}: {reason}");
        }
    }
}

#[tokio::test]
async fn should_report_a_masternode_withdrawal_failed_only_when_nothing_was_sent() {
    let waited = Cell::new(false);
    let settled = settle_masternode_withdrawal(
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
        BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
            DapiClientError::NoAvailableAddresses,
        )),
        || {
            waited.set(true);
            std::future::ready(Err(wait_timeout()))
        },
        no_document_read,
    )
    .await;
    let error = settled.unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::InvalidIdentityData(_)
    );
    assert!(!waited.get());
}

#[tokio::test]
async fn should_return_the_balance_of_a_masternode_withdrawal_proved_executed() {
    for delivery in [
        BroadcastDelivery::Admitted,
        BroadcastDelivery::MaybeDelivered(unavailable()),
    ] {
        let settled = settle_masternode_withdrawal(
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
            delivery,
            || std::future::ready(Ok(proved_balance(Some(7), Some(0)))),
            no_document_read,
        )
        .await
        .expect("the withdrawal executed");
        // The balance comes back with what the wait established, whole: its receipt proved
        // the execution, and no document was read to add to it.
        assert_eq!(
            settled,
            Written::waited(
                WriteStep::IdentityCreditWithdrawal,
                proved_balance(Some(7), Some(0)).map(|_| 7)
            )
        );
    }
    let settled = settle_masternode_withdrawal(
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
        BroadcastDelivery::Admitted,
        || std::future::ready(Ok(proved_balance(None, Some(0)))),
        no_document_read,
    )
    .await;
    assert!(is_unconfirmed(&settled), "{settled:?}");
}

/// A node can prove the identity's balance whether or not the withdrawal executed: only the
/// withdrawal's document then tells.
#[tokio::test]
async fn should_not_take_a_proved_balance_for_a_masternode_withdrawal_that_executed() {
    let settle = async |receipt_code, document: WalletResult<bool>| {
        settle_masternode_withdrawal(
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
            BroadcastDelivery::Admitted,
            || std::future::ready(Ok(proved_balance(Some(7), receipt_code))),
            async |at: ResponseMetadata| {
                assert_eq!(at, waited_at());
                document
            },
        )
        .await
    };
    // The document shows the execution: the evidence is still the wait's, which holds no
    // receipt, and nothing of the document's read is added to it.
    assert_eq!(
        settle(None, Ok(true))
            .await
            .expect("the withdrawal executed"),
        Written::waited(
            WriteStep::IdentityCreditWithdrawal,
            proved_balance(Some(7), None).map(|_| 7)
        )
    );
    for (receipt_code, document) in [
        (None, Ok(false)),
        (Some(40210), Ok(false)),
        (None, Err(PlatformWalletError::Sdk(unavailable()))),
    ] {
        let settled = settle(receipt_code, document).await;
        assert!(is_unconfirmed(&settled), "{settled:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn should_find_a_masternode_withdrawal_executed_only_by_its_own_document() {
    let earlier_block = ResponseMetadata {
        time_ms: WITHDRAWN_AT_MS - 1,
        ..waited_at()
    };
    for (case, amount, read_height, at, executed) in [
        ("its document", Some(WITHDRAWN), 100, waited_at(), true),
        ("no document", None, 100, waited_at(), false),
        (
            "no document yet, on nodes behind",
            None,
            99,
            waited_at(),
            false,
        ),
        (
            "another amount",
            Some(WITHDRAWN + 1),
            100,
            waited_at(),
            false,
        ),
        (
            "a balance from before",
            Some(WITHDRAWN),
            100,
            earlier_block,
            false,
        ),
    ] {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.set_context_provider(TestQuorum::new()).unwrap();
        expect_withdrawal_document(
            &mut sdk,
            Identifier::from(WITHDRAWN_FROM),
            4,
            &payout_script(),
            amount,
        )
        .await;
        sdk.mock().set_response_height(read_height);
        let found = stored_its_document(&sdk, &signed_withdrawal(), &payout_script(), at).await;
        assert_eq!(found.expect(case), executed, "{case}");
    }
}

#[tokio::test]
async fn should_report_a_masternode_withdrawal_unconfirmed_when_its_node_refuses_the_connection() {
    let transition = signed_withdrawal();

    let (refusing, _port) = sdk_refusing_connections();
    let refused = broadcast_masternode_withdrawal(
        &refusing,
        &transition,
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
        &payout_script(),
    )
    .await;
    assert!(is_unconfirmed(&refused), "{refused:?}");

    let never_sent = broadcast_masternode_withdrawal(
        &sdk_without_addresses(),
        &transition,
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
        &payout_script(),
    )
    .await;
    let never_sent = never_sent.unwrap_err();
    assert_eq!(
        never_sent.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert_matches!(
        never_sent.dispatched_source(),
        PlatformWalletError::InvalidIdentityData(_)
    );
}

/// Test signer: one fixed secp256k1 key regardless of path.
struct FixedKeySigner {
    secret: SecretKey,
}

#[async_trait]
impl CoreSigner for FixedKeySigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
        Ok((
            self.secret
                .sign_recoverable(&sighash)
                .signature()
                .map_err(|e| e.to_string())?,
            self.secret.public_key(),
        ))
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
        Ok(self.secret.public_key())
    }
}

fn fixture() -> (FixedKeySigner, [u8; 20], IdentityPublicKey) {
    let secret = SecretKey::from_bytes(&[0x42u8; 32]).unwrap();
    let pubkey = secret.public_key();
    let hash: [u8; 20] = hash160::Hash::hash(&pubkey.to_compressed()).to_byte_array();
    let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::OWNER,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: BinaryData::new(hash.to_vec()),
        disabled_at: None,
    });
    (FixedKeySigner { secret }, hash, key)
}

#[tokio::test]
async fn should_report_a_withdrawal_refused_before_its_broadcast_as_not_sent() {
    let (signer, hash, _) = fixture();
    let identity_id = Identifier::from(WITHDRAWN_FROM);
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(
            identity_id,
            Some(Identity::V0(IdentityV0 {
                id: identity_id,
                public_keys: Default::default(),
                balance: WITHDRAWN,
                revision: 0,
            })),
        )
        .await
        .unwrap();

    let error = execute_masternode_withdrawal(
        &sdk,
        WITHDRAWN_FROM,
        WITHDRAWN,
        MasternodeWithdrawalKey::Owner,
        hash,
        DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
        None,
        None,
        &signer,
    )
    .await
    .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(message) if message.contains("not broadcasting"));
}

#[tokio::test]
async fn signature_verifies_against_the_identity_key_hash() {
    let (signer, hash, key) = fixture();
    let adapter = DerivedKeyIdentitySigner {
        signer: &signer,
        path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
        expected_key_hash160: hash,
    };
    assert!(adapter.can_sign_with(&key));

    let data = b"identity credit withdrawal signable bytes";
    let signature = adapter.sign(&key, data).await.unwrap();
    assert_eq!(signature.len(), 65);
    let digest = sha256d::Hash::hash(data).to_byte_array();
    dashcore::signer::verify_hash_signature(&digest, signature.as_slice(), &hash).unwrap();
}

#[tokio::test]
async fn refuses_keys_it_does_not_hold() {
    let (signer, hash, _) = fixture();
    let adapter = DerivedKeyIdentitySigner {
        signer: &signer,
        path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
        expected_key_hash160: hash,
    };
    let other = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 7,
        purpose: Purpose::TRANSFER,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: BinaryData::new(vec![0x11u8; 20]),
        disabled_at: None,
    });
    assert!(!adapter.can_sign_with(&other));
    assert!(adapter.sign(&other, b"x").await.is_err());
}

#[tokio::test]
async fn refuses_to_sign_when_the_derived_key_differs() {
    let (signer, _, key) = fixture();
    let adapter = DerivedKeyIdentitySigner {
        signer: &signer,
        path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
        expected_key_hash160: [0x99u8; 20],
    };
    let claimed = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::OWNER,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: BinaryData::new(vec![0x99u8; 20]),
        disabled_at: None,
    });
    let err = adapter.sign(&claimed, b"x").await.unwrap_err().to_string();
    assert!(err.contains("does not match"), "{err}");
    let _ = key;
}

#[test]
fn owner_key_path_is_dip3_owner_base_plus_normal_index() {
    let mainnet = provider_owner_key_path(Network::Mainnet, 4).unwrap();
    assert_eq!(mainnet.to_string(), "m/9'/5'/3'/2'/4");
    let testnet = provider_owner_key_path(Network::Testnet, 0).unwrap();
    assert_eq!(testnet.to_string(), "m/9'/1'/3'/2'/0");
}

#[test]
fn keys_flags() {
    let none = MasternodeWithdrawalKeys {
        owner_key: None,
        transfer_key: None,
        payout_address: None,
        payout_key_hash160: None,
    };
    assert!(!none.can_withdraw());
    assert!(!none.can_choose_destination());

    let owner_only = MasternodeWithdrawalKeys {
        owner_key: Some((0, DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap())),
        ..none.clone()
    };
    assert!(owner_only.can_withdraw());
    assert!(!owner_only.can_choose_destination());

    let transfer = MasternodeWithdrawalKeys {
        transfer_key: Some(DerivationPath::from_str("m/44'/1'/0'/0/3").unwrap()),
        ..none
    };
    assert!(transfer.can_withdraw());
    assert!(transfer.can_choose_destination());
}

#[tokio::test]
async fn should_refuse_an_owner_key_withdrawal_to_a_chosen_address_before_any_request() {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let (signer, hash, _) = fixture();
    let keys = MasternodeWithdrawalKeys {
        owner_key: Some((0, DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap())),
        transfer_key: None,
        payout_address: None,
        payout_key_hash160: None,
    };
    let request = MasternodeWithdrawalRequest {
        pro_tx_hash: [0x5A; 32],
        owner_key_hash: Some(hash),
        amount_credits: WITHDRAWN,
        signing_key: MasternodeWithdrawalKey::Owner,
        destination: Some(DashAddress::dummy(Network::Testnet, 1)),
    };

    let result = wallet.masternode_withdraw(request, &keys, &signer).await;
    assert_matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("destination cannot be chosen"));
}

#[tokio::test]
async fn should_refuse_a_withdrawal_key_platform_would_refuse() {
    use crate::wallet::identity::network::signature_refusal_of;
    use dpp::consensus::signature::SignatureError;

    let pro_tx_hash = [0x5A; 32];
    let mut id_bytes = pro_tx_hash;
    id_bytes.reverse();
    let identity_id = Identifier::from(id_bytes);
    let withdraw = |key: IdentityPublicKey, destination: Option<DashAddress>| async move {
        let (signer, hash, _) = fixture();
        let identity: Identity = IdentityV0 {
            id: identity_id,
            public_keys: [
                (key.id(), key),
                (1, payout_key(1, KeyType::ECDSA_HASH160, false)),
            ]
            .into_iter()
            .collect(),
            balance: 1_000_000,
            revision: 0,
        }
        .into();
        let mut sdk = dash_sdk::Sdk::new_mock();
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(identity_id, Some(identity))
            .await
            .unwrap();
        execute_masternode_withdrawal(
            &sdk,
            pro_tx_hash,
            1,
            MasternodeWithdrawalKey::Owner,
            hash,
            DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
            destination,
            Some(CoreScript::new_p2pkh([1; 20]).as_bytes()),
            &signer,
        )
        .await
    };
    // Every refusal here happens before dispatch: assert that class, then
    // judge the error it wraps.
    fn refused(result: &WalletResult<Written<u64>>) -> Option<&PlatformWalletError> {
        let error = result.as_ref().err()?;
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_matches!(error, PlatformWalletError::RefusedBeforeDispatch { .. });
        Some(error.dispatched_source())
    }
    let (_, _, owner_key) = fixture();

    let mut disabled = owner_key.clone();
    disabled.set_disabled_at(1);
    let result = withdraw(disabled, None).await;
    assert_matches!(
        refused(&result),
        Some(PlatformWalletError::InvalidIdentityData(message)) if message.contains("no OWNER key")
    );

    let mut wrong_level = owner_key.clone();
    wrong_level.set_security_level(SecurityLevel::HIGH);
    let result = withdraw(wrong_level, None).await;
    assert_matches!(refused(&result), Some(PlatformWalletError::Sdk(error))
        if matches!(signature_refusal_of(error), Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(_))));

    for key in [
        owner_key.clone(),
        owner_key.clone().with_limits(None, Some(1)),
    ] {
        let destination = DashAddress::dummy(Network::Testnet, 1);
        let expected = ConsensusError::from(
            WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(
                CoreScript::new(destination.script_pubkey()),
                key.id(),
            ),
        );
        let result = withdraw(key, Some(destination)).await;
        assert_matches!(refused(&result), Some(PlatformWalletError::Sdk(error))
                if error.consensus_error() == Some(&expected));
    }

    let result = withdraw(owner_key, None).await;
    assert_matches!(
            refused(&result),
            Some(PlatformWalletError::InvalidIdentityData(message))
                if message.starts_with("masternode withdrawal failed")
                    && message.contains("GetIdentityNonce"));
}

fn payout_key(id: u32, key_type: KeyType, disabled: bool) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose: Purpose::TRANSFER,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type,
        read_only: true,
        data: BinaryData::new(vec![id as u8; 20]),
        disabled_at: disabled.then_some(1),
    }
    .into()
}

#[tokio::test]
async fn should_check_the_registered_payout_before_requesting_an_owner_nonce() {
    let p2pkh = CoreScript::new_p2pkh([1; 20]);
    let p2sh = CoreScript::new_p2sh([1; 20]);
    let stale = CoreScript::new_p2pkh([2; 20]);
    for (key_type, expected, allowed) in [
        (Some(KeyType::ECDSA_HASH160), Some(&p2sh), false),
        (Some(KeyType::BIP13_SCRIPT_HASH), Some(&p2sh), true),
        (Some(KeyType::ECDSA_HASH160), Some(&p2pkh), true),
        (Some(KeyType::ECDSA_HASH160), Some(&stale), false),
        (Some(KeyType::ECDSA_HASH160), None, false),
        (None, Some(&p2pkh), false),
    ] {
        let (signer, hash, owner) = fixture();
        let mut keys = BTreeMap::from([(owner.id(), owner)]);
        if let Some(kind) = key_type {
            keys.insert(1, payout_key(1, kind, false));
        }
        let identity = fixtures::identity(Identifier::from(WITHDRAWN_FROM), keys);
        let mut sdk = mock_testnet();
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(identity.id(), Some(identity))
            .await
            .unwrap();
        let (manager, wallet_id) =
            test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
        let wallet = manager.registered_wallet(&wallet_id).await;
        let keys = MasternodeWithdrawalKeys {
            owner_key: Some((0, provider_owner_key_path(Network::Testnet, 0).unwrap())),
            transfer_key: None,
            payout_address: expected.map(|script| {
                DashAddress::from_script(script, Network::Testnet)
                    .unwrap()
                    .to_string()
            }),
            payout_key_hash160: None,
        };
        let request = MasternodeWithdrawalRequest {
            pro_tx_hash: WITHDRAWN_FROM,
            owner_key_hash: Some(hash),
            amount_credits: WITHDRAWN,
            signing_key: MasternodeWithdrawalKey::Owner,
            destination: None,
        };
        let error = wallet
            .masternode_withdraw(request, &keys, &signer)
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        // The mock has no nonce response. Only an accepted payout reaches that request.
        let (PlatformWalletError::InvalidIdentityData(message)
        | PlatformWalletError::InvalidParameter(message)) = error.dispatched_source()
        else {
            panic!("{error:?}");
        };
        if allowed {
            assert!(message.contains("GetIdentityNonce"), "{message}");
        } else {
            assert!(
                message.contains("payout"),
                "{key_type:?} {expected:?}: {message}"
            );
        }
    }
}

#[test]
fn should_resolve_payout_by_varint_order_then_numeric_fallback_within_six_keys() {
    let resolve = |ids: &[(u32, bool)]| {
        let keys = ids
            .iter()
            .map(|&(id, disabled)| (id, payout_key(id, KeyType::ECDSA_HASH160, disabled)))
            .collect();
        drive_payout_script(&fixtures::identity(identifier(1), keys), PayoutRule::Legacy)
    };
    // 255 = ff 01, 254 = fe 01, 256 = 80 02.
    assert_eq!(
        resolve(&[(255, false), (256, false)]),
        Pays(CoreScript::new_p2pkh([255; 20]))
    );
    assert_eq!(
        resolve(&[(255, true), (254, false), (256, false)]),
        Pays(CoreScript::new_p2pkh([0; 20]))
    );
    let mut ids = vec![
        (1, false),
        (2, true),
        (3, true),
        (4, true),
        (5, true),
        (6, true),
    ];
    assert_eq!(resolve(&ids), Pays(CoreScript::new_p2pkh([1; 20])));
    ids.push((7, true));
    assert_eq!(resolve(&ids), NoUsableKey);
    let keys = BTreeMap::from([
        (1, payout_key(1, KeyType::ECDSA_HASH160, false)),
        (2, payout_key(2, KeyType::ECDSA_SECP256K1, false)),
    ]);
    assert_eq!(
        drive_payout_script(&fixtures::identity(identifier(1), keys), PayoutRule::Legacy),
        NoUsableKey
    );
}

fn withdrawal_limit() -> u16 {
    PlatformVersion::latest()
        .system_limits
        .max_transfer_keys_read_for_withdrawal
        .unwrap()
}

#[test]
fn should_refuse_unknown_versions_even_when_both_rules_pay_the_same_script() {
    let latest = PlatformVersion::latest().protocol_version;
    let future = latest + 1;
    let identity = fixtures::identity(
        identifier(1),
        BTreeMap::from([(1, payout_key(1, KeyType::ECDSA_HASH160, false))]),
    );
    assert_eq!(
        drive_payout_script(&identity, PayoutRule::RequireAgreement),
        Pays(CoreScript::new_p2pkh([1; 20]))
    );
    for proved in [0, future] {
        let rule = PayoutRule::select(proved, proved, None);
        assert_eq!(rule, PayoutRule::Unsupported);
        assert_eq!(
            drive_payout_script(&identity, rule),
            UnsupportedProtocolVersion
        );
    }
    for proved in [15, latest] {
        assert_eq!(
            PayoutRule::select(proved, future, None),
            PayoutRule::Unsupported
        );
        for (current, next_epoch) in [(future, proved), (proved, future)] {
            let status = DriveProtocolVersions {
                current,
                next_epoch,
            };
            assert_eq!(
                PayoutRule::select(proved, proved, Some(status)),
                PayoutRule::Unsupported
            );
        }
    }
}

#[test]
fn should_only_use_a_single_rule_when_the_proof_establishes_the_latest_rule() {
    let latest = PlatformVersion::latest().protocol_version;
    let status = |current, next_epoch| {
        Some(DriveProtocolVersions {
            current,
            next_epoch,
        })
    };
    for reported in [
        None,
        status(latest, 0),
        status(0, latest),
        status(latest, latest),
        status(15, 15),
    ] {
        assert_eq!(
            PayoutRule::select(latest, latest, reported),
            PayoutRule::Capped(withdrawal_limit()),
            "{reported:?}"
        );
    }
    for (proved, verified, reported) in [
        (14, 14, status(14, 15)),
        (15, 15, status(15, 15)),
        (15, latest, status(15, 15)),
        (15, 15, None),
        (15, 15, status(15, 0)),
        (15, 15, status(15, latest)),
        (15, 15, status(latest, latest)),
    ] {
        assert_eq!(
            PayoutRule::select(proved, verified, reported),
            PayoutRule::RequireAgreement,
            "{proved} {verified} {reported:?}"
        );
    }
}

#[test]
fn should_parse_current_and_next_epoch_even_when_next_epoch_is_unspecified() {
    let latest = PlatformVersion::latest().protocol_version;
    for (current, next_epoch) in [(15, latest), (latest, 0)] {
        let response = GetStatusResponseV0 {
            version: Some(Version {
                protocol: Some(Protocol {
                    drive: Some(Drive {
                        current,
                        next_epoch,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            parse_drive_protocol_versions(&GetStatusResponse {
                version: Some(get_status_response::Version::V0(response))
            }),
            Some(DriveProtocolVersions {
                current,
                next_epoch
            })
        );
    }
}

#[test]
fn should_ignore_status_without_drive_protocol_information() {
    assert_eq!(
        parse_drive_protocol_versions(&GetStatusResponse::default()),
        None
    );
    for version in [
        None,
        Some(Version::default()),
        Some(Version {
            protocol: Some(Protocol::default()),
            ..Default::default()
        }),
    ] {
        let response = GetStatusResponseV0 {
            version,
            ..Default::default()
        };
        assert_eq!(
            parse_drive_protocol_versions(&GetStatusResponse {
                version: Some(get_status_response::Version::V0(response))
            }),
            None
        );
    }
}

#[test]
fn should_mirror_drive_at_the_window_varint_limit_and_key_type_boundaries() {
    let max = u32::from(withdrawal_limit());
    let hash = KeyType::ECDSA_HASH160;
    let pays = |id| Pays(CoreScript::new_p2pkh([id as u8; 20]));
    let script = Pays(CoreScript::new_p2sh([1; 20]));
    // End the limit vectors at the varint discontinuity even with a smaller cap.
    let start = 256 - max;
    for (ids, enabled, last_type, legacy, capped, both) in [
        (0..=6, &[1][..], hash, pays(1), pays(1), pays(1)),
        (0..=7, &[1], hash, NoUsableKey, pays(1), RuleDisagreement),
        (
            249..=256,
            &[256],
            hash,
            NoUsableKey,
            pays(256),
            RuleDisagreement,
        ),
        (
            255..=256,
            &[255, 256],
            hash,
            pays(255),
            pays(256),
            RuleDisagreement,
        ),
        (255..=256, &[256], hash, pays(256), pays(256), pays(256)),
        (start..=255, &[255], hash, pays(255), pays(255), pays(255)),
        (
            start..=256,
            &[256],
            hash,
            NoUsableKey,
            NoUsableKey,
            NoUsableKey,
        ),
        (
            0..=1,
            &[1],
            KeyType::BIP13_SCRIPT_HASH,
            script.clone(),
            script.clone(),
            script,
        ),
        (
            0..=1,
            &[0, 1],
            KeyType::ECDSA_SECP256K1,
            NoUsableKey,
            NoUsableKey,
            NoUsableKey,
        ),
        (
            start..=256,
            &[255],
            hash,
            pays(255),
            NoUsableKey,
            RuleDisagreement,
        ),
        (0..=1, &[], hash, NoUsableKey, NoUsableKey, NoUsableKey),
    ] {
        let keys = ids
            .clone()
            .map(|id| {
                let kind = if id == *ids.end() { last_type } else { hash };
                (id, payout_key(id, kind, !enabled.contains(&id)))
            })
            .collect();
        let identity = fixtures::identity(identifier(1), keys);
        let stable = DriveProtocolVersions {
            current: 15,
            next_epoch: 15,
        };
        for (rule, expected) in [
            (PayoutRule::Legacy, &legacy),
            (PayoutRule::Capped(withdrawal_limit()), &capped),
            (PayoutRule::select(15, 15, Some(stable)), &both),
            (PayoutRule::RequireAgreement, &both),
            (PayoutRule::Unsupported, &UnsupportedProtocolVersion),
        ] {
            assert_eq!(
                &drive_payout_script(&identity, rule),
                expected,
                "{ids:?} {enabled:?} {rule:?}"
            );
        }
    }
}

#[test]
fn should_compare_scripts_even_when_different_keys_share_the_same_hash() {
    for (kind, expected) in [
        (
            KeyType::ECDSA_HASH160,
            Pays(CoreScript::new_p2pkh([255; 20])),
        ),
        (KeyType::BIP13_SCRIPT_HASH, RuleDisagreement),
    ] {
        let mut higher = payout_key(256, kind, false);
        higher.set_data(BinaryData::new(vec![255; 20]));
        let keys = BTreeMap::from([
            (255, payout_key(255, KeyType::ECDSA_HASH160, false)),
            (256, higher),
        ]);
        let identity = fixtures::identity(identifier(1), keys);
        assert_eq!(
            drive_payout_script(&identity, PayoutRule::RequireAgreement),
            expected
        );
    }
}

#[test]
fn should_reject_an_identity_without_transfer_keys_under_known_rules() {
    let (_, _, owner) = fixture();
    let identity = fixtures::identity(identifier(1), BTreeMap::from([(owner.id(), owner)]));
    for rule in [
        PayoutRule::Legacy,
        PayoutRule::Capped(withdrawal_limit()),
        PayoutRule::RequireAgreement,
    ] {
        assert_eq!(drive_payout_script(&identity, rule), NoUsableKey);
    }
}

#[tokio::test]
async fn should_check_the_proved_payout_before_an_owner_nonce_when_status_is_unavailable() {
    let latest = PlatformVersion::latest().protocol_version;
    for (proved, ids, payout, refusal) in [
        (15, vec![1], 1, None),
        (15, vec![255, 256], 255, Some("retry after the upgrade")),
        (15, vec![255, 256], 256, Some("retry after the upgrade")),
        (15, vec![], 1, Some("no usable payout key")),
        (latest, vec![255, 256], 256, None),
        (latest, vec![255, 256], 255, Some("different script")),
        (latest + 1, vec![1], 1, Some("update your wallet")),
    ] {
        let (signer, hash, owner) = fixture();
        let mut keys = BTreeMap::from([(owner.id(), owner)]);
        for id in ids {
            keys.insert(id, payout_key(id, KeyType::ECDSA_HASH160, false));
        }
        let identity = fixtures::identity(Identifier::from(WITHDRAWN_FROM), keys);
        let mut sdk = mock_testnet();
        sdk.mock()
            .set_response_protocol_version(proved)
            .expect_fetch::<Identity, Identifier>(identity.id(), Some(identity))
            .await
            .unwrap();
        let error = execute_masternode_withdrawal(
            &sdk,
            WITHDRAWN_FROM,
            WITHDRAWN,
            MasternodeWithdrawalKey::Owner,
            hash,
            provider_owner_key_path(Network::Testnet, 0).unwrap(),
            None,
            Some(CoreScript::new_p2pkh([payout as u8; 20]).as_bytes()),
            &signer,
        )
        .await
        .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        let nonce: GetIdentityNonceRequest = Identifier::from(WITHDRAWN_FROM)
            .query(&sdk.query_settings())
            .unwrap();
        let status: GetStatusRequest = GetStatusRequestV0 {}.into();
        assert_eq!(
            sdk.mock().request_count(&nonce).await,
            usize::from(refusal.is_none())
        );
        assert_eq!(sdk.mock().request_count(&status).await, 1);
        let message = error.dispatched_source().to_string();
        assert!(
            message.contains(refusal.unwrap_or("GetIdentityNonce")),
            "{proved} {message}"
        );
    }
}
