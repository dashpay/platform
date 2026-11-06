//! The main PlatformWallet struct combining core, identity (+DashPay), and platform sub-wallets.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, OnceLock};

use dashcore::{OutPoint, Txid};
use dpp::prelude::CoreBlockHeight;
use key_wallet::account::AccountType;
#[cfg(feature = "shielded")]
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
#[cfg(feature = "shielded")]
use key_wallet::PlatformP2PKHAddress;
use key_wallet_manager::WalletManager;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::asset_lock::manager::AssetLockManager;
use super::asset_lock::tracked::TrackedAssetLock;
use super::core::{CoreWallet, WalletBalance, WalletGeneration};
use super::identity::network::{
    identity_create_size_for_inputs, identity_funding_fee_for_inputs,
    refuse_keys_the_network_refuses_now, stored_input_key_refusal, top_up_fee_for_inputs,
    top_up_size_for_inputs, IdentityFundingInputs, NoStoredKeyAddressSigner, TopUpScope,
};
#[cfg(feature = "shielded")]
use super::identity::state::manager::NewIdentityKeyOrigin;
use super::identity::{IdentityManager, IdentityWallet};
#[cfg(feature = "shielded")]
use super::persister::PrivatePaymentRestoreRetry;
use super::persister::WalletPersister;
#[cfg(feature = "shielded")]
use super::platform_addresses::merge_platform_payment_candidate_addresses;
use super::platform_addresses::PlatformAddressWallet;
#[cfg(feature = "shielded")]
use super::shielded::note_selection::ensure_positive_amount;
#[cfg(feature = "shielded")]
use super::shielded::operations::shield_fee_reserve_credits;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
#[cfg(feature = "shielded")]
use crate::validated_shielded_address;
#[cfg(feature = "shielded")]
use crate::BlockTime;
use crate::{DashPayProfile, PaymentAddressUpdate, ProfileUpdate};
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
#[cfg(feature = "shielded")]
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
#[cfg(feature = "shielded")]
use {
    super::identity::network::{
        dashpay_contract, restore_journaled_private_payments, seed_verified_key_ids,
        JournaledPrivatePayment, KeyExchangeSource, KeyExchangeToSend, KeyExchangeWriteSource,
    },
    super::shielded::operations::{
        discharge_read_back_private_payments, private_document_create_from_pool_with_metadata,
        token_purchase_from_pool, token_shielded_transfer, token_unshield, PrivateDocumentPurpose,
        ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome,
    },
    super::shielded::store::{
        PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, PrivatePaymentRecord,
    },
    super::shielded::tips::PreparedTipAccount,
    super::shielded::token_pool_identity::{
        token_direct_purchase_to_pool_from_identity, token_mint_to_pool_from_identity,
        token_shield_from_identity, TokenPoolDepositor,
    },
    super::shielded::token_pool_identity_spend::{
        token_burn_from_pool_from_identity, token_shielded_transfer_from_identity,
        token_unshield_from_identity, TokenPoolIdentitySpender,
    },
    super::shielded::{
        is_shielded_identity_account, AccountViewingKeys, FileBackedShieldedStore,
        NetworkShieldedCoordinator, OrchardKeySet, ShieldedBalanceSource,
        ShieldedLocalBalanceState, ShieldedStore,
    },
    crate::util::now_ms,
    crate::{
        AutoAcceptProofSource, ContactCryptoProvider, ContactRequest, EstablishedContact,
        KeyExchangeSendOutcome, KeyExchangeWriterCryptoProvider, NewPrivateDocumentEntry,
        PaymentStarted, PrivateDocumentEntryCreated,
    },
    dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
    dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
    dpp::address_funds::OrchardAddress,
    dpp::balances::credits::TokenAmount,
    dpp::data_contract::accessors::v0::DataContractV0Getters,
    dpp::data_contract::TokenContractPosition,
    dpp::data_contracts::SystemDataContract,
    dpp::platform_value::BinaryData,
    dpp::serialization::PlatformDeserializableTrusted,
    dpp::shielded::builder::OrchardProver,
    dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0,
    dpp::state_transition::StateTransition,
    dpp::system_data_contracts::key_exchange_contract,
    sha2::{Digest, Sha256},
    std::sync::atomic::{AtomicU64, Ordering},
};

/// Unique identifier for a wallet (32-byte hash).
pub type WalletId = [u8; 32];

/// What a private contact request reply is paid with, which
/// [`PlatformWallet::accept_contact_request_replying_in_kind`] asks for only when the reply is
/// private: the shielded coordinator, the seed the spend authority is derived from (dropped once it
/// is), the shielded account and the prover.
#[cfg(feature = "shielded")]
pub struct PrivateReplyPayment<P, Seed> {
    pub coordinator: Arc<NetworkShieldedCoordinator>,
    pub seed: Seed,
    pub account: u32,
    pub prover: P,
}

/// Cached capacity snapshot for shielding a Platform Payment account.
#[cfg(feature = "shielded")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedShieldPreflight {
    /// Whether the account can shield at least one credit.
    pub can_shield: bool,
    /// Sum of all funded candidate addresses in the payment account.
    pub account_balance_credits: Credits,
    /// Sum of the lexicographically earliest representable candidate set.
    pub usable_balance_credits: Credits,
    /// Balance retained on input 0 for the transition fee — the versioned
    /// [`shield_fee_reserve_credits`] value the plan was computed with.
    pub fee_reserve_credits: Credits,
    /// Maximum claim accepted by the wallet's deterministic selector:
    /// `usable_balance_credits - fee_reserve_credits`, floored at zero.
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
/// Session-scoped memory, never persisted and never restored: it exists because `apply_chain_lock`
/// EVICTS a record from history the moment a chainlock buries it (default
/// `keep-finalized-transactions = OFF`), and a retry after that eviction would otherwise find
/// nothing and fall back into the proof wait the screen exists to prevent. The screen writes
/// entries when it observes a confirmed spender, retracts them when live history re-observes that
/// spender unconfirmed (a reorg demotes the record in place), and keeps reporting an entry whose
/// record has LEFT history: promotion-eviction is the only path that removes a record.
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
    /// [`ObservedInputConflict`].
    pub observed_input_conflicts: std::sync::Mutex<BTreeMap<OutPoint, ObservedInputConflict>>,
    /// Outpoints of this wallet's coins that a ChainLocked transaction
    /// spent, kept for the records the ChainLock dropped.
    pub finalized_spends: std::collections::HashSet<OutPoint>,
    /// DPNS name states with sale price (username marketplace), keyed by
    /// domain document id.
    pub dpns_name_states: BTreeMap<Identifier, crate::changeset::DpnsNameStateEntry>,
    /// Durable half of the DashPay coreHeight backfill guard: which receival contacts the
    /// historical rescan already covers, from which height each, and how far the rescan reached.
    pub dashpay_backfill: crate::changeset::DashPayBackfillRecord,
    /// Orders this wallet's queued `SyncHeightAdvanced` events against in-memory rewinds of its
    /// scan cursor; see [`RewindBarrier`](crate::changeset::core_bridge::RewindBarrier).
    pub rewind_barrier: crate::changeset::core_bridge::RewindBarrier,
    /// The collateral of every tracked masternode whose registration is known: outpoints this
    /// wallet locks once it holds the coin, whether the coin was here when the collateral became
    /// tracked or a transaction check brings it in later. A wallet that never holds the coin never
    /// locks it. In memory only, filled again from the tracked registry on load, so the collateral
    /// of a masternode the user stops tracking stays here until then; see `wallet::outpoint_locks`.
    pub(crate) tracked_collaterals: BTreeSet<OutPoint>,
    pub(crate) funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// A platform wallet that combines core UTXO functionality with identity management.
///
/// This is SPV-free. It needs only key material and an `Sdk`.
/// For SPV support, use [`PlatformWalletManager`](crate::manager::PlatformWalletManager).
///
/// # Cloning
///
/// `PlatformWallet` is cheaply cloneable (a few atomic increments). A clone is a
/// **shared handle** to the same mutable state — not an independent copy. All
/// clones see the same UTXOs, balances, and identities through the shared
/// `WalletManager` lock.
pub struct PlatformWallet {
    wallet_id: WalletId,
    pub(crate) sdk: Arc<dash_sdk::Sdk>,
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    // Sub-wallets that hold a broadcaster are monomorphized with
    // `SpvBroadcaster` — the only production broadcaster in use.
    // Swapping this out to another broadcaster is a three-line flip
    // right here plus the `new()` signature below; the sub-wallet
    // definitions themselves stay untouched.
    pub(crate) core: CoreWallet<SpvBroadcaster>,
    pub(crate) identity: IdentityWallet<SpvBroadcaster>,
    pub(crate) platform: PlatformAddressWallet,
    /// Shared asset lock manager.
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    /// Per-wallet persistence handle.
    persister: WalletPersister,
    /// This generation's shared state, cloned from `PlatformWalletInfo.generation`.
    pub(crate) generation: Arc<WalletGeneration>,
    #[cfg(feature = "shielded")]
    pub(crate) shielded_keys:
        Arc<RwLock<Option<std::collections::BTreeMap<u32, super::shielded::AccountViewingKeys>>>>,
    /// Per-wallet single-flight guard for shield-class operations
    /// (Type 15, and the identity-side Types 21 and 22). Two concurrent
    /// `shield` calls on one wallet would each fetch the same address
    /// nonce and build with `nonce + 1`, so the second to reach
    /// drive-abci is rejected as a replay after a ~30 s proof. Holding
    /// this across fetch → build → broadcast serializes the double-tap /
    /// retry-while-proving case. The identity-side operations also apply
    /// the proof-attested absolute identity balance, so holding it across
    /// their waits keeps those writes in execution order. `Arc` so cloned
    /// wallet handles share the one lock.
    #[cfg(feature = "shielded")]
    pub(crate) shield_guard: Arc<tokio::sync::Mutex<()>>,
    /// One shield-class spend at a time waits for `shield_guard`
    /// ([`Self::admit_single_flight_shielded_spend`]); the others wait here,
    /// holding nothing. Taken before every other lock of the wallet and
    /// held only until the spend has `shield_guard`.
    #[cfg(feature = "shielded")]
    shield_turn: Arc<tokio::sync::Mutex<()>>,
    /// Serializes changes to the bound shielded account set. A bind
    /// replaces the registration with the accounts it was given, so a
    /// caller that reads the current set and binds an augmented copy (tip
    /// preparation) must not interleave with another bind, or the other
    /// bind's ordinary accounts are dropped and their live state purged.
    /// Taken at the top of every bind entry point and by
    /// `shielded_add_account`, after the generation's lifecycle gate and
    /// the coordinator's operation admission, and before `shield_guard`.
    #[cfg(feature = "shielded")]
    pub(crate) shielded_config_lock: Arc<tokio::sync::Mutex<()>>,
    /// The tip account each identity's address was last prepared for in
    /// this session, after its slot was proved with the seed. Publication
    /// of a wallet tip address requires it, so an address is published only
    /// for the identity and slot it was prepared for, and invalidated by a
    /// coordinator Clear and by the wallet's removal. `Arc` so cloned wallet
    /// handles share it.
    #[cfg(feature = "shielded")]
    pub(crate) prepared_tip_accounts:
        Arc<std::sync::Mutex<BTreeMap<Identifier, PreparedTipAccount>>>,
    /// Held by a shielded tip from its admission until it returns, and only
    /// ever tried, never waited for: a second tip requested meanwhile is
    /// refused instead of paying again after the first. `Arc` so cloned
    /// wallet handles share it.
    #[cfg(feature = "shielded")]
    pub(crate) tip_send_in_progress: Arc<tokio::sync::Mutex<()>>,
    /// Set once this wallet has been removed from the manager, to stop
    /// a handle that outlives the removal from binding shielded state
    /// back onto the coordinator. Callers resolve an
    /// `Arc<PlatformWallet>` and then hold it across a bind that can
    /// take arbitrarily long (it may resolve a mnemonic through the
    /// host), so a removal can complete in the middle; without this
    /// flag the bind would re-register the wallet the removal just
    /// detached, and the next sync pass would re-fetch and re-persist
    /// shielded history the host believes it deleted. `Arc` so cloned
    /// wallet handles observe the one flag.
    #[cfg(feature = "shielded")]
    pub(crate) shielded_detached: Arc<std::sync::atomic::AtomicBool>,
    /// The coordinator this handle's shielded keys were last installed on,
    /// set by the install that publishes them. `shielded_add_account` is
    /// given no coordinator, so this is how it waits for a Clear and tells
    /// that one has run since the bind. `Arc` so cloned wallet handles
    /// share it.
    #[cfg(feature = "shielded")]
    shielded_binding: Arc<std::sync::Mutex<Option<ShieldedBinding>>>,
    /// This generation's restorations of its private contact request
    /// payments from a shielded store's journal: the store one last succeeded
    /// from, and the store a deferred one is queued for
    /// ([`Self::restore_private_payments_or_defer`]). `Arc` so cloned wallet
    /// handles share them.
    #[cfg(feature = "shielded")]
    private_payment_restores: Arc<std::sync::Mutex<PrivatePaymentRestores>>,
    /// One key exchange send at a time on this wallet
    /// ([`Self::send_key_exchange`]): held from a send's first check of its
    /// pair until its outcome is read, so two sends for one pair cannot both
    /// find no earlier one. Taken before every other lock of the wallet.
    /// `Arc` so cloned wallet handles share the one lock.
    #[cfg(feature = "shielded")]
    key_exchange_send_turn: Arc<tokio::sync::Mutex<()>>,
    /// The height of the latest block a key exchange payment of this wallet
    /// was proved settled at, since this process started: 0 before the first.
    /// A later send trusts its reading of the key exchange buckets only when
    /// it is held to counts proved at or after this block, which hold the
    /// entry that payment appended ([`Self::send_key_exchange`]). It is lost
    /// when the process ends; the shielded store keeps, across restarts, the
    /// height of a payment its scan settled
    /// (`Self::key_exchange_settled_floor`). `Arc` so cloned wallet handles
    /// share it.
    #[cfg(feature = "shielded")]
    key_exchange_settled_at_height: Arc<AtomicU64>,
    /// Test seam: while set, a shielded fund-from-asset-lock proof of this
    /// wallet (and its clones) fails instead of proving. Per wallet, so a
    /// test's fault reaches no other test's wallet.
    #[cfg(all(test, feature = "shielded"))]
    pub(crate) fail_shield_from_asset_lock_proof: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(feature = "shielded")]
