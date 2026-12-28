//! Shielded tips to a DashPay username: an ordinary shielded transfer to the
//! shielded address the name's profile publishes.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::OwnedMutexGuard;
use tracing::warn;

use dash_sdk::platform::dpns_usernames::normalize_dpns_label;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::shielded::builder::OrchardProver;
use dpp::state_transition::StateTransition;

use super::activity::compute_activity_id;
use super::activity_recorder::visible_outputs;
use super::balance::{ShieldedLocalAccountBalance, ShieldedLocalBalanceState};
use super::file_store::FileBackedShieldedStore;
use super::keys::AccountViewingKeys;
use super::operations::shielded_actions;
use super::store::{ShieldedStore, TipStage};
use super::tip_recipients::payer_key;
use super::tips::{is_shielded_identity_account, SHIELDED_IDENTITY_ACCOUNT_BASE};
use super::NetworkShieldedCoordinator;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::PlatformWalletError;

/// Whom a tip to a username pays: the identity the name resolves to and the shielded address that
/// identity's profile publishes. A review returns it and a send takes it back, so a name or a
/// profile that changed in between cannot redirect the payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedTipRecipient {
    /// The identity the username resolves to.
    pub identity_id: Identifier,
    /// The raw Orchard address (11-byte diversifier, 32-byte `pk_d`) its
    /// profile publishes as `shieldedAddress`.
    pub address: [u8; 43],
}

/// The account a tip is paid from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedTipSource {
    /// The identity's own shielded account
    /// ([`shielded_identity_account_index`](super::shielded_identity_account_index)),
    /// at the slot the seed proves the identity holds when the tip is sent.
    Identity(Identifier),
    /// An account named by its number: an ordinary account, or the identity account of a slot that
    /// holds no identity (the funds of an identity this wallet no longer holds).
    Account(u32),
}

/// How a tip recipient compares with the one this wallet last confirmed for
/// the same name and paying identity (or paying account).
///
/// A recipient is confirmed once a tip to it executed: the send saw it
/// execute, or a shielded sync did. Until then the tip's saved transfer holds
/// back another tip to the name ([`ShieldedTipReview::unresolved`]), and a
/// tip proven unable to execute (never delivered, its anchor pruned, its notes
/// spent by another transfer) leaves the recipient on file as it was. A tip
/// whose saved transfer is gone without either being proven (its notes seen
/// spent before its own transition was read) is [`MaybePaid`](Self::MaybePaid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShieldedTipRecipientChange {
    /// No recipient was confirmed for the name from this payer before, and no
    /// earlier tip to it may have been paid.
    New,
    /// The same identity and address as last confirmed.
    Unchanged,
    /// The name now resolves to another identity, or its profile publishes
    /// another address.
    Changed {
        /// The recipient last confirmed for the name, or the one an earlier tip may have paid
        /// ([`MaybePaid`](Self::MaybePaid)), which was never confirmed.
        previous: ShieldedTipRecipient,
    },
    /// An earlier tip to the name from this payer may have been paid to
    /// `recipient`, the recipient the name pays now, and the wallet can no
    /// longer tell whether it was: its saved transfer is gone without its
    /// outcome being known. Show the user that the earlier tip may have gone,
    /// and send again only on the user's confirmation. Nothing is sent again
    /// automatically. When the name now pays another recipient, the review is
    /// [`Changed`](Self::Changed) with the maybe-paid one as `previous`.
    MaybePaid {
        /// The recipient the earlier tip paid, as it was staged for the name.
        recipient: ShieldedTipRecipient,
    },
}

/// What the user confirms before tipping a name
/// ([`PlatformWallet::review_shielded_tip`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedTipReview {
    /// Whom the name pays now. A send takes it back unchanged.
    pub recipient: ShieldedTipRecipient,
    /// How it compares with the recipient last confirmed for the name.
    pub change: ShieldedTipRecipientChange,
    /// An earlier shielded transfer from this wallet's notes to the recipient may still execute, so
    /// a send to it is refused ([`PlatformWalletError::ShieldedTipPending`]) until a shielded sync
    /// resolves that transfer. `false` does not promise a send is admitted: a send is also refused
    /// while another tip from the wallet is being sent, whoever that one pays.
    ///
    /// The transfers counted are those to the recipient's current address, to the address this
    /// payer last confirmed for the name, and to the address of an earlier tip from this payer to
    /// the name that is not decided yet, and that tip's own saved transfer. A transfer to an
    /// address the profile published earlier, which this wallet never confirmed for the name (one
    /// sent to the raw address, not as a tip), is not counted: nothing ties that address to the
    /// name. So `false`, and a hold that ended, say nothing about such a payment.
    pub unresolved: bool,
}

