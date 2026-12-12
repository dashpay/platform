//! Shielded tips to DashPay usernames (ordinary shielded transfers to a profile's `shieldedAddress`).
//!
//! Unresolved-tip detection reads back recipients from persisted `PendingRedrive` transfer transitions
//! using the paying account's OVK, so tip replay protection survives restarts with no extra state.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::dpns_usernames::normalize_dpns_label;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::shielded::builder::OrchardProver;
use dpp::state_transition::StateTransition;
use tokio::sync::OwnedMutexGuard;

use super::activity::compute_activity_id;
use super::activity_recorder::visible_outputs;
use super::balance::ShieldedLocalBalanceState;
use super::file_store::FileBackedShieldedStore;
use super::keys::AccountViewingKeys;
use super::operations::shielded_actions;
use super::store::ShieldedStore;
use super::tips::{is_shielded_identity_account, SHIELDED_IDENTITY_ACCOUNT_BASE};
use super::NetworkShieldedCoordinator;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::PlatformWalletError;

/// Resolved identity and raw 43-byte Orchard `shieldedAddress` returned by review and echoed on send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedTipRecipient {
    pub identity_id: Identifier,
    pub address: [u8; 43],
}

/// Account funding a shielded tip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTipSource {
    /// Identity's dedicated shielded account, proved from the seed at send time.
    Identity(Identifier),
    /// Explicit account index (ordinary account, or unoccupied identity slot).
    Account(u32),
}

/// Comparison between a freshly resolved tip recipient and the last confirmed recipient for the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShieldedTipRecipientChange {
    New,
    Unchanged,
    Changed { previous: ShieldedTipRecipient },
}

/// Review result shown to the user before confirming a shielded tip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedTipReview {
    pub recipient: ShieldedTipRecipient,
    pub change: ShieldedTipRecipientChange,
    /// True if a saved unresolved shielded transfer pays `recipient.address` or the previously confirmed address.
    pub unresolved: bool,
}

/// Exclusive in-flight admission guard for a single wallet's shielded tip sends.
#[derive(Debug)]
pub struct ShieldedTipAdmission(OwnedMutexGuard<()>);

/// Local shielded balance state of a wallet-owned identity's dedicated account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedIdentityBalance {
    /// Account slot has not been proved with the seed in this session.
    Unverified,
    /// Account slot is proved, but its ledger is not yet established.
    Unavailable { account: u32 },
    /// Spendable credits excluding pending-spend reservations.
    Available { account: u32, credits: u64 },
}

/// Timeout used by [`PlatformWallet::shielded_identity_balance_now`] before returning `ShieldedBalanceBusy`.
pub const SHIELDED_IDENTITY_BALANCE_WAIT: Duration = Duration::from_millis(100);

const CREDITS_PER_DASH: u64 = 100_000_000 * CREDITS_PER_DUFF;
const DASH_DECIMALS: usize = 11;

fn corrupt(account_index: Option<u32>, reason: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::ShieldedRecoveryCorrupted {
        account_index,
        reason: reason.into(),
    }
}

