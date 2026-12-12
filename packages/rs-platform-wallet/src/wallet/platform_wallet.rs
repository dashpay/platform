//! The main PlatformWallet struct combining core, identity (+DashPay), and platform sub-wallets.

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use dashcore::{OutPoint, Txid};
use dpp::prelude::CoreBlockHeight;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::asset_lock::manager::AssetLockManager;
use super::asset_lock::sync::locate::{BlockHeaderSource, DapiSpvLocator};
use super::asset_lock::tracked::TrackedAssetLock;
use super::core::{CoreWallet, WalletBalance, WalletGeneration};
use super::identity::{IdentityManager, IdentityWallet};
use super::persister::WalletPersister;
use super::platform_addresses::PlatformAddressWallet;
#[cfg(all(test, feature = "shielded"))]
use super::shielded::operations::shield_fee_reserve_credits;
use super::ApplyError;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
#[cfg(feature = "shielded")]
use crate::validated_shielded_address;
use crate::{DashPayProfile, PaymentAddressUpdate, ProfileUpdate};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;

#[cfg(feature = "shielded")]
use super::shielded::tips::PreparedTipAccount;
#[cfg(feature = "shielded")]
use super::shielded::{is_shielded_identity_account, NetworkShieldedCoordinator};
#[cfg(feature = "shielded")]
use private_payments::PrivatePaymentRestores;

#[cfg(feature = "shielded")]
mod binding;
#[cfg(feature = "shielded")]
mod funding;
#[cfg(feature = "shielded")]
mod private_payments;
#[cfg(feature = "shielded")]
mod spending;

/// Unique identifier for a wallet (32-byte hash).
pub type WalletId = [u8; 32];

/// What a private contact request reply is paid with, which
/// [`PlatformWallet::accept_contact_request_replying_in_kind`] asks for only
/// when the reply is private: the shielded coordinator, the seed the spend
/// authority is derived from (dropped once it is), the shielded account and
/// the prover.
#[cfg(feature = "shielded")]
pub struct PrivateReplyPayment<P, Seed> {
    pub coordinator: Arc<NetworkShieldedCoordinator>,
    pub seed: Seed,
    pub account: u32,
    pub prover: P,
}

/// Cached capacity snapshot for shielding a Platform Payment account.
///
/// The figures are computed from the same lexicographic address ordering and
/// fee-reserve rules used by [`PlatformWallet::shielded_shield_from_account`].
/// No DAPI request, signing, proof construction, or broadcast is performed.
#[cfg(feature = "shielded")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedShieldPreflight {
    /// Whether the account can shield at least one credit.
    pub can_shield: bool,
    /// Sum of all funded candidate addresses in the payment account.
    pub account_balance_credits: Credits,
    /// Sum of the lexicographically earliest representable candidate set. It
    /// begins at the first address whose balance is strictly greater than
    /// the fee reserve ([`Self::fee_reserve_credits`]), omits later addresses
    /// below the versioned minimum input amount, and contains at most the
    /// versioned maximum address-input count.
    pub usable_balance_credits: Credits,
    /// Balance retained on input 0 for the transition fee — the versioned
    /// [`crate::shield_fee_reserve_credits`] value the plan was computed with.
    pub fee_reserve_credits: Credits,
    /// Maximum claim accepted by the wallet's deterministic selector:
    /// `usable_balance_credits - fee_reserve_credits`, floored at zero.
    /// This is not a balance-optimized subset of every funded address; it
    /// preserves the established lexicographic selection policy within the
    /// protocol's input-count limit.
    pub max_shieldable_credits: Credits,
    /// Human-readable explanation when [`can_shield`](Self::can_shield) is
    /// false. Capacity exhaustion is a normal result, not a structural error.
    pub reason: Option<String>,
}

#[cfg(feature = "shielded")]
#[derive(Debug, Clone)]
struct ShieldedShieldInputPlan {
    preflight: ShieldedShieldPreflight,
    usable_candidates: Vec<(PlatformAddress, Credits)>,
    min_input_amount: Credits,
}

#[cfg(feature = "shielded")]
impl ShieldedShieldInputPlan {
    fn select_inputs(
        &self,
        amount: Credits,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }

        if amount > self.preflight.max_shieldable_credits {
            let available = if self.usable_candidates.is_empty() {
                self.preflight.account_balance_credits
            } else {
                self.preflight.usable_balance_credits
            };
            return Err(PlatformWalletError::PlatformShieldCapacityExceeded {
                available,
                required: amount.saturating_add(self.preflight.fee_reserve_credits),
            });
        }

        let mut chosen = BTreeMap::new();
        let mut accumulated_claim = 0u64;
        for (index, (address, balance)) in self.usable_candidates.iter().enumerate() {
            if accumulated_claim >= amount {
                break;
            }
            let max_claim = if index == 0 {
                balance.saturating_sub(self.preflight.fee_reserve_credits)
            } else {
                *balance
            };
            let remaining = amount - accumulated_claim;
            let mut claim = max_claim.min(remaining);
            if index > 0 && claim > 0 && claim < self.min_input_amount {
                claim = self.min_input_amount;
            }
            if claim > 0 {
                chosen.insert(*address, claim);
                accumulated_claim = accumulated_claim
                    .checked_add(claim)
                    .ok_or(PlatformWalletError::InputSumOverflow)?;
            }
        }

        // `max_shieldable_credits` is derived from these exact candidates, so
        // this is an invariant guard rather than a second capacity rule.
        if accumulated_claim < amount {
            return Err(PlatformWalletError::PlatformShieldCapacityExceeded {
                available: accumulated_claim,
                required: amount,
            });
        }

        Ok(chosen)
    }
}

