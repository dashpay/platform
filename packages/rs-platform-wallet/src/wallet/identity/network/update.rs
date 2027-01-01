//! Mutate an identity's public-key set.

use super::signing_key::SignerRef;
use crate::WalletResult;
use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::Identity;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose, TimestampMillis};
use dpp::prelude::Identifier;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::collections::BTreeSet;
use std::future::ready;
use std::time::{SystemTime, UNIX_EPOCH};

use dpp::identity::signer::Signer;

use dash_sdk::platform::readable::utc_text_pair;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;

use crate::changeset::{KeyWithBreadcrumb, PersistenceError};
use crate::error::{as_identity_revision_invalid, PlatformWalletError};
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

use super::key_disable::key_disable_refusal_now;
use super::key_limits::{added_key_refusal_text, key_limits_refusal};
use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::{
    master_signing_key, reports_key_unavailable, SigningAttempts, MASTER_SIGNING_LEVELS,
};
use super::*;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;
use dash_sdk::platform::identity_keys::{check_added_key_limits_now, check_temporary_key_limits};

impl IdentityWallet {
    /// Update an identity using an externally-supplied signer.
    ///
    /// `external_key_ids` names the added keys that are not the key the wallet derives at the
    /// identity's index and the key's id: a key generated or received outside the wallet, such as
    /// a browser's login key, or one derived at another path, such as a DashConnect session key.
    /// They are stored without derivation coordinates. Every other added key on DIP-9's ECDSA
    /// identity path is stored with the coordinates of that slot, unchecked, so the caller has to
    /// name every external one. An id that names no added key is refused as
    /// [`PlatformWalletError::InvalidParameter`] before anything is read from the network or
    /// signed.
    ///
    /// A key of another type the wallet derives (`ML_DSA_65` among them) is stored with the
    /// coordinates of its slot only when `key_seed` is given and the seed derives that very key
    /// there. The seed is asked for once, after Platform accepted the update, and only when such
    /// a key was added; when it cannot be read, the update still succeeds and those keys are
    /// stored without coordinates.
    ///
    /// Returns what the wait for the update established ([`WriteStep::IdentityUpdate`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_identity_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        add_public_keys: Vec<IdentityPublicKey>,
        external_key_ids: &[KeyID],
        disable_public_keys: Vec<u32>,
        signer: &S,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

        refuse_external_ids_not_added(&add_public_keys, external_key_ids)?;

        self.refresh_identity(identity_id, None).await?;

        let (mut identity, identity_index) = {
            let info = self.core.ledger().read().await.map_err(|_| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            let manager = &info.identity_manager;
            let identity = manager
                .identity(identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let index = manager.identity_index(identity_id);
            (identity, index)
        };

        // The added keys are checked against the identity as the network holds it now,
        // refreshed above: a plan made from an older view (another device added a key since,
        // or an earlier update that landed without its confirmation already added this one)
        // is refused before anything is signed, and nothing is sent. check_tx does not read
        // the identity's keys, so Platform would find it only in a block, in validation or
        // when the write fails, depending on the keys and the protocol version.
        refuse_keys_the_identity_already_holds(&identity, &add_public_keys)?;

        // What Platform's own rules refuse of the added keys is refused here too, before
        // anything is signed: the network charges for some of those refusals. An update that
        // adds no key asks the network nothing more.
        let platform_version = if add_public_keys.is_empty() {
            self.core.sdk.version()
        } else {
            let platform_version = self.network_platform_version_now().await?;
            let (_, proved_time) = self.held_identity(identity_id).await?;
            refuse_added_keys_the_network_refuses(&add_public_keys, proved_time, platform_version)?;
            platform_version
        };
        if let Some(refusal) = key_disable_refusal_now(
            &self.core.sdk,
            &identity,
            &add_public_keys,
            &disable_public_keys,
            platform_version,
        )
        .await
        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
        {
            return Err(refusal.into());
        }

        let transition_revision = update_revision(identity_id, identity.revision())?;
        identity.set_revision(transition_revision);

        let signer = &SigningAttempts::new(signer);
        let select_master_key = || -> WalletResult<IdentityPublicKey> {
            master_signing_key(&identity, signer, &self.core.sdk.stopped_key_types())?
                .cloned()
                .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                    identity_id: *identity_id,
                    purposes: vec![Purpose::AUTHENTICATION],
                    security_levels: MASTER_SIGNING_LEVELS.to_vec(),
                    key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                    transition: "an identity update".to_string(),
                })
        };
        let first_master_key = select_master_key()?;

