//! Raising the limits of one of an identity's authentication keys (protocol version 14).

use super::signing_key::SignerRef;
use crate::WalletResult;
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
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use super::gated_signer::GatedSigner;
use super::signing_key::SigningAttempts;
use super::*;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::new_identity_keys::network_protocol_version_now;
use crate::wallet::identity::state::managed_identity::with_raised_limits;

/// What a key limits update of one key would do, worked out from the identity as the wallet holds
/// it and before anything is signed: see [`IdentityWallet::preview_identity_key_limits_update`].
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

fn preview_key_limits_update<S>(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    signer: &S,
    platform_version: &PlatformVersion,
) -> WalletResult<IdentityKeyLimitsUpdatePreview>
where
    S: Signer<IdentityPublicKey>,
{
    let (new_total_budget, new_expires_at) =
        raised_key_limits(identity, key_id, add_budget, expires_at)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
    let key = identity
        .public_keys()
        .get(&key_id)
        .filter(|key| key.has_limits())
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "key {key_id} has no budget and no expiry: limits can be raised, not added"
            ))
        })?;
    if add_budget.is_some() || expires_at.is_some() {
        refuse_limits_the_network_refuses(
            key,
            new_total_budget,
            new_expires_at,
            proved_time,
            platform_version,
        )?;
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

/// Refuses a key limits update that would leave `key` expired at `proved_time`, the last block
/// time the wallet proved, or outside the bounds of a temporary classical key
/// ([`refuse_outside_temporary_classical_key_bounds`]), as
/// [`PlatformWalletError::IdentityKeysUpdateRefused`]. `new_total_budget` and `new_expires_at`
/// are the limits the update sets, `None` for one it leaves as it is.
pub(super) fn refuse_limits_the_network_refuses(
    key: &IdentityPublicKey,
    new_total_budget: Option<Credits>,
    new_expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let key_id = key.id();
    let total_budget = new_total_budget.or(key.total_budget());
    if let Some(proved_time) = proved_time {
        let resulting = key
            .clone()
            .with_limits(total_budget, new_expires_at.or(key.expires_at()));
        if resulting.is_expired_at(proved_time) {
            return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
                "key {key_id} would still be expired after this update: its expiry is not \
                 later than the block time {proved_time} the wallet already proved; \
                 extend it past that"
            )));
        }
    }
    refuse_outside_temporary_classical_key_bounds(
        key,
        total_budget,
        new_expires_at,
        proved_time,
        platform_version,
    )
}

