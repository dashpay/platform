//! Atomic Core transaction finalization.
//!
//! Funding and reservation deliberately happen in one synchronous critical
//! section under the wallet-manager write lock. Signing happens only after the
//! lock is dropped, so an external signer may call back into a host mnemonic
//! resolver without pinning wallet state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use dashcore::{Address, OutPoint, PubkeyHash, ScriptBuf, Transaction};
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_collection::ManagedAccountCollection;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionError;
use key_wallet::wallet::managed_wallet_info::fee::{estimate_tx_size, FeeRate};
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionBuilder, TransactionSigner,
};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::Wallet;
use key_wallet::{DerivationPath, ReservationToken, Utxo};

use super::fee::core_fee_rate;
use super::{CoreWallet, WalletGeneration};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::reservations::reservation_expired;
use crate::PlatformWalletError;

/// What funded (or failed to fund) a build, for attributing a shortfall.
///
/// A single-source build can name its account. A pooled build cannot: the
/// builder's `available`/`required` describe the UNION of every offered source,
/// so naming one of them would misreport the figures and could point at a
/// source that contributed nothing.
enum FundingContext<'a> {
    Single {
        preference: AccountTypePreference,
        index: u32,
    },
    Pooled(&'a [AccountTypePreference]),
}

fn map_builder_error(error: BuilderError, context: FundingContext<'_>) -> PlatformWalletError {
    if let Some(awaiting) = funds_awaiting_finality(&error) {
        return awaiting;
    }
    let funds = match error {
        BuilderError::InsufficientFunds {
            available,
            required,
        }
        | BuilderError::CoinSelection(SelectionError::InsufficientFunds {
            available,
            required,
        }) => Some((Some(available), Some(required))),
        BuilderError::CoinSelection(SelectionError::NoUtxosAvailable) => Some((Some(0), None)),
        _ => None,
    };
    if let Some((available, required)) = funds {
        return match context {
            FundingContext::Single { preference, index } => {
                PlatformWalletError::CoreInsufficientFunds {
                    account_type: preference,
                    account_index: index,
                    available,
                    required,
                }
            }
            FundingContext::Pooled(sources) => PlatformWalletError::CorePooledInsufficientFunds {
                sources: sources.to_vec(),
                available,
                required,
            },
        };
    }
    PlatformWalletError::TransactionBuild(error.to_string())
}

/// The typed error for a build that only coins not final yet would fund, or
/// `None` for any other builder error.
///
/// key-wallet reports it when a build restricted to final inputs falls short
/// and the same build over every coin would succeed. It is not a shortfall:
/// the coins exist and the build can succeed once they are final.
pub(crate) fn funds_awaiting_finality(error: &BuilderError) -> Option<PlatformWalletError> {
    match error {
        BuilderError::FundsAwaitingFinality { waiting } => {
            Some(PlatformWalletError::CoreFundsAwaitingFinality { waiting: *waiting })
        }
        _ => None,
    }
}

/// Whether a coin is final: confirmed in a block or InstantSend-locked. Only
/// such coins fund a build, so only they count as spendable.
fn is_final(utxo: &Utxo) -> bool {
    utxo.is_confirmed || utxo.is_instantlocked
}

/// key-wallet's `FeeRate::calculate_fee`, with the multiplication checked.
///
/// Upstream computes `(sat_per_kb * size_bytes).div_ceil(1000)` unchecked, and
/// the rate reaching [`CoreWallet::pooled_max_sendable`] is a `u64` the host
/// picks and hands across the FFI. An overflow there is not a wrong number:
/// the iOS profile builds with `panic = "abort"`, so it takes the host process
/// down instead of surfacing as an error the caller can show — and a profile
/// without overflow checks is worse still, wrapping silently into a fee that
/// makes the reported maximum nonsense. Both become a typed error here.
fn checked_fee(fee_rate: FeeRate, size_bytes: usize) -> Result<u64, PlatformWalletError> {
    fee_rate
        .as_sat_per_kb()
        .checked_mul(size_bytes as u64)
        .map(|total| total.div_ceil(1000))
        .ok_or_else(|| {
            PlatformWalletError::TransactionBuild(format!(
                "fee rate {} sat/kb overflows for a {size_bytes}-byte transaction",
                fee_rate.as_sat_per_kb()
            ))
        })
}

/// The output [`CoreWallet::pooled_max_sendable`] prices: one P2PKH, matching
/// the `estimate_tx_size(_, 1, false)` model it sizes the transaction with.
///
/// Only the script *shape* matters — `dust_value` reads the encoded length, not
/// the hash — so a zero hash stands in for the real destination, which the
/// caller has not chosen yet at send-max time.
fn modeled_output_script() -> ScriptBuf {
    ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0u8; 20]))
}

