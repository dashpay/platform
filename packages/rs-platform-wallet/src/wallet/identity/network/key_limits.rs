//! Raising the limits of one of an identity's authentication keys (protocol version 14).
//!
//! A key registered with a budget or an expiry is topped up, or has its expiry moved later,
//! with an `IdentityKeyLimitsUpdate` transition rather than replaced. The wallet computes the
//! absolute values from the key it holds, signs with the identity's MASTER key (or a CRITICAL
//! authentication key without limits and without contract bounds) through the supplied
//! signer, and lays the key as stored after the update over its cache so the client's key
//! row follows through the persister.
//!
//! A form asks [`IdentityWallet::preview_identity_key_limits_update`] first: whether the key
//! can be raised at all, which key would sign, and what the update would set. The update runs
//! the same preview, and when it is handed the preview the user reviewed it refuses to sign
//! anything else, so a cache that moved in between cannot raise a limit further than shown.

use super::signing_key::SignerRef;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::update_identity_key_limits::{
    raised_key_limits, signing_key_for_key_limits_update, UpdateIdentityKeyLimits,
};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, TimestampMillis};
use dpp::prelude::Identifier;

use super::contact_requests::{GatedSigner, SigningGate};
use super::signing_key::SigningAttempts;
use super::*;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::with_raised_limits;

/// What a key limits update of one key would do, worked out from the identity as the wallet
/// holds it and before anything is signed: see
/// [`IdentityWallet::preview_identity_key_limits_update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityKeyLimitsUpdatePreview {
    /// The identity whose key the update raises.
    pub identity_id: Identifier,
    /// The key the update raises.
    pub key_id: KeyID,
    /// The key that would sign the update: the identity's MASTER key, else a CRITICAL
    /// authentication key without limits and without contract bounds, that the signer holds.
    pub signing_key_id: KeyID,
    /// The total budget the key carries now. `None` when it has no budget, and then none can
    /// be given to it: a budget is raised, not added.
    pub current_total_budget: Option<Credits>,
    /// The expiry the key carries now, in block time milliseconds. `None` when it has no
    /// expiry, and then none can be given to it.
    pub current_expires_at: Option<TimestampMillis>,
    /// The total budget the update would set; `None` when no budget was asked to be added.
    pub new_total_budget: Option<Credits>,
    /// The expiry the update would set; `None` when no expiry was asked for.
    pub new_expires_at: Option<TimestampMillis>,
}

/// The preview of raising the limits of the key `key_id` of `identity`, signed through
/// `signer`. Refuses a key that is missing or disabled, a key without any limit, a change
/// [`raised_key_limits`] refuses, and a signer that holds no key allowed to sign the update.
fn preview_key_limits_update<S>(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    signer: &S,
) -> Result<IdentityKeyLimitsUpdatePreview, PlatformWalletError>
where
    S: Signer<IdentityPublicKey>,
{
    let (new_total_budget, new_expires_at) =
        raised_key_limits(identity, key_id, add_budget, expires_at)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
    // `raised_key_limits` found the key, so `None` here cannot be a missing key; it is
    // answered the same way as a key without limits rather than indexed.
    let key = identity
        .public_keys()
        .get(&key_id)
        .filter(|key| key.has_limits())
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "key {key_id} has no budget and no expiry: limits can be raised, not added"
            ))
        })?;
    // A change whose resulting key is already expired at a block the wallet proved would be
    // refused by Platform (40219) and charged for. Asked with no change, the key is still
    // answered, so an expired key can be revived by a late enough extension.
    if add_budget.is_some() || expires_at.is_some() {
        if let Some(proved_time) = proved_time {
            // A limit the change leaves alone (`None`) keeps its current value.
            let resulting = key.clone().with_limits(
                new_total_budget.or(key.total_budget()),
                new_expires_at.or(key.expires_at()),
            );
            if resulting.is_expired_at(proved_time) {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "key {key_id} would still be expired after this update: its expiry is not \
                     later than the block time {proved_time} the wallet already proved; \
                     extend it past that"
                )));
            }
        }
    }
    let signing_key_id = signing_key_for_key_limits_update(identity, signer)
        .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;

    Ok(IdentityKeyLimitsUpdatePreview {
        identity_id: identity.id(),
        key_id,
        signing_key_id,
        current_total_budget: key.total_budget(),
        current_expires_at: key.expires_at(),
        new_total_budget,
        new_expires_at,
    })
}

/// The preview an update of the key `key_id` of `identity` signs. Unlike the preview a form
/// asks for, it needs a change: an update that raises nothing would be refused by Platform
/// (10539). When `reviewed` is the preview the caller showed, any difference from what would
/// be signed now (another total, another expiry, another signing key, because the held
/// identity moved in between) is refused before a nonce is taken, so the caller can show the
/// new preview instead.
fn preview_to_submit<S>(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    reviewed: Option<&IdentityKeyLimitsUpdatePreview>,
    signer: &S,
) -> Result<IdentityKeyLimitsUpdatePreview, PlatformWalletError>
where
    S: Signer<IdentityPublicKey>,
{
    if add_budget.is_none() && expires_at.is_none() {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "a key limits update of key {key_id} needs a budget to add or a new expiry"
        )));
    }
    let preview = preview_key_limits_update(
        identity,
        key_id,
        add_budget,
        expires_at,
        proved_time,
        signer,
    )?;
    if let Some(reviewed) = reviewed {
        if *reviewed != preview {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "the limits of key {key_id} changed since they were reviewed \
                 (reviewed {reviewed:?}, now {preview:?}); nothing was signed, review the update again"
            )));
        }
    }
    Ok(preview)
}