/// The admission of one shielded tip ([`PlatformWallet::admit_shielded_tip`]): while it lives, no
/// other tip from the wallet is admitted. A send takes it and holds it until it returns.
#[derive(Debug)]
pub struct ShieldedTipAdmission(OwnedMutexGuard<()>);

/// The shielded balance of a wallet identity's own account, as far as the
/// wallet can vouch for it ([`PlatformWallet::shielded_identity_balance`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedIdentityBalance {
    /// The seed has not proved in this session which account is the
    /// identity's.
    Unverified,
    /// The account is proved, but its ledger is not established: it is not
    /// restored or scanned yet.
    Unavailable {
        /// The identity's shielded account.
        account: u32,
    },
    /// Spendable credits of the identity's account, without the notes that
    /// pending spends reserve.
    Available {
        /// The identity's shielded account.
        account: u32,
        /// Its spendable credits.
        credits: u64,
    },
}

/// How long [`PlatformWallet::shielded_identity_balance_now`] waits for the
/// shielded store before it reports it busy.
pub const SHIELDED_IDENTITY_BALANCE_WAIT: Duration = Duration::from_millis(100);

const CREDITS_PER_DASH: u64 = 100_000_000 * CREDITS_PER_DUFF;
const DASH_DECIMALS: usize = 11;

/// Parse a tip amount the user typed in DASH into exact credits.
///
/// Accepts ASCII digits with one optional decimal separator, `.` or `,`
/// (decimal keypads type the locale's), and ignores surrounding whitespace.
/// Refuses signs, digit grouping, exponents, zero, an amount past `u64`
/// credits, and nonzero digits finer than one credit (extra trailing zeros
/// are exact and allowed). A host shows the parsed amount in its
/// confirmation, not the typed text: `1,000` is one DASH.
pub fn parse_shielded_tip_amount(text: &str) -> WalletResult<u64> {
    let invalid =
        || PlatformWalletError::InvalidParameter(format!("Invalid DASH amount: {text:?}"));
    let trimmed = text.trim();
    let (whole, fraction, separated) = match trimmed.split_once(['.', ',']) {
        Some((whole, fraction)) => (whole, fraction, true),
        None => (trimmed, "", false),
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || (separated && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
        || fraction.bytes().skip(DASH_DECIMALS).any(|b| b != b'0')
    {
        return Err(invalid());
    }
    let fraction = &fraction[..fraction.len().min(DASH_DECIMALS)];
    let fractional_credits = format!("{fraction:0<DASH_DECIMALS$}")
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let whole = if whole.is_empty() { "0" } else { whole };
    whole
        .parse::<u64>()
        .ok()
        .and_then(|whole| whole.checked_mul(CREDITS_PER_DASH))
        .and_then(|credits| credits.checked_add(fractional_credits))
        .filter(|credits| *credits > 0)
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
        Some(previous) if previous == *current => ShieldedTipRecipientChange::Unchanged,
        Some(previous) => ShieldedTipRecipientChange::Changed { previous },
    }
}

/// What a tip to a name meets on file for its payer ([`tip_name_on_file`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TipNameOnFile {
    /// The recipient last confirmed for the name, which a review compares against.
    pub(super) previous: Option<ShieldedTipRecipient>,
    /// Whether an earlier payment may still reach the recipient: see
    /// [`ShieldedTipReview::unresolved`].
    pub(super) unresolved: bool,
    /// The recipient of the latest earlier tip whose saved transfer is gone
    /// without its outcome being known, if any.
    pub(super) maybe_paid: Option<ShieldedTipRecipient>,
}

impl TipNameOnFile {
    /// How `current` compares with what is on file. An earlier tip that may
    /// have been paid is the baseline, as the user must see it before paying
    /// again: to the same recipient it is
    /// [`MaybePaid`](ShieldedTipRecipientChange::MaybePaid); to another one the
    /// name changed since, [`Changed`](ShieldedTipRecipientChange::Changed)
    /// with that recipient as the previous one, so a changed recipient is never
    /// hidden.
    pub(super) fn change(&self, current: &ShieldedTipRecipient) -> ShieldedTipRecipientChange {
        match &self.maybe_paid {
            Some(recipient) if recipient == current => ShieldedTipRecipientChange::MaybePaid {
                recipient: recipient.clone(),
            },
            Some(recipient) => ShieldedTipRecipientChange::Changed {
                previous: recipient.clone(),
            },
            None => recipient_change(self.previous.clone(), current),
        }
    }
}

