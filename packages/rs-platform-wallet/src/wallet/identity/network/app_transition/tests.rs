use super::*;
use crate::broadcast_outcome::test_sdks;
use crate::test_support::prelude::*;
use crate::test_support::signing::wallet_with_identity_on;
use crate::test_support::test_platform_wallet_manager;
use crate::wallet::identity::network::StateTransitionSummaryKind;
use crate::write_evidence::test_waits::{full_wait, metadata, waited_at, EXECUTED_AT};
use dash_sdk::dapi_grpc::tonic::Status;
use dash_sdk::error::{ContextProviderError, StateTransitionBroadcastError};
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dpp::address_funds::AddressWitness;
use dpp::consensus::basic::document::NonceOutOfBoundsError;
use dpp::consensus::fee::balance_is_not_enough_error::BalanceIsNotEnoughError;
use dpp::consensus::state::identity::invalid_identity_contract_nonce_error::InvalidIdentityNonceError;
use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::data_contract::document_type::accessors::DocumentTypeV1Setters;
use dpp::data_contract::TokenConfiguration;
use dpp::data_contracts::SystemDataContract;
use dpp::fee::Credits;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_nonce::MergeIdentityNonceResult;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::prelude::CoreBlockHeight;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
use dpp::state_transition::batch_transition::document_create_transition::v0::DocumentCreateTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV1, DocumentCreateTransition, TokenTransferTransition,
};
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::tokens::token_amount_on_contract_token::DocumentActionTokenCost;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::util::ecdsa_p384;
use simple_signer::signer::SimpleSigner;
use std::cell::Cell;
use std::sync::Mutex;

// The `sign` test vector of the App Connect DIP: an identity update adding one DECRYPTION key,
// signed by the MASTER key 0. The app's transition is `UNSIGNED` followed by its empty
// signature; the signed one is `UNSIGNED` followed by `SIGNATURE_FIELD`.
const UNSIGNED: &str = "\
     060012da8c5025bda98d7aa169fcabdc07236bc7686346f76dd1008137fc7a5a1d3e01010100060002030101\
     c506e6486ac65281fd872b56b9b61170a47f60056bb99c2e0e0a6ded4de4f881107375626d69747465644368\
     61727465720021027b68c749e9f223a40fe727a548c55d88e8e024740a96940e8b394390b4b30be241205934\
     9334ec9b6003180982cd1434bee9709a4fd3ed8095b946e8ba71c81b879705a6b4cde9a14e51ed0cd9b9f22f\
     53e9c4ea16cdf4a1730caf25611963487689000000";
const SIGNATURE_FIELD: &str = "\
     411f55a42dea6da7ce17a0948ca9c620e194c7fcfc41cac16fead13ee9dd5f74138115b4fd3c1b2d391dfb29\
     fe0a96a276e4bbb8b9b01f807856ce3dc4db2703862f";
const MASTER_PRIVATE_KEY: &str = "a408ff68fde2f1c49e17508ed047f4348492eb01062d2a3991052d70c8136092";
const MASTER_PUBLIC_KEY: &str =
    "03009558c5180044f036b8708dd721b201330abb6a80e567346c179466218eb2dc";
const TRANSACTION_ID: &str = "a8c688dd1dbec19609467b54b041ee8f6f32fc47968fab346d630273c7bdde9e";

fn vector() -> Vec<u8> {
    hex::decode(format!("{UNSIGNED}00")).unwrap()
}

fn signed_vector() -> Vec<u8> {
    hex::decode(format!("{UNSIGNED}{SIGNATURE_FIELD}")).unwrap()
}

fn key(id: KeyID, purpose: Purpose, security_level: SecurityLevel) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose,
        security_level,
        key_type: KeyType::ECDSA_SECP256K1,
        data: BinaryData::new(vec![id as u8 + 1; 33]),
        ..Default::default()
    }
    .into()
}

fn auth(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    key(id, Purpose::AUTHENTICATION, security_level)
}

fn bound(mut key: IdentityPublicKey) -> IdentityPublicKey {
    let IdentityPublicKey::V0(v0) = &mut key else {
        panic!("a version 0 key");
    };
    v0.contract_bounds = Some(ContractBounds::SingleContract { id: identifier(9) });
    key
}

fn disabled(mut key: IdentityPublicKey) -> IdentityPublicKey {
    let IdentityPublicKey::V0(v0) = &mut key else {
        panic!("a version 0 key");
    };
    v0.disabled_at = Some(1);
    key
}

fn identity(id: Identifier, keys: impl IntoIterator<Item = IdentityPublicKey>) -> Identity {
    IdentityV0 {
        id,
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    }
    .into()
}

/// Holds every key but the ids it names, and signs with none.
#[derive(Debug, Default)]
struct HoldsAllBut(Vec<KeyID>);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for HoldsAllBut {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic("the prompt was cancelled".into()))
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic("the prompt was cancelled".into()))
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        !self.0.contains(&key.id())
    }
}

fn credit_transfer() -> StateTransition {
    IdentityCreditTransferTransitionV0 {
        identity_id: identifier(1),
        recipient_id: identifier(2),
        amount: 1_000,
        nonce: 1,
        ..Default::default()
    }
    .into()
}

fn withdrawal(output_script: Option<CoreScript>) -> StateTransition {
    IdentityCreditWithdrawalTransitionV1 {
        identity_id: identifier(1),
        amount: 1_000_000,
        output_script,
        nonce: 1,
        ..Default::default()
    }
    .into()
}

fn batch(transitions: Vec<BatchedTransition>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: identifier(1),
        transitions,
        ..Default::default()
    }))
}

fn dpns_preorder() -> BatchedTransition {
    let create = DocumentCreateTransitionV0 {
        base: DocumentBaseTransitionV0 {
            id: identifier(3),
            identity_contract_nonce: 1,
            document_type_name: "preorder".to_string(),
            data_contract_id: SystemDataContract::DPNS.id(),
        }
        .into(),
        entropy: [7; 32],
        data: BTreeMap::new(),
        prefunded_voting_balance: None,
    };
    BatchedTransition::Document(DocumentCreateTransition::V0(create).into())
}

