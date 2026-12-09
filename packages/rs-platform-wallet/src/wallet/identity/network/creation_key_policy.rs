//! The wallet's own rules for the keys of a new identity, on top of Platform's admission rules
//! (`key_admission`): checked before a registration funds or sends anything.
//!
//! Platform accepts an identity whose only authentication key is its MASTER key, registers a
//! disabled key as enabled (a key in creation carries no disabled state), and refuses an
//! expired key only at block time, after the registration has been paid for. The wallet
//! refuses each of these up front.

use std::collections::BTreeMap;
use std::time::Duration;

use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose, SecurityLevel};

use super::key_selection::PLATFORM_SIGNING_KEY_TYPES;
use crate::error::PlatformWalletError;
use crate::util::now_ms;

/// The authentication levels a new identity needs a signing key at: MASTER to update the
/// identity, CRITICAL for tokens and HIGH for documents. No MEDIUM key: no system contract
/// accepts a MEDIUM signature, and the six-key creation limit leaves no room for one next to the
/// DashPay encryption pair.
const REQUIRED_AUTHENTICATION_LEVELS: [SecurityLevel; 3] = [
    SecurityLevel::MASTER,
    SecurityLevel::CRITICAL,
    SecurityLevel::HIGH,
];

/// The authentication levels a caller may leave out of a new identity.
const WAIVABLE_AUTHENTICATION_LEVELS: [SecurityLevel; 2] =
    [SecurityLevel::CRITICAL, SecurityLevel::HIGH];

/// How strictly the wallet checks the keys of a new identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreationKeyPolicy {
    /// Authentication levels the caller leaves out on purpose. Only CRITICAL and HIGH can be.
    pub allow_missing_levels: Vec<SecurityLevel>,
    /// A key with an expiry must stay valid for longer than this when the check runs. Zero
    /// still refuses a key that has already expired.
    pub expiry_margin: Duration,
}

impl CreationKeyPolicy {
    /// The default [`Self::expiry_margin`], in seconds (15 minutes).
    pub const DEFAULT_EXPIRY_MARGIN_SECS: u64 = 900;
}

impl Default for CreationKeyPolicy {
    fn default() -> Self {
        Self {
            allow_missing_levels: Vec::new(),
            expiry_margin: Duration::from_secs(Self::DEFAULT_EXPIRY_MARGIN_SECS),
        }
    }
}

/// Why the wallet refuses the keys of a new identity.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityCreationKeysError {
    /// The policy waives a level that cannot be waived (only CRITICAL and HIGH can).
    #[error("the {0:?} authentication key cannot be left out of a new identity")]
    CannotWaiveAuthenticationLevel(SecurityLevel),
    /// A key is stored under another key's ID.
    #[error("key {key_id} is stored under key ID {map_key}")]
    KeyIdMismatch { map_key: KeyID, key_id: KeyID },
    /// A key is disabled; a new identity would register it as enabled.
    #[error("key {key_id} is disabled; a new identity cannot register a disabled key")]
    DisabledKey { key_id: KeyID },
    /// A key has already expired.
    #[error("key {key_id} has already expired")]
    ExpiredKey { key_id: KeyID },
    /// A key expires within the policy's expiry margin.
    #[error("key {key_id} expires too soon to register safely")]
    ExpiresWithinMargin { key_id: KeyID },
    /// No key of a signing type is an AUTHENTICATION key at this level, and the policy does not
    /// waive it.
    #[error("a new identity needs an AUTHENTICATION key at {security_level:?} that can sign")]
    MissingAuthenticationKey { security_level: SecurityLevel },
}

/// Checks `keys` against `policy` at the wall-clock time `now_ms`. A required level counts only
/// an AUTHENTICATION key of a type Platform verifies signatures by.
fn check_creation_keys(
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    policy: &CreationKeyPolicy,
    now_ms: u64,
) -> Result<(), IdentityCreationKeysError> {
    if let Some(&level) = policy
        .allow_missing_levels
        .iter()
        .find(|level| !WAIVABLE_AUTHENTICATION_LEVELS.contains(level))
    {
        return Err(IdentityCreationKeysError::CannotWaiveAuthenticationLevel(
            level,
        ));
    }
    let cutoff =
        now_ms.saturating_add(u64::try_from(policy.expiry_margin.as_millis()).unwrap_or(u64::MAX));
    for (&map_key, key) in keys {
        let key_id = key.id();
        if map_key != key_id {
            return Err(IdentityCreationKeysError::KeyIdMismatch { map_key, key_id });
        }
        if key.disabled_at().is_some() {
            return Err(IdentityCreationKeysError::DisabledKey { key_id });
        }
        if key.is_expired_at(now_ms) {
            return Err(IdentityCreationKeysError::ExpiredKey { key_id });
        }
        if key.is_expired_at(cutoff) {
            return Err(IdentityCreationKeysError::ExpiresWithinMargin { key_id });
        }
    }
    for security_level in REQUIRED_AUTHENTICATION_LEVELS {
        let present = keys.values().any(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && key.security_level() == security_level
                && PLATFORM_SIGNING_KEY_TYPES.contains(&key.key_type())
        });
        if !present && !policy.allow_missing_levels.contains(&security_level) {
            return Err(IdentityCreationKeysError::MissingAuthenticationKey { security_level });
        }
    }
    Ok(())
}

