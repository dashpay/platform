use super::IdentityPublicKeyInCreation;
use crate::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
use crate::consensus::state::identity::temporary_identity_public_key_limit_exceeded_error::TemporaryIdentityPublicKeyLimitExceededError;
use crate::fee::Credits;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use crate::identity::{IdentityPublicKey, KeyID, TimestampMillis};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// The bounds on a temporary classical key. Each is absent before protocol version 16.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemporaryClassicalKeyBounds {
    /// Longest the key may last, in milliseconds: the furthest its expiry may be from the time
    /// of the block that adds the key or moves its expiry
    /// (`SystemLimits::max_temporary_classical_key_lifetime_ms`).
    pub max_lifetime_ms: Option<u64>,
    /// Most credits the key may carry as its total budget
    /// (`SystemLimits::max_temporary_classical_key_budget`).
    pub max_total_budget: Option<Credits>,
}

impl TemporaryClassicalKeyBounds {
    /// The bounds at `platform_version`.
    pub fn at(platform_version: &PlatformVersion) -> Self {
        let limits = &platform_version.system_limits;
        Self {
            max_lifetime_ms: limits.max_temporary_classical_key_lifetime_ms,
            max_total_budget: limits.max_temporary_classical_key_budget,
        }
    }

    /// The bounds on this key, if its type is allowed only because it expires.
    pub fn for_key(
        key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Self>, ProtocolError> {
        Ok(IdentityPublicKeyInCreation::is_temporary_classical_key(
            key.key_type(),
            key.purpose(),
            key.security_level(),
            key.expires_at().is_some(),
            platform_version,
        )?
        .then(|| Self::at(platform_version)))
    }

    /// The last expiry allowed in a block at this time, inclusive.
    pub fn latest_expiry(&self, block_time: TimestampMillis) -> Option<TimestampMillis> {
        self.max_lifetime_ms
            .map(|lifetime| block_time.saturating_add(lifetime))
    }

    /// Refuse a missing or excessive total budget, including one left unchanged by an update.
    pub fn budget_error(
        &self,
        id: KeyID,
        budget: Option<Credits>,
    ) -> Option<TemporaryIdentityPublicKeyLimitExceededError> {
        let maximum = self.max_total_budget?;
        budget.is_none_or(|value| value > maximum).then(|| {
            TemporaryIdentityPublicKeyLimitExceededError::new(id, KeyLimit::Budget, budget, maximum)
        })
    }

    /// Refuse a missing or excessive expiry, including one left unchanged by an update.
    pub fn expiry_error(
        &self,
        id: KeyID,
        expiry: Option<TimestampMillis>,
        block_time: TimestampMillis,
    ) -> Option<TemporaryIdentityPublicKeyLimitExceededError> {
        let maximum = self.latest_expiry(block_time)?;
        expiry.is_none_or(|value| value > maximum).then(|| {
            TemporaryIdentityPublicKeyLimitExceededError::new(id, KeyLimit::Expiry, expiry, maximum)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::{KeyType, Purpose, SecurityLevel};

    #[test]
    fn should_apply_temporary_bounds_only_to_expiring_classical_keys_that_need_an_expiry() {
        let latest = PlatformVersion::latest();
        for (key_type, security_level, applies) in [
            (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH, false),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::CRITICAL, false),
            (KeyType::ECDSA_P384, SecurityLevel::HIGH, true),
            (KeyType::ECDSA_P384, SecurityLevel::CRITICAL, true),
            (KeyType::ECDSA_P384, SecurityLevel::MEDIUM, false),
            (KeyType::ML_DSA_65, SecurityLevel::HIGH, false),
        ] {
            let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                key_type,
                security_level,
                purpose: Purpose::AUTHENTICATION,
                ..Default::default()
            });
            assert_eq!(
                TemporaryClassicalKeyBounds::for_key(&key, latest).unwrap(),
                None
            );
            let key = key.with_limits(None, Some(100));
            assert_eq!(
                TemporaryClassicalKeyBounds::for_key(&key, PlatformVersion::get(15).unwrap())
                    .unwrap(),
                None
            );
            assert_eq!(
                TemporaryClassicalKeyBounds::for_key(&key, latest).unwrap(),
                applies.then(|| TemporaryClassicalKeyBounds::at(latest))
            );
        }
    }

    #[test]
    fn should_enforce_inclusive_temporary_bounds_without_wrapping_block_time() {
        let bounds = TemporaryClassicalKeyBounds::at(PlatformVersion::latest());
        let most = bounds.max_total_budget.unwrap();
        let latest = 100 + bounds.max_lifetime_ms.unwrap();
        assert_eq!(bounds.latest_expiry(u64::MAX), Some(u64::MAX));
        assert_eq!(bounds.budget_error(7, Some(most)), None);
        assert_eq!(bounds.expiry_error(7, Some(latest), 100), None);
        for value in [None, Some(most + 1)] {
            assert_eq!(
                bounds.budget_error(7, value),
                Some(TemporaryIdentityPublicKeyLimitExceededError::new(
                    7,
                    KeyLimit::Budget,
                    value,
                    most
                ))
            );
        }
        for value in [None, Some(latest + 1)] {
            assert_eq!(
                bounds.expiry_error(7, value, 100),
                Some(TemporaryIdentityPublicKeyLimitExceededError::new(
                    7,
                    KeyLimit::Expiry,
                    value,
                    latest
                ))
            );
        }
    }
}
