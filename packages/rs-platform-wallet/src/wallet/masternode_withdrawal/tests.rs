use super::*;
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::tonic::{Code, Status};
use dash_sdk::error::StateTransitionBroadcastError;
use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSecretKey as SecretKey};
use dpp::consensus::basic::identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError;
use dpp::consensus::basic::{BasicError, UnsupportedFeatureError};
use dpp::consensus::ConsensusError;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{PartialIdentity, Purpose, SecurityLevel};
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use std::cell::Cell;
use std::str::FromStr;

/// The identity the withdrawal tests withdraw from, and the amount.
const WITHDRAWN_FROM: [u8; 32] = [0x31; 32];
const WITHDRAWN: u64 = 1_000_000;

/// A node's refusal of a dispatch, as an offline or overloaded endpoint
/// answers one.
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

/// A consensus verdict as a broadcast returns one.
fn broadcast_verdict() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(verdict())))
}

/// A consensus verdict as the result wait returns one.
fn wait_verdict() -> dash_sdk::Error {
    dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 1,
        message: "rejected".to_string(),
        cause: Some(verdict()),
    })
}

fn wait_timeout() -> dash_sdk::Error {
    dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(80), "waiting".to_string())
}

fn proved_balance(balance: Option<u64>) -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
        id: Identifier::from(WITHDRAWN_FROM),
        loaded_public_keys: Default::default(),
        balance,
        revision: None,
        not_found_public_keys: Default::default(),
    })
}

fn is_unconfirmed(settled: &Result<u64, PlatformWalletError>) -> bool {
    matches!(
        settled,
        Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed {
            identity_id,
            amount_credits: WITHDRAWN,
            ..
        }) if *identity_id == Identifier::from(WITHDRAWN_FROM)
    )
}

/// Once a dispatch may have reached a node, a withdrawal whose result is
/// not proved is unconfirmed, never failed: a node's refusal of the
/// broadcast and a consensus verdict on either call included, as no proof
/// backs an endpoint's answer and a retry signs a second withdrawal. The
/// reason keeps what the wait and the broadcast were answered with.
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

/// Only a withdrawal whose transition never left the wallet is an
/// ordinary failure, reported `NotSent`, and nothing waits for its
/// result.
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
    )
    .await;
    let error = settled.expect_err("a withdrawal never sent must fail");
    assert_eq!(
        error.payment_delivery(),
        crate::error::PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(_)
        ),
        "{error:?}"
    );
    assert!(!waited.get(), "nothing was sent, so nothing is waited for");
}

/// A proved result returns the identity's remaining balance, whatever the
/// broadcast answered; a proof that carries no balance leaves the
/// withdrawal unconfirmed.
#[tokio::test]
async fn should_return_a_masternode_withdrawal_s_proved_balance() {
    for delivery in [
        BroadcastDelivery::Admitted,
        BroadcastDelivery::MaybeDelivered(unavailable()),
    ] {
        let settled = settle_masternode_withdrawal(
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
            delivery,
            || std::future::ready(Ok(proved_balance(Some(7)))),
        )
        .await;
        assert!(matches!(settled, Ok(7)), "{settled:?}");
    }
    let settled = settle_masternode_withdrawal(
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
        BroadcastDelivery::Admitted,
        || std::future::ready(Ok(proved_balance(None))),
    )
    .await;
    assert!(is_unconfirmed(&settled), "{settled:?}");
}

