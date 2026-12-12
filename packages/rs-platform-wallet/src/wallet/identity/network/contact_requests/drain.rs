//! Signer-backed queue draining (`PendingContactCrypto` and DIP-15 `AutoAccept`)
//! and auto-accept QR generation.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Instant;

use dash_sdk::platform::dashpay::recipient_key_purpose_is_valid;
use dash_sdk::platform::Fetch;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, KeyDerivationType};

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    PendingContactCrypto, PendingContactCryptoKey, PendingContactCryptoOp, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::util::now_secs;
use crate::wallet::identity::crypto::auto_accept::{
    auto_accept_derivation_path, auto_accept_proof_expiry, encode_auto_accept_key_blob,
    encode_dashpay_contact_uri, verify_auto_accept_proof_with_pubkey, AUTO_ACCEPT_TTL_SECS,
};
use crate::wallet::identity::crypto::provider::ContactCryptoProvider;
use crate::wallet::identity::crypto::validation::{
    validate_recipient_key, validate_sender_key, ContactRequestValidation,
};
use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
use crate::wallet::identity::network::{DashPayView, IdentityWallet};

/// Value-aware queue retain: removes only live entries still equal to the
/// drained snapshot so a mid-drain rotation upsert survives to the next drain.
pub(super) fn retain_drained_by_snapshot(
    queue: &mut Vec<PendingContactCrypto>,
    drained: &[PendingContactCrypto],
) -> Vec<PendingContactCryptoKey> {
    let mut removed = Vec::new();
    queue.retain(|e| {
        let stale_match = drained.contains(e);
        if stale_match {
            removed.push(e.key());
        }
        !stale_match
    });
    removed
}

/// Await `future`, giving up once `deadline` passes (`None` is unbounded).
pub(super) async fn bounded<F: Future>(deadline: Option<Instant>, future: F) -> Option<F::Output> {
    let Some(deadline) = deadline else {
        return Some(future.await);
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return None;
    }
    tokio::time::timeout(remaining, future).await.ok()
}

