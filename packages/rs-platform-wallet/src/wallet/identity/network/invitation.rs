//! DashPay invitation create + claim flows (DIP-13 sub-feature 3').

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::Zeroize;

use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ChildNumber, DerivationPath};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::changeset::{
    InvitationChangeSet, InvitationEntry, InvitationStatus, PersistenceCapabilities,
    PlatformWalletChangeSet,
};

use dash_sdk::platform::transition::put_settings::PutSettings;

use dash_sdk::platform::dashpay::InvitationError;
pub use dash_sdk::platform::dashpay::{
    InvitationClaimStatus, MAX_INVITATION_DUFFS, MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};

use crate::error::{invitation_claim_sdk_error, PlatformWalletError};
use crate::wallet::asset_lock::HeldLifecycleGate;
use crate::wallet::identity::crypto::{encode_invitation_uri, InviterInfo, ParsedInvitation};
use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;
use crate::wallet::identity::network::key_admission::refuse_classical_dashpay_keys_now;
use crate::wallet::identity::network::new_identity_keys::network_protocol_version_now;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::wallet::persister::NotDurable;

use super::*;

/// A freshly-created invitation: the shareable link plus the bookkeeping the
/// inviter tracks to reclaim an unclaimed voucher.
pub struct Invitation {
    /// The `dashpay://invite?…` link (legacy query form). **Contains the voucher
    /// key** (WIF) — treat as a secret (never log or persist it).
    pub uri: String,
    /// The funding asset lock's outpoint (the tracked lock's identity).
    pub out_point: dashcore::OutPoint,
    /// Amount locked (duffs).
    pub amount_duffs: u64,
    /// Advisory expiry (unix seconds).
    pub expiry_unix: u32,
}

impl std::fmt::Debug for Invitation {
    /// Redacts the URI — it embeds the bearer voucher key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation")
            .field("uri", &"<redacted>")
            .field("out_point", &self.out_point)
            .field("amount_duffs", &self.amount_duffs)
            .field("expiry_unix", &self.expiry_unix)
            .finish()
    }
}

fn funding_index_from_path(path: &DerivationPath) -> Option<u32> {
    match path.as_ref().last().copied() {
        Some(ChildNumber::Hardened(index)) | Some(ChildNumber::Normal(index)) => Some(index.get()),
        _ => None,
    }
}

/// The smallest amount, in duffs, a new invitation voucher may hold when the network runs
/// protocol version `network_version`.
///
/// A claim registers a new identity's keys, paid from the voucher alone, at the version the
/// network runs when the invitee claims. That can be later than the version it runs now, so the
/// minimum is the larger of the wallet's estimates ([`new_identity_funding_minimum`], with the
/// classical DashPay pair where the network still takes it) at `network_version` and at the
/// latest version this build knows, and never below [`MIN_INVITATION_DUFFS`]. This SDK's own
/// pinned version does not bound it: the invitee's wallet derives and submits the keys.
///
/// The estimates err high, so this is a conservative minimum for new vouchers, not a limit on
/// claiming one. Errors as [`new_identity_funding_minimum`] does.
pub fn invitation_minimum_duffs(
    network: key_wallet::Network,
    network_version: u32,
) -> Result<u64, PlatformWalletError> {
    let latest_version = PlatformVersion::latest().protocol_version;
    let mut minimum = MIN_INVITATION_DUFFS.max(claim_estimate_duffs(network, network_version)?);
    // Each estimate derives a full key set, so one version is priced once.
    if network_version != latest_version {
        minimum = minimum.max(claim_estimate_duffs(network, latest_version)?);
    }
    Ok(minimum)
}

/// The wallet's estimate, in duffs, of what a claim takes from its voucher at `version`.
fn claim_estimate_duffs(
    network: key_wallet::Network,
    version: u32,
) -> Result<u64, PlatformWalletError> {
    Ok(new_identity_funding_minimum(network, true, version)?.div_ceil(CREDITS_PER_DUFF))
}

