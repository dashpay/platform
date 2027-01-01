//! DashPay invitation create + claim flows (DIP-13 sub-feature 3').

use crate::WalletResult;
use std::collections::BTreeMap;
use std::time::Duration;
use zeroize::Zeroize;

use dashcore::OutPoint;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::version::PlatformVersion;
use key_wallet::bip32::DerivationPath;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::changeset::PersistenceCapabilities;

use dash_sdk::platform::transition::put_settings::PutSettings;

pub use dash_sdk::platform::dashpay::{
    InvitationClaimStatus, MAX_INVITATION_DUFFS, MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};
use dash_sdk::platform::dashpay::{InvitationClaimed, InvitationError};

use crate::error::{invitation_claim_sdk_error, PlatformWalletError};
use crate::wallet::asset_lock::sync::tracking::TrackedResumeMetadata;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::unfinished::LockReconciliation;
use crate::wallet::asset_lock::{HeldLifecycleGate, InvitationTerms};
use crate::wallet::identity::crypto::{encode_invitation_uri, InviterInfo, ParsedInvitation};
use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;
use crate::wallet::identity::network::key_admission::refuse_classical_dashpay_keys_now;
use crate::wallet::identity::network::new_identity_keys::network_protocol_version_now;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep, Written};

use super::*;

/// A freshly-created invitation: the shareable link plus the bookkeeping the
/// inviter tracks to reclaim an unclaimed voucher.
pub struct Invitation {
    /// The `dashpay://invite?…` link (legacy query form). **Contains the voucher
    /// key** (WIF) — treat as a secret (never log or persist it).
    pub uri: String,
    /// The funding asset lock's outpoint (the tracked lock's identity).
    pub out_point: OutPoint,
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

/// The invitation a link names, read before a claim looks anything up or sends anything: a
/// malformed link is refused before dispatch (`NotSent`), with the parser's reason.
pub fn parse_invitation_link_for_claim(uri: &str) -> WalletResult<ParsedInvitation> {
    crate::wallet::identity::crypto::parse_invitation_uri(uri)
        .map_err(|error| PlatformWalletError::from(error).before_dispatch())
}

/// An invitation's link made again by [`IdentityWallet::invitation_link`].
pub struct InvitationLink {
    /// The `dashpay://invite?…` link. **Contains the voucher key**: a secret, as
    /// [`Invitation::uri`] is.
    pub uri: String,
    /// Whether Platform proved, for this call, that the voucher is not used up, so that it can
    /// still be claimed. A claim Platform refused may have taken part of it: it then holds less
    /// than the invitation's amount. `false` when the read failed or the network does not serve
    /// it: the voucher may already have been claimed.
    pub state_checked: bool,
}

impl std::fmt::Debug for InvitationLink {
    /// Redacts the URI, which embeds the bearer voucher key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InvitationLink")
            .field("uri", &"<redacted>")
            .field("state_checked", &self.state_checked)
            .finish()
    }
}

/// Refuses a tracked lock that is no invitation voucher, or one that is used.
fn refuse_unless_voucher(out_point: &OutPoint, lock: &TrackedResumeMetadata) -> WalletResult<()> {
    if lock.funding_type != AssetLockFundingType::IdentityInvitation {
        return Err(PlatformWalletError::AssetLockFundingMismatch {
            out_point: *out_point,
            expected_funding_type: AssetLockFundingType::IdentityInvitation,
            expected_identity_index: 0,
            actual_funding_type: lock.funding_type,
            actual_identity_index: lock.identity_index,
        });
    }
    if lock.status.is_consumed() {
        return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
    }
    Ok(())
}

/// Refuses, before anything is sent, a voucher above [`MAX_INVITATION_DUFFS`]: whoever gets hold
/// of a link can take all of its voucher.
fn refuse_over_cap(amount_duffs: u64) -> WalletResult<()> {
    if amount_duffs <= MAX_INVITATION_DUFFS {
        return Ok(());
    }
    Err(PlatformWalletError::InvalidIdentityData(format!(
        "invitation amount {amount_duffs} exceeds the cap {MAX_INVITATION_DUFFS} duffs"
    ))
    .before_dispatch())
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
) -> WalletResult<u64> {
    let latest_version = PlatformVersion::latest().protocol_version;
    let mut minimum = MIN_INVITATION_DUFFS.max(claim_estimate_duffs(network, network_version)?);
    // Each estimate derives a full key set, so one version is priced once.
    if network_version != latest_version {
        minimum = minimum.max(claim_estimate_duffs(network, latest_version)?);
    }
    Ok(minimum)
}