fn token_transfer() -> BatchedTransition {
    let transfer = TokenTransferTransitionV0 {
        base: TokenBaseTransitionV0 {
            identity_contract_nonce: 1,
            token_contract_position: 0,
            data_contract_id: identifier(4),
            token_id: identifier(5),
            using_group_info: None,
        }
        .into(),
        amount: 10,
        recipient_id: identifier(2),
        public_note: None,
        shared_encrypted_note: None,
        private_encrypted_note: None,
    };
    BatchedTransition::Token(TokenTransferTransition::V0(transfer).into())
}

fn dpns_contract() -> DataContract {
    load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap()
}

fn chosen(
    transition: &StateTransition,
    keys: impl IntoIterator<Item = IdentityPublicKey>,
) -> Result<KeyID, AppTransitionError> {
    chosen_by(transition, keys, &HoldsAllBut::default())
}

fn chosen_by(
    transition: &StateTransition,
    keys: impl IntoIterator<Item = IdentityPublicKey>,
    signer: &HoldsAllBut,
) -> Result<KeyID, AppTransitionError> {
    let identity = identity(identifier(1), keys);
    let contracts = [(SystemDataContract::DPNS.id(), Arc::new(dpns_contract()))].into();
    let stopped = StoppedKeyTypes::none();
    choose_key(
        transition,
        &identity,
        &identity,
        &contracts,
        &stopped,
        signer,
        PlatformVersion::latest(),
    )
    .map(|key| key.id())
}

#[test]
fn should_answer_every_refusal_vector_with_its_status() {
    let unsigned = vector();
    let changed = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = unsigned.clone();
        change(&mut bytes);
        bytes
    };
    let invalid = [
        ("already signed", signed_vector()),
        ("leftover byte", changed(&|bytes| bytes.push(0))),
        // The revision 1 as a two byte integer.
        (
            "padded integer",
            changed(&|bytes| drop(bytes.splice(34..35, [0xfb, 0, 1]))),
        ),
        (
            "truncated",
            changed(&|bytes| bytes.truncate(bytes.len() - 1)),
        ),
        ("empty", Vec::new()),
        ("only a type", vec![6]),
    ];
    for (name, bytes) in invalid {
        let refused = decode_unsigned(&bytes);
        assert_matches!(refused, Err(AppTransitionError::Invalid(_)), "{name}");
    }
    let unsupported = [
        ("unknown type", changed(&|bytes| bytes[0] = 0xfa)),
        ("unknown version", changed(&|bytes| bytes[1] = 0x7f)),
        ("not signed by an identity key", vec![3, 0]),
    ];
    for (name, bytes) in unsupported {
        let refused = decode_unsigned(&bytes);
        assert_matches!(refused, Err(AppTransitionError::Unsupported(_)), "{name}");
    }
    decode_unsigned(&unsigned).unwrap();
}

/// The decoder names an enum tag it does not know, and otherwise runs out of bytes.
#[test]
fn should_list_exactly_the_identity_signed_types_and_versions_the_decoder_knows() {
    let decodes_past = |bytes: &[u8]| {
        let error = StateTransition::deserialize_from_bytes_untrusted_exact(bytes)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("UnexpectedVariant") || error.contains("UnexpectedEnd"),
            "{error}"
        );
        !error.contains("UnexpectedVariant")
    };
    for (variant, newest_version) in IDENTITY_SIGNED_VARIANTS {
        assert!(decodes_past(&[variant]), "type {variant}");
        for version in 0..=250 {
            assert_eq!(
                decodes_past(&[variant, version]),
                version <= newest_version,
                "type {variant}, version {version}"
            );
        }
    }
}

#[test]
fn should_refuse_a_transition_not_active_at_the_networks_version() {
    let transition = decode_unsigned(&vector()).unwrap();
    let range = transition.active_version_range();
    check_active(&transition, *range.end()).unwrap();
    assert_matches!(
        check_active(&transition, range.end() + 1),
        Err(AppTransitionError::Unsupported(_))
    );
}

#[tokio::test]
async fn should_review_and_sign_the_vector_as_published() {
    let unsigned = vector();
    let owner_id = decode_unsigned(&unsigned).unwrap().owner_id().unwrap();
    let master: IdentityPublicKey = IdentityPublicKeyV0 {
        security_level: SecurityLevel::MASTER,
        data: BinaryData::new(hex::decode(MASTER_PUBLIC_KEY).unwrap()),
        ..Default::default()
    }
    .into();
    let owner = identity(owner_id, [master.clone(), auth(1, SecurityLevel::CRITICAL)]);
    let mut signer = SimpleSigner::default();
    signer.add_identity_public_key(master, hex::decode(MASTER_PRIVATE_KEY).unwrap());
    let mut sdk = fixtures::latest_sdk();
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    sdk.mock()
        .expect_fetch(owner_id, Some(owner.clone()))
        .await
        .unwrap();
    let wallet = wallet_with_identity_on(sdk, owner).await;
    let wallet = wallet.identity();

    let review = wallet
        .review_app_transition(&unsigned, &signer)
        .await
        .unwrap();
    assert_eq!(review.owner_id, owner_id);
    assert_eq!(review.transition_hash, hash_single(&unsigned));
    assert_eq!(
        review.signing_key,
        AppTransitionSigningKey {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            key_type: KeyType::ECDSA_SECP256K1,
        }
    );
    assert!(review.summary.is_complete() && !review.summary.is_signed);
    assert_matches!(&review.summary.kind,
        StateTransitionSummaryKind::IdentityUpdate { add_public_keys, .. }
            if add_public_keys.len() == 1);

    let signed = wallet
        .sign_app_transition(&unsigned, 0, &review.transition_hash, &signer)
        .await
        .unwrap();
    assert_eq!(signed.signed_bytes, signed_vector());
    assert_eq!(hex::encode(signed.transaction_id), TRANSACTION_ID);

    assert_eq!(
        wallet
            .sign_app_transition(&unsigned, 1, &review.transition_hash, &signer)
            .await,
        Err(AppTransitionError::KeyChanged {
            reviewed: 1,
            current: 0
        })
    );
    assert_matches!(
        wallet
            .sign_app_transition(&unsigned, 0, &review.transition_hash, &HoldsAllBut::default())
            .await,
        Err(AppTransitionError::SigningFailed(message)) if message.contains("cancelled")
    );
    assert_matches!(
        wallet.submit_app_transition(&unsigned, false).await,
        Err(PlatformWalletError::InvalidParameter(_))
    );
}