/// Refuses a change that would leave `key` outside the bounds the network holds a temporary
/// classical key to after a key limits update (from protocol version 16, a refusal the
/// network charges for, 40223): a total budget, of at most
/// `SystemLimits::max_temporary_classical_key_budget`, and an expiry at most
/// `SystemLimits::max_temporary_classical_key_lifetime_ms` after the time of the block that
/// takes the update. `total_budget` is the budget the key would carry, and `new_expires_at`
/// the expiry the update sets, if it sets one. Which keys are temporary classical keys is
/// dpp's decision, and both figures are read from the version's tables; where the version has
/// neither, nothing is refused.
///
/// The budget bound is the network's own. The expiry is held to a bound no later than the
/// network's: the wallet does not know the time of the block that will take the update, only
/// that it is no earlier than `proved_time`, the last block time it proved, and counts from
/// that. So an expiry let through here is within the network's bound, and one the network
/// would take can be refused here, by as much as the proved time is old: refreshing the
/// identity moves it. This device's clock is not used, as it may run ahead of the chain.
/// With no proved time the update is refused, whichever limit it raises: the network holds
/// the stored expiry of a budget-only update to the bound as well.
///
/// An identity update holds each key it adds to the same bounds
/// (`IdentityWallet::update_identity_with_external_signer`), with the key's own budget and
/// expiry. A refusal is [`PlatformWalletError::IdentityKeysUpdateRefused`]: nothing was signed
/// or sent.
pub(super) fn refuse_outside_temporary_classical_key_bounds(
    key: &IdentityPublicKey,
    total_budget: Option<Credits>,
    new_expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let is_temporary = IdentityPublicKeyInCreation::is_temporary_classical_key(
        key.key_type(),
        key.purpose(),
        key.security_level(),
        key.expires_at().is_some(),
        platform_version,
    )
    .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
    if !is_temporary {
        return Ok(());
    }
    let key_id = key.id();
    let limits = &platform_version.system_limits;
    if let Some(most) = limits.max_temporary_classical_key_budget {
        match total_budget {
            Some(total_budget) if total_budget <= most => {}
            Some(total_budget) => {
                return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
                    "key {key_id} is a temporary key, whose total budget may be at most {most} \
                     credits: this update would leave it at {total_budget}"
                )));
            }
            None => {
                return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
                    "key {key_id} is a temporary key without a budget: the network no longer \
                     raises the limits of such a key"
                )));
            }
        }
    }
    if let Some(longest) = limits.max_temporary_classical_key_lifetime_ms {
        let expires_at = new_expires_at.or(key.expires_at());
        match proved_time {
            Some(proved_time) => {
                let latest = proved_time.saturating_add(longest);
                if !expires_at.is_some_and(|expires_at| expires_at <= latest) {
                    return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
                        "key {key_id} is a temporary key, whose expiry may be at most {longest} \
                         ms after the block that takes the update: this update would leave it \
                         at {expires_at:?}, later than {latest}, which is that long after the \
                         last block time the wallet proved ({proved_time}); refresh the \
                         identity to move that time, or ask for an earlier expiry"
                    )));
                }
            }
            None => {
                return Err(PlatformWalletError::IdentityKeysUpdateRefused(format!(
                    "key {key_id} is a temporary key, whose expiry may be at most {longest} ms \
                     after the block that takes the update, and the wallet has proved no \
                     block time for this identity to count from; refresh the identity first"
                )));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn preview_to_submit<S>(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    reviewed: Option<&IdentityKeyLimitsUpdatePreview>,
    signer: &S,
    platform_version: &PlatformVersion,
) -> WalletResult<IdentityKeyLimitsUpdatePreview>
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
        platform_version,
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
    /// the key carries, and the limits the update would set. Asks the network nothing: a
    /// temporary classical key is held to its bounds at the protocol version the SDK has
    /// learned so far, and the update itself holds it to them again at the version the
    /// network proves then.
    pub async fn preview_identity_key_limits_update<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
    ) -> WalletResult<IdentityKeyLimitsUpdatePreview>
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
            self.core.sdk.version(),
        )
    }

    /// The tables of the protocol version the network runs as of this call
    /// (`Sdk::network_protocol_version_now`, one proved query): what an update about to be
    /// signed is judged by, since the network judges it by them whatever version the SDK
    /// builds at, and the SDK's own version may still be an older one before its first
    /// answer. A failure is marked as made before anything was dispatched.
    pub(super) async fn network_platform_version_now(
        &self,
    ) -> WalletResult<&'static PlatformVersion> {
        let network = network_protocol_version_now(&self.core.sdk).await?;
        PlatformVersion::get(network).map_err(|_| {
            PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported: PlatformVersion::latest().protocol_version,
            }
            .before_dispatch()
        })
    }

    pub(super) async fn held_identity(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<(Identity, Option<TimestampMillis>)> {
        let info = self.core.ledger().read().await?;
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
    /// key does not have, a zero top-up, an expiry that is not later, and, for a temporary
    /// classical key from protocol version 16, a budget or an expiry beyond what such a key
    /// may carry.
    ///
    /// Signing is routed through the supplied `&S: Signer<IdentityPublicKey>`, which must hold
    /// the identity's MASTER key or a CRITICAL authentication key without limits and without
    /// contract bounds. No identity revision is claimed or bumped, so the cached identity only
    /// needs to hold the signing key.
    pub async fn update_identity_key_limits_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<IdentityPublicKey>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        let platform_version = self.network_platform_version_now().await?;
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
                platform_version,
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
    ) -> WalletResult<IdentityPublicKey>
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
            self.network_platform_version_now().await?,
        )?;
        self.submit_key_limits_update(identity, identity_id, key_id, preview, signer, settings)
            .await
    }

    async fn submit_key_limits_update<S>(
        &self,
        identity: Identity,
        identity_id: &Identifier,
        key_id: KeyID,
        preview: IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<IdentityPublicKey>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signing_key = identity.public_keys().get(&preview.signing_key_id);

        let gated = GatedSigner::new(signer, self);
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

        {
            let mut info = self.core.ledger().write().await?;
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
            managed.replace_key(merged, &self.persister).map_err(
                PlatformWalletError::persistence_failure(
                    "identity key not persisted after the key limits update",
                ),
            )?;
        }

        Ok(updated_key)
    }
}

fn reviewed_change(
    key_id: KeyID,
    reviewed: &IdentityKeyLimitsUpdatePreview,
) -> WalletResult<(Option<Credits>, Option<TimestampMillis>)> {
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

fn merge_proved_key(
    held: Option<&IdentityPublicKey>,
    proved: IdentityPublicKey,
) -> IdentityPublicKey {
    let Some(held) = held else {
        return proved;
    };
    let disabled_at = held.disabled_at().max(proved.disabled_at());
    let mut merged = with_raised_limits(proved, held);
    if let Some(disabled_at) = disabled_at {
        merged.set_disabled_at(disabled_at);
    }
    merged
}

#[cfg(test)]
mod tests;
