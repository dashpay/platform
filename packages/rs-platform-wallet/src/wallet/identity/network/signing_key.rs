//! Signer-aware identity key selection shared by wallet operations.

use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;

pub(super) struct SignerRef<'a, S: ?Sized>(pub(super) &'a S);

impl<'a, S: ?Sized> std::fmt::Debug for SignerRef<'a, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerRef")
    }
}

#[async_trait]
impl<'a, K, S> Signer<K> for SignerRef<'a, S>
where
    K: Send + Sync,
    S: Signer<K> + ?Sized + Send + Sync,
{
    async fn sign(&self, key: &K, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &K,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &K) -> bool {
        self.0.can_sign_with(key)
    }
}

/// Preserve the signer's unavailable-key discriminator through SDK and FFI errors.
fn signing_key_unavailable(key: &IdentityPublicKey) -> dash_sdk::Error {
    ProtocolError::Generic(format!(
        "{SIGNER_KEY_UNAVAILABLE_PREFIX}Signing key {} is unavailable to signer",
        key.id()
    ))
    .into()
}

/// `key` itself, or the signer-unavailable error when `signer` cannot sign with it.
pub(super) fn require_available<'a>(
    key: &'a IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
) -> Result<&'a IdentityPublicKey, dash_sdk::Error> {
    if signer.can_sign_with(key) {
        Ok(key)
    } else {
        Err(signing_key_unavailable(key))
    }
}

/// The first of the eligible `keys` that `signer` can sign with.
/// `Ok(None)` means no eligible key; `Err` means eligible keys are unavailable.
pub(super) fn first_available<'a>(
    keys: impl Iterator<Item = &'a IdentityPublicKey>,
    signer: &impl Signer<IdentityPublicKey>,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut unavailable = None;
    for key in keys {
        if signer.can_sign_with(key) {
            return Ok(Some(key));
        }
        unavailable.get_or_insert(key);
    }
    unavailable.map_or(Ok(None), |key| Err(signing_key_unavailable(key)))
}

/// Signer-aware `get_first_public_key_matching`: key-ID order, same eligibility policy.
/// Call on an identity snapshot, outside wallet manager guards.
/// `Ok(None)` means no eligible key; `Err` means eligible keys are unavailable.
pub(super) trait AvailableSigningKey {
    fn available_signing_key(
        &self,
        signer: &impl Signer<IdentityPublicKey>,
        purpose: Purpose,
        security_levels: &[SecurityLevel],
        key_types: &[KeyType],
        allow_disabled: bool,
    ) -> Result<Option<&IdentityPublicKey>, dash_sdk::Error>;
}

impl AvailableSigningKey for Identity {
    fn available_signing_key(
        &self,
        signer: &impl Signer<IdentityPublicKey>,
        purpose: Purpose,
        security_levels: &[SecurityLevel],
        key_types: &[KeyType],
        allow_disabled: bool,
    ) -> Result<Option<&IdentityPublicKey>, dash_sdk::Error> {
        let eligible = self.public_keys().values().filter(|key| {
            key.purpose() == purpose
                && security_levels.contains(&key.security_level())
                && key_types.contains(&key.key_type())
                && (allow_disabled || !key.is_disabled())
        });
        first_available(eligible, signer)
    }
}

/// Respect explicit keys; automatic withdrawals exhaust TRANSFER before OWNER.
pub(super) fn credit_signing_key<'a>(
    identity: &'a Identity,
    explicit: Option<&'a IdentityPublicKey>,
    signer: &impl Signer<IdentityPublicKey>,
    allow_owner: bool,
) -> Result<&'a IdentityPublicKey, dash_sdk::Error> {
    if let Some(key) = explicit {
        return require_available(key, signer);
    }
    let mut unavailable = None;
    for purpose in [Purpose::TRANSFER]
        .into_iter()
        .chain(allow_owner.then_some(Purpose::OWNER))
    {
        match identity.available_signing_key(
            signer,
            purpose,
            &SecurityLevel::full_range(),
            &KeyType::all_key_types(),
            true,
        ) {
            Ok(Some(key)) => return Ok(key),
            Ok(None) => {}
            Err(error) => {
                unavailable.get_or_insert(error);
            }
        }
    }
    Err(unavailable.unwrap_or_else(|| {
        ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
            "No requested credit signing key available to signer".to_string(),
        )
        .into()
    }))
}

#[cfg(test)]
pub(super) mod tests;