impl IdentityWallet {
    /// What [`Self::update_identity_key_limits_with_external_signer`] would do for the same
    /// arguments, without signing or sending anything: the key that would sign, the limits
    /// the key carries, and the limits the update would set.
    ///
    /// With neither `add_budget` nor `expires_at` it answers whether the key can be raised at
    /// all and by which key, which is what a client asks before it offers the action. A
    /// refusal carries the reason as text: the key is missing or disabled, it has no limits,
    /// the change is not a raise, or the signer holds no MASTER key and no CRITICAL
    /// authentication key without limits and without contract bounds.
    ///
    /// The answer is computed from the identity as the wallet holds it. A change that leaves
    /// the key expired at the latest block time the wallet proved is refused; one that expires
    /// between that block and inclusion can only be refused by Platform.
    pub async fn preview_identity_key_limits_update<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
    ) -> Result<IdentityKeyLimitsUpdatePreview, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let (identity, proved_time) = self.held_identity(identity_id).await?;
        preview_key_limits_update(
            &identity,
            key_id,
            add_budget,
            expires_at,
            proved_time,
            signer,
        )
    }

    /// The identity as this handle's wallet generation holds it, with the latest block time
    /// the wallet proved for it (its balance or keys), if any: a wallet removed and imported
    /// again under the same id is another generation and is not read.
    async fn held_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<(Identity, Option<TimestampMillis>), PlatformWalletError> {
        let wm = self.core.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        info.identity_manager
            .identity(identity_id)
            .map(|m| {
                let proved_time = [
                    m.last_updated_balance_block_time,
                    m.last_synced_keys_block_time,
                ]
                .into_iter()
                .flatten()
                .map(|block_time| block_time.timestamp)
                .max();
                (m.identity.clone(), proved_time)
            })
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// Raise the limits of the key `key_id` of `identity_id`: add `add_budget` credits to its
    /// total budget (and to what is left of it), and move its expiry to `expires_at`. At least
    /// one must be given. What consensus would refuse and charge for is refused here first, as
    /// [`Self::preview_identity_key_limits_update`] refuses it: a disabled key, a limit the
    /// key does not have, a zero top-up, an expiry that is not later.
    ///
    /// Signing is routed through the supplied `&S: Signer<IdentityPublicKey>`, which must hold
    /// the identity's MASTER key or a CRITICAL authentication key without limits and without
    /// contract bounds. No identity revision is claimed or bumped, so the cached identity only
    /// needs to hold the signing key.
    ///
    /// Resolves to the key as stored after the update, which is also laid over the cached
    /// identity and upserted through the persister, as
    /// [`Self::update_identity_with_external_signer`] does for an added key. A client that
    /// showed a preview first signs with
    /// [`Self::update_identity_key_limits_as_reviewed_with_external_signer`] instead.
    pub async fn update_identity_key_limits_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // A key the signer reports unavailable when asked to sign is passed over and the next
        // key allowed to raise limits signs (`SigningAttempts`, the innermost signer, below
        // `GatedSigner`): the refused signature took no gate, and the SDK signs before it
        // broadcasts, so nothing was sent with a key passed over. Each key is chosen from the
        // identity as the wallet holds it then, so a key disabled or added while the host
        // signed is judged as it stands, and the update is signed for that identity. Only this
        // path: a reviewed update commits to the signing key the user was shown, and keeps it.
        let attempts = &SigningAttempts::new(signer);
        let chosen = std::sync::Mutex::new(None);
        let select_signing_key = || async {
            let (identity, proved_time) = self.held_identity(identity_id).await?;
            let preview = preview_to_submit(
                &identity,
                key_id,
                add_budget,
                expires_at,
                proved_time,
                None,
                attempts,
            )?;
            let signing_key = identity
                .public_keys()
                .get(&preview.signing_key_id)
                .cloned()
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "the identity holds no key {} to sign the update with",
                        preview.signing_key_id
                    ))
                })?;
            *chosen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((identity, preview));
            Ok::<_, PlatformWalletError>(signing_key)
        };
        let chosen = &chosen;
        attempts
            .sign_with_a_usable_key_after(
                select_signing_key().await?,
                select_signing_key,
                |_signing_key| {
                    // The identity and preview the key was chosen from, just now.
                    let chosen = chosen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    async move {
                        let (identity, preview) = chosen.ok_or_else(|| {
                            PlatformWalletError::InvalidIdentityData(
                                "no key was chosen to sign the update with".to_string(),
                            )
                        })?;
                        self.submit_key_limits_update(
                            identity,
                            identity_id,
                            key_id,
                            preview,
                            attempts,
                            settings,
                        )
                        .await
                    }
                },
            )
            .await
    }

    /// Raise the limits of the key `reviewed` names, of the identity it names, to exactly what
    /// it shows: the preview [`Self::preview_identity_key_limits_update`] returned and the user
    /// saw. The preview carries its target, so it cannot be applied to another key. The update
    /// signs that new total, that expiry and that signing key, or nothing: when the held
    /// identity moved since the review (a refresh, another update), so that the same change
    /// would now sign other limits or another key, it is refused before a nonce is taken.
    /// Preview again and show the new values.
    pub async fn update_identity_key_limits_as_reviewed_with_external_signer<S>(
        &self,
        reviewed: &IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity_id = &reviewed.identity_id;
        let key_id = reviewed.key_id;
        let (identity, proved_time) = self.held_identity(identity_id).await?;
        let (add_budget, expires_at) = reviewed_change(key_id, reviewed)?;
        let preview = preview_to_submit(
            &identity,
            key_id,
            add_budget,
            expires_at,
            proved_time,
            Some(reviewed),
            signer,
        )?;
        self.submit_key_limits_update(identity, identity_id, key_id, preview, signer, settings)
            .await
    }

    /// Sign and send what `preview` describes, then lay the proved key over the cached one.
    async fn submit_key_limits_update<S>(
        &self,
        identity: Identity,
        identity_id: &Identifier,
        key_id: KeyID,
        preview: IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signing_key = identity.public_keys().get(&preview.signing_key_id);

        // The host signs outside the wallet's lifecycle gate; the signature takes the gate
        // and checks the wallet is still this generation before it can leave, and the gate
        // is held through the broadcast and the local apply below (to the end of this call).
        // A wallet removed or replaced while the host signed gets nothing broadcast.
        let gated = GatedSigner {
            signer,
            wallet: self,
            gate: std::sync::Mutex::new(SigningGate::Unsigned),
        };
        let updated_key = identity
            .update_key_limits(
                &self.core.sdk,
                key_id,
                preview.new_total_budget,
                preview.new_expires_at,
                signing_key,
                SignerRef(&gated),
                settings,
            )
            .await
            .map_err(|error| match gated.removed() {
                true => {
                    PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
                }
                false => PlatformWalletError::from(error),
            })?;

        // Post-broadcast local apply, fenced to this handle's wallet generation. A refresh
        // may have folded a later state of the key (a further raise, a disable) while this
        // update waited for its proof, so the proved key is merged into the held one rather
        // than laid over it; the client's key row follows through the persister.
        {
            let mut wm = self.core.wallet_manager.write().await;
            let info = self.current_wallet_info_mut(&mut wm)?;
            // The identity can have been removed from the wallet while the update waited for
            // its proof. The requested limits were proved on Platform all the same, so this is
            // not reported as success, and not as a refusal that invites sending it again.
            let managed = info
                .identity_manager
                .managed_identity_mut(identity_id)
                .ok_or_else(|| {
                    PlatformWalletError::Persistence(format!(
                        "the requested limits of key {key_id} were proved on Platform, but identity \
                         {identity_id} is no longer held by this wallet: nothing was applied locally"
                    ))
                })?;
            let merged = merge_proved_key(
                managed.identity.public_keys().get(&key_id),
                updated_key.clone(),
            );
            managed.replace_key(merged, &self.persister).map_err(|e| {
                PlatformWalletError::Persistence(format!(
                    "identity key not persisted after the key limits update: {e}"
                ))
            })?;
        }

        Ok(updated_key)
    }
}

