//! Raise the limits of one of an identity's authentication keys (protocol version 14).
//!
//! A key registered with a total budget or an expiry cannot be edited by an identity update.
//! [`UpdateIdentityKeyLimits`] raises the budget (the key's `total_budget` and what is left of it
//! grow by the same amount) or moves the expiry later. An update only ever loosens limits.
//!
//! ```ignore
//! let key = identity
//!     .top_up_key_budget(&sdk, key_id, dash_to_credits!(0.5), None, signer, None)
//!     .await?;
//! ```

use super::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::signer::Signer;
use dpp::identity::{
    Identity, IdentityPublicKey, KeyID, PartialIdentity, Purpose, SecurityLevel, TimestampMillis,
};
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::state_transition::identity_key_limits_update_transition::methods::IdentityKeyLimitsUpdateTransitionMethodsV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

use crate::platform::identity_keys::check_temporary_key_limits;
use crate::platform::readable::{dash_text, utc_text_pair};
use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::{FetchMany, IdentityKeysQuery};
use crate::{Error, Sdk};

use super::waitable::Waitable;

#[async_trait::async_trait]
pub trait UpdateIdentityKeyLimits: Waitable {
    /// Raises the limits of the key `key_id` of this identity: `total_budget` is the new total
    /// (greater than the current one), `expires_at` the new expiry (later than the current one);
    /// at least one must be given. No identity revision is claimed, so the identity only needs
    /// to hold the signing key: a total computed from a stale key still executes if it raises
    /// the stored one, and is refused, paid, if it does not. A target key absent from the
    /// identity is fetched before signing to check expiry and temporary key bounds.
    ///
    /// If `signing_key_to_use` is not set, the first MASTER key, else the first CRITICAL
    /// authentication key without limits and without contract bounds, that the signer can sign
    /// with is used.
    ///
    /// This method resolves once the key is proved to hold the requested limits, with the key
    /// as it is stored after the update.
    #[allow(clippy::too_many_arguments)]
    async fn update_key_limits<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        total_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, Error>;

    /// Adds `amount` credits to the total budget of the key `key_id`, and to what is left of it.
    /// [`raised_key_limits`] refuses a missing budget or a zero amount. [`Self::update_key_limits`]
    /// then checks expiry and temporary key bounds before signing.
    async fn top_up_key_budget<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        amount: Credits,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, Error>;

    /// Moves the expiry of the key `key_id` to `expires_at`, later than its current expiry.
    /// [`raised_key_limits`] refuses a missing expiry or an expiry that does not move later.
    /// [`Self::update_key_limits`] then checks expiry and temporary key bounds before signing.
    async fn extend_key_expiry<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        expires_at: TimestampMillis,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, Error>;
}