#[cfg(feature = "shielded")]
fn checked_credit_sum<'a>(
    mut balances: impl Iterator<Item = &'a Credits>,
) -> Result<Credits, PlatformWalletError> {
    balances.try_fold(0u64, |sum, balance| {
        sum.checked_add(*balance)
            .ok_or(PlatformWalletError::InputSumOverflow)
    })
}

/// Analyze funded Platform addresses once for both preflight and execution.
#[cfg(feature = "shielded")]
fn plan_shield_inputs(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    fee_reserve: Credits,
    min_input_amount: Credits,
    max_address_inputs: usize,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    candidates.sort_by_key(|(address, _)| *address);

    let account_balance_credits =
        checked_credit_sum(candidates.iter().map(|(_, balance)| balance))?;
    let viable_input_0 = candidates
        .iter()
        .position(|(_, balance)| *balance > fee_reserve);
    let usable_candidates: Vec<(PlatformAddress, Credits)> = viable_input_0
        .map(|index| {
            // Keep the fee-bearing input 0 regardless of its post-reserve base
            // capacity: the shield fee is added to its requested claim before
            // structure validation. Later addresses get no fee addition, so a
            // full balance below `min_input_amount` can never form a valid
            // input and must not inflate preflight capacity. Finally, truncate
            // the deterministic sequence before deriving capacity so Max can
            // always be represented by a protocol-valid input count.
            std::iter::once(candidates[index])
                .chain(
                    candidates[index + 1..]
                        .iter()
                        .copied()
                        .filter(|(_, balance)| *balance >= min_input_amount),
                )
                .take(max_address_inputs)
                .collect()
        })
        .unwrap_or_default();
    let usable_balance_credits =
        checked_credit_sum(usable_candidates.iter().map(|(_, balance)| balance))?;
    let max_shieldable_credits = usable_balance_credits.saturating_sub(fee_reserve);
    let can_shield = max_shieldable_credits > 0;
    let reason = (!can_shield).then(|| {
        format!(
            "Platform payment account has {account_balance_credits} credits, but no address can retain the {fee_reserve}-credit shield fee reserve"
        )
    });

    Ok(ShieldedShieldInputPlan {
        preflight: ShieldedShieldPreflight {
            can_shield,
            account_balance_credits,
            usable_balance_credits,
            fee_reserve_credits: fee_reserve,
            max_shieldable_credits,
            reason,
        },
        usable_candidates,
        min_input_amount,
    })
}

/// One confirmed spend of a tracked asset lock's input, as the
/// double-spend screen last saw it in live transaction history.
///
/// Session-scoped memory, never persisted and never restored: it exists
/// because `apply_chain_lock` EVICTS a record from history the moment a
/// chainlock buries it (default `keep-finalized-transactions = OFF`), and
/// a retry after that eviction would otherwise find nothing and fall back
/// into the proof wait the screen exists to prevent. The screen writes
/// entries when it observes a confirmed spender, retracts them when live
/// history re-observes that spender unconfirmed (a reorg demotes the
/// record in place), and keeps reporting an entry whose record has LEFT
/// history: promotion-eviction is the only path that removes a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedInputConflict {
    /// The confirmed transaction the screen saw spending the input.
    pub spender: Txid,
    /// The block height it was seen at.
    pub height: CoreBlockHeight,
}

/// Consolidated mutable state for a platform wallet.
pub struct PlatformWalletInfo {
    /// Core wallet metadata, accounts, UTXOs, balances.
    /// Delegates `WalletInfoInterface` methods.
    pub core_wallet: ManagedWalletInfo,
    pub(crate) generation: Arc<WalletGeneration>,
    pub identity_manager: IdentityManager,
    pub tracked_asset_locks: BTreeMap<OutPoint, TrackedAssetLock>,
    /// Session-scoped double-spend evidence for tracked asset locks — see
    /// [`ObservedInputConflict`]. Interior mutability because the screen
    /// runs under the manager's read lock; a poisoned mutex degrades to
    /// "no memory" rather than failing a resume.
    pub observed_input_conflicts: std::sync::Mutex<BTreeMap<OutPoint, ObservedInputConflict>>,
    /// Outpoints of this wallet's coins that a ChainLocked transaction
    /// spent, kept for the records the ChainLock dropped. With
    /// `keep-finalized-transactions` off (the default) key-wallet drops a
    /// record once a ChainLock covers it and keeps only its txid, so the
    /// spender's inputs are gone with it; this is what is left of them, for
    /// the store reconcile's spend verdicts
    /// ([`classify_outpoints`](crate::manager::accessors::classify_outpoints)).
    /// A ChainLocked spend is final: no fork the engine follows drops it.
    /// In memory only, like key-wallet's own finalized txids: after a
    /// restart neither the spender nor the funding is known, and the
    /// verdict is `Unknown`.
    pub finalized_spends: std::collections::HashSet<OutPoint>,
    /// DPNS name states with sale price (username marketplace), keyed by
    /// domain document id. Session-lifetime working set for the
    /// marketplace sync/orchestration ops; the durable copy is the
    /// host-side persister mirror fed by
    /// [`DpnsNameStateChangeSet`](crate::changeset::DpnsNameStateChangeSet).
    pub dpns_name_states: BTreeMap<Identifier, crate::changeset::DpnsNameStateEntry>,
    /// Durable half of the DashPay coreHeight backfill guard: which receival
    /// contacts the historical rescan already covers, from which height each,
    /// and how far the rescan reached. Restored at load from
    /// [`ClientWalletStartState::dashpay_backfill`](crate::changeset::ClientWalletStartState::dashpay_backfill)
    /// and written by `reconcile_dashpay_rescan` on the round that lowers the
    /// cursor. The in-memory half is `DashPayState::rescan_triggered`; see
    /// [`DashPayBackfillRecord`](crate::changeset::DashPayBackfillRecord)
    /// for how the two compose.
    pub dashpay_backfill: crate::changeset::DashPayBackfillRecord,
    /// Orders this wallet's queued `SyncHeightAdvanced` events against
    /// in-memory rewinds of its scan cursor; see
    /// [`RewindBarrier`](crate::changeset::core_bridge::RewindBarrier). In
    /// memory only.
    pub rewind_barrier: crate::changeset::core_bridge::RewindBarrier,
}

