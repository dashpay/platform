//! The main PlatformWallet struct combining core, identity (+DashPay), and platform sub-wallets.

use crate::write_evidence::{WriteEvidence, WriteStep, Written};
use crate::WalletResult;
mod account_address_registration;
mod account_address_top_up;
pub use account_address_top_up::BegunAddressTopUp;
mod address_spend;
pub(in crate::wallet) use address_spend::BegunAddressSpend;
#[cfg(feature = "shielded")]
mod binding;
#[cfg(feature = "shielded")]
mod funding;
mod identity_asset_lock;
mod identity_credit_spend;
mod identity_credit_transfer;
mod identity_registration;
pub(crate) mod identity_withdrawal;
#[cfg(feature = "shielded")]
mod private_contact_requests_v2;
#[cfg(feature = "shielded")]
mod private_payments;
#[cfg(feature = "shielded")]
mod recorded_shield;
mod recorded_spend;
#[cfg(all(test, feature = "shielded"))]
pub(crate) use private_contact_requests_v2::adopted_if_read;
#[cfg(feature = "shielded")]
use private_contact_requests_v2::RunningContactRequests;
#[cfg(all(test, feature = "shielded"))]
pub(crate) use private_contact_requests_v2::{ContactRequestSources, ContactRequestToSend};
mod resync;
#[cfg(feature = "shielded")]
mod shield_from_addresses;
#[cfg(feature = "shielded")]
pub use shield_from_addresses::BegunAddressShield;
#[cfg(feature = "shielded")]
mod shield_from_identity;
#[cfg(feature = "shielded")]
mod shield_from_p2pqkh;
#[cfg(feature = "shielded")]
mod shielded_binds;
#[cfg(feature = "shielded")]
pub use shielded_binds::RunningShieldedBind;
#[cfg(feature = "shielded")]
pub(crate) use shielded_binds::ShieldedBinds;
#[cfg(feature = "shielded")]
mod spending;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Weak};

use dashcore::{OutPoint, Txid};
use dpp::prelude::CoreBlockHeight;
use key_wallet::account::AccountType;
#[cfg(feature = "shielded")]
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
#[cfg(feature = "shielded")]
use key_wallet::PlatformP2PKHAddress;
use key_wallet_manager::WalletManager;

use super::ledger::WalletLedger;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::asset_lock::manager::AssetLockManager;
use super::asset_lock::sync::locate::{BlockHeaderSource, DapiSpvLocator};
use super::asset_lock::tracked::TrackedAssetLock;
use super::core::{CoreWallet, WalletBalance, WalletGeneration};
#[cfg(feature = "shielded")]
use super::identity::network::ConfiguredBatchStore;
use super::identity::network::{
    identity_create_size_for_inputs, identity_funding_counted_archive_for_inputs,
    identity_funding_fee_for_inputs, identity_funding_fee_for_selection,
    refuse_keys_the_network_refuses_now, stored_input_key_refusal, top_up_fee_for_selection,
    top_up_intent_key, top_up_size_for_inputs, ConfirmedTopUp, IdentityFundingInputs,
    NoStoredKeyAddressSigner, PendingBatch, PendingBatchRecoveryError, PendingBatchStore,
    StoreBatchNonces, TopUpScope,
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
use super::platform_addresses::DEFAULT_P2PQKH_KEY_TYPE;
#[cfg(feature = "shielded")]
use super::shielded::note_selection::ensure_positive_amount;
#[cfg(feature = "shielded")]
use super::shielded::operations::{
    shield_fee_reserve_credits, shield_fee_reserve_for_inputs, shield_size_budget_for_inputs,
};
use crate::broadcaster::SpvBroadcaster;
#[cfg(test)]
use crate::changeset::CommitQueue;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, WalletCommits,
};
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::outbox::admission::{Admission, Arrival};
use crate::outbox::crash_point::Stage;
use crate::outbox::record::Gate;
use crate::outbox::resolve::OutcomeSource;
use crate::outbox::Outbox;
#[cfg(feature = "shielded")]
use crate::validated_shielded_address;
#[cfg(feature = "shielded")]
use crate::write_evidence::WaitResult;
#[cfg(feature = "shielded")]
use crate::BlockTime;
use crate::{DashPayProfile, PaymentAddressUpdate, ProfileUpdate};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
#[cfg(feature = "shielded")]
use dpp::identity::KeyType;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
#[cfg(feature = "shielded")]
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
#[cfg(feature = "shielded")]
use dpp::state_transition::validate_state_transition_size;
#[cfg(feature = "shielded")]
use dpp::version::PlatformVersion;
#[cfg(feature = "shielded")]
use {
    super::identity::network::{
        adopted_public_request_evidence, dashpay_contract, restore_journaled_private_payments,
        seed_verified_key_ids, JournaledPrivatePayment, KeyExchangeRequestClaim,
        KeyExchangeRequestVerdict, KeyExchangeSource, KeyExchangeToSend, KeyExchangeWriteSource,
        PrivateContactRequestV2Source, ReplyOutcome, RequestAskedFor, RequestEvidence,
        RequestPlace, SavedKeyExchangeRequest, SentRequestsRead, POST_SEND_READ_BACK_ATTEMPTS,
        POST_SEND_READ_BACK_RETRY_DELAY,
    },
    super::shielded::operations::{
        discharge_read_back_private_payments, private_document_create_from_pool_waited,
        token_pool_spend, token_purchase_from_pool_dispatched, PrivateDocumentAppend,
        PrivateDocumentPurpose, ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome,
        TokenPoolSpendTarget,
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
        AccountViewingKeys, FileBackedShieldedStore, NetworkShieldedCoordinator, OrchardKeySet,
        ShieldedBalanceSource, ShieldedLocalBalanceState, ShieldedStore,
    },
    crate::util::now_ms,
    crate::wallet::identity::StoredKeyExchange,
    crate::{
        AcceptedContactRequest, AskedContactRequest, AutoAcceptProofSource, ContactCryptoProvider,
        ContactRequest, ContactRequestIntent, ContactRequestOutcome, EstablishedContact,
        KeyExchangeRequestIntent, KeyExchangeRequestOutcome, KeyExchangeSendOutcome,
        KeyExchangeWriterCryptoProvider, NewPrivateDocumentEntry, PaymentStarted,
        PrivateDocumentEntryCreated, ShieldedAddressChoice,
    },
    dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
    dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
    dash_sdk::platform::key_exchange::{KeyExchangeProvedAt, KEY_EXCHANGE_DOCUMENT_TYPE_NAME},
    dpp::address_funds::OrchardAddress,
    dpp::balances::credits::TokenAmount,
    dpp::data_contract::accessors::v0::DataContractV0Getters,
    dpp::data_contract::TokenContractPosition,
    dpp::data_contracts::SystemDataContract,
    dpp::platform_value::BinaryData,
    dpp::serialization::PlatformDeserializableTrusted,
    dpp::shielded::builder::OrchardProver,
    dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::{
        PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0, PrivateDocumentEntriesTargetRef,
    },
    dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget,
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
    /// Balance retained on input 0 including archive fees for the selected inputs.
    pub fee_reserve_credits: Credits,
    /// Maximum claim accepted by the wallet's deterministic selector:
    /// `usable_balance_credits - fee_reserve_credits`, floored at zero.
    pub max_shieldable_credits: Credits,
    /// Human-readable explanation when [`can_shield`](Self::can_shield) is
    /// false. Capacity exhaustion is a normal result, not a structural error.
    pub reason: Option<String>,
}