#[async_trait::async_trait]
impl UpdateIdentityKeyLimits for Identity {
    #[allow(clippy::too_many_arguments)]
    async fn update_key_limits<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        total_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, Error> {
        self.update_key_limits_with_wait_result(
            sdk,
            key_id,
            total_budget,
            expires_at,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    async fn top_up_key_budget<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        amount: Credits,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, Error> {
        self.top_up_key_budget_with_wait_result(
            sdk,
            key_id,
            amount,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    async fn extend_key_expiry<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        expires_at: TimestampMillis,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, Error> {
        self.extend_key_expiry_with_wait_result(
            sdk,
            key_id,
            expires_at,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

/// The [`UpdateIdentityKeyLimits`] writes that return the rewritten key with what their wait
/// established.
#[async_trait::async_trait]
pub trait UpdateIdentityKeyLimitsWithWaitResult: UpdateIdentityKeyLimits {
    /// [`UpdateIdentityKeyLimits::update_key_limits`] that returns the rewritten key with the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    #[allow(clippy::too_many_arguments)]
    async fn update_key_limits_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        total_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<IdentityPublicKey>, Error>;

    /// [`UpdateIdentityKeyLimits::top_up_key_budget`] that returns the rewritten key with what
    /// the wait established.
    async fn top_up_key_budget_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        amount: Credits,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<IdentityPublicKey>, Error>;

    /// [`UpdateIdentityKeyLimits::extend_key_expiry`] that returns the rewritten key with what
    /// the wait established.
    async fn extend_key_expiry_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        expires_at: TimestampMillis,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<IdentityPublicKey>, Error>;
}

#[async_trait::async_trait]
impl UpdateIdentityKeyLimitsWithWaitResult for Identity {
    #[allow(clippy::too_many_arguments)]
    async fn update_key_limits_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        total_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<IdentityPublicKey>, Error> {
        // A caller may supply only the signing key. Prove the target in that case so an
        // omitted limit is checked against the value the key already carries.
        let fetched;
        let key = match self.public_keys().get(&key_id) {
            Some(key) => key,
            None => {
                fetched = IdentityPublicKey::fetch_many(
                    sdk,
                    IdentityKeysQuery::new(self.id(), vec![key_id]),
                )
                .await?
                .swap_remove(&key_id)
                .flatten()
                .ok_or_else(|| Error::InvalidRequest(format!("identity has no key {key_id}")))?;
                &fetched
            }
        };
        if key.expires_at().is_some() {
            let network = sdk.network_protocol_version_now().await?;
            check_temporary_key_limits(
                key,
                total_budget,
                expires_at,
                sdk.verified_block_time_ms(),
                PlatformVersion::get(network)?,
            )?;
        }

        let signing_key_id = match signing_key_to_use {
            Some(key) => key.id(),
            None => signing_key_for_key_limits_update(self, &signer)?,
        };
        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();
        let placeholder = PlaceholderSigner(&signer);
        sdk.ensure_valid_before_signing(
            settings,
            |version| {
                build_update(
                    self,
                    signing_key_id,
                    key_id,
                    total_budget,
                    expires_at,
                    user_fee_increase,
                    PLACEHOLDER_NONCE,
                    &placeholder,
                    version,
                )
            },
            sdk.version(),
        )
        .await?;

        let state_transition = sdk
            .sign_with_identity_nonce(self.id(), settings, |new_identity_nonce| async move {
                let state_transition = {
                    build_update(
                        self,
                        signing_key_id,
                        key_id,
                        total_budget,
                        expires_at,
                        user_fee_increase,
                        new_identity_nonce,
                        &signer,
                        sdk.version(),
                    )
                }
                .await?;
                sdk.ensure_valid_state_transition(&state_transition, settings)
                    .await?;
                Ok(state_transition)
            })
            .await?;

        // The proof shows the rewritten key, not this exact transition (the nonce is not
        // stored), so it is waited for as affected state.
        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result(sdk, settings)
            .await?
            .try_map(|mut identity: PartialIdentity| {
                identity.loaded_public_keys.remove(&key_id).ok_or_else(|| {
                    Error::Generic(format!(
                        "expected key {key_id} in the proved identity after the key limits update"
                    ))
                })
            })
    }

    async fn top_up_key_budget_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        amount: Credits,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<IdentityPublicKey>, Error> {
        let (total_budget, expires_at) = raised_key_limits(self, key_id, Some(amount), None)?;
        self.update_key_limits_with_wait_result(
            sdk,
            key_id,
            total_budget,
            expires_at,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
    }

    async fn extend_key_expiry_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        key_id: KeyID,
        expires_at: TimestampMillis,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<IdentityPublicKey>, Error> {
        let (total_budget, expires_at) = raised_key_limits(self, key_id, None, Some(expires_at))?;
        self.update_key_limits_with_wait_result(
            sdk,
            key_id,
            total_budget,
            expires_at,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_update(
    identity: &Identity,
    signing_key_id: KeyID,
    key_id: KeyID,
    total_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    user_fee_increase: UserFeeIncrease,
    nonce: IdentityNonce,
    signer: &impl Signer<IdentityPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    Ok(
        IdentityKeyLimitsUpdateTransition::try_from_identity_with_signer(
            identity,
            &signing_key_id,
            key_id,
            total_budget,
            expires_at,
            nonce,
            user_fee_increase,
            signer,
            platform_version,
            None,
        )
        .await?,
    )
}

/// The absolute limits to send for adding `add_budget` credits to the budget of the key
/// `key_id` of `identity` and moving its expiry to `expires_at`, computed from the key as the
/// identity holds it. What consensus would refuse and charge for is refused here for free: a
/// disabled key (40208), a limit the key does not have (40220), and a value that does not
/// raise it (40221). A key cannot be enabled again, so a copy of the identity that shows it
/// disabled is never too old to refuse on.
///
/// This computes the change without a block time. For a checked preview use
/// [`raised_key_limits_at`]. [`UpdateIdentityKeyLimits::update_key_limits`] checks expiry and
/// temporary key bounds at the proved network version and block time before signing.
pub fn raised_key_limits(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
) -> Result<(Option<Credits>, Option<TimestampMillis>), Error> {
    limits_for_key(target_key(identity, key_id)?, add_budget, expires_at)
}

/// Like [`raised_key_limits`], also check the resulting expiry and temporary bounds at the
/// proved block. With neither change requested, return `(None, None)` for an enabled key
/// without validating the stored limits. This lets a wallet display even an expired key.
pub fn raised_key_limits_at(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> Result<(Option<Credits>, Option<TimestampMillis>), Error> {
    let key = target_key(identity, key_id)?;
    let (total, expiry) = limits_for_key(key, add_budget, expires_at)?;
    if total.is_some() || expiry.is_some() {
        check_temporary_key_limits(key, total, expiry, proved_time, platform_version)?;
    }
    Ok((total, expiry))
}

fn target_key(identity: &Identity, key_id: KeyID) -> Result<&IdentityPublicKey, Error> {
    identity
        .public_keys()
        .get(&key_id)
        .ok_or_else(|| Error::Generic(format!("identity has no key {key_id}")))
}

fn limits_for_key(
    key: &IdentityPublicKey,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
) -> Result<(Option<Credits>, Option<TimestampMillis>), Error> {
    let key_id = key.id();
    if key.is_disabled() {
        return Err(Error::Generic(format!(
            "key {key_id} is disabled: the limits of a disabled key cannot be raised"
        )));
    }

    let total_budget = add_budget
        .map(|amount| {
            let current = key.total_budget().ok_or_else(|| {
                Error::Generic(format!(
                    "key {key_id} has no budget to top up: a budget can be raised, not added"
                ))
            })?;
            if amount == 0 {
                return Err(Error::Generic(format!(
                    "adding nothing to the budget of key {key_id} would be refused as not raising it"
                )));
            }
            current.checked_add(amount).ok_or_else(|| {
                Error::Generic(format!(
                    "adding {} to the budget of key {key_id} is more than a budget can hold",
                    dash_text(amount)
                ))
            })
        })
        .transpose()?;

    let expires_at = expires_at
        .map(|expires_at| {
            let current = key.expires_at().ok_or_else(|| {
                Error::Generic(format!(
                    "key {key_id} has no expiry to extend: an expiry can be moved later, not added"
                ))
            })?;
            if expires_at <= current {
                let (asked, current) = utc_text_pair(expires_at, current);
                return Err(Error::Generic(format!(
                    "an expiry of {asked} does not move the expiry of key {key_id} later than \
                     {current}"
                )));
            }
            Ok(expires_at)
        })
        .transpose()?;

    Ok((total_budget, expires_at))
}

/// The key that signs a key limits update when the caller names none: the first MASTER key,
/// else the first CRITICAL authentication key without limits and without contract bounds (a
/// bound key may only sign batches), that is enabled and that the signer can sign with.
pub fn signing_key_for_key_limits_update<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    signer: &S,
) -> Result<KeyID, Error> {
    let candidates = |security_level: SecurityLevel| {
        identity.public_keys().values().find(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && key.security_level() == security_level
                && key.disabled_at().is_none()
                && key.contract_bounds().is_none()
                && !key.has_limits()
                && signer.can_sign_with(key)
        })
    };
    candidates(SecurityLevel::MASTER)
        .or_else(|| candidates(SecurityLevel::CRITICAL))
        .map(|key| key.id())
        .ok_or_else(|| {
            Error::Generic(
                "the signer holds no MASTER key, and no CRITICAL authentication key without limits and without contract bounds, of this identity"
                    .to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::address_funds::AddressWitness;
    #[cfg(feature = "mocks")]
    use dpp::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
    #[cfg(feature = "mocks")]
    use dpp::consensus::state::state_error::StateError;
    #[cfg(feature = "mocks")]
    use dpp::consensus::ConsensusError;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::KeyType;
    use dpp::platform_value::{BinaryData, Identifier};
    use dpp::ProtocolError;
    #[cfg(feature = "mocks")]
    use drive_proof_verifier::types::IdentityPublicKeys;
    use std::collections::BTreeMap;
    #[cfg(feature = "mocks")]
    use test_case::test_case;

    /// Holds the ids of the keys it can sign with; nothing is signed in these tests.
    #[derive(Debug)]
    struct KeyIdSigner(Vec<KeyID>);

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for KeyIdSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.0.contains(&key.id())
        }
    }

    fn authentication_key(
        id: KeyID,
        security_level: SecurityLevel,
        contract_bounds: Option<ContractBounds>,
    ) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![id as u8; 33]),
            disabled_at: None,
        })
    }

    /// MASTER key 0, a contract-bound CRITICAL key 1, an unbound CRITICAL key 2, and a CRITICAL
    /// key 3 with a budget.
    fn identity() -> Identity {
        let bounds = ContractBounds::SingleContract {
            id: Identifier::from([7; 32]),
        };
        let keys = [
            authentication_key(0, SecurityLevel::MASTER, None),
            authentication_key(1, SecurityLevel::CRITICAL, Some(bounds)),
            authentication_key(2, SecurityLevel::CRITICAL, None),
            authentication_key(3, SecurityLevel::CRITICAL, None).with_limits(Some(1_000), None),
        ];
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: keys
                .into_iter()
                .map(|key| (key.id(), key))
                .collect::<BTreeMap<_, _>>(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_check_temporary_bounds_on_both_resulting_limits_before_signing() {
        let version = PlatformVersion::latest();
        let sdk = Sdk::new_mock();
        sdk.mock_verified_protocol_version(version.protocol_version)
            .unwrap();
        let now = 1_800_000_000_000;
        sdk.mock_verified_block_time(now).unwrap();
        let latest = now
            + version
                .system_limits
                .max_temporary_classical_key_lifetime_ms
                .unwrap();
        let most = version
            .system_limits
            .max_temporary_classical_key_budget
            .unwrap();
        for (budget, expiry, new_budget, new_expiry, limit, maximum) in [
            (
                Some(most - 1),
                latest,
                Some(most + 1),
                None,
                KeyLimit::Budget,
                most,
            ),
            (
                Some(10),
                now,
                None,
                Some(latest + 1),
                KeyLimit::Expiry,
                latest,
            ),
            (None, now, None, Some(latest), KeyLimit::Budget, most),
            (
                Some(most + 1),
                now,
                None,
                Some(latest),
                KeyLimit::Budget,
                most,
            ),
            (
                Some(10),
                latest + 1,
                Some(11),
                None,
                KeyLimit::Expiry,
                latest,
            ),
        ] {
            let mut identity = identity();
            let key =
                authentication_key(3, SecurityLevel::HIGH, None).with_limits(budget, Some(expiry));
            identity.public_keys_mut().insert(3, key);
            let error = identity
                .update_key_limits(
                    &sdk,
                    3,
                    new_budget,
                    new_expiry,
                    None,
                    KeyIdSigner(vec![]),
                    None,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(error.consensus_error(), Some(ConsensusError::StateError(StateError::TemporaryIdentityPublicKeyLimitExceededError(e)))
                if e.public_key_id() == 3 && e.limit() == limit && e.maximum() == maximum),
                "{error:?}"
            );
        }
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_reach_signer_selection_at_temporary_bounds_and_for_unbounded_keys() {
        let version = PlatformVersion::latest();
        let now = 1_800_000_000_000;
        let latest = now
            + version
                .system_limits
                .max_temporary_classical_key_lifetime_ms
                .unwrap();
        let most = version
            .system_limits
            .max_temporary_classical_key_budget
            .unwrap();
        for (network, key_type, level, total, expiry) in [
            (
                version.protocol_version,
                KeyType::ECDSA_P384,
                SecurityLevel::HIGH,
                most,
                latest,
            ),
            (
                15,
                KeyType::ECDSA_SECP256K1,
                SecurityLevel::HIGH,
                most + 1,
                latest + 1,
            ),
            (
                version.protocol_version,
                KeyType::ML_DSA_65,
                SecurityLevel::HIGH,
                most + 1,
                latest + 1,
            ),
            (
                version.protocol_version,
                KeyType::ECDSA_P384,
                SecurityLevel::MEDIUM,
                most + 1,
                latest + 1,
            ),
        ] {
            let sdk = Sdk::new_mock();
            sdk.mock_verified_protocol_version(network).unwrap();
            sdk.mock_verified_block_time(now).unwrap();
            let mut identity = identity();
            let mut key = authentication_key(3, level, None).with_limits(Some(10), Some(now));
            key.set_key_type(key_type);
            identity.public_keys_mut().insert(3, key);
            let error = identity
                .update_key_limits(
                    &sdk,
                    3,
                    Some(total),
                    Some(expiry),
                    None,
                    KeyIdSigner(vec![]),
                    None,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::Generic(ref message) if message.contains("signer holds no MASTER")),
                "{error:?}"
            );
        }
    }

    #[cfg(feature = "mocks")]
    #[test_case(14, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "pv14 secp256k1")]
    #[test_case(15, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "pv15 secp256k1")]
    #[test_case(PlatformVersion::latest().protocol_version, KeyType::ECDSA_P384, SecurityLevel::MEDIUM; "p384 medium")]
    #[test_case(PlatformVersion::latest().protocol_version, KeyType::ML_DSA_65, SecurityLevel::HIGH; "ml dsa 65")]
    #[tokio::test]
    async fn should_check_expiry_on_a_budget_top_up_even_without_temporary_bounds(
        network: u32,
        key_type: KeyType,
        level: SecurityLevel,
    ) {
        let sdk = Sdk::new_mock();
        sdk.mock_verified_protocol_version(network).unwrap();
        sdk.mock_verified_block_time(100).unwrap();
        let mut identity = identity();
        let mut key = authentication_key(3, level, None).with_limits(Some(10), Some(100));
        key.set_key_type(key_type);
        identity.public_keys_mut().insert(3, key);
        let error = identity
            .top_up_key_budget(&sdk, 3, 1, None, KeyIdSigner(vec![]), None)
            .await
            .unwrap_err();
        assert!(
            matches!(error.consensus_error(), Some(ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(e)))
                if e.public_key_id() == 3 && e.expires_at() == 100 && e.block_time_ms() == 100),
            "{error:?}"
        );
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_prove_temporary_bounds_for_a_key_outside_a_partial_identity() {
        let mut sdk = Sdk::new_mock();
        sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();
        sdk.mock_verified_block_time(100).unwrap();
        let identity = identity();
        let key = authentication_key(7, SecurityLevel::HIGH, None).with_limits(None, Some(100));
        sdk.mock()
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(
                IdentityKeysQuery::new(identity.id(), vec![7]),
                Some([(7, Some(key))].into_iter().collect()),
            )
            .await
            .unwrap();
        let error = identity
            .update_key_limits(&sdk, 7, None, Some(200), None, KeyIdSigner(vec![]), None)
            .await
            .unwrap_err();
        assert!(
            matches!(error.consensus_error(), Some(ConsensusError::StateError(StateError::TemporaryIdentityPublicKeyLimitExceededError(e)))
            if e.public_key_id() == 7 && e.limit() == KeyLimit::Budget && e.value().is_none()),
            "{error:?}"
        );
    }

    #[test]
    fn should_report_no_changes_without_validating_stored_temporary_bounds() {
        let mut identity = identity();
        let key = authentication_key(3, SecurityLevel::HIGH, None).with_limits(None, Some(100));
        identity.public_keys_mut().insert(3, key);
        assert_eq!(
            raised_key_limits_at(
                &identity,
                3,
                None,
                None,
                Some(100),
                PlatformVersion::latest()
            )
            .unwrap(),
            (None, None)
        );
    }

    #[test]
    fn should_compute_raises_without_a_block_using_the_original_api() {
        assert_eq!(
            raised_key_limits(&identity(), 3, Some(10), None).unwrap(),
            (Some(1_010), None)
        );
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_check_expiry_before_temporary_bounds_when_raising_limits() {
        let sdk = Sdk::new_mock();
        sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();
        sdk.mock_verified_block_time(100).unwrap();
        let mut identity = identity();
        for (stored, budget, expiry) in [
            (100, Some(11), None),
            (99, Some(11), None),
            (90, None, Some(100)),
            (90, None, Some(99)),
            (100, Some(u64::MAX), None),
        ] {
            let key = authentication_key(3, SecurityLevel::HIGH, None)
                .with_limits(Some(10), Some(stored));
            identity.public_keys_mut().insert(3, key);
            let error = identity
                .update_key_limits(&sdk, 3, budget, expiry, None, KeyIdSigner(vec![]), None)
                .await
                .unwrap_err();
            assert!(
                matches!(error.consensus_error(), Some(ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(e)))
                if e.public_key_id() == 3 && e.expires_at() == expiry.unwrap_or(stored) && e.block_time_ms() == 100),
                "{error:?}"
            );
        }
    }

    #[test]
    fn should_prefer_the_master_key_the_signer_holds() {
        let signing_key_id =
            signing_key_for_key_limits_update(&identity(), &KeyIdSigner(vec![0, 1, 2, 3]))
                .expect("expected a signing key");
        assert_eq!(signing_key_id, 0);
    }

    #[test]
    fn should_skip_a_contract_bound_critical_key_when_the_master_key_is_unavailable() {
        // Key 1 has the lower id but may only sign batches; key 2 is the usable one.
        let signing_key_id =
            signing_key_for_key_limits_update(&identity(), &KeyIdSigner(vec![1, 2, 3]))
                .expect("expected a signing key");
        assert_eq!(signing_key_id, 2);
    }

    #[test]
    fn should_refuse_a_top_up_or_extension_consensus_would_charge_for() {
        let version = PlatformVersion::latest();
        let identity = identity();
        assert!(matches!(
            raised_key_limits_at(&identity, 3, Some(10), None, None, version),
            Ok((Some(1_010), None))
        ));
        for (add_budget, expires_at) in [
            (Some(0), None),
            (Some(u64::MAX), None),
            (None, Some(1)),
            (Some(10), Some(1)),
        ] {
            let result = raised_key_limits_at(&identity, 3, add_budget, expires_at, None, version);
            assert!(
                matches!(result, Err(Error::Generic(_))),
                "{add_budget:?} {expires_at:?} must be refused locally: {result:?}"
            );
        }
        // Key 2 has no budget to raise
        assert!(matches!(
            raised_key_limits_at(&identity, 2, Some(10), None, None, version),
            Err(Error::Generic(_))
        ));
    }

    #[test]
    fn should_refuse_to_raise_the_limits_of_a_disabled_key() {
        let version = PlatformVersion::latest();
        let mut identity = identity();
        assert!(matches!(
            raised_key_limits_at(&identity, 3, Some(10), None, None, version),
            Ok((Some(1_010), None))
        ));
        identity
            .public_keys_mut()
            .get_mut(&3)
            .expect("expected key 3")
            .set_disabled_at(1);
        for add_budget in [Some(10), None] {
            let result = raised_key_limits_at(&identity, 3, add_budget, None, None, version);
            assert!(
                matches!(&result, Err(Error::Generic(message)) if message.contains("disabled")),
                "a disabled key must be refused locally: {result:?}"
            );
        }
    }

    #[test]
    fn should_refuse_when_the_signer_only_holds_bound_or_limited_keys() {
        let result = signing_key_for_key_limits_update(&identity(), &KeyIdSigner(vec![1, 3]));
        assert!(
            matches!(result, Err(Error::Generic(_))),
            "a bound key and a limited key are no use here: {result:?}"
        );
    }
}
