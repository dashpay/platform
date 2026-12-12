use super::super::decision_proposal::tests::proposals_sdk;
use super::super::signing_key::tests::{
    available, lock_checking_signer, wallet_with_signing_keys, wallet_with_signing_keys_on,
    KeyFilter,
};
use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::wallet::persister::NoPlatformPersistence;
use crate::PlatformWallet;
use async_trait::async_trait;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::address_funds::AddressWitness;
use dpp::data_contract::factory::DataContractFactory;
use dpp::document::DocumentV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::platform_value::platform_value;
use dpp::platform_value::BinaryData;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// The owner identity `wallet_with_signing_keys` holds: CRITICAL
/// AUTHENTICATION ECDSA_SECP256K1 keys 1 and 2.
fn owner() -> Identifier {
    Identifier::default()
}

/// A contract whose `note` type requires `requirement` to sign.
fn contract_requiring(requirement: SecurityLevel) -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::from([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "signatureSecurityLevelRequirement": requirement as u8,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

/// The `note` type of [`contract_requiring`] `requirement`.
fn note_type(requirement: SecurityLevel) -> DocumentType {
    contract_requiring(requirement)
        .document_type_cloned_for_name("note")
        .unwrap()
}

fn assert_signer_key_unavailable(error: PlatformWalletError) {
    assert!(
        matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref message)))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)),
        "{error:?}"
    );
}

/// An AUTHENTICATION key `id` at `level` of `key_type`, unbound and
/// without limits.
fn auth_key(id: u32, level: SecurityLevel, key_type: KeyType) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: level,
        key_type,
        data: vec![id as u8; key_type.default_size()].into(),
        ..Default::default()
    }
    .into()
}

/// Add an identity `identity_id` holding `keys` to `wallet` at
/// registration index `index` (the owner sits at 0).
async fn hold_identity(
    wallet: &PlatformWallet,
    identity_id: Identifier,
    index: u32,
    keys: Vec<IdentityPublicKey>,
) {
    let identity: Identity = IdentityV0 {
        id: identity_id,
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    }
    .into();
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .add_identity(
            identity,
            index,
            wallet.wallet_id(),
            &wallet.identity().persister,
        )
        .unwrap();
}

/// The key [`IdentityWallet::select_document_signing_key`] picks for
/// `identity_id` and a `note` of a HIGH contract, with a signer that
/// holds every key.
async fn automatic_key(wallet: &PlatformWallet, identity_id: Identifier) -> u32 {
    wallet
        .identity()
        .select_document_signing_key(
            &identity_id,
            &note_type(SecurityLevel::HIGH),
            &KeyFilter(|_| true),
        )
        .await
        .unwrap()
        .id()
}

/// A lower-id key that cannot sign this contract's `note` (bound to
/// another contract, or past its expiry) never shadows a usable later
/// key, even though the signer holds it: every retry would pick it
/// again and be refused.
#[tokio::test]
async fn should_skip_an_earlier_key_bound_elsewhere_or_expired() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x31; 32]);
    let mut bound_elsewhere = auth_key(1, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);
    if let IdentityPublicKey::V0(key) = &mut bound_elsewhere {
        key.contract_bounds = Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0E; 32]),
        });
    }
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            bound_elsewhere,
            auth_key(2, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1)
                .with_limits(None, Some(1)),
            // Limited too, but unexpired: it sits in the same tier as the
            // expired key 2, so only the expiry check puts it first.
            auth_key(3, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                .with_limits(None, Some(u64::MAX)),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 3);
}

/// An ECDSA_HASH160 AUTHENTICATION key signs a document batch as well
/// as an ECDSA_SECP256K1 one, so an identity whose only qualifying key
/// is a HASH160 key is not refused.
#[tokio::test]
async fn should_select_an_ecdsa_hash160_authentication_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x32; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(0, SecurityLevel::MASTER, KeyType::ECDSA_SECP256K1),
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 1);
}