/// The broadcast of a signed withdrawal through a network SDK: a node that
/// refuses the connection leaves it unconfirmed, as a transport failure
/// cannot show that nothing was sent, and an SDK with no address to send
/// to leaves it failed.
#[tokio::test]
async fn should_report_a_masternode_withdrawal_unconfirmed_when_its_node_refuses_the_connection() {
    let transition: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id: Identifier::from(WITHDRAWN_FROM),
        amount: WITHDRAWN,
        nonce: 4,
        ..Default::default()
    }
    .into();

    let (refusing, _port) = sdk_refusing_connections();
    let refused = broadcast_masternode_withdrawal(
        &refusing,
        &transition,
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
    )
    .await;
    assert!(is_unconfirmed(&refused), "{refused:?}");

    let never_sent = broadcast_masternode_withdrawal(
        &sdk_without_addresses(),
        &transition,
        Identifier::from(WITHDRAWN_FROM),
        WITHDRAWN,
    )
    .await;
    let never_sent = never_sent.expect_err("nothing was sent");
    assert_eq!(
        never_sent.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert!(
        matches!(
            never_sent.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(_)
        ),
        "{never_sent:?}"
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
    let secret = SecretKey::from_bytes(&[0x42u8; 32]).expect("valid scalar");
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

/// A withdrawal refused before its broadcast (here the masternode
/// identity holds no key matching the wallet's) is `NotSent`, keeping its
/// diagnostic, whatever its variant would say after a dispatch.
#[tokio::test]
async fn should_report_a_withdrawal_refused_before_its_broadcast_as_not_sent() {
    use dpp::identity::v0::IdentityV0;
    let (signer, hash, _) = fixture();
    let identity_id = Identifier::from(WITHDRAWN_FROM);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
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
        .expect("set the identity fetch expectation");

    let error = execute_masternode_withdrawal(
        &sdk,
        WITHDRAWN_FROM,
        WITHDRAWN,
        MasternodeWithdrawalKey::Owner,
        hash,
        DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
        None,
        &signer,
    )
    .await
    .expect_err("no key of the identity matches");

    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(message) if message.contains("not broadcasting")
        ),
        "{error:?}"
    );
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
    let signature = adapter.sign(&key, data).await.expect("signs");
    assert_eq!(signature.len(), 65);
    // Same contract as `dashcore::signer::verify_hash_signature`: recover
    // from double-SHA256(data) and compare hash160s.
    let digest = sha256d::Hash::hash(data).to_byte_array();
    dashcore::signer::verify_hash_signature(&digest, signature.as_slice(), &hash)
        .expect("recoverable signature matches the identity key hash");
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
    // Expect a different hash than the signer's key actually derives.
    let adapter = DerivedKeyIdentitySigner {
        signer: &signer,
        path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
        expected_key_hash160: [0x99u8; 20],
    };
    // `key` carries the signer's real hash, so `matches` is false and
    // nothing is signed; rebuild a key that claims the wrong hash to
    // reach the post-derivation binding check.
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
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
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
    assert!(
        matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("destination cannot be chosen")),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_withdrawal_key_platform_would_refuse() {
    use crate::wallet::identity::network::signature_refusal_of;
    use dpp::consensus::signature::SignatureError;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::v0::IdentityV0;

    let pro_tx_hash = [0x5A; 32];
    let mut id_bytes = pro_tx_hash;
    id_bytes.reverse();
    let identity_id = Identifier::from(id_bytes);
    let withdraw = |key: IdentityPublicKey, destination: Option<DashAddress>| async move {
        let (signer, hash, _) = fixture();
        let identity: Identity = IdentityV0 {
            id: identity_id,
            public_keys: [(key.id(), key)].into_iter().collect(),
            balance: 1_000_000,
            revision: 0,
        }
        .into();
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
            &signer,
        )
        .await
    };
    // Every refusal here happens before dispatch: assert that class, then
    // judge the error it wraps.
    fn refused(result: &Result<u64, PlatformWalletError>) -> Option<&PlatformWalletError> {
        let error = result.as_ref().err()?;
        assert_eq!(
            error.payment_delivery(),
            crate::PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert!(
            matches!(error, PlatformWalletError::RefusedBeforeDispatch { .. }),
            "{error:?}"
        );
        Some(error.dispatched_source())
    }
    let refusal = |result: &Result<u64, PlatformWalletError>| match refused(result) {
        Some(PlatformWalletError::Sdk(error)) => signature_refusal_of(error).cloned(),
        _ => None,
    };
    let (_, _, owner_key) = fixture();

    let mut disabled = owner_key.clone();
    disabled.set_disabled_at(1);
    let result = withdraw(disabled, None).await;
    assert!(
        matches!(
            refusal(&result),
            Some(SignatureError::PublicKeyIsDisabledError(_))
        ),
        "{result:?}"
    );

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
        assert!(
            matches!(refused(&result), Some(PlatformWalletError::Sdk(error))
                if error.consensus_error() == Some(&expected)),
            "an OWNER key cannot withdraw to a chosen address: {result:?}"
        );
    }

    // The mock answers only the identity fetch, so a key that passes the check fails at
    // the next request, the nonce fetch.
    let result = withdraw(owner_key, None).await;
    assert!(
        matches!(
            refused(&result),
            Some(PlatformWalletError::InvalidIdentityData(message))
                if message.starts_with("masternode withdrawal failed")
                    && message.contains("GetIdentityNonce")
        ),
        "a CRITICAL ECDSA_HASH160 OWNER key passes and the withdrawal goes on: {result:?}"
    );
}
