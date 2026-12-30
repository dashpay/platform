use super::checks::{invalid_transfer, latest, p2pkh, sdk, skipped};
#[cfg(feature = "shielded")]
use super::shielded::bundle;
use crate::platform::documents::transitions::DocumentTransferTransitionBuilder;
use crate::platform::tokens::builders::mint::TokenMintTransitionBuilder;
use crate::platform::transition::put_contract::PutContract;
use crate::platform::transition::put_document::PutDocument;
use crate::platform::transition::vote::PutVote;
use crate::platform::transition::{
    address_credit_withdrawal::WithdrawAddressFunds, contract_fee_claim::ClaimContractFees,
    contract_user_moderation::ModerateContractUser, put_identity::PutIdentity,
    top_up_identity_from_addresses::TopUpIdentityFromAddresses, transfer::TransferToIdentity,
    transfer_address_funds::TransferAddressFunds, transfer_to_addresses::TransferToAddresses,
    update_identity_key_limits::UpdateIdentityKeyLimits, validation::PlaceholderSigner,
    withdraw_from_identity::WithdrawFromIdentity,
};
#[cfg(feature = "shielded")]
use crate::platform::transition::{shield::ShieldFunds, shield_from_identity::ShieldFromIdentity};
use crate::sdk::protocol_gate_tests::{answer_probe, mock_sdk, probes};
use crate::sdk::put_test_support::{CountingSigner, FixedAddressWitnesses, PutFixture};
use crate::{Error, SdkBuilder};
use dpp::address_funds::{
    AddressFundsFeeStrategyStep::DeductFromInput, AddressWitness, PlatformAddress,
};
use dpp::consensus::basic::state_transition::TransitionNoOutputsError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::group::{GroupStateTransitionInfo, GroupStateTransitionInfoStatus};
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{accessors::IdentityGettersV0, signer::Signer, Identity, IdentityPublicKey};
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::{
    address_funds_transfer_transition::{
        methods::AddressFundsTransferTransitionMethodsV0, AddressFundsTransferTransition,
    },
    contract_user_moderation_transition::ContractUserModerationAction,
};
use dpp::tokens::token_payment_info::{v1::TokenPaymentInfoV1, TokenPaymentInfo};
use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::Vote;
use dpp::withdrawal::Pooling;
use dpp::{version::PlatformVersion, ProtocolError};
use drive_proof_verifier::types::{AddressInfo, AddressInfos, IdentityNonceFetcher};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::future::ready;
use std::io::sink;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tracing::{info, subscriber};

const INPUT: PlatformAddress = PlatformAddress::P2pkh([2; 20]);
const OUTPUT: PlatformAddress = PlatformAddress::P2pkh([3; 20]);
const AMOUNT: u64 = 500_000_000;
const OWNER: Identifier = Identifier::new([8; 32]);
const OTHER: Identifier = Identifier::new([9; 32]);

fn transfer_key() -> IdentityPublicKey {
    IdentityPublicKey::random_masternode_transfer_key(0, Some(7), PlatformVersion::latest())
        .unwrap()
        .0
}

#[track_caller]
fn refused<T>(result: Result<T, Error>) {
    let Err(error) = result else {
        panic!("expected refusal")
    };
    assert!(error.consensus_error().is_some(), "{error:?}");
}