/// ECDSA_HASH160 is a strict fallback: among limited keys, a later
/// SECP256K1 key is still taken over an earlier HASH160 key.
#[tokio::test]
async fn should_prefer_a_later_secp256k1_key_over_an_earlier_hash160_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x33; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_HASH160).with_limits(Some(1_000), None),
            auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                .with_limits(Some(1_000), None),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 2);
}

/// An unlimited HASH160 key is taken before a limited SECP256K1 key,
/// whose budget may already be spent: the tier decides before the type.
#[tokio::test]
async fn should_prefer_an_unlimited_hash160_key_over_a_limited_secp256k1_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x35; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                .with_limits(Some(1_000), None),
            auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 2);
}

/// A SECP256K1 key the signer cannot use does not block the fallback:
/// an eligible HASH160 key the signer holds signs.
#[tokio::test]
async fn should_fall_back_to_a_hash160_key_past_an_unavailable_secp256k1_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x34; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1),
            auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
        ],
    )
    .await;
    let key = wallet
        .identity()
        .select_document_signing_key(
            &identity_id,
            &note_type(SecurityLevel::HIGH),
            &available(&[2]),
        )
        .await
        .unwrap();
    assert_eq!(key.id(), 2);
}

/// A create is signed with a key whose contract bounds cover the type it
/// creates and every type that create may consume, as Platform checks: a
/// lower-id key bound to the created type alone is skipped for a later
/// key bound to the whole contract, and with only the narrowly bound
/// key the create is refused. A replace of the same type, which consumes
/// nothing, may use the narrowly bound key.
#[tokio::test]
async fn should_sign_a_create_with_a_key_covering_every_type_it_consumes() {
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        PlatformVersion::latest(),
    )
    .expect("bundled DPNS contract");
    let tombstone = contract
        .document_type_borrowed_for_name("tombstone")
        .expect("the tombstone type");
    assert!(
        !tombstone
            .as_ref()
            .consumable_document_type_names()
            .is_empty(),
        "the fixture needs a type whose create consumes another type"
    );
    let bound = |id, bounds| {
        let mut key = auth_key(id, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);
        if let IdentityPublicKey::V0(key) = &mut key {
            key.contract_bounds = Some(bounds);
        }
        key
    };
    let tombstone_only = || {
        bound(
            1,
            ContractBounds::SingleContractDocumentType {
                id: contract.id(),
                document_type_name: "tombstone".to_string(),
            },
        )
    };
    let wallet = wallet_with_signing_keys().await;
    let creator = Identifier::from([0x35; 32]);
    hold_identity(
        &wallet,
        creator,
        1,
        vec![
            tombstone_only(),
            bound(2, ContractBounds::SingleContract { id: contract.id() }),
        ],
    )
    .await;
    let signer = KeyFilter(|_| true);
    let create = wallet
        .identity()
        .select_document_create_signing_key(&creator, tombstone, &signer)
        .await
        .unwrap();
    assert_eq!(create.id(), 2);
    let replace = wallet
        .identity()
        .select_document_signing_key(&creator, tombstone, &signer)
        .await
        .unwrap();
    assert_eq!(replace.id(), 1);

    let narrow = Identifier::from([0x36; 32]);
    hold_identity(&wallet, narrow, 2, vec![tombstone_only()]).await;
    let error = wallet
        .identity()
        .select_document_create_signing_key(&narrow, tombstone, &signer)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.contains("No ECDSA (or ECDSA_HASH160) authentication key")),
        "{error:?}"
    );
}

/// Records the keys it is asked to sign with, signing with a fixed
/// signature.
#[derive(Debug, Default)]
struct RecordingSigner(std::sync::Mutex<Vec<IdentityPublicKey>>);