fn ensure_ordinary_shielded_accounts(accounts: &[u32]) -> Result<(), PlatformWalletError> {
    match accounts
        .iter()
        .find(|account| super::shielded::is_shielded_identity_account(**account))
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

/// A coordinator a wallet handle's shielded keys were installed on, with the coordinator's clear
/// generation at that install: a later generation means a Clear has dropped the registration since.
#[cfg(feature = "shielded")]
#[derive(Clone)]
struct ShieldedBinding {
    coordinator: std::sync::Weak<NetworkShieldedCoordinator>,
    clear_generation: u64,
}

impl PlatformWallet {
    /// Access the core wallet (balance, UTXOs, addresses).
    pub fn core(&self) -> &CoreWallet<SpvBroadcaster> {
        &self.core
    }

    /// Access the identity wallet.
    pub fn identity(&self) -> &IdentityWallet<SpvBroadcaster> {
        &self.identity
    }

    /// Access the platform address wallet.
    pub fn platform(&self) -> &PlatformAddressWallet {
        &self.platform
    }

    /// Access the shared asset lock manager.
    pub fn asset_locks(&self) -> &Arc<AssetLockManager<SpvBroadcaster>> {
        &self.asset_locks
    }

    /// Get the wallet ID.
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// The Dash network this wallet operates on. Delegates to the
    /// asset-lock manager, which is the single source of truth.
    pub fn network(&self) -> dashcore::Network {
        self.asset_locks.network()
    }

    /// Get a reference to the SDK.
    pub fn sdk(&self) -> &dash_sdk::Sdk {
        &self.sdk
    }

    /// Clone the underlying `Arc<dash_sdk::Sdk>` so callers (e.g. FFI async blocks moved onto a
    /// worker runtime) can hold an independently-owned SDK handle without keeping the
    /// `PlatformWallet` borrow alive.
    pub fn sdk_arc(&self) -> Arc<dash_sdk::Sdk> {
        Arc::clone(&self.sdk)
    }

    /// Get a reference to the shared wallet manager lock.
    pub fn wallet_manager(&self) -> &Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
        &self.wallet_manager
    }

    /// Get the lock-free balance for UI reads.
    pub fn balance(&self) -> &WalletBalance {
        self.generation.balance()
    }

    /// This wallet's [`WalletGeneration`] `Arc` — its generation identity and
    /// lifecycle gate. See [`CoreWallet::is_same_generation`].
    pub fn generation(&self) -> &Arc<WalletGeneration> {
        &self.generation
    }

    /// Get a reference to the per-wallet persistence handle.
    ///
    /// Callers that hold a `&PlatformWallet` and need to invoke mutation methods on
    /// [`ManagedIdentity`] (e.g. `set_dashpay_profile`, `record_dashpay_payment`, `add_identity`)
    /// must pass this persister so those methods can persist the resulting changeset immediately.
    pub fn persister(&self) -> &WalletPersister {
        &self.persister
    }

    /// Read-lock the wallet manager and return a guard that derefs to this
    /// wallet's `PlatformWalletInfo`.
    pub async fn state(&self) -> WalletStateReadGuard<'_> {
        WalletStateReadGuard {
            guard: self.wallet_manager.read().await,
            wallet_id: self.wallet_id,
        }
    }

    /// Write-lock the wallet manager and return a guard that derefs to this
    /// wallet's `PlatformWalletInfo` (with `DerefMut`).
    pub async fn state_mut(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager.write().await,
            wallet_id: self.wallet_id,
        }
    }

    /// Blocking read-lock.
    pub fn state_blocking(&self) -> WalletStateReadGuard<'_> {
        WalletStateReadGuard {
            guard: self.wallet_manager.blocking_read(),
            wallet_id: self.wallet_id,
        }
    }

    /// Blocking write-lock.
    ///
    /// Uses `tokio::sync::RwLock::blocking_write` — must NOT be called from within a tokio async
    /// context. Exists so sync callers (e.g. SPV-driven transaction processing) can reach mutation
    /// methods that require the wallet-manager write lock.
    pub fn state_mut_blocking(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager.blocking_write(),
            wallet_id: self.wallet_id,
        }
    }

    /// Top up an identity's credit balance by spending platform address balances, whoever owns the
    /// identity, then reconcile the spent addresses' local balances and nonces from the
    /// proof-attested post-spend `AddressInfos`.
    ///
    /// The identity is fetched from Platform and never added to the identity manager. When the
    /// identity manager holds it (one of this wallet's own identities), its cached balance is
    /// written back from the proof, so the host does not have to decide whether the identity is its
    /// own. Reconciliation failures are logged inside the seam rather than propagated — Platform
    /// already accepted the top-up, and a later sync reconciles.
    ///
    /// The result stands only when its proof shows every input address at or past the nonce this
    /// top-up was signed with AND the identity balance above the balance the top-up started from,
    /// the one in the identity fetched from Platform before signing (not the identity manager's
    /// cached balance). Otherwise the proof does not prove this top-up executed: it is reported as
    /// `PlatformWalletError::Sdk` holding `dash_sdk::Error::StateTransitionResultUnconfirmed` (it
    /// may still execute, so do not submit it again), and neither the identity balance nor the
    /// addresses are updated from it. A later sync refreshes those balances but does not settle
    /// this top-up: the wallet keeps no record of it, so an unchanged balance cannot tell a lost
    /// broadcast from one still pending (a durable pending record is dashpay/platform#4270). So is
    /// a broadcast an endpoint refused once a dispatch may have reached it, an address-nonce
    /// refusal included: such a refusal proves nothing, so the top-up never reports
    /// [`PlatformWalletError::AddressNonceMismatch`].
    ///
    /// A wallet removed or re-created since this handle was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], with nothing fetched, signed or broadcast.
    /// The fetch and the signing run outside the wallet generation's lifecycle gate, so a removal
    /// never waits for the host's signer; the gate is taken once the top-up is signed and held from
    /// a second liveness check through the broadcast, the result wait, the balance write-back and
    /// the reconciliation, so a removal waits for those. A wallet removed while the host signed is
    /// refused with the same error, nothing broadcast. A caller must not hold the gate.
    pub async fn top_up_identity_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity(
            identity_id,
            inputs,
            address_signer,
            settings,
            TopUpScope::AnyIdentity,
        )
        .await
    }

    /// Top up an identity's credit balance by `amount` credits from the platform addresses of
    /// `account_index`, the wallet choosing the inputs: as
    /// [`Self::top_up_identity_from_addresses`], with the funding rows selected here.
    ///
    /// The inputs give the identity exactly `amount`, and the first of them (the lowest
    /// address, which pays the fee under `[DeductFromInput(0)]`) keeps `fee_reserve` credits
    /// to pay it from, and never less than the fee the network's protocol version requires it
    /// to afford, raised by the fee increase of `settings`. The caller names the reserve:
    /// Drive charges what it meters, storage included, and nothing on the client estimates
    /// that for a top-up yet (platform#3040), so `None` is refused before anything is asked
    /// of the network or the signer. A reserve below the metered fee leaves a top-up that
    /// takes the paying address down to it refused by the network; what is kept and not
    /// charged stays on the address. The
    /// candidates are those a transfer's automatic selection reads: the account's `P2pkh`
    /// addresses and those of its `P2pqkh` addresses `address_signer` can sign for
    /// (`can_sign_with`), the `P2pqkh` ones only where the network has the type, with their
    /// balances read from Platform; the signed top-up is held to the size a state transition
    /// may have. A `P2pqkh` address is spent with a key derived from the wallet's seed, which
    /// only a signer built for it holds
    /// ([`P2pqkhSeedSigner`](crate::wallet::platform_addresses::P2pqkhSeedSigner), by itself
    /// or inside a [`WithP2pqkhSigner`](crate::wallet::platform_addresses::WithP2pqkhSigner)).
    ///
    /// The kept fee counts no stored input key, so a signer whose `P2pqkh` witness asks
    /// Platform to store its public key is refused before anything is sent; to store keys,
    /// name the inputs ([`Self::top_up_identity_from_addresses`]). A selection that cannot be
    /// made (too little on the account, no input able to keep the fee, a top-up too large) is
    /// refused before anything is signed.
    ///
    /// Returns the identity's new credit balance: for a managed identity the one the identity
    /// manager keeps.
    pub async fn top_up_identity_from_account_addresses<S>(
        &self,
        identity_id: &Identifier,
        account_index: u32,
        amount: Credits,
        fee_reserve: Option<Credits>,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
    {
        let Some(fee_reserve) = fee_reserve else {
            return Err(PlatformWalletError::AddressOperation(
                "An automatic top-up needs the credits its paying address keeps for the fee: \
                 the wallet has no estimate of the fee Platform charges for a top-up, so the \
                 caller names the reserve."
                    .to_string(),
            )
            .before_dispatch());
        };
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or(0);
        // The selection keeps the paying input's fee without the storage of an input's public
        // key, so a witness asking for one is refused before it is sent.
        let address_signer = NoStoredKeyAddressSigner::new(address_signer);
        let topped_up = self
            .top_up_identity_with(
                identity_id,
                async {
                    // The fees are worked out at the SDK's version when the selection first
                    // asks for one: after the candidates were looked up, which brings an SDK
                    // that tracks the network up to the network's version.
                    let fees = OnceLock::new();
                    let inputs = self
                        .platform
                        .auto_select_identity_funding_inputs(
                            account_index,
                            amount,
                            &BTreeMap::new(),
                            |input_count| {
                                fees.get_or_init(|| {
                                    top_up_fee_for_inputs(
                                        fee_reserve,
                                        user_fee_increase,
                                        self.sdk.version(),
                                    )
                                })(input_count)
                            },
                            top_up_size_for_inputs(*identity_id, user_fee_increase, || {
                                self.sdk.version()
                            }),
                            &address_signer,
                        )
                        .await?;
                    self.identity
                        .sign_top_up_from_addresses(
                            identity_id,
                            inputs,
                            &address_signer,
                            settings,
                            TopUpScope::AnyIdentity,
                        )
                        .await
                },
                |signed| self.identity.send_signed_top_up(signed),
            )
            .await;
        match topped_up {
            Err(_) if address_signer.refused_a_stored_key() => Err(stored_input_key_refusal()),
            topped_up => topped_up,
        }
    }

    /// Top up an identity the identity manager holds, as
    /// [`Self::top_up_identity_from_addresses`] does.
    ///
    /// Returns the identity's new credit balance.
    #[deprecated(
        note = "use `top_up_identity_from_addresses`, which tops up any identity and writes a \
                managed identity's balance back"
    )]
    pub async fn top_up_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity(
            identity_id,
            inputs,
            address_signer,
            settings,
            TopUpScope::ManagedOnly,
        )
        .await
    }

    /// Top up an identity this wallet does not manage: now
    /// [`Self::top_up_identity_from_addresses`], which tops up any identity.
    ///
    /// The identity is fetched from Platform and never added to the identity manager. Should the
    /// identity manager hold it after all, its cached balance is written back from the proof.
    #[deprecated(
        note = "use `top_up_identity_from_addresses`, which tops up any identity and writes a \
                managed identity's balance back"
    )]
    pub async fn top_up_external_identity_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity_from_addresses(identity_id, inputs, address_signer, settings)
            .await
    }

    async fn top_up_identity<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
        scope: TopUpScope,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity_with(
            identity_id,
            self.identity.sign_top_up_from_addresses(
                identity_id,
                inputs,
                address_signer,
                settings,
                scope,
            ),
            |signed| self.identity.send_signed_top_up(signed),
        )
        .await
    }

    pub(crate) async fn top_up_identity_with<T, SendFut>(
        &self,
        identity_id: &Identifier,
        sign: impl Future<Output = Result<T, PlatformWalletError>>,
        send: impl FnOnce(T) -> SendFut,
    ) -> Result<Credits, PlatformWalletError>
    where
        SendFut:
            Future<Output = Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError>>,
    {
        let removed = || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id));
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        // Nothing reached the network before `send`: an error building or
        // signing the top-up (a short input, an oversized transition) is a
        // refusal before dispatch, keeping its diagnostic.
        let signed = sign.await.map_err(PlatformWalletError::before_dispatch)?;
        let lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let (address_infos, new_balance, metadata) = send(signed).await?;
        let proof_height = metadata.height;
        let new_balance = self
            .identity
            .record_top_up_balance(identity_id, new_balance, metadata, &lifecycle)
            .await;
        self.platform
            .reconcile_address_infos(&address_infos, proof_height, "identity top-up")
            .await;
        Ok(new_balance)
    }

    /// Register a new identity funded by platform-address balances, then
    /// reconcile the spent funding addresses' local balances and nonces
    /// from the proof-attested post-spend `AddressInfos`.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_from_addresses<IS, AS>(
        &self,
        identity: &Identity,
        inputs: IdentityFundingInputs,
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
        let (registered_identity, address_infos, proof_height) = match inputs {
            IdentityFundingInputs::Explicit(inputs) => {
                self.identity
                    .register_from_addresses(
                        identity,
                        inputs,
                        output,
                        identity_index,
                        identity_signer,
                        input_address_signer,
                        settings,
                    )
                    .await?
            }
            IdentityFundingInputs::Auto {
                account_index,
                amount,
            } => {
                let user_fee_increase = settings
                    .and_then(|settings| settings.user_fee_increase)
                    .unwrap_or(0);
                let network_version =
                    refuse_keys_the_network_refuses_now(&self.sdk, identity.public_keys().values())
                        .await?;
                let fee_for_inputs = identity_funding_fee_for_inputs(
                    identity.public_keys().values(),
                    output.is_some(),
                    user_fee_increase,
                    network_version,
                )?;
                let create_size = identity_create_size_for_inputs(
                    identity.public_keys().values(),
                    output,
                    user_fee_increase,
                );
                let excluded: BTreeMap<PlatformAddress, Credits> = output.into_iter().collect();
                let total = amount
                    .checked_add(output.map_or(0, |(_, credits)| credits))
                    .ok_or(PlatformWalletError::InputSumOverflow)?;
                let inputs = self
                    .platform
                    .auto_select_identity_funding_inputs(
                        account_index,
                        total,
                        &excluded,
                        fee_for_inputs,
                        create_size,
                        input_address_signer,
                    )
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let address_signer = NoStoredKeyAddressSigner::new(input_address_signer);
                match self
                    .identity
                    .register_from_addresses(
                        identity,
                        inputs,
                        output,
                        identity_index,
                        identity_signer,
                        &address_signer,
                        settings,
                    )
                    .await
                {
                    Ok(registered) => registered,
                    Err(_) if address_signer.refused_a_stored_key() => {
                        return Err(stored_input_key_refusal());
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        self.platform
            .reconcile_address_infos(&address_infos, proof_height, "identity registration")
            .await;
        Ok(registered_identity)
    }

    /// Transfer credits from an identity to platform addresses, then reconcile any wallet-owned
    /// recipient addresses' local balances from the proof-attested `AddressInfos` (recipients
    /// belonging to third parties are skipped by the seam).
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
            .identity
            .transfer_credits_to_addresses_with_external_signer(
                identity_id,
                recipient_addresses,
                signer,
                settings,
            )
            .await?;
        self.platform
            .reconcile_address_infos(&address_infos, proof_height, "credit transfer to addresses")
            .await;
        Ok(new_balance)
    }

    /// Non-blocking read-lock. Returns `None` if the lock is currently held by a writer, or cannot
    /// be acquired without parking the thread. Safe to call from any context — never panics, never
    /// blocks. Intended for sync callers that run on a tokio runtime thread (e.g. egui UI render
    /// callbacks) where blocking variants would panic and async variants cannot be awaited.
    pub fn try_state(&self) -> Option<WalletStateReadGuard<'_>> {
        self.wallet_manager
            .try_read()
            .ok()
            .map(|guard| WalletStateReadGuard {
                guard,
                wallet_id: self.wallet_id,
            })
    }

    /// Non-blocking write-lock. Returns `None` if the lock is currently
    /// held by any reader or writer. Same safety properties as
    /// [`try_state`]: never panics, never blocks.
    pub fn try_state_mut(&self) -> Option<WalletStateWriteGuard<'_>> {
        self.wallet_manager
            .try_write()
            .ok()
            .map(|guard| WalletStateWriteGuard {
                guard,
                wallet_id: self.wallet_id,
            })
    }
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
        // Build the per-wallet persister handle once and share it with
        // the sub-wallets that need to queue their own changesets
        // (currently just `AssetLockManager` — see Item 8 sub-step 1a).
        let wallet_persister = WalletPersister::new(wallet_id, persister);

        let core = CoreWallet::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&broadcaster),
            Arc::clone(&generation),
        );

        // Asset-lock broadcaster is pinned to `SpvBroadcaster`; the
        // identity wallet's DashPay payment broadcaster uses a clone
        // of the same Arc since production currently runs one
        // broadcaster type across the stack.
        let dashpay_broadcaster = Arc::clone(&broadcaster);

        let mined_height_locator = Arc::new(
            crate::wallet::asset_lock::sync::locate::DapiSpvLocator::new(
                Arc::clone(&sdk),
                Arc::clone(&broadcaster)
                    as Arc<dyn crate::wallet::asset_lock::sync::locate::BlockHeaderSource>,
            ),
        );
        let asset_locks = Arc::new(
            AssetLockManager::new(
                Arc::clone(&sdk),
                Arc::clone(&wallet_manager),
                wallet_id,
                lock_notify,
                broadcaster,
                wallet_persister.clone(),
                Arc::clone(&generation),
            )
            .with_mined_height_locator(mined_height_locator),
        );
        #[cfg(feature = "shielded")]
        let shielded_keys = Arc::new(RwLock::new(None));
        #[cfg(feature = "shielded")]
        let prepared_tip_accounts = Arc::new(std::sync::Mutex::new(BTreeMap::new()));

        let identity: IdentityWallet<SpvBroadcaster> = IdentityWallet {
            sdk: Arc::clone(&sdk),
            wallet_manager: Arc::clone(&wallet_manager),
            wallet_id,
            asset_locks: Arc::clone(&asset_locks),
            persister: wallet_persister.clone(),
            sync_fault,
            durable_cursors,
            generation: Arc::clone(&generation),
            broadcaster: dashpay_broadcaster,
            // DashPay write helper: forwards to the live SDK, erasing its
            // generic write signatures behind concrete by-value methods.
            sdk_writer: Arc::new(
                crate::wallet::identity::network::sdk_writer::SdkWriter::new(Arc::clone(&sdk)),
            ),
            document_erase_gate: Default::default(),
            dpns_operation_gate: Default::default(),
            dpns_sync_progress: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: super::shielded::ContactShieldedAddresses::new(Arc::clone(
                &shielded_keys,
            )),
        };

        let platform = PlatformAddressWallet::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&asset_locks),
            wallet_persister.clone(),
            Arc::clone(&generation),
        );

        Self {
            wallet_id,
            sdk,
            wallet_manager,
            core,
            identity,
            platform,
            asset_locks,
            persister: wallet_persister,
            generation,
            #[cfg(feature = "shielded")]
            shielded_keys,
            #[cfg(feature = "shielded")]
            shield_guard: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "shielded")]
            shield_turn: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "shielded")]
            shielded_config_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "shielded")]
            prepared_tip_accounts,
            #[cfg(feature = "shielded")]
            tip_send_in_progress: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "shielded")]
            shielded_detached: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(feature = "shielded")]
            shielded_binding: Arc::default(),
            #[cfg(feature = "shielded")]
            private_payment_restores: Arc::default(),
            #[cfg(feature = "shielded")]
            key_exchange_send_turn: Arc::default(),
            #[cfg(feature = "shielded")]
            key_exchange_settled_at_height: Arc::default(),
            #[cfg(all(test, feature = "shielded"))]
            fail_shield_from_asset_lock_proof: Arc::default(),
        }
    }

    /// Bind a shielded (Orchard) sub-wallet to this `PlatformWallet`.
    ///
    /// Derives ZIP-32 Orchard keys for every entry of `accounts`
    /// from `seed` (a 32-252 byte BIP-39 seed; see
    /// [`SpendingKey::from_zip32_seed`]), which must be the seed this
    /// wallet was created from: one whose root public key gives this
    /// wallet's id. Another seed is refused with
    /// `ShieldedKeyDerivation("The supplied seed does not belong to this
    /// wallet")` before anything is stored, as its keys would give out
    /// addresses a restore from the wallet's own seed never finds. It
    /// installs the
    /// viewing-grade half (FVK / IVK / OVK / default address) on
    /// this handle and the coordinator's registry. The caller is
    /// responsible for sourcing the seed (e.g. via the host
    /// `MnemonicResolverHandle`) and for zeroizing it once this
    /// call returns. The seed is not retained, and neither is any
    /// `SpendAuthorizingKey` — spend operations re-derive it from
    /// a caller-supplied seed per call.
    ///
    /// The derived per-account viewing keys are queued to the host
    /// persister (as raw 96-byte FVK encodings) so later launches
    /// can rebind via [`bind_shielded_from_persisted`] without
    /// resolving the mnemonic at all.
    ///
    /// Idempotent on the coordinator the wallet is bound on: a second call
    /// there replaces the previously-bound shielded wallet. A different
    /// coordinator is refused while the one the wallet is bound on exists.
    ///
    /// `accounts` must be non-empty; pass `&[0]` for the
    /// single-account default. They are the ordinary accounts to bind,
    /// not the whole bound set. The bind adds to them:
    ///
    /// - the identity account (`shielded_identity_account_index`) of
    ///   every identity this wallet holds with a recorded index;
    /// - every identity account with a persisted viewing key, so the
    ///   account of an identity removed since keeps scanning.
    ///
    /// The bound set can therefore be larger than the request, and each
    /// added account is one more to scan. Pass the ordinary accounts
    /// again on the next bind, never the bound set: it can hold more
    /// accounts than the host bindings accept in one request.
    ///
    /// Fails, before anything is derived, stored or registered, for a
    /// `coordinator` of another network than this wallet's, for a
    /// `coordinator` other than the one the wallet is already bound on while
    /// that one exists, and for an
    /// account number of the range reserved for identity accounts
    /// (`is_shielded_identity_account`): such an account is bound from its
    /// identity or its persisted viewing key, never by its number, so an
    /// ordinary account cannot be the account of an identity.
    ///
    /// Holds the wallet generation's lifecycle gate from the attachment
    /// check until the keys are stored and installed, so a removal of the
    /// wallet waits for a bind in flight, and a bind admitted after a
    /// removal stores nothing. A caller must not hold the gate.
    ///
    /// Holds the coordinator's operation admission the same way, so a
    /// Clear is refused while a bind is in flight
    /// ([`PlatformWalletError::ShieldedOperationInProgress`]): the host,
    /// which wipes its own rows once a Clear returns, cannot wipe them and
    /// then have the bind store its viewing keys after the wipe.
    /// A bind that waited for a Clear registers the wallet and restores
    /// nothing: the rows it reads may be the ones the host is about to
    /// wipe. A caller must not hold the admission either.
    ///
    /// [`bind_shielded_from_persisted`]: Self::bind_shielded_from_persisted
    /// [`SpendingKey::from_zip32_seed`]: grovedb_commitment_tree::SpendingKey::from_zip32_seed
    #[cfg(feature = "shielded")]
    pub async fn bind_shielded(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk.network)?;
        // Sampled before the first wait, so the install can tell that the
        // snapshot predates a Clear this bind waited for.
        let snapshot_generation = coordinator.clear_generation();
        // Fence generation teardown across attachment validation, host
        // viewing-key persistence, and coordinator/handle installation.
        let _lifecycle = self.core().generation_payment_guard().await;
        // And a Clear across the same span: one that completed between the
        // host load and the host store would have this bind write viewing
        // keys after the host wiped its rows.
        let _operation = coordinator.operation_guard().await;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        self.bind_shielded_locked_unfenced(seed, accounts, coordinator, snapshot_generation)
            .await
    }

    /// [`Self::bind_shielded`] for a caller that checked the coordinator's
    /// network and already holds the generation lifecycle guard, the
    /// coordinator's operation admission and `shielded_config_lock`.
    /// `snapshot_generation` is the coordinator's clear generation, sampled
    /// before the caller waited for the admission.
    #[cfg(feature = "shielded")]
    pub(crate) async fn bind_shielded_locked_unfenced(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        snapshot_generation: u64,
    ) -> Result<(), PlatformWalletError> {
        use super::shielded::{AccountViewingKeys, OrchardKeySet, SubwalletId};
        let required = crate::changeset::PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister.persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "shielded seedless restart requires persistence capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "shielded wallet requires at least one account".to_string(),
            ));
        }
        // Before anything is read or written: a wallet the manager has
        // dropped must not persist viewing keys the host can no longer
        // delete (see `ensure_shielded_attached`).
        self.ensure_shielded_attached()?;
        // The keys bound here are the ones every shielded address of the
        // wallet is derived from, so the seed must be the wallet's own.
        self.ensure_seed_of_this_wallet(seed)?;
        let network = self.sdk.network;
        let mut accounts: std::collections::BTreeSet<u32> = accounts.iter().copied().collect();
        accounts.extend(self.discovered_tip_accounts().await?);
        // Keep retired tip accounts scanning, including identities removed from
        // the local manager after their address was published.
        let start = self
            .persister
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        accounts.extend(
            start
                .shielded
                .viewing_keys
                .keys()
                .filter(|id| {
                    id.wallet_id == self.wallet_id
                        && super::shielded::is_shielded_identity_account(id.account_index)
                })
                .map(|id| id.account_index),
        );
        let mut account_views: std::collections::BTreeMap<u32, AccountViewingKeys> =
            std::collections::BTreeMap::new();
        for &account in &accounts {
            // The full keyset (with its `SpendAuthorizingKey`) is dropped at the end of
            // this iteration — only the viewing half survives.
            let ks = OrchardKeySet::from_seed(seed, network, account)?;
            account_views.insert(account, ks.viewing_keys());
        }

        // Refuse to overwrite a persisted viewing key with a different
        // one. The durable notes, activity and sync watermark this
        // wallet already has are keyed by `(wallet_id, account_index)`
        // alone — nothing records which key produced them — so a row
        // written under the old key is indistinguishable from one
        // written under the new. Upserting the new key would leave the
        // old key's notes attributed to it (unspendable, yet counted)
        // and its watermark in force (hiding the new key's own
        // history). No legitimate flow re-keys an account in place, so
        // treat it like the malformed-row case below: surface it rather
        // than silently mixing two keys' state. The recovery is a
        // shielded Clear, which drops both sides at once.
        for (account, views) in &account_views {
            let id = SubwalletId::new(self.wallet_id, *account);
            if let Some(persisted) = start.shielded.viewing_keys.get(&id) {
                if persisted.as_slice() != views.to_fvk_bytes().as_slice() {
                    return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                        "persisted shielded viewing key for account {account} differs from the \
                         one derived from this seed; clear shielded state before binding a \
                         re-keyed account"
                    )));
                }
            }
        }

        // Persist the viewing keys while the seed is legitimately present, so
        // every later launch can rebind seedlessly. Do not install the in-memory
        // keys when persistence rejects the write: that would advertise a
        // working shielded bind that cannot survive restart.
        let mut cs = crate::changeset::ShieldedChangeSet::default();
        for (account, views) in &account_views {
            cs.record_viewing_key(
                SubwalletId::new(self.wallet_id, *account),
                views.to_fvk_bytes(),
            );
        }
        self.persister
            .store(crate::changeset::PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            })
            .map_err(|e| {
                PlatformWalletError::Persistence(format!(
                    "failed to persist shielded viewing keys before bind: {e}"
                ))
            })?;

        // Hand the snapshot loaded above to the install step. It predates
        // the viewing-key upsert just made, which is safe precisely
        // because the loop above proved the derived keys equal the
        // persisted ones: the rows the restore filters on are unchanged
        // by that write.
        self.install_shielded_views(account_views, coordinator, start, snapshot_generation)
            .await
    }

    /// Bind the shielded sub-wallet from viewing keys persisted by a
    /// prior seed-backed [`bind_shielded`](Self::bind_shielded),
    /// without touching the wallet seed.
    ///
    /// Reads the persister's start-state snapshot for this wallet's
    /// per-account FVK rows and installs the reconstructed
    /// viewing-grade material exactly like a seed bind. Returns
    /// `Ok(false)` — with no state change — when the persister has no
    /// viewing key for at least one entry of `accounts` (first bind
    /// after create/import, or legacy persistence predating viewing-key
    /// rows); the caller then falls back to the seed path. A persisted
    /// row that fails to decode is an error, not a fallback — silent
    /// re-resolution would mask persistence corruption.
    ///
    /// `accounts` are the ordinary accounts, as for
    /// [`bind_shielded`](Self::bind_shielded): the same identity accounts
    /// are added to them, so the bound set can be larger than the
    /// request. One of those without a persisted viewing key (an identity
    /// found since the last seed-backed bind) also returns `Ok(false)`.
    /// A `coordinator` of another network than this wallet's and an
    /// account number of the identity range are refused the same way, and
    /// the wallet generation's lifecycle gate and the
    /// coordinator's operation admission are held the same way: a caller
    /// must not hold either.
    #[cfg(feature = "shielded")]
    pub async fn bind_shielded_from_persisted(
        &self,
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> Result<bool, PlatformWalletError> {
        use super::shielded::{AccountViewingKeys, SubwalletId};
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk.network)?;
        // Sampled before the first wait, so the install can tell that the
        // snapshot predates a Clear this bind waited for.
        let snapshot_generation = coordinator.clear_generation();
        // Keep the generation alive from attachment validation through the
        // persisted snapshot read and coordinator/handle installation.
        let _lifecycle = self.core().generation_payment_guard().await;
        // A Clear is refused while this bind runs, as for a seed bind.
        let _operation = coordinator.operation_guard().await;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        let required = crate::changeset::PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister.persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "shielded seedless restart requires persistence capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "shielded wallet requires at least one account".to_string(),
            ));
        }
        self.ensure_shielded_attached()?;
        let start = self
            .persister
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        let mut accounts: std::collections::BTreeSet<u32> = accounts.iter().copied().collect();
        // Newly discovered identities require their tip accounts too. Missing
        // FVKs must trigger seed-backed binding: skipping them would report a
        // successful restart while silently omitting recoverable tip history.
        accounts.extend(self.discovered_tip_accounts().await?);
        accounts.extend(
            start
                .shielded
                .viewing_keys
                .keys()
                .filter(|id| {
                    id.wallet_id == self.wallet_id
                        && super::shielded::is_shielded_identity_account(id.account_index)
                })
                .map(|id| id.account_index),
        );
        let mut account_views: std::collections::BTreeMap<u32, AccountViewingKeys> =
            std::collections::BTreeMap::new();
        for &account in &accounts {
            let id = SubwalletId::new(self.wallet_id, account);
            let Some(fvk_bytes) = start.shielded.viewing_keys.get(&id) else {
                return Ok(false);
            };
            let fvk_bytes: &[u8; 96] = fvk_bytes.as_slice().try_into().map_err(|_| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "persisted viewing key for account {account} is {} bytes, expected 96",
                    fvk_bytes.len()
                ))
            })?;
            account_views.insert(account, AccountViewingKeys::from_fvk_bytes(fvk_bytes)?);
        }
        // Hand the already-loaded snapshot to the install step so the
        // restore doesn't pay a second full persister load.
        self.install_shielded_views(account_views, coordinator, start, snapshot_generation)
            .await?;
        Ok(true)
    }

    /// Shared tail of the two bind paths: store the viewing-grade
    /// map on this handle, replace this wallet's registration on
    /// the coordinator, and rehydrate persisted notes / watermarks
    /// from `start` — the snapshot both callers have already loaded
    /// (one to reconstruct the viewing keys, the other to check them
    /// against the seed), so the restore never pays a second load.
    ///
    /// Runs as one coordinator install transaction, so a concurrent
    /// bind, wallet removal or Clear either happens entirely before or
    /// entirely after it — never between the key-slot write and the
    /// registration (which would leave sync decrypting under one key
    /// while addresses and spends use another), nor between the
    /// restore's registration check and its store write.
    ///
    /// Once installed, the reservations of the private contact requests the
    /// store holds unconfirmed payments for are restored into this wallet's
    /// identities ([`Self::restore_private_contact_payments`]), with no host
    /// call and no crypto provider.
    #[cfg(feature = "shielded")]
    async fn install_shielded_views(
        &self,
        account_views: std::collections::BTreeMap<u32, super::shielded::AccountViewingKeys>,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        start: crate::changeset::ClientStartState,
        snapshot_generation: u64,
    ) -> Result<(), PlatformWalletError> {
        self.install_shielded_views_in_one_transaction(
            account_views,
            coordinator,
            start,
            snapshot_generation,
        )
        .await?;
        // After the install transaction: the restore takes the store and
        // wallet locks on its own.
        self.restore_private_payments_or_defer(coordinator).await;
        Ok(())
    }

    /// Restore this wallet's private contact request payments from
    /// `coordinator`'s store at once, or, while the store is busy, on a task
    /// once it frees. It never waits for the store, which a running scan may
    /// hold for minutes while a host binds on its UI thread.
    ///
    /// A busy store holds the wallet's contact requests until the deferred
    /// restoration succeeds, unless this generation already restored from that
    /// store: then its reservations are in place and nothing is held or
    /// queued. At most one deferred restoration per store is queued: a bind
    /// while one waits queues none. The queue frees however its task ends,
    /// a panic or an abort included (`DeferredFinish`). Returns the task of
    /// the deferred restoration when one was queued.
    #[cfg(feature = "shielded")]
    pub(crate) async fn restore_private_payments_or_defer(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let restore = self.private_payment_restore(coordinator);
        match restore.restore_and_release(false).await {
            Ok(Some(_)) => None,
            Ok(None) => {
                if restore.restored_from_this_store() || !restore.queue_deferred() {
                    return None;
                }
                tracing::debug!(
                    wallet_id = %hex::encode(self.wallet_id),
                    "the shielded store is busy; private contact request payments are \
                     restored once it frees"
                );
                // Owned by the task's future from before it is first polled,
                // so the queue frees even for a task dropped unpolled.
                let restore = DeferredFinish(restore);
                Some(tokio::spawn(async move {
                    if let Err(error) = restore.0.restore_and_release(true).await {
                        tracing::warn!(
                            wallet_id = %hex::encode(restore.0.wallet_id),
                            %error,
                            "private contact request payments not restored; the wallet's \
                             contact requests stay held"
                        );
                    }
                }))
            }
            Err(error) => {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    %error,
                    "private contact request payments not restored at bind; the wallet's \
                     contact requests stay held until a restoration succeeds"
                );
                None
            }
        }
    }

    /// The body of [`Self::install_shielded_views`]: one coordinator install
    /// transaction.
    #[cfg(feature = "shielded")]
    async fn install_shielded_views_in_one_transaction(
        &self,
        account_views: std::collections::BTreeMap<u32, super::shielded::AccountViewingKeys>,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        start: crate::changeset::ClientStartState,
        snapshot_generation: u64,
    ) -> Result<(), PlatformWalletError> {
        // Serialize registration with identity-shield proof construction. Otherwise
        // an account could disappear before that operation arms its durable guard.
        let _shield_guard = self.shield_guard.lock().await;
        let install = coordinator.begin_install(self.wallet_id).await;

        // A wallet the manager has already removed must not be able to
        // re-register itself. Callers reach a bind through an
        // `Arc<PlatformWallet>` they resolved earlier and keep across
        // the (possibly seed-resolving, so arbitrarily long) bind, so
        // the removal can land in between; re-registering here would
        // resurrect the wallet on the coordinator, and the next sync
        // pass would re-fetch and re-persist shielded history the host
        // believes it deleted. Checked inside the transaction, which
        // `remove_wallet`'s unregister also has to take, so the two
        // cannot interleave.
        self.ensure_shielded_attached()?;

        // Refuse to re-key a bound account. Durable per-subwallet state
        // (notes, activity, watermark) is keyed by
        // `(wallet_id, account_index)` alone, so it cannot be attributed
        // to the key that produced it: installing a different key for an
        // account that already has state would leave notes the new
        // spend key cannot spend, and a watermark that makes the scan
        // skip the range where the new key's own notes live. There is no
        // legitimate flow that changes an account's key in place — see
        // `ShieldedChangeSet::viewing_keys` — so this is corruption or a
        // derivation change, and the host has to Clear (which wipes both
        // sides) before binding the new key.
        if let Some(account) = install.conflicting_account(&account_views).await {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "account {account} is already bound to a different shielded viewing key; \
                 clear shielded state before binding a re-keyed account"
            )));
        }

        // Compute idempotence BEFORE registering — after
        // register_wallet the registration always matches.
        let identical = install.registration_matches(&account_views).await;

        // (Re-)register on the coordinator. This is non-destructive
        // by construction: the persister handle is replaced, never
        // removed (a sync pass finishing mid-bind always finds one),
        // and per-subwallet store state is purged only for accounts
        // this registration DROPS or re-keys — accounts that remain
        // bound with the same viewing key keep their in-memory notes
        // and watermark. A re-bind racing an in-flight sync pass
        // therefore cannot wipe the pass's results (an
        // unregister-then-register cycle here would purge the whole
        // wallet — superseding the pass — and then restore a
        // pre-pass snapshot — the "note discovered by sync is
        // unspendable until app restart" / "every pass rescans from
        // 0" failure). Registration also runs BEFORE the restore so
        // the restore path's "is this account registered?" gate sees
        // this wallet's subwallets.
        install
            .register(account_views.clone(), self.persister.clone())
            .await?;
        // Record the coordinator before the next wait. A bind dropped while
        // it waits for the key slot below leaves the wallet registered on
        // `coordinator`, and the wallet must know it: a later bind on
        // another coordinator is refused only for a recorded one. The bind
        // holds the coordinator's operation admission, so no Clear runs
        // between this read of its generation and the bind's return.
        *self
            .shielded_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ShieldedBinding {
            coordinator: Arc::downgrade(coordinator),
            clear_generation: coordinator.clear_generation(),
        });
        // Publish wallet keys only after registration accepted the new shape.
        *self.shielded_keys.write().await = Some(account_views);

        // Idempotent re-bind fast path: hosts re-run bind liberally
        // (launch fires it twice — a direct call plus the wallet-set
        // observer — and again on Sync Now / wallet navigation). When
        // the registration is unchanged AND a prior hydration
        // succeeded, the coordinator's in-memory state is strictly
        // fresher than any persister snapshot (the snapshot's rows
        // were produced FROM it), so re-running the restore could
        // only re-apply older data — skip it. The hydration flag is
        // load-bearing: a matching registration alone doesn't prove
        // the store was ever hydrated (the first bind's load/restore
        // may have failed transiently), and
        // skipping on registration match alone would leave notes and
        // the watermark absent until a full rescan or restart.
        if identical && install.is_hydrated().await {
            return Ok(());
        }

        // Rehydrate per-subwallet notes / sync watermarks from
        // the persister's start state if any are present for
        // this wallet. The restore is additive and monotonic
        // (`restore_for_wallet` never rewinds a watermark or
        // overwrites a known note), so applying a snapshot on top
        // of retained live state is safe. Surface restore failures to
        // the host and leave hydration unset: an empty first-launch
        // snapshot succeeds, while an unreadable ledger must not look
        // like a successfully bound zero balance. A subsequent bind
        // retries rather than fast-pathing over an unhydrated store.
        // A Clear that completed after `start` was read wiped both the
        // store and (once it returned) the host's own rows, so this
        // snapshot describes state the user asked to be deleted.
        // Restoring it would put the notes back and re-arm the pre-Clear
        // watermark, which reports caught-up and suppresses the cold
        // rebuild Clear promises. Register (done above) but restore
        // nothing, and leave hydration unset so the next bind hydrates
        // from the host's post-Clear rows.
        if install.snapshot_predates_clear(snapshot_generation) {
            install.mark_hydrated(false).await;
            tracing::info!(
                wallet_id = %hex::encode(self.wallet_id),
                "Skipped shielded snapshot restore: shielded state was cleared while binding"
            );
            return Ok(());
        }

        match install.restore(&start.shielded).await {
            Ok(()) => install.mark_hydrated(true).await,
            Err(e) => {
                install.mark_hydrated(false).await;
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    error = %e,
                    "Failed to restore shielded snapshot at bind time"
                );
                return Err(e);
            }
        }
        Ok(())
    }

    /// Add another ZIP-32 account to the already-bound shielded
    /// sub-wallet. Returns `ShieldedNotBound` if `bind_shielded`
    /// hasn't run yet. `seed` must be the wallet's own, as for
    /// [`bind_shielded`](Self::bind_shielded), and is refused with the
    /// same error otherwise.
    ///
    /// **Caveat**: notes belonging to `account` that already
    /// landed on-chain before the bind call only become spendable
    /// after a tree wipe + re-sync. Hosts that need to discover
    /// historical funds for a freshly-added account should drop
    /// the commitment-tree DB and call [`bind_shielded`] again
    /// with the full account list.
    ///
    /// Holds the wallet generation's lifecycle gate as
    /// [`bind_shielded`](Self::bind_shielded) does: a caller must not
    /// hold it.
    ///
    /// Holds the operation admission of the coordinator the keys were
    /// installed on as well, so a Clear is refused while an add is in
    /// flight. Once a Clear has run since that bind this returns
    /// `ShieldedNotBound` and stores nothing: the Clear dropped the wallet's
    /// registration, so the wallet is bound again first. A caller must not
    /// hold the admission.
    ///
    /// An account number of the range reserved for identity accounts is
    /// refused, as in a bind.
    #[cfg(feature = "shielded")]
    pub async fn shielded_add_account(
        &self,
        seed: &[u8],
        account: u32,
    ) -> Result<(), PlatformWalletError> {
        use super::shielded::{OrchardKeySet, SubwalletId};
        ensure_ordinary_shielded_accounts(&[account])?;
        // The added account's keys are derived from `seed`, as a bind's are, so
        // it must be the wallet's own (`ensure_seed_of_this_wallet`).
        self.ensure_seed_of_this_wallet(seed)?;
        let required = crate::changeset::PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister.persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "shielded account persistence requires capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        // Serialized with the binds: tip preparation rebinds a snapshot of
        // the account set, which would drop an account inserted mid-way.
        // The lifecycle gate spans attachment validation through host
        // persistence and the final handle mutation.
        let _lifecycle = self.core().generation_payment_guard().await;
        // A Clear is refused while this add runs, as it is for a bind: one
        // completing between the host load and the host store below would
        // have the viewing key written after the host wiped its rows.
        let coordinator = self
            .shielded_binding()
            .and_then(|binding| binding.coordinator.upgrade());
        let _operation = match coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.operation_guard().await),
            None => None,
        };
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_attached()?;
        self.ensure_shielded_binding_stands(coordinator.as_ref())?;
        // Everything that calls into the host — the snapshot read below
        // and the viewing-key write further down — stays OUTSIDE the key
        // slot's lock. A host callback invoked while this write guard is
        // held would deadlock against a concurrent bind, which takes the
        // coordinator's lifecycle mutex and then this same slot: the
        // callback re-enters the FFI, waits on the lifecycle mutex, and
        // the bind holding it waits on the slot the callback's caller
        // never released. It also keeps the slot free for the address /
        // balance reads that run constantly while this does host I/O.
        {
            let slot = self.shielded_keys.read().await;
            let keys = slot.as_ref().ok_or(PlatformWalletError::ShieldedNotBound)?;
            if keys.contains_key(&account) {
                return Ok(());
            }
        }
        let views = OrchardKeySet::from_seed(seed, self.sdk.network, account)?.viewing_keys();
        // This is the other writer of a subwallet's viewing-key row, so
        // it owes the same refusal `bind_shielded` makes: an account
        // absent from the in-memory map can still have durable rows from
        // an earlier session, and overwriting its key would leave those
        // notes and their watermark attributed to a key that did not
        // produce them, undetectably (a later seedless bind derives its
        // keys FROM this row, so nothing downstream can see the swap).
        let start = self
            .persister
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        let id = SubwalletId::new(self.wallet_id, account);
        if let Some(persisted) = start.shielded.viewing_keys.get(&id) {
            if persisted.as_slice() != views.to_fvk_bytes().as_slice() {
                return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                    "persisted shielded viewing key for account {account} differs from the one \
                     derived from this seed; clear shielded state before binding a re-keyed \
                     account"
                )));
            }
        }
        // Persist the new account's viewing key alongside the
        // in-memory insert, mirroring `bind_shielded`, so the
        // seedless rebind path covers it on the next launch.
        let mut cs = crate::changeset::ShieldedChangeSet::default();
        cs.record_viewing_key(
            SubwalletId::new(self.wallet_id, account),
            views.to_fvk_bytes(),
        );
        self.persister
            .store(crate::changeset::PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            })
            .map_err(|e| {
                PlatformWalletError::Persistence(format!(
                    "failed to persist shielded viewing key for account {account}: {e}"
                ))
            })?;
        // Re-check detachment before mutating the handle: the host I/O
        // above can take arbitrarily long, and a removal completing in
        // that window means this account must not be installed.
        self.ensure_shielded_attached()?;
        let mut slot = self.shielded_keys.write().await;
        let keys = slot.as_mut().ok_or(PlatformWalletError::ShieldedNotBound)?;
        // Idempotent against a bind that added this account while the
        // host I/O above was in flight: same seed and index derive the
        // same key, so re-inserting is a no-op either way.
        keys.insert(account, views);
        // NOTE: this only updates the per-wallet keys slot — the
        // coordinator's `accounts` registry isn't refreshed here.
        // Hosts that add accounts after bind should re-call
        // `bind_shielded` with the full account list so the
        // coordinator's viewing-key registry stays in sync.
        Ok(())
    }

    /// Whether the shielded sub-wallet has been bound via
    /// [`bind_shielded`](Self::bind_shielded).
    #[cfg(feature = "shielded")]
    pub async fn is_shielded_bound(&self) -> bool {
        self.shielded_keys.read().await.is_some()
    }

    /// The coordinator this handle's shielded keys were last installed on.
    #[cfg(feature = "shielded")]
    fn shielded_binding(&self) -> Option<ShieldedBinding> {
        self.shielded_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `ShieldedNotBound` unless the keys this handle holds are still the
    /// ones installed on `admitted`, the coordinator whose operation
    /// admission the caller holds, with no Clear since.
    ///
    /// Read under `shielded_config_lock`, which every install holds, so the
    /// binding cannot change while the caller acts on the answer. A handle
    /// bound on another coordinator while the caller waited is refused too:
    /// the admission it holds is not that coordinator's. A coordinator that
    /// no longer exists cannot be cleared, so its binding stands.
    #[cfg(feature = "shielded")]
    fn ensure_shielded_binding_stands(
        &self,
        admitted: Option<&Arc<NetworkShieldedCoordinator>>,
    ) -> Result<(), PlatformWalletError> {
        let Some(binding) = self.shielded_binding() else {
            return Ok(());
        };
        match (binding.coordinator.upgrade(), admitted) {
            (None, _) => Ok(()),
            (Some(bound), Some(admitted))
                if Arc::ptr_eq(&bound, admitted)
                    && bound.clear_generation() == binding.clear_generation =>
            {
                Ok(())
            }
            _ => Err(PlatformWalletError::ShieldedNotBound),
        }
    }

    /// Refuse `coordinator` while this handle's keys are installed on another
    /// one that still exists. A wallet has one coordinator: the one it is
    /// bound on holds its registration, its persister and its durable
    /// records of spends whose outcome is unknown, and those cannot be left
    /// behind (the first coordinator would go on scanning and persisting for
    /// the wallet) nor dropped (the notes of an unresolved spend would be
    /// spendable again). Called under `shielded_config_lock`, which every
    /// install holds.
    #[cfg(feature = "shielded")]
    fn ensure_no_other_shielded_coordinator(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        let bound_elsewhere = self
            .shielded_binding()
            .and_then(|binding| binding.coordinator.upgrade())
            .is_some_and(|bound| !Arc::ptr_eq(&bound, coordinator));
        if bound_elsewhere {
            return Err(PlatformWalletError::InvalidParameter(
                "this wallet is bound on another shielded coordinator, which still exists; \
                 a wallet has one coordinator"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// `ShieldedNotBound` unless this handle's keys were installed on
    /// `coordinator` with no Clear of it since. Called by a caller holding
    /// `coordinator`'s operation admission, so no Clear changes the answer
    /// while the caller acts on it. A caller that also holds
    /// `shielded_config_lock` keeps a bind from changing it too; a payment
    /// admitted by [`Self::admit_shielded_payment`] reads it without that
    /// lock, for the reasons given there.
    #[cfg(feature = "shielded")]
    pub(crate) fn ensure_shielded_bound_on(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        let stands = self.shielded_binding().is_some_and(|binding| {
            binding
                .coordinator
                .upgrade()
                .is_some_and(|bound| Arc::ptr_eq(&bound, coordinator))
                && coordinator.clear_generation() == binding.clear_generation
        });
        if stands {
            Ok(())
        } else {
            Err(PlatformWalletError::ShieldedNotBound)
        }
    }

    /// Hold the generation gate and coordinator admission from before key access through
    /// settlement. Reject a removed or replaced wallet and any binding predating Clear. Removal
    /// waits; Clear must not purge reservations or leave a shield crediting an account nobody
    /// scans.
    ///
    /// # Lock ordering
    ///
    /// A bind or single-flight spend takes funding first. Never wait for funding with admission
    /// held: an unbounded proof wait can need removal to take the exclusive generation gate.
    /// Take the gate, coordinator admission and configuration in that order. Release configuration
    /// immediately after checking the binding so proofs do not serialize transfers and rebinds.
    ///
    /// # Signers
    ///
    /// Host signers must return in bounded time. They run with gate and admission held.
    #[cfg(feature = "shielded")]
    async fn admit_shielded_spend<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<ShieldedSpendAdmission<'a>, PlatformWalletError> {
        let admission = self.admit_current_generation(coordinator).await?;
        {
            let _config = self.shielded_config_lock.lock().await;
            self.ensure_shielded_bound_on(coordinator)?;
        }
        Ok(admission)
    }

    /// Admit a token purchase, private request or document payment as in
    /// [`Self::admit_shielded_spend`], without waiting for configuration or funding.
    /// Admission excludes Clear, the only operation that invalidates a binding.
    ///
    /// A concurrent bind may remove a payment's reserved notes before it saves its record. Once
    /// saved, the install refuses the removal or preserves store state. A first bind may still be
    /// restoring notes, causing a pre-dispatch shortfall.
    ///
    /// # Lock ordering
    ///
    /// Take generation gate then admission before manager or store. Neither is reentrant; hold
    /// neither on entry.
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
                self.wallet_id,
            )));
        }
        let operation = coordinator.operation_guard().await;
        Ok(ShieldedSpendAdmission {
            _lifecycle: lifecycle,
            _operation: operation,
        })
    }

    #[cfg(feature = "shielded")]
    async fn admit_single_flight_shielded_spend<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<(ShieldedSpendAdmission<'a>, tokio::sync::MutexGuard<'a, ()>), PlatformWalletError>
    {
        let _turn = match self.shield_turn.try_lock() {
            Ok(turn) => turn,
            Err(_) => {
                drop(self.admit_shielded_spend(coordinator).await?);
                self.shield_turn.lock().await
            }
        };
        loop {
            let admission = self.admit_shielded_spend(coordinator).await?;
            if let Ok(single_flight) = self.shield_guard.try_lock() {
                return Ok((admission, single_flight));
            }
            drop(admission);
            // Wait for the operation in flight, holding nothing but the
            // turn, then go round again: the guard is given up at once so it
            // is only ever taken under a fresh admission. The other waiters
            // on it (a bind, an asset-lock funding) keep it once they have
            // it, so the round ends when they are done.
            drop(self.shield_guard.lock().await);
        }
    }

    /// `Err` once this wallet has been removed from the manager.
    ///
    /// The install transaction performs the authoritative check, but the
    /// bind paths also write to the HOST persister (viewing-key rows)
    /// before they get there, and hosts delete their own wallet data
    /// after `remove_wallet` returns — so a bind that only failed at the
    /// end would still leave a full viewing key on disk for a wallet the
    /// user deleted, with the mnemonic already gone. An FVK discloses
    /// every incoming and outgoing note of its account, so the bind
    /// paths check here first, before writing anything.
    ///
    /// On its own this is a point-in-time observation. The bind paths and
    /// `shielded_add_account` hold the generation's lifecycle gate from
    /// this check through their host write, and the removal sets the flag
    /// under the gate's exclusive side, so it cannot complete in between.
    ///
    /// A tip review asks too, after it read the wallet's confirmed
    /// recipients under the store guard: the removal sets the flag before
    /// it purges them, so a review that read purged rows sees it.
    #[cfg(feature = "shielded")]
    pub(crate) fn ensure_shielded_attached(&self) -> Result<(), PlatformWalletError> {
        self.ensure_shielded_attached_for("the shielded call")
    }

    /// [`ensure_shielded_attached`](Self::ensure_shielded_attached) for a
    /// named operation, so a refusal says which one was refused.
    ///
    /// Used by the one-time-key claim, whose reason for checking is not the
    /// bind paths' key-hygiene one: a claim that begins after a removal has
    /// committed would arm a pending row and BROADCAST for a wallet the host
    /// has already deleted (#4313 review finding 4a2c679745bb).
    #[cfg(feature = "shielded")]
    fn ensure_shielded_attached_for(&self, operation: &str) -> Result<(), PlatformWalletError> {
        if self
            .shielded_detached
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(PlatformWalletError::WalletNotFound(format!(
                "{} was removed from the manager; {operation} was refused",
                hex::encode(self.wallet_id)
            )));
        }
        Ok(())
    }

    /// Mark this wallet as removed from the manager, so any handle that
    /// outlives the removal can no longer bind shielded state onto the
    /// coordinator.
    ///
    /// Must be called **before** the coordinator's
    /// `unregister_wallet`: that call takes the same install
    /// transaction a bind holds, so setting the flag first makes every
    /// bind either commit fully before the unregister purges it, or see
    /// the flag and refuse. Setting it afterwards would leave the
    /// window this closes.
    ///
    /// Also drops the identity accounts prepared in this session. A removed
    /// wallet is no longer registered or persisted, so a handle that
    /// outlives the removal must not report an account as prepared. The
    /// removal runs under the lifecycle gate's exclusive side and a
    /// preparation records under its shared side, so none is recorded
    /// afterwards.
    #[cfg(feature = "shielded")]
    pub(crate) fn mark_shielded_detached(&self) {
        self.shielded_detached
            .store(true, std::sync::atomic::Ordering::Release);
        self.prepared_tip_accounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Bound ZIP-32 account indices on the shielded sub-wallet,
    /// in ascending order. Empty if not bound.
    #[cfg(feature = "shielded")]
    pub async fn shielded_account_indices(&self) -> Vec<u32> {
        self.shielded_keys
            .read()
            .await
            .as_ref()
            .map(|keys| keys.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The ordinary (non-identity) ZIP-32 account indices bound on the
    /// shielded sub-wallet, in ascending order: the accounts a host passes
    /// to bind this wallet again. Identity accounts are left out because a
    /// bind adds them itself and refuses them from a host.
    ///
    /// They survive a Clear, which drops the coordinator's registration but
    /// not the keys this handle holds, so a host reads them here after a
    /// Clear instead of falling back to the default accounts. Empty for a
    /// wallet never bound on this handle.
    #[cfg(feature = "shielded")]
    pub async fn shielded_ordinary_account_indices(&self) -> Vec<u32> {
        self.shielded_account_indices()
            .await
            .into_iter()
            .filter(|account| !is_shielded_identity_account(*account))
            .collect()
    }

    /// The default Orchard payment address for `account` on this
    /// wallet, as the raw 43-byte representation. Returns `None`
    /// if the shielded sub-wallet hasn't been bound or `account`
    /// isn't bound on it. Hosts apply their own bech32m encoding
    /// (HRP + 0x10 type byte) on top.
    #[cfg(feature = "shielded")]
    pub async fn shielded_default_address(&self, account: u32) -> Option<[u8; 43]> {
        let guard = self.shielded_keys.read().await;
        guard
            .as_ref()
            .and_then(|keys| keys.get(&account))
            .map(|ks| ks.default_address.to_raw_address_bytes())
    }

    /// A fresh Orchard payment address for `account` at a random
    /// diversifier index, as the raw 43-byte representation
    /// ([`AccountViewingKeys::fresh_address`](super::shielded::AccountViewingKeys::fresh_address)).
    /// `Ok(None)` if the shielded sub-wallet hasn't been bound or
    /// `account` isn't bound on it. Writes no state.
    ///
    /// # Errors
    ///
    /// Returns an error when the OS CSPRNG fails.
    #[cfg(feature = "shielded")]
    pub async fn shielded_fresh_address(
        &self,
        account: u32,
    ) -> Result<Option<[u8; 43]>, PlatformWalletError> {
        let guard = self.shielded_keys.read().await;
        let Some(views) = guard.as_ref().and_then(|keys| keys.get(&account)) else {
            return Ok(None);
        };
        Ok(Some(views.fresh_address()?.to_raw_address_bytes()))
    }

    /// Whether the raw `recipient` bytes are one of `account`'s own
    /// Orchard addresses, at any diversifier index — the same test the
    /// scan classifies sends by. A malformed recipient is `Some(false)`.
    /// `None` if the shielded sub-wallet hasn't been bound or `account`
    /// isn't bound on it.
    #[cfg(feature = "shielded")]
    pub async fn is_own_shielded_address(&self, account: u32, recipient: &[u8]) -> Option<bool> {
        let guard = self.shielded_keys.read().await;
        guard
            .as_ref()
            .and_then(|keys| keys.get(&account))
            .map(|views| views.is_own_recipient(recipient))
    }

    /// Per-account default Orchard payment addresses (raw 43 bytes).
    #[cfg(feature = "shielded")]
    pub async fn shielded_default_addresses(&self) -> std::collections::BTreeMap<u32, [u8; 43]> {
        let guard = self.shielded_keys.read().await;
        let Some(keys) = guard.as_ref() else {
            return std::collections::BTreeMap::new();
        };
        keys.iter()
            .map(|(account, ks)| (*account, ks.default_address.to_raw_address_bytes()))
            .collect()
    }

    /// Per-account unspent shielded balance.
    ///
    /// Reads against the coordinator's shared store (one SQLite
    /// handle per network); returns an empty map if shielded
    /// support hasn't been configured or this wallet isn't
    /// bound. Folds the network-wide
    /// [`balances_across`](super::shielded::sync::balances_across)
    /// result down to this wallet's per-account slice.
    #[cfg(feature = "shielded")]
    pub async fn shielded_balances(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> Result<std::collections::BTreeMap<u32, u64>, PlatformWalletError> {
        use super::shielded::{AccountViewingKeys, SubwalletId};
        let guard = self.shielded_keys.read().await;
        let Some(keys) = guard.as_ref() else {
            return Ok(std::collections::BTreeMap::new());
        };
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = keys
            .iter()
            .map(|(account, views)| (SubwalletId::new(self.wallet_id, *account), views.clone()))
            .collect();
        let per_sub =
            super::shielded::sync::balances_across(coordinator.store(), &subwallets).await?;
        Ok(per_sub
            .into_iter()
            .filter(|(id, _)| id.wallet_id == self.wallet_id)
            .map(|(id, v)| (id.account_index, v))
            .collect())
    }

    /// Transiently re-derive `account`'s full `OrchardKeySet` (ASK
    /// included) from the caller-supplied wallet seed, for the
    /// duration of one spend operation. The derived spend authority
    /// is dropped when the returned value goes out of scope — no
    /// `SpendAuthorizingKey` is ever resident on the wallet.
    ///
    /// Guards two invariants before handing the keyset back:
    /// - `account` must be bound (viewing keys installed), so spend
    ///   errors match the pre-split `ShieldedNotBound` /
    ///   "account not bound" contract.
    /// - the seed-derived FVK must equal the bound viewing key —
    ///   a wrong seed (or a persisted-key / seed mismatch) fails
    ///   loudly here instead of burning a ~30 s Halo 2 proof on a
    ///   spend the chain would reject.
    #[cfg(feature = "shielded")]
    pub(crate) async fn derive_spend_keyset(
        &self,
        seed: &[u8],
        account: u32,
    ) -> Result<super::shielded::OrchardKeySet, PlatformWalletError> {
        use super::shielded::OrchardKeySet;
        let bound_fvk = {
            let guard = self.shielded_keys.read().await;
            let keys = guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?;
            let views = keys.get(&account).ok_or_else(|| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "shielded account {account} not bound"
                ))
            })?;
            views.full_viewing_key.to_bytes()
        };
        let keyset = OrchardKeySet::from_seed(seed, self.sdk.network, account)?;
        if keyset.full_viewing_key.to_bytes() != bound_fvk {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed does not derive the bound viewing key for shielded account {account}"
            )));
        }
        Ok(keyset)
    }

    /// Send a private shielded → shielded transfer from `account`'s
    /// notes to `recipient_raw_43` (the recipient's Orchard payment
    /// address as the 43 raw bytes).
    ///
    /// `coordinator` supplies the shared, network-scoped
    /// commitment-tree store; `seed` supplies the spend authority —
    /// the full `OrchardKeySet` (with the `SpendAuthorizingKey`) is
    /// re-derived from it for this call only and dropped on return.
    /// Privilege separation: the ASK never crosses to the
    /// coordinator — the spend free function takes the keyset by
    /// reference at call time.
    ///
    /// The prover is consumed by value rather than borrowed
    /// because `OrchardProver` is impl'd on
    /// `&CachedOrchardProver` (the reference type), not on the
    /// bare struct. Callers pass `&CachedOrchardProver::new()`
    /// and we forward it down to the spend free function's
    /// `&P` parameter.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    ///
    /// A refusal of the recipient, the amount or the note reservation is
    /// `NotSent`. One whose variant is otherwise classed possibly sent (a zero
    /// amount, an invalid recipient) arrives wrapped in
    /// [`PlatformWalletError::RefusedBeforeDispatch`]: match the diagnostic
    /// on [`PlatformWalletError::dispatched_source`], and read delivery and
    /// retry from the outer error. A later failure keeps its own class, even
    /// one before the build: a failed recorded-anchor fetch is an SDK error,
    /// classed possibly sent.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        self.shielded_transfer_to_with_plan(
            coordinator,
            seed,
            account,
            recipient_raw_43,
            amount,
            memo,
            prover,
            None,
        )
        .await
    }

    /// Plan a shielded spend of `kind` from `account`'s notes: the notes the
    /// spend would select now, their exact fee, the amount and what leaves the
    /// pool. Nothing is reserved. Pass the plan's
    /// [`digest`](super::shielded::note_selection::ShieldedSpendPlan::digest)
    /// to the spend's `_with_plan` variant (for example
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan))
    /// to run exactly that selection, or have it refused with
    /// [`PlatformWalletError::ShieldedPlanChanged`] when the notes moved.
    ///
    /// Planning only reads the notes: it reserves, signs and sends nothing, so
    /// every failure is `NotSent`. One whose variant is otherwise classed
    /// possibly sent (a zero amount, a spend kind not active at this protocol
    /// version) arrives wrapped in [`PlatformWalletError::RefusedBeforeDispatch`]:
    /// match the diagnostic on [`PlatformWalletError::dispatched_source`], and
    /// read delivery and retry from the outer error.
    #[cfg(feature = "shielded")]
    pub async fn shielded_plan_spend(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account: u32,
        kind: super::shielded::note_selection::ShieldedSpendKind,
        amount: super::shielded::note_selection::ShieldedSpendAmount,
    ) -> Result<super::shielded::note_selection::ShieldedSpendPlan, PlatformWalletError> {
        self.shielded_plan_spend_inner(coordinator, account, kind, amount)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    #[cfg(feature = "shielded")]
    async fn shielded_plan_spend_inner(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account: u32,
        kind: super::shielded::note_selection::ShieldedSpendKind,
        amount: super::shielded::note_selection::ShieldedSpendAmount,
    ) -> Result<super::shielded::note_selection::ShieldedSpendPlan, PlatformWalletError> {
        let bound = self
            .shielded_keys
            .read()
            .await
            .as_ref()
            .ok_or(PlatformWalletError::ShieldedNotBound)?
            .contains_key(&account);
        if !bound {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "shielded account {account} not bound"
            )));
        }
        super::shielded::operations::plan_spend(
            &self.sdk,
            coordinator.store(),
            self.wallet_id,
            account,
            kind,
            amount,
        )
        .await
    }

    /// [`shielded_transfer_to`](Self::shielded_transfer_to) against a plan
    /// from [`shielded_plan_spend`](Self::shielded_plan_spend): with
    /// `expected_plan`, a selection that no longer matches it is refused with
    /// [`PlatformWalletError::ShieldedPlanChanged`] before anything is
    /// reserved or built.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to_with_plan<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        // Held until the transfer has settled: a removal of the wallet waits
        // for it and a Clear does not purge the store under it.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.shielded_transfer_once_claimed(
            coordinator,
            &keyset,
            account,
            recipient_raw_43,
            amount,
            memo,
            prover,
            expected_plan,
            || async { Ok(()) },
        )
        .await
    }

    /// The transfer behind [`Self::shielded_transfer_to`], for a caller that
    /// is admitted already (a tip holds the lifecycle gate, the
    /// coordinator's operation admission and the account-set lock through
    /// its spend, and none of them is reentrant). `keyset` is `account`'s,
    /// from [`Self::derive_spend_keyset`]: the caller derives it once, a tip
    /// before it records anything. `once_claimed` runs right after the
    /// transfer's notes are reserved and before anything is built or sent
    /// (`operations::transfer_once_claimed`): an `Err` from it releases the
    /// notes and is returned, with nothing sent.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn shielded_transfer_once_claimed<P, C, CFut>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: &OrchardKeySet,
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
        expected_plan: Option<&[u8; 32]>,
        once_claimed: C,
    ) -> Result<(), PlatformWalletError>
    where
        P: OrchardProver,
        C: FnOnce() -> CFut,
        CFut: Future<Output = Result<(), PlatformWalletError>>,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        // Refused before anything is built or sent.
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
            .before_dispatch()
        })?;
        super::shielded::operations::transfer_once_claimed(
            &self.sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(&self.persister),
            self.wallet_id,
            keyset,
            account,
            &recipient,
            amount,
            memo,
            &prover,
            expected_plan,
            once_claimed,
        )
        .await
    }

    /// Multi-output sibling of [`shielded_transfer_to`](Self::shielded_transfer_to): spend
    /// `account`'s notes and create SEVERAL notes in one atomic Type-16 transition.
    ///
    /// `outputs` pairs each recipient (43 raw Orchard address bytes) with its amount in credits.
    /// Repeating the same address is allowed and is the point of this call: it funds one address
    /// with several independent notes, so a later spend of that address spends several REAL
    /// notes instead of one real note plus an Orchard padding dummy (whose nullifier is random
    /// and therefore not reproducible offline).
    ///
    /// `memo` is attached to every recipient note. `seed` supplies the transient spend authority
    /// (see [`shielded_transfer_to`](Self::shielded_transfer_to)).
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_multi_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        outputs: &[([u8; 43], u64)],
        memo: [u8; 36],
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        let keyset = self.derive_spend_keyset(seed, account).await?;
        let parsed = parse_shielded_outputs(outputs)?;

        super::shielded::operations::transfer_multi(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            &parsed,
            memo,
            &prover,
        )
        .await
    }

    /// Unshield from `account`'s notes to a transparent platform
    /// address (`"dash1…"` / `"tdash1…"`). Parsed via
    /// `PlatformAddress::from_bech32m_string`; the recipient's HRP is
    /// verified against the wallet's network HRP class here, since the
    /// network-agnostic decoder does not enforce it. `seed` supplies
    /// the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    pub async fn shielded_unshield_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        self.shielded_unshield_to_with_plan(
            coordinator,
            seed,
            account,
            to_platform_addr_bech32m,
            amount,
            prover,
            None,
        )
        .await
    }

    /// [`shielded_unshield_to`](Self::shielded_unshield_to) against a plan,
    /// refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// is when it moved.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_unshield_to_with_plan<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        // Held until the unshield has settled, as the transfer holds it.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        // The decoder is network-agnostic, so guard the recipient's HRP class
        // against the wallet's network before decoding.
        check_recipient_hrp(to_platform_addr_bech32m, self.sdk.network)?;
        let to = dpp::address_funds::PlatformAddress::from_bech32m_string(to_platform_addr_bech32m)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid platform address: {e}"))
            })?;
        super::shielded::operations::unshield_with_plan(
            &self.sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            &to,
            amount,
            &prover,
            expected_plan,
        )
        .await
    }

    /// Top up an existing Platform identity's balance from `account`'s
    /// shielded notes (`IdentityTopUpFromShieldedPool`, type 22). The identity
    /// need not belong to this wallet: it only has to exist on Platform. The
    /// identity receives `amount`; the flat pool-paid fee comes out of the
    /// spent notes on top. `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    pub async fn shielded_identity_top_up_from_pool<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
    ) -> Result<Option<Credits>, PlatformWalletError> {
        self.shielded_identity_top_up_from_pool_with_plan(
            coordinator,
            seed,
            account,
            identity_id,
            amount,
            prover,
            None,
        )
        .await
    }

    /// [`shielded_identity_top_up_from_pool`](Self::shielded_identity_top_up_from_pool)
    /// against a plan, refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// is when it moved.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_top_up_from_pool_with_plan<
        P: dpp::shielded::builder::OrchardProver,
    >(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<Option<Credits>, PlatformWalletError> {
        // A zero amount must not queue behind a long-running shielded operation.
        ensure_positive_amount(amount)?;

        // The admission is held until the top-up has settled, the local
        // balance included, as the transfer holds it.
        //
        // Single-flight with the other shield-class operations. The proof
        // result carries the identity's absolute post-execution balance, so
        // two top-ups (or a top-up and a shield-from-identity debit) whose
        // waits completed out of execution order would let the older balance
        // overwrite the newer one. Held across build -> broadcast -> wait ->
        // reconcile.
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let keyset = self.derive_spend_keyset(seed, account).await?;
        let (mut proven_balance, metadata) =
            super::shielded::operations::identity_top_up_from_pool_with_metadata(
                &self.sdk,
                coordinator.store(),
                coordinator.anchor_cache(),
                Some(&self.persister),
                self.wallet_id,
                &keyset,
                account,
                *identity_id,
                amount,
                &prover,
                expected_plan,
            )
            .await?;

        // The target may be one of this wallet's identities. Apply the proof-attested
        // balance rather than adding `amount` locally: the fee is carved from the
        // gross amount and a negative-credit identity absorbs part of a top-up, so
        // only the proven value is right. A foreign identity is simply not managed.
        if let Some(balance) = proven_balance {
            let mut wm = self.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
            if let Some(managed) = managed {
                proven_balance = Some(managed.persist_confirmed_balance(
                    balance,
                    BlockTime::from(metadata),
                    &self.persister,
                ));
            }
        }

        Ok(proven_balance)
    }

    /// Buy `token_count` tokens of the token at `token_contract_position` of
    /// `data_contract_id` at its direct purchase price from `account`'s
    /// shielded notes (`TokenPurchaseFromShieldedPool`, type 28): the notes pay
    /// `total_agreed_price` plus the pool-paid fee, and the tokens are minted as
    /// a note to the account's own default address in the token's shielded
    /// pool. The manager's purchaser then watches that pool, so a shielded
    /// sync finds the note ([`super::shielded::token_pool`]). `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// An accepted purchase stays pending until a shielded sync confirms it
    /// ([`ShieldedTokenPurchaseOutcome::Submitted`]); the manager's
    /// [`shielded_token_purchase_from_pool`](crate::PlatformWalletManager::shielded_token_purchase_from_pool)
    /// requests that sync.
    ///
    /// Admitted for its whole run, through its settlement
    /// ([`Self::admit_shielded_payment`]): a removal of the wallet waits for a
    /// purchase in flight and a Clear is refused meanwhile. A handle to a
    /// wallet removed, or re-created under the same id, since it was taken is
    /// refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and one
    /// whose keys are not bound on `coordinator`, or were bound before its
    /// last Clear, with [`PlatformWalletError::ShieldedNotBound`], with
    /// nothing reserved, recorded or sent. The call takes the wallet
    /// generation's lifecycle gate and `coordinator`'s operation admission
    /// itself and holds them until it returns, so a caller must hold
    /// neither.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_purchase_from_pool<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        prover: P,
    ) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
        // Held until the purchase is settled, as a credit pool transfer holds
        // it: a removal cannot complete in between, so a removed wallet's
        // purchase never reserves notes, records activity or reaches the
        // network, and a Clear does not purge the notes it reserved or the
        // transition it saved while it proves and broadcasts.
        let _admission = self.admit_shielded_payment(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_purchase_from_pool(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            token_count,
            total_agreed_price,
            &prover,
        )
        .await
    }

    /// Send `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// to `recipient`, an Orchard address in that pool
    /// (`TokenShieldedTransferWithShieldedFee`, type 26), paying the fee from
    /// the account's credit pool notes. `seed` supplies the transient spend
    /// authority (see [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// An accepted transfer stays pending until a shielded sync sees it
    /// ([`ShieldedTokenSpendOutcome::Submitted`]). The lifecycle gate is held
    /// as the purchase holds it, through settlement, and so is the
    /// coordinator's operation guard, so a Clear is refused until the
    /// transfer has returned.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_transfer<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        // Held through settlement, so a Clear is refused meanwhile instead
        // of purging the store the transfer reserves in and settles against.
        let _operation = coordinator.operation_guard().await;
        // Bound on this coordinator, with no Clear since: the keys this
        // handle holds outlive a Clear, and a caller may pass another
        // coordinator. The config lock is held through settlement too: a bind
        // or an added account writes under it, and a bind that dropped this
        // account would purge the notes the transfer reserves and settles.
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_shielded_transfer(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            recipient,
            amount,
            &prover,
        )
        .await
    }

    /// Send `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// to `recipient`, an Orchard address in that pool, with a batch
    /// `identity_id` signs and pays for in credits
    /// (`TokenTransition::ShieldedTransfer`). `seed` supplies the transient
    /// spend authority over the notes, as it does for
    /// [`Self::shielded_token_transfer`]; `identity_id` must be an identity
    /// this wallet manages, and `signer` signs with its AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do. No note of the
    /// credit pool is spent, and the identity's token balance does not
    /// change.
    ///
    /// Before any note is reserved it refuses a zero amount, a network that
    /// does not serve token pool batches (protocol version 14), a token
    /// without a shielded pool and an amount the account's free notes do not
    /// cover or cover only with more notes than one batch carries. Before
    /// anything is proved it refuses an identity that does not hold the
    /// credits Platform asks for, and notes whose root the pool does not
    /// record ([`PlatformWalletError::ShieldedNoRecordedAnchor`], which a
    /// shielded sync fixes). Every such refusal is reported as not sent and
    /// holds no note.
    ///
    /// An accepted transfer stays pending
    /// ([`ShieldedTokenSpendOutcome::Submitted`]) and one whose result could
    /// not be read is [`PlatformWalletError::ShieldedSpendUnconfirmed`]:
    /// either way its notes stay reserved until a shielded sync has seen
    /// them spent or has shown that the transfer can no longer execute. No
    /// shielded activity entry is written.
    ///
    /// The lifecycle gate, the coordinator's operation guard and the
    /// configuration lock are held as [`Self::shielded_token_transfer`]
    /// holds them, through the result.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_transfer_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient: &OrchardAddress,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        // Held through the result, so a Clear is refused meanwhile instead of
        // purging the store the transfer reserves in and records itself in.
        let _operation = coordinator.operation_guard().await;
        // Bound on this coordinator, with no Clear since, and the config lock
        // held through the result, as the pool-paid transfer does.
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)
            .map_err(PlatformWalletError::before_dispatch)?;
        let keyset = self
            .derive_spend_keyset(seed, account)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_views, signing_key) = self
            .token_pool_deposit_keys(
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::ShieldedTransfer,
                signer,
            )
            .await?;
        token_shielded_transfer_from_identity(
            &self.sdk,
            coordinator.store(),
            &TokenPoolIdentitySpender {
                wallet_id: self.wallet_id,
                account,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keyset,
            &signing_key,
            recipient,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance, with a batch `identity_id` signs
    /// and pays for in credits (`TokenTransition::Unshield`). `seed` supplies
    /// the transient spend authority over the notes, as it does for
    /// [`Self::shielded_token_unshield`]; `identity_id` must be an identity
    /// this wallet manages, and `signer` signs with its AUTHENTICATION key at
    /// CRITICAL level, as its other token transitions do. `recipient_id` is
    /// any identity, the paying one or another. No note of the credit pool is
    /// spent.
    ///
    /// The refusals before anything is reserved or proved are those of
    /// [`Self::shielded_token_transfer_from_identity`], and an amount above
    /// the most one transition moves out of a token pool. Every such refusal
    /// is reported as not sent and holds no note. Platform decides whether
    /// `recipient_id` exists: an unshield to one that does not is refused
    /// there after the paying identity was charged, and reads as
    /// [`PlatformWalletError::ShieldedSpendUnconfirmed`].
    ///
    /// An accepted unshield stays pending
    /// ([`ShieldedTokenSpendOutcome::Submitted`]): the proof it comes back
    /// with shows the recipient's token balance, which does not bind this
    /// unshield. Its notes stay reserved until a shielded sync has seen them
    /// spent or has shown that the unshield can no longer execute. No
    /// shielded activity entry is written.
    ///
    /// The lifecycle gate, the coordinator's operation guard and the
    /// configuration lock are held as
    /// [`Self::shielded_token_transfer_from_identity`] holds them.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_unshield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient_id: &Identifier,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        // Held through the result, so a Clear is refused meanwhile instead of
        // purging the store the unshield reserves in and records itself in.
        let _operation = coordinator.operation_guard().await;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)
            .map_err(PlatformWalletError::before_dispatch)?;
        let keyset = self
            .derive_spend_keyset(seed, account)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_views, signing_key) = self
            .token_pool_deposit_keys(
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::Unshield,
                signer,
            )
            .await?;
        token_unshield_from_identity(
            &self.sdk,
            coordinator.store(),
            &TokenPoolIdentitySpender {
                wallet_id: self.wallet_id,
                account,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keyset,
            &signing_key,
            *recipient_id,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Destroy `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded
    /// pool, with a batch `identity_id` signs and pays for in credits
    /// (`TokenTransition::BurnFromPool`). The pool and the token's total
    /// supply both fall by `amount`; no balance of any identity changes, and
    /// a burn cannot be undone. `seed` supplies the transient spend authority
    /// over the notes; `identity_id` must be an identity this wallet manages,
    /// and `signer` signs with its AUTHENTICATION key at CRITICAL level, as
    /// its other token transitions do. No note of the credit pool is spent,
    /// and no group takes part: a burn the token's rule gives to a group is
    /// refused.
    ///
    /// The refusals before anything is reserved or proved are those of
    /// [`Self::shielded_token_transfer_from_identity`], an amount above the
    /// most one transition takes out of a token pool, and an identity the
    /// token's manual burning rule does not let burn by itself
    /// ([`PlatformWalletError::TokenBurnFromPoolNotPermitted`]). Every such
    /// refusal is reported as not sent and holds no note. Platform decides
    /// what the token's configuration does not hold (a paused token, the
    /// fewest notes its pool must keep): a burn it refuses there, after the
    /// identity was charged, reads as
    /// [`PlatformWalletError::ShieldedSpendUnconfirmed`].
    ///
    /// An accepted burn stays pending
    /// ([`ShieldedTokenSpendOutcome::Submitted`]): the proof it comes back
    /// with shows the notes' nullifiers spent, which does not bind this
    /// burn. Its notes stay reserved until a shielded sync has seen them
    /// spent or has shown that the burn can no longer execute. No shielded
    /// activity entry is written.
    ///
    /// The lifecycle gate, the coordinator's operation guard and the
    /// configuration lock are held as
    /// [`Self::shielded_token_transfer_from_identity`] holds them.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_burn_from_pool_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        // Held through the result, so a Clear is refused meanwhile instead of
        // purging the store the burn reserves in and records itself in.
        let _operation = coordinator.operation_guard().await;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)
            .map_err(PlatformWalletError::before_dispatch)?;
        let keyset = self
            .derive_spend_keyset(seed, account)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_views, signing_key) = self
            .token_pool_deposit_keys(
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::BurnFromPool,
                signer,
            )
            .await?;
        token_burn_from_pool_from_identity(
            &self.sdk,
            coordinator.store(),
            &TokenPoolIdentitySpender {
                wallet_id: self.wallet_id,
                account,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keyset,
            &signing_key,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Move `amount` of the token at `token_contract_position` of
    /// `data_contract_id` from `account`'s notes in the token's shielded pool
    /// into `recipient_id`'s token balance (`TokenUnshieldWithShieldedFee`,
    /// type 27), paying the fee from the account's credit pool notes. `seed`
    /// supplies the transient spend authority, and the lifecycle gate is held
    /// as [`Self::shielded_token_transfer`] holds it.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_unshield<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        recipient_id: &Identifier,
        amount: TokenAmount,
        prover: P,
    ) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        // Held through settlement, so a Clear is refused meanwhile.
        let _operation = coordinator.operation_guard().await;
        // Bound on this coordinator, with no Clear since, and the config lock
        // held through settlement, as the transfer does.
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        token_unshield(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            *data_contract_id,
            token_contract_position,
            *recipient_id,
            amount,
            &prover,
        )
        .await
    }

    /// Move `amount` of `identity_id`'s balance of the token at
    /// `token_contract_position` of `data_contract_id` into the token's
    /// shielded pool (`TokenTransition::Shield`), as one note to
    /// `shielded_account`'s default Orchard address. `identity_id` must be an
    /// identity this wallet manages; `signer` signs with its AUTHENTICATION
    /// key at CRITICAL level, as its other token transitions do, and the
    /// identity pays the fee in credits. No seed is needed: the note is
    /// addressed with the account's viewing keys.
    ///
    /// Returns the identity's token balance the result proof shows. That
    /// proof does not show the shield executed, so the note appears once a
    /// shielded sync finds it; the manager's
    /// [`ShieldedTokenPurchaser::shield_from_identity`](crate::manager::shielded_token_purchase::ShieldedTokenPurchaser::shield_from_identity)
    /// requests that sync. A shield whose outcome is unknown
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]) is settled by the
    /// next shield of the same token from the same identity. While the
    /// outcome is still unknown, that one is built on the same nonce, so at
    /// most one of the two lands, or refused with
    /// [`PlatformWalletError::ShieldedIdentityDebitPending`] until a sync has
    /// looked for the first. Once a sync has found the first shield's note,
    /// the next call is a new shield that moves `amount` again: read the
    /// balances after the sync before offering it.
    ///
    /// Everything before the operation's own steps (admission, the account's
    /// keys, the signing key) is refused as not sent.
    ///
    /// Admitted for its whole run and one at a time on a wallet, as
    /// [`Self::shielded_shield_from_identity`] is: the identity contract
    /// nonce is read inside the operation, and two builds would race it. A
    /// caller must hold neither the wallet generation's lifecycle gate nor
    /// `coordinator`'s operation admission.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        signer: &S,
        prover: P,
    ) -> Result<TokenAmount, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::Shield,
                signer,
            )
            .await?;
        token_shield_from_identity(
            &self.sdk,
            coordinator.store(),
            &TokenPoolDepositor {
                wallet_id: self.wallet_id,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keys,
            &signing_key,
            amount,
            signer,
            &prover,
        )
        .await
    }

    /// Buy `token_count` of the token at `token_contract_position` of
    /// `data_contract_id` at its direct purchase price, straight into the
    /// token's shielded pool (`TokenTransition::DirectPurchaseToPool`): one
    /// note to `shielded_account`'s default Orchard address. `identity_id`
    /// must be an identity this wallet manages; `signer` signs with its
    /// AUTHENTICATION key at CRITICAL level, as its other token transitions
    /// do, and the identity pays the price and the fee in credits. Its token
    /// balance does not change. No seed is needed: the note is addressed with
    /// the account's viewing keys.
    ///
    /// `total_agreed_price` is the most the buyer agrees to pay for the whole
    /// count, passed on as given: Platform resolves the price from the
    /// token's schedule, charges it when it is no more than the agreed one
    /// and refuses the purchase otherwise. The wallet only requires the
    /// identity to hold the agreed price and the fee floor before it proves.
    ///
    /// Returns once the result proof shows the token's pool. That proof does
    /// not show the purchase executed, so the note appears once a shielded
    /// sync finds it; the manager's
    /// [`ShieldedTokenPurchaser::purchase_to_pool_from_identity`](crate::manager::shielded_token_purchase::ShieldedTokenPurchaser::purchase_to_pool_from_identity)
    /// requests that sync. A purchase whose outcome is unknown
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), a refusal by
    /// Platform after the broadcast included, is settled as a shield is
    /// ([`Self::shielded_token_shield_from_identity`]): by the next deposit
    /// of the same identity into the same pool, built on the same nonce or
    /// refused with [`PlatformWalletError::ShieldedIdentityDebitPending`]
    /// until a sync has looked for the first. Once a sync has found the
    /// note, the next call is a new purchase that pays again: read the price
    /// and the balances after the sync before offering it.
    ///
    /// Refused as not sent, admitted and single-flight as
    /// [`Self::shielded_token_shield_from_identity`] is.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_purchase_to_pool_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        token_count: TokenAmount,
        total_agreed_price: Credits,
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::DirectPurchaseToPool,
                signer,
            )
            .await?;
        token_direct_purchase_to_pool_from_identity(
            &self.sdk,
            coordinator.store(),
            &TokenPoolDepositor {
                wallet_id: self.wallet_id,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keys,
            &signing_key,
            token_count,
            total_agreed_price,
            signer,
            &prover,
        )
        .await
    }

    /// Mint `amount` of the token at `token_contract_position` of
    /// `data_contract_id` straight into the token's shielded pool
    /// (`TokenTransition::MintToPool`): one note to `shielded_account`'s
    /// default Orchard address. The tokens are new supply, so no balance of
    /// the identity changes. `identity_id` must be an identity this wallet
    /// manages; `signer` signs with its AUTHENTICATION key at CRITICAL level,
    /// as its other token transitions do, and the identity pays the fee in
    /// credits. No seed is needed: the note is addressed with the account's
    /// viewing keys.
    ///
    /// The identity mints by itself. A token whose verified configuration
    /// does not let it (a manual minting rule that names someone else or a
    /// group, a fixed mint destination) is refused before anything is proved
    /// with [`PlatformWalletError::TokenMintToPoolNotPermitted`]; no group
    /// mint into a pool is proposed or co-signed here. `public_note` is
    /// passed on as given. The token's maximum supply and a paused token are
    /// Platform's to refuse, after the broadcast.
    ///
    /// Returns once the result proof shows the token's pool. That proof does
    /// not show the mint executed, so the note appears once a shielded sync
    /// finds it; the manager's
    /// [`ShieldedTokenPurchaser::mint_to_pool_from_identity`](crate::manager::shielded_token_purchase::ShieldedTokenPurchaser::mint_to_pool_from_identity)
    /// requests that sync. A mint whose outcome is unknown
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), a refusal by
    /// Platform after the broadcast included, is settled as a shield is
    /// ([`Self::shielded_token_shield_from_identity`]): by the next deposit
    /// of the same identity into the same pool, built on the same nonce or
    /// refused with [`PlatformWalletError::ShieldedIdentityDebitPending`]
    /// until a sync has looked for the first. Once a sync has found the
    /// note, the next call is a new mint of `amount`.
    ///
    /// Refused as not sent, admitted and single-flight as
    /// [`Self::shielded_token_shield_from_identity`] is.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_token_mint_to_pool_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        amount: TokenAmount,
        public_note: Option<String>,
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                TokenTransitionActionType::MintToPool,
                signer,
            )
            .await?;
        token_mint_to_pool_from_identity(
            &self.sdk,
            coordinator.store(),
            &TokenPoolDepositor {
                wallet_id: self.wallet_id,
                identity_id: *identity_id,
                data_contract_id: *data_contract_id,
                token_contract_position,
            },
            &keys,
            &signing_key,
            amount,
            public_note,
            signer,
            &prover,
        )
        .await
    }

    /// What a deposit `identity_id` signs into a token's shielded pool needs
    /// of this wallet: the viewing keys of `shielded_account`, which address
    /// the note, and the key the identity signs its token transitions with
    /// through `signer` for `action`.
    ///
    /// The key is chosen for the token being deposited, the one at
    /// `token_contract_position` of `data_contract_id`: which keys may sign
    /// depends on the token (a key bound to another contract may not).
    #[cfg(feature = "shielded")]
    pub(crate) async fn token_pool_deposit_keys<S>(
        &self,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        action: TokenTransitionActionType,
        signer: &S,
    ) -> Result<(AccountViewingKeys, IdentityPublicKey), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let keys = {
            let guard = self.shielded_keys.read().await;
            guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?
                .get(&shielded_account)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedKeyDerivation(format!(
                        "shielded account {shielded_account} not bound"
                    ))
                })?
                .clone()
        };
        // A wallet or key that is missing is found before anything is built:
        // those variants alone do not say so.
        let signing_key = self
            .identity()
            .token_resolve_signing_key(
                identity_id,
                *data_contract_id,
                token_contract_position,
                signer,
                action,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok((keys, signing_key))
    }

    /// Send a DashPay private contact request (protocol version 15) from
    /// `sender_identity_id` to `recipient_identity_id`, paying for it from
    /// `account`'s shielded notes: nothing on chain names either identity. The
    /// request carries `account_label`, `auto_accept_proof` and the shielded
    /// address the wallet derives for the contact, is signed by `signer` as the
    /// sender's transitions are, and is sealed by `crypto`, which keeps the
    /// encryption key. `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)). See
    /// [`DashPayView::send_private_contact_request`](crate::DashPayView::send_private_contact_request).
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request<S, C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        prover: P,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity
            .dashpay()
            .send_private_contact_request(
                sender_identity_id,
                recipient_identity_id,
                account_label,
                auto_accept_proof,
                signer,
                crypto,
                |entry, started| {
                    self.pay_private_contact_request(
                        coordinator,
                        keyset,
                        account,
                        sender_identity_id,
                        recipient_identity_id,
                        entry,
                        started,
                        prover,
                    )
                },
            )
            .await
    }

    /// Accept a DashPay contact request that came privately, replying
    /// privately and paying for the reply from `account`'s shielded notes, as
    /// [`send_private_contact_request`](Self::send_private_contact_request)
    /// pays and signing it with `signer`. The reply carries the shielded
    /// address the wallet derives for the contact. See
    /// [`DashPayView::accept_private_contact_request`](crate::DashPayView::accept_private_contact_request).
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn accept_private_contact_request<S, C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        prover: P,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity
            .dashpay()
            .accept_private_contact_request(request, signer, crypto, |entry, started| {
                self.pay_private_contact_request(
                    coordinator,
                    keyset,
                    account,
                    &request.recipient_id,
                    &request.sender_id,
                    entry,
                    started,
                    prover,
                )
            })
            .await
    }

    /// Accept a DashPay contact request replying the way it came: privately,
    /// paid from a shielded account, when it came privately and no reply
    /// exists yet, else with a `contactRequest` document signed by `signer`.
    /// `payment` gives what a private reply is paid with (the shielded
    /// coordinator, the seed for the spend authority, the account and the
    /// prover) and is called only for a private reply, so a public reply or
    /// an adopted one needs neither shielded support nor the seed. See
    /// [`DashPayView::accept_contact_request_replying_in_kind`](crate::DashPayView::accept_contact_request_replying_in_kind).
    #[cfg(feature = "shielded")]
    pub async fn accept_contact_request_replying_in_kind<S, C, P, Seed, R, RFut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        payment: R,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
        Seed: AsRef<[u8]> + Send,
        R: FnOnce() -> RFut + Send,
        RFut: std::future::Future<Output = Result<PrivateReplyPayment<P, Seed>, PlatformWalletError>>
            + Send,
    {
        self.identity
            .dashpay()
            .accept_contact_request_replying_in_kind(
                request,
                signer,
                crypto,
                |entry, started| async move {
                    // Resolving the payment and deriving the spend key come
                    // first, before `started` is marked: a reply dropped
                    // meanwhile releases its reservation.
                    let PrivateReplyPayment {
                        coordinator,
                        seed,
                        account,
                        prover,
                    } = payment().await?;
                    let keyset = self.derive_spend_keyset(seed.as_ref(), account).await?;
                    drop(seed);
                    self.pay_private_contact_request(
                        &coordinator,
                        keyset,
                        account,
                        &request.recipient_id,
                        &request.sender_id,
                        entry,
                        started,
                        prover,
                    )
                    .await
                },
            )
            .await
    }

    /// Restore, at startup, the pending DashPay private contact requests
    /// whose payment is unconfirmed since before a restart, from the signed
    /// transitions `coordinator`'s store keeps for this wallet's unconfirmed
    /// spends: until a private sync reads each back, no other request to its
    /// recipient is sent, privately or publicly. `crypto` opens the entries.
    /// Returns the (sender, recipient) pairs restored. A private send runs
    /// the same check right before it pays, so without this call a second
    /// private request is still held; this call holds public ones too. A
    /// payment saved with its request needs no call: binding restores it
    /// ([`Self::restore_private_contact_payments`]). This call stays for
    /// records saved before that, and for an identity added after the bind.
    /// See
    /// [`DashPayView::restore_pending_private_contact_requests`](crate::DashPayView::restore_pending_private_contact_requests)
    /// for what it does not cover.
    #[cfg(feature = "shielded")]
    pub async fn restore_pending_private_contact_requests<C>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        crypto: &C,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let entries = self
            .unconfirmed_private_contact_requests(coordinator)
            .await?;
        self.identity
            .dashpay()
            .restore_pending_private_contact_requests(&entries, crypto)
            .await
    }

    /// Restore the reservations of this wallet's private contact request
    /// payments that may still execute, from the shielded store's private
    /// payment journal (sender, recipient, account reference and entry
    /// commitment of each, saved durably before it could reach the network),
    /// and release the holds a load set: no keys open anything. Run when the
    /// wallet binds to the coordinator, so restored reservations hold every
    /// public and private send from then on. Returns the (sender, recipient)
    /// pairs restored.
    ///
    /// Fails closed, every hold staying and the wallet's raised if it was
    /// not: for a coordinator of another network, a wallet removed or
    /// re-created since this handle was taken, a journal record that does
    /// not read back, a saved spend whose transition does not decode and
    /// that no journal record accounts for, a private contact request
    /// payment saved before the journal kept it with no request to restore
    /// its pair from, and an identity loaded marking a private payment that
    /// may be unresolved when the journal is new
    /// ([`PlatformWalletError::ShieldedRecoveryCorrupted`]). A payment saved
    /// before the journal kept it, with its request, is added to the
    /// journal.
    ///
    /// Run also by [`PlatformWalletManager::configure_shielded`] for the
    /// wallets the manager holds, by the registration or load of a wallet once
    /// the store is configured, and once by a contact request refused as not
    /// restored: no keys are needed. Once it succeeds, the wallet's contact
    /// requests go ahead, which are held
    /// ([`PlatformWalletError::PrivateContactPaymentsNotRestored`]) for a wallet
    /// published with no shielded store configured while its persister keeps
    /// the private scan state, one loaded after binding a shielded account, one
    /// whose last restoration failed or waits for a busy store, and an identity
    /// whose position record, its own or one its persister kept after its
    /// wallet's removal, marks a private payment that may be unresolved. A
    /// payment whose request its sender does not track rewinds the sender's
    /// read of the store to where it was when it paid, so the entry is read
    /// again.
    ///
    /// [`PlatformWalletManager::configure_shielded`]: crate::PlatformWalletManager::configure_shielded
    #[cfg(feature = "shielded")]
    pub async fn restore_private_contact_payments(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError> {
        self.private_payment_restore(coordinator)
            .restore_and_release(true)
            .await
            .map(Option::unwrap_or_default)
    }

    /// The handles a restoration of this wallet's private contact request
    /// payments runs on ([`Self::restore_private_contact_payments`]).
    ///
    /// Installs on the persister one more restoration from `coordinator`, for
    /// the wallet's views to run, without waiting on the store, before a
    /// contact request is refused as not restored
    /// (`WalletPersister::retry_private_payment_restore`): a failed or
    /// deferred restoration then lifts at the next send.
    #[cfg(feature = "shielded")]
    fn private_payment_restore(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> PrivatePaymentRestore {
        let retry: PrivatePaymentRestoreRetry = {
            let coordinator = Arc::downgrade(coordinator);
            let wallet_manager = Arc::clone(&self.wallet_manager);
            let generation = Arc::clone(&self.generation);
            let restores = Arc::clone(&self.private_payment_restores);
            let (wallet_id, network) = (self.wallet_id, self.sdk.network);
            Arc::new(move |persister: WalletPersister| {
                let restore = coordinator
                    .upgrade()
                    .map(|coordinator| PrivatePaymentRestore {
                        coordinator,
                        wallet_manager: Arc::clone(&wallet_manager),
                        persister,
                        generation: Arc::clone(&generation),
                        restores: Arc::clone(&restores),
                        wallet_id,
                        network,
                    });
                Box::pin(async move {
                    let Some(restore) = restore else {
                        return;
                    };
                    if let Err(error) = restore.restore_and_release(false).await {
                        tracing::warn!(
                            wallet_id = %hex::encode(wallet_id),
                            %error,
                            "private contact request payments not restored before a send; \
                             the wallet's contact requests stay held"
                        );
                    }
                })
            })
        };
        self.persister.set_private_payment_restore_retry(retry);
        PrivatePaymentRestore {
            coordinator: Arc::clone(coordinator),
            wallet_manager: Arc::clone(&self.wallet_manager),
            persister: self.persister.clone(),
            generation: Arc::clone(&self.generation),
            restores: Arc::clone(&self.private_payment_restores),
            wallet_id: self.wallet_id,
            network: self.sdk.network,
        }
    }

    /// Whether this wallet's public contact requests wait for its private payments from an earlier
    /// process to be restored ([`Self::restore_private_contact_payments`]): it bound a shielded
    /// account before, or one of its identities was loaded marking a private payment that may be
    /// unresolved.
    pub async fn private_payments_held(&self) -> bool {
        self.persister.private_payments_unrestored()
            || self
                .identity
                .dashpay()
                .any_private_payments_unrestored()
                .await
    }

    /// The entries of the private contact requests whose payment from this
    /// wallet's notes `coordinator`'s store holds as unconfirmed.
    #[cfg(feature = "shielded")]
    async fn unconfirmed_private_contact_requests(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<Vec<BinaryData>, PlatformWalletError> {
        let dashpay_id = dashpay_contract()?.id();
        let store = coordinator.store().read().await;
        let redrives = store
            .pending_redrives_for_wallet(self.wallet_id)
            .map_err(PlatformWalletError::from)?;
        Ok(private_contact_request_redrive_entries(
            redrives.iter().map(|(_, redrive)| redrive),
            dashpay_id,
        ))
    }

    /// Append the sealed private contact request `entry`, from
    /// `sender_identity_id` to `recipient_identity_id`, to DashPay's store,
    /// paying from `account`'s notes, and return the metadata of the proof
    /// that it was appended.
    ///
    /// A request between the same pair whose payment is unconfirmed since
    /// before a restart may still execute: then nothing is paid, and the
    /// recipient stays reserved for that request
    /// ([`PlatformWalletError::PrivateContactRequestPending`]).
    ///
    /// Admitted from the liveness check until the spend returns
    /// ([`Self::admit_shielded_payment`]), so a removal waits for it and a
    /// Clear is refused meanwhile: the journal record, the reserved notes and
    /// the saved transition are not purged under a payment that goes on to
    /// broadcast. A wallet removed or re-created since this handle was taken
    /// is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and
    /// one whose keys are not bound on `coordinator`, or were bound before
    /// its last Clear, with [`PlatformWalletError::ShieldedNotBound`], with
    /// nothing restored, recorded or paid.
    ///
    /// # Lock ordering
    ///
    /// This runs as the `pay` callback of the DashPay send
    /// (`DashPayView::send_private_contact_request` and the two accepts),
    /// after the host's signature and seal have returned. It takes, in a
    /// bind's order, the lifecycle gate, then the coordinator's operation
    /// admission, and only then the shielded store and the wallet manager
    /// lock. Neither `shielded_config_lock` nor `shield_guard` is taken, so
    /// it waits for no bind, and for no asset-lock funding a bind may be
    /// queued behind.
    ///
    /// That order holds only because the send calls `pay` holding none of
    /// them: its own sections under the gate (the settling of an unconfirmed
    /// public request) and under the wallet manager lock (the reservation,
    /// the commitment note, the marker store) have all ended by then, and it
    /// never takes the admission. A send changed to hold the gate across
    /// `pay` would take it here a second time, which a removal queued in
    /// between deadlocks (the gate is write-preferring and not reentrant);
    /// one changed to hold the wallet manager lock or the store across `pay`
    /// would reverse a bind's order.
    ///
    /// A Clear never waits for the admission (it is refused at once while
    /// any operation holds it), so nothing queues behind it and this payment
    /// cannot be held up by a Clear waiting for another operation. A payment
    /// that arrives while a Clear runs waits here for that Clear, holding
    /// the gate only, which a Clear does not take.
    ///
    /// `started` is marked right before the transition may reach the
    /// network, after the restore check and the proof: until then a send
    /// dropped releases its reservation. Both admission refusals come before
    /// it is marked.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    async fn pay_private_contact_request<P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: OrchardKeySet,
        account: u32,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        entry: BinaryData,
        started: PaymentStarted,
        prover: P,
    ) -> Result<ResponseMetadata, PlatformWalletError>
    where
        P: OrchardProver,
    {
        // The generation's lifecycle gate and the coordinator's operation
        // admission, held across the liveness check, the restore and the
        // spend, before the shielded store and the wallet manager lock: a
        // removal cannot complete in between, so a removed wallet's spend
        // never records activity, recreating its shielded state, or reaches
        // the network, and a Clear cannot purge the journal this reads and
        // the spend writes. The DashPay send that calls this holds none of
        // the locks taken here (see "Lock ordering" above).
        let _admission = self.admit_shielded_payment(coordinator).await?;
        // An earlier payment of the pair the journal keeps may still execute,
        // whether or not its redrive record reads: then nothing is paid. The
        // journal is read strictly: a record that does not read refuses.
        let journaled: Vec<(u32, [u8; 32])> = {
            let mut store = coordinator.store().write().await;
            discharge_read_back_private_payments(&mut *store, &self.persister, self.wallet_id);
            store
                .private_payment_journal(self.wallet_id)
                .map_err(PlatformWalletError::from)?
                .into_iter()
                .filter(|record| {
                    Identifier::from(record.payment.sender) == *sender_identity_id
                        && Identifier::from(record.payment.recipient) == *recipient_identity_id
                })
                .map(|record| (record.payment.account_reference, record.commitment))
                .collect()
        };
        if self
            .identity
            .dashpay()
            .hold_for_journaled_private_payment(
                sender_identity_id,
                recipient_identity_id,
                &journaled,
            )
            .await?
        {
            return Err(PlatformWalletError::PrivateContactRequestPending(
                *recipient_identity_id,
            ));
        }
        let dashpay_id = dashpay_contract()?.id();
        // The account reference is saved with the payment's record, so a
        // restart restores the pair's reservation without opening the entry.
        let purpose = PrivateDocumentPurpose::ContactRequest {
            sender: *sender_identity_id,
            recipient: *recipient_identity_id,
            account_reference: started.account_reference(),
        };
        private_document_create_from_pool_with_metadata(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            dashpay_id,
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            None,
            vec![entry],
            purpose,
            &started,
            &prover,
        )
        .await
    }

    /// Create `new`, an entry of a single-bucket private document type, from one of this
    /// wallet's identities, paying for it from `account`'s shielded notes
    /// (`PrivateDocumentCreateFromShieldedPool`, type 29): nothing on chain
    /// names the sender or the recipient. The entry is sealed by `crypto`,
    /// which keeps the sender's encryption key
    /// ([`IdentityWallet::seal_private_document_entry`], which says what is
    /// refused before anything is paid), then appended as a DashPay private
    /// contact request is paid for: notes reserved, the transition saved for
    /// a redrive before it is broadcast, and the spend settled by its proved
    /// result. `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted from the liveness check until the spend returns
    /// ([`Self::admit_shielded_payment`]), so a removal waits for it and a
    /// Clear is refused meanwhile. A wallet removed or re-created since this
    /// handle was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], with nothing recorded
    /// or paid. The entry is sealed first, with nothing held, so `crypto`
    /// (the host's key resolution) holds back neither a removal nor a Clear.
    /// The call takes the wallet generation's lifecycle gate and
    /// `coordinator`'s operation admission itself, so a caller must hold
    /// neither.
    ///
    /// Errors follow the other note spends: once the transition may have
    /// reached a node and its result is not proved, the error says the
    /// spend is unconfirmed, and the entry may already be in the store: do
    /// not create it again.
    #[cfg(feature = "shielded")]
    pub async fn create_private_document_entry<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        new: &NewPrivateDocumentEntry,
        crypto: &C,
        prover: P,
    ) -> Result<PrivateDocumentEntryCreated, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
        P: OrchardProver,
    {
        let removed = || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id));
        // A stale handle is refused before the seal, which would read its
        // wallet as not found, or a re-created one's identities; the check
        // under the gate below is the one that holds for the spend.
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let sealed = self
            .identity
            .seal_private_document_entry(crypto, new)
            .await?;
        // Taken once the seal has returned, and held until the spend returns:
        // the liveness check is made again under the gate, and a Clear is
        // refused while the notes are reserved and the transition is saved,
        // proved and broadcast.
        let _admission = self.admit_shielded_payment(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        private_document_create_from_pool_with_metadata(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            new.data_contract_id,
            &new.document_type_name,
            None,
            vec![sealed.entry],
            PrivateDocumentPurpose::Entry,
            &PaymentStarted::default(),
            &prover,
        )
        .await?;
        Ok(PrivateDocumentEntryCreated {
            commitment: sealed.commitment,
            sender_key_id: sealed.sender_key_id,
        })
    }

    /// Writes a key exchange from `initiator_id`, one of this wallet's
    /// identities, to the identity `recipient_id`, paid for from `account`'s
    /// shielded notes (`PrivateDocumentCreateFromShieldedPool`, version 1,
    /// which names the bucket): an entry of the key exchange contract's
    /// private `keyExchange` type, prepared and sealed by
    /// `dash_sdk::platform::key_exchange`. Nothing on chain names the writer
    /// or the recipient. `crypto` holds the writer's sender recovery secret
    /// and signing key, which never leave it; `seed` supplies the transient
    /// spend authority (see [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// In order, each step refusing before the next:
    ///
    /// 1. The wallet is the one this handle was taken for
    ///    ([`PlatformWalletError::WalletRemovedBeforeSend`]) and is bound to
    ///    `coordinator` ([`PlatformWalletError::ShieldedNotBound`]); it has
    ///    viewing keys for `account`
    ///    ([`PlatformWalletError::AccountNotFound`]); and the wallet holds the
    ///    writer with an identity index.
    /// 2. No exchange between the two is paid for and unconfirmed
    ///    ([`PlatformWalletError::KeyExchangePending`]), read from the
    ///    wallet's saved spends, whichever of the two wrote it. Saved spends
    ///    the store cannot read refuse the send
    ///    ([`PlatformWalletError::ShieldedRecoveryCorrupted`]). Then, before
    ///    any key is read from the network, the account has spendable notes
    ///    (see "An account that shows no notes" below).
    /// 3. The writer is read, proved, and folded into the wallet's copy of
    ///    it. The wallet then reads its key exchange buckets, holds that
    ///    reading to bucket counts it proves itself
    ///    ([`PlatformWalletError::KeyExchangeScanBehind`]), and keeps no
    ///    exchange with the recipient that still takes new documents
    ///    ([`PlatformWalletError::KeyExchangeAlreadyEstablished`],
    ///    [`IdentityWallet::find_key_exchange`]'s rule).
    /// 4. The recipient's key is read, proved, both keys are chosen by the
    ///    SDK's rules, and the entry is signed and sealed
    ///    (`IdentityWallet::seal_key_exchange_to_send`, which lists its
    ///    refusals and what the wallet requires of the two proofs).
    /// 5. The entry is appended as [`Self::create_private_document_entry`]
    ///    appends one: notes reserved, the transition saved for a redrive
    ///    before it is broadcast, and the spend settled by its proved result.
    /// 6. The buckets are read again: the outcome says whether the wallet
    ///    read the exchange back, proved
    ///    ([`KeyExchangeSendOutcome`]). Write nothing under an exchange that
    ///    is not proved yet.
    ///
    /// Every refusal of steps 1 to 4 is `NotSent`: nothing was paid, and the
    /// wallet kept nothing of the exchange. One key exchange send runs at a
    /// time on a wallet, so two calls for one pair cannot both pass steps 2
    /// and 3.
    ///
    /// # An account that shows no notes
    ///
    /// A balance that is not known is never taken for zero. An account with
    /// spendable notes goes ahead, whatever its ledger rests on. One that
    /// shows none is told it has no currently spendable notes, and to wait
    /// for pending spends to settle or to shield funds
    /// ([`PlatformWalletError::KeyExchangeNoShieldedFunds`]), only when a note
    /// scan completed in this process and found none. Until then the send is
    /// refused with the retryable
    /// [`PlatformWalletError::KeyExchangeShieldedBalanceNotKnown`]: a wallet
    /// restored from its seed has not read its notes yet, and a wallet opened
    /// again may have received some while it was closed. Run the shielded
    /// sync and call again. "Known" means as of the last completed scan, as
    /// every shielded balance of the wallet is, not as of the chain's tip.
    ///
    /// The check comes after step 2's pending check because the balance
    /// leaves out notes a pending spend reserved: a wallet whose only note
    /// pays for its own unconfirmed exchange with the recipient is told the
    /// exchange is pending, not to fund the account. Notes another pending
    /// payment reserved (a transfer, or an exchange with someone else) are
    /// left out too, which is why the error says to wait for pending spends
    /// as well.
    ///
    /// # A second exchange, and when the outcome is unknown
    ///
    /// A second exchange for a pair costs a second fee and leaves a
    /// redundant, valid exchange: both parties keep both and pick the same
    /// one. Steps 2 and 3 keep that rare; they are not needed for an exchange
    /// to be right (the `key_exchange_send` module says what each covers).
    ///
    /// A failure of step 5 once the transition may have reached a node is
    /// `MaybeSent` ([`PlatformWalletError::ShieldedSpendUnconfirmed`],
    /// [`PlatformWalletError::ShieldedBroadcastUnconfirmed`]): the spend is
    /// unconfirmed and the exchange may already be in its bucket. Do not
    /// write it again. A second call is refused by step 2 while the saved
    /// spend is unresolved, which the wallet's shielded sync settles, and by
    /// step 3 once the entry is in its bucket.
    ///
    /// Three cases are not covered, and cost one more fee each. A wallet
    /// restarted right after a send's payment settled, before its shielded
    /// scan has read that block, has neither a saved spend nor a floor. A
    /// retry of [`PlatformWalletError::KeyExchangeScanBehind`] whose every
    /// read is served by a node one block behind sees no entry, and nothing
    /// remembers that an earlier read counted one. And a payment still
    /// waiting in a mempool when the wallet is restored from its seed
    /// elsewhere, or after its shielded store was cleared, shows nowhere. The
    /// first two need a durable record of the wallet's own key exchange
    /// payments (dashpay/platform#7030).
    ///
    /// # `KeyExchangeScanBehind` is to be retried
    ///
    /// Step 3 holds the wallet's reading of the buckets to counts proved at
    /// or after the latest block its shielded scan marked notes spent at, or
    /// one of its own key exchange payments settled in. That block moves with
    /// every shielded scan that reads actions. So this send can return
    /// [`PlatformWalletError::KeyExchangeScanBehind`] whenever the node that
    /// serves its counts is behind the wallet's own shielded scan, also when
    /// the wallet wrote no exchange lately. The counts are read once more
    /// first (the SDK picks a node for each read). The error is retryable and
    /// nothing was paid: a host must be ready to call again.
    ///
    /// # Lock ordering
    ///
    /// As [`Self::create_private_document_entry`]: the entry is sealed with
    /// nothing held but this wallet's key exchange turn, so `crypto` holds
    /// back neither a removal nor a Clear. The lifecycle gate and
    /// `coordinator`'s operation admission are taken for step 5 only, and
    /// released before the buckets are read again. A caller must hold
    /// neither.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn send_key_exchange<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        crypto: &C,
        prover: P,
    ) -> Result<KeyExchangeSendOutcome, PlatformWalletError>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        P: OrchardProver,
    {
        let sdk = Arc::clone(&self.sdk);
        self.send_key_exchange_through(
            coordinator,
            account,
            initiator_id,
            recipient_id,
            crypto,
            sdk.as_ref(),
            sdk.as_ref(),
            |bucket, entry| async move {
                // Taken once the seal has returned, and held until the spend
                // returns: the liveness check is made again under the gate.
                let _admission = self.admit_shielded_payment(coordinator).await?;
                let keyset = self.derive_spend_keyset(seed, account).await?;
                private_document_create_from_pool_with_metadata(
                    &self.sdk,
                    coordinator.store(),
                    Some(&self.persister),
                    self.wallet_id,
                    &keyset,
                    account,
                    key_exchange_contract::ID,
                    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                    Some(u16::from(bucket)),
                    vec![BinaryData::new(entry)],
                    PrivateDocumentPurpose::Entry,
                    &PaymentStarted::default(),
                    &prover,
                )
                .await
                .map(|settled| settled.height)
            },
        )
        .await
    }

    /// [`Self::send_key_exchange`] with where it reads from and how it pays
    /// given: `exchanges` serves the key exchange buckets and the keys kept
    /// exchanges name, `identities` the writer, the recipient's key and the
    /// proved bucket counts, and `pay` appends the sealed `entry` to `bucket`
    /// of the `keyExchange` type and gives the height of the block its result
    /// was proved at (steps 1 to 4, then `pay`, then step 6). The send passes
    /// the SDK for both sources and the shielded private document create for
    /// `pay`; a test passes canned ones.
    ///
    /// `pay` is called once, with nothing held but this wallet's key exchange
    /// turn, only after every refusal of steps 1 to 4 has passed. Its error is
    /// returned as it is, with the class the payment gave it, and the buckets
    /// are not read again: an unconfirmed payment is found by a later sync.
    /// The height it gives is kept, for this wallet and its clones, as the
    /// block every later send's reading of the buckets must have reached.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_key_exchange_through<C, Pay, Paid>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        crypto: &C,
        exchanges: &dyn KeyExchangeSource,
        identities: &dyn KeyExchangeWriteSource,
        pay: Pay,
    ) -> Result<KeyExchangeSendOutcome, PlatformWalletError>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        Pay: FnOnce(u8, Vec<u8>) -> Paid,
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        self.ensure_shielded_bound_on(coordinator)?;
        let balance = self
            .shielded_balances(coordinator)
            .await?
            .get(&account)
            .copied()
            .ok_or_else(|| {
                PlatformWalletError::AccountNotFound(format!(
                    "shielded account {account} has no viewing keys in this wallet"
                ))
            })?;
        // Held from the first check of the pair until the outcome is read: a
        // second send for the pair waits here, then meets the first's saved
        // spend or its exchange.
        let _turn = self.key_exchange_send_turn.lock().await;
        let identity_index = self
            .identity
            .key_exchange_initiator_index(initiator_id, recipient_id)
            .await?;
        let saved = self.unconfirmed_key_exchange_entries(coordinator).await?;
        self.identity
            .refuse_pending_key_exchange(crypto, identity_index, initiator_id, recipient_id, &saved)
            .await?;
        // After the pending check: the notes an unconfirmed exchange for the
        // pair reserved are not in the balance, and that send is answered as
        // pending, not as an account to fund.
        if balance == 0 {
            self.refuse_unfunded_key_exchange(coordinator, account)
                .await?;
        }
        // Read before the wallet looks for an exchange the two already have:
        // one written to the writer is judged by the writer's keys as held.
        let (writer, writer_proved_at) = self
            .identity
            .read_key_exchange_writer(identities, initiator_id, &now_ms)
            .await?;
        let settled_at_height = self.key_exchange_settled_floor(coordinator).await?;
        self.identity
            .refuse_established_key_exchange(
                exchanges,
                identities,
                crypto,
                identity_index,
                initiator_id,
                recipient_id,
                &now_ms,
                settled_at_height,
                writer_proved_at.height,
            )
            .await?;
        let KeyExchangeToSend { entry, sent } = self
            .identity
            .seal_key_exchange_to_send(
                identities,
                crypto,
                identity_index,
                &writer,
                writer_proved_at,
                recipient_id,
                &now_ms,
            )
            .await?;
        let settled_at_height = pay(sent.bucket, entry).await?;
        // With nothing awaited since the payment returned: a send dropped
        // while it reads the buckets back has still left the floor.
        self.key_exchange_settled_at_height
            .fetch_max(settled_at_height, Ordering::AcqRel);
        Ok(self
            .identity
            .key_exchange_send_outcome(exchanges, crypto, initiator_id, sent)
            .await)
    }

    /// Refuses a key exchange send whose paying `account` showed no
    /// spendable notes, by what the wallet knows of that zero
    /// (`NetworkShieldedCoordinator::local_balance_snapshot`, the amount
    /// with the evidence behind it):
    ///
    /// - [`PlatformWalletError::KeyExchangeNoShieldedFunds`], "no currently
    ///   spendable notes: wait for pending spends to settle or shield
    ///   funds", only when a note scan completed in this process
    ///   (`ShieldedBalanceSource::ScannedThisSession`) and still shows none.
    /// - [`PlatformWalletError::KeyExchangeShieldedBalanceNotKnown`],
    ///   retryable, otherwise: a ledger with no history (a wallet restored
    ///   from its seed whose notes are not read yet), one restored from an
    ///   earlier session (notes may have arrived while the wallet was
    ///   closed), a restore the coordinator has not completed, or an account
    ///   it does not list. A shielded sync settles each.
    /// - [`PlatformWalletError::ShieldedNotBound`] for a wallet the
    ///   coordinator no longer has bound.
    ///
    /// Returns `Ok` when the snapshot shows spendable notes after all (a scan
    /// that ended since the first read found them). "Known" means as of the
    /// last completed scan, as every shielded balance of the wallet is, not
    /// as of the chain's tip: notes of a later block are found by the next
    /// scan. Reads local state only.
    #[cfg(feature = "shielded")]
    async fn refuse_unfunded_key_exchange(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
    ) -> Result<(), PlatformWalletError> {
        let snapshot = match coordinator
            .local_balance_snapshot(self.wallet_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            ShieldedLocalBalanceState::Unbound => {
                return Err(PlatformWalletError::ShieldedNotBound)
            }
            ShieldedLocalBalanceState::RestoreIncomplete => {
                return Err(PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account })
            }
            ShieldedLocalBalanceState::Ready(snapshot) => snapshot,
        };
        match snapshot.accounts.get(&account) {
            Some(balance) if balance.spendable_credits > 0 => Ok(()),
            Some(balance) if balance.source == ShieldedBalanceSource::ScannedThisSession => {
                Err(PlatformWalletError::KeyExchangeNoShieldedFunds { account })
            }
            _ => Err(PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account }),
        }
    }

    /// The block a send's reading of the key exchange buckets must have
    /// reached: the latest block a payment that may have appended an exchange
    /// of this wallet's was proved settled at. Counts proved at or after it
    /// hold that entry.
    ///
    /// It is the later of two heights. One is kept in memory by this wallet's
    /// own sends, from the result of each payment, until the process ends.
    /// The other is the store's (`ShieldedStore::spend_scan_height`), kept
    /// across restarts: the height of the latest scan that marked notes
    /// spent, which is what drops the saved record of a payment whose result
    /// a send did not see. The send only reads it: the shielded scan owns
    /// that height, and the token sweep reads it too.
    ///
    /// So a payment settled by the shielded sync leaves a floor that outlives
    /// the process, and one settled under a send leaves one until the process
    /// ends. What neither covers: a restart right after a send's payment
    /// settled, before the shielded scan has read that block.
    ///
    /// The store's height rises with every scan that reads a block with
    /// shielded actions, not only with key exchange payments. So a send can
    /// be refused, retryably, whenever the node that serves its counts is
    /// behind the wallet's own shielded scan.
    #[cfg(feature = "shielded")]
    async fn key_exchange_settled_floor(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<u64, PlatformWalletError> {
        let kept = coordinator
            .store()
            .read()
            .await
            .spend_scan_height()
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        Ok(kept.max(self.key_exchange_settled_at_height.load(Ordering::Acquire)))
    }

    /// The `keyExchange` entries of the spends from this wallet's notes that
    /// `coordinator`'s store holds as unconfirmed, each with the bucket its
    /// transition names: the exchanges this wallet paid for whose outcome is
    /// not known yet.
    ///
    /// Fails closed, as a refusal made before anything was dispatched
    /// ([`PlatformWalletError::ShieldedRecoveryCorrupted`]), when the store
    /// cannot say what the wallet's saved spends carry: a damaged saved
    /// payment it kept without loading (the store's own recovery read,
    /// `ShieldedStore::private_contact_redrives_for_wallet`, reports those of
    /// private document creates), or a saved transition that does not decode.
    /// Either may be an exchange for the pair that can still be appended.
    #[cfg(feature = "shielded")]
    async fn unconfirmed_key_exchange_entries(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<Vec<(u8, Vec<u8>)>, PlatformWalletError> {
        let store = coordinator.store().read().await;
        store
            .private_contact_redrives_for_wallet(self.wallet_id)
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        let redrives = store
            .pending_redrives_for_wallet(self.wallet_id)
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        key_exchange_redrive_entries(
            redrives
                .iter()
                .map(|(id, redrive)| (id.account_index, redrive)),
        )
    }

    /// Withdraw from `account`'s notes to a Core L1 address
    /// (Base58Check string). `core_fee_per_byte` is the L1 fee
    /// rate (duffs/byte). `seed` supplies the transient spend
    /// authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
    ) -> Result<(), PlatformWalletError> {
        self.shielded_withdraw_to_with_plan(
            coordinator,
            seed,
            account,
            to_core_address,
            amount,
            core_fee_per_byte,
            prover,
            None,
        )
        .await
    }

    /// [`shielded_withdraw_to`](Self::shielded_withdraw_to) against a plan,
    /// refused as
    /// [`shielded_transfer_to_with_plan`](Self::shielded_transfer_to_with_plan)
    /// is when it moved.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to_with_plan<P: dpp::shielded::builder::OrchardProver>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        // Held until the withdrawal has settled, as the transfer holds it.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        let network = self.sdk.network;
        let parsed = to_core_address
            .parse::<dashcore::Address<dashcore::address::NetworkUnchecked>>()
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid core address: {e}"))
            })?
            .require_network(network)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "core address network mismatch: {e}"
                ))
            })?;
        super::shielded::operations::withdraw_with_plan(
            &self.sdk,
            coordinator.store(),
            coordinator.anchor_cache(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            account,
            &parsed,
            amount,
            core_fee_per_byte,
            &prover,
            expected_plan,
        )
        .await
    }

    /// Create a brand-new Platform identity funded directly from `account`'s shielded notes.
    ///
    /// Spends notes covering a fixed `denomination` (a member of the versioned exit-denomination
    /// set); the whole denomination leaves the pool and the metered fee is taken from it, so the
    /// new identity is created holding `denomination - total_fee`. Any excess re-enters the pool as
    /// a change note to `account`'s default Orchard address.
    ///
    /// `public_keys` is the new identity's key set (each entry pairs the `IdentityPublicKey` with
    /// its `IdentityPublicKeyInCreation` form); `identity_signer` produces each key's
    /// proof-of-possession signature. The Orchard spend authority is re-derived from `seed` for
    /// this call only (the ASK never crosses to the coordinator and is not retained).
    ///
    /// `identity_index` is the DIP-9 identity-registration slot the new identity occupies in the
    /// local `IdentityManager`; on a successful broadcast the proof-verified identity is registered
    /// there (mirroring `register_from_addresses`) so the host persister emits the
    /// `IdentityChangeSet` / `IdentityKeysChangeSet` that creates the app's identity row. A failed
    /// registration after a successful broadcast is logged and swallowed — the identity already
    /// exists on chain, and an identity discovery scan finds it again (a routine sync does not;
    /// see `IdentityManager::record_new_identity`). Returns the new identity's id.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_create_from_pool<P, IS>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_index: u32,
        public_keys: Vec<(
            dpp::identity::IdentityPublicKey,
            dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
        )>,
        denomination: u64,
        send_to_address_on_creation_failure: dpp::address_funds::PlatformAddress,
        identity_signer: &IS,
        prover: P,
    ) -> Result<dpp::prelude::Identifier, PlatformWalletError>
    where
        P: dpp::shielded::builder::OrchardProver,
        IS: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> + Send + Sync,
    {
        // Held until the identity is registered locally, as the transfer
        // holds it: a removed wallet creates no identity, and the
        // registration below writes to the wallet the spend was checked on.
        // It must stay out here, not inside the block that scopes the keyset:
        // no unit test reaches the registration, which needs a spend the
        // network accepted.
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let (identity_id, identity) = {
            // Scope the transient keyset so its spend authority is dropped before we take the
            // wallet-manager write lock below — it's only needed for the spend, not for the
            // registration step.
            let keyset = self.derive_spend_keyset(seed, account).await?;
            super::shielded::operations::identity_create_from_shielded_pool(
                &self.sdk,
                coordinator.store(),
                coordinator.anchor_cache(),
                Some(&self.persister),
                self.wallet_id,
                &keyset,
                account,
                public_keys,
                denomination,
                send_to_address_on_creation_failure,
                identity_signer,
                &prover,
            )
            .await?
        };

        // Register the proof-verified identity in the local manager at its HD slot, exactly like
        // `register_from_addresses`' Step 3 — this drives the host persister's
        // `IdentityChangeSet` / `IdentityKeysChangeSet` emit so the app's identity row is created.
        // The broadcast already succeeded; a registration failure here (the id is already held
        // locally, or the store fails; an occupied slot is not detected) is logged and swallowed
        // rather than surfaced as an error, since the identity exists on chain. A routine sync
        // does not restore a missed one; see `IdentityManager::record_new_identity`.
        //
        // The flow records no origin for the keys, so none takes a breadcrumb by its type. A key
        // of a type the wallet derives but does not stamp by type (`ML_DSA_65` among them) takes
        // its slot's breadcrumb when the wallet derives it from `seed` at
        // `(identity_index, key_id)`: the spend above checked that `seed` derives the wallet's
        // bound viewing key. The check runs before the wallet manager is locked.
        let seed_verified = match <&[u8; 64]>::try_from(seed) {
            Ok(seed) => seed_verified_key_ids(
                seed,
                self.sdk.network,
                identity_index,
                identity.public_keys().values(),
                "shielded_identity_create_from_pool",
            ),
            Err(_) => BTreeSet::new(),
        };
        {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => info.identity_manager.record_new_identity(
                    identity,
                    identity_index,
                    self.wallet_id,
                    NewIdentityKeyOrigin::Unrecorded { seed_verified },
                    "shielded_identity_create_from_pool",
                    &self.persister,
                ),
                None => {
                    tracing::warn!(
                        identity_index,
                        "IdentityCreateFromShieldedPool broadcast succeeded but the wallet info was \
                         not found in the manager; skipping local registration (an identity \
                         discovery scan adds it)"
                    );
                }
            }
        }

        Ok(identity_id)
    }

    /// Create a brand-new Platform identity funded from a ONE-TIME Orchard
    /// spending key — the L2-invitation *claim* side.
    ///
    /// Unlike [`Self::shielded_identity_create_from_pool`], the Orchard spend
    /// authority is a foreign `one_time_sk` (the invitation's single-use
    /// spending key), NOT this wallet's own `OrchardKeySet`. The operation
    /// derives the fvk / ivk / ask from that key, transiently scans the network
    /// for the note(s) it funds, witnesses them against the shared commitment
    /// tree, and drives the same key-agnostic Type-20 builder. Any spent value
    /// above `denomination` re-enters the pool as a change note to
    /// `change_address` — the claimer's OWN default Orchard address (43 raw
    /// bytes) — which the claimer's normal sync later discovers.
    ///
    /// `funding_birth_height` is an advisory hint (the shielded tree has no
    /// height→note-index oracle, so it cannot seed the scan start today).
    ///
    /// `identity_index` is the DIP-9 registration slot the new identity occupies
    /// in the local `IdentityManager`; on a successful broadcast the
    /// proof-verified identity is registered there (mirroring
    /// [`Self::shielded_identity_create_from_pool`]) so the host persister emits
    /// the identity row. A failed registration after a successful broadcast is
    /// logged and swallowed — the identity already exists on chain and the next
    /// sync heals the local row. Returns the new identity's id.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn identity_create_from_one_time_key<P, IS>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        // Bearer spend authority carried in a `Zeroizing` buffer so this layer's copy
        // of the one-time spending key is scrubbed on drop (#4204 key-hygiene).
        one_time_sk: zeroize::Zeroizing<[u8; 32]>,
        funding_birth_height: Option<u32>,
        change_address: dpp::address_funds::OrchardAddress,
        identity_index: u32,
        public_keys: Vec<(
            dpp::identity::IdentityPublicKey,
            dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
        )>,
        denomination: u64,
        send_to_address_on_creation_failure: dpp::address_funds::PlatformAddress,
        identity_signer: &IS,
        prover: P,
    ) -> Result<dpp::prelude::Identifier, PlatformWalletError>
    where
        P: dpp::shielded::builder::OrchardProver,
        IS: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> + Send + Sync,
    {
        // Refuse a claim for a wallet the host has already removed
        // (#4313 review finding 4a2c679745bb). An FFI caller can resolve and
        // retain this wallet and its coordinator BEFORE a removal and only
        // begin executing afterwards, so the entry point has to check rather
        // than rely on being unreachable.
        //
        // This check alone is not sufficient — it can pass a moment before the
        // removal commits — which is why the same flag is re-checked inside the
        // operation once the store's claim admission is held. See the
        // `detached` parameter of `operations::identity_create_from_one_time_key`
        // for why that second check is the one that actually closes the race.
        // This one keeps the common case cheap: nothing is derived, scanned, or
        // reserved for a wallet that is already gone.
        self.ensure_shielded_attached_for("shielded invitation claim")?;

        let outcome = super::shielded::operations::identity_create_from_one_time_key(
            &self.sdk,
            coordinator.store(),
            coordinator.foreign_claim_guards(),
            coordinator.foreign_scan_checkpoints(),
            &self.shielded_detached,
            self.wallet_id,
            one_time_sk,
            funding_birth_height,
            &change_address,
            identity_index,
            public_keys,
            denomination,
            send_to_address_on_creation_failure,
            identity_signer,
            &prover,
        )
        .await?;
        let super::shielded::operations::OneTimeClaimOutcome {
            identity_id,
            identity,
            recovery_record,
        } = outcome;

        // Register the proof-verified identity in the local manager at its HD
        // slot — the SAME tail as `shielded_identity_create_from_pool`, with one
        // difference that matters: the claim's recovery record is still on disk,
        // and whether it may be released depends on the outcome here
        // (#4313 review finding 325ce9fa8f84).
        //
        // `add_identity_persisted`, not `add_identity`: the latter logs and
        // swallows a `persister.store` failure, which is precisely the case that
        // must NOT release the record — the identity would be absent from the
        // host's durable state with nothing left to reconstruct its padded id
        // from. A registration failure is still not surfaced as an error (the
        // identity exists on chain and the next sync heals the local row); it
        // only withholds the acknowledgement.
        let registered = {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => match info.identity_manager.add_identity_persisted(
                    identity,
                    identity_index,
                    self.wallet_id,
                    &self.persister,
                ) {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!(
                            identity_index,
                            error = %e,
                            "IdentityCreateFromOneTimeKey broadcast succeeded but registering the \
                             identity in the local manager failed; the on-chain identity exists, \
                             the claim's recovery record is retained so a retry can recover it, \
                             and the next sync will heal the local row"
                        );
                        false
                    }
                },
                None => {
                    tracing::warn!(
                        identity_index,
                        "IdentityCreateFromOneTimeKey broadcast succeeded but the wallet info was \
                         not found in the manager; skipping local registration (the claim's \
                         recovery record is retained; heals on next sync)"
                    );
                    false
                }
            }
        };

        // The acknowledgement, and the ONLY thing that drops the record. It runs
        // after the identity is in the manager and its changeset has reached the
        // host persister, so a process death anywhere before this point leaves a
        // record a retry can resume — recovering the identity by its declared id
        // instead of returning the terminal `ShieldedInviteAlreadyClaimed`.
        //
        // A retained record costs one stale row that the next claim of this
        // invitation resolves; releasing it early costs the identity.
        if let Some(record) = recovery_record {
            if registered {
                super::shielded::operations::acknowledge_one_time_claim_registration(
                    coordinator.store(),
                    record,
                )
                .await;
            }
        }

        Ok(identity_id)
    }

    #[cfg(feature = "shielded")]
    async fn shielded_shield_plan_for_account(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
        let wallet_manager = self.wallet_manager.read().await;
        let wallet_info = wallet_manager
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let account = ChildIndex::new(payment_account)
            .ok()
            .and_then(|index| {
                wallet_info
                    .core_wallet
                    .platform_payment_managed_account_at_index(index)
            })
            .ok_or_else(|| {
                PlatformWalletError::AddressOperation(format!(
                    "no platform payment account at index {payment_account}"
                ))
            })?;

        // Candidate discovery must include both the transient derived pool and
        // persisted balances hydrated during wallet load. The latter can be
        // populated before the derived pool after an app relaunch. Sorting
        // happens in `plan_shield_inputs`, after conversion, because the
        // resulting PlatformAddress order is what the BTreeMap and network use
        // to identify input 0.
        let candidate_addresses = merge_platform_payment_candidate_addresses(
            account
                .addresses
                .addresses()
                .values()
                .filter_map(|address_info| {
                    PlatformP2PKHAddress::from_address(&address_info.address).ok()
                }),
            account.address_balances.keys().copied(),
        );
        let candidates = candidate_addresses
            .into_iter()
            .filter_map(|p2pkh| {
                let balance = account.address_credit_balance(&p2pkh);
                (balance > 0).then_some((PlatformAddress::P2pkh(p2pkh.to_bytes()), balance))
            })
            .collect();

        let platform_version = self.sdk.version();
        let state_transition_version = &platform_version.dpp.state_transitions;
        plan_shield_inputs(
            candidates,
            shield_fee_reserve_credits(platform_version)?,
            state_transition_version.address_funds.min_input_amount,
            usize::from(state_transition_version.max_address_inputs),
        )
    }

    /// Return a cached capacity snapshot for shielding from one Platform
    /// Payment account.
    ///
    /// This uses the exact planner later executed by
    /// [`shielded_shield_from_account`](Self::shielded_shield_from_account):
    /// Platform addresses are sorted lexicographically, the leading prefix
    /// through the first address able to retain the shared fee reserve is
    /// analyzed once, later addresses below the versioned minimum input amount
    /// are omitted, and the lexicographically earliest usable addresses are
    /// capped at the versioned maximum input count. The reported maximum is
    /// therefore executable under the wallet's deterministic ordering policy;
    /// it is not a balance-optimized subset. It performs no DAPI request,
    /// signing, proof construction, or broadcast. A normal no-capacity state is returned with
    /// `can_shield == false`; only missing wallet/account state or arithmetic
    /// overflow is an error.
    #[cfg(feature = "shielded")]
    pub async fn shielded_shield_preflight(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldPreflight, PlatformWalletError> {
        Ok(self
            .shielded_shield_plan_for_account(payment_account)
            .await?
            .preflight)
    }

    /// Shield credits from a Platform Payment account into the
    /// wallet's shielded pool, with the resulting note assigned
    /// to `shielded_account`'s default Orchard address.
    ///
    /// `payment_account` selects the source Platform Payment
    /// account (different concept from `shielded_account` — this
    /// is the BIP-44-style funding account on the transparent
    /// side, not the ZIP-32 Orchard account). Auto-selects input
    /// addresses from that account in lexicographic Platform-address
    /// order until the cumulative balance covers `amount` plus the
    /// versioned fee reserve ([`shield_fee_reserve_credits`]; the
    /// on-chain fee comes off input 0 via `DeductFromInput(0)`, so
    /// that much balance stays unclaimed on input 0 for the
    /// metered fee).
    ///
    /// The host supplies a `Signer<PlatformAddress>` — typically
    /// `&VTableSigner` from `KeychainSigner.handle` — which signs
    /// each input's pubkey-hash binding to the Orchard bundle.
    ///
    /// Returns `ShieldedNotBound` if no shielded sub-wallet is
    /// bound, `AddressOperation` if the platform-payment account
    /// at `payment_account` doesn't exist, or
    /// `PlatformShieldCapacityExceeded` if the selected Platform-address set
    /// can't cover `amount` plus the fee reserve.
    ///
    /// Succeeds once the shield's verified result reads every input address
    /// at or past the nonce the shield signed. The activity row stays pending
    /// until the shielded scan observes the note on-chain: the result proves
    /// the input addresses, not this shield or its note.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    pub async fn shielded_shield_from_account<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            None,
            amount,
            [0u8; 36], // empty memo
            signer,
            prover,
        )
        .await
    }

    /// Shield credits from a Platform Payment account into a THIRD-PARTY
    /// shielded pool: the resulting note is assigned to
    /// `recipient_raw_43` (a raw 43-byte Orchard payment address — the
    /// same shape [`shielded_transfer_to`](Self::shielded_transfer_to)
    /// takes) instead of the wallet's own default address. Input
    /// selection, fees, and error shapes are identical to
    /// [`shielded_shield_from_account`](Self::shielded_shield_from_account);
    /// the wallet still needs a bound shielded sub-wallet at
    /// `shielded_account` because the send is OVK-encrypted to (and its
    /// activity recorded under) that account — which is how the scan
    /// later recovers it as outgoing history.
    ///
    /// The recipient must actually be a third party: an address this
    /// account's own IVK recognizes (default or any diversified index)
    /// is rejected, because its note would be spendable here and the
    /// live `Sent`/`Out` row would diverge from the self-pay row a
    /// restore's scan derives. Self-shields go through
    /// [`shielded_shield_from_account`](Self::shielded_shield_from_account).
    ///
    /// `memo` is the 36-byte on-chain `DashMemo` encoding attached to
    /// the recipient's note (all-zero = no memo).
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
        })?;
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            Some(recipient),
            amount,
            memo,
            signer,
            prover,
        )
        .await
    }

    /// Shared body of the two shield entry points above; `recipient`
    /// `None` = the wallet's own default Orchard address.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    async fn shielded_shield_from_account_impl<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient: Option<grovedb_commitment_tree::PaymentAddress>,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<dpp::address_funds::PlatformAddress> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        // Preserve the boundary behavior for non-Swift hosts and avoid taking
        // the single-flight/account locks for a request that can never build.
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }

        // The admission is held until the shield has settled, as a shielded
        // transfer holds it.
        //
        // Single-flight: serialize shield-class ops on this wallet so
        // two concurrent calls can't fetch + build with the same
        // address nonce (the second would be rejected as a replay after
        // a ~30 s proof). Held across selection → build → broadcast.
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        // Planning and amount selection are shared with the cached preflight.
        // The helper drops the wallet-manager read lock before the expensive
        // proof path, while the single-flight guard keeps two shields from
        // planning and broadcasting against the same address nonce.
        let inputs = self
            .shielded_shield_plan_for_account(payment_account)
            .await?
            .select_inputs(amount)?;

        // Clone the account's viewing keys and release the slot before
        // the proof: `shield` runs a Halo 2 proof plus a broadcast, and
        // holding the read guard across it would block the bind path's
        // slot write for that whole window — which, because a bind holds
        // the coordinator's lifecycle mutex while waiting for it, would
        // stall wallet removal and Clear for every wallet on the network
        // (tokio's RwLock is write-preferring, so queued readers pile up
        // behind that write too).
        let keyset = {
            let guard = self.shielded_keys.read().await;
            let keys = guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?;
            keys.get(&shielded_account)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedKeyDerivation(format!(
                        "shielded account {shielded_account} not bound"
                    ))
                })?
                .clone()
        };
        super::shielded::operations::shield_to(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            shielded_account,
            recipient.as_ref(),
            inputs,
            amount,
            memo,
            signer,
            &prover,
        )
        .await
    }

    /// Stop retrying one selected identity debit while retaining its unknown
    /// outcome. Requires explicit acknowledgement that it may already have
    /// executed or may execute later; this does not cancel the signed payment.
    #[cfg(feature = "shielded")]
    pub async fn abandon_shielded_identity_debit(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> Result<(), PlatformWalletError> {
        let _shield_guard = self.shield_guard.lock().await;
        coordinator
            .abandon_identity_debit(
                self.wallet_id(),
                account_index,
                activity_id,
                acknowledge_possible_execution,
            )
            .await
    }

    /// Shield credits from one of this wallet's Platform identities straight into
    /// the wallet's shielded pool (`ShieldFromIdentity`, type 21). The note is
    /// assigned to `shielded_account`'s default Orchard address; `identity_id` must
    /// be an identity this wallet manages, and `signer` must hold its TRANSFER key
    /// (typically the same `Signer<IdentityPublicKey>` used for credit transfers).
    ///
    /// The identity is debited `amount` plus the metered fee plus the shielded
    /// compute fee. Returns the proven post-debit balance, which is also applied
    /// to the managed identity. Persistence of this local balance cache is
    /// best-effort after broadcast: a storage failure is logged and does not
    /// turn the payment into a retryable failure. Reloading after such a failure
    /// can show the prior cached balance until it is refreshed from Platform.
    /// A result proof that is not this identity's balance proof reports the
    /// spend as unconfirmed
    /// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]), as does any failure
    /// verdict the proven identity nonce cannot rule out (do not rebuild on it).
    /// The activity row stays pending until the shielded scan observes the note
    /// on-chain; the balance proof alone does not confirm it.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    pub async fn shielded_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        self.shielded_shield_from_identity_impl(
            coordinator,
            shielded_account,
            None,
            identity_id,
            amount,
            [0u8; 36],
            signer,
            prover,
        )
        .await
    }

    /// [`shielded_shield_from_identity`](Self::shielded_shield_from_identity) with
    /// the note paid to a THIRD-PARTY Orchard address (`recipient_raw_43`, same shape
    /// as [`shielded_transfer_to`](Self::shielded_transfer_to)) and an optional memo.
    /// An address this account's own IVK recognizes is rejected; self-shields use the
    /// entry point without a recipient.
    ///
    /// Admitted for its whole run: a handle to a wallet removed, or
    /// re-created under the same id, since it was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], before anything is
    /// read, signed or sent. The call takes the wallet generation's
    /// lifecycle gate and `coordinator`'s operation admission itself and
    /// holds them until it returns, and takes the wallet's shielded
    /// configuration lock for its binding check, so a caller must hold none
    /// of them: a removal or a Clear queued in between would deadlock it.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_identity_to_recipient<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        let recipient = Option::<grovedb_commitment_tree::PaymentAddress>::from(
            grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(recipient_raw_43),
        )
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
        })?;
        self.shielded_shield_from_identity_impl(
            coordinator,
            shielded_account,
            Some(recipient),
            identity_id,
            amount,
            memo,
            signer,
            prover,
        )
        .await
    }

    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    async fn shielded_shield_from_identity_impl<S, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        shielded_account: u32,
        recipient: Option<grovedb_commitment_tree::PaymentAddress>,
        identity_id: &Identifier,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
        P: dpp::shielded::builder::OrchardProver,
    {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }

        // The admission is held until the shield has settled, the local
        // balance included, as a shielded transfer holds it: the identity read
        // below, the debit and its activity and recovery rows are one wallet's.
        //
        // Single-flight with the address-funded shields: the identity nonce is
        // fetched inside the operation, and two concurrent builds would race it.
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;

        let identity = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            info.identity_manager
                .identity(identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };

        let keyset = {
            let guard = self.shielded_keys.read().await;
            let keys = guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?;
            keys.get(&shielded_account)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedKeyDerivation(format!(
                        "shielded account {shielded_account} not bound"
                    ))
                })?
                .clone()
        };
        let (mut new_balance, metadata) = super::shielded::operations::shield_from_identity_to(
            &self.sdk,
            coordinator.store(),
            Some(&self.persister),
            self.wallet_id,
            &keyset,
            shielded_account,
            recipient.as_ref(),
            &identity,
            amount,
            memo,
            signer,
            &prover,
        )
        .await?;

        // The operation only received a clone of the identity, so the managed
        // identity still carries the pre-debit balance. Apply the proven
        // post-debit balance and persist the snapshot (the pattern
        // `transfer_credits_to_addresses_with_external_signer` follows).
        {
            let mut wm = self.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
            if let Some(managed) = managed {
                new_balance = managed.persist_confirmed_balance(
                    new_balance,
                    BlockTime::from(metadata),
                    &self.persister,
                );
            }
        }

        Ok(new_balance)
    }
}

