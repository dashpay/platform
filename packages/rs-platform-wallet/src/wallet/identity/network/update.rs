//! Mutate an identity's public-key set.

use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::Identity;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use std::future::ready;
use std::time::{SystemTime, UNIX_EPOCH};

use dpp::identity::signer::Signer;

use dash_sdk::platform::transition::put_settings::PutSettings;

use crate::changeset::{KeyWithBreadcrumb, PersistenceError};
use crate::error::{as_identity_revision_invalid, PlatformWalletError};

use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::{
    master_signing_key, reports_key_unavailable, SigningAttempts, MASTER_SIGNING_LEVELS,
};
use super::*;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;

// Borrowed-signer adapter — see `dpns.rs` for the same pattern.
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

// ---------------------------------------------------------------------------
// Identity update (add/disable keys)
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Update an identity using an externally-supplied signer.
    ///
    /// Signing is routed through the supplied `&S: Signer<IdentityPublicKey>`.
    /// Required for external-signable wallets.
    ///
    /// The identity is still looked up from the in-process
    /// `IdentityManager` so we can pick the MASTER auth key the
    /// identity-update state transition requires (DPP gates this on
    /// MASTER specifically — HIGH/CRITICAL aren't accepted).
    ///
    /// NOTE: callers that ADD keys via `add_public_keys` are
    /// responsible for pre-persisting the new keys' private material
    /// to whatever store the supplied signer reads from (iOS Keychain
    /// in the typical case). The signer here only signs the update
    /// transition itself; it does not derive the new keys.
    ///
    /// CACHE: the update starts with a `refresh_identity`, so it is built
    /// from the chain's revision and key set even when the identity changed
    /// on another device. Drive takes an update only at one above its
    /// revision and charges for any other, and only a fetch brings a cache
    /// behind the chain up to date. A failed refresh refuses the update
    /// before anything is selected or signed, so nothing is charged, rather
    /// than sign from a cache that may be behind. A node behind the chain
    /// leaves the cache as it was, so an update built from such an answer
    /// can still be refused; the next one fetches again.
    ///
    /// After a successful broadcast the in-process
    /// `IdentityManager` takes the update locally (see
    /// `apply_landed_update`): the cached revision moves to the
    /// transition's and the added and disabled keys are applied. A cache
    /// already refreshed to the transition or past it holds the update as
    /// Platform has it and keeps it. A refresh that fetched the identity before the
    /// update landed and finishes after this step does not take the cache
    /// back: a fetched identity at a lower revision than the cache's keeps
    /// the cache's revision, key set and every disable (see
    /// `ManagedIdentity::take_fetched_identity`). When Drive refuses the
    /// update for its revision and holds a lower one than the cache, the
    /// cache takes Drive's (see `take_rejected_revision`), so the next
    /// update carries the right one. When the call fails after the
    /// broadcast (the proof wait timed out, say), the update may have
    /// landed without this step: the next update's refresh picks it up.
    pub async fn update_identity_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        add_public_keys: Vec<IdentityPublicKey>,
        disable_public_keys: Vec<u32>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
        use dpp::state_transition::proof_result::StateTransitionProofResult;

        // Build from the chain, not a cache that may be behind it. Holds no
        // wallet-manager lock across its fetch.
        self.refresh_identity(identity_id).await?;

        // Snapshot the local identity + its `identity_index` (needed
        // for the derivation breadcrumb on the post-broadcast apply
        // pass below). Read lock only — the broadcast itself doesn't
        // touch local state.
        let (mut identity, identity_index) = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            let manager = &info.identity_manager;
            let identity = manager
                .identity(identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            // `identity_index` may be `None` for out-of-wallet
            // identities (third-party identities the user added by
            // id). Tolerated here — we'll skip the breadcrumb on
            // the local-apply pass and the persister callback still
            // gets the new key, just without `(wallet_id,
            // identity_index, key_index)` derivation metadata for
            // the iOS Keychain re-derivation path.
            let index = manager.identity_index(identity_id);
            (identity, index)
        };

        // The added keys are checked against the identity as the network holds it now,
        // refreshed above: a plan made from an older view (another device added a key since,
        // or an earlier update that landed without its confirmation already added this one)
        // is refused before anything is signed. check_tx does not read the identity's keys,
        // so the network finds it only in a block: from protocol version 16 a refusal there is
        // paid for; at 15 an update that re-adds a held non-unique key is kept out of the
        // block by a write error, and one that re-adds a unique key is refused paid.
        refuse_keys_the_identity_already_holds(&identity, &add_public_keys)?;

        // Increment revision for the update transition.
        let transition_revision = update_revision(identity_id, identity.revision())?;
        identity.set_revision(transition_revision);

        // A missing master key is refused here, before a nonce is read.
        let signer = &SigningAttempts::new(signer);
        let select_master_key = || -> Result<IdentityPublicKey, PlatformWalletError> {
            master_signing_key(&identity, signer, &self.sdk.stopped_key_types())?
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
            .sdk
            .get_identity_nonce(identity.id(), true, settings)
            .await?;

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();

        // `try_from_identity_with_signer` consumes the keys vec, so
        // clone before handing it off — we need the originals to
        // apply locally after the broadcast succeeds.
        let added_keys_for_local_apply = add_public_keys.clone();
        let disabled_ids_for_local_apply = disable_public_keys.clone();

        // A master key the signer reports unavailable when asked to sign is
        // passed over and the next eligible one signs the same update, under
        // the same nonce: nothing is sent until the transition is signed. A
        // key the update adds signs too, and its failure ends the update.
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
                        self.sdk.version(),
                        None,
                    )
                    .await
                    .map_err(|e| {
                        // The signer's key-unavailable report stays typed, so the
                        // FFI boundary restores code 31; any other failure to build
                        // the transition is stringified.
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

        if let Err(e) = state_transition
            .broadcast_and_wait::<StateTransitionProofResult>(&self.sdk, settings)
            .await
        {
            if e.is_state_transition_result_unconfirmed() {
                return Err(PlatformWalletError::Sdk(e));
            }
            self.take_rejected_revision(identity_id, transition_revision, &e)
                .await;
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Failed to broadcast identity update: {}",
                e
            )));
        }

        self.apply_landed_update(
            identity_id,
            identity_index,
            transition_revision,
            added_keys_for_local_apply,
            disabled_ids_for_local_apply,
        )
        .await
    }

    /// Post-broadcast local apply of an update Drive accepted at
    /// `transition_revision`.
    ///
    /// Drive accepted the transition, so the on-chain identity
    /// now carries the new keys / disabled flags. If we leave
    /// the local `ManagedIdentity` cache untouched here:
    ///   - The next state transition for this identity reuses
    ///     the stale revision and Platform rejects it as a
    ///     duplicate.
    ///   - The Swift `PersistentPublicKey` rows never receive
    ///     the new keys (rows arrive via the
    ///     `IdentityKeysChangeSet` persister callback that
    ///     `add_key` fires).
    ///   - The Identity Keys list in the iOS app keeps showing
    ///     only the pre-update key set.
    ///
    /// A cache behind `transition_revision` moves to it, and the update's
    /// keys are layered in memory and stored with the scalar snapshot,
    /// revision included, as one fallible write under the write lock, so
    /// the landed revision is stored even when no key matched. An added
    /// key carries the breadcrumb that lets the iOS Keychain re-derive the
    /// matching private bytes from the wallet seed + DIP-9 path. A disabled
    /// key carries none: the persisters keep the one its row holds, so a
    /// key the wallet derived keeps it, and a key another client added is
    /// not given the slot of a key it is not.
    ///
    /// A cache already refreshed to `transition_revision` or past it (a
    /// fetch answered between the update's snapshot and this step) holds the
    /// update as Platform has it, on-chain `disabled_at` included, and
    /// whatever later updates did: the payload is not applied over it. The
    /// fetch that put it there may not have been stored (a failed mobile
    /// round leaves the fold in memory), so the update's keys are stored
    /// here from the cache's own copies, with the scalar snapshot, as one
    /// fallible write: an added key with the breadcrumb the update gives it
    /// (a refresh stores its rows without one), a disabled key without one
    /// (the persisters keep what the row holds). The snapshot is stored even
    /// when no key matched.
    async fn apply_landed_update(
        &self,
        identity_id: &Identifier,
        identity_index: Option<u32>,
        transition_revision: u64,
        added_keys: Vec<IdentityPublicKey>,
        disabled_ids: Vec<u32>,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return Ok(());
        };

        if managed.identity.revision() >= transition_revision {
            let added_ids: Vec<u32> = added_keys.iter().map(|key| key.id()).collect();
            let mut keys: Vec<KeyWithBreadcrumb> = added_keys
                .into_iter()
                .map(|key| KeyWithBreadcrumb {
                    breadcrumb: identity_index
                        .filter(|_| takes_a_derivation_breadcrumb(key.key_type()))
                        .map(|idx| (self.wallet_id, idx, key.id())),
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

        // The added keys, then the disabled ones stamped with the local
        // wall-clock time, a placeholder the next fetch at this revision or
        // above reconciles to the on-chain block time. A disabled key
        // carries no breadcrumb, as on the path above: the wallet keeps no
        // record of which keys it derived, and the identity's wallet slot
        // given to a key another client added would let a host derive that
        // slot's key and keep it under this key's name. The persisters keep
        // the breadcrumb a key's row already holds. They are stored with the
        // scalar snapshot as one write, so the landed revision is stored
        // even when no key matched.
        let added_ids: Vec<u32> = added_keys.iter().map(|key| key.id()).collect();
        let mut keys: Vec<KeyWithBreadcrumb> = added_keys
            .into_iter()
            .map(|key| KeyWithBreadcrumb {
                breadcrumb: identity_index
                    .filter(|_| takes_a_derivation_breadcrumb(key.key_type()))
                    .map(|idx| (self.wallet_id, idx, key.id())),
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

    /// Take Drive's revision from an update it refused for its revision.
    ///
    /// Drive takes an identity update only at one above the identity's
    /// revision and otherwise refuses it in the block with
    /// `InvalidIdentityRevisionError`, which carries the revision it holds.
    /// A cache ahead of that value cannot heal from a fetch, which comes back
    /// older and keeps the cache's revision, so every update would be
    /// refused again. A build before this one could leave a cache one past
    /// the chain (a fetch answered between an update's snapshot and its
    /// bump, which then counted twice). The cached revision moves down to
    /// Drive's and is stored with the scalar snapshot, so the next update
    /// built from the cache carries the right one; the key set is left as
    /// it is.
    ///
    /// The cache is lowered only while it is still at the revision the
    /// refused transition was built from (`transition_revision - 1`): a
    /// fetch or another update that moved it since knows more than this
    /// refusal. A cache at Drive's revision or below is left alone: raising
    /// it would take no keys with it. The error comes from one node without
    /// a proof, so a node that lies low gets later updates refused until a
    /// fetch, which is taken at or above the lowered revision, brings the
    /// cache back; it can never lock the cache ahead. A snapshot at a higher
    /// revision still buffered in the store wins the merge over this one,
    /// so a restart before it is written can bring the old revision back,
    /// to be lowered again by the next refusal. A failed store is logged;
    /// the caller gets the refusal either way.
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
        let mut wm = self.wallet_manager.write().await;
        let Some(managed) = wm
            .get_wallet_info_mut(&self.wallet_id)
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
    /// Unlike [`Self::update_identity_with_external_signer`], this method does
    /// **not** look up the identity in the internal `IdentityManager`. The
    /// caller supplies the `Identity`, master key ID, and a `Signer` directly.
    ///
    /// Keys in `add_public_keys` may be `IdentityPublicKey::V1` carrying a
    /// `total_budget` and/or `expires_at` (protocol version 14). The
    /// transition builder turns each key into the matching
    /// `IdentityPublicKeyInCreation` version, so a V1 key is registered
    /// with its limits inside the signed bytes and a V0 key is registered
    /// exactly as before. The consensus rules on limits (AUTHENTICATION
    /// purpose and a level below MASTER, non-zero budget, expiry in the
    /// future) are not re-checked here: Platform validates them and the
    /// caller receives the chain's error. See
    /// `docs/protocol/authentication-key-limits.md`.
    ///
    /// Returns the [`StateTransitionProofResult`] from the broadcast so callers
    /// can inspect proof-verified outcomes (e.g. updated keys, balance).
    pub async fn update_identity_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity: &Identity,
        master_key_id: &u32,
        add_public_keys: Vec<IdentityPublicKey>,
        disable_public_keys: Vec<u32>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<dpp::state_transition::proof_result::StateTransitionProofResult, dash_sdk::Error>
    {
        use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

        // Get identity nonce from Platform.
        let identity_nonce = self
            .sdk
            .get_identity_nonce(identity.id(), true, settings)
            .await?;

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();

        // Build the update transition.
        let state_transition = IdentityUpdateTransition::try_from_identity_with_signer(
            identity,
            master_key_id,
            add_public_keys,
            disable_public_keys,
            identity_nonce,
            user_fee_increase,
            signer,
            self.sdk.version(),
            None,
        )
        .await
        .map_err(dash_sdk::Error::Protocol)?;

        // Broadcast and wait for confirmation.
        let result = state_transition
            .broadcast_and_wait(&self.sdk, settings)
            .await?;

        Ok(result)
    }
}

/// Refuses an update that adds a key `identity` cannot take: a key id it already holds, or a
/// key it already holds under another id: the same type and data, or the same hash in
/// another representation (Drive indexes an identity's keys by that hash, so an
/// `ECDSA_HASH160` key carrying the hash of a held `ECDSA_SECP256K1` key is the same key), as
/// [`PlatformWalletError::IdentityUpdateKeysAlreadyHeld`], made before anything was sent.
fn refuse_keys_the_identity_already_holds(
    identity: &Identity,
    add_public_keys: &[IdentityPublicKey],
) -> Result<(), PlatformWalletError> {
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

/// The revision an update of an identity cached at `cached` carries: one
/// above it, refused at the last revision rather than wrapped.
fn update_revision(identity_id: &Identifier, cached: u64) -> Result<u64, PlatformWalletError> {
    cached.checked_add(1).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "identity {identity_id} is at the last revision"
        ))
    })
}

/// The error for a landed update the wallet could not store. The update is
/// on Platform and in the cache either way, so the caller must not resubmit
/// it.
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
        assert!(matches!(
            update_revision(&id, u64::MAX),
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
    }
}

#[cfg(test)]
mod update_identity_tests {
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, CapturingStore};
    use super::*;
    use crate::changeset::PlatformWalletPersistence;
    use crate::error::PaymentDelivery;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWallet;
    use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    async fn cached_identity(wallet: &IdentityWallet, identity_id: &Identifier) -> Identity {
        let wm = wallet.wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id)
            .unwrap()
            .identity_manager
            .identity(identity_id)
            .unwrap()
            .identity
            .clone()
    }

    /// A wallet whose cached identity is at `revision` and also holds a
    /// signable MASTER key (id 0).
    async fn wallet_at_revision(revision: u64) -> Arc<PlatformWallet> {
        wallet_at_revision_on(revision, Arc::new(NoPlatformPersistence)).await
    }

    /// [`wallet_at_revision`] over a given store.
    async fn wallet_at_revision_on<P: PlatformWalletPersistence + 'static>(
        revision: u64,
        persistence: Arc<P>,
    ) -> Arc<PlatformWallet> {
        let wallet = wallet_with_signing_keys_on(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            persistence,
        )
        .await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap();
            managed.identity.add_public_key(
                IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![0; KeyType::ECDSA_SECP256K1.default_size()].into(),
                    ..Default::default()
                }
                .into(),
            );
            managed.identity.set_revision(revision);
        }
        wallet
    }

    /// A signer an update must not reach: it fails the test if asked to sign.
    #[derive(Debug)]
    struct NeverSigns;

    #[async_trait]
    impl Signer<IdentityPublicKey> for NeverSigns {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            panic!("the update is refused before anything is signed")
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("the update is refused before anything is signed")
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// An update is checked against the identity as the network holds it now, read at its
    /// start: one that adds a key at an id the identity holds there (another device added a
    /// key at it since the addition was planned, or an earlier update that landed without its
    /// confirmation added this one), or a key the identity holds under another id, is refused
    /// before anything is signed. The network would refuse it in a block, after the fee.
    #[tokio::test]
    async fn should_refuse_an_update_adding_a_key_the_identity_already_holds() {
        let identity_id = Identifier::default();
        let wallet = wallet_at_revision(4).await;
        let mut on_the_network = cached_identity(wallet.identity(), &identity_id).await;
        // The secp256k1 generator, a point a hash can be taken of
        let point =
            hex::decode("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
                .expect("hex");
        let mut added_elsewhere = key_3();
        added_elsewhere.set_data(point.clone().into());
        let held_hash = added_elsewhere
            .public_key_hash()
            .expect("a secp256k1 key has a hash");
        on_the_network.add_public_key(added_elsewhere);
        on_the_network.set_revision(5);
        let mut sdk = dash_sdk::Sdk::clone(&wallet.identity().sdk);
        sdk.mock()
            .expect_fetch(identity_id, Some(on_the_network))
            .await
            .expect("the identity read");

        // A key at an id taken since
        let refused = wallet
            .identity()
            .update_identity_with_external_signer(
                &identity_id,
                vec![key_3()],
                vec![],
                &NeverSigns,
                None,
            )
            .await;
        assert!(
            matches!(
                &refused,
                Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld { key_ids, .. })
                    if key_ids == &vec![3]
            ),
            "{refused:?}"
        );

        // The key it holds at 3, added again under another id
        let mut same_key_elsewhere = key_3();
        same_key_elsewhere.set_id(7);
        same_key_elsewhere.set_data(point.into());
        let refused = wallet
            .identity()
            .update_identity_with_external_signer(
                &identity_id,
                vec![same_key_elsewhere],
                vec![],
                &NeverSigns,
                None,
            )
            .await;
        assert!(
            matches!(
                &refused,
                Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld { key_ids, .. })
                    if key_ids == &vec![7]
            ),
            "{refused:?}"
        );

        // The same key as an ECDSA_HASH160 key carrying its hash, at a free id: Drive
        // indexes keys by that hash
        let as_its_hash: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 8,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ECDSA_HASH160,
            data: held_hash.to_vec().into(),
            ..Default::default()
        }
        .into();
        let refused_hash = wallet
            .identity()
            .update_identity_with_external_signer(
                &identity_id,
                vec![as_its_hash],
                vec![],
                &NeverSigns,
                None,
            )
            .await;
        assert!(
            matches!(
                &refused_hash,
                Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld { key_ids, .. })
                    if key_ids == &vec![8]
            ),
            "{refused_hash:?}"
        );
        assert_eq!(
            refused.expect_err("refused").payment_delivery(),
            PaymentDelivery::NotSent
        );
    }

    /// The key the landed-update tests add.
    fn key_3() -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ECDSA_SECP256K1,
            data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
            ..Default::default()
        }
        .into()
    }

    #[tokio::test]
    async fn should_take_a_landed_update_only_into_a_cache_behind_it() {
        let identity_id = Identifier::default();
        let added = key_3();
        // A transition at 5 landed and the cache is still at 4: it takes
        // the revision and the payload.
        let wallet = wallet_at_revision(4).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![added.clone()], vec![])
            .await
            .unwrap();
        let identity = cached_identity(wallet, &identity_id).await;
        assert_eq!(identity.revision(), 5);
        assert_eq!(identity.public_keys().get(&3), Some(&added));

        let wallet = wallet_at_revision(4).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
            .await
            .unwrap();
        let identity = cached_identity(wallet, &identity_id).await;
        assert_eq!(identity.revision(), 5);
        assert!(identity.public_keys()[&1].disabled_at().is_some());

        // A cache refreshed to 5 or past it already holds the update and
        // what came after, and is left as it is: one past the chain would
        // get the next update refused.
        for cached in [5, 6] {
            let wallet = wallet_at_revision(cached).await;
            let wallet = wallet.identity();
            {
                let mut wm = wallet.wallet_manager.write().await;
                wm.get_wallet_info_mut(&wallet.wallet_id)
                    .unwrap()
                    .identity_manager
                    .managed_identity_mut(&identity_id)
                    .unwrap()
                    .identity
                    .add_public_key(added.clone());
            }
            let before = cached_identity(wallet, &identity_id).await;
            wallet
                .apply_landed_update(&identity_id, Some(0), 5, vec![added.clone()], vec![1])
                .await
                .unwrap();
            assert_eq!(
                cached_identity(wallet, &identity_id).await,
                before,
                "cached at {cached}"
            );
        }
    }

    /// An update at 5 added key 3, a later one at 6 disabled it, and the
    /// cache was refreshed to 6 before the confirmation of 5 came back: key
    /// 3 stays disabled, and is stored that way with the breadcrumb the
    /// update gives it (a refresh stores its rows without one). A cache at
    /// the transition that lacks the added key takes the update's copy.
    #[tokio::test]
    async fn should_store_an_added_key_with_its_breadcrumb_when_the_cache_is_ahead() {
        let identity_id = Identifier::default();
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(6, store.clone()).await;
        let wallet = wallet.identity();
        let mut disabled = key_3();
        disabled.set_disabled_at(1);
        {
            let mut wm = wallet.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&identity_id)
                .unwrap()
                .identity
                .add_public_key(disabled.clone());
        }
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![key_3()], vec![])
            .await
            .unwrap();
        let identity = cached_identity(wallet, &identity_id).await;
        assert_eq!(identity.revision(), 6);
        assert_eq!(identity.public_keys()[&3], disabled);
        let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
        assert_eq!(stored.public_key, disabled);
        assert_eq!(stored.wallet_id, Some(wallet.wallet_id));
        assert_eq!(
            stored
                .derivation_indices
                .map(|indices| (indices.identity_index, indices.key_index)),
            Some((0, 3))
        );

        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(5, store.clone()).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![key_3()], vec![])
            .await
            .unwrap();
        let identity = cached_identity(wallet, &identity_id).await;
        assert_eq!(identity.revision(), 5);
        assert_eq!(identity.public_keys().get(&3), Some(&key_3()));
        let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
        assert!(stored.derivation_indices.is_some());
    }

    /// An SLH_DSA_SHA2_128S key an update added may have come from outside the
    /// wallet, and nothing here checks its bytes against the key the wallet
    /// derives at the slot, so it is stored without a derivation breadcrumb,
    /// and again when a later update disables it. A post-quantum key gets its
    /// breadcrumb only where Rust derived it and compared it (discovery and
    /// loading). With an unchecked slot, a host would report the key as one it
    /// can sign with and select it over a key that can. An ECDSA key added in
    /// the same update keeps its slot.
    #[tokio::test]
    async fn should_store_an_slh_dsa_sha2_128s_key_without_a_derivation_breadcrumb() {
        let identity_id = Identifier::default();
        let key_of_type = |id: u32, key_type: KeyType| -> IdentityPublicKey {
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                key_type,
                data: vec![3; key_type.default_size()].into(),
                ..Default::default()
            }
            .into()
        };
        let slh_dsa_key = key_of_type(3, KeyType::SLH_DSA_SHA2_128S);
        let ecdsa_key = key_of_type(4, KeyType::ECDSA_SECP256K1);

        // The cache is behind the update (4), and already at it (5).
        for cached in [4, 5] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(cached, store.clone()).await;
            let wallet = wallet.identity();
            wallet
                .apply_landed_update(
                    &identity_id,
                    Some(0),
                    5,
                    vec![slh_dsa_key.clone(), ecdsa_key.clone()],
                    vec![],
                )
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
            assert_eq!(stored.public_key, slh_dsa_key);
            assert_eq!(stored.derivation_indices, None, "cached at {cached}");
            assert!(
                store
                    .stored_key(identity_id, 4)
                    .expect("key 4 stored")
                    .derivation_indices
                    .is_some(),
                "cached at {cached}"
            );

            // A later update disables the key: still no breadcrumb.
            if cached == 4 {
                wallet
                    .apply_landed_update(&identity_id, Some(0), 6, vec![], vec![3])
                    .await
                    .unwrap();
                let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
                assert!(stored.public_key.disabled_at().is_some());
                assert_eq!(stored.derivation_indices, None, "disabled");
            }
        }
    }

    /// The wallet derives an ECDSA_P384 key in the P-384 tree and an ML_DSA_65_ECDSA_P384 key in
    /// the hardened tree, not on the ECDSA identity path, the only one an added key takes its
    /// slot's breadcrumb on by its type alone. So one an update added is stored without a
    /// derivation breadcrumb, while an ECDSA_SECP256K1 key keeps its slot.
    #[test]
    fn should_give_an_ecdsa_p384_key_no_derivation_breadcrumb() {
        assert!(!takes_a_derivation_breadcrumb(KeyType::ECDSA_P384));
        assert!(!takes_a_derivation_breadcrumb(
            KeyType::ML_DSA_65_ECDSA_P384
        ));
        assert!(takes_a_derivation_breadcrumb(KeyType::ECDSA_SECP256K1));
    }

    /// An ML_DSA_65_HASH256 key an update added is not checked against the key
    /// the wallet derives at the slot either, so it is stored without a
    /// derivation breadcrumb, and again when a later update disables it.
    /// Discovery and loading give it one once they have derived it and
    /// compared it. An ECDSA key added in the same update keeps its slot.
    #[tokio::test]
    async fn should_store_an_ml_dsa_65_hash256_key_without_a_derivation_breadcrumb() {
        let identity_id = Identifier::default();
        let key_of_type = |id: u32, key_type: KeyType| -> IdentityPublicKey {
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                key_type,
                data: vec![3; key_type.default_size()].into(),
                ..Default::default()
            }
            .into()
        };
        let hashed_key = key_of_type(3, KeyType::ML_DSA_65_HASH256);
        let ecdsa_key = key_of_type(4, KeyType::ECDSA_SECP256K1);

        // The cache is behind the update (4), and already at it (5).
        for cached in [4, 5] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(cached, store.clone()).await;
            let wallet = wallet.identity();
            wallet
                .apply_landed_update(
                    &identity_id,
                    Some(0),
                    5,
                    vec![hashed_key.clone(), ecdsa_key.clone()],
                    vec![],
                )
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
            assert_eq!(stored.public_key, hashed_key);
            assert_eq!(stored.derivation_indices, None, "cached at {cached}");
            assert!(
                store
                    .stored_key(identity_id, 4)
                    .expect("key 4 stored")
                    .derivation_indices
                    .is_some(),
                "cached at {cached}"
            );

            // A later update disables the key: still no breadcrumb.
            if cached == 4 {
                wallet
                    .apply_landed_update(&identity_id, Some(0), 6, vec![], vec![3])
                    .await
                    .unwrap();
                let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
                assert!(stored.public_key.disabled_at().is_some());
                assert_eq!(stored.derivation_indices, None, "disabled");
            }
        }
    }

    /// The wallet derives an ML-KEM key in the hardened tree, and nothing here
    /// checks an added key's bytes against the key it derives at the slot, so
    /// one an update added is stored without a derivation breadcrumb, whether
    /// the cache is behind the update or already holds it, and again when a
    /// later update disables it. A host that re-derives a breadcrumb on the
    /// ECDSA identity path would otherwise keep that slot's ECDSA key under
    /// the ML-KEM key's name.
    #[tokio::test]
    async fn should_store_an_ml_kem_key_without_a_derivation_breadcrumb() {
        let identity_id = Identifier::default();
        // `ML_KEM_768_ECDH_P384` is the key a key exchange is written to, which an identity
        // that predates key exchanges adds this way. The wallet opens an exchange at the slot
        // of the key id the exchange names, so it needs no breadcrumb for it either.
        for key_type in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ML_KEM_768_ECDH_P384,
        ] {
            let ml_kem_key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: 3,
                purpose: Purpose::ENCRYPTION,
                security_level: SecurityLevel::MEDIUM,
                key_type,
                data: vec![3; key_type.default_size()].into(),
                ..Default::default()
            }
            .into();

            // The cache is behind the update (4), and already at it (5).
            for cached in [4, 5] {
                let store = Arc::new(CapturingStore::default());
                let wallet = wallet_at_revision_on(cached, store.clone()).await;
                let wallet = wallet.identity();
                wallet
                    .apply_landed_update(&identity_id, Some(0), 5, vec![ml_kem_key.clone()], vec![])
                    .await
                    .unwrap();
                let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
                assert_eq!(stored.public_key, ml_kem_key, "{key_type}");
                assert_eq!(
                    stored.derivation_indices, None,
                    "{key_type}, cached at {cached}"
                );

                // A later update disables the key: still no breadcrumb.
                if cached == 4 {
                    wallet
                        .apply_landed_update(&identity_id, Some(0), 6, vec![], vec![3])
                        .await
                        .unwrap();
                    let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
                    assert!(stored.public_key.disabled_at().is_some(), "{key_type}");
                    assert_eq!(stored.derivation_indices, None, "{key_type}, disabled");
                }
            }
        }
    }

    /// An identity that replaced its ECDSA master key with an ML_DSA_65 one, disabling the
    /// old key, signs its next update with the new key, though the signer still holds the old
    /// one; with the old key enabled and both signable, the first in key id order is taken.
    #[test]
    fn should_sign_an_update_with_the_enabled_post_quantum_master_key() {
        use super::super::signing_key::tests::KeyFilter;
        use dpp::identity::v0::IdentityV0;

        let master = |id: u32, key_type: KeyType| -> IdentityPublicKey {
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::MASTER,
                key_type,
                data: vec![id as u8; key_type.default_size()].into(),
                ..Default::default()
            }
            .into()
        };
        let mut disabled_ecdsa = master(0, KeyType::ECDSA_SECP256K1);
        disabled_ecdsa.set_disabled_at(1);
        let identity_of = |keys: Vec<IdentityPublicKey>| -> Identity {
            IdentityV0 {
                id: Identifier::default(),
                public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
                balance: 0,
                revision: 1,
            }
            .into()
        };
        let any_key = KeyFilter(|_: &IdentityPublicKey| true);

        let identity = identity_of(vec![disabled_ecdsa, master(5, KeyType::ML_DSA_65)]);
        let chosen = master_signing_key(&identity, &any_key, &StoppedKeyTypes::none())
            .unwrap()
            .map(|key| key.id());
        assert_eq!(chosen, Some(5));

        let identity = identity_of(vec![
            master(0, KeyType::ECDSA_SECP256K1),
            master(5, KeyType::SLH_DSA_SHA2_128S),
        ]);
        let chosen = master_signing_key(&identity, &any_key, &StoppedKeyTypes::none())
            .unwrap()
            .map(|key| key.id());
        assert_eq!(chosen, Some(0));

        // A signer that can sign with no eligible key is asked once per key, and the answer is
        // the signer-unavailable error for the first of them.
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let no_key = KeyFilter(|_: &IdentityPublicKey| {
            asked.fetch_add(1, Ordering::Relaxed);
            false
        });
        let error = master_signing_key(&identity, &no_key, &StoppedKeyTypes::none()).unwrap_err();
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        assert!(
            error
                .to_string()
                .contains("Signing key 0 is unavailable to signer"),
            "{error}"
        );
    }

    /// An added key takes its wallet slot's breadcrumb by its type alone only on the BIP32
    /// identity path (`takes_a_derivation_breadcrumb`). A post-quantum key, which the wallet
    /// derives in the hardened tree, takes one only where Rust derived and compared it
    /// (discovery and loading), not here, and a key of a type the wallet does not derive (a
    /// script hash key) takes none.
    #[tokio::test]
    async fn should_store_a_key_of_a_type_the_wallet_does_not_derive_without_a_breadcrumb() {
        let identity_id = Identifier::default();
        for key_type in KeyType::all_key_types() {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: 3,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                key_type,
                data: vec![3; key_type.default_size()].into(),
                ..Default::default()
            }
            .into();
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(4, store.clone()).await;
            let wallet = wallet.identity();
            wallet
                .apply_landed_update(&identity_id, Some(0), 5, vec![key], vec![])
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
            assert_eq!(
                stored.derivation_indices.is_some(),
                takes_a_derivation_breadcrumb(key_type),
                "{key_type}"
            );
            if matches!(key_type, KeyType::ML_DSA_65 | KeyType::BIP13_SCRIPT_HASH) {
                assert_eq!(stored.derivation_indices, None, "{key_type}");
            }
        }
    }

    /// A disabled key is stored without the breadcrumb of the identity's
    /// wallet slot, whether the cache is behind the update or already at
    /// it: the wallet keeps no record of which keys it derived, and a key
    /// another client added would otherwise get the coordinates of a key it
    /// is not, which a host derives and keeps under its name. The
    /// persisters keep the breadcrumb a derived key's row already holds.
    #[tokio::test]
    async fn should_store_a_disabled_key_without_the_breadcrumb_of_the_wallet_slot() {
        let identity_id = Identifier::default();
        for cached in [4, 5] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(cached, store.clone()).await;
            let wallet = wallet.identity();
            if cached == 5 {
                let mut wm = wallet.wallet_manager.write().await;
                let managed = wm
                    .get_wallet_info_mut(&wallet.wallet_id)
                    .unwrap()
                    .identity_manager
                    .managed_identity_mut(&identity_id)
                    .unwrap();
                let mut disabled = managed.identity.public_keys()[&1].clone();
                disabled.set_disabled_at(1);
                managed.identity.add_public_key(disabled);
            }
            wallet
                .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 1).expect("key 1 stored");
            assert!(
                stored.public_key.disabled_at().is_some(),
                "cached at {cached}"
            );
            assert_eq!(stored.wallet_id, None, "cached at {cached}");
            assert_eq!(stored.derivation_indices, None, "cached at {cached}");
        }
    }

    /// A disable-only update at 5 whose confirmation finds the cache already
    /// at 5 with the disable (a concurrent fetch's fold whose store failed):
    /// the disabled key and the scalar snapshot are stored now, so a restart
    /// does not bring the key back active. With no key matched, the snapshot
    /// is still stored.
    #[tokio::test]
    async fn should_store_a_disable_the_cache_already_holds_when_the_confirmation_comes_back() {
        let identity_id = Identifier::default();
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(5, store.clone()).await;
        let wallet = wallet.identity();
        {
            let mut wm = wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&identity_id)
                .unwrap();
            let mut key = managed.identity.public_keys()[&1].clone();
            key.set_disabled_at(7);
            managed.identity.add_public_key(key);
        }
        store.take();
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 1).expect("key 1 stored");
        assert_eq!(stored.public_key.disabled_at(), Some(7), "the cache's copy");
        assert_eq!(stored.derivation_indices, None);
        let changesets = store.take();
        assert_eq!(changesets.len(), 1);
        assert!(
            changesets[0].identities.is_some(),
            "with the scalar snapshot"
        );

        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![9])
            .await
            .unwrap();
        let changesets = store.take();
        assert_eq!(changesets.len(), 1, "the snapshot alone");
        assert!(changesets[0].identities.is_some());
    }

    /// A cache at 4 behind an update that landed at 5 stores the landed
    /// revision with the update's keys as one write: an added key with a
    /// disable, and a disable of a key the cache lacks, which stores the
    /// snapshot alone. A failed store is returned.
    #[tokio::test]
    async fn should_store_a_landed_revision_with_its_keys_in_one_write() {
        let identity_id = Identifier::default();
        let stored_revision = |changesets: &[crate::changeset::PlatformWalletChangeSet]| {
            changesets[0]
                .identities
                .as_ref()
                .and_then(|identities| identities.identities.get(&identity_id))
                .map(|entry| entry.revision)
        };
        for (added, disabled) in [(vec![key_3()], vec![1]), (vec![], vec![9])] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(4, store.clone()).await;
            let wallet = wallet.identity();
            store.take();
            wallet
                .apply_landed_update(&identity_id, Some(0), 5, added.clone(), disabled.clone())
                .await
                .unwrap();
            let changesets = store.take();
            assert_eq!(
                changesets.len(),
                1,
                "added {added:?}, disabled {disabled:?}"
            );
            assert_eq!(stored_revision(&changesets), Some(5));
            let rows = changesets[0]
                .identity_keys
                .as_ref()
                .map_or(0, |keys| keys.upserts.len());
            assert_eq!(rows, if added.is_empty() { 0 } else { 2 });
            assert_eq!(cached_identity(wallet, &identity_id).await.revision(), 5);
        }

        let store = Arc::new(FailingStore::default());
        let wallet = wallet_at_revision_on(4, store.clone()).await;
        store.0.store(true, Ordering::SeqCst);
        let error = wallet
            .identity()
            .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
            .await
            .unwrap_err();
        assert!(
            matches!(&error, PlatformWalletError::Persistence(text) if text.contains("do not resubmit")),
            "{error:?}"
        );
    }

    /// Refuses every store once set.
    #[derive(Default)]
    struct FailingStore(std::sync::atomic::AtomicBool);

    impl PlatformWalletPersistence for FailingStore {
        fn store(
            &self,
            _: crate::wallet::platform_wallet::WalletId,
            _: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            if self.0.load(Ordering::SeqCst) {
                return Err(crate::changeset::PersistenceError::backend("store refused"));
            }
            Ok(())
        }
        fn flush(
            &self,
            _: crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }
        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(Default::default())
        }
    }

    /// Drive's refusal of an update for an identity it holds at `current`,
    /// in the shape `shape` picks: the wait-stream envelope Drive answers
    /// with, or a bare consensus error, matched as well.
    fn revision_refusal(identity_id: Identifier, current: u64, shape: usize) -> dash_sdk::Error {
        use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
        use dpp::consensus::ConsensusError;

        let cause: ConsensusError = InvalidIdentityRevisionError::new(identity_id, current).into();
        match shape {
            0 => dash_sdk::Error::StateTransitionBroadcastError(
                dash_sdk::error::StateTransitionBroadcastError {
                    code: 40203,
                    message: cause.to_string(),
                    cause: Some(cause),
                },
            ),
            _ => dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(cause))),
        }
    }

    /// A cache one past the chain (6 over Drive's 5, which a build before
    /// this one could leave) is refused on every update, and no fetch heals
    /// it: each comes back older. Drive's refusal carries 5, the cache takes
    /// it and stores it with the scalar snapshot, keys untouched, so the
    /// next update is built at 6.
    #[tokio::test]
    async fn should_take_drives_revision_from_an_update_refused_for_its_revision() {
        let identity_id = Identifier::default();
        for shape in [0, 1] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(6, store.clone()).await;
            let wallet = wallet.identity();
            let before = cached_identity(wallet, &identity_id).await;
            assert_eq!(update_revision(&identity_id, before.revision()).unwrap(), 7);
            store.take();

            wallet
                .take_rejected_revision(&identity_id, 7, &revision_refusal(identity_id, 5, shape))
                .await;
            let identity = cached_identity(wallet, &identity_id).await;
            assert_eq!(identity.revision(), 5, "shape {shape}");
            assert_eq!(identity.public_keys(), before.public_keys());
            let changesets = store.take();
            assert_eq!(changesets.len(), 1);
            let stored = changesets[0]
                .identities
                .as_ref()
                .and_then(|cs| cs.identities.get(&identity_id))
                .expect("the scalar snapshot");
            assert_eq!(stored.revision, 5);
            assert_eq!(
                update_revision(&identity_id, identity.revision()).unwrap(),
                6
            );
        }
    }

    /// The cache is left alone when the refusal does not show it ahead of
    /// Drive: Drive at the cache's revision or above it (raising the cache
    /// would take no keys, and a lying node could lock it ahead), a cache
    /// that moved after the refused transition was built (a later update
    /// landed, or a fetch took a newer identity), a refusal for another
    /// identity, or another error.
    #[tokio::test]
    async fn should_keep_the_cached_revision_unless_drive_holds_a_lower_one() {
        let identity_id = Identifier::default();
        let other = Identifier::from([7; 32]);
        for (cached, transition, error) in
            [
                (5, 6, revision_refusal(identity_id, 5, 0)),
                (5, 6, revision_refusal(identity_id, 9, 1)),
                (7, 6, revision_refusal(identity_id, 5, 0)),
                (6, 6, revision_refusal(identity_id, 3, 1)),
                (5, 6, revision_refusal(other, 2, 0)),
                (5, 6, dash_sdk::Error::Generic("timeout".to_string())),
                (
                    6,
                    7,
                    dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(revision_refusal(
                        identity_id,
                        5,
                        0,
                    ))),
                ),
                (
                    6,
                    7,
                    dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                            revision_refusal(identity_id, 5, 1),
                        )),
                    )),
                ),
            ]
        {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(cached, store.clone()).await;
            let wallet = wallet.identity();
            let before = cached_identity(wallet, &identity_id).await;
            store.take();
            wallet
                .take_rejected_revision(&identity_id, transition, &error)
                .await;
            assert_eq!(
                cached_identity(wallet, &identity_id).await,
                before,
                "cached at {cached}: {error:?}"
            );
            assert!(store.take().is_empty(), "cached at {cached}: {error:?}");
        }
    }
}

#[cfg(test)]
#[path = "lagging_fetch_tests.rs"]
mod lagging_fetch_tests;
