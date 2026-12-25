//! The key the credit transfer, transfer to addresses, shield and withdrawal builders choose when
//! the caller names none. Platform refuses a credit transition signed with a disabled key at every
//! protocol version (`PublicKeyIsDisabledError`), so the automatic choice never offers one.

use crate::address_funds::{AddressWitness, PlatformAddress};
use crate::identity::accessors::IdentityGettersV0;
use crate::identity::core_script::CoreScript;
use crate::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::signer::Signer;
use crate::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use crate::state_transition::identity_credit_transfer_to_addresses_transition::methods::IdentityCreditTransferToAddressesTransitionMethodsV0;
use crate::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use crate::state_transition::identity_credit_transfer_transition::methods::IdentityCreditTransferTransitionMethodsV0;
use crate::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use crate::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use crate::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
use crate::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use crate::state_transition::StateTransition;
use crate::withdrawal::Pooling;
use crate::ProtocolError;
use platform_value::{BinaryData, Identifier};
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// A signer that holds every key and records which keys it was asked to sign with.
#[derive(Debug, Default)]
struct RecordingSigner {
    asked: Mutex<Vec<KeyID>>,
}

impl RecordingSigner {
    fn asked(&self) -> Vec<KeyID> {
        self.asked.lock().expect("signer record").clone()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for RecordingSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().expect("signer record").push(key.id());
        Ok(BinaryData::new(vec![0u8; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "an identity signer creates no address witness".to_string(),
        ))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A signer that holds only the given keys and records which keys it was asked to sign with.
#[derive(Debug)]
struct SelectiveSigner {
    holds: BTreeSet<KeyID>,
    asked: Mutex<Vec<KeyID>>,
}

impl SelectiveSigner {
    fn new(holds: impl IntoIterator<Item = KeyID>) -> Self {
        Self {
            holds: holds.into_iter().collect(),
            asked: Mutex::default(),
        }
    }

    fn asked(&self) -> Vec<KeyID> {
        self.asked.lock().expect("signer record").clone()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SelectiveSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().expect("signer record").push(key.id());
        assert!(
            self.can_sign_with(key),
            "the signer must hold the offered key"
        );
        Ok(BinaryData::new(vec![0u8; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "an identity signer creates no address witness".to_string(),
        ))
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.holds.contains(&key.id())
    }
}

/// An identity with enabled CRITICAL keys of the given purposes and types, in key ID order.
fn identity_with_typed_keys(keys: &[(Purpose, KeyType)]) -> Identity {
    let platform_version = PlatformVersion::latest();
    let mut identity = Identity::random_identity(0, Some(1), platform_version).expect("identity");
    let mut rng = StdRng::seed_from_u64(6595);
    for (id, &(purpose, key_type)) in keys.iter().enumerate() {
        let data = key_type
            .random_public_key_data(&mut rng, platform_version)
            .expect("key data");
        identity.add_public_key(
            IdentityPublicKeyV0 {
                id: id as KeyID,
                purpose,
                security_level: SecurityLevel::CRITICAL,
                key_type,
                data: data.into(),
                ..Default::default()
            }
            .into(),
        );
    }
    identity
}

/// An identity holding a CRITICAL ECDSA_SECP256K1 key of each of `purposes`, with ids in
/// order, and the ids in `disabled` disabled.
fn identity_with_keys(purposes: &[Purpose], disabled: &[KeyID]) -> Identity {
    let platform_version = PlatformVersion::latest();
    let mut identity = Identity::random_identity(0, Some(1), platform_version).expect("identity");
    let mut rng = StdRng::seed_from_u64(6595);
    for (id, &purpose) in purposes.iter().enumerate() {
        let id = id as KeyID;
        let (mut key, _) = IdentityPublicKey::random_key_with_known_attributes(
            id,
            &mut rng,
            purpose,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
            platform_version,
        )
        .expect("key");
        if disabled.contains(&id) {
            key.set_disabled_at(1);
        }
        identity.add_public_key(key);
    }
    identity
}

async fn credit_transfer<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &Arc<S>,
) -> Result<StateTransition, ProtocolError> {
    credit_transfer_at_version(identity, signer, PlatformVersion::latest()).await
}

async fn credit_transfer_at_version<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &Arc<S>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    IdentityCreditTransferTransition::try_from_identity(
        identity,
        Identifier::from([7; 32]),
        1_000_000,
        0,
        signer.clone(),
        None,
        1,
        platform_version,
        None,
    )
    .await
}

async fn transfer_to_addresses<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &S,
) -> Result<StateTransition, ProtocolError> {
    transfer_to_addresses_at_version(identity, signer, PlatformVersion::latest()).await
}

async fn transfer_to_addresses_at_version<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &S,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    IdentityCreditTransferToAddressesTransition::try_from_identity(
        identity,
        BTreeMap::from([(PlatformAddress::P2pkh([9; 20]), 1_000_000)]),
        0,
        signer,
        None,
        1,
        platform_version,
        None,
    )
    .await
}