impl PlatformWalletInfo {
    pub(crate) fn from_core(
        core_wallet: ManagedWalletInfo,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            core_wallet,
            generation,
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(core_wallet: ManagedWalletInfo) -> Self {
        Self::from_core(core_wallet, Arc::new(WalletGeneration::new()))
    }
}

/// A platform wallet that combines core UTXO functionality with identity management.
///
/// This is SPV-free. It needs only key material and an `Sdk`.
/// For SPV support, use [`PlatformWalletManager`](crate::manager::PlatformWalletManager).
///
/// # Cloning
///
/// `PlatformWallet` is cheaply cloneable (one atomic increment). A clone is a
/// **shared handle** to the same mutable state — not an independent copy. All
/// clones see the same UTXOs, balances, and identities through the shared
/// `WalletManager` lock.
pub struct PlatformWallet {
    session: Arc<WalletSession>,
}

impl Clone for PlatformWallet {
    fn clone(&self) -> Self {
        Self {
            session: Arc::clone(&self.session),
        }
    }
}

struct WalletSession {
    identity: IdentityWallet<SpvBroadcaster>,
    platform: PlatformAddressWallet,
    #[cfg(feature = "shielded")]
    shielded: ShieldedSession,
}

#[cfg(feature = "shielded")]
#[derive(Default)]
pub(crate) struct ShieldedSession {
    pub(crate) keys: Arc<RwLock<Option<BTreeMap<u32, super::shielded::AccountViewingKeys>>>>,
    pub(crate) funding: tokio::sync::Mutex<()>,
    turn: tokio::sync::Mutex<()>,
    pub(crate) config: tokio::sync::Mutex<()>,
    pub(crate) prepared_tips: std::sync::Mutex<BTreeMap<Identifier, PreparedTipAccount>>,
    pub(crate) tip_send: Arc<tokio::sync::Mutex<()>>,
    /// A handle outliving removal must never register the wallet again.
    detached: std::sync::atomic::AtomicBool,
    binding: std::sync::Mutex<Option<ShieldedBinding>>,
    restores: Arc<std::sync::Mutex<PrivatePaymentRestores>>,
}

#[cfg(feature = "shielded")]
fn ensure_ordinary_shielded_accounts(accounts: &[u32]) -> Result<(), PlatformWalletError> {
    match accounts
        .iter()
        .find(|account| is_shielded_identity_account(**account))
    {
        Some(account) => Err(PlatformWalletError::InvalidParameter(format!(
            "shielded account {account} is in the range reserved for identity accounts; an \
             identity's account is bound from the identity, not by its number"
        ))),
        None => Ok(()),
    }
}

/// What a spend from a shielded pool holds while it runs
/// ([`PlatformWallet::admit_shielded_spend`]): the wallet generation's
/// lifecycle gate, so a removal of the wallet waits for the spend, and the
/// coordinator's operation admission, so a Clear does not run under it.
#[cfg(feature = "shielded")]
struct ShieldedSpendAdmission<'a> {
    _lifecycle: RwLockReadGuard<'a, ()>,
    _operation: RwLockReadGuard<'a, ()>,
}

/// A coordinator a wallet handle's shielded keys were installed on, with the
/// coordinator's clear generation at that install: a later generation means
/// a Clear has dropped the registration since.
#[cfg(feature = "shielded")]
#[derive(Clone)]
struct ShieldedBinding {
    coordinator: std::sync::Weak<NetworkShieldedCoordinator>,
    clear_generation: u64,
}

impl PlatformWallet {
    #[cfg(feature = "shielded")]
    pub(crate) fn shielded(&self) -> &ShieldedSession {
        &self.session.shielded
    }

    /// Access the core wallet (balance, UTXOs, addresses).
    pub fn core(&self) -> &CoreWallet<SpvBroadcaster> {
        &self.identity().core
    }

    /// Access the identity wallet.
    ///
    /// Covers both identity-lifecycle and DashPay-contract operations in
    /// one facade, since the underlying `ManagedIdentity` state is shared
    /// between them. Keeps the single `SpvBroadcaster`
    /// specialization the rest of this wallet uses.
    pub fn identity(&self) -> &IdentityWallet<SpvBroadcaster> {
        &self.session.identity
    }

    /// Access the platform address wallet.
    pub fn platform(&self) -> &PlatformAddressWallet {
        &self.session.platform
    }

    /// Access the shared asset lock manager.
    pub fn asset_locks(&self) -> &Arc<AssetLockManager<SpvBroadcaster>> {
        &self.identity().asset_locks
    }

    /// Get the wallet ID.
    pub fn wallet_id(&self) -> WalletId {
        self.core().wallet_id()
    }

    /// The Dash network this wallet operates on. Delegates to the
    /// asset-lock manager, which is the single source of truth.
    pub fn network(&self) -> dashcore::Network {
        self.asset_locks().network()
    }

    /// Get a reference to the SDK.
    pub fn sdk(&self) -> &dash_sdk::Sdk {
        &self.core().sdk
    }