/// A signed Core transaction whose selected inputs remain reserved until it is
/// broadcast, explicitly abandoned, observed by sync, or reclaimed by the
/// reservation TTL.
#[derive(Debug)]
pub struct SignedCoreTransaction {
    transaction: Transaction,
    fee: u64,
    /// Every concrete account that contributed funding inputs, in funding
    /// order (first supplies the change address). A pooled send spans the
    /// standard families and any DashPay receiving accounts, so the
    /// release/abandon paths must reconcile the reservation on EACH of them —
    /// key-wallet reserves per account, all stamped with the one build token.
    funding_accounts: Vec<AccountType>,
    /// The wallet's `last_processed_height` captured **inside** the funding
    /// critical section — the exact clock `set_current_height` stamped the
    /// selected inputs' reservation with, sampled *before* the (potentially
    /// slow, external) signer ran. The deferred-payment registry's age guard
    /// must baseline off this, not off a fresh `last_processed_height` sampled
    /// after signing: a slow external signer could otherwise let the wallet
    /// advance far enough that the token looks fresh while the reservation it
    /// covers has already aged toward key-wallet's TTL sweep.
    reservation_height: u32,
    /// The key-wallet [`ReservationToken`] stamped onto the selected inputs when
    /// `build_unsigned_reserved` reserved them, or `None` when the build took no
    /// reservation (no reservation set attached — not reached on the funded
    /// finalize path). Held so an abandoned or definitively-rejected send
    /// releases the reservation *owner-guarded*: after this build's inputs may
    /// have been swept by key-wallet's TTL and re-reserved by a concurrent build
    /// under a new token, releasing by outpoint alone would free that other
    /// build's inputs (the release/re-reserve double-spend window).
    /// [`ManagedCoreFundsAccount::release_reservation_if_owner`] releases only
    /// inputs still owned by this token, closing that window.
    reservation_token: Option<ReservationToken>,
    /// The per-generation balance `Arc` of the wallet this payment was
    /// **finalized against** — captured from the originating `CoreWallet` inside
    /// `finalize_transaction`. It is the same unforgeable generation-identity
    /// marker [`CoreWallet::is_same_generation`] compares (a fresh `Arc` per
    /// wallet generation; two aliases of one generation share it, a
    /// remove-then-recreate under the same id gets a new one).
    ///
    /// The deferred-payment registry validates the wallet it is asked to bind
    /// this payment to against **this** marker before it mints a token
    /// ([`SignedPaymentRegistry::register`](crate::SignedPaymentRegistry::register)),
    /// so a caller cannot finalize through wallet A and then register/broadcast
    /// through an unrelated wallet B — the registry would otherwise treat B as
    /// the owner, submit A's transaction through B's broadcaster, and run B's
    /// cleanup while A's real reservation leaked until its TTL.
    origin_generation: Arc<WalletGeneration>,
}

impl SignedCoreTransaction {
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    pub fn fee(&self) -> u64 {
        self.fee
    }

    /// Every account that contributed funding inputs (funding order; the
    /// first supplied the change address). The release/abandon paths iterate
    /// these — the build's reservation lives per-account under one token.
    pub fn funding_accounts(&self) -> &[AccountType] {
        &self.funding_accounts
    }

    /// The `last_processed_height` the funding reservation was stamped with,
    /// captured in the funding critical section before signing. The deferred
    /// registry registers the token with this height so its age guard measures
    /// the reservation's true age rather than a post-signing sample.
    pub fn reservation_height(&self) -> u32 {
        self.reservation_height
    }

    /// The key-wallet [`ReservationToken`] the funding inputs were reserved
    /// under (`None` if the build reserved nothing). The broadcast/abandon
    /// release paths present it to
    /// [`ManagedCoreFundsAccount::release_reservation_if_owner`] so a rejected
    /// or abandoned send frees only reservations this build still owns.
    pub fn reservation_token(&self) -> Option<ReservationToken> {
        self.reservation_token
    }

    /// The per-generation balance `Arc` of the wallet this payment was finalized
    /// against — the unforgeable generation-identity marker the deferred-payment
    /// registry pointer-compares before binding the payment to a wallet (see
    /// [`origin_generation`](Self::origin_generation) field docs). Borrowed, not
    /// consumed, so the check can run before
    /// [`into_registered_parts`](Self::into_registered_parts) takes ownership.
    pub(crate) fn origin_generation(&self) -> &Arc<WalletGeneration> {
        &self.origin_generation
    }

    /// Consume this finalized transaction into the owned parts the deferred
    /// [`SignedPaymentRegistry`](crate::SignedPaymentRegistry) stores.
    ///
    /// Consuming (rather than cloning) is what enforces unique reservation
    /// ownership: `SignedCoreTransaction` is deliberately not `Clone`, so a
    /// finalize yields exactly one ownership object and the registry can be
    /// handed it exactly once — a caller cannot mint two live tokens that name
    /// the same held reservation. The transaction,
    /// funding account, and reservation height are derived here, not supplied
    /// independently by the caller.
    pub(crate) fn into_registered_parts(self) -> RegisteredPaymentParts {
        RegisteredPaymentParts {
            transaction: self.transaction,
            funding_accounts: self.funding_accounts,
            reservation_height: self.reservation_height,
            reservation_token: self.reservation_token,
        }
    }
}

/// The owned facts the deferred-payment registry takes over when it registers a
/// finalized transaction. Produced only by
/// [`SignedCoreTransaction::into_registered_parts`], which consumes the
/// non-`Clone` ownership object exactly once.
pub(crate) struct RegisteredPaymentParts {
    pub(crate) transaction: Transaction,
    pub(crate) funding_accounts: Vec<AccountType>,
    pub(crate) reservation_height: u32,
    pub(crate) reservation_token: Option<ReservationToken>,
}

#[cfg(any(test, feature = "test-utils"))]
impl SignedCoreTransaction {
    /// Build a `SignedCoreTransaction` directly, for tests that need a finalized
    /// ownership object without running the full funding + signing pipeline
    /// (e.g. the registry and FFI destroy/lifecycle tests).
    ///
    /// `origin_generation` is the per-generation balance `Arc` the payment is to
    /// be treated as finalized against — a test that registers it must hand the
    /// registry the SAME generation
    /// ([`CoreWallet::test_generation_marker`](crate::CoreWallet::test_generation_marker)),
    /// exactly as the production path binds a token to the finalizing wallet.
    pub fn new_for_test(
        transaction: Transaction,
        fee: u64,
        funding_accounts: Vec<AccountType>,
        reservation_height: u32,
        reservation_token: Option<ReservationToken>,
        origin_generation: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            transaction,
            fee,
            funding_accounts,
            reservation_height,
            reservation_token,
            origin_generation,
        }
    }
}