/// Which addresses of a payment account a shield chooses its inputs among.
#[cfg(feature = "shielded")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShieldInputKinds {
    /// The `P2pkh` addresses alone: what a shield signed by a host signer spends.
    P2pkhOnly,
    /// The `P2pkh` addresses and the `P2pqkh` ones the wallet holds with proven credits:
    /// what a shield that also signs with keys derived from the wallet's seed spends.
    WithHeldP2pqkh,
}

/// The bytes a shield is budgeted at, which grow by a fixed amount per input of a kind while
/// the input count fits one byte. Only measured when a post-quantum address is a candidate:
/// `P2pkh` inputs reach the input cap long before the largest transition a node takes.
#[cfg(feature = "shielded")]
struct ShieldSizeBudget {
    without_inputs: u64,
    per_p2pkh: u64,
    /// By the key type the wallet derived the address with.
    per_p2pqkh: Vec<(KeyType, u64)>,
    key_types: BTreeMap<PlatformAddress, KeyType>,
}

#[cfg(feature = "shielded")]
impl ShieldSizeBudget {
    /// `key_types` holds the key type of each `P2pqkh` candidate; one it does not name counts
    /// with the type the wallet derives by default.
    fn measure(key_types: &BTreeMap<PlatformAddress, KeyType>) -> WalletResult<Self> {
        let without_inputs = shield_size_budget_for_inputs([])?;
        let per =
            |address, key_type| -> WalletResult<u64> {
                Ok(shield_size_budget_for_inputs([(address, key_type)])?
                    .saturating_sub(without_inputs))
            };
        let mut per_p2pqkh = Vec::new();
        for key_type in key_types.values().copied().chain([DEFAULT_P2PQKH_KEY_TYPE]) {
            if per_p2pqkh.iter().all(|(measured, _)| *measured != key_type) {
                let size = per(PlatformAddress::P2pqkh([0; 32]), key_type)?;
                per_p2pqkh.push((key_type, size));
            }
        }
        Ok(Self {
            without_inputs,
            per_p2pkh: per(PlatformAddress::P2pkh([0; 20]), DEFAULT_P2PQKH_KEY_TYPE)?,
            per_p2pqkh,
            key_types: key_types.clone(),
        })
    }

    fn of(&self, address: &PlatformAddress) -> u64 {
        if !matches!(address, PlatformAddress::P2pqkh(_)) {
            return self.per_p2pkh;
        }
        let key_type = self
            .key_types
            .get(address)
            .copied()
            .unwrap_or(DEFAULT_P2PQKH_KEY_TYPE);
        self.per_p2pqkh
            .iter()
            .find(|(measured, _)| *measured == key_type)
            .map_or(u64::MAX, |(_, size)| *size)
    }
}