        let identity_nonce = self
            .core
            .sdk
            .get_identity_nonce(identity.id(), true, settings)
            .await?;

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();

        let added_keys_for_local_apply = add_public_keys.clone();
        let disabled_ids_for_local_apply = disable_public_keys.clone();

        let (identity, add_public_keys, disable_public_keys, select_master_key) = (
            &identity,
            &add_public_keys,
            &disable_public_keys,
            &select_master_key,
        );
        let state_transition = signer
            .sign_with_a_usable_key_after(
                first_master_key,
                || ready(select_master_key()),
                |master_key| async move {
                    IdentityUpdateTransition::try_from_identity_with_signer(
                        identity,
                        &master_key.id(),
                        add_public_keys.clone(),
                        disable_public_keys.clone(),
                        identity_nonce,
                        user_fee_increase,
                        &SignerRef(signer),
                        self.core.sdk.version(),
                        None,
                    )
                    .await
                    .map_err(|e| {
                        if reports_key_unavailable(&e) {
                            PlatformWalletError::Sdk(e.into())
                        } else {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to create identity update transition: {}",
                                e
                            ))
                        }
                    })
                },
            )
            .await?;

        let waited = match state_transition
            .broadcast_and_wait_with_wait_result::<StateTransitionProofResult>(
                &self.core.sdk,
                settings,
            )
            .await
        {
            Ok(waited) => waited,
            Err(e) => {
                self.take_rejected_revision(identity_id, transition_revision, &e)
                    .await;
                return Err(identity_update_failure(e));
            }
        };

        self.settle_landed_update(
            waited,
            identity_id,
            identity_index,
            transition_revision,
            added_keys_for_local_apply,
            external_key_ids,
            disabled_ids_for_local_apply,
            key_seed,
        )
        .await
    }

    /// Takes an update whose wait answered `waited` into the wallet's copy of the identity
    /// ([`Self::apply_landed_update`]), and hands back what that wait established.
    #[allow(clippy::too_many_arguments)]
    async fn settle_landed_update(
        &self,
        waited: TypedWaitResult<StateTransitionProofResult>,
        identity_id: &Identifier,
        identity_index: Option<u32>,
        transition_revision: u64,
        added_keys: Vec<IdentityPublicKey>,
        external_key_ids: &[KeyID],
        disabled_ids: Vec<u32>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<Written<()>> {
        let (_proved, wait) = split_typed_wait(waited);
        self.apply_landed_update(
            identity_id,
            identity_index,
            transition_revision,
            added_keys,
            external_key_ids,
            disabled_ids,
            key_seed,
        )
        .await?;
        Ok(Written {
            value: (),
            evidence: WriteEvidence::waited(WriteStep::IdentityUpdate, wait),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_landed_update(
        &self,
        identity_id: &Identifier,
        identity_index: Option<u32>,
        transition_revision: u64,
        added_keys: Vec<IdentityPublicKey>,
        external_key_ids: &[KeyID],
        disabled_ids: Vec<u32>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<()> {
        // Before the write lock: the check reads the ledger and derives keys.
        let seed_verified = match identity_index {
            Some(identity_index) => {
                self.seed_verified_key_ids_from(
                    key_seed,
                    identity_index,
                    added_keys
                        .iter()
                        .filter(|key| !external_key_ids.contains(&key.id())),
                    "update_identity",
                )
                .await
            }
            None => BTreeSet::new(),
        };
        let mut info = self.core.ledger().write().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return Ok(());
        };
        let breadcrumb_of = |key: &IdentityPublicKey| {
            identity_index
                .filter(|_| {
                    seed_verified.contains(&key.id())
                        || takes_a_derivation_breadcrumb(key.key_type())
                            && !external_key_ids.contains(&key.id())
                })
                .map(|idx| (self.core.wallet_id, idx, key.id()))
        };

        if managed.identity.revision() >= transition_revision {
            let added_ids: Vec<u32> = added_keys.iter().map(|key| key.id()).collect();
            let mut keys: Vec<KeyWithBreadcrumb> = added_keys
                .into_iter()
                .map(|key| KeyWithBreadcrumb {
                    breadcrumb: breadcrumb_of(&key),
                    key: managed
                        .identity
                        .public_keys()
                        .get(&key.id())
                        .cloned()
                        .unwrap_or(key),
                })
                .collect();
            keys.extend(
                disabled_ids
                    .iter()
                    .filter(|id| !added_ids.contains(id))
                    .filter_map(|id| managed.identity.public_keys().get(id).cloned())
                    .map(|key| KeyWithBreadcrumb {
                        key,
                        breadcrumb: None,
                    }),
            );
            return managed
                .store_keys_with_snapshot(keys, &self.persister)
                .map_err(landed_but_not_stored);
        }

        // The identity is at the transition's revision now, so a
        // subsequent update must not reuse the pre-broadcast value.
        managed.identity.set_revision(transition_revision);

        let added_ids: Vec<u32> = added_keys.iter().map(|key| key.id()).collect();
        let mut keys: Vec<KeyWithBreadcrumb> = added_keys
            .into_iter()
            .map(|key| KeyWithBreadcrumb {
                breadcrumb: breadcrumb_of(&key),
                key,
            })
            .collect();
        let disabled_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default();
        keys.extend(
            disabled_ids
                .iter()
                .filter(|id| !added_ids.contains(id))
                .filter_map(|id| managed.identity.public_keys().get(id).cloned())
                .map(|mut key| {
                    key.set_disabled_at(disabled_at);
                    KeyWithBreadcrumb {
                        key,
                        breadcrumb: None,
                    }
                }),
        );
        managed
            .store_keys_with_snapshot(keys, &self.persister)
            .map_err(landed_but_not_stored)
    }

    async fn take_rejected_revision(
        &self,
        identity_id: &Identifier,
        transition_revision: u64,
        error: &dash_sdk::Error,
    ) {
        let Some(rejection) = as_identity_revision_invalid(error) else {
            return;
        };
        if rejection.identity_id() != identity_id {
            return;
        }
        let current = *rejection.current_revision();
        let mut state = self.core.ledger().write().await;
        let Some(managed) = state
            .as_mut()
            .ok()
            .and_then(|info| info.identity_manager.managed_identity_mut(identity_id))
        else {
            return;
        };
        let built_from = transition_revision.saturating_sub(1);
        if managed.identity.revision() != built_from || built_from <= current {
            return;
        }
        managed.identity.set_revision(current);
        if let Err(e) = managed.store_keys_with_snapshot(vec![], &self.persister) {
            tracing::error!(
                identity = %identity_id,
                revision = current,
                "identity revision from Drive not persisted: {e}"
            );
        }
    }

    /// Update an identity using an externally-provided identity and signer.
    ///
    /// Builds and sends the update from `identity` as the caller gives it: it neither refreshes
    /// the identity nor refuses a key the identity already holds, so such an update is refused
    /// only by Platform, in a block. It does refuse, before anything is signed, to disable the
    /// last key of a level or the last transfer key `identity` has.
    /// [`Self::update_identity_with_external_signer`] (the one the FFI and the hosts use) does all
    /// of it before anything is signed.
    ///
    /// Returns the proved result with what the wait for the update established
    /// ([`WriteStep::IdentityUpdate`]).
    pub async fn update_identity_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity: &Identity,
        master_key_id: &u32,
        add_public_keys: Vec<IdentityPublicKey>,
        disable_public_keys: Vec<u32>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Written<StateTransitionProofResult>, dash_sdk::Error> {
        use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

        check_added_key_limits_now(&self.core.sdk, &add_public_keys).await?;
        let sdk = &self.core.sdk;
        let platform_version = if add_public_keys.is_empty() || disable_public_keys.is_empty() {
            sdk.version()
        } else {
            PlatformVersion::get(sdk.network_protocol_version_now().await?)?
        };
        if let Some(refusal) = key_disable_refusal_now(
            sdk,
            identity,
            &add_public_keys,
            &disable_public_keys,
            platform_version,
        )
        .await?
        {
            return Err(ProtocolError::Generic(refusal.to_string()).into());
        }
        let identity_nonce = self
            .core
            .sdk
            .get_identity_nonce(identity.id(), true, settings)
            .await?;

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();

        let state_transition = IdentityUpdateTransition::try_from_identity_with_signer(
            identity,
            master_key_id,
            add_public_keys,
            disable_public_keys,
            identity_nonce,
            user_fee_increase,
            signer,
            self.core.sdk.version(),
            None,
        )
        .await
        .map_err(dash_sdk::Error::Protocol)?;

        let waited = state_transition
            .broadcast_and_wait_with_wait_result(&self.core.sdk, settings)
            .await?;

        Ok(Written::waited(WriteStep::IdentityUpdate, waited))
    }
}

/// Refuses an update whose external key ids name a key it does not add: the caller mistook an
/// id, and the key it meant would be stored as one the wallet derives.
fn refuse_external_ids_not_added(
    add_public_keys: &[IdentityPublicKey],
    external_key_ids: &[KeyID],
) -> WalletResult<()> {
    match external_key_ids
        .iter()
        .find(|id| !add_public_keys.iter().any(|key| key.id() == **id))
    {
        Some(id) => Err(PlatformWalletError::InvalidParameter(format!(
            "external key id {id} names no key this update adds"
        ))),
        None => Ok(()),
    }
}

/// Refuses an update that adds a key `identity` cannot take: a key id it already holds, or a
/// key it already holds under another id: the same type and data, or the same hash in
/// another representation (Drive indexes an identity's keys by that hash, so an
/// `ECDSA_HASH160` key carrying the hash of a held `ECDSA_SECP256K1` key is the same key), as
/// [`PlatformWalletError::IdentityUpdateKeysAlreadyHeld`], made before anything was sent.
pub(super) fn refuse_keys_the_identity_already_holds(
    identity: &Identity,
    add_public_keys: &[IdentityPublicKey],
) -> WalletResult<()> {
    let held = identity.public_keys();
    let held_hashes: Vec<[u8; 20]> = held
        .values()
        .filter_map(|key| key.public_key_hash().ok())
        .collect();
    let key_ids: Vec<KeyID> = add_public_keys
        .iter()
        .filter(|added| {
            held.contains_key(&added.id())
                || held
                    .values()
                    .any(|key| key.key_type() == added.key_type() && key.data() == added.data())
                || added
                    .public_key_hash()
                    .is_ok_and(|hash| held_hashes.contains(&hash))
        })
        .map(|added| added.id())
        .collect();
    if key_ids.is_empty() {
        return Ok(());
    }
    Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld {
        identity_id: identity.id(),
        key_ids,
    })
}

/// Refuses an update that adds a key Platform's rules for an identity's keys refuse at
/// `platform_version`, the version the network runs, as
/// [`PlatformWalletError::IdentityKeysUpdateRefused`], made before anything was signed or sent.
///
/// So is a disabled key, which the update would add enabled: Platform cannot tell, as a key in
/// creation does not say that it is disabled.
///
/// Every other verdict is Platform's own, not a copy of it:
/// - dpp's key structure check, the one the network runs on the keys an identity update adds
///   (`IdentityPublicKeyInCreation::validate_identity_public_keys_structure`): from protocol
///   version 16 it refuses a key of a classical type that may no longer be added, such as
///   `ECDSA_HASH160` (consensus error 10541), a MASTER key of a type that may not be one, such
///   as `ML_DSA_65` (10543), and a temporary classical key with no total budget or one above
///   `SystemLimits::max_temporary_classical_key_budget` (10542);
/// - the bounds a key limits update holds a temporary classical key to
///   ([`check_temporary_key_limits`]), for the expiry: at most
///   `SystemLimits::max_temporary_classical_key_lifetime_ms` after `proved_time`, the last
///   block time proved by the wallet or the SDK. The network counts from the block that
///   takes the update and charges for refusing a later expiry (40223). With no proved time
///   such a key is refused;
/// - an expiry of any added key that is not later than `proved_time`
///   (`IdentityPublicKey::is_expired_at`): the block that takes the update is no earlier, and
///   the network refuses to add a key that has already expired, and charges for it.
///
/// Before protocol version 16 no key is a temporary classical key and the structure check is
/// the earlier one, so nothing is refused there that the network takes.
pub(super) fn refuse_added_keys_the_network_refuses(
    add_public_keys: &[IdentityPublicKey],
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let keys_in_creation = IdentityPublicKeyInCreation::from_enabled_keys(add_public_keys)
        .map_err(|e| {
            PlatformWalletError::IdentityKeysUpdateRefused(format!(
                "{e}, and an identity update would add it as an enabled key"
            ))
        })?;
    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys_in_creation,
        false,
        platform_version,
    )
    .map_err(|e| {
        // The check itself failed: no verdict on the keys, and nothing was sent.
        PlatformWalletError::InvalidIdentityData(format!(
            "could not check the keys the identity update adds: {e}"
        ))
        .before_dispatch()
    })?;
    if let Some(error) = result.errors.first() {
        return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
            "Platform at protocol version {} would refuse a key this identity update adds: {}",
            platform_version.protocol_version,
            added_key_refusal_text(error)
        )));
    }
    add_public_keys.iter().try_for_each(|key| {
        if let Some((expires_at, proved_time)) = key
            .expires_at()
            .zip(proved_time)
            .filter(|(_, proved_time)| key.is_expired_at(*proved_time))
        {
            let (expires_at, proved_time) = utc_text_pair(expires_at, proved_time);
            return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
                "key {} expires at {expires_at}, which is not later than {proved_time}, the time \
                 of the last block the wallet proved: the network refuses to add a key that has \
                 already expired",
                key.id()
            )));
        }
        check_temporary_key_limits(key, None, None, proved_time, platform_version)
            .map_err(|error| key_limits_refusal(error, platform_version))
    })
}