/// The funding sources a plain send pools by default: both standard families
/// plus every DashPay contact-receiving account, in this order — the FIRST
/// source (BIP44) supplies the change address, so change from a pooled send
/// always returns to the transparent primary account.
///
/// CoinJoin is deliberately absent (spending mixed outputs alongside
/// transparent ones links them and undoes the mixing — the same reasoning as
/// upstream `AccountTypePreference::DEFAULT`), and so are a contact's
/// watch-only `DashpayExternalAccount` coins, which
/// `AllDashpayReceivingFunds` excludes by construction upstream (it selects
/// only the receiving side the local seed can sign).
pub const SEND_FUNDING_SOURCES: [AccountTypePreference; 3] = [
    AccountTypePreference::BIP44,
    AccountTypePreference::BIP32,
    AccountTypePreference::AllDashpayReceivingFunds,
];

/// The funding sources an **asset lock** pools by default — the same set, and
/// for the same reasons, as [`SEND_FUNDING_SOURCES`]: an invitation, identity
/// registration or top-up draws from the union of the standard families and
/// every DashPay contact-receiving account, with change returning to BIP44.
///
/// Before this, an asset lock could only be funded from one BIP44 account, so a
/// wallet holding its balance across several accounts had to sweep them into
/// that account first and lock out of it — an extra on-chain hop, an extra fee,
/// and a transparent address reused for the privilege. Pooling ends that
/// sweep-then-lock shape.
///
/// CoinJoin is absent here for a second reason on top of the linkage one:
/// upstream rejects a CoinJoin source pooled with any other, and CoinJoin
/// asset-lock funding is drain-only. That flow keeps naming its single account,
/// through `AssetLockBuildAmount::DrainAll`.
pub const ASSET_LOCK_FUNDING_SOURCES: [AccountTypePreference; 3] = SEND_FUNDING_SOURCES;

/// The accounts a pooled build will actually fund from, in funding order and
/// deduplicated: those `resolve_source_accounts` names AND that resolve on both
/// halves — the keys side (`wallet.accounts`) and the managed side
/// (`info.core_wallet.accounts`). An account present in only one is skipped,
/// because funding needs both.
///
/// `strict` reproduces the single-source contract: naming ONE account is an
/// explicit request for it, so a miss is an error rather than a silent skip. A
/// pooled call skips instead — a wallet without a BIP32 account or without
/// DashPay contacts still funds from what it has.
///
/// Shared by `finalize_transaction_with_options` and
/// `pooled_spendable_balance` so the set one reports can never drift from the
/// set the other funds.
pub(crate) fn resolved_funding_accounts(
    accounts: &ManagedAccountCollection,
    wallet: &Wallet,
    sources: &[AccountTypePreference],
    source_index: u32,
    strict: bool,
) -> Result<Vec<AccountType>, PlatformWalletError> {
    let mut seen: HashSet<AccountType> = HashSet::new();
    let mut resolved: Vec<AccountType> = Vec::new();
    for &preference in sources {
        for at in resolve_source_accounts(accounts, preference, source_index) {
            if !seen.insert(at) {
                continue;
            }
            if wallet.accounts.account_of_type(at).is_none()
                || accounts.funds_account(&at).is_none()
            {
                if strict {
                    return Err(PlatformWalletError::WalletNotFound(format!(
                        "wallet account {preference:?} #{source_index} not found"
                    )));
                }
                continue;
            }
            resolved.push(at);
        }
    }
    // A strict SET selector (a DashPay preference naming zero accounts) is a
    // miss too: the caller asked for exactly those funds. Name the preference
    // itself, not the `Option` wrapping it — `strict` only ever arrives with a
    // one-element list, but formatting the `Option` would print `Some(BIP44)`.
    if strict && resolved.is_empty() {
        return Err(PlatformWalletError::WalletNotFound(match sources.first() {
            Some(preference) => {
                format!("wallet account {preference:?} #{source_index} not found")
            }
            None => format!("no funding source named for #{source_index}"),
        }));
    }
    Ok(resolved)
}

/// The concrete accounts `preference` resolves to at `source_index` — the
/// platform mirror of key-wallet's private `account_types_for`: the single
/// account at `source_index` for the standard families, and every DashPay
/// receiving account the selector picks (which span their own indices) for a
/// DashPay source. A set selector matching nothing resolves to an empty list,
/// not an error — a wallet with no contacts still sends from its standard
/// accounts.
pub(crate) fn resolve_source_accounts(
    accounts: &key_wallet::account::ManagedAccountCollection,
    preference: AccountTypePreference,
    source_index: u32,
) -> Vec<AccountType> {
    let (identity, friend) = match preference {
        AccountTypePreference::AllDashpayReceivingFunds => (None, None),
        AccountTypePreference::DashpayIdentityReceivingFunds { user_identity_id } => {
            (Some(user_identity_id), None)
        }
        AccountTypePreference::DashpayFriendshipReceivingFunds {
            user_identity_id,
            friend_identity_id,
        } => (Some(user_identity_id), Some(friend_identity_id)),
        // An index of 2^31 or above names no account.
        _ => {
            return ChildIndex::new(source_index)
                .ok()
                .and_then(|index| preference.account_type(index))
                .into_iter()
                .collect()
        }
    };
    accounts
        .dashpay_receival_accounts
        .keys()
        .filter(|key| identity.is_none_or(|id| key.user_identity_id == id))
        .filter(|key| friend.is_none_or(|id| key.friend_identity_id == id))
        .map(|key| AccountType::DashpayReceivingFunds {
            index: key.index,
            user_identity_id: key.user_identity_id,
            friend_identity_id: key.friend_identity_id,
        })
        .collect()
}