impl PlatformWallet {
    // TODO: What these methods for? can we remove? Don't deelete this todo
    // / Queue a changeset for later persistence.
    /// Queue a changeset for later persistence.
    pub fn queue_persist(&self, changeset: PlatformWalletChangeSet) {
        if let Err(e) = self.persister.store(changeset) {
            tracing::error!(
                error = %e,
                wallet_id = %hex::encode(self.wallet_id),
                "Failed to queue changeset for persistence"
            );
        }
    }

    /// Flush all queued changesets to the storage backend.
    pub fn flush_persist(&self) -> Result<(), PersistenceError> {
        self.persister.flush()
    }

    /// Load persisted state for this wallet.
    pub fn load_persisted(&self) -> Result<ClientStartState, PersistenceError> {
        self.persister.load()
    }

    /// Apply a [`PlatformWalletChangeSet`] to this wallet's in-memory
    /// state under the wallet manager write lock.
    pub async fn apply(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), crate::wallet::ApplyError> {
        let pa_sync_state = changeset.platform_addresses.as_ref().map(|pa| {
            (
                pa.sync_height,
                pa.sync_timestamp,
                pa.last_known_recent_block,
            )
        });
        let p2pqkh_addresses = changeset
            .platform_addresses
            .as_ref()
            .map(|pa| pa.p2pqkh_addresses.clone())
            .unwrap_or_default();

        {
            let mut wm = self.wallet_manager.write().await;
            // A wallet registered again under the id is another wallet to
            // this handle: its state is not this changeset's to write.
            if !self.platform.is_registered(&wm) {
                return Err(crate::wallet::ApplyError::WalletNotFound(self.wallet_id));
            }
            let (wallet, info) = wm
                .get_wallet_mut_and_info_mut(&self.wallet_id)
                .ok_or(crate::wallet::ApplyError::WalletNotFound(self.wallet_id))?;
            info.apply_changeset(wallet, changeset)?;
        }

        // Before the cursor: a wallet resumed from a replayed cursor must already hold the
        // addresses it is to keep watching.
        self.platform.apply_p2pqkh_entries(&p2pqkh_addresses);
        if let Some((height, timestamp, recent_block)) = pa_sync_state {
            self.platform
                .apply_sync_state(height, timestamp, recent_block)
                .await;
        }
        Ok(())
    }