async fn shield<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &S,
) -> Result<StateTransition, ProtocolError> {
    ShieldFromIdentityTransitionV0::try_from_bundle_with_identity_signer(
        identity,
        1_000_000,
        vec![],
        [0; 32],
        vec![],
        [0; 64],
        0,
        signer,
        None,
        1,
        PlatformVersion::latest(),
    )
    .await
}

/// A chosen withdrawal address, as an output script.
fn chosen_address() -> Option<CoreScript> {
    Some(CoreScript::from_bytes(vec![0x51]))
}

async fn withdrawal<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &Arc<S>,
    output_script: Option<CoreScript>,
    preferred: PreferredKeyPurposeForSigningWithdrawal,
) -> Result<StateTransition, ProtocolError> {
    withdrawal_at_version(
        identity,
        signer,
        output_script,
        preferred,
        PlatformVersion::latest(),
    )
    .await
}

async fn withdrawal_at_version<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &Arc<S>,
    output_script: Option<CoreScript>,
    preferred: PreferredKeyPurposeForSigningWithdrawal,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    IdentityCreditWithdrawalTransition::try_from_identity(
        identity,
        output_script,
        1_000_000,
        Pooling::Never,
        1,
        0,
        signer.clone(),
        None,
        preferred,
        1,
        platform_version,
        None,
    )
    .await
}

fn signed_with(transition: Result<StateTransition, ProtocolError>) -> KeyID {
    transition
        .expect("an enabled key signs")
        .signature_public_key_id()
        .expect("an identity-signed transition")
}

#[tokio::test]
async fn should_sign_a_credit_transfer_with_an_enabled_key_when_a_lower_one_is_disabled() {
    let identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::TRANSFER], &[0]);
    let signer = Arc::new(RecordingSigner::default());

    assert_eq!(signed_with(credit_transfer(&identity, &signer).await), 1);
    assert_eq!(signer.asked(), vec![1], "the disabled key is never offered");
}

#[tokio::test]
async fn should_sign_a_transfer_to_addresses_with_an_enabled_key_when_a_lower_one_is_disabled() {
    let identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::TRANSFER], &[0]);
    let signer = RecordingSigner::default();

    assert_eq!(
        signed_with(transfer_to_addresses(&identity, &signer).await),
        1
    );
    assert_eq!(signer.asked(), vec![1], "the disabled key is never offered");
}

#[tokio::test]
async fn should_sign_a_withdrawal_with_an_enabled_key_when_the_preferred_one_is_disabled() {
    use PreferredKeyPurposeForSigningWithdrawal::*;
    let transfers = identity_with_keys(&[Purpose::TRANSFER, Purpose::TRANSFER], &[0]);
    for (label, preferred) in [
        ("TransferPreferred", TransferPreferred),
        ("Any", Any),
        ("TransferOnly", TransferOnly),
    ] {
        let signer = Arc::new(RecordingSigner::default());
        assert_eq!(
            signed_with(withdrawal(&transfers, &signer, chosen_address(), preferred).await),
            1,
            "{label}"
        );
        assert_eq!(signer.asked(), vec![1], "{label}");
    }

    // A disabled OWNER key does not stop OwnerPreferred from falling back to TRANSFER, for a
    // withdrawal to the payout address an enabled OWNER key would sign.
    let disabled_owner = identity_with_keys(&[Purpose::OWNER, Purpose::TRANSFER], &[0]);
    let signer = Arc::new(RecordingSigner::default());
    assert_eq!(
        signed_with(withdrawal(&disabled_owner, &signer, None, OwnerPreferred).await),
        1
    );
    assert_eq!(signer.asked(), vec![1]);
}

