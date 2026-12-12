//! Atomic Core transaction finalization.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use dashcore::{Address, OutPoint, PubkeyHash, ScriptBuf, Transaction};
use key_wallet::account::AccountType;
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

use super::{CoreWallet, WalletGeneration};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::reservations::reservation_expired;
use crate::PlatformWalletError;

/// What funded (or failed to fund) a build, for attributing a shortfall.
enum FundingContext<'a> {
    Single {
        preference: AccountTypePreference,
        index: u32,
    },
    Pooled(&'a [AccountTypePreference]),
}

fn map_builder_error(error: BuilderError, context: FundingContext<'_>) -> PlatformWalletError {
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
    reservation_token: Option<ReservationToken>,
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

    pub(crate) fn origin_generation(&self) -> &Arc<WalletGeneration> {
        &self.origin_generation
    }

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
        _ => return preference.account_type(source_index).into_iter().collect(),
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
    /// One limit is still NOT modelled, and it can only make the real ceiling
    /// lower, never higher: reservations held by another in-flight build (see
    /// [`Self::pooled_spendable_balance`]).
    pub async fn pooled_max_sendable(
        &self,
        sources: &[AccountTypePreference],
        source_index: u32,
        fee_rate: Option<FeeRate>,
    ) -> Result<u64, PlatformWalletError> {
        let fee_rate = fee_rate.unwrap_or_else(FeeRate::normal);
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
                    .map(|utxo| utxo.value())
                    .filter(|value| *value > input_cost),
            );
        }
        if values.is_empty() {
            return Ok(0);
        }

        if values.len() > MAX_STANDARD_TX_INPUTS {
            values.sort_unstable_by(|a, b| b.cmp(a));
            values.truncate(MAX_STANDARD_TX_INPUTS);
        }

        let selected: u64 = values.iter().sum();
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

        if net < modeled_output_script().dust_value().to_sat() {
            return Ok(0);
        }
        Ok(net)
    }

    /// Consume a configured builder, atomically fund and reserve its selected
    /// inputs, then sign without holding the wallet-manager lock.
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
        sources: &[AccountTypePreference],
        source_index: u32,
        signer: &S,
        reservation_only: bool,
    ) -> Result<SignedCoreTransaction, PlatformWalletError> {
        let primary = *sources.first().ok_or_else(|| {
            PlatformWalletError::TransactionBuild("no funding sources named".into())
        })?;
        let strict = sources.len() == 1;

        let (unsigned, fee, selected, paths, height, reservation_token, funding_accounts) = {
            let mut manager = self.wallet_manager.write().await;
            let (wallet, info) = manager
                .get_wallet_and_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound("wallet not found".into()))?;
            if !Arc::ptr_eq(&info.generation, self.generation()) {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id,
                )));
            }

            let height = info.core_wallet.last_processed_height();

            let mut builder = builder.set_current_height(height);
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
    pub(crate) async fn release_transaction_reservation(
        &self,
        accounts: &[AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
    ) {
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