/// What a tip to `recipient` for `label` from `wallet_id`, paid by `payer`
/// ([`payer_key`]), meets on file: the recipient last confirmed for the name,
/// which a review compares against; whether an earlier payment may still reach
/// the recipient ([`pays_unresolved`] over its current address and the
/// addresses confirmed and staged for the name, or a staged tip whose saved
/// transfer is still on file); and the latest staged tip whose saved transfer
/// is gone undecided, which may have been paid. The one read a review and a
/// send make, so both count the same.
pub(super) fn tip_name_on_file(
    store: &FileBackedShieldedStore,
    wallet_id: WalletId,
    payer: &[u8],
    label: &str,
    keys: &BTreeMap<u32, AccountViewingKeys>,
    recipient: &ShieldedTipRecipient,
) -> WalletResult<TipNameOnFile> {
    let previous = store
        .confirmed_tip_recipient(wallet_id, payer, label)?
        .map(tip_recipient_of);
    let staged: Vec<(ShieldedTipRecipient, bool)> = store
        .staged_tip_recipients(wallet_id, payer, label)?
        .into_iter()
        .map(|(staged, record_on_file)| (tip_recipient_of(staged), record_on_file))
        .collect();
    let staged_recipients: Vec<ShieldedTipRecipient> =
        staged.iter().map(|(staged, _)| staged.clone()).collect();
    let unresolved = staged.iter().any(|(_, record_on_file)| *record_on_file)
        || pays_unresolved(
            &unresolved_transfer_recipients(store, wallet_id, keys)?,
            recipient,
            previous.as_ref(),
            &staged_recipients,
        );
    let maybe_paid = staged
        .into_iter()
        .rev()
        .find(|(_, record_on_file)| !record_on_file)
        .map(|(staged, _)| staged);
    Ok(TipNameOnFile {
        previous,
        unresolved,
        maybe_paid,
    })
}

fn tip_recipient_of((identity_id, address): ([u8; 32], [u8; 43])) -> ShieldedTipRecipient {
    ShieldedTipRecipient {
        identity_id: Identifier::from(identity_id),
        address,
    }
}

pub(super) fn unresolved_transfer_recipients(
    store: &FileBackedShieldedStore,
    wallet_id: WalletId,
    keys: &BTreeMap<u32, AccountViewingKeys>,
) -> WalletResult<BTreeSet<[u8; 43]>> {
    if store.has_unloaded_note_spends(wallet_id) {
        return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: None,
            reason: "a saved shielded spend of this wallet does not read, so whom it pays is \
                     not known"
                .to_string(),
        });
    }
    let records = store
        .pending_redrives_for_wallet(wallet_id)
        .map_err(PlatformWalletError::from)?;
    let mut recipients = BTreeSet::new();
    for (id, record) in records {
        let account_index = id.account_index;
        let transition = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes);
        let transition =
            transition.map_err(|e| PlatformWalletError::ShieldedRecoveryCorrupted {
                account_index: Some(account_index),
                reason: format!("a saved shielded spend does not decode: {e}"),
            })?;
        if record.nullifiers.is_empty() {
            if matches!(transition, StateTransition::ShieldedTransfer(_)) {
                return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: Some(account_index),
                    reason: "a saved shielded transfer lists none of the notes it spends"
                        .to_string(),
                });
            }
            continue;
        }
        if !matches!(transition, StateTransition::ShieldedTransfer(_)) {
            continue;
        }
        let views = keys.get(&account_index).ok_or_else(|| {
            PlatformWalletError::ShieldedRecoveryKeysRequired {
                account_index,
                reason: "an unresolved shielded transfer was paid from it".to_string(),
            }
        })?;
        let outputs = visible_outputs(shielded_actions(&transition), views);
        let cmxs: Vec<[u8; 32]> = outputs.iter().map(|output| output.cmx).collect();
        if compute_activity_id(&cmxs) != record.activity_id {
            return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                account_index: Some(account_index),
                reason: "the outputs of an unresolved shielded transfer that its account can \
                         read are not the outputs it was saved with, so whom it pays is not known"
                    .to_string(),
            });
        }
        recipients.extend(
            outputs
                .into_iter()
                .filter_map(|output| output.sent_to)
                .map(|address| address.to_raw_address_bytes())
                .filter(|address| !views.is_own_recipient(address)),
        );
    }
    Ok(recipients)
}