/// Fails the test when it is asked anything.
#[derive(Debug)]
struct NeverAsked;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for NeverAsked {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        panic!("the signer was asked to sign")
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("the signer was asked to sign")
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        panic!("the signer was asked for a key")
    }
}

#[tokio::test]
async fn should_refuse_bytes_other_than_the_reviewed_ones_before_reading_or_signing() {
    let unsigned = vector();
    let owner_id = decode_unsigned(&unsigned).unwrap().owner_id().unwrap();
    let owner = identity(owner_id, [auth(0, SecurityLevel::MASTER)]);
    // This SDK answers no request, so any read would end in `ReadFailed`.
    let wallet = wallet_with_identity_on(fixtures::latest_sdk(), owner).await;
    let reviewed = hash_single(&unsigned);
    let other = hash_single(signed_vector());
    for hash in [
        &other[..],
        &[],
        &reviewed[..31],
        &[reviewed, reviewed].concat(),
    ] {
        let refused = wallet
            .identity()
            .sign_app_transition(&unsigned, 0, hash, &NeverAsked)
            .await;
        assert_matches!(
            refused,
            Err(AppTransitionError::Invalid(message)) if message.contains("not the reviewed")
        );
    }
}

/// The time of the block the identity is read from.
const BLOCK_TIME: TimestampMillis = 1_800_000_000_000;

/// The most a temporary classical key may carry and the longest it may last.
fn temporary_key_bounds() -> (Credits, TimestampMillis) {
    let limits = &PlatformVersion::latest().system_limits;
    (
        limits.max_temporary_classical_key_budget.unwrap(),
        limits.max_temporary_classical_key_lifetime_ms.unwrap(),
    )
}

/// An `ECDSA_P384` key above MEDIUM with an expiry: a temporary classical key from protocol
/// version 16.
fn temporary_key(total_budget: Credits, expires_at: TimestampMillis) -> IdentityPublicKey {
    let mut key = auth(4, SecurityLevel::HIGH);
    key.set_key_type(KeyType::ECDSA_P384);
    key.set_data(
        ecdsa_p384::public_key_from_private_key(&[4; 48])
            .unwrap()
            .into(),
    );
    key.with_limits(Some(total_budget), Some(expires_at))
}

/// An `ECDSA_SECP256K1` key with limits: no temporary key at any protocol version, since the
/// network takes one without an expiry.
fn limited_secp256k1_key(total_budget: Credits, expires_at: TimestampMillis) -> IdentityPublicKey {
    let mut key = auth(4, SecurityLevel::HIGH);
    key.set_data(hex::decode(MASTER_PUBLIC_KEY).unwrap().into());
    key.with_limits(Some(total_budget), Some(expires_at))
}

fn hash160_key() -> IdentityPublicKey {
    let mut key = auth(4, SecurityLevel::HIGH);
    key.set_key_type(KeyType::ECDSA_HASH160);
    key.set_data(vec![7; 20].into());
    key
}

/// The keys the wallet's identity holds: key 3 carries a budget of 1,000 and has expired at
/// [`BLOCK_TIME`], key 5 has no limits and is disabled, and key 6 is key 3 as an `ECDSA_P384`
/// key, a temporary classical key from protocol version 16.
fn held_keys() -> [IdentityPublicKey; 5] {
    let mut temporary = auth(6, SecurityLevel::HIGH);
    temporary.set_key_type(KeyType::ECDSA_P384);
    temporary.set_data(
        ecdsa_p384::public_key_from_private_key(&[6; 48])
            .unwrap()
            .into(),
    );
    [
        auth(0, SecurityLevel::MASTER),
        key(1, Purpose::TRANSFER, SecurityLevel::CRITICAL),
        auth(3, SecurityLevel::HIGH).with_limits(Some(1_000), Some(BLOCK_TIME - 1)),
        disabled(auth(5, SecurityLevel::HIGH)),
        temporary.with_limits(Some(1_000), Some(BLOCK_TIME - 1)),
    ]
}

fn adds(key: IdentityPublicKey) -> StateTransition {
    IdentityUpdateTransitionV0 {
        identity_id: identifier(1),
        revision: 1,
        nonce: 1,
        add_public_keys: vec![key.into()],
        ..Default::default()
    }
    .into()
}

fn disables(key_id: KeyID) -> StateTransition {
    IdentityUpdateTransitionV0 {
        identity_id: identifier(1),
        revision: 1,
        nonce: 1,
        disable_public_keys: vec![key_id],
        ..Default::default()
    }
    .into()
}

fn at_revision(mut update: StateTransition, revision: u64) -> StateTransition {
    if let StateTransition::IdentityUpdate(update) = &mut update {
        update.set_revision(revision);
    }
    update
}

fn raises(
    key_id: KeyID,
    total_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
) -> StateTransition {
    IdentityKeyLimitsUpdateTransitionV0 {
        identity_id: identifier(1),
        nonce: 1,
        key_id,
        total_budget,
        expires_at,
        ..Default::default()
    }
    .into()
}

fn pays(recipient: PlatformAddress) -> StateTransition {
    IdentityCreditTransferToAddressesTransitionV0 {
        identity_id: identifier(1),
        recipient_addresses: [(recipient, 1_000_000)].into(),
        nonce: 1,
        ..Default::default()
    }
    .into()
}