/// Platform refuses an OWNER key's signature of a withdrawal to a chosen address
/// (`validate_withdrawal_output_script`), so the automatic choice offers an OWNER key only for a
/// withdrawal to the payout address, and a TRANSFER key passed over does not fall back to one.
#[tokio::test]
async fn should_offer_an_owner_key_only_for_a_withdrawal_to_the_payout_address() {
    use PreferredKeyPurposeForSigningWithdrawal::*;
    // TRANSFER key 0 disabled, OWNER key 1 enabled.
    let identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::OWNER], &[0]);
    // The preference is not `Copy`: each withdrawal gets its own.
    for label in ["TransferPreferred", "Any", "OwnerOnly"] {
        let preferred = || match label {
            "TransferPreferred" => TransferPreferred,
            "Any" => Any,
            _ => OwnerOnly,
        };
        let signer = Arc::new(RecordingSigner::default());
        let to_address = withdrawal(&identity, &signer, chosen_address(), preferred()).await;
        assert!(
            matches!(
                to_address,
                Err(ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(_))
            ),
            "{label}: {to_address:?}"
        );
        assert!(signer.asked().is_empty(), "{label}: nothing was signed");

        let to_payout = withdrawal(&identity, &signer, None, preferred()).await;
        assert_eq!(signed_with(to_payout), 1, "{label}");
        assert_eq!(signer.asked(), vec![1], "{label}");
    }

    // OwnerPreferred to a chosen address takes the TRANSFER key over the OWNER one.
    let identity = identity_with_keys(&[Purpose::OWNER, Purpose::TRANSFER], &[]);
    let signer = Arc::new(RecordingSigner::default());
    assert_eq!(
        signed_with(withdrawal(&identity, &signer, chosen_address(), OwnerPreferred).await),
        1
    );
    assert_eq!(signer.asked(), vec![1]);
}

#[tokio::test]
async fn should_refuse_a_credit_transition_whose_only_key_is_disabled_without_asking_the_signer() {
    let identity = identity_with_keys(&[Purpose::TRANSFER], &[0]);
    let signer = Arc::new(RecordingSigner::default());

    for result in [
        credit_transfer(&identity, &signer).await,
        transfer_to_addresses(&identity, &signer).await,
        withdrawal(
            &identity,
            &signer,
            chosen_address(),
            PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
        )
        .await,
        withdrawal(
            &identity_with_keys(&[Purpose::OWNER], &[0]),
            &signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::OwnerOnly,
        )
        .await,
    ] {
        assert!(
            matches!(
                result,
                Err(ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(_))
            ),
            "no enabled key is left, so no key is chosen: {result:?}"
        );
    }
    assert!(signer.asked().is_empty(), "nothing was signed");
}

fn assert_missing_key(result: Result<StateTransition, ProtocolError>) {
    assert!(
        matches!(
            result,
            Err(ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(_))
        ),
        "expected a missing signing key: {result:?}"
    );
}

#[tokio::test]
async fn should_sign_a_withdrawal_with_the_owner_key_when_the_transfer_key_is_a_script_hash() {
    use PreferredKeyPurposeForSigningWithdrawal::*;
    let identity = identity_with_typed_keys(&[
        (Purpose::TRANSFER, KeyType::BIP13_SCRIPT_HASH),
        (Purpose::OWNER, KeyType::ECDSA_HASH160),
    ]);

    for preferred in [TransferPreferred, Any, OwnerPreferred, OwnerOnly] {
        let signer = Arc::new(RecordingSigner::default());
        assert_eq!(
            signed_with(withdrawal(&identity, &signer, None, preferred).await),
            1
        );
        assert_eq!(signer.asked(), vec![1]);
    }
}

#[tokio::test]
async fn should_fail_with_a_missing_key_when_only_a_script_hash_transfer_key_is_asked_for() {
    let identity = identity_with_typed_keys(&[
        (Purpose::TRANSFER, KeyType::BIP13_SCRIPT_HASH),
        (Purpose::OWNER, KeyType::ECDSA_HASH160),
    ]);
    let signer = Arc::new(RecordingSigner::default());

    assert_missing_key(
        withdrawal(
            &identity,
            &signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
        )
        .await,
    );
    assert!(signer.asked().is_empty());
}