#[async_trait]
impl Signer<IdentityPublicKey> for RecordingSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.lock().unwrap().push(key.clone());
        Ok(BinaryData::new(vec![7; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "a document transition has no witness".to_string(),
        ))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// The seller [`listed_note`] belongs to; not an identity of the wallet.
const SELLER: [u8; 32] = [0x52; 32];
const NOTE_ID: [u8; 32] = [0x4E; 32];

/// A `note` of [`contract_requiring`] as Platform stores it, owned by
/// [`SELLER`].
fn listed_note() -> Document {
    DocumentV0 {
        id: Identifier::from(NOTE_ID),
        owner_id: Identifier::from(SELLER),
        properties: BTreeMap::from([("message".to_string(), Value::Text("hi".to_string()))]),
        revision: Some(1),
        ..Default::default()
    }
    .into()
}

/// A wallet on a mock SDK that answers the read of `contract` and of
/// [`listed_note`], and of `nonce_reader`'s contract nonce when given.
/// It answers no broadcast.
async fn trading_wallet(
    contract: &DataContract,
    nonce_reader: Option<Identifier>,
) -> Arc<PlatformWallet> {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("expects the contract read");
    let query = DocumentQuery::new(Arc::new(contract.clone()), "note")
        .expect("the note type")
        .with_document_id(&Identifier::from(NOTE_ID));
    sdk.mock()
        .expect_fetch(query, Some(listed_note()))
        .await
        .expect("expects the document read");
    if let Some(reader) = nonce_reader {
        sdk.mock()
            .expect_fetch(
                (reader, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
    }
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

/// A purchase is signed by the buyer, not by the document's owner: the
/// buyer's contract nonce is read and the buyer's own key signs. The
/// seller is not even an identity of the wallet. The mock answers no
/// broadcast, so the purchase fails after signing.
#[tokio::test]
async fn should_sign_a_purchase_with_the_buyers_key() {
    let contract = contract_requiring(SecurityLevel::HIGH);
    let wallet = trading_wallet(&contract, Some(owner())).await;
    let signer = RecordingSigner::default();

    let error = wallet
        .identity()
        .purchase_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &Identifier::from(NOTE_ID),
            1_000,
            &signer,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.starts_with("Failed to purchase document")
                && message.contains("BroadcastStateTransitionRequest")),
        "{error:?}"
    );

    let buyer_key = auth_key(1, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);
    assert_eq!(*signer.0.lock().unwrap(), vec![buyer_key]);
}

/// A transfer of a document another identity owns is refused before
/// any nonce is read or anything is signed: sent, it would only be a
/// paid refusal.
#[tokio::test]
async fn should_refuse_to_transfer_a_document_another_identity_owns() {
    let contract = contract_requiring(SecurityLevel::HIGH);
    let wallet = trading_wallet(&contract, None).await;
    let signer = RecordingSigner::default();

    let error = wallet
        .identity()
        .transfer_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &Identifier::from(NOTE_ID),
            &Identifier::from([0x77; 32]),
            &signer,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(ref message)
            if message.contains("is owned by")),
        "{error:?}"
    );
    assert!(signer.0.lock().unwrap().is_empty());
}

/// No document write names a key: the wallet signs with the first
/// owner key the signer can sign with, so a wallet-derived identity (no
/// key stored per public key) is not refused for want of a key Swift or
/// Kotlin could see.
#[tokio::test]
async fn should_select_the_document_key_the_signer_can_sign_with() {
    let wallet = wallet_with_signing_keys().await;
    let select = |ids: &'static [u32]| {
        let wallet = Arc::clone(&wallet);
        async move {
            wallet
                .identity()
                .select_document_signing_key(
                    &owner(),
                    &note_type(SecurityLevel::HIGH),
                    &available(ids),
                )
                .await
                .map(|key| key.id())
        }
    };
    assert_eq!(select(&[2]).await.unwrap(), 2);
    assert_eq!(select(&[1, 2]).await.unwrap(), 1);
}

/// A signer that can sign with none of the owner's eligible keys keeps
/// the structured key-unavailable failure (FFI code 31), and is asked
/// with the wallet manager lock released.
#[tokio::test]
async fn should_refuse_a_document_operation_when_the_signer_holds_no_eligible_key() {
    let wallet = wallet_with_signing_keys().await;
    let note = note_type(SecurityLevel::HIGH);
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .select_document_signing_key(&owner(), &note, &signer)
        .await
        .unwrap_err();
    assert_signer_key_unavailable(error);

    let stranger = Identifier::from([5; 32]);
    let error = wallet
        .identity()
        .select_document_signing_key(&stranger, &note, &available(&[1]))
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::IdentityNotFound(id) if id == stranger),
        "{error:?}"
    );
}