/// Reviews, then signs, `transition` for an identity with [`held_keys`], read from a block at
/// [`BLOCK_TIME`] of a network at `network_version`.
async fn reviewed_and_signed<S>(
    transition: &StateTransition,
    network_version: u32,
    signer: &S,
) -> [Result<(), AppTransitionError>; 2]
where
    S: Signer<IdentityPublicKey> + Send + Sync,
{
    let owner = identity(identifier(1), held_keys());
    let mut sdk = fixtures::latest_sdk();
    sdk.mock_verified_protocol_version(network_version).unwrap();
    sdk.mock()
        .set_response_time_ms(BLOCK_TIME)
        .expect_fetch(owner.id(), Some(owner.clone()))
        .await
        .unwrap();
    let wallet = wallet_with_identity_on(sdk, owner).await;
    let bytes = transition.serialize_to_bytes().unwrap();
    let wallet = wallet.identity();
    [
        wallet
            .review_app_transition(&bytes, signer)
            .await
            .map(|_| ()),
        wallet
            .sign_app_transition(&bytes, 0, &hash_single(&bytes), signer)
            .await
            .map(|_| ()),
    ]
}

#[tokio::test]
async fn should_refuse_what_the_wallets_own_calls_refuse_before_choosing_a_key() {
    let (most, longest) = temporary_key_bounds();
    let latest = BLOCK_TIME + longest;
    let mut held_id = temporary_key(most, latest);
    held_id.set_id(3);
    let mut held_data = limited_secp256k1_key(most, latest);
    held_data.set_data(auth(3, SecurityLevel::HIGH).data().clone());

    for (transition, reason) in [
        (adds(held_id), "already hold"),
        (adds(held_data), "already hold"),
        (adds(hash160_key()), "may not be added"),
        (
            adds(temporary_key(most + 1, latest)),
            "at most 10 DASH, not",
        ),
        (adds(temporary_key(most, BLOCK_TIME)), "already expired"),
        (
            adds(temporary_key(most, latest + 1)),
            "expiry may be at most",
        ),
        (disables(1), "last transfer key"),
        (at_revision(disables(5), 0), "identity is at revision 0"),
        (at_revision(disables(5), 2), "identity is at revision 0"),
        (raises(9, Some(2_000), None), "no key 9"),
        (raises(5, Some(2_000), None), "is disabled"),
        (
            raises(3, None, None),
            "needs a budget to add or a new expiry",
        ),
        (
            raises(0, None, None),
            "needs a budget to add or a new expiry",
        ),
        (raises(0, Some(2_000), None), "no budget"),
        (raises(0, None, Some(latest)), "no expiry"),
        (raises(3, Some(1_000), Some(latest)), "not raising it"),
        (raises(3, Some(500), Some(latest)), "not raising it"),
        (
            raises(3, None, Some(BLOCK_TIME - 1)),
            "does not move the expiry",
        ),
        (raises(3, None, Some(BLOCK_TIME)), "still be expired"),
        (raises(3, Some(2_000), None), "still be expired"),
        (
            raises(6, Some(most + 1), Some(latest)),
            "budget may be at most",
        ),
        (raises(6, None, Some(latest + 1)), "expiry may be at most"),
        (pays(PlatformAddress::P2pkh([1; 20])), "address"),
        (pays(PlatformAddress::P2sh([2; 20])), "address"),
    ] {
        let network_version = PlatformVersion::latest().protocol_version;
        for refused in reviewed_and_signed(&transition, network_version, &NeverAsked).await {
            assert_matches!(
                &refused,
                Err(AppTransitionError::Invalid(message)) if message.contains(reason),
                "{reason}: {refused:?}"
            );
        }
    }
}

#[tokio::test]
async fn should_review_what_the_network_takes_at_the_version_it_runs() {
    let (most, longest) = temporary_key_bounds();
    let latest = BLOCK_TIME + longest;
    let latest_version = PlatformVersion::latest().protocol_version;

    for (transition, network_version) in [
        (adds(temporary_key(most, latest)), latest_version),
        // A secp256k1 key is still taken without an expiry, so neither bound holds one.
        (
            adds(limited_secp256k1_key(most + 1, latest + 1)),
            latest_version,
        ),
        (raises(6, Some(most), Some(latest)), latest_version),
        (raises(3, Some(most + 1), Some(latest + 1)), latest_version),
        (pays(PlatformAddress::P2pqkh([8; 32])), latest_version),
        (pays(PlatformAddress::P2pqsh([9; 32])), latest_version),
        (adds(hash160_key()), 15),
        (adds(limited_secp256k1_key(most + 1, latest + 1)), 15),
        (raises(3, Some(most + 1), Some(latest + 1)), 15),
        (pays(PlatformAddress::P2pkh([1; 20])), 15),
        (pays(PlatformAddress::P2sh([2; 20])), 15),
    ] {
        let signer = HoldsAllBut::default();
        let [reviewed, _] = reviewed_and_signed(&transition, network_version, &signer).await;
        assert_eq!(reviewed, Ok(()), "at {network_version}: {transition:?}");
    }
}

#[tokio::test]
async fn should_name_an_identity_the_wallet_does_not_hold_and_report_an_unread_network() {
    let unsigned = vector();
    let owner_id = decode_unsigned(&unsigned).unwrap().owner_id().unwrap();
    let signer = HoldsAllBut::default();

    let sdk = fixtures::latest_sdk();
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let wallet = wallet_with_identity_on(sdk, identity(identifier(1), [])).await;
    let refused = wallet
        .identity()
        .review_app_transition(&unsigned, &signer)
        .await;
    assert_eq!(refused, Err(AppTransitionError::NotHeld { owner_id }));

    let wallet = wallet_with_identity_on(fixtures::latest_sdk(), identity(owner_id, [])).await;
    let refused = wallet
        .identity()
        .review_app_transition(&unsigned, &signer)
        .await;
    assert_matches!(refused, Err(AppTransitionError::ReadFailed(_)));
}

