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
        // is refused before anything is signed, and nothing is sent. check_tx does not read
        // the identity's keys, so Platform would find it only in a block, in validation or
        // when the write fails, depending on the keys and the protocol version.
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
mod update_identity_tests;

#[cfg(test)]
#[path = "lagging_fetch_tests.rs"]
mod lagging_fetch_tests;