#[tokio::test]
async fn should_not_ask_the_signer_or_read_a_nonce_when_refused() {
    let f = PutFixture::new().await;
    // Only use the fixture's data. No nonce reads are registered on this SDK.
    let sdk = sdk(latest(), latest());
    let signer = Arc::new(CountingSigner::default());
    let key = transfer_key();
    let mut identity = Identity::create_basic_identity(OWNER, sdk.version()).unwrap();
    identity.add_public_key(key.clone());
    identity.add_public_key(f.key.clone());
    refused(
        identity
            .transfer_credits(&sdk, OTHER, 1, Some(&key), signer.clone(), None)
            .await,
    );
    refused(
        identity
            .withdraw(&sdk, None, 1, None, Some(&key), signer.clone(), None)
            .await,
    );
    refused(
        identity
            .transfer_credits_to_addresses(
                &sdk,
                [(OUTPUT, AMOUNT)].into(),
                Some(&key),
                &signer,
                None,
            )
            .await,
    );
    refused(
        identity
            .transfer_credits_to_addresses(&sdk, Default::default(), Some(&key), &signer, None)
            .await,
    );
    refused(
        identity
            .update_key_limits(&sdk, 0, None, None, Some(&f.key), signer.clone(), None)
            .await,
    );
    refused(
        identity
            .moderate_contract_user(
                &sdk,
                f.contract.id(),
                ContractUserModerationAction::Unban { identity_id: OWNER },
                Some(&f.key),
                signer.clone(),
                None,
            )
            .await,
    );
    // A missing signing key is a consensus error from the fee claim constructor.
    let absent_key = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
        5,
        Some(7),
        sdk.version(),
    )
    .unwrap()
    .0;
    refused(
        identity
            .claim_contract_fees(
                &sdk,
                f.contract.id(),
                ContractFeePot::Owner,
                Some(&absent_key),
                signer.clone(),
                None,
            )
            .await,
    );
    let master_key =
        IdentityPublicKey::random_ecdsa_master_authentication_key(2, Some(1), sdk.version())
            .unwrap()
            .0;
    refused(
        f.contract
            .put_to_platform(&sdk, master_key, &signer, None)
            .await,
    );
    #[cfg(feature = "shielded")]
    {
        let mut invalid_bundle = bundle();
        invalid_bundle.proof.clear();
        refused(
            identity
                .shield_from_identity(
                    &sdk,
                    AMOUNT,
                    invalid_bundle.clone(),
                    Some(&key),
                    &signer,
                    None,
                )
                .await,
        );
        refused(
            sdk.shield_funds(
                [(INPUT, AMOUNT)].into(),
                invalid_bundle,
                AMOUNT,
                vec![DeductFromInput(0)],
                &signer,
                None,
            )
            .await,
        );
    }
    let invalid_payment = TokenPaymentInfo::V1(TokenPaymentInfoV1::from_v0(
        Default::default(),
        Default::default(),
    ));
    refused(
        f.document
            .put_to_platform(
                &sdk,
                f.document_type,
                None,
                f.key.clone(),
                Some(invalid_payment.clone()),
                &signer,
                None,
            )
            .await,
    );
    let contract = Arc::new(f.contract);
    refused(
        TokenMintTransitionBuilder::new(contract.clone(), 0, OWNER, 0)
            .sign(&sdk, &f.key, &signer, sdk.version())
            .await,
    );
    refused(
        DocumentTransferTransitionBuilder::new(contract, "preorder".into(), f.document, OTHER)
            .with_token_payment_info(invalid_payment)
            .sign(&sdk, &f.key, &signer, sdk.version())
            .await,
    );
    assert_eq!(signer.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_ask_the_signer_exactly_once_when_valid() {
    let f = PutFixture::new().await;
    TokenMintTransitionBuilder::new(Arc::new(f.contract), 0, OTHER, 777)
        .sign(&f.sdk, &f.key, &f.signer, f.sdk.version())
        .await
        .unwrap();
    assert_eq!(f.signer.0.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "core_key_wallet")]
mod asset_lock {
    use super::*;
    use crate::platform::transition::top_up_address::TopUpAddress;
    use crate::platform::transition::top_up_identity::TopUpIdentity;
    use dpp::dashcore::ecdsa::{EcdsaPublicKey, EcdsaSignature};
    use dpp::key_wallet::{
        bip32::DerivationPath,
        signer::{Signer as AssetLockSigner, SignerMethod},
    };
    use dpp::prelude::AssetLockProof;
    use dpp::tests::fixtures::raw_instant_asset_lock_proof_fixture;

    struct NeverSign;
    #[async_trait::async_trait]
    impl AssetLockSigner for NeverSign {
        type Error = String;
        fn supported_methods(&self) -> &[SignerMethod] {
            panic!("asset lock signer queried")
        }
        async fn sign_ecdsa(
            &self,
            _: &DerivationPath,
            _: [u8; 32],
        ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
            panic!("asset lock signer prompted")
        }
        async fn public_key(&self, _: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
            panic!("asset lock key requested")
        }
    }

    #[tokio::test]
    async fn should_not_ask_the_asset_lock_signer_when_refused() {
        let sdk = sdk(latest(), latest());
        let identity = Identity::create_basic_identity(OWNER, sdk.version()).unwrap();
        let mut proof = raw_instant_asset_lock_proof_fixture(None, None);
        proof.output_index = 1;
        let proof = AssetLockProof::Instant(proof);
        let path = DerivationPath::default();
        refused(
            (OUTPUT, None)
                .top_up_with_signers(
                    &sdk,
                    proof.clone(),
                    &path,
                    vec![],
                    &FixedAddressWitnesses,
                    &NeverSign,
                    None,
                )
                .await,
        );
        refused(
            identity
                .top_up_identity_with_signer(&sdk, proof.clone(), &path, &NeverSign, None)
                .await,
        );
        // A create derives its id from the output before it can check the keys.
        // Give it an existing output and no master key.
        let proof = AssetLockProof::Instant(raw_instant_asset_lock_proof_fixture(None, None));
        let signer = CountingSigner::default();
        refused(
            identity
                .put_to_platform_with_signer(&sdk, proof, &path, &NeverSign, &signer, None)
                .await,
        );
        assert_eq!(signer.0.load(Ordering::SeqCst), 0);
    }
}

#[derive(Debug)]
struct Unavailable;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for Unavailable {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        panic!("unavailable key")
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("identity key")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        false
    }
}