#[test]
fn should_choose_the_least_privileged_key_platform_accepts_then_the_lowest_id() {
    use SecurityLevel::{CRITICAL, HIGH, MASTER, MEDIUM};

    let update = decode_unsigned(&vector()).unwrap();
    let levels = || [auth(1, CRITICAL), auth(2, HIGH), auth(3, MEDIUM)];
    assert_eq!(
        chosen(&update, levels().into_iter().chain([auth(4, MASTER)])),
        Ok(4)
    );
    assert_eq!(
        chosen(&update, levels()),
        Err(AppTransitionError::NoEligibleKey)
    );

    let documents = batch(vec![dpns_preorder()]);
    assert_eq!(
        chosen(
            &documents,
            [
                auth(0, MASTER),
                auth(1, CRITICAL),
                auth(5, HIGH),
                auth(2, HIGH),
                auth(3, MEDIUM),
                key(4, Purpose::TRANSFER, CRITICAL),
            ]
        ),
        Ok(2)
    );
    assert_eq!(
        chosen(&documents, [auth(0, MASTER), auth(1, CRITICAL)]),
        Ok(1)
    );

    let tokens = batch(vec![token_transfer()]);
    assert_eq!(chosen(&tokens, levels()), Ok(1));
    let both = batch(vec![dpns_preorder(), token_transfer()]);
    assert_eq!(chosen(&both, levels()), Ok(1));

    assert_eq!(
        chosen(
            &credit_transfer(),
            [
                auth(0, MASTER),
                auth(1, CRITICAL),
                key(3, Purpose::TRANSFER, CRITICAL),
            ]
        ),
        Ok(3)
    );
    assert_eq!(
        chosen(&credit_transfer(), [auth(1, CRITICAL)]),
        Err(AppTransitionError::NoEligibleKey)
    );
}

/// Platform refuses an OWNER key's withdrawal to an address the app chose: a masternode's owner
/// can only withdraw to its payout address.
#[test]
fn should_choose_an_owner_key_only_for_a_withdrawal_to_the_payout_address() {
    let owner = || key(1, Purpose::OWNER, SecurityLevel::CRITICAL);
    let transfer = || key(3, Purpose::TRANSFER, SecurityLevel::CRITICAL);
    let to_an_address = withdrawal(Some(CoreScript::new_p2pkh([7; 20])));

    assert_eq!(chosen(&to_an_address, [owner(), transfer()]), Ok(3));
    assert_eq!(
        chosen(&to_an_address, [owner()]),
        Err(AppTransitionError::NoEligibleKey)
    );
    assert_eq!(chosen(&withdrawal(None), [owner()]), Ok(1));
}

#[test]
fn should_never_choose_a_bound_limited_disabled_or_unheld_key() {
    use SecurityLevel::{CRITICAL, HIGH};

    let documents = batch(vec![dpns_preorder()]);
    let unusable = || {
        [
            bound(auth(1, HIGH)),
            auth(2, HIGH).with_limits(Some(1_000), None),
            auth(3, HIGH).with_limits(None, Some(u64::MAX)),
            disabled(auth(4, HIGH)),
            auth(5, HIGH),
        ]
    };
    let signer = HoldsAllBut(vec![5]);
    assert_eq!(
        chosen_by(
            &documents,
            unusable().into_iter().chain([auth(6, CRITICAL)]),
            &signer
        ),
        Ok(6)
    );
    assert_eq!(
        chosen_by(&documents, unusable(), &signer),
        Err(AppTransitionError::NoEligibleKey)
    );
}

#[test]
fn should_choose_a_critical_key_for_a_cost_in_another_contracts_token_from_protocol_version_16() {
    let paying_in = |contract_id: Option<Identifier>| {
        let create = DocumentCreateTransitionV0 {
            base: DocumentBaseTransitionV1 {
                id: identifier(3),
                identity_contract_nonce: 1,
                document_type_name: "preorder".to_string(),
                data_contract_id: SystemDataContract::DPNS.id(),
                token_payment_info: Some(
                    TokenPaymentInfoV0 {
                        payment_token_contract_id: contract_id,
                        ..Default::default()
                    }
                    .into(),
                ),
            }
            .into(),
            entropy: [7; 32],
            data: BTreeMap::new(),
            prefunded_voting_balance: None,
        };
        batch(vec![BatchedTransition::Document(
            DocumentCreateTransition::V0(create).into(),
        )])
    };
    let owner = identity(
        identifier(1),
        [
            auth(1, SecurityLevel::HIGH),
            auth(2, SecurityLevel::CRITICAL),
        ],
    );
    let only_high = identity(identifier(1), [auth(1, SecurityLevel::HIGH)]);
    let costing = |cost: Option<DocumentActionTokenCost>| {
        let mut contract = dpns_contract();
        contract
            .document_types_mut()
            .get_mut("preorder")
            .unwrap()
            .set_document_creation_token_cost(cost);
        BTreeMap::from([(SystemDataContract::DPNS.id(), Arc::new(contract))])
    };
    let free = costing(None);
    let charged = costing(Some(DocumentActionTokenCost {
        contract_id: Some(identifier(4)),
        ..Default::default()
    }));
    let own_token = costing(Some(DocumentActionTokenCost::default()));
    let chosen = |transition: &StateTransition,
                  contracts: &BTreeMap<Identifier, Arc<DataContract>>,
                  identity: &Identity,
                  protocol_version| {
        choose_key(
            transition,
            identity,
            identity,
            contracts,
            &StoppedKeyTypes::none(),
            &HoldsAllBut::default(),
            PlatformVersion::get(protocol_version).unwrap(),
        )
        .map(|key| key.id())
    };

    let external = paying_in(Some(identifier(4)));
    assert_eq!(chosen(&external, &charged, &owner, 15), Ok(1));
    assert_eq!(chosen(&external, &charged, &owner, 16), Ok(2));
    assert_eq!(
        chosen(&external, &charged, &only_high, 16),
        Err(AppTransitionError::NoEligibleKey)
    );
    // Platform charges nothing for an action its type declares no cost for, whatever the
    // payment info says.
    assert_eq!(chosen(&external, &free, &owner, 16), Ok(1));
    // A cost in a token of the document's own contract asks nothing more than the document.
    assert_eq!(chosen(&paying_in(None), &own_token, &owner, 16), Ok(1));
}

