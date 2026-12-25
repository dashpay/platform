//! The key that signs a transition moving an identity's credits: a transfer, a transfer to
//! Platform addresses, a shield or a withdrawal.

use crate::identity::accessors::IdentityGettersV0;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// Whether an automatic choice may offer `key` to `signer`.
///
/// A disabled key is never offered: Platform refuses its signature at every protocol version
/// (`PublicKeyIsDisabledError`). The key's type is checked beside the signer because a signer
/// can report holding a key whose type cannot sign a transition, such as a masternode payout
/// to a script.
pub(crate) fn can_sign_credit_transition<S: Signer<IdentityPublicKey>>(
    key: &IdentityPublicKey,
    signer: &S,
    platform_version: &PlatformVersion,
) -> bool {
    !key.is_disabled()
        && key.key_type().signs_state_transitions()
        && key.key_type().initial_protocol_version() <= platform_version.protocol_version
        && signer.can_sign_with(key)
}

/// The TRANSFER key a transition from `identity` signs with. A `signing_key` the caller names is
/// used or refused, never replaced by another. When none is named, it is the identity's first
/// TRANSFER key of one of `security_levels` that `signer` can sign with.
pub(crate) fn transfer_signing_key<'a, S: Signer<IdentityPublicKey>>(
    identity: &'a Identity,
    signer: &S,
    signing_key: Option<&'a IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    platform_version: &PlatformVersion,
) -> Result<&'a IdentityPublicKey, ProtocolError> {
    match signing_key {
        Some(key) if signer.can_sign_with(key) => Ok(key),
        Some(_) => Err(
            ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                "specified transfer public key cannot be used for signing".to_string(),
            ),
        ),
        None => identity
            .public_keys()
            .values()
            .find(|key| {
                key.purpose() == Purpose::TRANSFER
                    && security_levels.contains(&key.security_level())
                    && can_sign_credit_transition(key, signer, platform_version)
            })
            .ok_or_else(|| {
                for (key_id, key) in identity.public_keys() {
                    tracing::debug!(
                        identity_id = %identity.id(),
                        key_id,
                        purpose = ?key.purpose(),
                        security_level = ?key.security_level(),
                        key_type = ?key.key_type(),
                        disabled = key.is_disabled(),
                        signer_holds = signer.can_sign_with(key),
                        "no transfer key to sign with: key passed over"
                    );
                }
                ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                    "no transfer public key the signer can sign with".to_string(),
                )
            }),
    }
}