#[cfg(feature = "shielded")]
#[derive(Debug, Clone)]
struct ShieldedShieldInputPlan {
    preflight: ShieldedShieldPreflight,
    /// The protocol version the reserve was worked out at, which the shield is built at.
    platform_version: &'static PlatformVersion,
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

/// The plan over candidates whose `P2pqkh` addresses are of the default key type.
#[cfg(all(test, feature = "shielded"))]
fn plan_shield_inputs(
    candidates: Vec<(PlatformAddress, Credits)>,
    platform_version: &'static PlatformVersion,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    plan_shield_inputs_of_key_types(candidates, &BTreeMap::new(), platform_version)
}

/// [`plan_shield_inputs`] where `p2pqkh_key_types` names the key type of `P2pqkh` candidates,
/// which decides how many of them one transition holds.
#[cfg(feature = "shielded")]
fn plan_shield_inputs_of_key_types(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &'static PlatformVersion,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    candidates.sort_by_key(|(address, _)| *address);
    let limits = &platform_version.dpp.state_transitions;
    let min_input_amount = limits.address_funds.min_input_amount;
    let max_address_inputs = usize::from(limits.max_address_inputs);
    let account_balance_credits =
        checked_credit_sum(candidates.iter().map(|(_, balance)| balance))?;
    let single_reserve = shield_fee_reserve_credits(platform_version)?;
    // Legacy archive pricing is linear. With the input cap, both collection
    // counts stay one byte, so each input adds its single-input quote less
    // the common bundle. Measure each witness shape only once.
    let bundle = shield_fee_reserve_for_inputs([], platform_version)?;
    // A post-quantum witness is kilobytes: a few of them reach the largest transition a node
    // takes before the input cap does.
    let size_budget = candidates
        .iter()
        .any(|(address, _)| matches!(address, PlatformAddress::P2pqkh(_)))
        .then(|| ShieldSizeBudget::measure(p2pqkh_key_types))
        .transpose()?;
    let size_with = |size: u64, address: &PlatformAddress| {
        size_budget
            .as_ref()
            .map_or(0, |budget| size.saturating_add(budget.of(address)))
    };
    let fits = |size: u64| validate_state_transition_size(size, platform_version).is_ok();
    let size_without_inputs = size_budget
        .as_ref()
        .map_or(0, |budget| budget.without_inputs);
    let mut size = size_without_inputs;
    let mut pq_single = None;
    let mut fee_reserve = single_reserve;
    let mut usable_candidates = Vec::new();
    for (address, balance) in candidates {
        if usable_candidates.len() == max_address_inputs {
            break;
        }
        if !usable_candidates.is_empty() && balance < min_input_amount {
            continue;
        }
        let size_alone = size_with(size_without_inputs, &address);
        if !fits(size_alone) {
            continue;
        }
        let single = match (address, pq_single) {
            (PlatformAddress::P2pkh(_), _) => single_reserve,
            (PlatformAddress::P2pqkh(_), Some(quote)) => quote,
            _ => {
                let quote = shield_fee_reserve_for_inputs([address], platform_version)?;
                if matches!(address, PlatformAddress::P2pqkh(_)) {
                    pq_single = Some(quote);
                }
                quote
            }
        };
        if usable_candidates.is_empty() {
            // The fee is added to the first claim before structure validation.
            fee_reserve = single;
            if balance > fee_reserve {
                usable_candidates.push((address, balance));
                size = size_alone;
            }
            continue;
        }
        let size_joined = size_with(size, &address);
        let reserve = single
            .checked_sub(bundle)
            .and_then(|extra| fee_reserve.checked_add(extra))
            .ok_or(PlatformWalletError::InputSumOverflow)?;
        // An extra witness must pay for itself and the fee payer must
        // still have a positive claim after reserving the entire fee.
        if balance > reserve.saturating_sub(fee_reserve)
            && usable_candidates[0].1 > reserve
            && fits(size_joined)
        {
            usable_candidates.push((address, balance));
            fee_reserve = reserve;
            size = size_joined;
        } else if usable_candidates[0].1 <= reserve {
            // A barely viable first address must not hide a larger payer.
            let current = checked_credit_sum(usable_candidates.iter().map(|(_, b)| b))?;
            if balance.saturating_sub(single) > current.saturating_sub(fee_reserve) {
                usable_candidates.clear();
                usable_candidates.push((address, balance));
                fee_reserve = single;
                size = size_alone;
            }
        }
    }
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
        platform_version,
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
    /// The wallet's own records of each asset lock transaction the load replayed. The store may not
    /// have them, and the wallet drops them with a ChainLock or a sweep.
    pub(crate) replayed_lock_spends: BTreeMap<Txid, Vec<TransactionRecord>>,
    /// DPNS name states with sale price (username marketplace), one per
    /// wallet identity and domain document.
    pub dpns_name_states:
        BTreeMap<crate::changeset::DpnsNameStateKey, crate::changeset::DpnsNameStateEntry>,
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
            replayed_lock_spends: Default::default(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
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
/// `PlatformWallet` is cheaply cloneable (a few atomic increments). A clone is a
/// **shared handle** to the same mutable state — not an independent copy. All
/// clones see the same UTXOs, balances, and identities through the shared
/// `WalletManager` lock.
pub struct PlatformWallet {
    session: Arc<WalletSession>,
}

/// A wallet reached from a part of its own session, which must not keep the session alive.
#[derive(Clone, Default)]
pub(crate) struct WeakPlatformWallet {
    session: Weak<WalletSession>,
}

impl WeakPlatformWallet {
    pub(crate) fn upgrade(&self) -> Option<PlatformWallet> {
        let session = self.session.upgrade()?;
        Some(PlatformWallet { session })
    }
}

#[cfg(test)]
impl PlatformWallet {
    /// This wallet with `identity` as its identity wallet, for a test of identity operations: the
    /// same state, reached through other parts. Its Platform address part still has the asset-lock
    /// manager of this wallet, not the one of `identity`.
    pub(crate) fn with_identity_wallet(&self, identity: IdentityWallet<SpvBroadcaster>) -> Self {
        Self {
            session: Arc::new_cyclic(|session| WalletSession {
                identity,
                platform: self.session.platform.clone().owned_by(WeakPlatformWallet {
                    session: Weak::clone(session),
                }),
                #[cfg(feature = "shielded")]
                shielded: ShieldedSession::default(),
            }),
        }
    }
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
    #[cfg(test)]
    pub(crate) fail_proof: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) keys: Arc<RwLock<Option<BTreeMap<u32, super::shielded::AccountViewingKeys>>>>,
    pub(crate) funding: tokio::sync::Mutex<()>,
    pub(crate) config: tokio::sync::Mutex<()>,
    binds: Arc<ShieldedBinds>,
    pub(crate) prepared_tips: std::sync::Mutex<BTreeMap<Identifier, PreparedTipAccount>>,
    pub(crate) tip_send: Arc<tokio::sync::Mutex<()>>,
    /// The shielded transfer this wallet is sending now (`shielded::transfer_hold`).
    pub(crate) transfer_in_flight: super::shielded::transfer_hold::TransferInFlight,
    pub(crate) proposals: super::shielded::proposals::ShieldedProposals,
    /// A handle outliving removal must never register the wallet again.
    detached: std::sync::atomic::AtomicBool,
    binding: std::sync::Mutex<std::sync::Weak<NetworkShieldedCoordinator>>,
    /// The store the wallet's manager configured, shared with the manager and its other wallets.
    configured_batch_store: Arc<ConfiguredBatchStore>,
    restores: Arc<std::sync::Mutex<PrivatePaymentRestores>>,
    /// Serialize the pair check, payment and readback across all handles of this session.
    key_exchange_send_turn: tokio::sync::Mutex<()>,
    /// How many calls to send a contact request through a key exchange run for each pair of sender
    /// and recipient, those waiting for their turn included (`RunningContactRequest`).
    running_contact_requests: RunningContactRequests,
    /// Later sends must prove bucket counts at least as recent as this session's last settlement.
    key_exchange_settled_at_height: AtomicU64,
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
    pub fn identity(&self) -> &IdentityWallet<SpvBroadcaster> {
        &self.session.identity
    }

    /// Return the durable store used for unresolved atomic batches.
    ///
    /// The store a caller attached ([`Self::set_pending_batch_store`]) comes first. Otherwise, in
    /// a build with the `shielded` feature, it is the shielded store: the one of the coordinator
    /// this wallet's shielded accounts are bound on, else the one its manager opened in
    /// `PlatformWalletManager::configure_shielded`. So a wallet of a manager with shielded support
    /// configured keeps its batches with no shielded binding and no seed, whether it was added
    /// before or after the configuration. A manager has one coordinator and its wallets bind on
    /// no other, so both are the same store object, and a later bind changes nothing about where
    /// the batches are kept.
    ///
    /// The wallet does not itself keep the configured store or its file open. The store's owners
    /// do: the manager's coordinator, and any caller that keeps the `Arc` this returns. The
    /// wallet reaches the store until the last of them releases it; dropping the manager alone
    /// does not end that while such an `Arc` is still held.
    ///
    /// With no store available this returns
    /// [`PlatformWalletError::PendingBatchStoreUnavailable`]: none was attached, and the manager
    /// has not configured one, or the configured one was released, or the build has no
    /// `shielded` feature. Batches themselves do not need that feature: a wallet with an
    /// attached store signs and keeps them in any build.
    pub fn pending_batch_store(&self) -> Result<Arc<dyn PendingBatchStore>, PlatformWalletError> {
        if let Some(store) = self.session.identity.operations.attached_batch_store.get() {
            return Ok(store);
        }
        #[cfg(feature = "shielded")]
        {
            if let Some(coordinator) = self.bound_coordinator() {
                return Ok(coordinator.store().clone());
            }
            if let Some(store) = self.shielded().configured_batch_store.get() {
                return Ok(store);
            }
        }
        Err(PlatformWalletError::PendingBatchStoreUnavailable)
    }

    /// Unresolved signed batches for this wallet and identity, oldest first.
    pub async fn pending_batches(
        &self,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        self.pending_batch_store()?
            .pending_batches(self.wallet_id(), identity_id)
            .await
    }

    /// Reconcile a stored intent after submission has returned, without signing or
    /// broadcasting. Keep the same store for lookup and settlement.
    pub async fn resolve_pending_batch(
        &self,
        identity_id: Identifier,
        intent_id: [u8; 32],
    ) -> Result<PendingBatch, PendingBatchRecoveryError> {
        let store = self
            .pending_batch_store()
            .map_err(|_| PendingBatchRecoveryError::StoreUnavailable)?;
        let record = store
            .pending_batches(self.wallet_id(), identity_id)
            .await
            .map_err(PendingBatchRecoveryError::Lookup)?
            .into_iter()
            .find(|batch| batch.intent_id == intent_id)
            .ok_or(PendingBatchRecoveryError::NotFound)?;
        self.identity()
            .resolve_pending_batch(record.clone(), &*store)
            .await
            .map_err(|source| PendingBatchRecoveryError::Resolution {
                record: Box::new(record),
                source,
            })
    }

    /// Attach a durable store for unresolved atomic batches, in place of the shielded store a
    /// wallet of a manager with shielded support configured already has
    /// ([`Self::pending_batch_store`]). A store that still keeps unresolved batches of this wallet
    /// is not replaced, and that includes a shielded store that becomes the wallet's while this
    /// call runs. From then on the wallet writes its unresolved batches only into the attached
    /// store: a batch being signed into another store is refused, not kept where nothing reads it.
    pub async fn set_pending_batch_store(
        &self,
        store: Arc<dyn PendingBatchStore>,
    ) -> Result<(), PlatformWalletError> {
        if !store.is_durable() {
            return Err(PlatformWalletError::InvalidParameter(
                "a pending-batch store attached to a wallet must outlive the process".into(),
            ));
        }
        let attached = &self.session.identity.operations.attached_batch_store;
        let _replacing = attached.replacing().await;
        if attached
            .get()
            .is_some_and(|current| Arc::ptr_eq(&current, &store))
        {
            return Ok(());
        }
        let mut restored = false;
        loop {
            let previous = self.pending_batch_store().ok();
            if let Some(previous) = previous
                .as_ref()
                .filter(|previous| !Arc::ptr_eq(previous, &store))
            {
                if previous
                    .unresolved_batches()
                    .await?
                    .iter()
                    .any(|batch| batch.wallet_id == self.wallet_id() && !batch.is_resolved())
                {
                    return Err(PlatformWalletError::InvalidParameter(
                        "the wallet's pending-batch store still keeps unresolved batches of the wallet; it is replaced only once they are resolved".into(),
                    ));
                }
            }
            if !restored {
                self.core()
                    .sdk
                    .register_persisted_batch_source(Arc::new(StoreBatchNonces::of(&store)));
                self.core()
                    .sdk
                    .restore_persisted_batch_nonces()
                    .await
                    .map_err(PlatformWalletError::Sdk)?;
                restored = true;
            }
            // While this waited, the wallet may have gained another store: the one its manager
            // configured meanwhile, or the one of a coordinator it was bound on. That store is
            // replaced as well, so it is checked like the first before anything is attached.
            let current = self.pending_batch_store().ok();
            let checked = match (&current, &previous) {
                (Some(current), Some(previous)) => Arc::ptr_eq(current, previous),
                (None, None) => true,
                _ => false,
            };
            if checked {
                attached.attach(store);
                return Ok(());
            }
        }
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

    /// Clone the underlying `Arc<dash_sdk::Sdk>` so callers (e.g. FFI async blocks moved onto a
    /// worker runtime) can hold an independently-owned SDK handle without keeping the
    /// `PlatformWallet` borrow alive.
    pub fn sdk_arc(&self) -> Arc<dash_sdk::Sdk> {
        Arc::clone(&self.core().sdk)
    }

    /// Get a reference to the shared wallet manager lock.
    pub fn wallet_manager(&self) -> &Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
        self.ledger().registry()
    }

    /// The owner of this registration's state: the one way wallet code reads or changes it.
    pub(crate) fn ledger(&self) -> &Arc<WalletLedger> {
        self.core().ledger()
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
    /// Callers that hold a `&PlatformWallet` and need to invoke mutation methods on
    /// [`ManagedIdentity`] (e.g. `set_dashpay_profile`, `record_dashpay_payment`, `add_identity`)
    /// must pass this persister so those methods can persist the resulting changeset immediately.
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
    /// Uses `tokio::sync::RwLock::blocking_write` — must NOT be called from within a tokio async
    /// context. Exists so sync callers (e.g. SPV-driven transaction processing) can reach mutation
    /// methods that require the wallet-manager write lock.
    pub fn state_mut_blocking(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager().blocking_write(),
            wallet_id: self.wallet_id(),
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
    /// addresses are updated from it. So is a broadcast an endpoint refused after an earlier
    /// dispatch that may have been delivered: the refusal can be that dispatch's effect.
    ///
    /// A refusal by Platform's rules from the first node the top-up reached, with nothing
    /// possibly delivered before it, is returned at once, without the result wait, as
    /// `PlatformWalletError::Sdk` holding the consensus error
    /// ([`PlatformWalletError::is_platform_refusal`]). It is that node's word and no proof: the
    /// error is classed as possibly sent, the record described below stays open, and the same
    /// bytes, which the wallet sends again, may still execute. So do not submit it again
    /// either. An address-nonce refusal is no exception: the top-up never reports
    /// [`PlatformWalletError::AddressNonceMismatch`].
    ///
    /// With segregated witnesses active, a top-up funded entirely by P2PKH inputs signs
    /// the split form. Other inputs use the legacy form because the signer supplies
    /// their script or key details only when it signs. A definite `WitnessesForbidden`
    /// refusal of the split form allows one legacy signature with the same inputs
    /// and nonces. An uncertain delivery keeps the original bytes for reconciliation.
    ///
    /// The wallet keeps a record of a top-up from before it is signed until its outcome is in the
    /// wallet's state: the exact bytes that were broadcast, the identity, and the input addresses
    /// with their nonces. The record is in the manager's pending operation store, so it outlives
    /// the process when that store keeps it durably
    /// ([`PlatformWalletManager::with_pending_operation_store`]). While a top-up's outcome is
    /// unknown, the record holds the identity's top-up and the input addresses:
    ///
    /// - A second top-up of the same identity first looks for the first one's outcome, from proved
    ///   reads only. If the first can never execute, or was charged and failed, the second goes
    ///   ahead. If the first executed, the second is refused with
    ///   [`PlatformWalletError::EarlierOperationExecuted`] and the wallet's state shows the first
    ///   one's result. If the first may still execute, its bytes are sent once more (the same
    ///   bytes never execute twice) and the second is refused with
    ///   [`PlatformWalletError::PendingOperationInProgress`]. So it is when the first one's
    ///   address nonces are used up and nothing shows yet whether by the top-up itself: the
    ///   wallet keeps asking for at least a day, and longer while its reads cannot give a final
    ///   answer, before it gives the hold up. When it is the second top-up that ends that wait,
    ///   it is refused once with
    ///   [`PlatformWalletError::EarlierOperationUnattributed`], because the first may have
    ///   executed; asked again, it goes ahead. Nothing is signed for a refused request.
    /// - Any other spend from one of the input addresses (a transfer, a withdrawal, an identity
    ///   registration, a shield) is refused with
    ///   [`PlatformWalletError::PendingOperationInProgress`] before it is signed: it would sign
    ///   the nonce the stored bytes hold.
    /// - Each pass of the manager's platform address sync looks for the outcome too, so the hold
    ///   ends without a second request.
    ///
    /// [`PlatformWalletManager::with_pending_operation_store`]:
    /// crate::PlatformWalletManager::with_pending_operation_store
    ///
    /// A wallet removed or re-created since this handle was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], with nothing fetched, signed or broadcast.
    /// The fetch and the signing run outside the wallet generation's lifecycle gate, so a removal
    /// never waits for the host's signer. The send takes the gate once the top-up is signed and
    /// holds it from a second liveness check through the broadcast, and the balance write-back
    /// and the reconciliation hold it again, so a removal waits for those; the wait for the
    /// result holds no gate. A wallet removed while the host signed is refused with the same
    /// error, nothing broadcast. A wallet removed while the result was awaited takes its state and
    /// the top-up's record with it, and a result that then confirms is still returned. A caller
    /// must not hold the gate.
    pub async fn top_up_identity_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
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
    /// to afford, raised by the fee increase of `settings`, and the archive fee of the
    /// top-up's bytes on top, which the reserve named does not count. The caller names the reserve:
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
    /// Returns the identity's new credit balance, for a managed identity the one the identity
    /// manager keeps, with what the wait for the top-up established
    /// ([`WriteStep::IdentityTopUpFromAddresses`]).
    pub async fn top_up_identity_from_account_addresses<S>(
        &self,
        identity_id: &Identifier,
        account_index: u32,
        amount: Credits,
        fee_reserve: Option<Credits>,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
    {
        self.top_up_begun(
            self.begin_top_up(identity_id)?,
            identity_id,
            account_index,
            amount,
            fee_reserve,
            address_signer,
            settings,
        )
        .await
    }

    /// The first step of an address top-up of `identity_id`, before anything is awaited for it.
    fn begin_top_up(&self, identity_id: &Identifier) -> WalletResult<Arrival> {
        self.arrive_for(top_up_intent_key(identity_id))
    }

    /// [`Self::top_up_identity_from_account_addresses`] for the call that arrived.
    #[allow(clippy::too_many_arguments)] // `top_up_identity_from_account_addresses`
    async fn top_up_begun<S>(
        &self,
        arrival: Arrival,
        identity_id: &Identifier,
        account_index: u32,
        amount: Credits,
        fee_reserve: Option<Credits>,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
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
                self.sdk(),
                arrival,
                identity_id,
                &[],
                async |admission| {
                    // The earlier top-ups of this identity are settled. Every other pending
                    // operation of the wallet is now, as far as it can be: the selection may pick
                    // any address of the account, and one a pending operation still holds is
                    // refused once the top-up is recorded, before it is signed.
                    self.settle_open_operations().await;
                    let inputs = self
                        .platform()
                        .auto_select_identity_funding_inputs(
                            account_index,
                            amount,
                            &BTreeMap::new(),
                            |candidates, p2pqkh_key_types| {
                                top_up_fee_for_selection(
                                    *identity_id,
                                    fee_reserve,
                                    user_fee_increase,
                                    candidates,
                                    p2pqkh_key_types,
                                    self.sdk().version(),
                                )
                            },
                            top_up_size_for_inputs(*identity_id, user_fee_increase, || {
                                self.sdk().version()
                            }),
                            &address_signer,
                        )
                        .await?;
                    self.identity()
                        .sign_top_up_from_addresses(
                            admission,
                            identity_id,
                            inputs,
                            &address_signer,
                            settings,
                            TopUpScope::AnyIdentity,
                        )
                        .await
                },
                async |signed| {
                    self.identity()
                        .send_signed_top_up(self, signed, &address_signer)
                        .await
                },
            )
            .await;
        match topped_up {
            Err(error)
                if address_signer.refused_a_stored_key()
                    && error.payment_delivery() == PaymentDelivery::NotSent =>
            {
                Err(stored_input_key_refusal())
            }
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
    ) -> WalletResult<Written<Credits>>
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
    ) -> WalletResult<Written<Credits>>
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
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        let inputs: Vec<(PlatformAddress, Credits)> = inputs.into_iter().collect();
        let gates: Vec<Gate> = inputs
            .iter()
            .map(|(address, _)| Gate::PlatformAddress(*address))
            .collect();
        self.top_up_identity_with(
            self.sdk(),
            self.begin_top_up(identity_id)?,
            identity_id,
            &gates,
            |admission| {
                self.identity().sign_top_up_from_addresses(
                    admission,
                    identity_id,
                    inputs,
                    address_signer,
                    settings,
                    scope,
                )
            },
            async |signed| {
                self.identity()
                    .send_signed_top_up(self, signed, address_signer)
                    .await
            },
        )
        .await
    }

    /// An address top-up of `identity_id` around its two steps: `sign` (record, build and sign,
    /// where the host's signer may prompt) and `send` (broadcast and result wait).
    ///
    /// `sign` runs once an earlier top-up of this identity, and an earlier spend that holds one
    /// of `gates`, is settled from the proved reads of `source`: its nonces decide which nonces
    /// this one may sign. Of the top-ups of this identity that overlap, one at a time is between
    /// that and its record. `arrival` is from the first step of the call for it, so that one
    /// recorded while the call waits for anything (a signer, its turn) counts as earlier.
    ///
    /// Neither step runs under the lifecycle gate: `sign` may await the host, and the real `send`
    /// takes the gate itself for its dispatches. The gate is taken only for the bookkeeping of a
    /// confirmed result. A seam so a test can script the proved reads, and hand in a confirmed
    /// result the mock SDK cannot prove.
    pub(crate) async fn top_up_identity_with<T, Signed>(
        &self,
        source: &impl OutcomeSource,
        arrival: Arrival,
        identity_id: &Identifier,
        gates: &[Gate],
        sign: impl FnOnce(Admission) -> Signed,
        send: impl AsyncFnOnce(T) -> WalletResult<ConfirmedTopUp>,
    ) -> WalletResult<Written<Credits>>
    where
        Signed: Future<Output = WalletResult<T>>,
    {
        let admission = self.let_in(arrival).await?;
        let signed = self.sign_admitted(source, admission, gates, sign).await?;
        let confirmed = send(signed).await?;
        self.record_confirmed_top_up(identity_id, confirmed).await
    }

    /// Write a confirmed address top-up of `identity_id` to the wallet's state and close its
    /// pending operation.
    pub(crate) async fn record_confirmed_top_up(
        &self,
        identity_id: &Identifier,
        confirmed: ConfirmedTopUp,
    ) -> WalletResult<Written<Credits>> {
        let ConfirmedTopUp {
            address_infos,
            new_balance,
            wait,
            operation,
        } = confirmed;
        let metadata = wait.metadata.clone();
        let evidence = WriteEvidence::waited(WriteStep::IdentityTopUpFromAddresses, wait);
        self.outbox().reached(Stage::OutcomeKnown);
        let lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            // Removed while the result was awaited: its state and the top-up's record went with
            // it. The top-up is confirmed all the same, and an error would invite a second one.
            return Ok(Written {
                value: new_balance,
                evidence,
            });
        }
        let proof_height = metadata.height;
        let (new_balance, applied) = self
            .apply_confirmed_top_up(
                identity_id,
                &address_infos,
                proof_height,
                new_balance,
                metadata,
                &lifecycle,
            )
            .await;
        self.close_confirmed_operation(operation, proof_height, applied);
        Ok(Written {
            value: new_balance,
            evidence,
        })
    }

    /// Register a new identity funded by platform-address balances, then
    /// reconcile the spent funding addresses' local balances and nonces
    /// from the proof-attested post-spend `AddressInfos`.
    ///
    /// A failure with nothing sent, the automatic input selection's
    /// included, ends the hold a provisioning keeps on `identity_index`
    /// ([`IdentityWallet::provision_new_identity_keys`]).
    ///
    /// Returns the identity with what the wait for the identity create established
    /// ([`WriteStep::IdentityCreateFromAddresses`]).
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
    ) -> WalletResult<Written<Identity>>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        let registered = self
            .register_from_addresses_at_slot(
                identity,
                inputs,
                output,
                identity_index,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await;
        self.identity()
            .settle_identity_slot(identity_index, &registered);
        registered
    }

    #[allow(clippy::too_many_arguments)]
    async fn register_from_addresses_at_slot<IS, AS>(
        &self,
        identity: &Identity,
        inputs: IdentityFundingInputs,
        output: Option<(PlatformAddress, Credits)>,
        identity_index: u32,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Identity>>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        let Written {
            value: (registered_identity, address_infos, proof_height),
            evidence,
        } = match inputs {
            IdentityFundingInputs::Explicit(inputs) => {
                self.identity()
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
                let network_version = refuse_keys_the_network_refuses_now(
                    self.sdk(),
                    identity.public_keys().values(),
                )
                .await?;
                let fee_for_inputs = identity_funding_fee_for_inputs(
                    identity.public_keys().values(),
                    output.is_some(),
                    user_fee_increase,
                    network_version,
                )?;
                let counted_archive = identity_funding_counted_archive_for_inputs(
                    identity.public_keys().values(),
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
                    .platform()
                    .auto_select_identity_funding_inputs(
                        account_index,
                        total,
                        &excluded,
                        |candidates, p2pqkh_key_types| {
                            identity_funding_fee_for_selection(
                                fee_for_inputs,
                                &counted_archive,
                                &create_size,
                                candidates,
                                p2pqkh_key_types,
                                network_version,
                            )
                        },
                        &create_size,
                        input_address_signer,
                    )
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let address_signer = NoStoredKeyAddressSigner::new(input_address_signer);
                match self
                    .identity()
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
        self.platform()
            .reconcile_address_infos(&address_infos, proof_height, "identity registration")
            .await;
        Ok(Written {
            value: registered_identity,
            evidence,
        })
    }

    /// Transfer credits from an identity to platform addresses, then reconcile any wallet-owned
    /// recipient addresses' local balances from the proof-attested `AddressInfos` (recipients
    /// belonging to third parties are skipped by the seam). Returns the identity's new balance
    /// with what the wait for the transfer established.
    pub async fn transfer_credits_to_addresses_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let Written {
            value: (address_infos, new_balance, proof_height),
            evidence,
        } = self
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
        Ok(Written {
            value: new_balance,
            evidence,
        })
    }

    /// Non-blocking read-lock. Returns `None` if the lock is currently held by a writer, or cannot
    /// be acquired without parking the thread. Safe to call from any context — never panics, never
    /// blocks. Intended for sync callers that run on a tokio runtime thread (e.g. egui UI render
    /// callbacks) where blocking variants would panic and async variants cannot be awaited.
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

    /// The operations this wallet sent and does not know the outcome of.
    pub(crate) fn outbox(&self) -> &Arc<Outbox> {
        &self.core().outbox
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_id: WalletId,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        generation: Arc<WalletGeneration>,
        lock_notify: Arc<tokio::sync::Notify>,
        commits: Arc<CommitQueue>,
        broadcaster: Arc<SpvBroadcaster>,
        sync_fault: Arc<std::sync::atomic::AtomicBool>,
        durable_cursors: crate::changeset::DurableCursors,
    ) -> Self {
        let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, generation);
        let commits = commits
            .registered(&wallet_id)
            .unwrap_or_else(|| commits.register(wallet_id));
        Self::from_core(
            core,
            lock_notify,
            commits,
            sync_fault,
            durable_cursors,
            #[cfg(feature = "shielded")]
            Default::default(),
        )
    }

    /// `configured_batch_store` is the one of the manager that builds this wallet, so the wallet
    /// keeps its batches in the store that manager configures, before or after this call.
    pub(crate) fn from_core(
        core: CoreWallet<SpvBroadcaster>,
        lock_notify: Arc<tokio::sync::Notify>,
        commits: Arc<WalletCommits>,
        sync_fault: Arc<std::sync::atomic::AtomicBool>,
        durable_cursors: crate::changeset::DurableCursors,
        #[cfg(feature = "shielded")] configured_batch_store: Arc<ConfiguredBatchStore>,
    ) -> Self {
        let persister = WalletPersister::on(commits);
        let headers: Arc<dyn BlockHeaderSource> = core.broadcaster.clone();
        let locator = Arc::new(DapiSpvLocator::new(Arc::clone(&core.sdk), headers));
        let core = Arc::new(core);
        let asset_locks = Arc::new(
            AssetLockManager::for_core(core, lock_notify, persister)
                .with_mined_height_locator(locator)
                .with_durable_cursors(Arc::clone(&durable_cursors)),
        );
        #[cfg(feature = "shielded")]
        let shielded = ShieldedSession {
            configured_batch_store,
            ..Default::default()
        };
        let session = Arc::new_cyclic(|session| {
            let owner = WeakPlatformWallet {
                session: Weak::clone(session),
            };
            WalletSession {
                platform: PlatformAddressWallet::for_locks(Arc::clone(&asset_locks), owner.clone()),
                identity: IdentityWallet::new(
                    asset_locks,
                    sync_fault,
                    durable_cursors,
                    #[cfg(feature = "shielded")]
                    super::shielded::ContactShieldedAddresses::new(
                        Arc::clone(&shielded.keys),
                        Arc::clone(&shielded.binds),
                        owner,
                    ),
                ),
                #[cfg(feature = "shielded")]
                shielded,
            }
        });
        Self { session }
    }

    /// Hold the generation gate from before key access through settlement, so a removal waits.
    /// Reject a removed or replaced wallet and one not bound on `coordinator`.
    ///
    /// # Lock ordering
    ///
    /// A bind or single-flight spend takes funding first. Never wait for funding with the gate
    /// held: an unbounded proof wait can need removal to take it exclusively. Take the gate, then
    /// configuration, and release configuration immediately after checking the binding so proofs
    /// do not serialize transfers and rebinds.
    ///
    /// # Signers
    ///
    /// Host signers must return in bounded time. They run with the gate held.
    #[cfg(feature = "shielded")]
    async fn admit_shielded_spend(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<RwLockReadGuard<'_, ()>> {
        let admission = self.admit_current_generation().await?;
        {
            let _config = self.shielded().config.lock().await;
            self.ensure_shielded_bound_on(coordinator)?;
        }
        Ok(admission)
    }

    /// Admit a token purchase, private request or document payment as in
    /// [`Self::admit_shielded_spend`], without waiting for configuration or funding.
    ///
    /// A concurrent bind may remove a payment's reserved notes before it saves its record. Once
    /// saved, the install refuses the removal or preserves store state. A first bind may still be
    /// restoring notes, causing a pre-dispatch shortfall.
    ///
    /// # Lock ordering
    ///
    /// Take the generation gate before manager or store. It is not reentrant; do not hold it on
    /// entry.
    #[cfg(feature = "shielded")]
    async fn admit_shielded_payment(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<RwLockReadGuard<'_, ()>> {
        let admission = self.admit_current_generation().await?;
        self.ensure_shielded_bound_on(coordinator)?;
        Ok(admission)
    }

    #[cfg(feature = "shielded")]
    pub(in crate::wallet) async fn admit_current_generation(
        &self,
    ) -> WalletResult<RwLockReadGuard<'_, ()>> {
        let lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        Ok(lifecycle)
    }

    #[cfg(feature = "shielded")]
    async fn admit_single_flight_shielded_spend(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<(RwLockReadGuard<'_, ()>, tokio::sync::MutexGuard<'_, ()>)> {
        let funding = match self.shielded().funding.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                drop(self.admit_shielded_spend(coordinator).await?);
                self.shielded().funding.lock().await
            }
        };
        Ok((self.admit_shielded_spend(coordinator).await?, funding))
    }