#[test]
fn should_skip_a_key_the_wallet_already_knows_is_disabled() {
    let update = decode_unsigned(&vector()).unwrap();
    let master = auth(0, SecurityLevel::MASTER);
    let fetched = identity(identifier(1), [master.clone()]);
    let held = identity(identifier(1), [disabled(master)]);
    let contracts = BTreeMap::new();
    assert_eq!(
        choose_key(
            &update,
            &fetched,
            &held,
            &contracts,
            &StoppedKeyTypes::none(),
            &HoldsAllBut::default(),
            PlatformVersion::latest(),
        ),
        Err(AppTransitionError::NoEligibleKey)
    );
}

#[test]
fn should_choose_a_key_of_a_stopped_type_only_when_no_other_key_can_sign() {
    let documents = batch(vec![dpns_preorder()]);
    let mut stopped_high = auth(1, SecurityLevel::HIGH);
    let IdentityPublicKey::V0(v0) = &mut stopped_high else {
        panic!("a version 0 key");
    };
    v0.key_type = KeyType::ML_DSA_65;
    let contracts = [(SystemDataContract::DPNS.id(), Arc::new(dpns_contract()))].into();
    let stopped = StoppedKeyTypes::new([KeyType::ML_DSA_65]);
    let chosen = |keys: Vec<IdentityPublicKey>| {
        let identity = identity(identifier(1), keys);
        let signer = HoldsAllBut::default();
        choose_key(
            &documents,
            &identity,
            &identity,
            &contracts,
            &stopped,
            &signer,
            PlatformVersion::latest(),
        )
        .map(|key| key.id())
    };
    let critical = auth(2, SecurityLevel::CRITICAL);
    assert_eq!(chosen(vec![stopped_high.clone(), critical]), Ok(2));
    assert_eq!(chosen(vec![stopped_high]), Ok(1));
}

fn used_nonce() -> ConsensusError {
    InvalidIdentityNonceError::new(
        identifier(1),
        Some(4),
        4,
        MergeIdentityNonceResult::NonceAlreadyPresentAtTip,
    )
    .into()
}

fn nonce_out_of_bounds() -> ConsensusError {
    NonceOutOfBoundsError::new(u64::MAX).into()
}

fn no_credits() -> ConsensusError {
    IdentityInsufficientBalanceError::new(identifier(1), 1, 2).into()
}

fn old_revision() -> ConsensusError {
    InvalidIdentityRevisionError::new(identifier(1), 7).into()
}

fn other_refusal() -> ConsensusError {
    use dpp::consensus::signature::{PublicKeyIsDisabledError, SignatureError};
    ConsensusError::SignatureError(SignatureError::PublicKeyIsDisabledError(
        PublicKeyIsDisabledError::new(3),
    ))
}

fn refused_by_a_node(error: ConsensusError) -> dash_sdk::Error {
    ProtocolError::ConsensusError(Box::new(error)).into()
}

fn refused_in_its_block(cause: Option<ConsensusError>) -> dash_sdk::Error {
    StateTransitionBroadcastError {
        code: 1,
        message: "refused".to_string(),
        cause,
        receipt: None,
        state_around_block: None,
    }
    .into()
}

fn unconfirmed(error: dash_sdk::Error) -> dash_sdk::Error {
    dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
}

fn already_known() -> dash_sdk::Error {
    dash_sdk::Error::AlreadyExists("tx already exists in cache".to_string())
}

fn no_answer() -> dash_sdk::Error {
    dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "no answer".to_string())
}

fn grpc(code: Code) -> dash_sdk::Error {
    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        Status::new(code, "refused"),
    )))
}

/// What a result wait that proves the execution established: it holds the receipt.
fn proving_wait() -> WaitResult {
    full_wait(())
}

/// What a result wait that proves only the state afterwards established.
fn snapshot_wait() -> WaitResult {
    waited_at(metadata(EXECUTED_AT))
}

/// The outcome, and how far the search for a result went: 0 when nothing was asked, 1 after
/// the wait, 2 after the lookup of the block. `result` is whether the wait's answer proves the
/// execution.
async fn settled(
    broadcast: Result<(), dash_sdk::Error>,
    may_have_been_sent: bool,
    result: Result<bool, dash_sdk::Error>,
    proved_code: Option<u32>,
) -> (AppTransitionOutcome, u8) {
    let (settled, asked) =
        settled_with_evidence(broadcast, may_have_been_sent, result, proved_code).await;
    (settled.value, asked)
}

/// [`settled`], with the evidence the submission hands back beside its outcome.
async fn settled_with_evidence(
    broadcast: Result<(), dash_sdk::Error>,
    may_have_been_sent: bool,
    result: Result<bool, dash_sdk::Error>,
    proved_code: Option<u32>,
) -> (Written<AppTransitionOutcome>, u8) {
    let asked = Cell::new(0);
    let settled = settle(
        broadcast,
        may_have_been_sent,
        || {
            asked.set(1);
            async {
                result.map(|proved| {
                    if proved {
                        proving_wait()
                    } else {
                        snapshot_wait()
                    }
                })
            }
        },
        || {
            asked.set(2);
            async move { proved_code }
        },
    )
    .await;
    (settled, asked.get())
}

/// A confirmed transition comes with what its result wait established, or says that its block
/// alone proved it. No other outcome has a step, whatever the wait returned.
#[tokio::test]
async fn should_return_what_the_result_wait_established_beside_a_confirmed_outcome() {
    use AppTransitionOutcome::{Confirmed, NotSent, Pending, Rejected};

    let step = WriteStep::AppTransition;

    // The wait proves the execution.
    let (settled, _) = settled_with_evidence(Ok(()), false, Ok(true), None).await;
    assert_eq!(
        settled,
        Written {
            value: Confirmed,
            evidence: WriteEvidence::waited(step, proving_wait()),
        }
    );

    // The wait proves only the state afterwards and the block proves the execution: what
    // the wait established still comes back.
    let (settled, _) = settled_with_evidence(Ok(()), false, Ok(false), Some(0)).await;
    assert_eq!(
        settled,
        Written {
            value: Confirmed,
            evidence: WriteEvidence::waited(step, snapshot_wait()),
        }
    );

    // The wait returned nothing verified and the block proves the execution.
    let (settled, _) = settled_with_evidence(Ok(()), false, Err(no_answer()), Some(0)).await;
    assert_eq!(
        settled,
        Written {
            value: Confirmed,
            evidence: WriteEvidence::absent(step, AbsentWait::ProvedByLaterRead),
        }
    );

    // Not known to have executed: no step, with a result of the wait or without one.
    for result in [|| Ok(false), || Err(no_answer())] {
        let (settled, _) = settled_with_evidence(Ok(()), false, result(), None).await;
        assert_eq!(
            settled,
            Written {
                value: Pending,
                evidence: WriteEvidence::none(),
            }
        );
        let (settled, _) = settled_with_evidence(Ok(()), false, result(), Some(40100)).await;
        assert_matches!(settled.value, Rejected { .. });
        assert_eq!(settled.evidence, WriteEvidence::none());
    }

    // Nothing was sent: the wait is not asked.
    let (settled, asked) =
        settled_with_evidence(Err(grpc(Code::Unavailable)), false, Ok(true), Some(0)).await;
    assert_eq!(
        (settled, asked),
        (
            Written {
                value: NotSent,
                evidence: WriteEvidence::none(),
            },
            0
        )
    );
}