#[tokio::test]
async fn should_not_offer_a_key_of_a_type_platform_takes_no_signature_from() {
    for key_type in [
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
        KeyType::ML_KEM_768,
    ] {
        let identity = identity_with_typed_keys(&[(Purpose::TRANSFER, key_type)]);
        let signer = Arc::new(RecordingSigner::default());

        assert_missing_key(
            withdrawal(
                &identity,
                &signer,
                chosen_address(),
                PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
            )
            .await,
        );
        assert!(signer.asked().is_empty());
    }
}

#[tokio::test]
async fn should_offer_a_bls_transfer_key_a_signer_holds() {
    let identity = identity_with_typed_keys(&[(Purpose::TRANSFER, KeyType::BLS12_381)]);
    let signer = Arc::new(SelectiveSigner::new([0]));

    assert_eq!(
        signed_with(
            withdrawal(
                &identity,
                &signer,
                chosen_address(),
                PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
            )
            .await
        ),
        0
    );
    assert_eq!(signer.asked(), vec![0]);
}

#[tokio::test]
async fn should_sign_with_the_first_transfer_key_the_signer_holds() {
    use PreferredKeyPurposeForSigningWithdrawal::*;
    let identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::TRANSFER], &[]);

    for preferred in [TransferPreferred, Any, TransferOnly] {
        let signer = Arc::new(SelectiveSigner::new([1]));
        assert_eq!(
            signed_with(withdrawal(&identity, &signer, chosen_address(), preferred).await),
            1
        );
        assert_eq!(signer.asked(), vec![1]);
    }
}

#[tokio::test]
async fn should_not_fall_back_to_an_owner_key_the_signer_does_not_hold() {
    use PreferredKeyPurposeForSigningWithdrawal::*;
    let identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::OWNER], &[]);

    for preferred in [TransferPreferred, Any] {
        let signer = Arc::new(SelectiveSigner::new([]));
        assert_missing_key(withdrawal(&identity, &signer, None, preferred).await);
        assert!(signer.asked().is_empty());
    }
}

#[tokio::test]
async fn should_not_fall_back_to_a_transfer_key_the_signer_does_not_hold() {
    let identity = identity_with_keys(&[Purpose::OWNER, Purpose::TRANSFER], &[]);
    let signer = Arc::new(SelectiveSigner::new([]));

    assert_missing_key(
        withdrawal(
            &identity,
            &signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::OwnerPreferred,
        )
        .await,
    );
    assert!(signer.asked().is_empty());
}

#[tokio::test]
async fn should_fail_with_a_missing_key_when_the_signer_does_not_hold_the_owner_key() {
    let identity = identity_with_keys(&[Purpose::OWNER], &[]);
    let signer = Arc::new(SelectiveSigner::new([]));

    assert_missing_key(
        withdrawal(
            &identity,
            &signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::OwnerOnly,
        )
        .await,
    );
    assert!(signer.asked().is_empty());
}

#[tokio::test]
async fn should_not_offer_the_owner_key_for_a_withdrawal_to_a_chosen_address() {
    use PreferredKeyPurposeForSigningWithdrawal::*;
    let identity = identity_with_keys(&[Purpose::OWNER, Purpose::TRANSFER], &[]);
    let signer = Arc::new(SelectiveSigner::new([0, 1]));

    assert_missing_key(withdrawal(&identity, &signer, chosen_address(), OwnerOnly).await);
    assert!(signer.asked().is_empty());
    assert_eq!(
        signed_with(withdrawal(&identity, &signer, chosen_address(), OwnerPreferred).await),
        1
    );
    assert_eq!(signer.asked(), vec![1]);
}

#[tokio::test]
async fn should_not_offer_a_key_type_the_protocol_version_does_not_have() {
    use PreferredKeyPurposeForSigningWithdrawal::TransferOnly;
    let identity = identity_with_typed_keys(&[(Purpose::TRANSFER, KeyType::ML_DSA_65)]);
    let signer = Arc::new(RecordingSigner::default());

    assert_missing_key(
        withdrawal_at_version(
            &identity,
            &signer,
            chosen_address(),
            TransferOnly,
            PlatformVersion::get(15).expect("protocol version 15"),
        )
        .await,
    );
    assert!(signer.asked().is_empty());
    assert_eq!(
        signed_with(withdrawal(&identity, &signer, chosen_address(), TransferOnly).await),
        0
    );
    assert_eq!(signer.asked(), vec![0]);
}