    /// Clone the underlying `Arc<dash_sdk::Sdk>` so callers (e.g. FFI
    /// async blocks moved onto a worker runtime) can hold an
    /// independently-owned SDK handle without keeping the
    /// `PlatformWallet` borrow alive.
    pub fn sdk_arc(&self) -> Arc<dash_sdk::Sdk> {
        Arc::clone(&self.core().sdk)
    }

    /// Get a reference to the shared wallet manager lock.
    pub fn wallet_manager(&self) -> &Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
        &self.core().wallet_manager
    }

    /// Get the lock-free balance for UI reads.
    pub fn balance(&self) -> &WalletBalance {
        self.core().balance()
    }

    /// This wallet's [`WalletGeneration`] `Arc` — its generation identity and
    /// lifecycle gate. See [`CoreWallet::is_same_generation`].
    pub fn generation(&self) -> &Arc<WalletGeneration> {
        self.core().generation()
    }

    /// Get a reference to the per-wallet persistence handle.
    ///
    /// Callers that hold a `&PlatformWallet` and need to invoke mutation
    /// methods on [`ManagedIdentity`] (e.g. `set_dashpay_profile`,
    /// `record_dashpay_payment`, `add_identity`) must pass this persister
    /// so those methods can persist the resulting changeset immediately.
    pub fn persister(&self) -> &WalletPersister {
        &self.identity().persister
    }

    /// Read-lock the wallet manager and return a guard that derefs to this
    /// wallet's `PlatformWalletInfo`.
    pub async fn state(&self) -> WalletStateReadGuard<'_> {
        WalletStateReadGuard {
            guard: self.wallet_manager().read().await,
            wallet_id: self.wallet_id(),
        }
    }

    /// Write-lock the wallet manager and return a guard that derefs to this
    /// wallet's `PlatformWalletInfo` (with `DerefMut`).
    pub async fn state_mut(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager().write().await,
            wallet_id: self.wallet_id(),
        }
    }

    /// Blocking read-lock.
    pub fn state_blocking(&self) -> WalletStateReadGuard<'_> {
        WalletStateReadGuard {
            guard: self.wallet_manager().blocking_read(),
            wallet_id: self.wallet_id(),
        }
    }

    /// Blocking write-lock.
    ///
    /// Uses `tokio::sync::RwLock::blocking_write` — must NOT be
    /// called from within a tokio async context. Exists so sync
    /// callers (e.g. SPV-driven transaction processing) can reach
    /// mutation methods that require the wallet-manager write lock.
    pub fn state_mut_blocking(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager().blocking_write(),
            wallet_id: self.wallet_id(),
        }
    }

    /// Top up an existing identity's credit balance by spending platform
    /// address balances, then reconcile the spent addresses' local
    /// balances and nonces from the proof-attested post-spend
    /// `AddressInfos`.
    ///
    /// Returns the identity's new credit balance.
    pub async fn top_up_from_addresses<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        identity_id: &Identifier,
        inputs: BTreeMap<PlatformAddress, Credits>,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError> {
        let (address_infos, new_balance, proof_height) = self
            .identity()
            .top_up_from_addresses(identity_id, inputs, address_signer, settings)
            .await?;
        self.platform()
            .reconcile_address_infos(&address_infos, proof_height, "identity top-up")
            .await;
        Ok(new_balance)
    }

    /// Register a new identity funded by platform-address balances, then
    /// reconcile the spent funding addresses' local balances and nonces
    /// from the proof-attested post-spend `AddressInfos`.
    ///
    /// Returns the registered identity.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_from_addresses<IS, AS>(
        &self,
        identity: &Identity,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_index: u32,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<Identity, PlatformWalletError>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        let (registered_identity, address_infos, proof_height) = self
            .identity()
            .register_from_addresses(
                identity,
                inputs,
                output,
                identity_index,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await?;
        self.platform()
            .reconcile_address_infos(&address_infos, proof_height, "identity registration")
            .await;
        Ok(registered_identity)
    }

    /// Transfer credits from an identity to platform addresses, then
    /// reconcile any wallet-owned recipient addresses' local balances
    /// from the proof-attested `AddressInfos` (recipients belonging to
    /// third parties are skipped by the seam).
    ///
    /// Returns the sender identity's new credit balance.
    pub async fn transfer_credits_to_addresses_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let (address_infos, new_balance, proof_height) = self
            .identity()
            .transfer_credits_to_addresses_with_external_signer(
                identity_id,
                recipient_addresses,
                signer,
                settings,
            )
            .await?;
        self.platform()
            .reconcile_address_infos(&address_infos, proof_height, "credit transfer to addresses")
            .await;
        Ok(new_balance)
    }

    /// Non-blocking read-lock. Returns `None` if the lock is currently
    /// held by a writer, or cannot be acquired without parking the
    /// thread. Safe to call from any context — never panics, never
    /// blocks. Intended for sync callers that run on a tokio runtime
    /// thread (e.g. egui UI render callbacks) where blocking variants
    /// would panic and async variants cannot be awaited.
    pub fn try_state(&self) -> Option<WalletStateReadGuard<'_>> {
        self.wallet_manager()
            .try_read()
            .ok()
            .map(|guard| WalletStateReadGuard {
                guard,
                wallet_id: self.wallet_id(),
            })
    }

    /// Non-blocking write-lock. Returns `None` if the lock is currently
    /// held by any reader or writer. Same safety properties as
    /// [`try_state`]: never panics, never blocks.
    pub fn try_state_mut(&self) -> Option<WalletStateWriteGuard<'_>> {
        self.wallet_manager()
            .try_write()
            .ok()
            .map(|guard| WalletStateWriteGuard {
                guard,
                wallet_id: self.wallet_id(),
            })
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_id: WalletId,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        generation: Arc<WalletGeneration>,
        lock_notify: Arc<tokio::sync::Notify>,
        persister: Arc<dyn PlatformWalletPersistence>,
        broadcaster: Arc<SpvBroadcaster>,
        sync_fault: Arc<std::sync::atomic::AtomicBool>,
        durable_cursors: crate::changeset::DurableCursors,
    ) -> Self {
        let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, generation);
        Self::from_core(core, lock_notify, persister, sync_fault, durable_cursors)
    }

    pub(crate) fn from_core(
        core: CoreWallet<SpvBroadcaster>,
        lock_notify: Arc<tokio::sync::Notify>,
        persister: Arc<dyn PlatformWalletPersistence>,
        sync_fault: Arc<std::sync::atomic::AtomicBool>,
        durable_cursors: crate::changeset::DurableCursors,
    ) -> Self {
        let persister = WalletPersister::new(core.wallet_id(), persister);
        let headers: Arc<dyn BlockHeaderSource> = core.broadcaster.clone();
        let locator = Arc::new(DapiSpvLocator::new(Arc::clone(&core.sdk), headers));
        let core = Arc::new(core);
        let asset_locks = Arc::new(
            AssetLockManager::for_core(core, lock_notify, persister)
                .with_mined_height_locator(locator),
        );
        let platform = PlatformAddressWallet::new(Arc::clone(&asset_locks));
        #[cfg(feature = "shielded")]
        let shielded = ShieldedSession::default();
        let identity = IdentityWallet::new(
            asset_locks,
            sync_fault,
            durable_cursors,
            #[cfg(feature = "shielded")]
            super::shielded::ContactShieldedAddresses::new(Arc::clone(&shielded.keys)),
        );
        Self {
            session: Arc::new(WalletSession {
                identity,
                platform,
                #[cfg(feature = "shielded")]
                shielded,
            }),
        }
    }

    /// Admit a spend from a shielded pool, for as long as the returned value
    /// lives.
    ///
    /// Takes this generation's lifecycle gate, refuses a handle whose wallet
    /// was removed, or re-created under the same id, since it was taken
    /// ([`PlatformWalletError::WalletRemovedBeforeSend`]), then takes
    /// `coordinator`'s operation admission, and refuses a handle whose keys
    /// are not the ones installed on `coordinator` with no Clear of it since
    /// ([`PlatformWalletError::ShieldedNotBound`]). A spend holds the result
    /// from before it reads its keys until it has settled, so:
    ///
    /// - a removal of the wallet waits for it, and a removed wallet's spend
    ///   never reserves notes, records activity or reaches the network;
    /// - a Clear cannot purge the store the spend reserves in and settles
    ///   against, and a spend admitted after a Clear is refused until the
    ///   wallet is bound again: the keys this handle holds outlive a Clear,
    ///   and a shield needs no note from the cleared store, so it would
    ///   otherwise debit for an account no scan reads.
    ///
    /// The binding is read under `ShieldedSession::config`, which every install
    /// holds, and the lock is released at once. Holding it through the spend
    /// would keep a bind from replacing the accounts meanwhile, as the token
    /// pool spends do, but it would also make every bind of this wallet, a
    /// host's routine re-bind of an unchanged account list included, wait
    /// for the proof and the result, and it would run this wallet's
    /// transfers one at a time.
    ///
    /// # Lock ordering
    ///
    /// The gate, the admission, then the configuration lock, as a bind takes
    /// them, and all three before `ShieldedSession::funding`, the wallet manager lock and
    /// the shielded store. A caller must hold none of them already: the gate
    /// and the admission are write-preferring, and none is reentrant.
    ///
    /// # Signers
    ///
    /// The spends that sign with a host signer (a shield from a platform
    /// account or from an identity, an identity created from the pool) await
    /// it while they hold the gate and the admission, so a removal and a
    /// Clear wait for the signature too. Taking the gate only after the signature, as a contact
    /// request does, would take it while `ShieldedSession::funding` is held, the reverse
    /// of a bind's order. The signer must return in bounded time.
    #[cfg(feature = "shielded")]
    async fn admit_shielded_spend<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<ShieldedSpendAdmission<'a>, PlatformWalletError> {
        let admission = self.admit_current_generation(coordinator).await?;
        {
            let _config = self.shielded().config.lock().await;
            self.ensure_shielded_bound_on(coordinator)?;
        }
        Ok(admission)
    }

    /// [`Self::admit_shielded_spend`] for the payments that never waited for
    /// a bind of their wallet: a token purchase from the pool, the payment
    /// for a private contact request and a private document create. The same
    /// gate, liveness check, admission and binding check, with the binding
    /// read without `ShieldedSession::config`.
    ///
    /// A bind holds that lock from its start to its return, and takes
    /// `ShieldedSession::funding` next, which an asset-lock funding holds across a
    /// ChainLock wait with no deadline. A payment that waited for the lock
    /// would wait with the bind, and return neither a result nor an error,
    /// though it pays from notes the wallet already has. These payments did
    /// not wait there before they were admitted, and still do not.
    ///
    /// The lock is not needed for the answer to be right. A Clear is what
    /// invalidates a binding, and the admission held here keeps it out: the
    /// clear generation is bumped only under the admission's exclusive side.
    /// A bind only installs a binding, once it has registered the accounts.
    ///
    /// What the lock would add is an order: the payment after a bind already
    /// in flight. Without it, as before these payments were admitted:
    ///
    /// - a payment that starts while a bind which drops its account waits
    ///   its turn runs beside it, as any spend that started a moment before
    ///   the bind does. Once the payment has saved its record, the install
    ///   refuses to drop the account, or keeps its store state if the record
    ///   was saved since it checked (`register_locked`); a payment that has
    ///   reserved its notes and not saved its record yet can have them
    ///   purged under it;
    /// - a payment that starts while a wallet's first bind restores its
    ///   notes can find none yet, and fail before anything is sent.
    ///
    /// # Lock ordering
    ///
    /// The gate, then the admission, as a bind takes them, and both before
    /// the wallet manager lock and the shielded store. A caller must hold
    /// neither already: both are write-preferring, and neither is reentrant.
    #[cfg(feature = "shielded")]
    async fn admit_shielded_payment<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<ShieldedSpendAdmission<'a>, PlatformWalletError> {
        let admission = self.admit_current_generation(coordinator).await?;
        self.ensure_shielded_bound_on(coordinator)?;
        Ok(admission)
    }

    #[cfg(feature = "shielded")]
    async fn admit_current_generation<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<ShieldedSpendAdmission<'a>, PlatformWalletError> {
        let lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        let operation = coordinator.operation_guard().await;
        Ok(ShieldedSpendAdmission {
            _lifecycle: lifecycle,
            _operation: operation,
        })
    }

    /// [`Self::admit_shielded_spend`] for a shield-class spend, which runs
    /// one at a time on a wallet: the admission together with `ShieldedSession::funding`.
    #[cfg(feature = "shielded")]
    async fn admit_single_flight_shielded_spend<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<(ShieldedSpendAdmission<'a>, tokio::sync::MutexGuard<'a, ()>), PlatformWalletError>
    {
        let _turn = match self.shielded().turn.try_lock() {
            Ok(turn) => turn,
            Err(_) => {
                drop(self.admit_shielded_spend(coordinator).await?);
                self.shielded().turn.lock().await
            }
        };
        loop {
            let admission = self.admit_shielded_spend(coordinator).await?;
            if let Ok(single_flight) = self.shielded().funding.try_lock() {
                return Ok((admission, single_flight));
            }
            drop(admission);
            drop(self.shielded().funding.lock().await);
        }
    }

    /// Whether this wallet's public contact requests wait for its private
    /// payments from an earlier process to be restored
    /// ([`Self::restore_private_contact_payments`]): it bound a shielded account
    /// before, or one of its identities was loaded marking a private payment
    /// that may be unresolved.
    pub async fn private_payments_held(&self) -> bool {
        self.persister().private_payments_unrestored()
            || self
                .identity()
                .dashpay()
                .any_private_payments_unrestored()
                .await
    }
}