    /// Load persisted state from the persister and apply it to the in-memory wallet. Convenience
    /// wrapper for `apply(load_persisted()?)`.
    ///
    /// **Idempotent** — safe to call multiple times. The apply path
    /// uses monotonic / OR merges on every field it touches
    /// (`highest_used` is MAX-merged, `utxos_instant_locked` is
    /// set-union), so re-applying the same persisted state is a no-op.
    ///
    /// This is the recommended entry point for startup hydration
    /// *after* late-registered accounts (e.g. DashPay contact
    /// accounts that `bootstrap_dashpay_contact_accounts` adds) have
    /// landed. The initial load_and_apply called during
    /// `PlatformWallet` construction only hydrates state for
    /// accounts that exist at that point; a second call after
    /// account bootstrap picks up the rest without regressing
    /// anything.
    ///
    /// Inherits [`load_persisted`](Self::load_persisted)'s inline read with no
    /// offload. A host that wants one must wrap this call itself.
    ///
    /// # Platform address state
    ///
    /// The platform address part is not merged: the stored state replaces what the wallet holds.
    /// Each stored `P2pkh` balance is written as it is stored and the sync cursor becomes the
    /// stored one, without comparing heights. The store is read under the lock the state is loaded
    /// under, so no balance sync can store a newer state between the read and the load. A store
    /// that is itself older than the wallet (a write that failed, or one not yet flushed) is loaded
    /// as it is, and can move a balance or the cursor back until the next sync.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::PlatformAddressStateBusy`] (boxed) when the wallet's platform address
    /// state is in use, by a balance sync pass for instance. This call does not wait for a pass,
    /// which can take as long as its network requests do: nothing is loaded, and the caller loads
    /// again later. `PlatformWalletError::is_retryable` is `true` for it.
    pub async fn load_and_apply_persisted(
        &self,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let provider = self
            .platform
            .try_lock_for_reload()
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
        let ClientStartState {
            mut platform_addresses,
            wallets: _,
            #[cfg(feature = "shielded")]
                shielded: _,
            retained_private_contact_scan_states: _,
        } = self.load_persisted()?;

        if let Some(persisted) = platform_addresses.remove(&self.wallet_id) {
            self.platform
                .take_persisted(provider, persisted)
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
        }

        Ok(())
    }
}

