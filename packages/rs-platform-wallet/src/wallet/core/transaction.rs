//! Atomic Core transaction finalization, spendable balance/max estimation, and
//! reservation cleanup.
//!
//! Funding and reservation run in one synchronous critical section under the
//! wallet-manager write lock; signing runs only after the lock is dropped.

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
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::reservations::{release_in_accounts, release_reservations, reservation_expired};
use crate::PlatformWalletError;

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

/// Maps `BuilderError::FundsAwaitingFinality` to `PlatformWalletError::CoreFundsAwaitingFinality`.
pub(crate) fn funds_awaiting_finality(error: &BuilderError) -> Option<PlatformWalletError> {
    match error {
        BuilderError::FundsAwaitingFinality { waiting } => {
            Some(PlatformWalletError::CoreFundsAwaitingFinality { waiting: *waiting })
        }
        _ => None,
    }
}

fn is_final(utxo: &Utxo) -> bool {
    utxo.is_confirmed || utxo.is_instantlocked
}

/// Checked mirror of `FeeRate::calculate_fee` so host-supplied rates never overflow/abort.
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

/// RAII rollback guard releasing freshly reserved outpoints across all offered
/// accounts if post-selection validation fails or unwinds inside the write lock.
struct ReservationRollbackGuard<'a> {
    accounts: &'a ManagedAccountCollection,
    offered: &'a [AccountType],
    tx: &'a Transaction,
    armed: bool,
}

impl<'a> ReservationRollbackGuard<'a> {
    fn new(
        accounts: &'a ManagedAccountCollection,
        offered: &'a [AccountType],
        tx: &'a Transaction,
    ) -> Self {
        Self {
            accounts,
            offered,
            tx,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ReservationRollbackGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            release_in_accounts(self.accounts, self.offered, self.tx, None, None);
        }
    }
}

/// Validate a freshly built unsigned transaction inside the write lock, returning
/// `(selected_utxos, contributing_accounts)`.
fn validate_built_selection(
    info: &PlatformWalletInfo,
    offered_accounts: &[AccountType],
    unsigned: &Transaction,
    paths: &HashMap<Address, DerivationPath>,
) -> Result<(Vec<Utxo>, Vec<AccountType>), PlatformWalletError> {
    if let Some(outpoint) = info.generation.in_broadcast_conflict(unsigned) {
        return Err(PlatformWalletError::InputMidBroadcast { outpoint });
    }

    let mut contributors: Vec<AccountType> = Vec::new();
    let selected: Vec<Utxo> = unsigned
        .input
        .iter()
        .map(|input| {
            let (at, utxo) = offered_accounts
                .iter()
                .find_map(|at| {
                    info.core_wallet
                        .accounts
                        .funds_account(at)
                        .and_then(|m| m.utxos.get(&input.previous_output))
                        .map(|u| (*at, u.clone()))
                })
                .ok_or_else(|| {
                    PlatformWalletError::TransactionBuild(format!(
                        "selected input {} is no longer in any funding account",
                        input.previous_output
                    ))
                })?;
            if !contributors.contains(&at) {
                contributors.push(at);
            }
            Ok(utxo)
        })
        .collect::<Result<_, PlatformWalletError>>()?;

    let waiting: u64 = selected
        .iter()
        .filter(|utxo| !is_final(utxo))
        .map(|utxo| utxo.value())
        .sum();
    if waiting > 0 {
        return Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting });
    }

    let mut prevouts: HashSet<OutPoint> = HashSet::with_capacity(unsigned.input.len());
    if let Some(duplicate) = unsigned
        .input
        .iter()
        .find(|input| !prevouts.insert(input.previous_output))
    {
        return Err(PlatformWalletError::TransactionBuild(format!(
            "built transaction spends {} twice",
            duplicate.previous_output
        )));
    }

    if let Some(missing) = selected.iter().find(|u| !paths.contains_key(&u.address)) {
        return Err(PlatformWalletError::TransactionBuild(format!(
            "no derivation path for selected input address {}",
            missing.address
        )));
    }

    Ok((selected, contributors))
}

/// Signed Core transaction whose selected inputs remain reserved until broadcast,
/// explicit abandon, sync observation, or TTL reclaim. Deliberately not `Clone`
/// to enforce unique reservation ownership.
#[derive(Debug)]
pub struct SignedCoreTransaction {
    transaction: Transaction,
    fee: u64,
    funding_accounts: Vec<AccountType>,
    /// `last_processed_height` captured in the funding critical section before signing.
    reservation_height: u32,
    reservation_token: Option<ReservationToken>,
    /// Generation marker of the finalizing wallet; validated by `SignedPaymentRegistry::register`.
    origin_generation: Arc<WalletGeneration>,
}

impl SignedCoreTransaction {
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    pub fn fee(&self) -> u64 {
        self.fee
    }