/// Refuses `keys` that break `policy`, as [`PlatformWalletError::IdentityCreationKeys`] marked as
/// made before anything was dispatched.
pub(crate) fn refuse_keys_outside_policy(
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    policy: &CreationKeyPolicy,
) -> Result<(), PlatformWalletError> {
    check_creation_keys(keys, policy, now_ms())
        .map_err(|error| PlatformWalletError::from(error).before_dispatch())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::identity::network::{
        classical_new_identity_keys, new_identity_keys, CLASSICAL_NEW_IDENTITY_KEY_COUNT,
    };
    use dashcore::Network;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;

    const NOW: u64 = 1_800_000_000_000;
    const MINUTE: u64 = 60_000;

    fn key(
        id: KeyID,
        purpose: Purpose,
        level: SecurityLevel,
        key_type: KeyType,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: level,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: vec![id as u8; 33].into(),
            disabled_at: None,
        }
        .into()
    }

    fn auth(id: KeyID, level: SecurityLevel) -> IdentityPublicKey {
        key(id, Purpose::AUTHENTICATION, level, KeyType::ECDSA_SECP256K1)
    }

    fn expiring(id: KeyID, level: SecurityLevel, expires_at: u64) -> IdentityPublicKey {
        IdentityPublicKeyV1 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: vec![id as u8; 33].into(),
            disabled_at: None,
            total_budget: None,
            expires_at: Some(expires_at),
        }
        .into()
    }

    fn set(
        keys: impl IntoIterator<Item = IdentityPublicKey>,
    ) -> BTreeMap<KeyID, IdentityPublicKey> {
        keys.into_iter().map(|key| (key.id(), key)).collect()
    }

    fn full_set() -> BTreeMap<KeyID, IdentityPublicKey> {
        set([
            auth(0, SecurityLevel::MASTER),
            auth(1, SecurityLevel::CRITICAL),
            auth(2, SecurityLevel::HIGH),
            key(
                3,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                KeyType::ECDSA_SECP256K1,
            ),
        ])
    }

    fn check(keys: &BTreeMap<KeyID, IdentityPublicKey>) -> Result<(), IdentityCreationKeysError> {
        check_creation_keys(keys, &CreationKeyPolicy::default(), NOW)
    }

    fn waiving(levels: &[SecurityLevel]) -> CreationKeyPolicy {
        CreationKeyPolicy {
            allow_missing_levels: levels.to_vec(),
            ..CreationKeyPolicy::default()
        }
    }

    #[test]
    fn should_accept_the_keys_the_wallet_derives_for_a_new_identity() {
        let seed = [7u8; 64];
        let latest = PlatformVersion::latest().protocol_version;
        let post_quantum = new_identity_keys(&seed, Network::Testnet, 0, latest)
            .expect("post-quantum keys")
            .keys;
        let classical = classical_new_identity_keys(
            &seed,
            Network::Testnet,
            0,
            CLASSICAL_NEW_IDENTITY_KEY_COUNT,
        )
        .expect("classical keys");
        for keys in [post_quantum, classical] {
            let keys = set(keys.into_iter().map(|key| key.key));
            assert_eq!(check(&keys), Ok(()));
        }
        assert_eq!(check(&full_set()), Ok(()));
    }

    #[test]
    fn should_refuse_a_set_missing_a_critical_or_high_authentication_key() {
        for level in WAIVABLE_AUTHENTICATION_LEVELS {
            let mut keys = full_set();
            keys.retain(|_, key| {
                !(key.purpose() == Purpose::AUTHENTICATION && key.security_level() == level)
            });
            assert_eq!(
                check(&keys),
                Err(IdentityCreationKeysError::MissingAuthenticationKey {
                    security_level: level
                })
            );
        }
        assert_eq!(
            check(&BTreeMap::new()),
            Err(IdentityCreationKeysError::MissingAuthenticationKey {
                security_level: SecurityLevel::MASTER
            })
        );
    }

    #[test]
    fn should_accept_a_set_missing_only_the_levels_the_policy_waives() {
        let master_only = set([auth(0, SecurityLevel::MASTER)]);
        let both = waiving(&WAIVABLE_AUTHENTICATION_LEVELS);
        assert_eq!(check_creation_keys(&master_only, &both, NOW), Ok(()));
        assert_eq!(
            check_creation_keys(&master_only, &waiving(&[SecurityLevel::HIGH]), NOW),
            Err(IdentityCreationKeysError::MissingAuthenticationKey {
                security_level: SecurityLevel::CRITICAL
            })
        );
    }

    #[test]
    fn should_refuse_a_policy_that_waives_master_or_medium() {
        for level in [SecurityLevel::MASTER, SecurityLevel::MEDIUM] {
            assert_eq!(
                check_creation_keys(&full_set(), &waiving(&[level]), NOW),
                Err(IdentityCreationKeysError::CannotWaiveAuthenticationLevel(
                    level
                ))
            );
        }
    }

    #[test]
    fn should_not_count_a_transfer_or_non_signing_key_for_a_required_level() {
        let mut keys = full_set();
        keys.insert(
            2,
            key(
                2,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                KeyType::BIP13_SCRIPT_HASH,
            ),
        );
        let missing_high = Err(IdentityCreationKeysError::MissingAuthenticationKey {
            security_level: SecurityLevel::HIGH,
        });
        assert_eq!(check(&keys), missing_high);
        keys.insert(
            2,
            key(
                2,
                Purpose::TRANSFER,
                SecurityLevel::HIGH,
                KeyType::ECDSA_SECP256K1,
            ),
        );
        assert_eq!(check(&keys), missing_high);
    }

    #[test]
    fn should_refuse_a_disabled_key() {
        let mut keys = full_set();
        keys.get_mut(&3).expect("key 3").set_disabled_at(NOW - 1);
        assert_eq!(
            check(&keys),
            Err(IdentityCreationKeysError::DisabledKey { key_id: 3 })
        );
    }

    #[test]
    fn should_refuse_a_key_stored_under_another_id() {
        let mut keys = full_set();
        let key = keys.remove(&3).expect("key 3");
        keys.insert(4, key);
        assert_eq!(
            check(&keys),
            Err(IdentityCreationKeysError::KeyIdMismatch {
                map_key: 4,
                key_id: 3
            })
        );
    }

    #[test]
    fn should_refuse_keys_expiring_within_the_margin_and_accept_later_ones() {
        let with_expiry = |expires_at| {
            let mut keys = full_set();
            keys.insert(2, expiring(2, SecurityLevel::HIGH, expires_at));
            keys
        };
        assert_eq!(check(&with_expiry(NOW + 20 * MINUTE)), Ok(()));
        assert_eq!(
            check(&with_expiry(NOW + 10 * MINUTE)),
            Err(IdentityCreationKeysError::ExpiresWithinMargin { key_id: 2 })
        );
        assert_eq!(
            check(&with_expiry(NOW)),
            Err(IdentityCreationKeysError::ExpiredKey { key_id: 2 })
        );

        let no_margin = CreationKeyPolicy {
            expiry_margin: Duration::ZERO,
            ..CreationKeyPolicy::default()
        };
        assert_eq!(
            check_creation_keys(&with_expiry(NOW + 10 * MINUTE), &no_margin, NOW),
            Ok(())
        );
        assert_eq!(
            check_creation_keys(&with_expiry(NOW), &no_margin, NOW),
            Err(IdentityCreationKeysError::ExpiredKey { key_id: 2 })
        );

        let unbounded = CreationKeyPolicy {
            expiry_margin: Duration::MAX,
            ..CreationKeyPolicy::default()
        };
        assert_eq!(
            check_creation_keys(&with_expiry(u64::MAX), &unbounded, NOW),
            Err(IdentityCreationKeysError::ExpiresWithinMargin { key_id: 2 })
        );
    }

    #[test]
    fn should_mark_a_refusal_as_made_before_dispatch() {
        let error = refuse_keys_outside_policy(&BTreeMap::new(), &CreationKeyPolicy::default())
            .expect_err("an empty set has no MASTER key");
        assert!(matches!(
            error,
            PlatformWalletError::IdentityCreationKeys(
                IdentityCreationKeysError::MissingAuthenticationKey { .. }
            )
        ));
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    }
}