impl PlatformWallet {
    // TODO: What these methods for? can we remove? Don't deelete this todo
    // / Queue a changeset for later persistence.
    pub fn queue_persist(&self, changeset: PlatformWalletChangeSet) {
        if let Err(e) = self.persister().store(changeset) {
            tracing::error!(
                error = %e,
                wallet_id = %hex::encode(self.wallet_id()),
                "Failed to queue changeset for persistence"
            );
        }
    }

    /// Flush all queued changesets to the storage backend.
    pub fn flush_persist(&self) -> Result<(), PersistenceError> {
        self.persister().flush()
    }

    /// Load persisted state for this wallet.
    ///
    /// Calls the backend inline, without the `spawn_blocking` offload that
    /// [`PlatformWalletManager::load_from_persistor`](crate::manager::PlatformWalletManager::load_from_persistor)
    /// and wallet registration use. A slow backend blocks the calling thread —
    /// an async caller's runtime worker included.
    pub fn load_persisted(&self) -> Result<ClientStartState, PersistenceError> {
        self.persister().load()
    }

    /// Apply a [`PlatformWalletChangeSet`] to this wallet's in-memory
    /// state under the wallet manager write lock.
    ///
    /// Returns [`ApplyError::WalletNotFound`]
    /// if the wallet has been removed from the manager between handle
    /// acquisition and this call.
    pub async fn apply(&self, changeset: PlatformWalletChangeSet) -> Result<(), ApplyError> {
        let pa_sync_state = changeset.platform_addresses.as_ref().map(|pa| {
            (
                pa.sync_height,
                pa.sync_timestamp,
                pa.last_known_recent_block,
            )
        });

        {
            let mut wm = self.wallet_manager().write().await;
            let (wallet, info) = wm
                .get_wallet_mut_and_info_mut(&self.wallet_id())
                .ok_or(ApplyError::WalletNotFound(self.wallet_id()))?;
            info.apply_changeset(wallet, changeset)?;
        }

        if let Some((height, timestamp, recent_block)) = pa_sync_state {
            self.platform()
                .apply_sync_state(height, timestamp, recent_block)
                .await;
        }
        Ok(())
    }