#[tokio::test]
async fn should_keep_signing_with_the_key_hash_payout_key_of_a_masternode_owner() {
    let identity = identity_with_typed_keys(&[
        (Purpose::OWNER, KeyType::ECDSA_HASH160),
        (Purpose::TRANSFER, KeyType::ECDSA_HASH160),
    ]);
    let signer = Arc::new(SelectiveSigner::new([0, 1]));

    assert_eq!(
        signed_with(
            withdrawal(
                &identity,
                &signer,
                chosen_address(),
                PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
            )
            .await
        ),
        1
    );
    assert_eq!(signer.asked(), vec![1]);
}

/// An identity can hold a transfer key the wallet at hand does not: one added on another device,
/// or one of a type its signer cannot sign with.
#[tokio::test]
async fn should_move_credits_with_the_first_transfer_key_the_signer_holds() {
    let identity = identity_with_keys(&[Purpose::TRANSFER; 3], &[]);

    let signer = Arc::new(SelectiveSigner::new([1, 2]));
    assert_eq!(signed_with(credit_transfer(&identity, &signer).await), 1);
    assert_eq!(
        signed_with(transfer_to_addresses(&identity, signer.as_ref()).await),
        1
    );
    assert_eq!(signed_with(shield(&identity, signer.as_ref()).await), 1);
    assert_eq!(signer.asked(), vec![1, 1, 1]);
}

#[tokio::test]
async fn should_fail_with_a_missing_key_when_the_signer_holds_no_transfer_key() {
    let identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::AUTHENTICATION], &[]);
    let signer = Arc::new(SelectiveSigner::new([1]));

    assert_missing_key(credit_transfer(&identity, &signer).await);
    assert_missing_key(transfer_to_addresses(&identity, signer.as_ref()).await);
    assert_missing_key(shield(&identity, signer.as_ref()).await);
    assert!(signer.asked().is_empty(), "nothing was signed");
}

/// The payout key of a masternode to a script is a TRANSFER key that signs nothing.
#[tokio::test]
async fn should_not_move_credits_with_a_script_hash_transfer_key() {
    let identity = identity_with_typed_keys(&[
        (Purpose::TRANSFER, KeyType::BIP13_SCRIPT_HASH),
        (Purpose::TRANSFER, KeyType::ML_DSA_65),
    ]);
    let signer = Arc::new(RecordingSigner::default());

    assert_eq!(signed_with(credit_transfer(&identity, &signer).await), 1);
    assert_eq!(
        signed_with(transfer_to_addresses(&identity, signer.as_ref()).await),
        1
    );
    assert_eq!(signed_with(shield(&identity, signer.as_ref()).await), 1);
    assert_eq!(signer.asked(), vec![1, 1, 1]);
}

#[tokio::test]
async fn should_not_move_credits_with_a_key_type_the_protocol_version_does_not_have() {
    let identity = identity_with_typed_keys(&[
        (Purpose::TRANSFER, KeyType::ML_DSA_65),
        (Purpose::TRANSFER, KeyType::ECDSA_SECP256K1),
    ]);
    let before = PlatformVersion::get(KeyType::ML_DSA_65.initial_protocol_version() - 1)
        .expect("the version before post-quantum keys");
    let signer = Arc::new(RecordingSigner::default());

    assert_eq!(
        signed_with(credit_transfer_at_version(&identity, &signer, before).await),
        1
    );
    assert_eq!(
        signed_with(transfer_to_addresses_at_version(&identity, signer.as_ref(), before).await),
        1
    );
    assert_eq!(signer.asked(), vec![1, 1]);
}

/// Platform takes only a CRITICAL transfer key for a shield.
#[tokio::test]
async fn should_shield_with_a_critical_transfer_key_only() {
    let mut identity = identity_with_keys(&[Purpose::TRANSFER, Purpose::TRANSFER], &[]);
    let first = identity
        .public_keys_mut()
        .get_mut(&0)
        .expect("the first transfer key");
    first.set_security_level(SecurityLevel::HIGH);
    let signer = RecordingSigner::default();

    assert_eq!(signed_with(shield(&identity, &signer).await), 1);
    assert_eq!(signer.asked(), vec![1]);
}