#[tokio::test]
async fn should_choose_the_same_key_with_the_placeholder_signer() {
    let key = transfer_key();
    let available = CountingSigner::default();
    for signer in [&Unavailable as &dyn Signer<IdentityPublicKey>, &available] {
        let placeholder = PlaceholderSigner(signer);
        assert_eq!(placeholder.can_sign_with(&key), signer.can_sign_with(&key));
        assert_eq!(
            placeholder.sign(&key, &[]).await.unwrap(),
            BinaryData::new(vec![0; 65])
        );
    }
    assert_eq!(available.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_refuse_address_funding_before_fetching_nonces() {
    let sdk = sdk(latest(), latest());
    let signer = CountingSigner::default();
    let mut identity = Identity::create_basic_identity(OWNER, sdk.version()).unwrap();
    identity.add_public_key(transfer_key());
    refused(
        identity
            .top_up_from_addresses(&sdk, [(INPUT, 0)].into(), &signer, None)
            .await,
    );
    refused(
        sdk.withdraw_address_funds(
            [(INPUT, AMOUNT)].into(),
            None,
            vec![],
            1,
            Pooling::Never,
            CoreScript::new_p2pkh([7; 20]),
            &signer,
            None,
        )
        .await,
    );
    refused(
        identity
            .put_with_address_funding_fetching_nonces(
                &sdk,
                [(INPUT, AMOUNT)].into(),
                None,
                &signer,
                &signer,
                None,
            )
            .await,
    );
    refused(
        sdk.transfer_address_funds(
            [(INPUT, AMOUNT)].into(),
            [(OUTPUT, AMOUNT)].into(),
            vec![DeductFromInput(0)],
            &signer,
            None,
        )
        .await,
    );
    refused(
        sdk.transfer_address_funds_with_nonce(
            [(INPUT, (7, AMOUNT))].into(),
            [(OUTPUT, AMOUNT)].into(),
            vec![DeductFromInput(0)],
            &signer,
            None,
        )
        .await,
    );
    assert_eq!(signer.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_ignore_a_build_failure_the_network_s_version_does_not_have() {
    let sdk = mock_sdk(latest(), true, 0);
    answer_probe(&sdk, "pv15").await;
    sdk.ensure_valid_before_signing(
        None,
        |version| {
            ready(if version.protocol_version == 15 {
                Ok(p2pkh())
            } else {
                Err(TransitionNoOutputsError::new().into())
            })
        },
        sdk.version(),
    )
    .await
    .unwrap();
    assert_eq!(probes(&sdk).await, 1);
}

#[tokio::test]
async fn should_leave_other_build_failures_to_the_real_build() {
    let mut sdk = mock_sdk(latest(), true, 0);
    sdk.mock()
        .expect_fetch(OWNER, Some(IdentityNonceFetcher(0)))
        .await
        .unwrap();
    let identity = Identity::create_basic_identity(OWNER, sdk.version()).unwrap();
    let key = transfer_key();
    let error = identity
        .transfer_credits(&sdk, OTHER, 1, Some(&key), Unavailable, None)
        .await
        .unwrap_err();
    assert!(matches!(error,
        Error::Protocol(ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(message))
            if message == "specified transfer public key cannot be used for signing"
    ));
    assert_eq!(probes(&sdk).await, 0);
}

#[tokio::test]
async fn should_check_once_when_a_method_fetches_its_nonces() {
    let mut sdk = mock_sdk(latest(), true, 0);
    // A newer, unknown version cannot confirm a refusal or supply a cached acceptance.
    answer_probe(&sdk, "newer").await;
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
            BTreeSet::from([INPUT]),
            Some(
                [(
                    INPUT,
                    Some(AddressInfo {
                        address: INPUT,
                        nonce: 1,
                        balance: AMOUNT * 2,
                    }),
                )]
                .into_iter()
                .collect(),
            ),
        )
        .await
        .unwrap();
    let signer = CountingSigner::default();
    let error = sdk
        .transfer_address_funds(
            [(INPUT, AMOUNT)].into(),
            [(OUTPUT, AMOUNT)].into(),
            vec![DeductFromInput(0)],
            &signer,
            PutFixture::settings(),
        )
        .await
        .unwrap_err();
    assert_eq!(signer.0.load(Ordering::SeqCst), 1, "{error:?}");
    assert_eq!(probes(&sdk).await, 1);
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for CountingSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        panic!("address requires witness")
    }
    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ProtocolError::NotSupported("stop after signing".into()))
    }
    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

#[tokio::test]
async fn should_accept_when_either_build_passes_the_network_s_rules() {
    for (first, second) in [(p2pkh(), invalid_transfer()), (invalid_transfer(), p2pkh())] {
        let sdk = sdk(latest(), 15);
        let versions = RefCell::new(Vec::new());
        sdk.ensure_valid_before_signing(
            None,
            |version| {
                versions.borrow_mut().push(version.protocol_version);
                ready(Ok(if version.protocol_version == 15 {
                    second.clone()
                } else {
                    first.clone()
                }))
            },
            sdk.version(),
        )
        .await
        .unwrap();
        assert_eq!(*versions.borrow(), [latest(), 15]);
    }
}

#[tokio::test]
async fn should_return_the_network_s_refusal_when_both_builds_fail() {
    let sdk = sdk(15, latest());
    let error = sdk
        .ensure_valid_before_signing(
            None,
            |version| {
                ready(if version.protocol_version == 15 {
                    Ok(invalid_transfer())
                } else {
                    Err(TransitionNoOutputsError::new().into())
                })
            },
            sdk.version(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.consensus_error(),
        Error::from(TransitionNoOutputsError::new()).consensus_error()
    );
    sdk.ensure_valid_before_signing(
        skipped(),
        |_| async { panic!("skipped build") },
        sdk.version(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn should_spend_from_every_address_type_under_the_placeholder() {
    let sdk = sdk(latest(), latest());
    let signer = &PlaceholderSigner(&FixedAddressWitnesses);
    for address in [
        INPUT,
        PlatformAddress::P2sh([2; 20]),
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqsh([4; 32]),
    ] {
        sdk.ensure_valid_before_signing(
            None,
            |version| async move {
                Ok(AddressFundsTransferTransition::try_from_inputs_with_signer(
                    [(address, (1, AMOUNT))].into(),
                    [(PlatformAddress::P2pqkh([5; 32]), AMOUNT)].into(),
                    vec![DeductFromInput(0)],
                    signer,
                    0,
                    version,
                )
                .await
                .unwrap())
            },
            sdk.version(),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn should_not_log_placeholder_construction_as_signed() {
    let sdk = sdk(latest(), 15);
    let logged = Arc::new(AtomicUsize::new(0));
    let writes = logged.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("signing_test=info")
        .with_writer(move || {
            writes.fetch_add(1, Ordering::SeqCst);
            sink()
        })
        .finish();
    let _guard = subscriber::set_default(subscriber);
    let signed = || info!(target: "signing_test", "signed");
    sdk.ensure_valid_before_signing(
        None,
        |_| async {
            signed();
            Ok(p2pkh())
        },
        sdk.version(),
    )
    .await
    .unwrap();
    signed();
    assert_eq!(logged.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn should_refuse_an_inactive_vote_before_reading_its_nonce() {
    // An emergency switch vote does not exist at protocol version 15.
    let sdk = sdk(15, 15);
    let signer = CountingSigner::default();
    let voting_key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::VOTING,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: BinaryData::new(vec![2; 20]),
        disabled_at: None,
    }
    .into();
    let vote = Vote::EmergencySwitchVote(EmergencySwitchVote::new(
        EmergencySwitch::StopTransfersToCore,
        true,
    ));
    refused(
        vote.put_to_platform(OWNER, &voting_key, &sdk, &signer, None)
            .await,
    );
    refused(
        vote.put_to_platform_and_wait_for_response(OWNER, &voting_key, &sdk, &signer, None)
            .await,
    );
    assert_eq!(signer.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_leave_a_supplied_group_action_id_to_the_real_nonce() {
    let f = PutFixture::new().await;
    // A proposer's id commits to the nonce the SDK reserves, which the preview does not know.
    TokenMintTransitionBuilder::new(Arc::new(f.contract), 0, OTHER, 777)
        .with_using_group_info(
            GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                GroupStateTransitionInfo {
                    group_contract_position: 0,
                    action_id: Identifier::new([5; 32]),
                    action_is_proposer: true,
                },
            ),
        )
        .sign(&f.sdk, &f.key, &f.signer, f.sdk.version())
        .await
        .unwrap();
    assert_eq!(f.signer.0.load(Ordering::SeqCst), 1);
}

/// Reading the input nonces can teach an unpinned SDK a newer protocol version than the
/// transfer was checked at. What it builds under that version is checked before it is sent.
#[tokio::test]
async fn should_not_send_a_transfer_the_version_learned_with_the_inputs_refuses() {
    // A new P2PKH output passes at protocol version 15 and is refused by the latest one.
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock()
        .set_response_protocol_version(latest())
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
            BTreeSet::from([INPUT]),
            Some(
                [(
                    INPUT,
                    Some(AddressInfo {
                        address: INPUT,
                        nonce: 1,
                        balance: AMOUNT * 2,
                    }),
                )]
                .into_iter()
                .collect(),
            ),
        )
        .await
        .unwrap();
    refused(
        sdk.transfer_address_funds(
            [(INPUT, AMOUNT)].into(),
            [(OUTPUT, AMOUNT)].into(),
            vec![DeductFromInput(0)],
            &FixedAddressWitnesses,
            None,
        )
        .await,
    );
    assert_eq!(sdk.protocol_version_number(), latest());
}