    /// Whether this wallet's public contact requests wait for its private payments from an earlier
    /// process to be restored ([`Self::restore_private_contact_payments`]): it bound a shielded
    /// account before, or one of its identities was loaded marking a private payment that may be
    /// unresolved.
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
    /// Store a changeset; one the backend refuses for now is stored before the wallet's next one.
    pub fn queue_persist(&self, changeset: PlatformWalletChangeSet) {
        if let Err(e) = self.persister().store_or_owe(changeset) {
            tracing::error!(
                error = %e,
                wallet_id = %hex::encode(self.wallet_id()),
                "Failed to store changeset"
            );
        }
    }

    /// Store the changesets the backend refused for now again. Once it has refused one of them for
    /// good, every call fails until the wallet is loaded again: that change is lost.
    pub fn flush_persist(&self) -> Result<(), PersistenceError> {
        self.persister().settle()
    }

    /// Load persisted state for this wallet.
    pub fn load_persisted(&self) -> Result<ClientStartState, PersistenceError> {
        self.persister().load()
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
            let mut state = self
                .ledger()
                .write()
                .await
                .map_err(|_| crate::wallet::ApplyError::WalletNotFound(self.wallet_id()))?;
            let (wallet, info) = state.wallet_mut_and_info_mut();
            info.apply_changeset(wallet, changeset)?;
        }