#[tokio::test]
async fn should_settle_a_first_refusal_without_a_lookup() {
    use AppTransitionOutcome::{InsufficientCredits, NotSent, Rejected, Stale};

    let rejected = Rejected {
        message: other_refusal().to_string(),
    };
    for (refusal, outcome) in [
        (used_nonce(), Stale),
        (old_revision(), Stale),
        (no_credits(), InsufficientCredits),
        (
            BalanceIsNotEnoughError::new(1, 2).into(),
            InsufficientCredits,
        ),
        (other_refusal(), rejected),
    ] {
        let broadcast = Err(refused_by_a_node(refusal));
        assert_eq!(
            settled(broadcast, false, Ok(true), Some(0)).await,
            (outcome, 0)
        );
    }
    assert_eq!(
        settled(Err(grpc(Code::InvalidArgument)), false, Ok(true), Some(0)).await,
        (
            Rejected {
                message: "refused".to_string()
            },
            0
        )
    );
    let undecodable = ProtocolError::PlatformDeserializationError("new error".to_string());
    assert_matches!(
        settled(Err(undecodable.into()), false, Ok(true), Some(0)).await,
        (Rejected { message }, 0) if message.contains("new error")
    );
    for not_taken in [
        dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
        grpc(Code::ResourceExhausted),
    ] {
        assert_eq!(
            settled(Err(not_taken), false, Ok(true), Some(0)).await,
            (NotSent, 0)
        );
    }
}

#[tokio::test]
async fn should_look_up_a_refusal_when_a_copy_may_have_been_sent() {
    use AppTransitionOutcome::{Confirmed, Pending};

    for broadcast in [
        || refused_by_a_node(used_nonce()),
        || refused_by_a_node(old_revision()),
        || refused_by_a_node(no_credits()),
        || refused_by_a_node(other_refusal()),
        || grpc(Code::ResourceExhausted),
        || dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
    ] {
        for (result, proved_code, settled_as) in [
            (Ok(true), None, (Confirmed, 1)),
            (Err(no_answer()), Some(0), (Confirmed, 2)),
            (Err(no_answer()), None, (Pending, 2)),
        ] {
            assert_eq!(
                settled(Err(broadcast()), true, result, proved_code).await,
                settled_as,
                "{}",
                broadcast()
            );
        }
    }
}

/// A failed CheckTx is one node's word, so the app transition is looked up, never reported as
/// not sent.
#[tokio::test]
async fn should_look_up_an_app_transition_after_a_failed_check_tx() {
    use AppTransitionOutcome::{Confirmed, Pending};

    let transition = credit_transfer();
    let sdk = test_sdks::sdk_failing_check_tx(&transition, false);
    let broadcast = transition.broadcast(&sdk, None).await;
    assert_eq!(
        settled(broadcast, false, Ok(true), Some(0)).await,
        (Confirmed, 1)
    );
    let broadcast = transition.broadcast(&sdk, None).await;
    assert_eq!(
        settled(broadcast, false, Err(no_answer()), None).await,
        (Pending, 2)
    );
}

#[tokio::test]
async fn should_look_up_a_broadcast_a_node_may_have_accepted() {
    use AppTransitionOutcome::{Confirmed, Pending};

    for may_have_been_sent in [false, true] {
        for broadcast in [
            || Ok(()),
            || Err(already_known()),
            || Err(unconfirmed(already_known())),
            || Err(no_answer()),
            // An attempt that got no answer, then a node that already saw the nonce used.
            || Err(unconfirmed(refused_by_a_node(used_nonce()))),
            || {
                Err(dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                    unconfirmed(grpc(Code::Unavailable)),
                )))
            },
        ] {
            assert_eq!(
                settled(broadcast(), may_have_been_sent, Ok(true), None).await,
                (Confirmed, 1),
                "{:?}",
                broadcast()
            );
            assert_eq!(
                settled(broadcast(), may_have_been_sent, Err(no_answer()), None).await,
                (Pending, 2),
                "{:?}",
                broadcast()
            );
        }
    }
}

#[tokio::test]
async fn should_confirm_a_snapshot_only_by_the_block_that_holds_the_transition() {
    use AppTransitionOutcome::{Confirmed, Pending, Rejected};

    assert_eq!(
        settled(Ok(()), false, Ok(false), Some(0)).await,
        (Confirmed, 2)
    );
    assert_eq!(settled(Ok(()), false, Ok(false), None).await, (Pending, 2));
    assert_matches!(
        settled(Ok(()), false, Ok(false), Some(40100)).await,
        (Rejected { message }, 2) if message.contains("40100")
    );
}