impl Clone for PlatformWallet {
    fn clone(&self) -> Self {
        Self {
            wallet_id: self.wallet_id,
            sdk: self.sdk.clone(),
            wallet_manager: self.wallet_manager.clone(),
            core: self.core.clone(),
            identity: self.identity.clone(),
            platform: self.platform.clone(),
            asset_locks: self.asset_locks.clone(),
            persister: self.persister.clone(),
            generation: self.generation.clone(),
            #[cfg(feature = "shielded")]
            shielded_keys: self.shielded_keys.clone(),
            #[cfg(feature = "shielded")]
            shield_guard: self.shield_guard.clone(),
            #[cfg(feature = "shielded")]
            shield_turn: self.shield_turn.clone(),
            #[cfg(feature = "shielded")]
            shielded_config_lock: self.shielded_config_lock.clone(),
            #[cfg(feature = "shielded")]
            prepared_tip_accounts: self.prepared_tip_accounts.clone(),
            #[cfg(feature = "shielded")]
            tip_send_in_progress: self.tip_send_in_progress.clone(),
            #[cfg(feature = "shielded")]
            shielded_detached: self.shielded_detached.clone(),
            #[cfg(feature = "shielded")]
            shielded_binding: self.shielded_binding.clone(),
            #[cfg(feature = "shielded")]
            private_payment_restores: self.private_payment_restores.clone(),
            #[cfg(feature = "shielded")]
            key_exchange_send_turn: self.key_exchange_send_turn.clone(),
            #[cfg(feature = "shielded")]
            key_exchange_settled_at_height: self.key_exchange_settled_at_height.clone(),
            #[cfg(all(test, feature = "shielded"))]
            fail_shield_from_asset_lock_proof: self.fail_shield_from_asset_lock_proof.clone(),
        }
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
    /// A removed or replaced wallet publishes nothing, and wallet removal waits for a write in
    /// flight. So does a Clear of the coordinator the identity's shielded account was prepared on,
    /// when the write sets a shielded address. A caller must hold neither the wallet generation's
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
        let dashpay = self.identity.dashpay();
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
            .field("wallet_id", &hex::encode(self.wallet_id))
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

    /// Fallible form of [`wallet`](Self::wallet): `None` when the wallet was removed from the
    /// manager after this guard's `PlatformWallet` handle was resolved. Paths reachable from the
    /// FFI while the host concurrently deletes the wallet must use this — the panicking accessor
    /// would abort at the non-unwinding C boundary.
    pub fn try_wallet(&self) -> Option<&Wallet> {
        self.guard.get_wallet(&self.wallet_id)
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
fn associated_payment_commitments(
    redrive: &PendingRedrive,
    dashpay_id: Identifier,
) -> Result<Vec<PrivatePaymentEntry>, PlatformWalletError> {
    let corrupted = |reason: String| PlatformWalletError::ShieldedRecoveryCorrupted {
        account_index: None,
        reason,
    };
    let transition = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
        Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => transition,
        Ok(_) => {
            return Err(corrupted(
                "a saved private contact request payment's transition is not a private \
                 document create"
                    .to_string(),
            ))
        }
        Err(error) => {
            return Err(corrupted(format!(
                "a saved private contact request payment's transition does not decode: {error}"
            )))
        }
    };
    if transition.data_contract_id() != dashpay_id
        || transition.document_type_name() != PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
    {
        return Err(corrupted(format!(
            "a saved private contact request payment appends to {} {}, not DashPay's \
             {PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME}",
            transition.data_contract_id(),
            transition.document_type_name()
        )));
    }
    if transition.entries().is_empty() {
        return Err(corrupted(
            "a saved private contact request payment carries no entry".to_string(),
        ));
    }
    transition
        .entries()
        .iter()
        .map(|entry| {
            let commitment = entry
                .as_slice()
                .get(..32)
                .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
                .ok_or_else(|| {
                    corrupted(
                        "a saved private contact request payment's entry is shorter than its \
                         commitment"
                            .to_string(),
                    )
                })?;
            Ok(PrivatePaymentEntry {
                commitment,
                entry_hash: Sha256::digest(entry.as_slice()).into(),
            })
        })
        .collect()
}

/// The handles a restoration of a wallet's private contact request payments
/// from the shielded store's journal runs on, owned, so one the store is
/// busy for runs on a task ([`PlatformWallet::restore_private_contact_payments`]).
#[cfg(feature = "shielded")]
struct PrivatePaymentRestore {
    coordinator: Arc<NetworkShieldedCoordinator>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: WalletPersister,
    generation: Arc<WalletGeneration>,
    restores: Arc<std::sync::Mutex<PrivatePaymentRestores>>,
    wallet_id: WalletId,
    network: dashcore::Network,
}

/// A deferred restoration, freeing its queue ([`PrivatePaymentRestore::finish_deferred`]) however
/// its task ends: run, panicked, or dropped with its runtime or by an abort, polled or not.
/// Otherwise a task that ended early would leave the queue taken, so no later bind would queue
/// another and the wallet would stay held until a configure or a restart.
#[cfg(feature = "shielded")]
struct DeferredFinish(PrivatePaymentRestore);

#[cfg(feature = "shielded")]
impl Drop for DeferredFinish {
    fn drop(&mut self) {
        self.0.finish_deferred();
    }
}

/// A wallet generation's restorations of its private contact request
/// payments ([`PlatformWallet::restore_private_payments_or_defer`]). Weak, so
/// a store dropped since is never taken for a new one at the same address.
#[cfg(feature = "shielded")]
#[derive(Default)]
struct PrivatePaymentRestores {
    restored_from: std::sync::Weak<RwLock<FileBackedShieldedStore>>,
    restorations: u64,
    queued_for: std::sync::Weak<RwLock<FileBackedShieldedStore>>,
    #[cfg(test)]
    queued: usize,
}

#[cfg(feature = "shielded")]
impl PrivatePaymentRestore {
    async fn restore_and_release(
        &self,
        wait: bool,
    ) -> Result<Option<Vec<(Identifier, Identifier)>>, PlatformWalletError> {
        let restored = self.restore(wait).await;
        match &restored {
            Ok(Some(_)) => {
                self.persister.note_private_payment_restore(None);
                let mut restores = self.restores_lock();
                restores.restored_from = Arc::downgrade(self.coordinator.store());
                restores.restorations += 1;
                self.persister.private_payments_restored();
            }
            Ok(None) if self.restored_from_this_store() => {}
            Ok(None) => self.raise_hold().await,
            Err(error) => {
                self.persister
                    .note_private_payment_restore(Some(error.to_string()));
                self.raise_hold().await;
            }
        }
        restored
    }

    async fn raise_hold(&self) {
        let restorations = self.restores_lock().restorations;
        self.persister
            .hold_until_private_payments_restored_while(|| {
                let restores = self.restores_lock();
                let overtaken = restores.restorations != restorations
                    && restores
                        .restored_from
                        .upgrade()
                        .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()));
                (!overtaken).then_some(restores)
            })
            .await;
    }

