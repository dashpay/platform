//! DashPay invitation create + claim flows (DIP-13 sub-feature 3').
//!
//! - [`create_invitation`](IdentityWallet::create_invitation) (inviter): fund a
//!   one-time asset-lock voucher at the invitation derivation path, export the
//!   voucher key, and package a `dashpay://invite` link.
//! - [`claim_invitation`](IdentityWallet::claim_invitation) (invitee): register
//!   a new identity funded by the imported voucher — ordinary identity
//!   registration whose asset-lock signature uses the imported raw voucher key
//!   instead of a wallet-derived one.
//!
//! The contact-bootstrap ("and now we're contacts") is intentionally NOT done
//! here: after a successful claim the UI asks the invitee whether to establish
//! contact with the sender and, if so, calls the existing contact-request path
//! ([`send_contact_request_with_external_signer`](IdentityWallet::send_contact_request_with_external_signer)).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::Zeroize;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{AssetLockProof, Identifier};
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

use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::{encode_invitation_uri, InviterInfo, ParsedInvitation};
use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;
use crate::wallet::identity::network::key_admission::refuse_classical_dashpay_keys_now;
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

/// Extract the u32 funding index from an invitation funding path's tail.
///
/// The invitation funding address is drawn from the account's address pool, so
/// the path's tail is a NORMAL (non-hardened) 32-bit index; the gate must accept
/// it — a hardened-only requirement would drop every real invitation record,
/// since real funding tails are never hardened. A hardened tail maps to the same
/// index field and is accepted too. Returns `None` for a 256-bit index variant
/// (never a u32 funding index, and never produced for an address-pool-derived
/// path) or for an empty path; the caller then skips the local invitation record
/// rather than failing the create — the link is already valid, and reclaim
/// resumes by outpoint, so this index is display metadata, not the key source.
fn funding_index_from_path(path: &DerivationPath) -> Option<u32> {
    match path.as_ref().last().copied() {
        Some(ChildNumber::Hardened(index)) | Some(ChildNumber::Normal(index)) => Some(index.get()),
        _ => None,
    }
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

    /// Create a DashPay invitation: fund a one-time asset-lock voucher at the
    /// DIP-13 invitation path and return a shareable `dashpay://invite` link.
    ///
    /// `asset_lock_signer` funds + signs the asset lock (the funding-input P2PKH
    /// signatures and the credit-output pubkey); `crypto_provider` exports the
    /// one-time voucher **private** key at the funding path (path-gated to the
    /// invitation sub-feature — see
    /// [`ContactCryptoProvider::export_invitation_private_key`]). In the FFI both
    /// are the same Keychain-resolver-backed signer.
    ///
    /// `expiry_unix` is an advisory bound; the caller (FFI) is responsible for
    /// clamping it to `now + MAX_INVITATION_TTL`. `inviter` is `Some` only when
    /// the inviter opted in to the contact-bootstrap ("send a request back").
    ///
    /// The proof is kept as an **InstantSend** proof (owner decision) — fast, and
    /// the embedded tx + islock make the link self-contained; staleness is
    /// bounded by the short advisory expiry, not a CL upgrade.
    ///
    /// Requires every bit in [`PersistenceCapabilities::INVITATION_CREATION`]:
    /// atomic changesets, invitation writes, account-address-pool writes, and
    /// wallet restore. The exported voucher key is derived from the persisted
    /// funding index, so a backend missing any one of those contracts could
    /// re-export the same bearer key after a restart. An incomplete backend is
    /// refused before any funds move.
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
        if amount_duffs < MIN_INVITATION_DUFFS {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "invitation amount {amount_duffs} is below the minimum {MIN_INVITATION_DUFFS} \
                 duffs; a smaller voucher cannot fund identity registration, so the invitation \
                 could be neither claimed nor reclaimed"
            )));
        }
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

        // Require the complete invitation persistence contract. A generic
        // atomic/durable assertion is insufficient: the backend might commit
        // other changesets while silently dropping invitation rows or funding
        // address-pool indices, or it might be unable to restore those indices.
        // Checked before any funds move.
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

        // Build + broadcast the voucher asset lock at the invitation funding
        // account (the builder auto-selects the next unused funding index and
        // returns its derivation path). The DASH backing it is POOLED across
        // `ASSET_LOCK_FUNDING_SOURCES` — the BIP44 and BIP32 accounts at
        // `funding_account_index` plus every DashPay contact-receiving account
        // — so an invitation can be funded from a balance spread across
        // accounts, with no sweep-then-lock hop.
        // `identity_index` is unused for the
        // `IdentityInvitation` funding type. Only the broadcast half runs here —
        // the proof wait is deferred until AFTER the invitation record below is
        // durably persisted, so an interruption during the (potentially long)
        // proof wait cannot orphan the funded lock from the reclaim UI.
        // No invitation row exists yet, so a failure here names no voucher
        // lock as held: the reclaim needs that row.
        let (path, out_point) = self
            .asset_locks
            .broadcast_funded_asset_lock(
                amount_duffs,
                funding_account_index,
                AssetLockFundingType::IdentityInvitation,
                0,
                asset_lock_signer,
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

    /// The part of [`Self::create_invitation`] that follows the voucher
    /// lock's broadcast: record the invitation, wait for the lock's proof,
    /// and encode the link. The lock at `out_point` is tracked from here on.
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
                // Persist the inviter-side invitation record NOW — immediately after the
                // broadcast succeeds, BEFORE every later fallible or slow step (the proof
                // wait, the InstantSend check, the voucher-key export, the URI encode).
                // The broadcast has already spent the DASH into the OP_RETURN, so any
                // voucher that fails a later step is still a *funded, reclaimable* lock;
                // recording it first is what keeps it visible in the "Sent
                // invitations"/reclaim UI. A ChainLock-confirmed voucher is rejected
                // further below as a usable *link* (the invitee needs an InstantSend
                // proof), but it remains a funded, reclaimable lock and is already
                // recorded here rather than orphaned. The store + flush are REQUIRED,
                // not best-effort: a funded voucher we cannot durably record is a hard
                // failure to surface, not a silent success. No secret is stored — only
                // the funding index (display metadata; reclaim resumes by outpoint). If
                // the funding path carries no u32 index tail (a structural can't-happen
                // for the invitation account), warn-skip: an untrackable row can't be
                // reclaimed either way.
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

                // Wait for the funding proof. The row above is already durable, so a
                // termination or failure inside this wait leaves a reclaimable, visible
                // invitation rather than an orphaned lock.
                let proof = self
                    .asset_locks
                    .wait_for_funded_asset_lock_proof(&out_point, funding_account_index)
                    .await?;

                // The invitee's `validate_claimable` accepts only an InstantSend proof.
                // The proof wait falls back to a ChainLock proof if the IS lock doesn't
                // propagate within its 300s preference window — reject emitting a link
                // the invitee would silently reject (a dead voucher: funds locked, no
                // signal). The funding lock was recorded before the wait, so it stays
                // tracked and reclaimable from Sent invitations: the way on is the
                // reclaim, not a second funded invitation.
                if !matches!(proof, AssetLockProof::Instant(_)) {
                    return Err(PlatformWalletError::AssetLockTransaction(
                        "InstantSend lock did not confirm in time (a ChainLock proof was \
                         produced), so no invitation link can be made from it; the funded \
                         voucher lock stays tracked — reclaim it rather than funding a new \
                         invitation"
                            .to_string(),
                    ));
                }

                // Export the one-time voucher private key at the funding path. This is
                // the one deliberate raw-key export (the whole point of an invitation);
                // it is path-gated to the invitation sub-feature inside the provider.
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
    /// Forwards to [`dash_sdk::Sdk::invitation_prospective_identity_id`]; see
    /// there for the one-way caveat (an identity at the id proves a claim, its
    /// absence does not prove the voucher is unspent).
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

    /// [`Self::invitation_claim_status`], plus whether this wallet made the
    /// claim: `Some(true)` only when this wallet records the invitation's
    /// identity in one of its registration slots, `Some(false)` when nobody
    /// claimed it, and `None` (unknown) for any other claimed invitation. No
    /// key the identity holds decides it: a key it shares with this wallet
    /// (a delegated application key, say) does not show that this wallet
    /// controls its master. An earlier claim of this wallet whose result was
    /// lost before it was recorded reads as unknown until the wallet records
    /// the identity (a rescan finds it).
    pub async fn invitation_claim_status_for_identity(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<(InvitationClaimStatus, Option<bool>), PlatformWalletError> {
        let status = self.invitation_claim_status(invitation).await?;
        let claimed_by_this_wallet = self.invitation_claimed_by_this_wallet(&status).await;
        Ok((status, claimed_by_this_wallet))
    }

    /// The decision behind [`Self::invitation_claim_status_for_identity`].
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

    /// The wallet error for a refused claim. A claimed invitation is this
    /// wallet's only when the wallet records its identity in one of its
    /// registration slots ([`Self::holds_identity`]); the SDK never decides
    /// that, since no key the identity holds proves whose it is.
    ///
    /// "This wallet's claim" sends the host to load that identity through
    /// this handle, so it is reported only while the handle's wallet is
    /// still the one the manager holds: one removed, or re-created under its
    /// id, while the claim ran is reported as not found instead.
    ///
    /// A claimed invitation the SDK's preflight found (nothing signed or
    /// sent) is `NotSent` whichever of these it becomes; one found after
    /// Platform refused the submitted claim keeps its own class.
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

    /// This handle's wallet is still the one the manager holds under its id.
    async fn is_current_generation(&self) -> bool {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm).is_some()
    }

    /// This wallet holds `identity_id` in one of its registration slots. An
    /// identity it only observed (looked up by name, say) is not its own,
    /// even when stored under this wallet's id. A wallet re-created under
    /// this handle's id since it was taken is not this wallet: its
    /// identities say nothing about this handle's claims.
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
    /// The claim itself — refetching the funding transaction, rebuilding the
    /// asset-lock proof, the lookups that keep a claim Platform would refuse
    /// and charge for from being broadcast, the IS → ChainLock fallback (a
    /// stale islock, a claim too large with the IS proof, or a funding
    /// transaction over the input cap) and adopting an earlier claim that a
    /// lagging node let through — is
    /// [`dash_sdk::Sdk::claim_invitation`]. This adds the identity and its
    /// keys to the wallet's identity manager at `identity_index`.
    ///
    /// An invitation whose identity this wallet already records (at any
    /// index) is reported as
    /// [`PlatformWalletError::InvitationClaimedByThisWallet`]: the host loads
    /// that identity the way it loads any of its own (with its names). Any
    /// other claimed invitation is
    /// [`PlatformWalletError::InvitationAlreadyClaimed`], whoever made the
    /// claim: no key the identity holds shows it is this wallet's.
    ///
    /// Keys that include the classical DashPay pair are refused before
    /// anything is looked up or broadcast where the network has the key
    /// exchange contract, as every create of the wallet refuses them there
    /// ([`PlatformWalletError::NewIdentityClassicalDashPayKeys`]).
    ///
    /// The contact-bootstrap is a separate step: on success the UI asks the
    /// invitee whether to establish contact with the sender and, if so, calls
    /// the existing contact-request path.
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