/// The most inputs one standard transaction may carry. key-wallet enforces this
/// (`BuilderError::TooManyInputs`) but keeps its constant private, so the value
/// is mirrored here rather than imported.
///
/// A mirrored constant is exactly the hand-copy that drifts, so the direction
/// that matters is pinned by behaviour rather than by trust:
/// `pooled_max_sendable_respects_the_input_cap` builds a transaction filled to
/// this number, so a value ABOVE key-wallet's real limit turns red — that is
/// the direction that breaks the promise, since it names an amount no build can
/// reach. A value below it cannot be caught the same way (a test written in
/// terms of the mirror moves with it) and is merely conservative: the maximum
/// is under-reported and the last UTXOs stay unreachable in one send.
const MAX_STANDARD_TX_INPUTS: usize = 500;

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// The balance a pooled build could actually select from — the same
    /// accounts [`Self::finalize_transaction`] funds from, counting only UTXOs
    /// coin selection would accept.
    ///
    /// Hosts gate their amount entry on this. The wallet-level balance is a
    /// strict superset: it sums every funding account, CoinJoin included, and
    /// never consults a reservation set, so gating on it offers money the build
    /// then refuses — the shortfall surfacing as
    /// [`CorePooledInsufficientFunds`](PlatformWalletError::CorePooledInsufficientFunds)
    /// after the user has already committed to an amount.
    ///
    /// Missing sources are skipped, as in a pooled build: a wallet without a
    /// BIP32 account or without DashPay contacts still has a spendable balance.
    ///
    /// Only final coins count, those confirmed in a block or InstantSend-locked,
    /// because only they fund a build. A coin still waiting for either, the
    /// wallet's own change in the mempool included, is left out until it is
    /// final, so this can be lower than the wallet's confirmed balance.
    ///
    /// **Gross, not net of fee** — the sum a build may draw on, which is what an
    /// "available balance" line should show. A build needs `amount + fee`, so
    /// this is NOT the number to put behind a max/"send all" control: use
    /// [`Self::pooled_max_sendable`], which prices the fee off the inputs that
    /// spending it all would take.
    ///
    /// Reservations are NOT subtracted: key-wallet keeps each account's
    /// `ReservationSet` private, so reading it needs an accessor there and a pin
    /// bump. The figure is therefore optimistic by whatever another in-flight
    /// build currently holds — transient by construction, since a reservation is
    /// released when its spend is processed, on a definitive broadcast
    /// rejection, at the TTL, or on restart. The account-set mismatch this fixes
    /// is permanent, and was the whole of the shortfall in the report that
    /// prompted it (support ticket 32081: 0.0054 DASH offered as spendable
    /// against a 94 DASH balance, all of it CoinJoin).
    pub async fn pooled_spendable_balance(
        &self,
        sources: &[AccountTypePreference],
        source_index: u32,
    ) -> Result<u64, PlatformWalletError> {
        let manager = self.wallet_manager.read().await;
        let (wallet, info) = manager
            .get_wallet_and_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound("wallet not found".into()))?;
        let height = info.core_wallet.last_processed_height();

        // Same resolver, same strictness rule, as the funding path.
        let resolved = resolved_funding_accounts(
            &info.core_wallet.accounts,
            wallet,
            sources,
            source_index,
            sources.len() == 1,
        )?;

        let mut total: u64 = 0;
        for at in resolved {
            let Some(managed) = info.core_wallet.accounts.funds_account(&at) else {
                continue;
            };
            total += managed
                .spendable_utxos(height)
                .iter()
                .filter(|utxo| is_final(utxo))
                .map(|utxo| utxo.value())
                .sum::<u64>();
        }
        Ok(total)
    }

    /// The largest amount a pooled build could actually pay out, net of the fee
    /// that spending it costs — the figure a "send max" control must use.
    ///
    /// [`Self::pooled_spendable_balance`] is the gross sum a build may draw on.
    /// Entering that verbatim as an amount fails: coin selection clears its
    /// `total_available >= amount` check and then cannot cover `amount + fee`,
    /// so the shortfall this API exists to remove simply moves from the CoinJoin
    /// edge to the max-amount edge. The fee is not a rounding concern here —
    /// with `use_only_added_inputs` draining accounts hundreds of UTXOs at a
    /// time, the input count, and so the fee, runs far above dust.
    ///
    /// Computed the way "spend everything" actually builds: one output, no
    /// change, sizes from key-wallet's own [`estimate_tx_size`] and
    /// [`FeeRate`] rather than sizes re-declared here. A UTXO whose value does
    /// not cover the fee its own input adds is left out — including it would
    /// lower the answer — so this is a true maximum, not a subtraction from the
    /// gross figure.
    ///
    /// `fee_rate` defaults to [`core_fee_rate`], which is what
    /// [`core_transaction_builder`](super::fee::core_transaction_builder)
    /// starts from; pass the host's rate if it sets another one, or the answer
    /// will not match the build.
    ///
    /// A pool holding more than [`MAX_STANDARD_TX_INPUTS`] eligible UTXOs is
    /// capped at its largest that many: one transaction cannot carry the rest,
    /// so offering their value would name an amount no build could reach. Money
    /// beyond the cap is not lost, only unreachable in a single send.
    ///
    /// Only final coins are priced in, as in [`Self::pooled_spendable_balance`].
    ///
    /// One limit is still NOT modelled, and it can only make the real ceiling
    /// lower, never higher: reservations held by another in-flight build (see
    /// [`Self::pooled_spendable_balance`]).
    pub async fn pooled_max_sendable(
        &self,
        sources: &[AccountTypePreference],
        source_index: u32,
        fee_rate: Option<FeeRate>,
    ) -> Result<u64, PlatformWalletError> {
        let fee_rate = fee_rate.unwrap_or_else(core_fee_rate);
        // Per-input and per-output costs derived from key-wallet's estimator by
        // difference, so this crate never re-declares a size that could drift
        // from the one the build charges.
        let empty = estimate_tx_size(0, 1, false);
        let per_input = estimate_tx_size(1, 1, false).saturating_sub(empty);

        let manager = self.wallet_manager.read().await;
        let (wallet, info) = manager
            .get_wallet_and_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound("wallet not found".into()))?;
        let height = info.core_wallet.last_processed_height();

        let resolved = resolved_funding_accounts(
            &info.core_wallet.accounts,
            wallet,
            sources,
            source_index,
            sources.len() == 1,
        )?;

        // A UTXO earns its place only if it brings in more than its own input
        // costs at this rate; the rest are dead weight and are dropped.
        let input_cost = checked_fee(fee_rate, per_input)?;
        let mut values: Vec<u64> = Vec::new();
        for at in resolved {
            let Some(managed) = info.core_wallet.accounts.funds_account(&at) else {
                continue;
            };
            values.extend(
                managed
                    .spendable_utxos(height)
                    .iter()
                    .filter(|utxo| is_final(utxo))
                    .map(|utxo| utxo.value())
                    .filter(|value| *value > input_cost),
            );
        }
        if values.is_empty() {
            return Ok(0);
        }

        // One transaction cannot carry more inputs than the relay cap, so a pool
        // above it can only offer its largest `MAX_STANDARD_TX_INPUTS` — asking
        // for more would need a build key-wallet refuses outright.
        if values.len() > MAX_STANDARD_TX_INPUTS {
            values.sort_unstable_by(|a, b| b.cmp(a));
            values.truncate(MAX_STANDARD_TX_INPUTS);
        }

        let selected: u64 = values.iter().sum();
        // Priced the way the default BranchAndBound selector prices it: one
        // rounding per input plus one for the rest of the transaction, never a
        // single rounding over the whole thing.
        //
        // `ceil(a) + n*ceil(b) >= ceil(a + n*b)`, so the selector always needs
        // at least as much as whole-transaction arithmetic suggests. Reporting
        // the cheaper figure names an amount those inputs cannot fund under the
        // selector's own acceptance test, and it closes the gap by reaching for
        // one more UTXO — the input a pool sitting on the cap has no room for,
        // so the build fails with "too many inputs" on the very amount this
        // getter promised. At a whole number of duffs per byte the two agree;
        // a fractional rate is where they part.
        let inputs_fee = input_cost.checked_mul(values.len() as u64).ok_or_else(|| {
            PlatformWalletError::TransactionBuild(format!(
                "fee rate {} sat/kb overflows for {} inputs",
                fee_rate.as_sat_per_kb(),
                values.len()
            ))
        })?;
        let fee = checked_fee(fee_rate, empty)?
            .checked_add(inputs_fee)
            .ok_or_else(|| {
                PlatformWalletError::TransactionBuild(format!(
                    "fee rate {} sat/kb overflows for a {}-input transaction",
                    fee_rate.as_sat_per_kb(),
                    values.len()
                ))
            })?;
        let net = selected.saturating_sub(fee);

        // Covering the fee is not enough: an output below the modeled script's
        // dust threshold is rejected by standard relay policy, so offering that
        // amount as a maximum names a payment that cannot be relayed. Report
        // nothing sendable instead — the same answer an empty pool gives.
        if net < modeled_output_script().dust_value().to_sat() {
            return Ok(0);
        }
        Ok(net)
    }

    /// Consume a configured builder, atomically fund and reserve its selected
    /// inputs, then sign without holding the wallet-manager lock.
    ///
    /// Only final coins are selected, those confirmed in a block or
    /// InstantSend-locked; a coin seeded on the builder that is not final is
    /// left out as well. When the build falls short and the coins still
    /// waiting would cover it, the error is
    /// [`CoreFundsAwaitingFinality`](PlatformWalletError::CoreFundsAwaitingFinality)
    /// and not an insufficient-funds one.
    ///
    /// A seeded coin must be final twice: in the copy passed to `add_inputs`,
    /// which is what key-wallet filters on (it does not read the account's coin
    /// again), and in the account's coin at this call, which is checked before
    /// signing. So a coin that lost its confirmation after it was seeded is
    /// refused, and a coin that became final after it was seeded is refused
    /// too, until a fresh copy is seeded on a new builder. Seed just before
    /// this call.
    ///
    /// The builder keeps its own fee rate. Start it from
    /// [`core_transaction_builder`](super::fee::core_transaction_builder) to pay
    /// the wallet's Core fee rate; `TransactionBuilder::new` pays key-wallet's
    /// lower default.
    pub async fn finalize_transaction<S: TransactionSigner + ?Sized + Sync>(
        &self,
        builder: TransactionBuilder,
        sources: &[AccountTypePreference],
        source_index: u32,
        signer: &S,
    ) -> Result<SignedCoreTransaction, PlatformWalletError> {
        self.finalize_transaction_with_options(builder, sources, source_index, signer, false)
            .await
    }

    /// `reservation_only` funds through
    /// [`TransactionBuilder::add_funding_reservation_only`]: the sources take on
    /// their reservation bookkeeping but offer no candidates, so the build spends
    /// only the inputs already seeded on the builder.
    ///
    /// A caller draining an account in batches under the standard-transaction
    /// input limit needs it — ordinary funding offers the whole account on top of
    /// the batch, so every batch trips the cap and an account above it can never
    /// be drained.
    pub async fn finalize_transaction_with_options<S: TransactionSigner + ?Sized + Sync>(
        &self,
        builder: TransactionBuilder,
        // The funding sources to POOL, in order — the first supplies the
        // change address. A plain send passes [`SEND_FUNDING_SOURCES`]
        // (BIP44 + BIP32 + every DashPay receiving account); a single-element
        // list reproduces the old one-account behavior, including its strict
        // account-not-found error. `source_index` addresses the standard
        // families; DashPay set selectors span their own indices.
        sources: &[AccountTypePreference],
        source_index: u32,
        signer: &S,
        reservation_only: bool,
    ) -> Result<SignedCoreTransaction, PlatformWalletError> {
        let primary = *sources.first().ok_or_else(|| {
            PlatformWalletError::TransactionBuild("no funding sources named".into())
        })?;
        // A single-source call is an explicit request for THAT account: keep
        // the strict not-found error the one-account API had. A pooled call
        // skips missing sources (a wallet without a BIP32 account or without
        // DashPay contacts still sends) and errors only if NOTHING funds.
        let strict = sources.len() == 1;

        let (unsigned, fee, selected, paths, height, reservation_token, funding_accounts) = {
            let mut manager = self.wallet_manager.write().await;
            let (wallet, info) = manager
                .get_wallet_and_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound("wallet not found".into()))?;
            // Bound to this handle's generation, as the release is: a wallet
            // re-created under the same id since the caller last checked would
            // otherwise reserve the NEW generation's inputs under a build
            // stamped with the old one, which the generation-bound release
            // then refuses to free.
            if !Arc::ptr_eq(&info.generation, self.generation()) {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id,
                )));
            }

            let height = info.core_wallet.last_processed_height();

            // Fund from every resolved account, mirroring key-wallet's own
            // multi-source fold (`transaction_building::fund`): dedup overlapping
            // sources (funding an account twice would offer its UTXOs to
            // selection twice), collect the address→path map per contributing
            // account for the external signer, and let the FIRST source's first
            // account supply the change address. `add_funding` observes each
            // account's ReservationSet and `build_unsigned_reserved` records the
            // pooled selection AND returns the ONE token stamped onto every
            // reserved input across accounts. There is no await in this section
            // and the manager write guard prevents another finalizer
            // interleaving. The token rides in `SignedCoreTransaction` so a
            // later abandon or rejected broadcast releases *only* the inputs
            // this build still owns, even if a TTL sweep re-reserved them under
            // a new token meanwhile.
            // Final inputs are required here as well as in
            // `core_transaction_builder`, so a builder the caller made some
            // other way spends only final coins too.
            let mut builder = builder.set_current_height(height).require_final_inputs();
            // Accounts that took on this build's reservation bookkeeping, in
            // funding order — i.e. the ones a failure path must release. Under
            // `reservation_only` nothing is offered to selection at all; without
            // it these are also the accounts whose UTXOs were offered. Either
            // way this is NOT the list of accounts that end up contributing
            // inputs — selection may take nothing from most of them — so it
            // drives build-time cleanup only, and the contributor list stored on
            // the transaction is derived from the selected inputs below.
            let mut offered_accounts: Vec<AccountType> = Vec::new();
            let mut paths: HashMap<Address, DerivationPath> = HashMap::new();
            let resolved = resolved_funding_accounts(
                &info.core_wallet.accounts,
                wallet,
                sources,
                source_index,
                strict,
            )?;
            for at in resolved {
                // `resolved_funding_accounts` already dropped anything missing
                // from either half, so this destructure is defensive only —
                // the `continue` is not a reachable skip.
                let (Some(account), Some(managed)) = (
                    wallet.accounts.account_of_type(at),
                    info.core_wallet.accounts.funds_account_mut(&at),
                ) else {
                    continue;
                };
                for utxo in managed.utxos.values() {
                    if let Some(path) = managed.address_derivation_path(&utxo.address) {
                        paths.insert(utxo.address.clone(), path);
                    }
                }
                builder = if reservation_only {
                    builder.add_funding_reservation_only(managed, account)
                } else {
                    builder.add_funding(managed, account)
                };
                offered_accounts.push(at);
            }
            if offered_accounts.is_empty() {
                return Err(PlatformWalletError::WalletNotFound(format!(
                    "no funding account of any named source at index {source_index}"
                )));
            }

            let funding_context = if strict {
                FundingContext::Single {
                    preference: primary,
                    index: source_index,
                }
            } else {
                FundingContext::Pooled(sources)
            };
            let (unsigned, fee, reservation_token) = builder
                .build_unsigned_reserved()
                .map_err(|error| map_builder_error(error, funding_context))?;

            // Release across every contributing account on the error paths
            // below: the pooled reservation lives per account under the one
            // token, and we are still inside the write guard (no sweep can
            // interleave), so the plain by-outpoint release is exact.
            macro_rules! release_all {
                ($accounts:expr, $collection:expr, $unsigned:expr) => {
                    for at in $accounts.iter() {
                        if let Some(managed) = $collection.funds_account_mut(at) {
                            managed.release_reservation($unsigned);
                        }
                    }
                };
            }

            // Refuse a selection that picked an input pinned by an IN-FLIGHT
            // BROADCAST. A pinned input is normally still reserved and never
            // reaches selection; getting here means this build's own
            // selection swept that dispatch's aged reservation (catch-up
            // advanced the clock past key-wallet's TTL while the dispatch
            // was suspended pre-submission) and re-reserved the input under
            // our token. Completing this build would race the pinned,
            // already-signed transaction on the wire — the double-spend the
            // dispatch-side age guard exists to prevent
            // (`WalletGeneration::pin_in_broadcast`). Still under the write
            // guard, so the check is atomic with our reservation and the
            // release is exact.
            //
            // The refusal is TYPED (`InputMidBroadcast`, carrying the
            // conflicting outpoint) rather than a build-failure string: the
            // request itself is sound and can be re-attempted once the fenced
            // dispatch's outcome is reconciled (see the variant docs for the
            // duplicate-payment hazard in "retry unchanged"), and callers
            // should not have to substring-match prose to tell it apart.
            if let Some(outpoint) = info.generation.in_broadcast_conflict(&unsigned) {
                release_all!(offered_accounts, info.core_wallet.accounts, &unsigned);
                return Err(PlatformWalletError::InputMidBroadcast { outpoint });
            }

            // Map every selected input back to the account that owns it. That
            // mapping — not the offered list — is what the transaction carries:
            // selection routinely takes nothing from most offered sources, and
            // a `funding_accounts` naming every contact would make release and
            // registry bookkeeping scale with the address book while claiming
            // contributions that never happened.
            let mut contributors: Vec<AccountType> = Vec::new();
            let selected: Vec<Utxo> = match unsigned
                .input
                .iter()
                .map(|input| {
                    offered_accounts
                        .iter()
                        .find_map(|at| {
                            let utxo =
                                info.core_wallet.accounts.funds_account(at).and_then(
                                    |managed| managed.utxos.get(&input.previous_output),
                                )?;
                            Some((*at, utxo.clone()))
                        })
                        .map(|(at, utxo)| {
                            if !contributors.contains(&at) {
                                contributors.push(at);
                            }
                            utxo
                        })
                        .ok_or_else(|| {
                            PlatformWalletError::TransactionBuild(format!(
                                "selected input {} is no longer in any funding account",
                                input.previous_output
                            ))
                        })
                })
                .collect::<Result<_, _>>()
            {
                Ok(selected) => selected,
                Err(error) => {
                    release_all!(offered_accounts, info.core_wallet.accounts, &unsigned);
                    return Err(error);
                }
            };
            // `selected` holds the account's coins as they are now. A coin
            // seeded on the builder passed key-wallet's finality filter on the
            // flags its copy was made with; if the account's coin has lost its
            // confirmation since (a reorg put its transaction back in the
            // mempool without a lock), refuse here, before anything is signed.
            let waiting: u64 = selected
                .iter()
                .filter(|utxo| !is_final(utxo))
                .map(|utxo| utxo.value())
                .sum();
            if waiting > 0 {
                release_all!(offered_accounts, info.core_wallet.accounts, &unsigned);
                return Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting });
            }
            // Duplicate prevouts make a transaction invalid (Core rejects it),
            // and additive funding is the shape that can produce them — an
            // outpoint seeded by `add_inputs` that a funding account also
            // offers. `add_funding` filters those (rust-dashcore#931); this
            // asserts the invariant here too rather than handing a signer, and
            // then the network, a transaction that cannot confirm.
            let mut prevouts: HashSet<OutPoint> = HashSet::new();
            if let Some(duplicate) = unsigned
                .input
                .iter()
                .find(|input| !prevouts.insert(input.previous_output))
            {
                let error = PlatformWalletError::TransactionBuild(format!(
                    "built transaction spends {} twice",
                    duplicate.previous_output
                ));
                release_all!(offered_accounts, info.core_wallet.accounts, &unsigned);
                return Err(error);
            }
            // The per-account path collection above covered every UTXO offered
            // to selection, so every selected input's address must be present.
            if let Some(missing) = selected
                .iter()
                .find(|utxo| !paths.contains_key(&utxo.address))
            {
                let error = PlatformWalletError::TransactionBuild(format!(
                    "no derivation path for selected input address {}",
                    missing.address
                ));
                release_all!(offered_accounts, info.core_wallet.accounts, &unsigned);
                return Err(error);
            }

            (
                unsigned,
                fee,
                selected,
                paths,
                height,
                reservation_token,
                contributors,
            )
        };

        let signed = match signer
            .sign_tx(unsigned.clone(), selected, move |address| {
                paths.get(&address).cloned()
            })
            .await
        {
            Ok(signed) => signed,
            Err(error) => {
                // Signing awaited an (external) signer with the manager lock
                // dropped, so key-wallet's TTL sweep could have reclaimed this
                // build's reservation and a concurrent build re-taken the same
                // inputs under a new token. Release owner-guarded so we free
                // only what this build still owns.
                self.release_transaction_reservation(
                    &funding_accounts,
                    &unsigned,
                    reservation_token,
                )
                .await;
                return Err(PlatformWalletError::TransactionBuild(error.to_string()));
            }
        };

        Ok(SignedCoreTransaction {
            transaction: signed,
            fee,
            funding_accounts,
            reservation_height: height,
            reservation_token,
            // Capture the finalizing wallet's generation identity so the
            // deferred registry can refuse to bind this payment to any other
            // wallet.
            origin_generation: Arc::clone(self.generation()),
        })
    }

    /// Release a finalized transaction that the caller has chosen not to send.
    ///
    /// # Reservation age guard
    ///
    /// This is the abandon/free arm of the finalized-transaction handle —
    /// including the FFI broadcast/abandon *failure* paths (invalid or
    /// wrong-generation wallet handle) that route their cleanup here, and the
    /// host-language deinit/GC backstop
    /// (`core_wallet_signed_transaction_free`). A pinned handle can reach it
    /// long after `finalize`, so it honors the **same** age bound as
    /// [`broadcast_finalized_transaction`](Self::broadcast_finalized_transaction),
    /// off the same shared [`reservation_expired`] predicate and the same
    /// `last_processed_height` clock.
    ///
    /// With the build's owner token present the release is owner-guarded
    /// (`release_reservation_if_owner`), which is safe at ANY age: it frees the
    /// inputs only while this build still owns them and no-ops once key-wallet's
    /// TTL sweep or a re-reservation transferred ownership. Between
    /// [`RESERVATION_MAX_AGE_BLOCKS`](crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS)
    /// and the TTL the reservation is typically STILL this build's, so an aged
    /// abandon must still release — skipping would strand the inputs for
    /// several more blocks while the host has already discarded the payment.
    /// Only a token-less build (never reached on the funded finalize path)
    /// honours the age bound and skips: its only release primitive is the
    /// unguarded by-outpoint form, which after a sweep could free a newer
    /// build's reservation. This mirrors the deferred registry's
    /// `reconcile_removed_entry` policy exactly.
    pub async fn abandon_transaction(&self, transaction: &SignedCoreTransaction) {
        if transaction.reservation_token.is_none()
            && reservation_expired(
                transaction.reservation_height,
                self.last_processed_height().await,
            )
        {
            // Aged, and no owner token to guard the release: the outpoint may
            // have been swept and re-reserved by an unrelated build. Leave it
            // for key-wallet's TTL; releasing by outpoint could free that newer
            // reservation.
            return;
        }
        self.release_transaction_reservation(
            &transaction.funding_accounts,
            &transaction.transaction,
            transaction.reservation_token,
        )
        .await;
    }

    /// Release the funding reservation `transaction` holds, bound to this
    /// handle's own wallet *generation*.
    ///
    /// `token` is the [`ReservationToken`] the build stamped onto the inputs
    /// (`SignedCoreTransaction::reservation_token`). When present the release is
    /// *owner-guarded* — it frees only inputs still owned by that token, so a
    /// reservation key-wallet's TTL swept and a concurrent build re-took is left
    /// untouched. When `None` (the build reserved
    /// nothing) it falls back to the unconditional by-outpoint release; that
    /// path is never reached for a funded finalize, which always reserves.
    pub(crate) async fn release_transaction_reservation(
        &self,
        // Every account the build funded from — the pooled reservation lives
        // per account under the one `token`, so each must reconcile.
        accounts: &[AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
    ) {
        // Validate the generation AND mutate the `ReservationSet` under one
        // manager-lock hold. `ReservationSet::release` removes an outpoint
        // unconditionally, and it is reached via `wallet_id` — an identity that a
        // remove-then-recreate under the same id preserves. Between a token's
        // generation validation and this cleanup the wallet could therefore have
        // been re-created, and an unguarded release-by-outpoint could then free
        // the NEW generation's reservation on the same input.
        //
        // Binding the release to this handle's own generation closes that
        // window: the wallet registered under `wallet_id` is the same generation
        // as `self` iff their per-generation balance `Arc`s are pointer-equal
        // (`wallet_id` + the shared manager `Arc` are both preserved across a
        // recreation; only the balance `Arc` is fresh — the same identity
        // `is_same_generation` uses). A read lock is enough and makes this atomic
        // against recreation: a recreate needs the manager *write* lock, so it
        // cannot interleave between the pointer check and the release below.
        let manager = self.wallet_manager.read().await;
        let Some(info) = manager.get_wallet_info(&self.wallet_id) else {
            tracing::warn!(
                wallet_id = %hex::encode(self.wallet_id),
                ?accounts,
                "could not release finalized Core transaction reservation: wallet not found"
            );
            return;
        };
        if !Arc::ptr_eq(&info.generation, self.generation()) {
            // The wallet under this id is a different (re-created) generation:
            // releasing by outpoint could free ITS reservation. Leave it — the
            // original generation's reservation ceased to exist with it.
            tracing::warn!(
                wallet_id = %hex::encode(self.wallet_id),
                ?accounts,
                "skipping reservation release: wallet was re-created under the same id \
                 (different generation) since the token was minted"
            );
            return;
        }
        for at in accounts {
            match info.core_wallet.accounts.funds_account(at) {
                // Owner-guarded when the build stamped a token: even within this
                // generation, a TTL sweep between build and release could have
                // re-reserved the same outpoints under a new token, and an
                // unconditional release would free that newer reservation. With
                // the token key-wallet frees only inputs this build still owns
                // in THIS account's set. `None` (no reservation taken) falls
                // back to the unconditional release.
                Some(managed) => match token {
                    Some(token) => managed.release_reservation_if_owner(transaction, token),
                    None => managed.release_reservation(transaction),
                },
                None => tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    account = %at,
                    "could not release finalized Core transaction reservation: account not found"
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests;