    /// Contributing accounts in funding order (first supplied change).
    pub fn funding_accounts(&self) -> &[AccountType] {
        &self.funding_accounts
    }

    /// `last_processed_height` captured when the funding reservation was stamped.
    pub fn reservation_height(&self) -> u32 {
        self.reservation_height
    }

    /// Key-wallet owner token stamped onto the funding inputs (`None` if nothing reserved).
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

pub(crate) struct RegisteredPaymentParts {
    pub(crate) transaction: Transaction,
    pub(crate) funding_accounts: Vec<AccountType>,
    pub(crate) reservation_height: u32,
    pub(crate) reservation_token: Option<ReservationToken>,
}

#[cfg(any(test, feature = "test-utils"))]
impl SignedCoreTransaction {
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

/// Default pooled funding sources for plain sends: BIP44 (supplies change),
/// BIP32, and all DashPay receiving accounts. Excludes CoinJoin and watch-only
/// external contact accounts.
pub const SEND_FUNDING_SOURCES: [AccountTypePreference; 3] = [
    AccountTypePreference::BIP44,
    AccountTypePreference::BIP32,
    AccountTypePreference::AllDashpayReceivingFunds,
];

/// Default pooled funding sources for asset locks (same pool as [`SEND_FUNDING_SOURCES`]).
pub const ASSET_LOCK_FUNDING_SOURCES: [AccountTypePreference; 3] = SEND_FUNDING_SOURCES;

/// Resolve deduplicated concrete funding accounts present on both `wallet` and
/// `accounts`, in funding order. When `strict`, a missing single source errors.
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
            Some(preference) => format!("wallet account {preference:?} #{source_index} not found"),
            None => format!("no funding source named for #{source_index}"),
        }));
    }
    Ok(resolved)
}