/// The document type's security requirement bounds the selection: a
/// HIGH key the signer holds signs a HIGH type but never a CRITICAL one.
#[tokio::test]
async fn should_skip_document_keys_below_the_type_requirement() {
    let wallet = wallet_with_signing_keys().await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity_mut(&owner())
            .unwrap()
            .identity
            .add_public_key(
                IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![9; 33].into(),
                    ..Default::default()
                }
                .into(),
            );
    }
    let select = |requirement, ids: &'static [u32]| {
        let wallet = Arc::clone(&wallet);
        async move {
            wallet
                .identity()
                .select_document_signing_key(&owner(), &note_type(requirement), &available(ids))
                .await
                .map(|key| key.id())
        }
    };
    assert_eq!(select(SecurityLevel::HIGH, &[0, 2]).await.unwrap(), 0);
    assert_eq!(select(SecurityLevel::CRITICAL, &[0, 2]).await.unwrap(), 2);
    assert_signer_key_unavailable(select(SecurityLevel::CRITICAL, &[0]).await.unwrap_err());
}

#[tokio::test]
async fn should_reject_unavailable_explicit_document_key_outside_wallet_lock() {
    let wallet = wallet_with_signing_keys().await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .resolve_authentication_signing_key(&Identifier::default(), 1, &signer)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(ref message)))
            if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)),
        "{error:?}"
    );
}

#[test]
fn should_refuse_values_that_are_not_a_json_object() {
    let error = values_from_json("[1, 2]").unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.contains("JSON object")),
        "{error:?}"
    );
}

#[test]
fn should_take_the_creation_time_out_of_the_values() {
    let mut properties = serde_json::json!({ "encryptedPayload": "33" });

    let (values, created_at) = values_from_json(&properties.to_string()).expect("parses");
    assert_eq!(created_at, None);
    assert_eq!(
        values.get("encryptedPayload"),
        Some(&Value::Text("33".to_string()))
    );

    properties["$createdAt"] = serde_json::json!(1_700_000_000_000u64);
    let (values, created_at) = values_from_json(&properties.to_string()).expect("parses");
    assert_eq!(created_at, Some(1_700_000_000_000));
    assert!(!values.contains_key("$createdAt"));

    properties["$createdAt"] = serde_json::json!("yesterday");
    let error = values_from_json(&properties.to_string()).unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.contains("must be a number of milliseconds")),
        "{error:?}"
    );
}

#[test]
fn allowed_levels_high_requirement_admits_critical_and_high_only() {
    // DPNS `preorder` requires HIGH: CRITICAL + HIGH qualify,
    // MEDIUM does not, MASTER is excluded.
    let levels = allowed_signing_security_levels(SecurityLevel::HIGH);
    assert_eq!(levels, vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH]);
}

#[test]
fn allowed_levels_medium_requirement_admits_critical_high_medium() {
    let levels = allowed_signing_security_levels(SecurityLevel::MEDIUM);
    assert_eq!(
        levels,
        vec![
            SecurityLevel::CRITICAL,
            SecurityLevel::HIGH,
            SecurityLevel::MEDIUM
        ]
    );
}

#[test]
fn allowed_levels_critical_requirement_admits_only_critical() {
    let levels = allowed_signing_security_levels(SecurityLevel::CRITICAL);
    assert_eq!(levels, vec![SecurityLevel::CRITICAL]);
}

#[test]
fn allowed_levels_master_requirement_is_master_only() {
    // Degenerate case mirrored from the consensus rule: a MASTER
    // requirement collapses to the single `[MASTER]` set rather
    // than the CRITICAL..=MASTER range (which would be empty).
    let levels = allowed_signing_security_levels(SecurityLevel::MASTER);
    assert_eq!(levels, vec![SecurityLevel::MASTER]);
}