/// Whether an invitation's voucher looks large enough to claim now. Advice for a screen to show
/// before a claim, never a reason to refuse one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvitationAmountCheck {
    /// The wallet's estimate, in duffs, of what a claim takes from the voucher at the network's
    /// protocol version.
    pub estimated_duffs: u64,
    /// The voucher is below the estimate. The estimate errs high, so a claim of it may still
    /// succeed; Platform alone decides, and its refusal costs the voucher nothing
    /// ([`PlatformWalletError::InvitationVoucherTooSmall`]).
    pub may_be_too_small: bool,
}

/// [`InvitationAmountCheck`] for a voucher of `amount_duffs` when the network runs protocol
/// version `network_version`.
///
/// Unlike [`invitation_minimum_duffs`] it looks at that version only: the voucher exists and is
/// claimed now. Errors as [`new_identity_funding_minimum`] does.
pub fn invitation_amount_check(
    network: key_wallet::Network,
    amount_duffs: u64,
    network_version: u32,
) -> Result<InvitationAmountCheck, PlatformWalletError> {
    let estimated_duffs = claim_estimate_duffs(network, network_version)?;
    Ok(InvitationAmountCheck {
        estimated_duffs,
        may_be_too_small: amount_duffs < estimated_duffs,
    })
}

impl IdentityWallet {
    /// Record the inviter-side row of a voucher that is already funded, and
    /// answer `Ok` only once it is on disk.
    ///
    /// A flush that succeeded is not trusted by itself
    /// (`WalletPersister::store_durably`): another flush of the wallet's
    /// records may have taken the record and failed for good, dropping it,
    /// and the link handed out afterwards would then be for a voucher no
    /// restart could list or reclaim. The voucher is funded by now, so a
    /// record another flush dropped, or still holds or put back, is stored
    /// once more rather than given up: the row is keyed by outpoint, so
    /// storing it again changes nothing where the first one did land, and
    /// the flush that follows writes what was put back. Only when that
    /// fails too is the failure reported, as a store or flush that failed
    /// is.
    ///
    /// A store or flush of this call's own that the backend failed is not
    /// tried again, as it never was here. There the outcome is known: a
    /// flush that failed transiently kept the record buffered for a later
    /// one to write, and any other failure is the backend refusing or
    /// dropping what it was given, which its contract says not to retry
    /// (`PlatformWalletPersistence::flush`). That outcome is this call's
    /// flush's to tell only when no other flush could have taken the
    /// record, and `store_durably` answers with its own flush's failure
    /// only then: a flush that failed while another held the record, which
    /// may drop it later with nothing left buffered, is one of the two
    /// answers stored again. Those are the ones that leave it unknown
    /// whether a record this call stored is on disk or still buffered, and
    /// the second store is what settles that.
    fn record_funded_invitation(&self, entry: InvitationEntry) -> Result<(), PlatformWalletError> {
        let mut inv_cs = InvitationChangeSet::default();
        inv_cs.invitations.insert(entry.out_point, entry);
        let record = || PlatformWalletChangeSet {
            invitations: Some(inv_cs.clone()),
            ..Default::default()
        };
        let recorded = match self.persister.store_durably(record()) {
            Err(NotDurable::Lost | NotDurable::OtherFlushUnsettled) => {
                self.persister.store_durably(record())
            }
            recorded => recorded,
        };
        recorded.map_err(|e| {
            PlatformWalletError::AssetLockTransaction(format!(
                "the invitation voucher is funded but its record could not be \
                 persisted (it would be missing from Sent invitations and \
                 unreclaimable): {e}"
            ))
        })
    }

    /// The smallest amount, in duffs, [`Self::create_invitation`] funds a voucher with: the one
    /// figure a screen shows and the create enforces. [`invitation_minimum_duffs`] at the
    /// protocol version the network proves now (one query). Needs no seed. Refused, as made
    /// before anything was dispatched, when that version cannot be proved or is one this build
    /// has no tables for.
    pub async fn invitation_minimum_duffs_now(&self) -> Result<u64, PlatformWalletError> {
        let network_version = network_protocol_version_now(&self.sdk).await?;
        invitation_minimum_duffs(self.sdk.network, network_version)
    }