#[tokio::test]
async fn should_read_a_reported_refusal_only_as_the_name_of_a_proved_code() {
    use AppTransitionOutcome::{Confirmed, InsufficientCredits, Pending, Rejected, Stale};

    for (refusal, outcome) in [
        (old_revision(), Stale),
        (no_credits(), InsufficientCredits),
        (
            other_refusal(),
            Rejected {
                message: other_refusal().to_string(),
            },
        ),
        (used_nonce(), Pending),
        (nonce_out_of_bounds(), Pending),
    ] {
        let code = refusal.code();
        let another_code = 40100;
        let reported = || Err(refused_in_its_block(Some(refusal.clone())));
        for may_have_been_sent in [false, true] {
            assert_eq!(
                settled(Ok(()), may_have_been_sent, reported(), Some(code)).await,
                (outcome.clone(), 2),
                "{refusal}"
            );
            assert_eq!(
                settled(Ok(()), may_have_been_sent, reported(), None).await,
                (Pending, 2),
                "{refusal}"
            );
            assert_eq!(
                settled(Ok(()), may_have_been_sent, reported(), Some(0)).await,
                (Confirmed, 2),
                "{refusal}"
            );
            assert_matches!(
                settled(Ok(()), may_have_been_sent, reported(), Some(another_code)).await,
                (Rejected { message }, 2) if message.contains(&another_code.to_string()),
                "{refusal}"
            );
        }
    }
    for unnamed in [
        refused_in_its_block(None),
        refused_by_a_node(other_refusal()),
        grpc(Code::Unavailable),
    ] {
        assert_matches!(
            settled(Ok(()), false, Err(unnamed), Some(other_refusal().code())).await,
            (Rejected { message }, 2) if message.contains("error code")
        );
    }
    for nonce_refusal in [used_nonce(), nonce_out_of_bounds()] {
        for unnamed in [Ok(false), Err(refused_in_its_block(None)), Err(no_answer())] {
            assert_eq!(
                settled(Ok(()), false, unnamed, Some(nonce_refusal.code())).await,
                (Pending, 2),
                "{nonce_refusal}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_count_reading_contracts_as_part_of_the_result_wait() {
    let left_after = |reading: Duration| {
        within_result_wait(
            tokio::time::sleep(reading),
            |time_left| async move { time_left },
        )
    };
    let started = tokio::time::Instant::now();

    assert_eq!(left_after(Duration::ZERO).await, RESULT_WAIT);
    assert_eq!(
        left_after(Duration::from_secs(15)).await,
        RESULT_WAIT - Duration::from_secs(15)
    );
    assert_eq!(left_after(Duration::MAX).await, Duration::ZERO);
    assert_eq!(started.elapsed(), Duration::from_secs(15) + RESULT_WAIT);
}

#[tokio::test(start_paused = true)]
async fn should_look_for_the_block_again_until_a_node_has_it() {
    let lookups = Cell::new(0);
    let found_at = async |found: usize| {
        lookups.set(0);
        find_proved_code(|| {
            lookups.set(lookups.get() + 1);
            let answer = match lookups.get() {
                n if n == found => Ok(Some(0)),
                1 => Err(grpc(Code::Unavailable)),
                _ => Ok(None),
            };
            async move { answer }
        })
        .await
    };
    assert_eq!(found_at(3).await, Some(0));
    assert_eq!(lookups.get(), 3);
    assert_eq!(found_at(usize::MAX).await, None);
    assert_eq!(lookups.get(), RECEIPT_RETRY_DELAYS.len() + 1);

    let started = tokio::time::Instant::now();
    assert_eq!(find_proved_code(std::future::pending).await, None);
    assert_eq!(started.elapsed(), RECEIPT_WAIT);
}

#[tokio::test(start_paused = true)]
async fn should_not_ask_again_when_the_network_does_not_serve_the_lookup() {
    let not_served = || dash_sdk::Error::ProtocolVersionNotActive {
        method: "get_recent_state_transition_status",
        required: 15,
        feature: None,
        network: 14,
        pinned: false,
        cause: None,
    };
    for error in [not_served, || {
        dash_sdk::Error::Config("proofs are off".to_string())
    }] {
        let lookups = Cell::new(0);
        let found = find_proved_code(|| {
            lookups.set(lookups.get() + 1);
            async { Err(error()) }
        })
        .await;
        assert_eq!((found, lookups.get()), (None, 1));
    }
}

#[tokio::test]
async fn should_send_nothing_for_a_removed_wallet() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let bytes = signed_vector();
    assert_matches!(
        wallet.identity().submit_app_transition(&bytes, false).await,
        Ok(_)
    );
    manager.remove_wallet(&wallet_id).await.unwrap();
    assert_matches!(
        wallet.identity().submit_app_transition(&bytes, false).await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
}

#[tokio::test]
async fn should_report_a_submission_no_node_could_be_reached_for_as_not_sent() {
    let (sdk, _port) = test_sdks::sdk_refusing_connections();
    let wallet = wallet_with_identity_on(sdk, identity(identifier(1), [])).await;
    for (may_have_been_sent, outcome) in [
        (false, AppTransitionOutcome::NotSent),
        (true, AppTransitionOutcome::Pending),
    ] {
        let settled = wallet
            .identity()
            .submit_app_transition(&signed_vector(), may_have_been_sent)
            .await;
        assert_eq!(settled.unwrap().value, outcome);
    }
}

/// Holds the contracts registered with it.
#[derive(Default, Clone)]
struct RegisteredContracts(Arc<Mutex<BTreeMap<Identifier, Arc<DataContract>>>>);

impl ContextProvider for RegisteredContracts {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        self.0.lock().unwrap().insert(contract.id(), contract);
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
        Err(ContextProviderError::Generic("no quorum keys".to_string()))
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

#[tokio::test]
async fn should_give_the_context_provider_a_contract_the_result_proof_needs() {
    let contracts = RegisteredContracts::default();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider(contracts.clone())
        .build()
        .unwrap();
    let id = SystemDataContract::DPNS.id();
    sdk.mock()
        .expect_fetch(id, Some(dpns_contract()))
        .await
        .unwrap();

    let transition = batch(vec![dpns_preorder(), token_transfer()]);
    assert_eq!(
        proof_contract_ids(&transition),
        [id, identifier(4)].into(),
        "a token's contract is needed too"
    );
    // The token's contract cannot be read, which does not keep the other from being registered.
    register_proof_contracts(&sdk, &transition).await;
    assert_eq!(
        contracts.0.lock().unwrap().keys().collect::<Vec<_>>(),
        [&id]
    );
}