/// Parse a DASH amount (`digits` with optional `.` or `,`, trimmed) into exact non-zero credits.
/// Rejects signs, grouping, exponents, zero, `u64` overflow, and non-zero digits past 11 decimals.
pub fn parse_shielded_tip_amount(text: &str) -> Result<u64, PlatformWalletError> {
    let invalid =
        || PlatformWalletError::InvalidParameter(format!("Invalid DASH amount: {text:?}"));
    let trimmed = text.trim();
    let (whole, fraction, separated) = match trimmed.split_once(['.', ',']) {
        Some((w, f)) => (w, f, true),
        None => (trimmed, "", false),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || (separated && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
        || fraction.bytes().skip(DASH_DECIMALS).any(|b| b != b'0')
    {
        return Err(invalid());
    }
    let fraction = &fraction[..fraction.len().min(DASH_DECIMALS)];
    let frac = format!("{fraction:0<DASH_DECIMALS$}")
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let whole = if whole.is_empty() { "0" } else { whole };
    whole
        .parse::<u64>()
        .ok()
        .and_then(|w| w.checked_mul(CREDITS_PER_DASH))
        .and_then(|c| c.checked_add(frac))
        .filter(|c| *c > 0)
        .ok_or_else(invalid)
}

pub(super) fn tip_recipient_label(username: &str) -> String {
    normalize_dpns_label(username.trim())
}

pub(super) fn recipient_change(
    previous: Option<ShieldedTipRecipient>,
    current: &ShieldedTipRecipient,
) -> ShieldedTipRecipientChange {
    match previous {
        None => ShieldedTipRecipientChange::New,
        Some(prev) if prev == *current => ShieldedTipRecipientChange::Unchanged,
        Some(previous) => ShieldedTipRecipientChange::Changed { previous },
    }
}

fn confirmed_recipient(
    store: &FileBackedShieldedStore,
    wallet_id: WalletId,
    label: &str,
) -> Result<Option<ShieldedTipRecipient>, PlatformWalletError> {
    Ok(store
        .confirmed_tip_recipient(wallet_id, label)?
        .map(|(id, address)| ShieldedTipRecipient {
            identity_id: Identifier::from(id),
            address,
        }))
}

/// External recipient addresses of all unresolved `ShieldedTransfer` pending redrives for `wallet_id`.
/// Fails closed if any saved spend is unreadable, corrupt, missing keys, or has mismatched activity id.
pub(super) fn unresolved_transfer_recipients(
    store: &FileBackedShieldedStore,
    wallet_id: WalletId,
    keys: &BTreeMap<u32, AccountViewingKeys>,
) -> Result<BTreeSet<[u8; 43]>, PlatformWalletError> {
    if store.has_unloaded_note_spends(wallet_id) {
        return Err(corrupt(
            None,
            "a saved shielded spend of this wallet does not read, so whom it pays is not known",
        ));
    }
    let mut recipients = BTreeSet::new();
    for (id, record) in store.pending_redrives_for_wallet(wallet_id)? {
        let acct = id.account_index;
        let transition = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes)
            .map_err(|e| {
                corrupt(
                    Some(acct),
                    format!("a saved shielded spend does not decode: {e}"),
                )
            })?;
        if !matches!(transition, StateTransition::ShieldedTransfer(_)) {
            continue;
        }
        if record.nullifiers.is_empty() {
            return Err(corrupt(
                Some(acct),
                "a saved shielded transfer lists none of the notes it spends",
            ));
        }
        let views =
            keys.get(&acct)
                .ok_or_else(|| PlatformWalletError::ShieldedRecoveryKeysRequired {
                    account_index: acct,
                    reason: "an unresolved shielded transfer was paid from it".into(),
                })?;
        let outputs = visible_outputs(shielded_actions(&transition), views);
        let cmxs: Vec<[u8; 32]> = outputs.iter().map(|o| o.cmx).collect();
        if compute_activity_id(&cmxs) != record.activity_id {
            return Err(corrupt(
                Some(acct),
                "the outputs of an unresolved shielded transfer that its account can read are not \
                 the outputs it was saved with, so whom it pays is not known",
            ));
        }
        recipients.extend(
            outputs
                .into_iter()
                .filter_map(|o| o.sent_to)
                .map(|a| a.to_raw_address_bytes())
                .filter(|a| !views.is_own_recipient(a)),
        );
    }
    Ok(recipients)
}

pub(super) fn ensure_recipient_unchanged(
    current: &ShieldedTipRecipient,
    reviewed: &ShieldedTipRecipient,
) -> Result<(), PlatformWalletError> {
    if current != reviewed {
        return Err(PlatformWalletError::InvalidIdentityData(
            "The tip recipient changed; review and confirm the payment again".into(),
        ));
    }
    Ok(())
}

pub(super) fn ensure_expected_identity(
    expected: Option<&Identifier>,
    resolved: &Identifier,
) -> Result<(), PlatformWalletError> {
    match expected {
        Some(expected) if expected != resolved => {
            Err(PlatformWalletError::ShieldedTipRecipientMismatch {
                expected: *expected,
                resolved: *resolved,
            })
        }
        _ => Ok(()),
    }
}

/// Resolve username -> identity (checking `expected_identity` before reading profile) -> shielded address.
pub(super) async fn resolve_recipient<N, NFut, A, AFut>(
    username: &str,
    expected_identity: Option<&Identifier>,
    name: N,
    published_address: A,
) -> Result<ShieldedTipRecipient, PlatformWalletError>
where
    N: FnOnce() -> NFut,
    NFut: Future<Output = Result<Option<Identifier>, PlatformWalletError>>,
    A: FnOnce(Identifier) -> AFut,
    AFut: Future<Output = Result<Option<[u8; 43]>, PlatformWalletError>>,
{
    let identity_id = name().await?.ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!("The username '{username}' was not found"))
    })?;
    ensure_expected_identity(expected_identity, &identity_id)?;
    let address = published_address(identity_id).await?.ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "The profile of '{username}' publishes no valid shielded address"
        ))
    })?;
    Ok(ShieldedTipRecipient {
        identity_id,
        address,
    })
}