    /// [`invitation_amount_check`] at the protocol version the network proves now (one query), for
    /// the amount [`Self::invitation_claim_status`] gives. Fails as
    /// [`Self::invitation_minimum_duffs_now`] does; a claim does not depend on it.
    pub async fn invitation_amount_check_now(
        &self,
        amount_duffs: u64,
    ) -> Result<InvitationAmountCheck, PlatformWalletError> {
        let network_version = network_protocol_version_now(&self.sdk).await?;
        invitation_amount_check(self.sdk.network, amount_duffs, network_version)
    }

    /// Create a DashPay invitation: fund a one-time asset-lock voucher at the
    /// DIP-13 invitation path and return a shareable `dashpay://invite` link.
    ///
    /// Before anything is funded, a voucher below [`Self::invitation_minimum_duffs_now`] is
    /// refused as [`PlatformWalletError::IdentityFundingBelowMinimum`], not sent. A wallet
    /// removed, or loaded again, while the network is asked is refused as
    /// [`PlatformWalletError::WalletRemovedBeforeSend`] before anything is funded.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_invitation<AS, CP>(
        &self,
        amount_duffs: u64,
        funding_account_index: u32,
        inviter: Option<InviterInfo>,
        expiry_unix: u32,
        created_at_secs: u32,
        asset_lock_signer: &AS,
        crypto_provider: &CP,
    ) -> Result<Invitation, PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        CP: ContactCryptoProvider + Send + Sync,
    {
        if amount_duffs > MAX_INVITATION_DUFFS {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "invitation amount {amount_duffs} exceeds the cap {MAX_INVITATION_DUFFS} duffs"
            )));
        }
        if expiry_unix == 0 {
            return Err(PlatformWalletError::InvalidIdentityData(
                "invitation expiry_unix must be set (non-zero)".to_string(),
            ));
        }

        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::INVITATION_CREATION;
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "invitation creation requires persistence capabilities {:?} \
                     (missing mask 0x{:x}): an incomplete backend could re-export \
                     the same bearer voucher key after a restart",
                missing.names(),
                missing.bits(),
            )));
        }

        let minimum_duffs = self.invitation_minimum_duffs_now().await?;
        if amount_duffs < minimum_duffs {
            return Err(PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs: amount_duffs,
                minimum_duffs,
            }
            .before_dispatch());
        }

        // The quote awaited the network: the wallet may have been removed meanwhile, or removed
        // and loaded again under its id. The funding, its broadcast and its record hold this
        // generation from here, and a generation that is gone funds nothing.
        let lifecycle = self.generation.payment_guard().await;
        if !self.is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }

        // The send runs under this permit: a second take would fail behind a teardown queued
        // during signing, leaving the signed lock for catch-up with no invitation recorded.
        let (path, out_point) = self
            .asset_locks
            .broadcast_funded_asset_lock_holding_gate(
                amount_duffs,
                funding_account_index,
                AssetLockFundingType::IdentityInvitation,
                0,
                asset_lock_signer,
                HeldLifecycleGate::new(&self.generation, &lifecycle),
            )
            .await
            .map_err(PlatformWalletError::without_held_lock)?;

        let uri = self
            .funded_invitation_uri(
                &path,
                out_point,
                amount_duffs,
                expiry_unix,
                created_at_secs,
                inviter.as_ref(),
                funding_account_index,
                crypto_provider,
            )
            .await?;

        Ok(Invitation {
            uri,
            out_point,
            amount_duffs,
            expiry_unix,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn funded_invitation_uri<CP>(
        &self,
        path: &DerivationPath,
        out_point: dashcore::OutPoint,
        amount_duffs: u64,
        expiry_unix: u32,
        created_at_secs: u32,
        inviter: Option<&InviterInfo>,
        funding_account_index: u32,
        crypto_provider: &CP,
    ) -> Result<String, PlatformWalletError>
    where
        CP: ContactCryptoProvider + Send + Sync,
    {
        // The voucher lock is broadcast and tracked from here on, so every
        // later failure goes through the funded-lock seam and is never
        // `NotSent`. It names the lock as held (the reclaim resumes it) only
        // once the invitation row is durably saved: the reclaim reads that
        // row, so without it the failure is `MaybeSent` and names none.
        let recorded = AtomicBool::new(false);
        self.asset_locks
            .with_funded_lock(Some(out_point), async {
                if let Some(funding_index) = funding_index_from_path(path) {
                    self.record_funded_invitation(InvitationEntry {
                        out_point,
                        funding_index,
                        amount_duffs,
                        expiry_unix,
                        created_at_secs,
                        has_inviter: inviter.is_some(),
                        status: InvitationStatus::Created,
                    })?;
                    recorded.store(true, Ordering::Release);
                } else {
                    tracing::warn!(
                        "invitation funding path has no u32 index tail; \
                         skipping the local invitation record"
                    );
                }

                let proof = self
                    .asset_locks
                    .wait_for_funded_asset_lock_proof(&out_point, funding_account_index)
                    .await?;

                if !matches!(proof, AssetLockProof::Instant(_)) {
                    return Err(PlatformWalletError::AssetLockTransaction(
                        "InstantSend lock did not confirm in time (a ChainLock proof was \
                         produced), so no invitation link can be made from it; the funded \
                         voucher lock stays tracked — reclaim it rather than funding a new \
                         invitation"
                            .to_string(),
                    ));
                }

                let mut voucher_key = crypto_provider.export_invitation_private_key(path).await?;

                // Build the (secret) URI, then scrub the exported scalar right away on
                // BOTH the success and the encode-error path instead of waiting for its
                // drop-time zeroize; scrubbing before propagating an encode failure
                // matters most there — on that path the key never legitimately left
                // the device, so a lingering copy is the worst kind.
                // The link carries the funding txid + islock (legacy query form), not
                // the embedded proof; the invitee refetches the tx at claim.
                let network = self.sdk.network;
                let uri_result = encode_invitation_uri(&voucher_key, network, &proof, inviter);
                voucher_key.zeroize();
                Ok(uri_result?)
            })
            .await
            .map_err(|error| match recorded.load(Ordering::Acquire) {
                true => error,
                false => error.without_held_lock(),
            })
    }

    /// The identity id this invitation WOULD create, without claiming it.
    pub async fn invitation_prospective_identity_id(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<Identifier, PlatformWalletError> {
        Ok(self
            .sdk
            .invitation_prospective_identity_id(invitation)
            .await?)
    }

    /// What an invitation is worth and whether it was already claimed.
    /// Forwards to [`dash_sdk::Sdk::invitation_claim_status`].
    pub async fn invitation_claim_status(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<InvitationClaimStatus, PlatformWalletError> {
        Ok(self.sdk.invitation_claim_status(invitation).await?)
    }

    /// [`Self::invitation_claim_status`], plus whether this wallet made the claim: `Some(true)`
    /// only when this wallet records the invitation's identity in one of its registration slots,
    /// `Some(false)` when nobody claimed it, and `None` (unknown) for any other claimed invitation.
    pub async fn invitation_claim_status_for_identity(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<(InvitationClaimStatus, Option<bool>), PlatformWalletError> {
        let status = self.invitation_claim_status(invitation).await?;
        let claimed_by_this_wallet = self.invitation_claimed_by_this_wallet(&status).await;
        Ok((status, claimed_by_this_wallet))
    }

    async fn invitation_claimed_by_this_wallet(
        &self,
        status: &InvitationClaimStatus,
    ) -> Option<bool> {
        if !status.already_claimed {
            return Some(false);
        }
        self.holds_identity(&status.prospective_identity_id)
            .await
            .then_some(true)
    }

    /// The wallet error for a refused claim. A claimed invitation is this wallet's only when the
    /// wallet records its identity in one of its registration slots ([`Self::holds_identity`]); the
    /// SDK never decides that, since no key the identity holds proves whose it is.
    async fn claim_refusal(&self, error: InvitationError) -> PlatformWalletError {
        let preflight = matches!(
            error,
            InvitationError::AlreadyClaimed {
                after_broadcast: false,
                ..
            }
        );
        let refusal = match error {
            InvitationError::AlreadyClaimed { identity_id, .. }
                if self.holds_identity(&identity_id).await =>
            {
                PlatformWalletError::InvitationClaimedByThisWallet { identity_id }
            }
            InvitationError::Sdk(error) => invitation_claim_sdk_error(error),
            error => error.into(),
        };
        let refusal = match refusal {
            PlatformWalletError::InvitationClaimedByThisWallet { .. }
                if !self.is_current_generation().await =>
            {
                PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
            }
            refusal => refusal,
        };
        if preflight {
            refusal.before_dispatch()
        } else {
            refusal
        }
    }

    async fn is_current_generation(&self) -> bool {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm).is_some()
    }

    async fn holds_identity(&self, identity_id: &Identifier) -> bool {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm).is_some_and(|(_, info)| {
            let manager = &info.identity_manager;
            manager.identity_index(identity_id).is_some()
                && manager
                    .managed_identity(identity_id)
                    .is_some_and(|managed| managed.wallet_id == Some(self.wallet_id))
        })
    }

    /// Claim a DashPay invitation: register a NEW identity for the invitee,
    /// funded by the imported voucher, then record it in this wallet.
    ///
    /// Keys that include the classical DashPay pair are refused before
    /// anything is looked up or broadcast where the network has the key
    /// exchange contract ([`PlatformWalletError::NewIdentityClassicalDashPayKeys`]).
    ///
    /// A voucher that does not pay for the identity is Platform's to refuse, as
    /// [`PlatformWalletError::InvitationVoucherTooSmall`]; the claim does not check its amount
    /// first.
    pub async fn claim_invitation<S>(
        &self,
        invitation: ParsedInvitation,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Identity, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        refuse_classical_dashpay_keys_now(&self.sdk, keys_map.values()).await?;
        let identity = match self
            .sdk
            .claim_invitation(invitation, keys_map, identity_signer, settings)
            .await
        {
            Ok(identity) => identity,
            Err(error) => return Err(self.claim_refusal(error).await),
        };

        // Best-effort local bookkeeping — Platform has already accepted the
        // registration, so a local failure must NOT propagate (mirrors
        // `register_identity_with_funding` Step 4). An identity this step
        // misses is not restored by a routine re-sync; see
        // `IdentityManager::record_new_identity`. This flow has no seed to
        // check the keys against, so a key of a type not stamped by type alone
        // (`ML_DSA_65` among them) takes no derivation breadcrumb here: a
        // post-quantum claim's `ML_DSA_65` keys sign from the copies the host
        // stored until a load by index or a discovery scan finds the identity
        // by its post-quantum master key and checks its keys against the
        // seed, which gives them their breadcrumbs.
        {
            // Only into the wallet this handle was taken for: one removed, or
            // re-created under its id, while the claim ran must not receive it.
            let mut wm = self.wallet_manager.write().await;
            match self.current_wallet_info_mut(&mut wm) {
                Ok(info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.wallet_id,
                    NewIdentityKeyOrigin::derived_at_key_id(),
                    "claim_invitation",
                    &self.persister,
                ),
                Err(_) => {
                    tracing::warn!(
                        identity_id = %identity.id(),
                        "claim_invitation: identity registered on Platform but this wallet \
                         was removed or replaced while it ran; skipping local persistence"
                    );
                }
            }
        }

        Ok(identity)
    }
}

#[cfg(test)]
mod tests;