    fn settled_requests_durable(&self) -> bool {
        match self.persister.flush_durably() {
            Ok(()) => true,
            Err(reason) => {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    ?reason,
                    "the requests settling private payments are not known to be durable; \
                     their journal records stay for a later restoration"
                );
                false
            }
        }
    }

    fn restores_lock(&self) -> std::sync::MutexGuard<'_, PrivatePaymentRestores> {
        self.restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn restored_from_this_store(&self) -> bool {
        self.restores_lock()
            .restored_from
            .upgrade()
            .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()))
    }

    fn queue_deferred(&self) -> bool {
        let mut restores = self.restores_lock();
        if restores
            .queued_for
            .upgrade()
            .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()))
        {
            return false;
        }
        restores.queued_for = Arc::downgrade(self.coordinator.store());
        #[cfg(test)]
        {
            restores.queued += 1;
        }
        true
    }

    fn finish_deferred(&self) {
        let mut restores = self.restores_lock();
        if restores
            .queued_for
            .upgrade()
            .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()))
        {
            restores.queued_for = std::sync::Weak::new();
        }
    }

    async fn restore(
        &self,
        wait: bool,
    ) -> Result<Option<Vec<(Identifier, Identifier)>>, PlatformWalletError> {
        if self.coordinator.network() != self.network {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the shielded coordinator is for {:?}, this wallet for {:?}",
                self.coordinator.network(),
                self.network
            )));
        }
        let current = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.generation))
        };
        if !current {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id,
            )));
        }
        let dashpay_id = SystemDataContract::Dashpay.id();
        self.persister
            .note_read_back_once_durable(std::iter::empty());
        let (payments, journal_authoritative) = {
            let mut store = if wait {
                self.coordinator.store().write().await
            } else {
                match self.coordinator.store().try_write() {
                    Ok(store) => store,
                    Err(_) => return Ok(None),
                }
            };
            read_private_payment_journal(&mut *store, &self.persister, self.wallet_id, dashpay_id)?
        };
        let (restored, settled) = restore_journaled_private_payments(
            &self.wallet_manager,
            &self.generation,
            &self.persister,
            self.wallet_id,
            &payments,
            journal_authoritative,
        )
        .await?;
        let settled: Vec<[u8; 32]> = settled
            .into_iter()
            .filter(|commitment| !self.persister.read_back_awaiting_flush(commitment))
            .collect();
        if !settled.is_empty() && self.settled_requests_durable() {
            let store = if wait {
                Some(self.coordinator.store().write().await)
            } else {
                self.coordinator.store().try_write().ok()
            };
            if let Some(mut store) = store {
                let discharged: Vec<[u8; 32]> = settled
                    .into_iter()
                    .filter(|commitment| {
                        store
                            .discharge_private_payment(self.wallet_id, commitment)
                            .inspect_err(|error| {
                                tracing::warn!(
                                    wallet_id = %hex::encode(self.wallet_id),
                                    %error,
                                    "a settled private payment's journal record was not \
                                     discharged; the next restoration discharges it"
                                )
                            })
                            .is_ok()
                    })
                    .collect();
                drop(store);
                self.persister.note_discharged_private_entries(discharged);
            }
        }
        if !journal_authoritative {
            let opened = if wait {
                Some(self.coordinator.store().write().await)
            } else {
                self.coordinator.store().try_write().ok()
            }
            .map(|mut store| store.open_private_payment_journal(self.wallet_id));
            if let Some(Err(error)) = opened {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    %error,
                    "the private payment journal was not opened; the next restoration opens it"
                );
            }
        }
        Ok(Some(restored))
    }
}