/// The wallet's estimate, in duffs, of what a claim takes from its voucher at `version`.
fn claim_estimate_duffs(network: key_wallet::Network, version: u32) -> WalletResult<u64> {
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
) -> WalletResult<InvitationAmountCheck> {
    let estimated_duffs = claim_estimate_duffs(network, network_version)?;
    Ok(InvitationAmountCheck {
        estimated_duffs,
        may_be_too_small: amount_duffs < estimated_duffs,
    })
}

impl IdentityWallet {
    /// The smallest amount, in duffs, [`Self::create_invitation`] funds a voucher with: the one
    /// figure a screen shows and the create enforces. [`invitation_minimum_duffs`] at the
    /// protocol version the network proves now (one query). Needs no seed. Refused, as made
    /// before anything was dispatched, when that version cannot be proved or is one this build
    /// has no tables for.
    pub async fn invitation_minimum_duffs_now(&self) -> WalletResult<u64> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        invitation_minimum_duffs(self.core.sdk.network, network_version)
    }

    /// [`invitation_amount_check`] at the protocol version the network proves now (one query), for
    /// the amount [`Self::invitation_claim_status`] gives. Fails as
    /// [`Self::invitation_minimum_duffs_now`] does; a claim does not depend on it.
    pub async fn invitation_amount_check_now(
        &self,
        amount_duffs: u64,
    ) -> WalletResult<InvitationAmountCheck> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        invitation_amount_check(self.core.sdk.network, amount_duffs, network_version)
    }

    /// Create a DashPay invitation: fund a one-time asset-lock voucher at the
    /// DIP-13 invitation path and return a shareable `dashpay://invite` link.
    ///
    /// Before anything is funded, a voucher below [`Self::invitation_minimum_duffs_now`] is
    /// refused as [`PlatformWalletError::IdentityFundingBelowMinimum`], not sent. A wallet
    /// removed, or loaded again, while the network is asked is refused as
    /// [`PlatformWalletError::WalletRemovedBeforeSend`] before anything is funded.
    ///
    /// The invitation's entry is stored with its lock's row before the lock is broadcast, so an
    /// invitation that was paid for is listed, even when the call was killed: it can be reclaimed,
    /// or [`Self::invitation_link`] makes its link. What an error leaves is told by its
    /// [`PlatformWalletError::payment_delivery`]:
    /// - `NotSent`: no invitation is stored and nothing was sent;
    /// - `MaybeSent`: look for the invitation among the listed ones before creating another, as it
    ///   may be there;
    /// - `LockHeld`: it is listed, and the error names its lock.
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
    ) -> WalletResult<Invitation>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        CP: ContactCryptoProvider + Send + Sync,
    {
        refuse_over_cap(amount_duffs)?;
        if expiry_unix == 0 {
            return Err(PlatformWalletError::InvalidIdentityData(
                "invitation expiry_unix must be set (non-zero)".to_string(),
            )
            .before_dispatch());
        }

        self.refuse_unless_vouchers_are_kept()?;

        let minimum_duffs = self.invitation_minimum_duffs_now().await?;
        if amount_duffs < minimum_duffs {
            return Err(PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs: amount_duffs,
                minimum_duffs,
            }
            .before_dispatch());
        }

        // The quote awaited the network: the wallet may have been removed meanwhile, or removed
        // and loaded again under its id. The funding, its record, its broadcast and the link hold
        // this generation from here, and a generation that is gone funds nothing.
        let lifecycle = self.core.generation().payment_guard().await;
        if !self.is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.core.wallet_id,
            )));
        }

        // The build and its send run under this permit: the build's own non-waiting take would be
        // refused behind a teardown queued since the permit was taken.
        let (path, out_point) = self
            .asset_locks
            .broadcast_invitation_lock_holding_gate(
                amount_duffs,
                funding_account_index,
                InvitationTerms {
                    expiry_unix,
                    created_at_secs,
                    has_inviter: inviter.is_some(),
                },
                asset_lock_signer,
                HeldLifecycleGate::new(self.core.generation(), &lifecycle),
            )
            .await?;

        let uri = self
            .funded_invitation_uri(
                &path,
                out_point,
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

    /// Refuses, before anything is sent, to hand out a voucher key on a store that would not keep
    /// the voucher: after a restart its key index would be free again, and the next voucher would
    /// go to a key someone else already holds.
    fn refuse_unless_vouchers_are_kept(&self) -> WalletResult<()> {
        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::INVITATION_CREATION;
        if capabilities.contains(required) {
            return Ok(());
        }
        let missing = capabilities.missing(required);
        Err(PlatformWalletError::Persistence(format!(
            "an invitation requires persistence capabilities {:?} (missing mask 0x{:x}): an \
             incomplete backend could re-export the same bearer voucher key after a restart, or \
             lose the voucher",
            missing.names(),
            missing.bits(),
        ))
        .before_dispatch())
    }

    /// The link of the voucher lock [`Self::create_invitation`] has just broadcast, whose entry
    /// and row were stored before the send. Every failure from here on goes through the
    /// funded-lock seam: one that proves nothing more was sent names the lock as held, as the
    /// voucher is listed and [`Self::invitation_link`] can make its link later.
    pub(crate) async fn funded_invitation_uri<CP>(
        &self,
        path: &DerivationPath,
        out_point: OutPoint,
        inviter: Option<&InviterInfo>,
        funding_account_index: u32,
        crypto_provider: &CP,
    ) -> WalletResult<String>
    where
        CP: ContactCryptoProvider + Send + Sync,
    {
        self.asset_locks
            .with_funded_lock(Some(out_point), async {
                let proof = self
                    .asset_locks
                    .wait_for_funded_asset_lock_proof(&out_point, funding_account_index)
                    .await?;

                if !matches!(proof, AssetLockProof::Instant(_)) {
                    return Err(PlatformWalletError::AssetLockTransaction(
                        "InstantSend lock did not confirm in time (a ChainLock proof was \
                         produced), so no link was made; the voucher is funded and kept with \
                         the sent invitations: make its link from there, or reclaim it, rather \
                         than funding a new invitation"
                            .to_string(),
                    )
                    .before_dispatch());
                }

                self.encode_voucher_link(path, &proof, inviter, crypto_provider)
                    .await
            })
            .await
    }

    /// The link that hands over the voucher whose key is at `path`. The key is wiped once it is
    /// encoded, and a failure here sent nothing.
    async fn encode_voucher_link<CP>(
        &self,
        path: &DerivationPath,
        proof: &AssetLockProof,
        inviter: Option<&InviterInfo>,
        crypto_provider: &CP,
    ) -> WalletResult<String>
    where
        CP: ContactCryptoProvider + Send + Sync,
    {
        let mut voucher_key = crypto_provider
            .export_invitation_private_key(path)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let uri = encode_invitation_uri(&voucher_key, self.core.sdk.network, proof, inviter);
        voucher_key.zeroize();
        uri.map_err(|error| PlatformWalletError::from(error).before_dispatch())
    }

    /// The link of an invitation this wallet funded, made again from its voucher lock at
    /// `out_point`: the lock's row holds the proof and the way to the voucher key, so neither the
    /// link nor the key is ever stored. It is the link [`Self::create_invitation`] returned,
    /// without the inviter, whose name the wallet does not keep, and it may carry a ChainLock
    /// proof where that one carried an InstantSend lock.
    ///
    /// A lock without a proof is resumed first, which sends it if it never went out, and waits for
    /// the proof. One Platform proves used is recorded as used and gives no link. When Platform
    /// does not say, the link is made and [`InvitationLink::state_checked`] is `false`.
    ///
    /// Refused before the voucher key is read:
    /// - [`PlatformWalletError::Persistence`]: the store could not keep an invitation, so
    ///   [`Self::create_invitation`] makes none on it either; the lock was built by a lower-level
    ///   call;
    /// - [`PlatformWalletError::AssetLockNotTracked`]: the wallet never had the lock, or it was
    ///   used and the store no longer keeps it;
    /// - [`PlatformWalletError::AssetLockFundingMismatch`]: the lock funds something else;
    /// - [`PlatformWalletError::InvalidIdentityData`]: the voucher is above
    ///   [`MAX_INVITATION_DUFFS`], which only a lower-level call builds; it can be reclaimed;
    /// - [`PlatformWalletError::AssetLockAlreadyConsumed`]: the voucher was claimed or reclaimed;
    /// - [`PlatformWalletError::AssetLockNotChainLocked`]: a lock rebuilt from the chain has no
    ///   proof until its transaction is ChainLocked.
    ///
    /// The invitation's entry is not written: a host may have marked it reclaimed.
    pub async fn invitation_link<CP>(
        &self,
        out_point: &OutPoint,
        crypto_provider: &CP,
    ) -> WalletResult<InvitationLink>
    where
        CP: ContactCryptoProvider + Send + Sync,
    {
        self.refuse_unless_vouchers_are_kept()?;
        let (proof, path) = self.voucher_proof(out_point).await?;
        let state_checked = match self.reconcile_voucher(out_point).await? {
            LockReconciliation::Unconsumed => true,
            LockReconciliation::Consumed { .. } => {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point))
            }
            LockReconciliation::ReadFailed | LockReconciliation::NotServed => false,
        };
        match self
            .encode_voucher_link(&path, &proof, None, crypto_provider)
            .await
        {
            Ok(uri) => Ok(InvitationLink { uri, state_checked }),
            Err(error) => Err(self.asset_locks.resume_error(error, out_point).await),
        }
    }

    /// The proof of the voucher lock at `out_point` and the path of its key, for
    /// [`Self::invitation_link`].
    async fn voucher_proof(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        let (status, has_proof) = {
            let info = self.core.read_info().await?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            refuse_unless_voucher(out_point, &TrackedResumeMetadata::of(lock))?;
            refuse_over_cap(lock.amount)?;
            (lock.status.clone(), lock.proof.is_some())
        };
        let not_chain_locked = || PlatformWalletError::AssetLockNotChainLocked {
            message: format!(
                "the link of invitation {out_point} can be made once its funding transaction is \
                 ChainLocked"
            ),
            after_broadcast: false,
        };
        // A lock rebuilt from the chain: its InstantSend lock is not on the chain, so only a
        // ChainLock gives it a proof, and a resume would wait for one or report a broken row.
        let timeout = match status {
            AssetLockStatus::InstantSendLocked if !has_proof => return Err(not_chain_locked()),
            AssetLockStatus::RecoveredFromChain if !has_proof => Some(Duration::ZERO),
            _ => None,
        };
        self.asset_locks
            .resume_authorized_asset_lock(out_point, timeout, &|lock| {
                refuse_unless_voucher(out_point, lock)
            })
            .await
            .map_err(|error| match error.instant_lock_timeout() {
                Some(_) if timeout.is_some() => not_chain_locked(),
                _ => error,
            })
    }

    /// The identity id this invitation WOULD create, without claiming it.
    pub async fn invitation_prospective_identity_id(
        &self,
        invitation: &ParsedInvitation,
    ) -> WalletResult<Identifier> {
        Ok(self
            .core
            .sdk
            .invitation_prospective_identity_id(invitation)
            .await?)
    }

    /// What an invitation is worth and whether it was already claimed.
    /// Forwards to [`dash_sdk::Sdk::invitation_claim_status`].
    pub async fn invitation_claim_status(
        &self,
        invitation: &ParsedInvitation,
    ) -> WalletResult<InvitationClaimStatus> {
        Ok(self.core.sdk.invitation_claim_status(invitation).await?)
    }

    /// [`Self::invitation_claim_status`], plus whether this wallet made the claim: `Some(true)`
    /// only when this wallet records the invitation's identity in one of its registration slots,
    /// `Some(false)` when nobody claimed it, and `None` (unknown) for any other claimed invitation.
    pub async fn invitation_claim_status_for_identity(
        &self,
        invitation: &ParsedInvitation,
    ) -> WalletResult<(InvitationClaimStatus, Option<bool>)> {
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
                PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id))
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
        self.core.ledger().is_current().await
    }

    async fn holds_identity(&self, identity_id: &Identifier) -> bool {
        self.core.ledger().read().await.is_ok_and(|info| {
            info.identity_manager
                .holds_invitation_identity(&self.core.wallet_id, identity_id)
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
    ///
    /// A failure with nothing sent ends the hold a provisioning keeps on `identity_index`
    /// ([`Self::provision_new_identity_keys`]), so the slot can be provisioned again.
    ///
    /// # The evidence
    ///
    /// A claim is one state transition, the identity create the voucher's asset lock pays for
    /// ([`WriteStep::IdentityCreate`]). Where a submission of this call created the identity,
    /// it comes with what the wait for that submission established (the islock proof, or the
    /// ChainLock fallback).
    ///
    /// The SDK adopts a claim that landed earlier, when Platform refuses this one because the
    /// voucher is spent and a proved read finds, at the invitation's id, an identity carrying
    /// exactly the keys submitted (`InvitationClaimed::Adopted`). Nothing was waited for then,
    /// and the step carries the reason instead of a wait:
    /// - [`AbsentWait::EarlierResultAdopted`] where this call's one submission was refused
    ///   outright: an earlier call's claim created the identity;
    /// - [`AbsentWait::EffectProvedByLaterRead`] where the refusal came after a submission of
    ///   this call whose result is not known (the islock proof before the ChainLock fallback,
    ///   or a broadcast that got no answer): this call sent a claim, its wait returned no
    ///   result, and the read then found the identity.
    ///
    /// Either read shows the effect and no more: an identity with those keys is at the
    /// invitation's id. It does not show which state transition created it, so in the second
    /// case the identity may still be an earlier call's, which is what that reason says.
    pub async fn claim_invitation<S>(
        &self,
        invitation: ParsedInvitation,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Identity>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let claimed = self
            .claim_invitation_at_slot(
                invitation,
                identity_index,
                keys_map,
                identity_signer,
                settings,
            )
            .await;
        self.settle_identity_slot(identity_index, &claimed);
        claimed
    }

    /// [`Self::claim_invitation`] for an invitation link as the user pasted or opened it: the
    /// link is parsed first ([`parse_invitation_link_for_claim`]), and a malformed one is refused,
    /// with nothing looked up or sent, ending the hold a provisioning keeps on `identity_index`
    /// as every claim refused before anything was sent does. The evidence is
    /// [`Self::claim_invitation`]'s.
    pub async fn claim_invitation_link<S>(
        &self,
        uri: &str,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Identity>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let invitation = match parse_invitation_link_for_claim(uri) {
            Ok(invitation) => invitation,
            Err(error) => {
                let refused = Err(error);
                self.settle_identity_slot(identity_index, &refused);
                return refused;
            }
        };
        self.claim_invitation(
            invitation,
            identity_index,
            keys_map,
            identity_signer,
            settings,
        )
        .await
    }

    async fn claim_invitation_at_slot<S>(
        &self,
        invitation: ParsedInvitation,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Identity>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        refuse_classical_dashpay_keys_now(&self.core.sdk, keys_map.values()).await?;
        let claimed = match self
            .core
            .sdk
            .claim_invitation_with_wait_result(invitation, keys_map, identity_signer, settings)
            .await
        {
            Ok(claimed) => claimed,
            Err(error) => return Err(self.claim_refusal(error).await),
        };
        Ok(self.record_claimed_identity(identity_index, claimed).await)
    }

    /// What a claim comes to once the SDK returned `claimed`: the identity is recorded in this
    /// wallet at `identity_index`, and handed back with the evidence of its create
    /// ([`WriteStep::IdentityCreate`]): what the wait established where a submission of this
    /// call created it, and the reason there is none where the SDK adopted it from a read
    /// ([`Self::claim_invitation`] says which reason).
    pub(super) async fn record_claimed_identity(
        &self,
        identity_index: u32,
        claimed: InvitationClaimed,
    ) -> Written<Identity> {
        let step = WriteStep::IdentityCreate;
        let (identity, evidence) = match claimed {
            InvitationClaimed::Created(created) => {
                let (identity, wait) = created.split();
                (identity, WriteEvidence::waited(step, wait))
            }
            InvitationClaimed::Adopted(adopted) => {
                // The read shows an identity with the submitted keys at the invitation's id,
                // not which claim created it: this call's own, when one of its submissions may
                // have landed, is not told from an earlier call's.
                let reason = if adopted.own_submission_may_have_landed {
                    AbsentWait::EffectProvedByLaterRead
                } else {
                    AbsentWait::EarlierResultAdopted
                };
                (adopted.identity, WriteEvidence::absent(step, reason))
            }
        };

        // Best-effort local bookkeeping — Platform has already accepted the
        // registration, so a local failure must NOT propagate. An identity
        // this step misses is not restored by a routine re-sync; see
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
            match self.core.ledger().write().await {
                Ok(mut info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.core.wallet_id,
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

        Written {
            value: identity,
            evidence,
        }
    }
}

#[cfg(test)]
mod tests;