        self.platform().apply_p2pqkh_entries(&p2pqkh_addresses);
        if let Some((height, timestamp, recent_block)) = pa_sync_state {
            self.platform()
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
            .platform()
            .try_lock_for_reload()
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
        let ClientStartState {
            mut platform_addresses,
            wallets: _,
            #[cfg(feature = "shielded")]
                shielded: _,
            retained_private_contact_scan_states: _,
        } = self.load_persisted()?;

        if let Some(persisted) = platform_addresses.remove(&self.wallet_id()) {
            self.platform()
                .take_persisted(provider, persisted)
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
    /// A removed or replaced wallet publishes nothing, and wallet removal waits for a write in
    /// flight. A caller must not hold the wallet generation's lifecycle gate.
    ///
    /// # The evidence
    ///
    /// The profile comes with what the wait for its one state transition established:
    /// [`WriteStep::DashPayProfileCreate`](crate::WriteStep::DashPayProfileCreate) for a create,
    /// [`WriteStep::DashPayProfileReplace`](crate::WriteStep::DashPayProfileReplace) for an
    /// update. A profile write always sends and waits, so its evidence always has that step.
    pub async fn write_dashpay_profile<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
        create: bool,
    ) -> WalletResult<Written<DashPayProfile>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // Every guard below refuses before anything is signed or sent.
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(
                PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id()))
                    .before_dispatch(),
            );
        }
        #[cfg(not(feature = "shielded"))]
        if matches!(input.shielded_address, PaymentAddressUpdate::Set(_)) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Shielded address publication requires shielded support".to_string(),
            )
            .before_dispatch());
        }
        #[cfg(feature = "shielded")]
        if let PaymentAddressUpdate::Set(bytes) = &input.shielded_address {
            if let Some(address) = validated_shielded_address(bytes) {
                self.check_shielded_address_publication(identity_id, &address)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
            }
        }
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
    // A transition may append to several stores. The private contact requests it pays for are
    // the entries of DashPay's type, whatever else it appends to: the caller selects a payment
    // that appends to that type at all, so this reads it the same way. One that appends to no
    // store of that type is no private contact request payment.
    let targets = transition.targets();
    let is_private_contact_request = |target: &PrivateDocumentEntriesTargetRef<'_>| {
        target.data_contract_id == dashpay_id
            && target.document_type_name == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
    };
    if !targets.iter().any(is_private_contact_request) {
        let named = targets
            .iter()
            .map(|target| format!("{} {}", target.data_contract_id, target.document_type_name))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(corrupted(format!(
            "a saved private contact request payment appends to {named}, not DashPay's \
             {PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME}"
        )));
    }
    let entries: Vec<&BinaryData> = targets
        .iter()
        .filter(|target| is_private_contact_request(target))
        .flat_map(|target| target.entries.iter())
        .collect();
    if entries.is_empty() {
        return Err(corrupted(
            "a saved private contact request payment carries no entry".to_string(),
        ));
    }
    entries
        .into_iter()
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
    ledger: Arc<WalletLedger>,
    persister: WalletPersister,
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
        if !self.ledger.is_current().await {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id,
            )));
        }
        let dashpay_id = SystemDataContract::Dashpay.id();
        let (payments, journal_authoritative, through_key_exchange) = {
            let mut store = if wait {
                let store = self.coordinator.store().write().await;
                // What this restores is read now: who asks from here on needs another one
                self.finish_deferred();
                store
            } else {
                match self.coordinator.store().try_write() {
                    Ok(store) => store,
                    Err(_) => return Ok(None),
                }
            };
            let (payments, journal_authoritative) = read_private_payment_journal(
                &mut *store,
                &self.persister,
                self.wallet_id,
                dashpay_id,
            )?;
            let saved = saved_key_exchange_requests(&*store, self.wallet_id, dashpay_id)?;
            (payments, journal_authoritative, saved)
        };
        let (restored, settled) = restore_journaled_private_payments(
            &self.ledger,
            &self.persister,
            &payments,
            &through_key_exchange,
            journal_authoritative,
        )
        .await?;
        if !settled.is_empty() && self.persister.settled_or_logged() {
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

/// The contact requests through a key exchange that the saved, unconfirmed spends of `wallet_id` pay
/// for. Fails when one does not say which, as [`read_private_payment_journal`] does.
#[cfg(feature = "shielded")]
fn saved_key_exchange_requests<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
    dashpay_id: Identifier,
) -> WalletResult<Vec<SavedKeyExchangeRequest>>
where
    PlatformWalletError: From<S::Error>,
{
    let mut requests = Vec::new();
    for (account_index, redrive, pair) in
        store.key_exchange_request_redrives_for_wallet(wallet_id)?
    {
        for (_, entry) in redrive_entries_of(
            [(account_index, &redrive)],
            dashpay_id,
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
        )? {
            requests.push((
                Identifier::from(pair.sender),
                Identifier::from(pair.recipient),
                Sha256::digest(&entry).into(),
            ));
        }
    }
    Ok(requests)
}

