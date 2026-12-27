//! Which of an identity's keys the wallet lets an identity update disable.
//!
//! Client policy, not consensus: Platform itself protects MASTER keys only.

use std::collections::BTreeSet;

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::Sdk;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::version::feature_initial_protocol_versions::EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;

use super::key_selection::PLATFORM_SIGNING_KEY_TYPES;
use super::IdentityWallet;
use crate::WalletResult;

/// Why the wallet does not disable a key. The text is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyDisableRefusal {
    /// DIP-11: a key can only be disabled if another valid key is enabled at its level.
    #[error(
        "Key {key_id} is the last {security_level} authentication key of this identity that has \
         no limits and no contract bounds. Add another {security_level} authentication key first."
    )]
    LastAuthenticationKey {
        key_id: KeyID,
        security_level: SecurityLevel,
    },
    /// Wallet policy: without a transfer key the identity's credits cannot be moved.
    #[error(
        "Key {key_id} is the last transfer key of this identity that can sign. Without one its \
         credits cannot be transferred or withdrawn. Add another transfer key first."
    )]
    LastTransferKey { key_id: KeyID },
    /// Platform takes a MASTER key's disable only together with its replacement.
    #[error(
        "Key {key_id} is a MASTER key. Platform disables one only in an update that also adds \
         its replacement."
    )]
    MasterKey { key_id: KeyID },
}

/// What an identity must keep one key for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeptRole {
    Authentication(SecurityLevel),
    Transfer,
}

/// The role `key` fills, or `None` for a key that may always be disabled and replaces no other.
///
/// An authentication key with a budget, an expiry or contract bounds fills none. That is what an
/// app is given (a browser's login key, a DashConnect session key), and the user must be able to
/// revoke it without a replacement. It does not stand in for a full key either: it stops signing
/// on its own, or signs for some contracts only. Emergency switches are not asked: a key they
/// stop may sign again later.
fn kept_role(key: &IdentityPublicKey) -> Option<KeptRole> {
    if key.is_disabled() || !PLATFORM_SIGNING_KEY_TYPES.contains(&key.key_type()) {
        return None;
    }
    match key.purpose() {
        Purpose::AUTHENTICATION if !key.has_limits() && key.contract_bounds().is_none() => {
            Some(KeptRole::Authentication(key.security_level()))
        }
        // Platform takes a transfer or withdrawal from a CRITICAL key only.
        Purpose::TRANSFER if key.security_level() == SecurityLevel::CRITICAL => {
            Some(KeptRole::Transfer)
        }
        _ => None,
    }
}

/// Refuses an update of `identity` that leaves a role of a key it disables with no key: the same
/// authentication level (a stronger one does not stand in) or transfers. Keys the update adds
/// count when their type is active at `platform_version`; a held key's type always is. A key of a
/// stopped type does not count as remaining, but one that is disabled is still judged. Ids the
/// identity does not hold and keys already disabled are not.
fn check_keys_can_be_disabled(
    identity: &Identity,
    add_public_keys: &[IdentityPublicKey],
    disable_public_keys: &[KeyID],
    stopped_key_types: &StoppedKeyTypes,
    platform_version: &PlatformVersion,
) -> Result<(), KeyDisableRefusal> {
    let disabled: BTreeSet<KeyID> = disable_public_keys.iter().copied().collect();
    let remaining: Vec<KeptRole> = identity
        .public_keys()
        .values()
        .filter(|key| !disabled.contains(&key.id()))
        .chain(add_public_keys.iter().filter(|key| {
            key.key_type().initial_protocol_version() <= platform_version.protocol_version
        }))
        .filter(|key| !stopped_key_types.contains(key.key_type()))
        .filter_map(kept_role)
        .collect();
    for key_id in disabled {
        let lost = identity
            .public_keys()
            .get(&key_id)
            .and_then(kept_role)
            .filter(|role| !remaining.contains(role));
        match lost {
            Some(KeptRole::Authentication(security_level)) => {
                return Err(KeyDisableRefusal::LastAuthenticationKey {
                    key_id,
                    security_level,
                })
            }
            Some(KeptRole::Transfer) => return Err(KeyDisableRefusal::LastTransferKey { key_id }),
            None => {}
        }
    }
    Ok(())
}

/// [`check_keys_can_be_disabled`] for an update about to be signed, or `None` when it may be. When
/// the update disables a transfer key and another one remains, the emergency switches are read
/// now, with a proof: the SDK knows of no stopped type until it has read them. A failed read is an
/// error, so the update is not signed.
pub(super) async fn key_disable_refusal_now(
    sdk: &Sdk,
    identity: &Identity,
    add_public_keys: &[IdentityPublicKey],
    disable_public_keys: &[KeyID],
    platform_version: &PlatformVersion,
) -> Result<Option<KeyDisableRefusal>, dash_sdk::Error> {
    let check = || {
        check_keys_can_be_disabled(
            identity,
            add_public_keys,
            disable_public_keys,
            &sdk.stopped_key_types(),
            platform_version,
        )
        .err()
    };
    let refusal = check();
    let disables_a_transfer_key = disable_public_keys
        .iter()
        .filter_map(|key_id| identity.public_keys().get(key_id))
        .any(|key| kept_role(key) == Some(KeptRole::Transfer));
    if refusal.is_some()
        || !disables_a_transfer_key
        || sdk.network_protocol_version_now().await? < EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION
    {
        return Ok(refusal);
    }
    sdk.emergency_switch_snapshot().await?;
    Ok(check())
}

impl IdentityWallet {
    /// Why an update that only disables the key `key_id` of `identity_id` would be refused, or
    /// `None` when it may be sent. Judges by the identity and the emergency switches as the wallet
    /// last read them and asks the network nothing;
    /// [`Self::update_identity_with_external_signer`] refreshes and checks again.
    pub async fn key_disable_refusal(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
    ) -> WalletResult<Option<KeyDisableRefusal>> {
        let (identity, _) = self.held_identity(identity_id).await?;
        let is_enabled_master = identity
            .public_keys()
            .get(&key_id)
            .is_some_and(|key| key.security_level() == SecurityLevel::MASTER && !key.is_disabled());
        if is_enabled_master {
            return Ok(Some(KeyDisableRefusal::MasterKey { key_id }));
        }
        let sdk = &self.core.sdk;
        Ok(check_keys_can_be_disabled(
            &identity,
            &[],
            &[key_id],
            &sdk.stopped_key_types(),
            sdk.version(),
        )
        .err())
    }
}

#[cfg(test)]
mod tests;