pub(super) fn pays_unresolved(
    unresolved: &BTreeSet<[u8; 43]>,
    current: &ShieldedTipRecipient,
    previous: Option<&ShieldedTipRecipient>,
) -> bool {
    unresolved.contains(&current.address)
        || previous.is_some_and(|p| unresolved.contains(&p.address))
}

impl PlatformWallet {
    /// Resolve DPNS `username` and its profile's `shieldedAddress` with proofs.
    pub async fn resolve_shielded_tip(
        &self,
        username: &str,
    ) -> Result<ShieldedTipRecipient, PlatformWalletError> {
        self.resolve_tip_recipient(username, None).await
    }

    async fn resolve_tip_recipient(
        &self,
        username: &str,
        expected_identity: Option<&Identifier>,
    ) -> Result<ShieldedTipRecipient, PlatformWalletError> {
        let username = username.trim();
        resolve_recipient(
            username,
            expected_identity,
            || async {
                self.sdk
                    .resolve_dpns_name(username)
                    .await
                    .map_err(PlatformWalletError::Sdk)
            },
            |id| async move {
                self.identity
                    .dashpay()
                    .published_shielded_address(&id)
                    .await
            },
        )
        .await
    }

    /// Resolve `username`, compare with last confirmed recipient, and check for unresolved transfers.
    /// Read-only; requires shielded accounts bound on `coordinator` with no Clear in progress or since.
    pub async fn review_shielded_tip(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        username: &str,
        expected_identity: Option<&Identifier>,
    ) -> Result<ShieldedTipReview, PlatformWalletError> {
        self.ensure_shielded_bound_on(coordinator)?;
        let recipient = self
            .resolve_tip_recipient(username, expected_identity)
            .await?;
        let keys = self.bound_shielded_keys().await?;
        // Acquire store read without operation_guard so a Clear is not blocked by a slow scan wait.
        let store = coordinator.store().read().await;
        let keys = self.bound_shielded_keys_now().unwrap_or(keys);
        let previous =
            confirmed_recipient(&store, self.wallet_id(), &tip_recipient_label(username))?;
        let unresolved = pays_unresolved(
            &unresolved_transfer_recipients(&store, self.wallet_id(), &keys)?,
            &recipient,
            previous.as_ref(),
        );
        if coordinator.clear_in_progress() {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        self.ensure_shielded_bound_on(coordinator)?;
        self.ensure_shielded_attached()?;
        Ok(ShieldedTipReview {
            change: recipient_change(previous, &recipient),
            recipient,
            unresolved,
        })
    }

    /// Send a shielded tip of `amount` credits to `username` after re-verifying `expected_recipient`,
    /// `expected_identity`, admission, source account, and absence of unresolved transfers.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_shielded_tip<P: OrchardProver>(
        &self,
        admission: ShieldedTipAdmission,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        source: ShieldedTipSource,
        username: &str,
        expected_recipient: &ShieldedTipRecipient,
        expected_identity: Option<&Identifier>,
        amount: u64,
        memo: [u8; 36],
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        let (_sending, _lifecycle, _op, _cfg, account, current) = async {
            ensure_expected_identity(expected_identity, &expected_recipient.identity_id)?;
            if !Arc::ptr_eq(
                OwnedMutexGuard::mutex(&admission.0),
                &self.shielded.tip_send_in_progress,
            ) {
                return Err(PlatformWalletError::InvalidParameter(
                    "the shielded tip admission was taken on another wallet".into(),
                ));
            }
            let lifecycle = self.core().generation_payment_guard().await;
            if !self.core().is_current_generation().await {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id(),
                )));
            }
            coordinator.ensure_network(self.sdk.network)?;
            let op = coordinator.operation_guard().await;
            let cfg = self.shielded_config_lock.lock().await;
            self.ensure_shielded_bound_on(coordinator)?;
            let account = self.tip_source_account(seed, source).await?;
            let current = self
                .resolve_tip_recipient(username, expected_identity)
                .await?;
            ensure_recipient_unchanged(&current, expected_recipient)?;
            self.ensure_tip_source_selects(seed, source, account)
                .await?;
            Ok((admission, lifecycle, op, cfg, account, current))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        self.send_resolved_shielded_tip(
            coordinator,
            seed,
            source,
            account,
            &tip_recipient_label(username),
            &current,
            amount,
            memo,
            prover,
        )
        .await
    }

    /// Execute the post-resolution half of [`Self::send_shielded_tip`] under the caller's guards:
    /// check amount/keys/self-tip/unresolved transfers, confirm recipient, and transfer once notes are claimed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_resolved_shielded_tip<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        source: ShieldedTipSource,
        account: u32,
        label: &str,
        recipient: &ShieldedTipRecipient,
        amount: u64,
        memo: [u8; 36],
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        let keyset = async {
            if amount == 0 {
                return Err(PlatformWalletError::InvalidParameter(
                    "A tip amount must be more than zero".into(),
                ));
            }
            let keyset = self.derive_spend_keyset(seed, account).await?;
            let keys = self.bound_shielded_keys().await?;
            if keys.get(&account).is_some_and(|v| v.is_own_recipient(&recipient.address)) {
                return Err(PlatformWalletError::InvalidParameter(
                    "A tip cannot pay the shielded account it is paid from; pay from another account"
                        .into(),
                ));
            }
            {
                let mut store = coordinator.store().write().await;
                let previous = confirmed_recipient(&store, self.wallet_id(), label)?;
                let unresolved = unresolved_transfer_recipients(&store, self.wallet_id(), &keys)?;
                if pays_unresolved(&unresolved, recipient, previous.as_ref()) {
                    return Err(PlatformWalletError::ShieldedTipPending);
                }
                store.confirm_tip_recipient(
                    self.wallet_id(),
                    label,
                    &(recipient.identity_id.to_buffer(), recipient.address),
                )?;
            }
            Ok(keyset)
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        self.shielded_transfer_once_claimed(
            coordinator,
            &keyset,
            account,
            &recipient.address,
            amount,
            memo,
            prover,
            None,
            || self.ensure_tip_source_selects(seed, source, account),
        )
        .await
    }

    async fn ensure_tip_source_selects(
        &self,
        seed: &[u8],
        source: ShieldedTipSource,
        account: u32,
    ) -> Result<(), PlatformWalletError> {
        if self.tip_source_account(seed, source).await? == account {
            Ok(())
        } else {
            Err(PlatformWalletError::InvalidIdentityData(
                "The paying identity's shielded account changed while the tip was prepared; send it again"
                    .into(),
            ))
        }
    }

    /// Local shielded balance state of `identity_id`'s dedicated account (unverified until prepared).
    pub async fn shielded_identity_balance(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
    ) -> Result<ShieldedIdentityBalance, PlatformWalletError> {
        self.ensure_wallet_identity(identity_id).await?;
        let Some(account) = self.prepared_shielded_identity_account(identity_id).await else {
            return Ok(ShieldedIdentityBalance::Unverified);
        };
        self.ensure_shielded_bound_on(coordinator)?;
        let established = match coordinator.local_balance_snapshot(self.wallet_id()).await? {
            ShieldedLocalBalanceState::Ready(snap) => snap
                .accounts
                .get(&account)
                .filter(|b| b.is_established())
                .map(|b| b.spendable_credits),
            ShieldedLocalBalanceState::Unbound | ShieldedLocalBalanceState::RestoreIncomplete => {
                None
            }
        };
        // Sample `clear_in_progress` before re-checking preparation so a Clear finishing between
        // checks cannot slip past both guards.
        let clearing = coordinator.clear_in_progress();
        if self.prepared_shielded_identity_account(identity_id).await != Some(account) {
            return Ok(ShieldedIdentityBalance::Unverified);
        }
        if clearing {
            return Err(PlatformWalletError::ShieldedBalanceBusy);
        }
        Ok(match established {
            Some(credits) => ShieldedIdentityBalance::Available { account, credits },
            None => ShieldedIdentityBalance::Unavailable { account },
        })
    }

    /// Bounded-wait variant of [`Self::shielded_identity_balance`] (`SHIELDED_IDENTITY_BALANCE_WAIT`).
    pub async fn shielded_identity_balance_now(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
    ) -> Result<ShieldedIdentityBalance, PlatformWalletError> {
        tokio::time::timeout(
            SHIELDED_IDENTITY_BALANCE_WAIT,
            self.shielded_identity_balance(coordinator, identity_id),
        )
        .await
        .unwrap_or(Err(PlatformWalletError::ShieldedBalanceBusy))
    }

    /// Non-blocking single-flight admission guard for sending a shielded tip from this wallet.
    pub fn admit_shielded_tip(&self) -> Result<ShieldedTipAdmission, PlatformWalletError> {
        Arc::clone(&self.shielded.tip_send_in_progress)
            .try_lock_owned()
            .map(ShieldedTipAdmission)
            .map_err(|_| PlatformWalletError::ShieldedTipPending)
    }

    /// Resolve the paying account for `source`, rejecting occupied identity slots addressed by number.
    pub(crate) async fn tip_source_account(
        &self,
        seed: &[u8],
        source: ShieldedTipSource,
    ) -> Result<u32, PlatformWalletError> {
        match source {
            ShieldedTipSource::Identity(id) => self.verified_identity_account(seed, &id).await,
            ShieldedTipSource::Account(account) if is_shielded_identity_account(account) => {
                let wm = self.wallet_manager.read().await;
                let info = wm.get_wallet_info(&self.wallet_id()).ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id()))
                })?;
                let occupant = info
                    .identity_manager
                    .wallet_identities
                    .get(&self.wallet_id())
                    .and_then(|slots| slots.get(&(account - SHIELDED_IDENTITY_ACCOUNT_BASE)));
                match occupant {
                    Some(owner) => Err(PlatformWalletError::InvalidIdentityData(format!(
                        "Account {account} is the shielded account of identity {}; send from that identity instead",
                        owner.identity.id()
                    ))),
                    None => Ok(account),
                }
            }
            ShieldedTipSource::Account(account) => Ok(account),
        }
    }

    async fn bound_shielded_keys(
        &self,
    ) -> Result<BTreeMap<u32, AccountViewingKeys>, PlatformWalletError> {
        self.shielded_keys
            .read()
            .await
            .clone()
            .ok_or(PlatformWalletError::ShieldedNotBound)
    }

    fn bound_shielded_keys_now(&self) -> Option<BTreeMap<u32, AccountViewingKeys>> {
        self.shielded_keys.try_read().ok()?.clone()
    }

    async fn ensure_wallet_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<(), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?
            .identity_manager
            .managed_identity(identity_id)
            .filter(|i| i.wallet_id == Some(self.wallet_id()))
            .map(|_| ())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }
}
