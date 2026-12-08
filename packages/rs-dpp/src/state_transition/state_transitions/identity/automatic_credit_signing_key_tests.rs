//! The key the credit transfer, transfer to addresses and withdrawal builders choose when the
//! caller names none. Platform refuses a credit transition signed with a disabled key at every
//! protocol version (`PublicKeyIsDisabledError`), so the automatic choice never offers one.

use crate::address_funds::{AddressWitness, PlatformAddress};
use crate::identity::accessors::IdentityGettersV0;
use crate::identity::core_script::CoreScript;
use crate::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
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
use crate::state_transition::StateTransition;
use crate::withdrawal::Pooling;
use crate::ProtocolError;
use platform_value::{BinaryData, Identifier};
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::BTreeMap;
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

async fn credit_transfer(
    identity: &Identity,
    signer: &Arc<RecordingSigner>,
) -> Result<StateTransition, ProtocolError> {
    IdentityCreditTransferTransition::try_from_identity(
        identity,
        Identifier::from([7; 32]),
        1_000_000,
        0,
        signer.clone(),
        None,
        1,
        PlatformVersion::latest(),
        None,
    )
    .await
}

async fn transfer_to_addresses(
    identity: &Identity,
    signer: &RecordingSigner,
) -> Result<StateTransition, ProtocolError> {
    IdentityCreditTransferToAddressesTransition::try_from_identity(
        identity,
        BTreeMap::from([(PlatformAddress::P2pkh([9; 20]), 1_000_000)]),
        0,
        signer,
        None,
        1,
        PlatformVersion::latest(),
        None,
    )
    .await
}

/// A chosen withdrawal address, as an output script.
fn chosen_address() -> Option<CoreScript> {
    Some(CoreScript::from_bytes(vec![0x51]))
}

async fn withdrawal(
    identity: &Identity,
    signer: &Arc<RecordingSigner>,
    output_script: Option<CoreScript>,
    preferred: PreferredKeyPurposeForSigningWithdrawal,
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
        PlatformVersion::latest(),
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