/// The error an identity update's broadcast or result wait ends with: the SDK error itself when
/// it carries Platform's verdict or an unconfirmed outcome, so that the consensus code reaches
/// the host, otherwise the SDK error as text. The class is unchanged: every one is possibly sent.
fn identity_update_failure(error: dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::signed_write_failure("Failed to broadcast identity update")(error)
}

fn update_revision(identity_id: &Identifier, cached: u64) -> WalletResult<u64> {
    cached.checked_add(1).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "identity {identity_id} is at the last revision"
        ))
    })
}

/// The error for a landed update the wallet could not store. The update is on Platform and in the
/// cache either way, so the caller must not resubmit it.
fn landed_but_not_stored(e: PersistenceError) -> PlatformWalletError {
    PlatformWalletError::Persistence(format!(
        "identity update landed on Platform and is in the wallet's cache, but the wallet could not \
         store it ({e}); do not resubmit it"
    ))
}

#[cfg(test)]
mod update_revision_tests {
    use super::*;

    #[test]
    fn should_carry_one_above_the_cached_revision() {
        let id = Identifier::from([7u8; 32]);
        assert_eq!(update_revision(&id, 4).unwrap(), 5);
    }

    #[test]
    fn should_refuse_an_identity_at_the_last_revision() {
        let id = Identifier::from([7u8; 32]);
        std::assert_matches!(
            update_revision(&id, u64::MAX),
            Err(PlatformWalletError::InvalidIdentityData(_))
        );
    }
}

#[cfg(test)]
mod update_identity_tests;

#[cfg(test)]
#[path = "lagging_fetch_tests.rs"]
mod lagging_fetch_tests;