    /// Load persisted state from the persister and apply it to the
    /// in-memory wallet. Convenience wrapper for
    /// `apply(load_persisted()?)`.
    ///
    /// **Idempotent** — safe to call multiple times. The apply path
    /// uses monotonic / OR merges on every field it touches
    /// (`highest_used` is MAX-merged, `utxos_instant_locked` is
    /// set-union), so re-applying the same persisted state is a no-op.
    ///
    /// Inherits [`load_persisted`](Self::load_persisted)'s inline read with no
    /// offload. A host that wants one must wrap this call itself.
    pub async fn load_and_apply_persisted(
        &self,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let ClientStartState {
            mut platform_addresses,
            wallets: _,
            #[cfg(feature = "shielded")]
                shielded: _,
            retained_private_contact_scan_states: _,
        } = self.load_persisted()?;

        if let Some(persisted) = platform_addresses.remove(&self.wallet_id()) {
            self.platform()
                .initialize_from_persisted(persisted)
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
        }

        Ok(())
    }
}

impl PlatformWallet {
    /// Create (`create`) or update `identity_id`'s DashPay profile, and
    /// return the profile as published.
    ///
    /// This is the one way a profile is written, because a profile can
    /// publish payment addresses and the wallet decides which it may:
    ///
    /// - every address set must be a well-formed address of its kind, and
    ///   the DashPay contract the connected network runs must already have
    ///   the field. Removing an address needs neither;
    /// - a shielded address that is one of this wallet's own must be the
    ///   default address of the identity's dedicated account, prepared in
    ///   this session with [`Self::prepare_shielded_identity_address`]. Without
    ///   the `shielded` feature, or before the wallet's shielded accounts
    ///   are bound, no shielded address can be set at all, since the wallet
    ///   could not tell whether it is its own.
    ///
    /// A removed or replaced wallet publishes nothing, and wallet removal
    /// waits for a write in flight. So does a Clear of the coordinator the
    /// identity's shielded account was prepared on, when the write sets a
    /// shielded address. A caller must hold neither the wallet generation's
    /// lifecycle gate nor that coordinator's operation admission.
    pub async fn write_dashpay_profile<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
        create: bool,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id(),
            )));
        }
        #[cfg(not(feature = "shielded"))]
        if matches!(input.shielded_address, PaymentAddressUpdate::Set(_)) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Shielded address publication requires shielded support".to_string(),
            ));
        }
        #[cfg(feature = "shielded")]
        let prepared_coordinator = match &input.shielded_address {
            PaymentAddressUpdate::Set(_) => self.prepared_tip_coordinator(identity_id),
            PaymentAddressUpdate::Keep | PaymentAddressUpdate::Remove => None,
        };
        #[cfg(feature = "shielded")]
        let _coordinator_operation = match prepared_coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.operation_guard().await),
            None => None,
        };
        #[cfg(all(test, feature = "shielded"))]
        super::shielded::tips::test_hooks::before_publication_check(self).await;
        #[cfg(feature = "shielded")]
        if let PaymentAddressUpdate::Set(bytes) = &input.shielded_address {
            if let Some(address) = validated_shielded_address(bytes) {
                self.check_shielded_address_publication(identity_id, &address)
                    .await?;
            }
            let held = prepared_coordinator.as_ref().map(Arc::as_ptr);
            let recorded = self.prepared_tip_coordinator(identity_id);
            if held != recorded.as_ref().map(Arc::as_ptr) {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "The identity's shielded account was prepared while this profile write \
                     was starting; write the profile again"
                        .to_string(),
                ));
            }
        }
        #[cfg(all(test, feature = "shielded"))]
        super::shielded::tips::test_hooks::after_publication_check(self).await;
        let dashpay = self.identity().dashpay();
        if create {
            dashpay
                .create_profile_with_external_signer(identity_id, input, signer)
                .await
        } else {
            dashpay
                .update_profile_with_external_signer(identity_id, input, signer)
                .await
        }
    }
}