pub(super) fn ensure_recipient_unchanged(
    current: &ShieldedTipRecipient,
    reviewed: &ShieldedTipRecipient,
) -> WalletResult<()> {
    if current != reviewed {
        return Err(PlatformWalletError::ShieldedTipRecipientChanged);
    }
    Ok(())
}

pub(super) fn ensure_expected_identity(
    expected: Option<&Identifier>,
    resolved: &Identifier,
) -> WalletResult<()> {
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

pub(super) async fn resolve_recipient<N, NFut, A, AFut>(
    username: &str,
    expected_identity: Option<&Identifier>,
    name: N,
    published_address: A,
) -> WalletResult<ShieldedTipRecipient>
where
    N: FnOnce() -> NFut,
    NFut: Future<Output = WalletResult<Option<Identifier>>>,
    A: FnOnce(Identifier) -> AFut,
    AFut: Future<Output = WalletResult<Option<[u8; 43]>>>,
{
    let identity_id =
        name()
            .await?
            .ok_or_else(|| PlatformWalletError::ShieldedTipNameNotFound {
                username: username.to_string(),
            })?;
    ensure_expected_identity(expected_identity, &identity_id)?;
    let address = published_address(identity_id).await?.ok_or_else(|| {
        PlatformWalletError::ShieldedTipNoShieldedAddress {
            username: username.to_string(),
        }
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
    staged: &[ShieldedTipRecipient],
) -> bool {
    [Some(current), previous]
        .into_iter()
        .flatten()
        .chain(staged)
        .any(|recipient| unresolved.contains(&recipient.address))
}

impl PlatformWallet {
    /// Resolve whom a tip to `username` pays: the identity the DPNS name
    /// resolves to and the shielded address its DashPay profile publishes,
    /// both fetched with proof. Accepts `alice` and `alice.dash`, with
    /// surrounding whitespace ignored.
    ///
    /// Fails with [`PlatformWalletError::ShieldedTipNameNotFound`] for a name
    /// that does not exist and with
    /// [`PlatformWalletError::ShieldedTipNoShieldedAddress`] for an identity
    /// whose profile publishes no valid shielded address, or that has no
    /// profile. A lookup that failed keeps its own error. The profile does
    /// not prove its owner can spend from the address.
    pub async fn resolve_shielded_tip(&self, username: &str) -> WalletResult<ShieldedTipRecipient> {
        self.resolve_tip_recipient(username, None).await
    }

    async fn resolve_tip_recipient(
        &self,
        username: &str,
        expected_identity: Option<&Identifier>,
    ) -> WalletResult<ShieldedTipRecipient> {
        let username = username.trim();
        resolve_recipient(
            username,
            expected_identity,
            || async {
                self.sdk()
                    .resolve_dpns_name(username)
                    .await
                    .map_err(PlatformWalletError::Sdk)
            },
            |identity_id| async move {
                self.identity()
                    .dashpay()
                    .published_shielded_address(&identity_id)
                    .await
            },
        )
        .await
    }

    /// Resolve `username` for the user to confirm a tip from `source`: whom it pays now
    /// ([`Self::resolve_shielded_tip`]), how that compares with the recipient `source` last
    /// confirmed for the name or may have paid ([`ShieldedTipRecipientChange`]), and whether an
    /// earlier shielded payment to that recipient is still unresolved, in which case a send is
    /// refused. `source` is the payer the send will name; it only keys what is on file, so the
    /// review proves nothing about it.
    ///
    /// A name that does not exist and a profile with no valid shielded address are refused as
    /// [`Self::resolve_shielded_tip`] refuses them. A name that belongs to another identity than
    /// `expected_identity` is [`PlatformWalletError::ShieldedTipRecipientMismatch`].
    pub async fn review_shielded_tip(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        source: ShieldedTipSource,
        username: &str,
        expected_identity: Option<&Identifier>,
    ) -> WalletResult<ShieldedTipReview> {
        self.ensure_shielded_bound_on(coordinator)?;
        let recipient = self
            .resolve_tip_recipient(username, expected_identity)
            .await?;
        self.review_resolved_shielded_tip(
            coordinator,
            source,
            &tip_recipient_label(username),
            recipient,
        )
        .await
    }

    /// The part of [`Self::review_shielded_tip`] that follows the resolution of the recipient:
    /// compare `recipient` with what `source` has on file for `label` ([`tip_name_on_file`]), and
    /// tell whether a payment to it, or to the address confirmed or staged for `label`, is
    /// unresolved.
    pub(crate) async fn review_resolved_shielded_tip(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        source: ShieldedTipSource,
        label: &str,
        recipient: ShieldedTipRecipient,
    ) -> WalletResult<ShieldedTipReview> {
        let payer = self.tip_payer_key(source).await?;
        let keys = self.bound_shielded_keys().await?;
        let store = coordinator.store().read().await;
        let keys = self.bound_shielded_keys_now().unwrap_or(keys);
        let on_file = tip_name_on_file(&store, self.wallet_id(), &payer, label, &keys, &recipient)?;
        self.ensure_shielded_bound_on(coordinator)?;
        self.ensure_shielded_attached()?;
        Ok(ShieldedTipReview {
            change: on_file.change(&recipient),
            recipient,
            unresolved: on_file.unresolved,
        })
    }

    /// Send a shielded tip of `amount` credits to `username`, from `source`,
    /// with `memo` on the recipient's note.
    ///
    /// The name is resolved again and the tip pays `expected_recipient`, what the user confirmed in
    /// a review, or nobody: any other recipient (another identity, another address, or both) is
    /// refused with [`PlatformWalletError::ShieldedTipRecipientChanged`], and a name that moved to
    /// another identity than `expected_identity` with
    /// [`PlatformWalletError::ShieldedTipRecipientMismatch`]. A name no longer found, or whose
    /// profile no longer publishes a valid shielded address, is refused as
    /// [`Self::resolve_shielded_tip`] refuses it.
    ///
    /// Refused with [`PlatformWalletError::ShieldedTipPending`], before anything is selected, built
    /// or sent, while an earlier shielded transfer to the recipient (its current address, or the
    /// address last confirmed or staged for the name) may still execute. A tip to an address of the
    /// account it is paid from is refused too ([`PlatformWalletError::InvalidParameter`]): its
    /// payment could not be told from its change. That payment's record is saved before its first
    /// dispatch and survives a restart, so a relaunch refuses the same tip. A shielded sync
    /// resolves it: it is seen executed, or its anchor is proven pruned, after which it can never
    /// execute.
    ///
    /// A failure with [`PlatformWalletError::ShieldedSpendUnconfirmed`] means the tip may have left
    /// the wallet and may still execute: it must not be sent again. Every other failure means this
    /// call sent nothing. [`PlatformWalletError::ShieldedTipPending`] among them says nothing about
    /// the earlier payment that caused it, which may pay the recipient: see the variant.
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
    ) -> WalletResult<()> {
        self.send_shielded_tip_body(
            admission,
            coordinator,
            seed,
            source,
            username,
            expected_recipient,
            expected_identity,
            amount,
            memo,
            prover,
            None,
        )
        .await
    }

    /// [`Self::send_shielded_tip`] against `expected_plan`, the digest of a
    /// transfer plan of the paying account
    /// ([`Self::shielded_plan_spend`]) that the user confirmed: the tip
    /// spends exactly that plan's notes for its fee, or is refused with
    /// [`PlatformWalletError::ShieldedPlanChanged`] with nothing reserved or
    /// sent. The plan no longer holds when the notes the account
    /// would select now differ from the plan's (a note spent, held by another
    /// spend or arrived since, notes that no longer cover the amount and its
    /// fee), when the fee or the network's protocol version changed, or when
    /// it was made for another account, amount or kind of spend. The amount
    /// is `amount`, never read from the plan.
    ///
    /// Every check of the tip runs as for [`Self::send_shielded_tip`], in the
    /// same order and with the same refusals; the plan is checked last, when
    /// the notes are claimed. A result that says nothing was sent, a plan
    /// refusal among them, leaves the recipient on file for the name as it
    /// was before the call ([`ShieldedTipRecipientChange`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn send_shielded_tip_with_plan<P: OrchardProver>(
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
        expected_plan: &[u8; 32],
    ) -> WalletResult<()> {
        self.send_shielded_tip_body(
            admission,
            coordinator,
            seed,
            source,
            username,
            expected_recipient,
            expected_identity,
            amount,
            memo,
            prover,
            Some(expected_plan),
        )
        .await
    }

    /// The tip behind [`Self::send_shielded_tip`] and
    /// [`Self::send_shielded_tip_with_plan`], with `expected_plan` when the
    /// tip is bound to a plan.
    #[allow(clippy::too_many_arguments)]
    async fn send_shielded_tip_body<P: OrchardProver>(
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
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<()> {
        let (_sending, _lifecycle, _config, account, current) = async {
            ensure_expected_identity(expected_identity, &expected_recipient.identity_id)?;
            if !Arc::ptr_eq(
                OwnedMutexGuard::mutex(&admission.0),
                &self.shielded().tip_send,
            ) {
                return Err(PlatformWalletError::InvalidParameter(
                    "the shielded tip admission was taken on another wallet".to_string(),
                ));
            }
            let lifecycle = self.admit_current_generation().await?;
            coordinator.ensure_network(self.sdk().network)?;
            // A bind that dropped the paying account would purge the notes the
            // tip reserves, and its saved record with them.
            let config = self.shielded().config.lock().await;
            self.ensure_shielded_bound_on(coordinator)?;
            let account = self.tip_source_account(seed, source).await?;
            let current = self
                .resolve_tip_recipient(username, expected_identity)
                .await?;
            ensure_recipient_unchanged(&current, expected_recipient)?;
            self.ensure_tip_source_selects(seed, source, account)
                .await?;
            Ok((admission, lifecycle, config, account, current))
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
            expected_plan,
        )
        .await
    }

    /// The part of [`Self::send_shielded_tip`] that follows the resolution
    /// of the recipient, under the locks it holds: refuse the tip while an
    /// earlier payment to `recipient` is unresolved, send the transfer from
    /// `account`, the account `source` selected, against `expected_plan` when
    /// given, with `recipient` staged for `label` and `source` in the same
    /// write as the transfer's saved record, and settle it by the result
    /// ([`Self::settle_tip_recipient`]).
    ///
    /// The staged recipient is decided with its record, in the same write,
    /// whoever decides it ([`ShieldedStore::arm_tip_redrive`]): this call when
    /// the transfer executes or is proven never delivered, a shielded sync
    /// after a restart otherwise. Until then a review compares against the
    /// recipient confirmed before the call, and the record holds back another
    /// tip to the name.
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
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<()> {
        let (keyset, stage) = async {
            // Refused before anything is read: the transfer would refuse it
            // only after its notes are claimed.
            if amount == 0 {
                return Err(PlatformWalletError::InvalidParameter(
                    "A tip amount must be more than zero".to_string(),
                ));
            }
            let keyset = self.derive_spend_keyset(seed, account).await?;
            let keys = self.bound_shielded_keys().await?;
            if keys
                .get(&account)
                .is_some_and(|views| views.is_own_recipient(&recipient.address))
            {
                return Err(PlatformWalletError::InvalidParameter(
                    "A tip cannot pay the shielded account it is paid from; pay from another account"
                        .to_string(),
                ));
            }
            let stage = TipStage {
                payer: self.tip_payer_key(source).await?,
                label: label.to_owned(),
                recipient: (recipient.identity_id.to_buffer(), recipient.address),
            };
            let store = coordinator.store().read().await;
            let on_file =
                tip_name_on_file(&store, self.wallet_id(), &stage.payer, label, &keys, recipient)?;
            if on_file.unresolved {
                return Err(PlatformWalletError::ShieldedTipPending);
            }
            Ok((keyset, stage))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        let result = self
            .shielded_transfer_once_claimed(
                coordinator,
                &keyset,
                account,
                &recipient.address,
                amount,
                memo,
                prover,
                expected_plan,
                || self.ensure_tip_source_selects(seed, source, account),
                Some(&stage),
            )
            .await
            .map(drop);
        self.settle_tip_recipient(coordinator, &stage, result).await
    }

    /// Settle the recipient `stage` names by the send's `result`. The store
    /// decides the staged recipient with the transfer's record
    /// ([`ShieldedStore::arm_tip_redrive`]); on success this confirms it once
    /// more, in case the write that deleted the record did not, so a success
    /// is never returned while the tip's recipient is still staged. One
    /// already confirmed is not written again, so a failing write cannot turn
    /// a settled tip into an unconfirmed one. Every
    /// failure is returned as it is: one that sent nothing had its staged row
    /// dropped with its record, or never staged one, and one that may have
    /// left the wallet keeps its record and its staged row for a shielded sync
    /// to decide.
    ///
    /// A success whose confirmation cannot be written is reported as
    /// [`PlatformWalletError::ShieldedSpendUnconfirmed`]: the tip left the
    /// wallet and must not be sent again, and the next review still holds the
    /// name or reports the tip as possibly paid.
    pub(super) async fn settle_tip_recipient(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        stage: &TipStage,
        result: WalletResult<()>,
    ) -> WalletResult<()> {
        result?;
        let mut store = coordinator.store().write().await;
        // Confirmed already, with the record's delete: nothing left to write,
        // so nothing that could fail.
        let settled = store
            .staged_tip_recipients(self.wallet_id(), &stage.payer, &stage.label)
            .is_ok_and(|staged| staged.is_empty())
            && store
                .confirmed_tip_recipient(self.wallet_id(), &stage.payer, &stage.label)
                .is_ok_and(|confirmed| confirmed == Some(stage.recipient));
        if settled {
            return Ok(());
        }
        store
            .confirm_tip_recipient(
                self.wallet_id(),
                &stage.payer,
                &stage.label,
                &stage.recipient,
            )
            .map_err(|error| {
                warn!(
                    operation = "shielded tip",
                    error = %error,
                    "a sent tip's recipient could not be confirmed"
                );
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "shielded tip",
                    reason: format!(
                        "the tip was sent, but its recipient could not be recorded: {error}"
                    ),
                    refusal: None,
                }
            })
    }

    async fn ensure_tip_source_selects(
        &self,
        seed: &[u8],
        source: ShieldedTipSource,
        account: u32,
    ) -> WalletResult<()> {
        if self.tip_source_account(seed, source).await? == account {
            Ok(())
        } else {
            Err(PlatformWalletError::InvalidIdentityData(
                "The paying identity's shielded account changed while the tip was prepared; \
                 send it again"
                    .to_string(),
            ))
        }
    }

    /// The shielded balance of the wallet identity `identity_id`'s own
    /// account, with what the wallet knows about it:
    ///
    /// - [`ShieldedIdentityBalance::Unverified`] until the seed has proved
    ///   in this session which account is the identity's
    ///   ([`Self::prepared_shielded_identity_account`]). A recorded identity
    ///   index is not proof: it may be a placeholder a host restored, whose
    ///   account belongs to another identity.
    /// - [`ShieldedIdentityBalance::Unavailable`] while that account's
    ///   ledger is not established on `coordinator` (not bound, or neither
    ///   restored nor scanned).
    /// - [`ShieldedIdentityBalance::Available`] with its spendable credits.
    ///
    /// A host shows these states and does not add up stored notes, which cannot tell an empty
    /// account from one whose ledger is not established. Reads local state only. Fails with
    /// [`PlatformWalletError::IdentityNotFound`] for an identity this wallet does not hold, and with
    /// [`PlatformWalletError::ShieldedNotBound`] for a `coordinator` other than the one the proved
    /// account is bound on. An identity whose account is not proved is `Unverified` whichever coordinator is
    /// passed.
    pub async fn shielded_identity_balance(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
    ) -> WalletResult<ShieldedIdentityBalance> {
        self.ensure_wallet_identity(identity_id).await?;
        let Some(account) = self.prepared_shielded_identity_account(identity_id).await else {
            return Ok(ShieldedIdentityBalance::Unverified);
        };
        self.ensure_shielded_bound_on(coordinator)?;
        let established = self
            .established_shielded_account(coordinator, account)
            .await?;
        if self.prepared_shielded_identity_account(identity_id).await != Some(account) {
            return Ok(ShieldedIdentityBalance::Unverified);
        }
        Ok(match established {
            Some(balance) => ShieldedIdentityBalance::Available {
                account,
                credits: balance.spendable_credits,
            },
            None => ShieldedIdentityBalance::Unavailable { account },
        })
    }

    /// The local balance of `account` on `coordinator`, once its ledger is established
    /// ([`ShieldedLocalAccountBalance::is_established`]).
    pub(super) async fn established_shielded_account(
        &self,
        coordinator: &NetworkShieldedCoordinator,
        account: u32,
    ) -> WalletResult<Option<ShieldedLocalAccountBalance>> {
        Ok(
            match coordinator.local_balance_snapshot(self.wallet_id()).await? {
                ShieldedLocalBalanceState::Ready(snapshot) => snapshot
                    .accounts
                    .get(&account)
                    .filter(|balance| balance.is_established())
                    .copied(),
                ShieldedLocalBalanceState::Unbound
                | ShieldedLocalBalanceState::RestoreIncomplete => None,
            },
        )
    }

    /// [`Self::shielded_identity_balance`] for a caller that must not wait (a screen refreshing a
    /// balance): the whole read is given [`SHIELDED_IDENTITY_BALANCE_WAIT`], and fails with
    /// [`PlatformWalletError::ShieldedBalanceBusy`] when it has not finished by then. What it waits
    /// for is the wallet's own state and the shielded store, which a scan or a spend can hold for
    /// minutes; the error does not say which was held. It is the one error of this read that means keep the state last read and read
    /// again; every other one is a failure.
    pub async fn shielded_identity_balance_now(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
    ) -> WalletResult<ShieldedIdentityBalance> {
        tokio::time::timeout(
            SHIELDED_IDENTITY_BALANCE_WAIT,
            self.shielded_identity_balance(coordinator, identity_id),
        )
        .await
        .unwrap_or(Err(PlatformWalletError::ShieldedBalanceBusy))
    }

    /// Admit one shielded tip from this wallet, or refuse with
    /// [`PlatformWalletError::ShieldedTipPending`] while another is admitted.
    ///
    /// Never waits: a second request while a tip is being sent is the same
    /// tip sent twice, and queued behind the first it would pay again once
    /// the first had executed. Take the admission before anything that can
    /// take time, resolving the seed above all (a host may prompt for it),
    /// and pass it to [`Self::send_shielded_tip`]. Dropping it unused admits
    /// the next tip.
    pub fn admit_shielded_tip(&self) -> WalletResult<ShieldedTipAdmission> {
        Arc::clone(&self.shielded().tip_send)
            .try_lock_owned()
            .map(ShieldedTipAdmission)
            .map_err(|_| PlatformWalletError::ShieldedTipPending)
    }

    pub(crate) async fn tip_source_account(
        &self,
        seed: &[u8],
        source: ShieldedTipSource,
    ) -> WalletResult<u32> {
        match source {
            ShieldedTipSource::Identity(identity_id) => {
                self.verified_identity_account(seed, &identity_id).await
            }
            ShieldedTipSource::Account(account) => {
                match self.identity_account_occupant(account).await? {
                    Some(owner) => Err(PlatformWalletError::InvalidIdentityData(format!(
                        "Account {account} is the shielded account of identity {owner}; send \
                         from that identity instead"
                    ))),
                    None => Ok(account),
                }
            }
        }
    }

    /// The identity of this wallet whose own shielded account `account` is,
    /// or `None` for an ordinary account and for the identity account of a
    /// slot that holds no identity.
    async fn identity_account_occupant(&self, account: u32) -> WalletResult<Option<Identifier>> {
        if !is_shielded_identity_account(account) {
            return Ok(None);
        }
        let info = self.ledger().read().await?;
        Ok(info
            .identity_manager
            .wallet_identities
            .get(&self.wallet_id())
            .and_then(|slots| slots.get(&(account - SHIELDED_IDENTITY_ACCOUNT_BASE)))
            .map(|owner| owner.identity.id()))
    }

    /// The canonical form of the payer `source` names, under which its tips to
    /// a name are kept and read: one key per paying account. The identity
    /// account of a slot that holds a wallet identity is keyed as that
    /// identity ([`ShieldedTipSource::Identity`]), however the caller named
    /// it; every other account by its number. Reads wallet state only, no
    /// seed: a review needs it too.
    pub(crate) async fn tip_payer_key(&self, source: ShieldedTipSource) -> WalletResult<Vec<u8>> {
        let canonical = match source {
            ShieldedTipSource::Account(account) => {
                match self.identity_account_occupant(account).await? {
                    Some(owner) => ShieldedTipSource::Identity(owner),
                    None => source,
                }
            }
            ShieldedTipSource::Identity(_) => source,
        };
        Ok(payer_key(canonical))
    }

    /// The viewing keys of the wallet's bound shielded accounts, or
    /// [`PlatformWalletError::ShieldedNotBound`].
    async fn bound_shielded_keys(&self) -> WalletResult<BTreeMap<u32, AccountViewingKeys>> {
        self.shielded()
            .keys
            .read()
            .await
            .clone()
            .ok_or(PlatformWalletError::ShieldedNotBound)
    }

    fn bound_shielded_keys_now(&self) -> Option<BTreeMap<u32, AccountViewingKeys>> {
        self.shielded().keys.try_read().ok()?.clone()
    }

    /// [`PlatformWalletError::IdentityNotFound`] unless this wallet holds
    /// `identity_id` as one of its own.
    async fn ensure_wallet_identity(&self, identity_id: &Identifier) -> WalletResult<()> {
        self.ledger()
            .read()
            .await?
            .identity_manager
            .managed_identity(identity_id)
            .filter(|identity| identity.wallet_id == Some(self.wallet_id()))
            .map(|_| ())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }
}
