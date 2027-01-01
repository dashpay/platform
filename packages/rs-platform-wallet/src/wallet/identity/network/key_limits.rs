//! Raising the limits of one of an identity's authentication keys (protocol version 14).

use super::signing_key::SignerRef;
use crate::WalletResult;
use dash_sdk::platform::readable::{dash_text, duration_text, utc_text, utc_text_pair};
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::update_identity_key_limits::{
    raised_key_limits_at, signing_key_for_key_limits_update, UpdateIdentityKeyLimitsWithWaitResult,
};
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, TimestampMillis};
use dpp::prelude::Identifier;
use dpp::state_transition::public_key_in_creation::TemporaryClassicalKeyBounds;
use dpp::version::PlatformVersion;

use super::gated_signer::GatedSigner;
use super::signing_key::SigningAttempts;
use super::*;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::new_identity_keys::network_protocol_version_now;
use crate::wallet::identity::state::managed_identity::with_raised_limits;
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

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
    let (new_total_budget, new_expires_at) = raised_key_limits_at(
        identity,
        key_id,
        add_budget,
        expires_at,
        proved_time,
        platform_version,
    )
    .map_err(|error| key_limits_refusal(error, platform_version))?;
    let key = identity
        .public_keys()
        .get(&key_id)
        .filter(|key| key.has_limits())
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "key {key_id} has no budget and no expiry: limits can be raised, not added"
            ))
        })?;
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

/// Keep the wallet's actionable messages and pre-dispatch classification for SDK refusals. Apps
/// show the text as it is, so it gives amounts in DASH, times as dates and the longest lifetime
/// at `platform_version`, the version the limits were judged by, in days.
pub(super) fn key_limits_refusal(
    error: dash_sdk::Error,
    platform_version: &PlatformVersion,
) -> PlatformWalletError {
    if let Some(ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(
        expired,
    ))) = error.consensus_error()
    {
        return PlatformWalletError::IdentityKeysUpdateRefused(format!(
            "key {} would still be expired after this update: extend it past {}, the time of the \
             last proved block",
            expired.public_key_id(),
            utc_text(expired.block_time_ms())
        ));
    }
    if let Some(ConsensusError::StateError(
        StateError::TemporaryIdentityPublicKeyLimitExceededError(bound),
    )) = error.consensus_error()
    {
        let key_id = bound.public_key_id();
        let maximum = bound.maximum();
        let message = match (bound.limit(), bound.value()) {
            (KeyLimit::Budget, None) => format!(
                "key {key_id} is a temporary key without a budget: the network no longer raises the limits of such a key"
            ),
            (KeyLimit::Budget, Some(value)) => format!(
                "key {key_id} is a temporary key, whose total budget may be at most {}: this update \
                 would leave it at {}",
                dash_text(maximum),
                dash_text(value)
            ),
            (KeyLimit::Expiry, value) => {
                let longest = TemporaryClassicalKeyBounds::at(platform_version)
                    .max_lifetime_ms
                    .map(|longest| {
                        format!("{} after the last proved block, ", duration_text(longest))
                    })
                    .unwrap_or_default();
                let (latest, left_at) = utc_text_pair(maximum, value.unwrap_or(maximum));
                let left_at = value
                    .map(|_| format!("this update would leave it at {left_at}; "))
                    .unwrap_or_default();
                format!(
                    "key {key_id} is a temporary key, whose expiry may be at most {longest}{latest}: \
                     {left_at}ask for an earlier expiry, or refresh the identity"
                )
            }
        };
        return PlatformWalletError::IdentityKeysUpdateRefused(message);
    }
    match error {
        dash_sdk::Error::InvalidProvedResponse(message) => {
            PlatformWalletError::IdentityKeysUpdateRefused(message)
        }
        other => PlatformWalletError::InvalidIdentityData(other.to_string()),
    }
}

/// Why Platform refuses a key that an identity update or a new identity adds, with amounts in
/// DASH and times as dates. A reason that holds neither keeps its own text.
pub(super) fn added_key_refusal_text(error: &ConsensusError) -> String {
    let budget_text = |key_id: KeyID, maximum: Credits, budget: Option<Credits>| {
        let carried = budget.map_or_else(
            || "and it has none".to_string(),
            |budget| format!("not {}", dash_text(budget)),
        );
        format!(
            "key {key_id} is a temporary key and must carry a total budget of at most {}, {carried}",
            dash_text(maximum)
        )
    };
    match error {
        ConsensusError::BasicError(BasicError::TemporaryIdentityPublicKeyBudgetError(refused)) => {
            budget_text(
                refused.public_key_id(),
                refused.max_total_budget(),
                refused.total_budget(),
            )
        }
        ConsensusError::StateError(StateError::TemporaryIdentityPublicKeyLimitExceededError(
            refused,
        )) => match (refused.limit(), refused.value()) {
            (KeyLimit::Budget, budget) => {
                budget_text(refused.public_key_id(), refused.maximum(), budget)
            }
            (KeyLimit::Expiry, Some(expires_at)) => {
                let (latest, asked) = utc_text_pair(refused.maximum(), expires_at);
                format!(
                    "key {} is a temporary key and must expire at {latest} at the latest, not {asked}",
                    refused.public_key_id()
                )
            }
            (KeyLimit::Expiry, None) => error.to_string(),
        },
        ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(expired)) => {
            let (expires_at, block_time) =
                utc_text_pair(expired.expires_at(), expired.block_time_ms());
            format!(
                "key {} expires at {expires_at}, which is not later than {block_time}, the time of \
                 the last proved block",
                expired.public_key_id()
            )
        }
        other => other.to_string(),
    }
}