/// The entries of DashPay's `privateContactRequestV2` type that the saved, unconfirmed spends of
/// `wallet_id` carry, each with its bucket. Fails closed: a spend that does not read may carry one.
#[cfg(feature = "shielded")]
pub(in crate::wallet) fn saved_contact_requests_v2<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
) -> WalletResult<Vec<(u16, Vec<u8>)>>
where
    PlatformWalletError: From<S::Error>,
{
    store.private_contact_redrives_for_wallet(wallet_id)?;
    let redrives = store.pending_redrives_for_wallet(wallet_id)?;
    redrive_entries_of(
        redrives
            .iter()
            .map(|(id, redrive)| (id.account_index, redrive)),
        dashpay_contract()?.id(),
        PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
    )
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
        // A payment that appends to DashPay's type at all may pay for a private contact
        // request, whatever else it appends to
        if transition.targets().iter().any(|target| {
            target.data_contract_id == dashpay_id
                && target.document_type_name == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
        }) {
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

/// The `keyExchange` entries the saved transitions `redrives` carry
/// ([`redrive_entries_of`]). A record naming a bucket past the 256 the type
/// has may be an exchange nothing here can read, and fails the read too.
#[cfg(feature = "shielded")]
fn key_exchange_redrive_entries<'a>(
    redrives: impl IntoIterator<Item = (u32, &'a PendingRedrive)>,
) -> WalletResult<Vec<(u8, Vec<u8>)>> {
    let mut exchanges = Vec::new();
    for (account_index, redrive) in redrives {
        for (bucket, entry) in redrive_entries_of(
            [(account_index, redrive)],
            key_exchange_contract::ID,
            KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
        )? {
            let bucket = u8::try_from(bucket).map_err(|_| {
                PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: Some(account_index),
                    reason: format!(
                        "a saved, unconfirmed key exchange names bucket {bucket}, which the \
                         type does not have"
                    ),
                }
            })?;
            exchanges.push((bucket, entry));
        }
    }
    Ok(exchanges)
}

/// The entries of the private type `document_type_name` of
/// `data_contract_id` that the saved transitions `redrives` carry, each with
/// the bucket its transition names; each record comes with the account whose
/// notes its spend consumes. A record that is not a private document create
/// for that type carries none. One whose transition does not decode may carry
/// an entry nothing here can read: it fails the read
/// ([`PlatformWalletError::ShieldedRecoveryCorrupted`]) instead of being
/// passed over.
#[cfg(feature = "shielded")]
fn redrive_entries_of<'a>(
    redrives: impl IntoIterator<Item = (u32, &'a PendingRedrive)>,
    data_contract_id: Identifier,
    document_type_name: &str,
) -> WalletResult<Vec<(u16, Vec<u8>)>> {
    let mut entries = Vec::new();
    for (account_index, redrive) in redrives {
        let transition = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => transition,
            Ok(_) => continue,
            Err(error) => {
                return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: Some(account_index),
                    reason: format!(
                        "a saved, unconfirmed payment does not decode, and may be a \
                         {document_type_name}: {error}"
                    ),
                })
            }
        };
        // A transition may append to several stores
        for target in transition.targets() {
            if target.data_contract_id == data_contract_id
                && target.document_type_name == document_type_name
            {
                entries.extend(
                    target
                        .entries
                        .iter()
                        .map(|entry| (target.bucket, entry.to_vec())),
                );
            }
        }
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
                // The entries of every store of DashPay's type the transition appends to
                Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => Some(
                    transition
                        .targets()
                        .into_iter()
                        .filter(|target| {
                            target.data_contract_id == dashpay_id
                                && target.document_type_name
                                    == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
                        })
                        .flat_map(|target| target.entries.to_vec())
                        .collect::<Vec<BinaryData>>(),
                ),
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
        std::assert_matches!(
            result,
            Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("requires shielded support"));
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
            std::assert_matches!(result, Err(PlatformWalletError::ShieldedNotBound));
        }
    }

    #[tokio::test]
    async fn should_refuse_a_profile_write_from_a_removed_or_replaced_wallet() {
        async fn assert_profile_write_refused(wallet: &PlatformWallet) {
            for create in [true, false] {
                let refused = wallet
                    .write_dashpay_profile(
                        &Identifier::default(),
                        ProfileUpdate::default(),
                        &SimpleSigner::default(),
                        create,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
                std::assert_matches!(
                    refused.dispatched_source(),
                    PlatformWalletError::WalletNotFound(_)
                );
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

#[cfg(all(test, feature = "shielded"))]
mod private_contact_request_redrive_tests {
    use super::*;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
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
        .unwrap()
    }

    /// The serialized transition appending to every one of `targets`, each a contract, a type,
    /// a bucket and its entries.
    fn serialized_create_for_targets(
        targets: Vec<(Identifier, &str, u16, Vec<BinaryData>)>,
    ) -> Vec<u8> {
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_with_targets(
            targets
                .into_iter()
                .map(|(data_contract_id, document_type_name, bucket, entries)| {
                    PrivateDocumentEntriesTarget {
                        data_contract_id,
                        document_type_name: document_type_name.to_string(),
                        bucket,
                        entries,
                    }
                })
                .collect(),
            vec![action.clone(), action],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .expect("a version 1 type 29 transition")
        .serialize_to_bytes()
        .expect("the transition serializes")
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

    /// A transition may append to several stores. Each reader takes the entries of its own type
    /// wherever its targets stand in the list, those of several buckets included, and none of
    /// the others'.
    #[test]
    fn should_read_each_types_entries_from_a_spend_appending_to_several_stores() {
        let dashpay_id = dashpay_contract().unwrap().id();
        let request = |byte: u8| BinaryData::new(vec![byte; 589]);
        let exchange = |byte: u8| BinaryData::new(vec![byte; 1_371]);
        let redrives = [
            // The exchanges stand after another contract's target, and around DashPay's
            redrive(serialized_create_for_targets(vec![
                (
                    Identifier::new([4; 32]),
                    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                    0x11,
                    vec![exchange(1)],
                ),
                (
                    key_exchange_contract::ID,
                    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                    0x6C,
                    vec![exchange(2)],
                ),
                (
                    dashpay_id,
                    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                    0,
                    vec![request(3), request(4)],
                ),
                (
                    key_exchange_contract::ID,
                    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                    0xFF,
                    vec![exchange(5)],
                ),
            ])),
            redrive(serialized_create_for_targets(vec![
                (dashpay_id, "privateNote", 0, vec![request(6)]),
                (
                    dashpay_id,
                    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                    0,
                    vec![request(7)],
                ),
            ])),
        ];
        assert_eq!(
            key_exchange_redrive_entries(redrives.iter().map(|redrive| (3, redrive)))
                .expect("every record reads"),
            vec![(0x6C, vec![2; 1_371]), (0xFF, vec![5; 1_371])]
        );
        assert_eq!(
            private_contact_request_redrive_entries(&redrives, dashpay_id),
            vec![request(3), request(4), request(7)]
        );

        // A bucket the type does not have may name an exchange nothing here can read, also
        // behind a target that reads
        let past_the_buckets = redrive(serialized_create_for_targets(vec![
            (
                key_exchange_contract::ID,
                KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                0x6C,
                vec![exchange(1)],
            ),
            (
                key_exchange_contract::ID,
                KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                256,
                vec![exchange(2)],
            ),
        ]));
        assert!(matches!(
            key_exchange_redrive_entries([(3, &past_the_buckets)]),
            Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                account_index: Some(3),
                ..
            })
        ));
    }

    /// Only the entries of type 29 transitions to the key exchange contract's
    /// `keyExchange` type are read, each with the bucket its transition names:
    /// not another contract's and not another type's. A version 0 transition
    /// names bucket 0. A saved transition that does not decode may be an
    /// exchange nothing can read, so it fails the read, with the account its
    /// spend is from, instead of being passed over.
    #[test]
    fn should_read_key_exchanges_with_their_buckets_from_unconfirmed_spends() {
        let entry = |byte: u8| BinaryData::new(vec![byte; 1_371]);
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
            PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_with_targets(
                vec![PrivateDocumentEntriesTarget {
                    data_contract_id: contract,
                    document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
                    bucket,
                    entries,
                }],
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
                (0x6C, vec![1; 1_371]),
                (0, vec![4; 1_371]),
                (0xFF, vec![5; 1_371])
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