impl std::fmt::Debug for PlatformWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformWallet")
            .field("wallet_id", &hex::encode(self.wallet_id()))
            .finish()
    }
}

/// Read guard that locks `WalletManager` and derefs to this wallet's
/// `PlatformWalletInfo`. Also provides `.wallet()` for key material access.
pub struct WalletStateReadGuard<'a> {
    guard: RwLockReadGuard<'a, WalletManager<PlatformWalletInfo>>,
    wallet_id: WalletId,
}

impl<'a> WalletStateReadGuard<'a> {
    /// Access the immutable `Wallet` (key material).
    pub fn wallet(&self) -> &Wallet {
        self.guard
            .get_wallet(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

impl Deref for WalletStateReadGuard<'_> {
    type Target = PlatformWalletInfo;
    fn deref(&self) -> &PlatformWalletInfo {
        self.guard
            .get_wallet_info(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

/// Write guard that locks `WalletManager` and derefs to this wallet's
/// `PlatformWalletInfo` (with `DerefMut`). Also provides `.wallet()`.
pub struct WalletStateWriteGuard<'a> {
    guard: RwLockWriteGuard<'a, WalletManager<PlatformWalletInfo>>,
    wallet_id: WalletId,
}

impl<'a> WalletStateWriteGuard<'a> {
    /// Access the immutable `Wallet` (key material).
    pub fn wallet(&self) -> &Wallet {
        self.guard
            .get_wallet(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

impl Deref for WalletStateWriteGuard<'_> {
    type Target = PlatformWalletInfo;
    fn deref(&self) -> &PlatformWalletInfo {
        self.guard
            .get_wallet_info(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

impl DerefMut for WalletStateWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut PlatformWalletInfo {
        self.guard
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

#[cfg(feature = "shielded")]
fn check_recipient_hrp(
    recipient: &str,
    network: dashcore::Network,
) -> Result<(), PlatformWalletError> {
    use dpp::address_funds::PlatformAddress;

    let addr_is_mainnet = PlatformAddress::is_mainnet_bech32m(recipient).map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("invalid platform address: {e}"))
    })?;
    if addr_is_mainnet != (network == dashcore::Network::Mainnet) {
        let addr_class = if addr_is_mainnet {
            "mainnet"
        } else {
            "non-mainnet"
        };
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "platform address network mismatch: {addr_class} address, wallet {network:?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod profile_write_tests;

#[cfg(all(test, feature = "shielded"))]
mod private_contact_request_redrive_tests {
    use super::private_payments::private_contact_request_redrive_entries;
    use crate::wallet::identity::network::dashpay_contract;
    use crate::wallet::shielded::store::PendingRedrive;
    use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::SystemDataContract;
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    use dpp::state_transition::StateTransition;
    use dpp::version::PlatformVersion;

    fn private_document_create(
        data_contract_id: Identifier,
        document_type_name: &str,
        entries: Vec<BinaryData>,
    ) -> StateTransition {
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            data_contract_id,
            document_type_name.to_string(),
            entries,
            vec![action.clone(), action],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .unwrap()
    }

    fn redrive(st_bytes: Vec<u8>) -> PendingRedrive {
        PendingRedrive {
            activity_id: [1; 32],
            anchor: [7; 32],
            nullifiers: vec![[1; 32]],
            st_bytes,
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            anchor_height: None,
        }
    }

    #[test]
    fn should_load_the_bundled_dashpay_contract_under_its_published_id() {
        assert_eq!(
            dashpay_contract().expect("bundled DashPay").id(),
            SystemDataContract::Dashpay.id()
        );
    }

    #[test]
    fn should_read_dashpays_private_contact_requests_from_unconfirmed_spends() {
        let dashpay_id = dashpay_contract().unwrap().id();
        let entry = |byte: u8| BinaryData::new(vec![byte; 589]);
        let serialized = |transition: StateTransition| transition.serialize_to_bytes().unwrap();
        let redrives = [
            redrive(serialized(private_document_create(
                dashpay_id,
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                vec![entry(1), entry(2)],
            ))),
            redrive(serialized(private_document_create(
                Identifier::new([4; 32]),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                vec![entry(3)],
            ))),
            redrive(serialized(private_document_create(
                dashpay_id,
                "privateNote",
                vec![entry(4)],
            ))),
            redrive(vec![0xFF; 16]),
            redrive(serialized(private_document_create(
                dashpay_id,
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                vec![entry(5)],
            ))),
        ];
        assert_eq!(
            private_contact_request_redrive_entries(&redrives, dashpay_id),
            vec![entry(1), entry(2), entry(5)]
        );
        assert_eq!(
            private_contact_request_redrive_entries(&[] as &[PendingRedrive], dashpay_id),
            Vec::<BinaryData>::new()
        );
    }
}

#[cfg(all(test, feature = "shielded"))]
mod private_contact_request_payment_tests;

#[cfg(all(test, feature = "shielded"))]
mod check_recipient_hrp_tests {
    use super::*;
    use dpp::address_funds::PlatformAddress;

    fn recipient(network: dashcore::Network) -> String {
        PlatformAddress::P2pkh([0x11; 20]).to_bech32m_string(network)
    }

    #[test]
    fn devnet_address_into_devnet_wallet_is_accepted() {
        let addr = recipient(dashcore::Network::Devnet);
        assert!(addr.starts_with("tdash1"));
        assert!(check_recipient_hrp(&addr, dashcore::Network::Devnet).is_ok());
    }

    #[test]
    fn testnet_address_into_testnet_wallet_is_accepted() {
        let addr = recipient(dashcore::Network::Testnet);
        assert!(check_recipient_hrp(&addr, dashcore::Network::Testnet).is_ok());
    }

    #[test]
    fn tdash_address_crosses_the_tdash_shared_networks() {
        let testnet_addr = recipient(dashcore::Network::Testnet);
        assert!(check_recipient_hrp(&testnet_addr, dashcore::Network::Devnet).is_ok());
        assert!(check_recipient_hrp(&testnet_addr, dashcore::Network::Regtest).is_ok());
        let devnet_addr = recipient(dashcore::Network::Devnet);
        assert!(check_recipient_hrp(&devnet_addr, dashcore::Network::Testnet).is_ok());
    }

    #[test]
    fn mainnet_address_into_testnet_wallet_is_rejected() {
        let addr = recipient(dashcore::Network::Mainnet);
        assert!(addr.starts_with("dash1"));
        let err = check_recipient_hrp(&addr, dashcore::Network::Testnet).unwrap_err();
        std::assert_matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains("network mismatch"),
            "unexpected error: {err:?}");
    }

    #[test]
    fn mainnet_address_into_devnet_wallet_is_rejected() {
        let addr = recipient(dashcore::Network::Mainnet);
        let err = check_recipient_hrp(&addr, dashcore::Network::Devnet).unwrap_err();
        std::assert_matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains("network mismatch"),
            "unexpected error: {err:?}");
    }

    #[test]
    fn uppercase_recipient_is_accepted() {
        let addr = recipient(dashcore::Network::Testnet).to_uppercase();
        assert!(check_recipient_hrp(&addr, dashcore::Network::Testnet).is_ok());
    }

    #[test]
    fn non_platform_hrp_reports_not_a_platform_address() {
        let err = check_recipient_hrp(
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
            dashcore::Network::Testnet,
        )
        .unwrap_err();
        std::assert_matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains("not a platform address"),
            "unexpected error: {err:?}");
    }

    #[test]
    fn missing_separator_errors_without_panic() {
        let err = check_recipient_hrp("nodelimiterhere", dashcore::Network::Testnet).unwrap_err();
        std::assert_matches!(&err, PlatformWalletError::ShieldedBuildError(m)
                if m.contains("invalid platform address"),
            "unexpected error: {err:?}");
    }

    #[test]
    fn empty_recipient_errors_without_panic() {
        let err = check_recipient_hrp("", dashcore::Network::Testnet).unwrap_err();
        std::assert_matches!(&err, PlatformWalletError::ShieldedBuildError(m)
                if m.contains("invalid platform address"),
            "unexpected error: {err:?}");
    }
}

#[cfg(all(test, feature = "shielded"))]
mod shield_input_selection_tests;