#[cfg(feature = "shielded")]
fn read_private_payment_journal<S: ShieldedStore>(
    store: &mut S,
    persister: &WalletPersister,
    wallet_id: WalletId,
    dashpay_id: Identifier,
) -> Result<(Vec<JournaledPrivatePayment>, bool), PlatformWalletError>
where
    PlatformWalletError: From<S::Error>,
{
    discharge_read_back_private_payments(store, persister, wallet_id);
    let journal_authoritative = store.private_payment_journal_open(wallet_id)?;
    let mut records = store.private_payment_journal(wallet_id)?;
    let journaled: std::collections::BTreeSet<[u8; 32]> =
        records.iter().map(|record| record.commitment).collect();
    let accounted: std::collections::BTreeSet<[u8; 32]> =
        records.iter().map(|record| record.activity_id).collect();
    let corrupted =
        |account_index: u32, reason: &str| PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(account_index),
            reason: reason.to_string(),
        };
    let mut unjournaled = Vec::new();
    let saved_before_the_journal = if journal_authoritative {
        Vec::new()
    } else {
        store.pending_redrives_for_wallet(wallet_id)?
    };
    for (id, redrive) in saved_before_the_journal {
        if redrive.nullifiers.is_empty() || accounted.contains(&redrive.activity_id) {
            continue;
        }
        let transition = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => transition,
            Ok(_) => continue,
            Err(_) => {
                return Err(corrupted(
                    id.account_index,
                    "a saved spend's transition does not decode, and no private payment journal \
                     record shows it pays for no private contact request",
                ))
            }
        };
        if transition.data_contract_id() == dashpay_id
            && transition.document_type_name() == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
        {
            unjournaled.push((id, redrive));
        }
    }
    let associations: BTreeMap<[u8; 32], PrivateContactPayment> = if journal_authoritative {
        BTreeMap::new()
    } else {
        store
            .private_contact_redrives_for_wallet(wallet_id)?
            .into_iter()
            .map(|(redrive, payment)| (redrive.activity_id, payment))
            .collect()
    };
    let mut migrated = Vec::new();
    for (id, redrive) in unjournaled {
        let Some(payment) = associations.get(&redrive.activity_id) else {
            return Err(corrupted(
                id.account_index,
                "a private contact request payment saved before the journal kept them carries \
                 no request, so its pair cannot be restored",
            ));
        };
        for entry in associated_payment_commitments(&redrive, dashpay_id)? {
            if !journaled.contains(&entry.commitment) {
                migrated.push(PrivatePaymentRecord {
                    account_index: id.account_index,
                    activity_id: redrive.activity_id,
                    anchor: redrive.anchor,
                    anchor_height: redrive.anchor_height,
                    commitment: entry.commitment,
                    payment: *payment,
                    nullifiers: redrive.nullifiers.clone(),
                    entry_hash: Some(entry.entry_hash),
                    store_position: None,
                });
            }
        }
    }
    if !migrated.is_empty() {
        store.journal_private_payments(wallet_id, &migrated)?;
        records.extend(migrated);
    }
    Ok((
        records
            .into_iter()
            .map(|record| {
                (
                    Identifier::from(record.payment.sender),
                    Identifier::from(record.payment.recipient),
                    record.payment.account_reference,
                    record.commitment,
                    record.store_position,
                )
            })
            .collect(),
        journal_authoritative,
    ))
}