/// A display preview can show the stored limits, but a submission must change at least one.
pub(super) fn require_key_limit_change(
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
) -> WalletResult<()> {
    if add_budget.is_none() && expires_at.is_none() {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "a key limits update of key {key_id} needs a budget to add or a new expiry"
        )));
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
    require_key_limit_change(key_id, add_budget, expires_at)?;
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
                "the limits of key {key_id}, or the key that signs, changed since they were \
                 reviewed; nothing was signed, review the update again"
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
    /// network proves then. Every refusal is
    /// [`PaymentDelivery::NotSent`](crate::PaymentDelivery::NotSent).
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
        async {
            let (identity, proved_time) = self.held_identity(identity_id).await?;
            let version = match self.core.sdk.protocol_version_info().verified_version {
                Some(network) => PlatformVersion::get(network).map_err(|_| {
                    PlatformWalletError::NetworkProtocolVersionUnsupported {
                        network,
                        latest_supported: PlatformVersion::latest().protocol_version,
                    }
                })?,
                None => self.core.sdk.version(),
            };
            preview_key_limits_update(
                &identity,
                key_id,
                add_budget,
                expires_at,
                proved_time,
                signer,
                version,
            )
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)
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
                (
                    m.identity.clone(),
                    proved_time.max(self.core.sdk.verified_block_time_ms()),
                )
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
    ///
    /// Every failure before the signer returned a signature is
    /// [`PaymentDelivery::NotSent`](crate::PaymentDelivery::NotSent).
    ///
    /// Returns the key as its proof shows it after the update, with what the wait for the
    /// update established ([`WriteStep::IdentityKeyLimitsUpdate`]).
    pub async fn update_identity_key_limits_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<IdentityPublicKey>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        async {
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
        .await
        .map_err(|error| attempts.before_dispatch_unless_signed(error))
    }

    /// Raise the limits of the key `reviewed` names, of the identity it names, to exactly what
    /// it shows: the preview [`Self::preview_identity_key_limits_update`] returned and the user
    /// saw. The preview carries its target, so it cannot be applied to another key. The update
    /// signs that new total, that expiry and that signing key, or nothing: when the held
    /// identity moved since the review (a refresh, another update), so that the same change
    /// would now sign other limits or another key, it is refused before a nonce is taken.
    /// Preview again and show the new values. Failures are classed as
    /// [`Self::update_identity_key_limits_with_external_signer`] classes them, and the evidence
    /// is the one it returns.
    pub async fn update_identity_key_limits_as_reviewed_with_external_signer<S>(
        &self,
        reviewed: &IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<IdentityPublicKey>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        async {
            let identity_id = &reviewed.identity_id;
            let key_id = reviewed.key_id;
            let (add_budget, expires_at) = reviewed_change(key_id, reviewed)?;
            let platform_version = self.network_platform_version_now().await?;
            let (identity, proved_time) = self.held_identity(identity_id).await?;
            let preview = preview_to_submit(
                &identity,
                key_id,
                add_budget,
                expires_at,
                proved_time,
                Some(reviewed),
                attempts,
                platform_version,
            )?;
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
        .await
        .map_err(|error| attempts.before_dispatch_unless_signed(error))
    }

    async fn submit_key_limits_update<S>(
        &self,
        identity: Identity,
        identity_id: &Identifier,
        key_id: KeyID,
        preview: IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<IdentityPublicKey>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signing_key = identity.public_keys().get(&preview.signing_key_id);

        let gated = GatedSigner::new(signer, self);
        let waited = identity
            .update_key_limits_with_wait_result(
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

        self.settle_key_limits_update(identity_id, key_id, waited)
            .await
    }

    /// Stores the key a key limits update's wait proved, and hands it back with what that wait
    /// established.
    async fn settle_key_limits_update(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        waited: TypedWaitResult<IdentityPublicKey>,
    ) -> WalletResult<Written<IdentityPublicKey>> {
        let (updated_key, wait) = split_typed_wait(waited);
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

        Ok(Written {
            value: updated_key,
            evidence: WriteEvidence::waited(WriteStep::IdentityKeyLimitsUpdate, wait),
        })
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