/// The change a reviewed preview stands for: the budget to add (its new total less the total
/// the key carried) and the new expiry. A preview that sets neither raises nothing.
fn reviewed_change(
    key_id: KeyID,
    reviewed: &IdentityKeyLimitsUpdatePreview,
) -> Result<(Option<Credits>, Option<TimestampMillis>), PlatformWalletError> {
    let add_budget = reviewed
        .new_total_budget
        .map(|new_total| {
            reviewed
                .current_total_budget
                .and_then(|current| new_total.checked_sub(current))
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "the reviewed preview of key {key_id} sets a total budget it does not raise"
                    ))
                })
        })
        .transpose()?;
    Ok((add_budget, reviewed.new_expires_at))
}

/// The key to hold after a key limits update proved `proved`, given the key the cache holds
/// now. Limits only go up and a disable is permanent, so a later state the cache took in
/// while the update waited for its proof (a further raise, a disable) is kept: the higher
/// of each limit, and the later of the two disables (a key disabled again carries the newer
/// stamp).
fn merge_proved_key(
    held: Option<&IdentityPublicKey>,
    proved: IdentityPublicKey,
) -> IdentityPublicKey {
    let Some(held) = held else {
        return proved;
    };
    // The limits follow the refresh fold's rule (`with_raised_limits`); the disable keeps
    // the later stamp, where the fold keeps the cache's.
    let disabled_at = held.disabled_at().max(proved.disabled_at());
    let mut merged = with_raised_limits(proved, held);
    if let Some(disabled_at) = disabled_at {
        merged.set_disabled_at(disabled_at);
    }
    merged
}

#[cfg(test)]
mod tests;