/// Whether `deadline` has passed. Checked between drain items so commits never
/// stop mid-entry.
pub(crate) fn budget_spent(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

/// Count deferred account-build ops (excludes `ContactInfoDecrypt`).
pub(super) fn count_account_build_ops(queue: &[PendingContactCrypto]) -> usize {
    queue
        .iter()
        .filter(|e| {
            matches!(
                e.op,
                PendingContactCryptoOp::RegisterReceiving
                    | PendingContactCryptoOp::RegisterExternal { .. }
                    | PendingContactCryptoOp::AutoAccept
            )
        })
        .count()
}

/// Shared between-entries budget-aware drain loop: stops before starting a new
/// entry when `deadline` has passed, and invokes `step` per entry (which commits
/// and flushes its own dequeue immediately).
async fn drain_queue_until<'a, T, S, F, Fut>(
    entries: &'a [T],
    deadline: Option<Instant>,
    label: &str,
    mut state: S,
    mut step: F,
) -> S
where
    F: FnMut(S, &'a T) -> Fut,
    Fut: Future<Output = (S, bool)>,
{
    let mut processed = 0usize;
    for entry in entries {
        if budget_spent(deadline) {
            tracing::info!(
                processed,
                total = entries.len(),
                "{label}: budget spent; leaving the rest queued"
            );
            break;
        }
        let (next_state, done) = step(state, entry).await;
        state = next_state;
        if done {
            processed += 1;
        }
    }
    state
}

/// Outcome of processing one `AutoAccept` entry.
enum AutoAcceptStep {
    /// Accepted: dequeue entry and increment accepted counter.
    Accepted,
    /// Permanent failure: dequeue entry, optionally marking the bad proof.
    Permanent {
        verify_failed: Option<(Identifier, Identifier, Vec<u8>)>,
    },
    /// Transient failure or budget spent: leave queued.
    LeaveQueued,
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Number of deferred account-build contact-crypto ops queued for this wallet.
    pub async fn pending_contact_crypto_count(&self) -> usize {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| {
                info.identity_manager
                    .managed_identities()
                    .map(|m| count_account_build_ops(&m.dashpay().pending_contact_crypto))
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Total number of queued contact-crypto entries (including `ContactInfoDecrypt`).
    pub async fn drainable_contact_crypto_count(&self) -> usize {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| {
                info.identity_manager
                    .managed_identities()
                    .map(|m| m.dashpay().pending_contact_crypto.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    async fn snapshot_pending_crypto(
        &self,
        filter: impl Fn(&PendingContactCrypto) -> bool,
    ) -> Vec<PendingContactCrypto> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| {
                info.identity_manager
                    .managed_identities()
                    .flat_map(|m| m.dashpay().pending_contact_crypto.iter())
                    .filter(|e| filter(e))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Drain the persisted deferred-crypto queue using `provider`, stopping once
    /// `deadline` passes (`None` is unbounded). Returns completed entry count.
    pub(crate) async fn drain_pending_contact_crypto_until<P: ContactCryptoProvider + Sync>(
        &self,
        provider: &P,
        deadline: Option<Instant>,
    ) -> usize {
        let entries = self.snapshot_pending_crypto(|_| true).await;
        if entries.is_empty() {
            return 0;
        }

        if tracing::enabled!(tracing::Level::INFO) {
            self.log_drain_key_inventory(&entries).await;
        }

        let (policy_blocked, drained_total) = drain_queue_until(
            &entries,
            deadline,
            "drain",
            (BTreeMap::<String, usize>::new(), 0usize),
            |(mut policy_blocked, mut drained_total), entry| async move {
                let clear = match &entry.op {
                    PendingContactCryptoOp::RegisterReceiving => {
                        self.handle_register_receiving(entry, provider, deadline)
                            .await
                    }
                    PendingContactCryptoOp::RegisterExternal {
                        encrypted_public_key,
                        our_decryption_key_index,
                        contact_encryption_key_index,
                    } => {
                        self.handle_register_external(
                            entry,
                            encrypted_public_key,
                            *our_decryption_key_index,
                            *contact_encryption_key_index,
                            provider,
                            deadline,
                            &mut policy_blocked,
                        )
                        .await
                    }
                    PendingContactCryptoOp::ContactInfoDecrypt => {
                        self.handle_decrypt_contact_info(entry, provider, deadline)
                            .await
                    }
                    PendingContactCryptoOp::AutoAccept => false,
                };
                if clear {
                    drained_total += self.flush_drained_contact_crypto(entry).await;
                }
                ((policy_blocked, drained_total), clear)
            },
        )
        .await;

        if !policy_blocked.is_empty() {
            let blocked: usize = policy_blocked.values().sum();
            tracing::warn!(
                entries = blocked,
                reasons = ?policy_blocked,
                "drain: contact requests left queued by the key-purpose policy \
                 (not marking broken; they retry when the policy changes)"
            );
        }
        tracing::info!(
            entries = entries.len(),
            drained = drained_total,
            still_queued = entries.len().saturating_sub(drained_total),
            "drain: pass complete"
        );
        drained_total
    }

    async fn log_drain_key_inventory(&self, entries: &[PendingContactCrypto]) {
        let owners: BTreeSet<Identifier> = entries
            .iter()
            .filter(|e| matches!(e.op, PendingContactCryptoOp::RegisterExternal { .. }))
            .map(|e| e.owner_identity_id)
            .collect();
        if owners.is_empty() {
            return;
        }
        let wm = self.wallet_manager.read().await;
        let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
            return;
        };
        for owner in owners {
            let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                continue;
            };
            let keys: Vec<String> = managed
                .identity
                .public_keys()
                .iter()
                .map(|(id, k)| {
                    let disabled = if k.disabled_at().is_some() {
                        "/DISABLED"
                    } else {
                        ""
                    };
                    format!("{id}:{:?}/{:?}{disabled}", k.purpose(), k.key_type())
                })
                .collect();
            tracing::info!(
                owner = %owner,
                identity_index = ?managed.identity_index,
                keys = %keys.join(" "),
                "drain: our identity key inventory (id:purpose/type)"
            );
        }
    }

    async fn handle_register_receiving<P: ContactCryptoProvider + Sync>(
        &self,
        entry: &PendingContactCrypto,
        provider: &P,
        deadline: Option<Instant>,
    ) -> bool {
        let account_type = AccountType::DashpayReceivingFunds {
            index: ChildIndex::ZERO,
            user_identity_id: entry.owner_identity_id.to_buffer(),
            friend_identity_id: entry.contact_id.to_buffer(),
        };
        let path = account_type.derivation_path(self.sdk.network);
        let Some(xpub) = bounded(deadline, provider.receiving_xpub(&path)).await else {
            tracing::info!(
                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                "drain: budget spent deriving the receiving xpub; leaving queued"
            );
            return false;
        };
        match xpub {
            Ok(xpub) => match self
                .register_contact_account(&entry.owner_identity_id, &entry.contact_id, 0, xpub)
                .await
            {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        owner = %entry.owner_identity_id, contact = %entry.contact_id,
                        error = %e, "drain: register receiving account failed; leaving queued"
                    );
                    false
                }
            },
            Err(e) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e, "drain: receiving-xpub provider failed; leaving queued"
                );
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_register_external<P: ContactCryptoProvider + Sync>(
        &self,
        entry: &PendingContactCrypto,
        encrypted_public_key: &[u8],
        our_decryption_key_index: u32,
        contact_encryption_key_index: u32,
        provider: &P,
        deadline: Option<Instant>,
        policy_blocked: &mut BTreeMap<String, usize>,
    ) -> bool {
        let (identity_index, our_identity) = {
            let wm = self.wallet_manager.read().await;
            let Some(managed) = wm.get_wallet_info(&self.wallet_id).and_then(|info| {
                info.identity_manager
                    .managed_identity(&entry.owner_identity_id)
            }) else {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    "drain: our identity vanished mid-drain; leaving queued"
                );
                return false;
            };
            (managed.identity_index, managed.identity.clone())
        };
        let Some(identity_index) = identity_index else {
            tracing::warn!(
                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                "drain: owner not wallet-owned; leaving queued"
            );
            return false;
        };

        let path = match IdentityWallet::<B>::identity_auth_derivation_path(
            self.sdk.network,
            KeyDerivationType::ECDSA,
            identity_index,
            our_decryption_key_index,
        ) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e, "drain: ECDH path build failed; leaving queued"
                );
                return false;
            }
        };

        let recipient_widened = our_identity
            .get_public_key_by_id(our_decryption_key_index)
            .is_some_and(|k| !recipient_key_purpose_is_valid(k.purpose()));
        let recipient_validation = validate_recipient_key(&our_identity, our_decryption_key_index);
        if !recipient_validation.is_valid {
            return self
                .apply_drain_validation_failure(entry, recipient_validation, policy_blocked)
                .await;
        }

        let Some(fetched) = bounded(deadline, Identity::fetch(&self.sdk, entry.contact_id)).await
        else {
            tracing::info!(
                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                "drain: budget spent fetching the contact identity; leaving queued"
            );
            return false;
        };
        let contact_identity = match fetched {
            Ok(Some(id)) => id,
            Ok(None) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    "drain: contact identity not on Platform; leaving queued"
                );
                return false;
            }
            Err(e) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e, "drain: contact fetch failed; leaving queued"
                );
                return false;
            }
        };

        let accepted_by_legacy_widening = recipient_widened
            || contact_identity
                .get_public_key_by_id(contact_encryption_key_index)
                .is_some_and(|k| k.purpose() != Purpose::ENCRYPTION);

        let sender_validation =
            validate_sender_key(&contact_identity, contact_encryption_key_index);
        if !sender_validation.is_valid {
            return self
                .apply_drain_validation_failure(entry, sender_validation, policy_blocked)
                .await;
        }

        let peer = match contact_identity
            .public_keys()
            .get(&contact_encryption_key_index)
        {
            Some(k) => match secp256k1::PublicKey::from_slice(k.data().as_slice()) {
                Ok(pk) => pk,
                Err(e) => {
                    tracing::warn!(
                        owner = %entry.owner_identity_id, contact = %entry.contact_id,
                        error = %e,
                        "drain: contact encryption key invalid; marking channel broken"
                    );
                    self.mark_contact_channel_broken(&entry.owner_identity_id, &entry.contact_id)
                        .await;
                    return true;
                }
            },
            None => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    key_index = contact_encryption_key_index,
                    "drain: contact has no key at the referenced index yet; leaving queued"
                );
                return false;
            }
        };

        let our_key = our_identity.get_public_key_by_id(our_decryption_key_index);
        let their_key = contact_identity.get_public_key_by_id(contact_encryption_key_index);
        tracing::info!(
            owner = %entry.owner_identity_id,
            contact = %entry.contact_id,
            identity_index,
            our_key_id = our_decryption_key_index,
            our_key_purpose = ?our_key.map(|k| k.purpose()),
            our_key_type = ?our_key.map(|k| k.key_type()),
            their_key_id = contact_encryption_key_index,
            their_key_purpose = ?their_key.map(|k| k.purpose()),
            their_key_type = ?their_key.map(|k| k.key_type()),
            ciphertext_len = encrypted_public_key.len(),
            legacy_widened = accepted_by_legacy_widening,
            ecdh_path = %path,
            "drain: building external account"
        );

        let Some(shared) = bounded(deadline, provider.ecdh_shared_secret(&path, &peer)).await
        else {
            tracing::info!(
                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                "drain: budget spent on ECDH; leaving queued"
            );
            return false;
        };
        let shared = match shared {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e, "drain: ECDH provider failed; leaving queued"
                );
                return false;
            }
        };

        match self
            .register_external_contact_account(
                &entry.owner_identity_id,
                &contact_identity,
                encrypted_public_key,
                shared.clone(),
            )
            .await
        {
            Ok(registration) => {
                if registration == ExternalAccountRegistration::Built {
                    self.note_external_account_registered(
                        &entry.owner_identity_id,
                        &entry.contact_id,
                        encrypted_public_key,
                    )
                    .await;
                    self.store_contact_shielded_address(
                        &entry.owner_identity_id,
                        &entry.contact_id,
                        encrypted_public_key,
                        &shared,
                    )
                    .await;
                }
                self.store_contact_account_label(
                    &entry.owner_identity_id,
                    &entry.contact_id,
                    &shared,
                )
                .await;
                true
            }
            Err(e) if e.is_permanent() && accepted_by_legacy_widening => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e.into_inner(),
                    "drain: legacy-cohort external register failed; leaving queued"
                );
                false
            }
            Err(e) if e.is_permanent() => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e.into_inner(),
                    "drain: external register permanent fault; marking channel broken"
                );
                self.mark_contact_channel_broken(&entry.owner_identity_id, &entry.contact_id)
                    .await;
                true
            }
            Err(e) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                    error = %e.into_inner(),
                    "drain: external register transient/unavailable; leaving queued"
                );
                false
            }
        }
    }

    async fn handle_decrypt_contact_info<P: ContactCryptoProvider + Sync>(
        &self,
        entry: &PendingContactCrypto,
        provider: &P,
        deadline: Option<Instant>,
    ) -> bool {
        let Some(decrypted) = bounded(
            deadline,
            self.drain_contact_info_decrypt(&entry.owner_identity_id, provider),
        )
        .await
        else {
            tracing::info!(
                owner = %entry.owner_identity_id,
                "drain: budget spent decrypting contactInfo; leaving queued"
            );
            return false;
        };
        match decrypted {
            Ok(applied) => {
                tracing::debug!(
                    owner = %entry.owner_identity_id, applied,
                    "drain: contactInfo decrypted + applied"
                );
                true
            }
            Err(e) => {
                tracing::warn!(
                    owner = %entry.owner_identity_id, error = %e,
                    "drain: contactInfo decrypt failed; leaving queued"
                );
                false
            }
        }
    }

    async fn apply_drain_validation_failure(
        &self,
        entry: &PendingContactCrypto,
        validation: ContactRequestValidation,
        policy_blocked: &mut BTreeMap<String, usize>,
    ) -> bool {
        if !validation.is_permanent() {
            tracing::debug!(
                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                errors = ?validation.errors,
                "drain: contact request key-purpose mismatch; leaving queued"
            );
            for reason in validation.errors {
                *policy_blocked.entry(reason).or_default() += 1;
            }
            return false;
        }
        tracing::warn!(
            owner = %entry.owner_identity_id, contact = %entry.contact_id,
            errors = ?validation.errors,
            "drain: contact request failed key-index validation; marking channel broken"
        );
        self.mark_contact_channel_broken(&entry.owner_identity_id, &entry.contact_id)
            .await;
        true
    }

    async fn flush_drained_contact_crypto(&self, snapshot: &PendingContactCrypto) -> usize {
        let removed: Vec<PendingContactCryptoKey> = {
            let mut wm = self.wallet_manager.write().await;
            wm.get_wallet_info_mut(&self.wallet_id)
                .and_then(|info| {
                    info.identity_manager
                        .managed_identity_mut(&snapshot.owner_identity_id)
                })
                .map(|managed| {
                    retain_drained_by_snapshot(
                        managed.dashpay_pending_contact_crypto_mut(),
                        std::slice::from_ref(snapshot),
                    )
                })
                .unwrap_or_default()
        };
        if removed.is_empty() {
            return 0;
        }
        let count = removed.len();
        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_cleared: removed,
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                error = %e,
                "drain: failed to persist cleared queue entries (in-memory already updated)"
            );
        }
        count
    }

    /// Drain queued DIP-15 `AutoAccept` ops, verifying proofs locally before
    /// sending any reciprocal request, stopping between entries on `deadline`.
    pub(crate) async fn drain_auto_accepts_until<S, P>(
        &self,
        signer: &S,
        provider: &P,
        deadline: Option<Instant>,
    ) -> usize
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: ContactCryptoProvider + Sync,
    {
        let entries = self
            .snapshot_pending_crypto(|e| matches!(e.op, PendingContactCryptoOp::AutoAccept))
            .await;
        if entries.is_empty() {
            return 0;
        }

        let now = now_secs();
        let accepted = drain_queue_until(
            &entries,
            deadline,
            "auto-accept",
            0usize,
            |mut accepted, entry| async move {
                let done = match self
                    .handle_auto_accept(entry, signer, provider, now, deadline)
                    .await
                {
                    AutoAcceptStep::Accepted => {
                        accepted += 1;
                        self.flush_cleared_auto_accept(entry.key(), None).await;
                        true
                    }
                    AutoAcceptStep::Permanent { verify_failed } => {
                        self.flush_cleared_auto_accept(entry.key(), verify_failed)
                            .await;
                        true
                    }
                    AutoAcceptStep::LeaveQueued => false,
                };
                (accepted, done)
            },
        )
        .await;

        accepted
    }

    async fn handle_auto_accept<S, P>(
        &self,
        entry: &PendingContactCrypto,
        signer: &S,
        provider: &P,
        now: u64,
        deadline: Option<Instant>,
    ) -> AutoAcceptStep
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: ContactCryptoProvider + Sync,
    {
        let owner = entry.owner_identity_id;
        let sender = entry.contact_id;

        let request = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(&owner))
                .and_then(|mi| {
                    mi.dashpay()
                        .incoming_contact_requests()
                        .get(&sender)
                        .cloned()
                })
        };
        let Some(request) = request else {
            return AutoAcceptStep::Permanent {
                verify_failed: None,
            };
        };
        let Some(proof) = request.auto_accept_proof.as_deref() else {
            return AutoAcceptStep::Permanent {
                verify_failed: None,
            };
        };

        let failed = || AutoAcceptStep::Permanent {
            verify_failed: Some((owner, sender, proof.to_vec())),
        };
        let Some(expiry) = auto_accept_proof_expiry(proof) else {
            return failed();
        };
        if now > expiry as u64 {
            tracing::info!(
                owner = %owner, sender = %sender, expiry,
                "auto-accept: proof expired; clearing (request stays manually acceptable)"
            );
            return failed();
        }
        let path = match auto_accept_derivation_path(self.sdk.network, expiry) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(owner = %owner, sender = %sender, error = %e,
                    "auto-accept: bad expiry index; clearing");
                return failed();
            }
        };
        let Some(derived) = bounded(deadline, provider.receiving_xpub(&path)).await else {
            tracing::info!(owner = %owner, sender = %sender,
                "auto-accept: budget spent deriving our proof key; leaving queued");
            return AutoAcceptStep::LeaveQueued;
        };
        let pubkey = match derived {
            Ok(xpub) => xpub.public_key,
            Err(e) => {
                tracing::warn!(owner = %owner, sender = %sender, error = %e,
                    "auto-accept: provider unavailable; leaving queued");
                return AutoAcceptStep::LeaveQueued;
            }
        };
        if !verify_auto_accept_proof_with_pubkey(
            &pubkey,
            proof,
            &request.sender_id,
            &owner,
            request.account_reference,
        ) {
            tracing::warn!(owner = %owner, sender = %sender,
                "auto-accept: proof did not verify; clearing");
            return failed();
        }

        match self
            .accept_contact_request_with_external_signer(&request, signer, provider)
            .await
        {
            Ok(_) => {
                tracing::info!(owner = %owner, sender = %sender,
                    "auto-accept: proof verified; contact auto-accepted");
                AutoAcceptStep::Accepted
            }
            Err(e) => {
                tracing::warn!(owner = %owner, sender = %sender, error = %e,
                    "auto-accept: reciprocal send failed; leaving queued");
                AutoAcceptStep::LeaveQueued
            }
        }
    }

    async fn flush_cleared_auto_accept(
        &self,
        key: PendingContactCryptoKey,
        verify_failed: Option<(Identifier, Identifier, Vec<u8>)>,
    ) {
        {
            let mut wm = self.wallet_manager.write().await;
            if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
                if let Some(managed) = info
                    .identity_manager
                    .managed_identity_mut(&key.owner_identity_id)
                {
                    managed
                        .dashpay_pending_contact_crypto_mut()
                        .retain(|e| e.key() != key);
                }
                if let Some((owner, sender, proof)) = verify_failed {
                    if let Some(managed) = info.identity_manager.managed_identity_mut(&owner) {
                        managed.mark_auto_accept_verify_failed(&sender, &proof);
                    }
                }
            }
        }
        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_cleared: vec![key],
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                error = %e,
                "auto-accept: failed to persist cleared entries (in-memory already updated)"
            );
        }
    }

    /// Build a DIP-15 auto-accept QR URI (`dash:?du=<username>&dapk=<key_blob>`).
    pub async fn build_auto_accept_qr<P: ContactCryptoProvider + Sync>(
        &self,
        owner_identity_id: &Identifier,
        username: &str,
        provider: &P,
    ) -> Result<String, PlatformWalletError> {
        let resolved_name;
        let username = if username.is_empty() {
            let names = self
                .sdk
                .get_dpns_usernames_by_identity(*owner_identity_id, None)
                .await
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "auto-accept QR: failed to resolve a DPNS name on-chain for \
                         {owner_identity_id}: {e}"
                    ))
                })?;
            resolved_name = names.into_iter().map(|n| n.label).min().ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "auto-accept QR requires a DPNS username; none is registered for this identity"
                        .to_string(),
                )
            })?;
            resolved_name.as_str()
        } else {
            username
        };
        let expiry = (now_secs() as u32).saturating_add(AUTO_ACCEPT_TTL_SECS);
        let path = auto_accept_derivation_path(self.sdk.network, expiry)?;
        let secret_key = provider.export_auto_accept_private_key(&path).await?;
        let blob = encode_auto_accept_key_blob(&secret_key, expiry);
        Ok(encode_dashpay_contact_uri(username, &blob))
    }
}