/// Expand one `AccountTypePreference` at `source_index` into concrete `AccountType`s.
pub(crate) fn resolve_source_accounts(
    accounts: &ManagedAccountCollection,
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

/// Mirrors key-wallet's private standard-transaction input cap (pinned by test).
const MAX_STANDARD_TX_INPUTS: usize = 500;

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// Collect values of all final spendable UTXOs across the resolved funding sources.
    async fn final_spendable_values(
        &self,
        sources: &[AccountTypePreference],
        source_index: u32,
    ) -> Result<Vec<u64>, PlatformWalletError> {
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
        let mut values = Vec::new();
        for at in resolved {
            if let Some(managed) = info.core_wallet.accounts.funds_account(&at) {
                values.extend(
                    managed
                        .spendable_utxos(height)
                        .iter()
                        .filter(|utxo| is_final(utxo))
                        .map(|utxo| utxo.value()),
                );
            }
        }
        Ok(values)
    }

    /// Gross spendable balance of final (confirmed or InstantSend-locked) coins
    /// across `sources`, matching [`Self::finalize_transaction`]'s account set.
    /// Does not subtract fees or in-flight reservations.
    pub async fn pooled_spendable_balance(
        &self,
        sources: &[AccountTypePreference],
        source_index: u32,
    ) -> Result<u64, PlatformWalletError> {
        Ok(self
            .final_spendable_values(sources, source_index)
            .await?
            .into_iter()
            .sum())
    }

    /// Maximum net sendable amount (one P2PKH output, no change) across `sources`
    /// at `fee_rate` (default [`core_fee_rate`]), excluding unprofitable UTXOs,
    /// capping at [`MAX_STANDARD_TX_INPUTS`], and returning `0` if net < dust.
    pub async fn pooled_max_sendable(
        &self,
        sources: &[AccountTypePreference],
        source_index: u32,
        fee_rate: Option<FeeRate>,
    ) -> Result<u64, PlatformWalletError> {
        let fee_rate = fee_rate.unwrap_or_else(core_fee_rate);
        let empty = estimate_tx_size(0, 1, false);
        let per_input = estimate_tx_size(1, 1, false).saturating_sub(empty);

        let mut values = self.final_spendable_values(sources, source_index).await?;
        let input_cost = checked_fee(fee_rate, per_input)?;
        values.retain(|&value| value > input_cost);
        if values.is_empty() {
            return Ok(0);
        }
        if values.len() > MAX_STANDARD_TX_INPUTS {
            values.sort_unstable_by(|a, b| b.cmp(a));
            values.truncate(MAX_STANDARD_TX_INPUTS);
        }

        let selected: u64 = values.iter().sum();
        // Match BranchAndBound's per-input rounding so fractional rates stay buildable at the cap.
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

    /// Consume `builder`, atomically fund and reserve final inputs across
    /// `sources` under the write lock, then sign outside the lock.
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

    /// Like [`finalize_transaction`](Self::finalize_transaction); when
    /// `reservation_only` is true, attaches reservation bookkeeping without
    /// offering account UTXOs (spends only inputs already seeded on `builder`).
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
            let mut builder = builder.set_current_height(height).require_final_inputs();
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

            let info_ref: &PlatformWalletInfo = info;
            let mut rollback = ReservationRollbackGuard::new(
                &info_ref.core_wallet.accounts,
                &offered_accounts,
                &unsigned,
            );
            let (selected, contributors) =
                validate_built_selection(info_ref, &offered_accounts, &unsigned, &paths)?;
            rollback.disarm();
            drop(rollback);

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

    /// Release a finalized transaction the caller chose not to send.
    /// Owner-guarded releases run at any age; token-less builds skip once expired.
    pub async fn abandon_transaction(&self, transaction: &SignedCoreTransaction) {
        self.release_if_unexpired(
            &transaction.funding_accounts,
            &transaction.transaction,
            transaction.reservation_token,
            transaction.reservation_height,
        )
        .await;
    }

    /// Shared cleanup policy for `abandon_transaction`, stale-broadcast cleanup,
    /// and `SignedPaymentRegistry::reconcile_removed_entry`.
    pub(crate) async fn release_if_unexpired(
        &self,
        accounts: &[AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
        reservation_height: u32,
    ) {
        if token.is_none()
            && reservation_expired(reservation_height, self.last_processed_height().await)
        {
            return;
        }
        self.release_transaction_reservation(accounts, transaction, token)
            .await;
    }

    /// Generation-bound, owner-guarded reservation release across `accounts`.
    pub(crate) async fn release_transaction_reservation(
        &self,
        accounts: &[AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
    ) {
        release_reservations(
            &self.wallet_manager,
            &self.wallet_id,
            Some(self.generation()),
            accounts,
            transaction,
            token,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSignature};
    use dashcore::{Address as DashAddress, Network, OutPoint, Transaction};
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::signer::{Signer, SignerMethod};
    use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
    use key_wallet::wallet::managed_wallet_info::fee::{estimate_tx_size, FeeRate};
    use key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder;
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::{DerivationPath, Utxo};
    use tokio::sync::Barrier;

    use super::{modeled_output_script, MAX_STANDARD_TX_INPUTS};
    use crate::broadcaster::TransactionBroadcaster;
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::test_support::{
        funded_wallet_manager_with_outputs, wallet_manager_with_registered_collateral, WalletSigner,
    };
    use crate::wallet::core::test_helpers::{
        accepting_core, accepting_core_with_outputs, core_wallet, funded_coinjoin_core,
        funded_contact_core, funded_core, funded_dual_core, payment_builder, standard_preference,
        DEFAULT_PAYMENT_AMOUNT,
    };
    use crate::wallet::core::{
        core_fee_rate, core_transaction_builder, CoreWallet, WalletGeneration,
    };
    use crate::{PlatformWalletError, SEND_FUNDING_SOURCES};

    const BIP44: [AccountTypePreference; 1] = [AccountTypePreference::BIP44];
    const DASH: u64 = 100_000_000;
    const SPARE: u64 = 5 * DASH;

    fn spend_inputs(tx: &Transaction) -> Vec<OutPoint> {
        tx.input.iter().map(|i| i.previous_output).collect()
    }

    fn largest_first_send(amount: u64) -> TransactionBuilder {
        core_transaction_builder()
            .set_selection_strategy(SelectionStrategy::LargestFirst)
            .add_output(&DashAddress::dummy(Network::Testnet, 90), amount)
    }

    async fn collateral_core() -> (
        CoreWallet<ScriptedBroadcaster>,
        WalletSigner,
        OutPoint,
        OutPoint,
    ) {
        let (manager, wallet_id, generation, signer, collateral, spare) =
            wallet_manager_with_registered_collateral(StandardAccountType::BIP44Account, SPARE)
                .await;
        let core = core_wallet(
            manager,
            wallet_id,
            Arc::new(ScriptedBroadcaster::accepting()),
            generation,
        );
        (core, signer, collateral, spare)
    }

    async fn set_coin_finality<B: TransactionBroadcaster>(
        core: &CoreWallet<B>,
        value: u64,
        is_confirmed: bool,
        is_instantlocked: bool,
    ) -> Utxo {
        let mut manager = core.wallet_manager.write().await;
        let info = manager
            .get_wallet_info_mut(&core.wallet_id())
            .expect("wallet present");
        let utxo = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account")
            .utxos
            .values_mut()
            .find(|u| u.value() == value)
            .expect("coin of that value");
        utxo.is_confirmed = is_confirmed;
        utxo.is_instantlocked = is_instantlocked;
        utxo.clone()
    }

    struct FailingSigner;

    #[async_trait]
    impl Signer for FailingSigner {
        type Error = &'static str;

        fn supported_methods(&self) -> &[SignerMethod] {
            &[SignerMethod::Digest]
        }

        async fn sign_ecdsa(
            &self,
            _path: &DerivationPath,
            _sighash: [u8; 32],
        ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
            Err("intentional signer failure")
        }

        async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
            Err("intentional signer failure")
        }
    }

    #[tokio::test]
    async fn pooled_send_spans_families_and_contacts_and_abandon_releases_all() {
        let (core, signer) = funded_dual_core(&[700_000], &[700_000]).await;
        let fin = core
            .finalize_transaction(
                payment_builder(40, DEFAULT_PAYMENT_AMOUNT),
                &SEND_FUNDING_SOURCES,
                0,
                &signer,
            )
            .await
            .expect("pooled finalize spans both standard families");
        assert_eq!(fin.funding_accounts().len(), 2);
        assert!(fin.transaction().input.len() >= 2);
        core.abandon_transaction(&fin).await;
        let rebuilt = core
            .finalize_transaction(
                payment_builder(41, DEFAULT_PAYMENT_AMOUNT),
                &SEND_FUNDING_SOURCES,
                0,
                &signer,
            )
            .await
            .expect("abandon releases all pooled reservations");
        core.abandon_transaction(&rebuilt).await;

        // DashPay contact funds are pooled, signed, and released; unselected BIP32 omitted.
        let (contact_core, contact_signer, contact_account) =
            funded_contact_core(&[700_000], &[700_000]).await;
        let fin = contact_core
            .finalize_transaction(
                payment_builder(60, DEFAULT_PAYMENT_AMOUNT),
                &SEND_FUNDING_SOURCES,
                0,
                &contact_signer,
            )
            .await
            .expect("pooled finalize reaches contact funds");
        assert!(fin.funding_accounts().contains(&contact_account));
        assert!(fin
            .transaction()
            .input
            .iter()
            .all(|i| !i.script_sig.is_empty()));
        assert!(!fin.funding_accounts().contains(&AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP32Account,
        }));
        contact_core.abandon_transaction(&fin).await;
        let rebuilt = contact_core
            .finalize_transaction(
                payment_builder(61, DEFAULT_PAYMENT_AMOUNT),
                &SEND_FUNDING_SOURCES,
                0,
                &contact_signer,
            )
            .await
            .expect("abandon releases contact reservation");
        contact_core.abandon_transaction(&rebuilt).await;
    }

    #[tokio::test]
    async fn single_source_missing_account_and_pooled_balance_rules() {
        let (core, signer) = funded_dual_core(&[700_000], &[700_000]).await;
        assert!(matches!(
            core.finalize_transaction(
                payment_builder(50, DEFAULT_PAYMENT_AMOUNT),
                &BIP44,
                7,
                &signer
            )
            .await,
            Err(PlatformWalletError::WalletNotFound(_))
        ));
        assert!(matches!(
            core.pooled_spendable_balance(&BIP44, 7).await,
            Err(PlatformWalletError::WalletNotFound(_))
        ));
        assert_eq!(
            core.pooled_spendable_balance(&SEND_FUNDING_SOURCES, 0)
                .await
                .unwrap(),
            1_400_000
        );
        assert_eq!(
            core.pooled_spendable_balance(&BIP44, 0).await.unwrap(),
            700_000
        );

        let (contact_core, _, _) = funded_contact_core(&[700_000], &[700_000]).await;
        assert_eq!(
            contact_core
                .pooled_spendable_balance(&SEND_FUNDING_SOURCES, 0)
                .await
                .unwrap(),
            1_400_000
        );

        let (cj_core, _) = funded_coinjoin_core().await;
        assert_eq!(
            cj_core
                .pooled_spendable_balance(&SEND_FUNDING_SOURCES, 0)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn pooled_max_sendable_handles_fees_unprofitable_dust_overflow_and_dust_threshold() {
        let (core, signer) = funded_dual_core(&[700_000], &[700_000]).await;
        let gross = core
            .pooled_spendable_balance(&SEND_FUNDING_SOURCES, 0)
            .await
            .unwrap();
        let max = core
            .pooled_max_sendable(&SEND_FUNDING_SOURCES, 0, None)
            .await
            .unwrap();
        assert!(max < gross);
        assert!(core
            .finalize_transaction(
                payment_builder(70, gross),
                &SEND_FUNDING_SOURCES,
                0,
                &signer
            )
            .await
            .is_err());
        let fin = core
            .finalize_transaction(payment_builder(71, max), &SEND_FUNDING_SOURCES, 0, &signer)
            .await
            .expect("max sendable builds");
        assert_eq!(fin.transaction().input.len(), 2);
        core.abandon_transaction(&fin).await;

        // Unprofitable dust UTXO adds to gross balance but not to max sendable.
        let (with_dust, _) = funded_dual_core(&[700_000, 100], &[700_000]).await;
        assert_eq!(
            with_dust
                .pooled_spendable_balance(&SEND_FUNDING_SOURCES, 0)
                .await
                .unwrap(),
            1_400_100
        );
        assert_eq!(
            with_dust
                .pooled_max_sendable(&SEND_FUNDING_SOURCES, 0, None)
                .await
                .unwrap(),
            max
        );

        // Overflowing fee rate errors cleanly; max representable rate computes 0.
        let (ov_core, _) = accepting_core_with_outputs(&[10_000_000]).await;
        assert!(matches!(
            ov_core
                .pooled_max_sendable(&BIP44, 0, Some(FeeRate::new(u64::MAX)))
                .await,
            Err(PlatformWalletError::TransactionBuild(_))
        ));
        let per_input =
            estimate_tx_size(1, 1, false).saturating_sub(estimate_tx_size(0, 1, false)) as u64;
        assert_eq!(
            ov_core
                .pooled_max_sendable(&BIP44, 0, Some(FeeRate::new(u64::MAX / per_input)))
                .await
                .unwrap(),
            0
        );

        // Net output below dust threshold reports 0; exact dust threshold reports dust.
        let fee = core_fee_rate().calculate_fee(estimate_tx_size(1, 1, false));
        let dust = modeled_output_script().dust_value().to_sat();
        let (below_dust, _) = accepting_core_with_outputs(&[dust + fee - 1]).await;
        let (at_dust, _) = accepting_core_with_outputs(&[dust + fee]).await;
        assert_eq!(
            below_dust
                .pooled_max_sendable(&BIP44, 0, None)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            at_dust.pooled_max_sendable(&BIP44, 0, None).await.unwrap(),
            dust
        );
    }

    #[tokio::test]
    async fn pooled_max_sendable_respects_input_cap_and_fractional_fee_rate() {
        // Fractional rate at cap: extra 575-duff UTXO must not be pulled as input #501.
        let mut frac_outputs = vec![10_000u64; MAX_STANDARD_TX_INPUTS];
        frac_outputs.push(575);
        let (frac_core, frac_signer) = accepting_core_with_outputs(&frac_outputs).await;
        let rate = FeeRate::new(1001);
        let frac_max = frac_core
            .pooled_max_sendable(&BIP44, 0, Some(rate))
            .await
            .unwrap();
        assert!(frac_max > 0);
        frac_core
            .finalize_transaction(
                payment_builder(81, frac_max).set_fee_rate(rate),
                &BIP44,
                0,
                &frac_signer,
            )
            .await
            .expect("fractional max builds");

        // Cap at default rate: uncapped fails with Too many inputs, capped fills exactly 500.
        let cap_outputs = vec![1_000_000u64; MAX_STANDARD_TX_INPUTS + 1];
        let (cap_core, cap_signer) = accepting_core_with_outputs(&cap_outputs).await;
        let gross = cap_core.pooled_spendable_balance(&BIP44, 0).await.unwrap();
        assert_eq!(gross, 1_000_000 * (MAX_STANDARD_TX_INPUTS as u64 + 1));
        let max = cap_core.pooled_max_sendable(&BIP44, 0, None).await.unwrap();
        let uncapped_max = gross
            - core_fee_rate().calculate_fee(estimate_tx_size(MAX_STANDARD_TX_INPUTS + 1, 1, false));
        assert!(uncapped_max > max);
        match cap_core
            .finalize_transaction(payment_builder(80, uncapped_max), &BIP44, 0, &cap_signer)
            .await
        {
            Err(PlatformWalletError::TransactionBuild(msg)) => {
                assert!(msg.contains("Too many inputs"), "{msg}");
            }
            other => panic!("expected Too many inputs, got {other:?}"),
        }
        let fin = cap_core
            .finalize_transaction(payment_builder(81, max), &BIP44, 0, &cap_signer)
            .await
            .expect("capped max builds");
        assert_eq!(fin.transaction().input.len(), MAX_STANDARD_TX_INPUTS);
        cap_core.abandon_transaction(&fin).await;
    }

    #[tokio::test]
    async fn should_reserve_nothing_when_finalizing_from_recreated_generation() {
        let (manager, wallet_id, generation, signer) =
            funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[1_200_000])
                .await;
        let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
        let stale = core_wallet(
            Arc::clone(&manager),
            wallet_id,
            Arc::clone(&broadcaster),
            generation,
        );
        let fresh_gen = Arc::new(WalletGeneration::new());
        manager
            .write()
            .await
            .get_wallet_and_info_mut(&wallet_id)
            .unwrap()
            .1
            .generation = Arc::clone(&fresh_gen);

        assert!(matches!(
            stale
                .finalize_transaction(
                    payment_builder(50, DEFAULT_PAYMENT_AMOUNT),
                    &SEND_FUNDING_SOURCES,
                    0,
                    &signer,
                )
                .await,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ));

        let fresh = core_wallet(manager, wallet_id, broadcaster, fresh_gen);
        let funded = fresh
            .finalize_transaction(
                payment_builder(51, DEFAULT_PAYMENT_AMOUNT),
                &SEND_FUNDING_SOURCES,
                0,
                &signer,
            )
            .await
            .expect("refused stale build reserved nothing");
        fresh.abandon_transaction(&funded).await;
    }

    #[tokio::test]
    async fn memo_bearing_drain_and_reservation_only_finalize() {
        let (core, signer) = accepting_core(StandardAccountType::BIP44Account).await;
        let destination = DashAddress::dummy(Network::Testnet, 7);
        let memo = b"=:MAYA.CACAO:maya1abc";
        let builder = core_transaction_builder()
            .set_selection_strategy(SelectionStrategy::All)
            .add_output(&destination, 0)
            .add_op_return(memo)
            .expect("memo within OP_RETURN limit");

        let fin = core
            .finalize_transaction(builder, &BIP44, 0, &signer)
            .await
            .expect("memo-bearing drain builds");
        let (memos, carriers): (Vec<_>, Vec<_>) = fin
            .transaction()
            .output
            .iter()
            .partition(|out| out.script_pubkey.is_op_return());
        assert_eq!((carriers.len(), memos.len()), (1, 1));
        assert_eq!(memos[0].value, 0);
        assert!(memos[0].script_pubkey.as_bytes().ends_with(memo));
        assert_eq!(carriers[0].script_pubkey, destination.script_pubkey());
        assert!(fin.fee() > 0);
        assert_eq!(carriers[0].value, 10_000_000 - fin.fee());

        // `reservation_only`: spends only seeded input, never reaches for the other UTXO.
        let (core2, signer2) = accepting_core_with_outputs(&[900_000, 900_000]).await;
        let seeded = {
            let wm = core2.wallet_manager.read().await;
            let info = wm.get_wallet_info(&core2.wallet_id()).unwrap();
            let mut utxos: Vec<Utxo> = info
                .core_wallet
                .first_bip44_managed_account()
                .unwrap()
                .spendable_utxos(info.core_wallet.last_processed_height())
                .into_iter()
                .cloned()
                .collect();
            utxos.sort_by_key(|u| u.outpoint);
            utxos.remove(0)
        };
        assert!(matches!(
            core2
                .finalize_transaction_with_options(
                    payment_builder(60, DEFAULT_PAYMENT_AMOUNT).add_inputs([seeded.clone()]),
                    &BIP44,
                    0,
                    &signer2,
                    true,
                )
                .await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
        let ok = core2
            .finalize_transaction_with_options(
                payment_builder(61, 500_000).add_inputs([seeded.clone()]),
                &BIP44,
                0,
                &signer2,
                true,
            )
            .await
            .expect("seeded input covers 500k");
        assert_eq!(spend_inputs(ok.transaction()), vec![seeded.outpoint]);
        core2.abandon_transaction(&ok).await;

        let pooled = core2
            .finalize_transaction_with_options(
                payment_builder(62, DEFAULT_PAYMENT_AMOUNT),
                &BIP44,
                0,
                &signer2,
                false,
            )
            .await
            .expect("unflagged control uses both UTXOs");
        assert_eq!(pooled.transaction().input.len(), 2);
        core2.abandon_transaction(&pooled).await;
    }

    #[tokio::test]
    async fn concurrent_finalizers_and_failure_reconciliation() {
        let acct = StandardAccountType::BIP44Account;
        let pref = [standard_preference(acct)];
        let (core, signer) = accepting_core(acct).await;
        let core = Arc::new(core);
        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for tag in [10, 11] {
            let (core, signer, barrier) = (Arc::clone(&core), signer.clone(), Arc::clone(&barrier));
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                core.finalize_transaction(
                    payment_builder(tag, DEFAULT_PAYMENT_AMOUNT),
                    &pref,
                    0,
                    &signer,
                )
                .await
            }));
        }
        barrier.wait().await;
        let mut results = Vec::new();
        for t in tasks {
            results.push(t.await.expect("task"));
        }
        assert_eq!(
            (
                results.iter().filter(|r| r.is_ok()).count(),
                results
                    .iter()
                    .filter(|r| matches!(r, Err(PlatformWalletError::CoreInsufficientFunds { .. })))
                    .count(),
            ),
            (1, 1)
        );

        // Validation & signing failures do not strand reservations.
        let (val_core, val_signer) = accepting_core(acct).await;
        assert!(matches!(
            val_core
                .finalize_transaction(core_transaction_builder(), &pref, 0, &val_signer)
                .await,
            Err(PlatformWalletError::TransactionBuild(_))
        ));
        assert!(matches!(
            val_core
                .finalize_transaction(
                    payment_builder(20, DEFAULT_PAYMENT_AMOUNT),
                    &pref,
                    0,
                    &FailingSigner,
                )
                .await,
            Err(PlatformWalletError::TransactionBuild(_))
        ));
        assert!(val_core
            .finalize_transaction(
                payment_builder(21, DEFAULT_PAYMENT_AMOUNT),
                &pref,
                0,
                &val_signer,
            )
            .await
            .is_ok());

        // Abandon and definitive rejection release; MaybeSent retains.
        let (rej_core, rej_signer) =
            funded_core(acct, Arc::new(ScriptedBroadcaster::rejecting("rejected"))).await;
        let ab = rej_core
            .finalize_transaction(
                payment_builder(30, DEFAULT_PAYMENT_AMOUNT),
                &pref,
                0,
                &rej_signer,
            )
            .await
            .unwrap();
        rej_core.abandon_transaction(&ab).await;
        let rej = rej_core
            .finalize_transaction(
                payment_builder(31, DEFAULT_PAYMENT_AMOUNT),
                &pref,
                0,
                &rej_signer,
            )
            .await
            .unwrap();
        assert!(matches!(
            rej_core.broadcast_finalized_transaction(&rej).await,
            Err(PlatformWalletError::TransactionBroadcast(_))
        ));
        assert!(rej_core
            .finalize_transaction(
                payment_builder(32, DEFAULT_PAYMENT_AMOUNT),
                &pref,
                0,
                &rej_signer,
            )
            .await
            .is_ok());

        let (amb_core, amb_signer) =
            funded_core(acct, Arc::new(ScriptedBroadcaster::maybe_sent("timeout"))).await;
        let amb = amb_core
            .finalize_transaction(
                payment_builder(33, DEFAULT_PAYMENT_AMOUNT),
                &pref,
                0,
                &amb_signer,
            )
            .await
            .unwrap();
        assert!(matches!(
            amb_core.broadcast_finalized_transaction(&amb).await,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ));
        assert!(matches!(
            amb_core
                .finalize_transaction(
                    payment_builder(34, DEFAULT_PAYMENT_AMOUNT),
                    &pref,
                    0,
                    &amb_signer,
                )
                .await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
    }

    #[tokio::test]
    async fn should_protect_masternode_collateral_until_explicit_unlock() {
        let (core, signer, collateral, spare) = collateral_core().await;

        // Regular send and drain spend only the spare coin.
        let fin = core
            .finalize_transaction(largest_first_send(DASH), &SEND_FUNDING_SOURCES, 0, &signer)
            .await
            .unwrap();
        assert_eq!(spend_inputs(fin.transaction()), vec![spare]);
        core.abandon_transaction(&fin).await;

        let drain = core
            .finalize_transaction(
                core_transaction_builder()
                    .set_selection_strategy(SelectionStrategy::All)
                    .add_output(&DashAddress::dummy(Network::Testnet, 91), 0),
                &SEND_FUNDING_SOURCES,
                0,
                &signer,
            )
            .await
            .unwrap();
        assert_eq!(spend_inputs(drain.transaction()), vec![spare]);
        core.abandon_transaction(&drain).await;

        // Payment needing collateral is refused; balance & max exclude it.
        assert!(matches!(
            core.finalize_transaction(
                largest_first_send(6 * DASH),
                &SEND_FUNDING_SOURCES,
                0,
                &signer,
            )
            .await,
            Err(PlatformWalletError::CorePooledInsufficientFunds { .. })
        ));
        assert_eq!(
            core.pooled_spendable_balance(&BIP44, 0).await.unwrap(),
            SPARE
        );
        let fee = core_fee_rate().calculate_fee(estimate_tx_size(1, 1, false));
        assert_eq!(
            core.pooled_max_sendable(&BIP44, 0, None).await.unwrap(),
            SPARE - fee
        );

        // Seeded collateral is dropped, not spent.
        let seeded = core
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&core.wallet_id())
            .unwrap()
            .core_wallet
            .first_bip44_managed_account()
            .unwrap()
            .utxos
            .get(&collateral)
            .cloned()
            .unwrap();
        assert!(matches!(
            core.finalize_transaction_with_options(
                largest_first_send(DASH).add_inputs([seeded]),
                &BIP44,
                0,
                &signer,
                true,
            )
            .await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));

        // Explicit unlock returns the collateral to selection.
        assert!(core
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&core.wallet_id())
            .unwrap()
            .core_wallet
            .unlock_outpoint(&collateral));
        let unlocked = core
            .finalize_transaction(largest_first_send(DASH), &SEND_FUNDING_SOURCES, 0, &signer)
            .await
            .unwrap();
        assert_eq!(spend_inputs(unlocked.transaction()), vec![collateral]);
        core.abandon_transaction(&unlocked).await;
    }

    #[tokio::test]
    async fn should_require_final_coins_across_selection_balances_seeding_and_trusted_change() {
        let (core, signer) = accepting_core_with_outputs(&[900_000, 600_000]).await;
        let waiting = set_coin_finality(&core, 900_000, false, false).await;

        // Only the final coin is spent and counted.
        let fin = core
            .finalize_transaction(payment_builder(100, 300_000), &BIP44, 0, &signer)
            .await
            .unwrap();
        let inputs = spend_inputs(fin.transaction());
        assert_eq!(inputs.len(), 1);
        assert_ne!(inputs[0], waiting.outpoint);
        core.abandon_transaction(&fin).await;

        assert_eq!(
            core.pooled_spendable_balance(&BIP44, 0).await.unwrap(),
            600_000
        );
        let max_before = core.pooled_max_sendable(&BIP44, 0, None).await.unwrap();
        assert!(max_before > 0 && max_before < 600_000);

        // Waiting coins covering the payment report CoreFundsAwaitingFinality (single + pooled),
        // leave the final coin unreserved, while truly insufficient stays CoreInsufficientFunds.
        for sources in [&BIP44[..], &SEND_FUNDING_SOURCES[..]] {
            assert!(matches!(
                core.finalize_transaction(payment_builder(101, 1_000_000), sources, 0, &signer)
                    .await,
                Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 })
            ));
        }
        assert!(matches!(
            core.finalize_transaction(payment_builder(103, 5_000_000), &BIP44, 0, &signer)
                .await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
        let after_refusal = core
            .finalize_transaction(payment_builder(106, 300_000), &BIP44, 0, &signer)
            .await
            .expect("awaiting-finality refusal reserves nothing");
        core.abandon_transaction(&after_refusal).await;

        // Trusted mempool change is still not final.
        core.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&core.wallet_id())
            .unwrap()
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .values_mut()
            .find(|u| u.value() == 900_000)
            .unwrap()
            .is_trusted = true;
        assert_eq!(
            core.pooled_spendable_balance(&BIP44, 0).await.unwrap(),
            600_000
        );
        assert!(matches!(
            core.finalize_transaction(payment_builder(110, 1_000_000), &BIP44, 0, &signer)
                .await,
            Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 })
        ));

        // Seeded non-final coin is refused; seeded coin that lost finality after copy is refused
        // and leaves nothing reserved; InstantSend lock makes it spendable everywhere.
        assert!(matches!(
            core.finalize_transaction_with_options(
                payment_builder(107, 500_000).add_inputs([waiting.clone()]),
                &BIP44,
                0,
                &signer,
                true,
            )
            .await,
            Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 })
        ));
        let stale_final = set_coin_finality(&core, 900_000, true, false).await;
        set_coin_finality(&core, 900_000, false, false).await;
        assert!(matches!(
            core.finalize_transaction_with_options(
                payment_builder(109, 500_000).add_inputs([stale_final.clone()]),
                &BIP44,
                0,
                &signer,
                true,
            )
            .await,
            Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 })
        ));

        let locked = set_coin_finality(&core, 900_000, false, true).await;
        assert_eq!(
            core.pooled_spendable_balance(&BIP44, 0).await.unwrap(),
            1_500_000
        );
        let max_after = core.pooled_max_sendable(&BIP44, 0, None).await.unwrap();
        assert!(max_after > 600_000 && max_after < 1_500_000);

        let fin_both = core
            .finalize_transaction(payment_builder(104, 1_000_000), &BIP44, 0, &signer)
            .await
            .unwrap();
        assert_eq!(fin_both.transaction().input.len(), 2);
        core.abandon_transaction(&fin_both).await;

        let fin_seeded = core
            .finalize_transaction_with_options(
                payment_builder(109, 500_000).add_inputs([stale_final]),
                &BIP44,
                0,
                &signer,
                true,
            )
            .await
            .unwrap();
        assert_eq!(
            spend_inputs(fin_seeded.transaction()),
            vec![locked.outpoint]
        );
        core.abandon_transaction(&fin_seeded).await;

        // Builder created outside `core_transaction_builder` is still held to final inputs.
        let (ext_core, ext_signer) = accepting_core_with_outputs(&[900_000]).await;
        set_coin_finality(&ext_core, 900_000, false, false).await;
        #[expect(
            clippy::disallowed_methods,
            reason = "the case under test is a builder the wallet did not create"
        )]
        let ext_builder = TransactionBuilder::new()
            .set_fee_rate(core_fee_rate())
            .add_output(&DashAddress::dummy(Network::Testnet, 108), 300_000);
        assert!(matches!(
            ext_core
                .finalize_transaction(ext_builder, &BIP44, 0, &ext_signer)
                .await,
            Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 })
        ));
    }
}