/// The `keyExchange` entries the saved transitions `redrives` carry, each with
/// the bucket its transition names; each record comes with the account whose
/// notes its spend consumes. A record that is not a private document create for
/// the key exchange contract's `keyExchange` type carries none. One whose
/// transition does not decode, or names a bucket past the 256 the type has, may
/// be an exchange nothing here can read: it fails the read
/// ([`PlatformWalletError::ShieldedRecoveryCorrupted`]) instead of being passed
/// over.
#[cfg(feature = "shielded")]
fn key_exchange_redrive_entries<'a>(
    redrives: impl IntoIterator<Item = (u32, &'a PendingRedrive)>,
) -> Result<Vec<(u8, Vec<u8>)>, PlatformWalletError> {
    let unreadable =
        |account_index: u32, reason: String| PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(account_index),
            reason,
        };
    let mut entries = Vec::new();
    for (account_index, redrive) in redrives {
        let transition = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => transition,
            Ok(_) => continue,
            Err(error) => {
                return Err(unreadable(
                    account_index,
                    format!(
                        "a saved, unconfirmed payment does not decode, and may be a key \
                         exchange: {error}"
                    ),
                ))
            }
        };
        if transition.data_contract_id() != key_exchange_contract::ID
            || transition.document_type_name() != KEY_EXCHANGE_DOCUMENT_TYPE_NAME
        {
            continue;
        }
        let bucket = u8::try_from(transition.bucket()).map_err(|_| {
            unreadable(
                account_index,
                format!(
                    "a saved, unconfirmed key exchange names bucket {}, which the type does \
                     not have",
                    transition.bucket()
                ),
            )
        })?;
        entries.extend(
            transition
                .entries()
                .iter()
                .map(|entry| (bucket, entry.to_vec())),
        );
    }
    Ok(entries)
}

#[cfg(feature = "shielded")]
fn private_contact_request_redrive_entries<'a>(
    redrives: impl IntoIterator<Item = &'a PendingRedrive>,
    dashpay_id: Identifier,
) -> Vec<BinaryData> {
    redrives
        .into_iter()
        .filter_map(|redrive| {
            match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
                Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition))
                    if transition.data_contract_id() == dashpay_id
                        && transition.document_type_name()
                            == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME =>
                {
                    Some(transition.entries().to_vec())
                }
                _ => None,
            }
        })
        .flatten()
        .collect()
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
mod profile_write_tests {
    use super::*;
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWalletManager;
    use dashcore::Network;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use simple_signer::signer::SimpleSigner;

    struct NoopEvents;
    impl EventHandler for NoopEvents {}
    impl PlatformEventHandler for NoopEvents {}

    async fn testnet_wallet(
        manager: &PlatformWalletManager<NoPlatformPersistence>,
    ) -> Arc<PlatformWallet> {
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[42; 64],
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap()
    }

    fn manager() -> PlatformWalletManager<NoPlatformPersistence> {
        PlatformWalletManager::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            Arc::new(NoPlatformPersistence),
            Arc::new(NoopEvents),
        )
    }

    #[cfg(not(feature = "shielded"))]
    #[tokio::test]
    async fn should_reject_shielded_profile_addresses_without_shielded_support() {
        let manager = manager();
        let wallet = testnet_wallet(&manager).await;
        let result = wallet
            .write_dashpay_profile(
                &Identifier::from([7; 32]),
                ProfileUpdate {
                    shielded_address: PaymentAddressUpdate::Set(vec![0; 43]),
                    ..Default::default()
                },
                &SimpleSigner::default(),
                false,
            )
            .await;
        assert!(matches!(
            result,
            Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("requires shielded support")
        ));
    }

    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_refuse_a_shielded_profile_address_before_shielded_is_bound() {
        let manager = manager();
        let wallet = testnet_wallet(&manager).await;
        let own = OrchardKeySet::from_seed(&[42; 64], Network::Testnet, 0)
            .unwrap()
            .default_address
            .to_raw_address_bytes();
        for create in [true, false] {
            let result = wallet
                .write_dashpay_profile(
                    &Identifier::from([7; 32]),
                    ProfileUpdate {
                        shielded_address: PaymentAddressUpdate::Set(own.to_vec()),
                        ..Default::default()
                    },
                    &SimpleSigner::default(),
                    create,
                )
                .await;
            assert!(
                matches!(result, Err(PlatformWalletError::ShieldedNotBound)),
                "{result:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_a_profile_write_from_a_removed_or_replaced_wallet() {
        async fn assert_profile_write_refused(wallet: &PlatformWallet) {
            for create in [true, false] {
                assert!(matches!(
                    wallet
                        .write_dashpay_profile(
                            &Identifier::default(),
                            ProfileUpdate::default(),
                            &SimpleSigner::default(),
                            create,
                        )
                        .await,
                    Err(PlatformWalletError::WalletNotFound(_))
                ));
            }
        }

        let manager = manager();
        let old = testnet_wallet(&manager).await;
        let id = old.wallet_id();
        manager.remove_wallet(&id).await.unwrap();
        assert_profile_write_refused(&old).await;

        let current = testnet_wallet(&manager).await;
        assert_eq!(current.wallet_id(), id);
        assert_profile_write_refused(&old).await;
    }
}

/// Parse the raw multi-output recipient list for
/// [`PlatformWallet::shielded_transfer_multi_to`].
///
/// Each entry pairs 43 raw Orchard payment-address bytes with an amount in
/// credits. Parsing is positional: a malformed entry reports its zero-based
/// output index so the caller can identify WHICH recipient must be corrected
/// (the C and JNI layers validate buffer lengths and amounts but defer Orchard
/// address decoding to here, so this error is their only signal).
#[cfg(feature = "shielded")]
fn parse_shielded_outputs(
    outputs: &[([u8; 43], u64)],
) -> Result<Vec<(grovedb_commitment_tree::PaymentAddress, u64)>, PlatformWalletError> {
    outputs
        .iter()
        .enumerate()
        .map(|(index, (raw, amount))| {
            Option::<grovedb_commitment_tree::PaymentAddress>::from(
                grovedb_commitment_tree::PaymentAddress::from_raw_address_bytes(raw),
            )
            .map(|addr| (addr, *amount))
            .ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "invalid Orchard payment address bytes at output index {index}"
                ))
            })
        })
        .collect()
}

#[cfg(all(test, feature = "shielded"))]
mod private_contact_request_redrive_tests {
    use super::*;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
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
        .expect("a type 29 transition")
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
            spend_context: None,
            anchor_height: None,
            identity_index: None,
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
        let dashpay_id = dashpay_contract().expect("bundled DashPay").id();
        let entry = |byte: u8| BinaryData::new(vec![byte; 589]);
        let serialized = |transition: StateTransition| {
            transition
                .serialize_to_bytes()
                .expect("the transition serializes")
        };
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

    /// Only the entries of type 29 transitions to the key exchange contract's
    /// `keyExchange` type are read, each with the bucket its transition names:
    /// not another contract's and not another type's. A version 0 transition
    /// names bucket 0. A saved transition that does not decode may be an
    /// exchange nothing can read, so it fails the read, with the account its
    /// spend is from, instead of being passed over.
    #[test]
    fn should_read_key_exchanges_with_their_buckets_from_unconfirmed_spends() {
        let entry = |byte: u8| BinaryData::new(vec![byte; 5_120]);
        let serialized = |transition: StateTransition| {
            transition
                .serialize_to_bytes()
                .expect("the transition serializes")
        };
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        let in_bucket = |contract: Identifier, bucket: u16, entries: Vec<BinaryData>| {
            PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_in_bucket(
                contract,
                KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
                bucket,
                entries,
                vec![action.clone(), action.clone()],
                0,
                [7; 32],
                vec![8; 64],
                [9; 64],
                PlatformVersion::latest(),
            )
            .expect("a version 1 type 29 transition")
        };
        let redrives = [
            redrive(serialized(in_bucket(
                key_exchange_contract::ID,
                0x6C,
                vec![entry(1)],
            ))),
            redrive(serialized(in_bucket(
                Identifier::new([4; 32]),
                0x6C,
                vec![entry(2)],
            ))),
            redrive(serialized(private_document_create(
                key_exchange_contract::ID,
                "privateNote",
                vec![entry(3)],
            ))),
            redrive(serialized(private_document_create(
                key_exchange_contract::ID,
                KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                vec![entry(4)],
            ))),
            redrive(serialized(in_bucket(
                key_exchange_contract::ID,
                0xFF,
                vec![entry(5)],
            ))),
        ];
        let saved = |redrives: &'_ [PendingRedrive]| {
            key_exchange_redrive_entries(redrives.iter().map(|redrive| (3, redrive)))
        };
        assert_eq!(
            saved(&redrives).expect("every record reads"),
            vec![
                (0x6C, vec![1; 5_120]),
                (0, vec![4; 5_120]),
                (0xFF, vec![5; 5_120])
            ]
        );
        assert_eq!(saved(&[]).expect("no record"), Vec::<(u8, Vec<u8>)>::new());

        // One record does not decode: nothing is read out, and nothing is sent
        let mut damaged = redrives.to_vec();
        damaged.insert(1, redrive(vec![0xFF; 16]));
        let refused = saved(&damaged).expect_err("a record that may be an exchange is unread");
        assert!(
            matches!(
                refused,
                PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: Some(3),
                    ..
                }
            ),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(!refused.is_retryable());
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
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains("network mismatch")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn mainnet_address_into_devnet_wallet_is_rejected() {
        let addr = recipient(dashcore::Network::Mainnet);
        let err = check_recipient_hrp(&addr, dashcore::Network::Devnet).unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains("network mismatch")),
            "unexpected error: {err:?}"
        );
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
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains("not a platform address")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn missing_separator_errors_without_panic() {
        let err = check_recipient_hrp("nodelimiterhere", dashcore::Network::Testnet).unwrap_err();
        // bech32::decode emits "parsing failed" for strings without the separator
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m)
                if m.contains("invalid platform address")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn empty_recipient_errors_without_panic() {
        let err = check_recipient_hrp("", dashcore::Network::Testnet).unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m)
                if m.contains("invalid platform address")),
            "unexpected error: {err:?}"
        );
    }
}

#[cfg(all(test, feature = "shielded"))]
mod parse_shielded_outputs_tests {
    use super::*;
    use grovedb_commitment_tree::{FullViewingKey, Scope, SpendingKey};

    fn valid_raw_address(seed_byte: u8) -> [u8; 43] {
        let sk = SpendingKey::from_bytes([seed_byte; 32]).expect("valid spending key bytes");
        let fvk = FullViewingKey::from(&sk);
        fvk.address_at(0u32, Scope::External).to_raw_address_bytes()
    }

    fn malformed_raw_address() -> [u8; 43] {
        // 0xFF * 32 is not a valid Pallas point encoding, so pk_d fails to
        // decode and `from_raw_address_bytes` returns none.
        [0xFF; 43]
    }

    #[test]
    fn valid_outputs_parse_and_keep_amounts_in_order() {
        let outputs = [
            (valid_raw_address(42), 1_000u64),
            (valid_raw_address(7), 2_000u64),
        ];
        let parsed = parse_shielded_outputs(&outputs).expect("both addresses are valid");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].1, 1_000);
        assert_eq!(parsed[1].1, 2_000);
        assert_eq!(parsed[0].0.to_raw_address_bytes(), outputs[0].0);
        assert_eq!(parsed[1].0.to_raw_address_bytes(), outputs[1].0);
    }

    #[test]
    fn malformed_non_first_recipient_reports_its_output_index() {
        let outputs = [
            (valid_raw_address(42), 1_000u64),
            (malformed_raw_address(), 2_000u64),
        ];
        let err = parse_shielded_outputs(&outputs).unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m)
                if m.contains("invalid Orchard payment address bytes at output index 1")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn malformed_first_recipient_reports_index_zero() {
        let outputs = [
            (malformed_raw_address(), 2_000u64),
            (valid_raw_address(42), 1_000u64),
        ];
        let err = parse_shielded_outputs(&outputs).unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::ShieldedBuildError(m)
                if m.contains("at output index 0")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn empty_output_list_parses_to_empty() {
        // Emptiness is rejected downstream (the builder requires at least one
        // recipient); parsing itself is total on the empty list.
        let parsed = parse_shielded_outputs(&[]).expect("empty list parses");
        assert!(parsed.is_empty());
    }
}

#[cfg(all(test, feature = "shielded"))]
mod shield_input_selection_tests;
