//! Asset lock transaction building.

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::WalletResult;
use dash_sdk::Sdk;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLockReadGuard;

use crate::changeset::{AssetLockRecipient, PlatformAddressRecipients, ShieldedRecipientRaw};
use dashcore::Address as DashAddress;
use dashcore::{OutPoint, ScriptBuf, Transaction, TxOut};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath, ExtendedPubKey};
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::{
    AssetLockError, AssetLockFundingAccount, AssetLockFundingType, CreditOutputFunding,
};
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionError;
use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;
use key_wallet::wallet::managed_wallet_info::transaction_builder::BuilderError;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;

use crate::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, AssetLockChangeSet, CoreChangeSet,
    DurableCursor, InvitationChangeSet, InvitationEntry, InvitationStatus, PersistenceCapabilities,
    PersistenceError, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::outbox::crash_point::Stage;
use crate::wallet::core::{InBroadcastPin, WalletGeneration, CORE_FEE_RATE_DUFFS_PER_KB};
use crate::wallet::ledger::Refusal;
use crate::wallet::platform_addresses::minimum_address_funding_asset_lock_duffs;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;
use crate::ASSET_LOCK_FUNDING_SOURCES;

use super::funding_account::funding_account_type;
use super::manager::AssetLockManager;
use super::orchestration::verified_network_version;
use super::registration_slot::refuse_a_new_lock_at_the_slot_of_an_identity;
use super::shielded_fee::{drain_lock_floor, shield_from_asset_lock_num_actions};
use super::top_up_floor::min_top_up_duffs;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::unfinished::NewLockAdmission;
use super::{input_cap_violation, AssetLockOperationContext, AssetLockOperationState};

/// A funding address handed back in memory, located for clearing its stored
/// used mark.
struct ReleasedFundingAddress {
    account_type: AccountType,
    pool_type: AddressPoolType,
    index: u32,
    address: DashAddress,
}

/// Callback that receives the outpoint of an asset lock built for a
/// [`AssetLockFunding::FromWalletBalance`](super::AssetLockFunding::FromWalletBalance),
/// [`AssetLockFunding::DrainAccountBalance`](super::AssetLockFunding::DrainAccountBalance) or
/// [`AssetLockFunding::DrainWalletBalance`](super::AssetLockFunding::DrainWalletBalance) request. It runs synchronously
/// once the transaction is signed, before the lock's row is persisted or the
/// lock is broadcast. A caller that watches persisted lock rows uses it to
/// tell its own new lock apart from rows the wallet re-inserts during
/// recovery; it must record the outpoint before returning, durably if that
/// distinction has to survive a restart. The ordering covers persisted rows
/// only, and only for calls that pass an observer: a fresh lock from a call
/// that passes none (identity registration, the managed identity top-up, a
/// generic funded proof, a wallet drain over FFI) also appears as a row
/// nobody reported.
///
/// It runs while the wallet serializes asset-lock builds, so it must not
/// block and must not call back into the wallet: another build would wait
/// for it. It runs at most once per call and must not panic.
///
/// - Without an operation context (`FromWalletBalance`,
///   `DrainAccountBalance`), and unless the row is made durable before the
///   broadcast (the last case below), the lock is tracked in memory first, so
///   in-memory listings can show it just before the callback runs, and its
///   row is stored best-effort afterwards. The callback does not run when
///   the wallet is gone at tracking. A broadcaster rejection is not by
///   itself the verdict: the lock is removed again only if its `Built` row
///   is still there to remove. If a concurrent resume has claimed or
///   advanced the row, the wallet keeps it and its inputs reserved and the
///   call fails with [`PlatformWalletError::TransactionBroadcastUnconfirmed`],
///   so callers go by the wallet's returned error, not the broadcaster's.
///   Once removed, its removal is stored best-effort and the call fails with
///   [`PlatformWalletError::TransactionBroadcast`], so a lost removal can
///   let its row come back after a restart (#6308). After any other
///   failure the lock stays tracked and can be resumed by its outpoint (a
///   resume may then find it already consumed).
///   A failed best-effort row store can leave no row for a broadcast lock
///   after a restart.
/// - For a wallet drain (`DrainWalletBalance`) the callback runs before the
///   row is stored durably and before the lock is tracked. If that store
///   fails, the lock is not tracked and is recovered by resuming the drain
///   with the same operation UUID, not by its outpoint.
/// - For a lock whose row is made durable before the broadcast (an identity
///   registration, an identity top-up, an external Platform-address funding, or
///   a shielded funding on a backend that records shielded recipients) the
///   callback likewise runs before the row is stored and before the lock is
///   tracked. If that store fails for good, the row's removal is stored behind
///   it: once no row can be left the inputs are released and the call fails with
///   [`PlatformWalletError::AssetLockAbandonedBeforeSend`], and nothing was
///   sent; otherwise the row may come back after a restart, the inputs stay
///   reserved, and the call fails with
///   [`PlatformWalletError::TransactionBroadcastUnconfirmed`].
///   A broadcaster rejection is judged as in the first case, except that a
///   lock that funds an identity or an external Platform address has its
///   removal made durable before the call fails with [`PlatformWalletError::TransactionBroadcast`]. If that removal
///   cannot be made durable, the inputs stay reserved and the call fails with
///   [`PlatformWalletError::TransactionBroadcastUnconfirmed`].
///
/// It does not run for [`AssetLockFunding::FromExistingAssetLock`](super::AssetLockFunding::FromExistingAssetLock) (a resumed
/// drain included), whose outpoint the caller already holds, nor when the
/// build itself fails or is abandoned before the outpoint is handed out.
pub type AssetLockBuiltObserver<'a> = dyn Fn(OutPoint) + Send + Sync + 'a;

/// Amount semantics of a funded asset-lock build.
///
/// The builder holds a lock for an identity top-up to [`min_top_up_duffs`] without a chosen fee
/// increase, as it is not told of one. A caller that will submit the top-up with a
/// `user_fee_increase` passes at least the minimum of that increase, or Platform refuses the
/// top-up after the lock is on Core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockBuildAmount {
    /// Lock exactly this many duffs; funding UTXOs are coin-selected and
    /// change returns to the funding account.
    Exact(u64),
    /// [`Self::Exact`] that refuses a build whose miner fee is above `max_fee_duffs`: the fee the
    /// caller showed and the user approved. Coin selection decides the inputs, so the fee is known
    /// only once the lock is built. The funded pipeline
    /// ([`AssetLockManager::broadcast_funded_asset_lock_tracked`] and the flows on it)
    /// abandons an over-ceiling build before it is tracked or broadcast, with its reservation
    /// released ([`PlatformWalletError::AssetLockFeeAboveCeiling`]). The build-only
    /// [`AssetLockManager::build_asset_lock_transaction_with_funding`], whose result carries no
    /// fee, rejects this variant with [`PlatformWalletError::InvalidParameter`] before it selects
    /// or reserves anything; no transaction is built.
    ExactWithFeeCeiling {
        /// Amount to lock, in duffs.
        amount_duffs: u64,
        /// Highest Core miner fee the build may pay, in duffs.
        max_fee_duffs: u64,
    },
    /// Drain the funding account: every final UTXO is consumed and the lock value is `Σ inputs −
    /// fee`, computed by the key-wallet builder (see `build_asset_lock_with_signer`'s drain mode).
    /// Required for CoinJoin funding, whose accounts have no change semantics.
    DrainAll {
        /// Authoritative floor on the drained lock value, checked against
        /// the BUILT payload before anything is tracked or broadcast — the
        /// only sound place to enforce it, since the drained value is
        /// unknowable beforehand (a pre-build balance estimate races
        /// concurrent reservations and coin-selection filters). An
        /// undersized build is abandoned with an owner-guarded reservation
        /// release and nothing reaches the wire. `None` skips the check.
        minimum_lock_duffs: Option<u64>,
    },
}

/// Hold a top-up lock (bound or unbound) to Platform's top-up minimum
/// ([`min_top_up_duffs`]) wherever it is built, before anything is selected,
/// reserved or broadcast: Core accepts a smaller lock, but Platform refuses to
/// top up from it, stranding its funds. An exact amount below the minimum is
/// refused, with or without a fee ceiling; a drain gets it as its floor, which the build enforces on the
/// built lock's value. Other funding types pass through unchanged. The builder is not told the fee
/// increase of the top-up, so this is the minimum without a chosen one. The top-ups of
/// [`IdentityWallet`](crate::IdentityWallet) ask for the larger minimum of a chosen one first.
fn hold_top_up_to_minimum(
    funding_type: AssetLockFundingType,
    amount: AssetLockBuildAmount,
) -> WalletResult<AssetLockBuildAmount> {
    if !matches!(
        funding_type,
        AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound
    ) {
        return Ok(amount);
    }
    let min_duffs = min_top_up_duffs(0)?;
    match amount {
        AssetLockBuildAmount::Exact(duffs)
        | AssetLockBuildAmount::ExactWithFeeCeiling {
            amount_duffs: duffs,
            ..
        } if duffs < min_duffs => Err(PlatformWalletError::InvalidParameter(format!(
            "a top-up of {duffs} duffs is below the minimum top-up asset-lock balance of \
                 {min_duffs} duffs"
        ))),
        AssetLockBuildAmount::DrainAll { minimum_lock_duffs } => {
            Ok(AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(minimum_lock_duffs.unwrap_or(0).max(min_duffs)),
            })
        }
        amount => Ok(amount),
    }
}

/// Proof that the caller holds `generation`'s lifecycle gate
/// ([`WalletGeneration::payment_guard`]) for the whole call, so the builder
/// sends under that permit instead of taking another.
#[derive(Clone, Copy)]
pub(crate) struct HeldLifecycleGate<'a> {
    generation: &'a Arc<WalletGeneration>,
    _permit: &'a RwLockReadGuard<'a, ()>,
}

impl<'a> HeldLifecycleGate<'a> {
    pub(crate) fn new(
        generation: &'a Arc<WalletGeneration>,
        permit: &'a RwLockReadGuard<'a, ()>,
    ) -> Self {
        Self {
            generation,
            _permit: permit,
        }
    }
}

/// What an invitation's record holds that its funding lock does not. A lock built with these gets
/// its [`InvitationEntry`] in the changeset that stores its `Built` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvitationTerms {
    /// Advisory expiry (unix seconds).
    pub(crate) expiry_unix: u32,
    /// Unix seconds when the invitation was created.
    pub(crate) created_at_secs: u32,
    /// Whether the link names the inviter.
    pub(crate) has_inviter: bool,
}

impl InvitationTerms {
    /// The record of the invitation funded by `out_point`, whose voucher key is at `path`.
    fn entry(
        self,
        out_point: OutPoint,
        path: &DerivationPath,
        amount_duffs: u64,
    ) -> WalletResult<InvitationEntry> {
        let funding_index = funding_index_from_path(path).ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "the invitation's funding path ends in no index, so the invitation could not \
                 be recorded; nothing was sent"
                    .to_string(),
            )
            .before_dispatch()
        })?;
        Ok(InvitationEntry {
            out_point,
            funding_index,
            amount_duffs,
            expiry_unix: self.expiry_unix,
            created_at_secs: self.created_at_secs,
            has_inviter: self.has_inviter,
            status: InvitationStatus::Created,
        })
    }
}

fn funding_index_from_path(path: &DerivationPath) -> Option<u32> {
    match path.as_ref().last().copied() {
        Some(ChildNumber::Hardened(index)) | Some(ChildNumber::Normal(index)) => Some(index.get()),
        _ => None,
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Build an asset lock transaction using the key-wallet builder.
    ///
    /// Delegates UTXO selection, fee calculation, and signing to
    /// `ManagedWalletInfo::build_asset_lock_with_signer`. The host never sees a raw credit-output
    /// private key — the returned `DerivationPath` is what the caller hands back to the same
    /// `signer` when the credit output is later consumed on Platform.
    ///
    /// Exact-amount form, **pooled**: it funds from [`ASSET_LOCK_FUNDING_SOURCES`] (BIP44 + BIP32 +
    /// every DashPay contact-receiving account), so the lock does not need its whole amount sitting
    /// in one account and change returns to BIP44. The funding-parameterized form is
    /// [`Self::build_asset_lock_transaction_with_funding`].
    ///
    /// # Arguments
    ///
    /// * `amount_duffs` — Amount to lock in duffs. For a top-up with a chosen fee increase, at
    ///   least its [`min_top_up_duffs`] (see [`AssetLockBuildAmount`]).
    /// * `account_index` — Index addressing the standard (BIP44/BIP32)
    ///   families; DashPay contact accounts span their own indices and are
    ///   pooled in regardless.
    /// * `funding_type` — Which account to derive the one-time key from
    ///   (e.g., `IdentityRegistration`, `IdentityTopUp`).
    /// * `identity_index` — Identity index (used by `IdentityTopUp`, ignored by others).
    /// * `signer` — External signer that produces both the funding-input
    ///   P2PKH signatures and the credit-output public key. For Swift,
    ///   this is typically a
    ///   [`MnemonicResolverCoreSigner`](crate::wallet::asset_lock::build)
    ///   from `platform-wallet-ffi` — built on top of the
    ///   Keychain-resolver vtable so private keys never cross the FFI
    ///   boundary.
    pub async fn build_asset_lock_transaction<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(Transaction, DerivationPath)> {
        self.build_asset_lock_transaction_with_funding(
            AssetLockBuildAmount::Exact(amount_duffs),
            &ASSET_LOCK_FUNDING_SOURCES,
            account_index,
            funding_type,
            identity_index,
            signer,
        )
        .await
        .map(|(tx, path, _token, _accounts)| (tx, path))
    }

    /// Funding-parameterized form of [`Self::build_asset_lock_transaction`]: `funding_sources`
    /// names the account families to POOL, in order — the first supplies the change address — and
    /// `amount` picks exact-amount vs whole-balance drain semantics (see [`AssetLockBuildAmount`]).
    /// `source_index` addresses the standard families; DashPay set selectors span their own
    /// indices.
    ///
    /// A single-element list reproduces the old one-account behavior, including its strict
    /// account-not-found error; a pooled list skips the sources this wallet has nothing for.
    /// CoinJoin funding is drain-only *and* cannot be pooled — the key-wallet builder rejects both
    /// a non-drain CoinJoin build and a CoinJoin source combined with any other.
    ///
    /// Returns the transaction, the credit-output derivation path, the build's
    /// reservation token, and the accounts that contributed inputs — the
    /// caller's release path needs every one of them, since a pooled build
    /// reserves in each contributing account's own set under the one token.
    ///
    /// # This form hands the transaction back UNSENT
    ///
    /// It is the build-only entry point: the caller broadcasts through some other surface, or not
    /// at all. So the in-broadcast fence
    /// [`build_asset_lock_transaction_fenced`](Self::build_asset_lock_transaction_fenced) installs
    /// is released again before returning — there is no dispatch here to keep it alive, and a fence
    /// with no settler behind it would hold these inputs against every later build for the life of
    /// the process. The reservation is left held exactly as before. The internal funded pipeline
    /// ([`Self::broadcast_funded_asset_lock_tracked`]) takes the fenced form instead and
    /// carries the pin through to its own broadcast.
    ///
    /// The drain floor of [`AssetLockBuildAmount::DrainAll`] and a fee ceiling
    /// are judged on the built transaction only by that pipeline, so both
    /// [`AssetLockBuildAmount::DrainAll`] and
    /// [`AssetLockBuildAmount::ExactWithFeeCeiling`] are refused with
    /// [`PlatformWalletError::InvalidParameter`] before anything is selected or
    /// reserved. Drain through [`Self::create_funded_asset_lock_proof_with_sources`]
    /// or [`Self::create_funded_asset_lock_proof_with_funding`].
    #[allow(clippy::type_complexity)]
    pub async fn build_asset_lock_transaction_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(
        Transaction,
        DerivationPath,
        Option<key_wallet::ReservationToken>,
        Vec<AccountType>,
    )> {
        if let AssetLockBuildAmount::DrainAll { .. } = amount {
            return Err(PlatformWalletError::InvalidParameter(
                "a drain is held to its redemption floor only by the funded asset-lock pipeline; \
                 use create_funded_asset_lock_proof_with_sources or \
                 create_funded_asset_lock_proof_with_funding"
                    .to_string(),
            ));
        }
        self.build_unsent_asset_lock_transaction(
            amount,
            funding_sources,
            source_index,
            funding_type,
            identity_index,
            signer,
        )
        .await
    }

    #[allow(clippy::type_complexity)]
    pub(crate) async fn build_unsent_asset_lock_transaction<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(
        Transaction,
        DerivationPath,
        Option<key_wallet::ReservationToken>,
        Vec<AccountType>,
    )> {
        // An unbound top-up lock pays only the identity its tracked row
        // records, and this form tracks nothing: the lock would surface
        // later, rebuilt from the chain, with no recipient. The funded
        // pipeline builds those, recording the recipient first.
        if funding_type == AssetLockFundingType::IdentityTopUpNotBound {
            return Err(PlatformWalletError::InvalidParameter(
                "an unbound identity top-up lock must record its recipient; build it through \
                 the funded top-up, not the build-only API"
                    .to_string(),
            ));
        }
        // A drained top-up is held to Platform's minimum on the BUILT lock's
        // value, which only the funded pipeline checks before handing the
        // transaction on; this form returns it for the caller to broadcast.
        if matches!(funding_type, AssetLockFundingType::IdentityTopUp)
            && matches!(amount, AssetLockBuildAmount::DrainAll { .. })
        {
            return Err(PlatformWalletError::InvalidParameter(
                "a drained identity top-up lock must be held to the top-up minimum on its \
                 built value; build it through the funded top-up, not the build-only API"
                    .to_string(),
            ));
        }
        if let AssetLockBuildAmount::ExactWithFeeCeiling { .. } = amount {
            return Err(PlatformWalletError::InvalidParameter(
                "a fee ceiling is enforced only by the funded asset-lock pipeline".to_string(),
            ));
        }
        let source_index = asset_lock_child_index(source_index, "funding account index")?;
        let identity_index = asset_lock_child_index(identity_index, "identity index")?;
        let (transaction, path, token, accounts, pin, _funding_pools, _fee) = self
            .build_asset_lock_transaction_fenced(
                amount,
                funding_sources,
                source_index,
                funding_type,
                identity_index,
                signer,
            )
            .await?;
        pin.settle_released();
        Ok((transaction, path, token, accounts))
    }

    #[allow(clippy::type_complexity)]
    pub(crate) async fn build_asset_lock_transaction_fenced<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: ChildIndex,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        signer: &S,
    ) -> WalletResult<(
        Transaction,
        DerivationPath,
        Option<key_wallet::ReservationToken>,
        Vec<AccountType>,
        InBroadcastPin,
        Vec<AccountAddressPoolEntry>,
        u64,
    )> {
        // Every top-up lock, whichever entry builds it: the funded pipeline,
        // the funded-proof export and the build-only (signed-transaction)
        // export all come through here.
        let amount = hold_top_up_to_minimum(funding_type, amount)?;
        let (amount_duffs, drain) = match amount {
            AssetLockBuildAmount::Exact(v)
            | AssetLockBuildAmount::ExactWithFeeCeiling {
                amount_duffs: v, ..
            } => (v, false),
            AssetLockBuildAmount::DrainAll { .. } => (0, true),
        };
        if amount_duffs == 0 && !drain {
            return Err(PlatformWalletError::AssetLockTransaction(
                "Amount must be greater than zero".to_string(),
            ));
        }

        // Only on the generation this manager was created for. A caller can
        // await (an identity lookup, a quote) between taking its handle and
        // building, and the wallet can be removed and re-created under the
        // same id meanwhile: the info found here would be the replacement's,
        // and the pin below would be created on its generation, so the
        // pre-broadcast generation check would pass and the stale handle would
        // spend the replacement's funds. Checked before anything is derived,
        // reserved or signed, under the write guard the pin is created under,
        // so the generation cannot change in between.
        // Its order is before the wallet manager's lock, and only a top-up can add an account.
        let mut durable_cursors = match funding_type {
            AssetLockFundingType::IdentityTopUp => Some(self.durable_cursors.lock().await),
            _ => None,
        };
        let mut state = self
            .core
            .ledger()
            .write_or_refusal()
            .await
            .map_err(|refusal| {
                let wallet_id = hex::encode(self.core.wallet_id);
                match refusal {
                    Refusal::Removed => PlatformWalletError::WalletNotFound(wallet_id),
                    Refusal::Replaced => PlatformWalletError::WalletRemovedBeforeSend(wallet_id),
                }
            })?;
        let (wallet, info) = state.wallet_mut_and_info_mut();

        if let Some(mut durable_cursors) = durable_cursors.take() {
            self.ensure_identity_topup_account(
                wallet,
                info,
                identity_index,
                signer,
                &mut durable_cursors,
            )
            .await?;
        }

        let funding_address = Self::peek_next_funding_address(
            &mut info.core_wallet,
            funding_type,
            identity_index,
            &info.funding_issuance_floors,
        )?;

        let credit_output = TxOut {
            value: amount_duffs,
            script_pubkey: funding_address.script_pubkey(),
        };

        let funding = CreditOutputFunding {
            output: credit_output,
            funding_type,
            identity_index,
        };

        let result = info
            .core_wallet
            .build_asset_lock_with_signer(
                wallet,
                funding_sources,
                source_index,
                vec![funding],
                CORE_FEE_RATE_DUFFS_PER_KB,
                drain,
                signer,
            )
            .await
            .map_err(|e| {
                // A drain's credit-output value is a zero placeholder, so it
                // must not be advertised as the `required` amount of a typed
                // shortfall (an empty CoinJoin account would report
                // `available: 0, required: 0`). The shielded flow already
                // computed the positive floor and threads it through
                // `DrainAll`; use it so the pair describes the real gap.
                let required = match amount {
                    AssetLockBuildAmount::Exact(value)
                    | AssetLockBuildAmount::ExactWithFeeCeiling {
                        amount_duffs: value,
                        ..
                    } => value,
                    AssetLockBuildAmount::DrainAll { minimum_lock_duffs } => {
                        minimum_lock_duffs.unwrap_or(0)
                    }
                };
                map_builder_error(e, required)
            })?;

        if let Some(outpoint) = info.generation.in_broadcast_conflict(&result.transaction) {
            Self::release_discarded_build_inputs(
                &mut info.core_wallet,
                &result.transaction,
                &result.funding_accounts,
                result.reservation_token,
            );
            if let AssetLockCreditKeys::Public(keys) = &result.keys {
                if let Some((_, path)) = keys.first() {
                    Self::release_discarded_funding_index(
                        &mut info.core_wallet,
                        funding_type,
                        identity_index,
                        path,
                    );
                }
            }
            return Err(PlatformWalletError::InputMidBroadcast { outpoint });
        }

        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockCreditKeys;
        let (credit_key, path) = match result.keys {
            AssetLockCreditKeys::Public(mut keys) => keys.drain(..).next().ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(
                    "Builder returned no credit-output keys".to_string(),
                )
            })?,
            AssetLockCreditKeys::Private(_) => {
                return Err(PlatformWalletError::AssetLockTransaction(
                    "Builder returned Private keys; signer-driven path expected Public".to_string(),
                ));
            }
        };

        // The credit output pays the pool's address at the index, and the
        // lock is consumed on Platform with the key the signer derived at
        // that index's path. A pool entry its index does not derive (a
        // damaged stored or host row, from any loader) would fund a lock no
        // wallet key can spend there: refused before anything is fenced or
        // sent, its inputs released. The index stays used, so the next build
        // takes the one after it.
        let signed_for = ScriptBuf::new_p2pkh(&dashcore::PublicKey::new(credit_key).pubkey_hash());
        if signed_for != funding_address.script_pubkey() {
            Self::release_discarded_build_inputs(
                &mut info.core_wallet,
                &result.transaction,
                &result.funding_accounts,
                result.reservation_token,
            );
            return Err(PlatformWalletError::AssetLockTransaction(format!(
                "the funding address {funding_address} is not the one its derivation path \
                 {path} derives; nothing was sent, and the next asset lock uses the next address"
            )));
        }

        // Pin after fallible credit-key checks, still under the same manager write guard as
        // conflict detection. Earlier failure could strand an unexpiring fence; later
        // installation would race the reservation sweep. Capture the used funding index before
        // releasing the guard.
        let funding_pools = Self::asset_lock_account_pool_entries(info);
        let in_broadcast_pin = info.generation.pin_in_broadcast(&result.transaction);

        Ok((
            result.transaction,
            path,
            result.reservation_token,
            result.funding_accounts,
            in_broadcast_pin,
            funding_pools,
            result.fee,
        ))
    }

    /// Release the inputs a discarded build reserved, before anything was
    /// fenced or sent. The pooled build reserves in EVERY contributing
    /// account's own set under the one owner token, so the release sweeps
    /// `funding_accounts`, the same per-account idiom as
    /// `release_reservation_after_rejected_broadcast`; accounts that supplied
    /// nothing no-op.
    fn release_discarded_build_inputs(
        wallet_info: &mut ManagedWalletInfo,
        transaction: &Transaction,
        funding_accounts: &[AccountType],
        reservation_token: Option<key_wallet::ReservationToken>,
    ) {
        for funding_account in funding_accounts {
            if let Some(account) = wallet_info.accounts.funds_account(funding_account) {
                match reservation_token {
                    Some(token) => account.release_reservation_if_owner(transaction, token),
                    None => account.release_reservation(transaction),
                }
            }
        }
    }

    fn peek_next_funding_address(
        wallet_info: &mut ManagedWalletInfo,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        issuance_floors: &BTreeMap<AccountType, u32>,
    ) -> WalletResult<DashAddress> {
        let managed_account = match funding_type {
            AssetLockFundingType::IdentityRegistration => wallet_info
                .accounts
                .identity_registration
                .as_mut()
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Identity registration account not found".to_string(),
                    )
                })?,
            AssetLockFundingType::IdentityTopUp => wallet_info
                .accounts
                .identity_topup
                .get_mut(&identity_index)
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Identity top-up account for index {} not found",
                        identity_index
                    ))
                })?,
            AssetLockFundingType::IdentityTopUpNotBound => wallet_info
                .accounts
                .identity_topup_not_bound
                .as_mut()
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Identity top-up (unbound) account not found".to_string(),
                    )
                })?,
            AssetLockFundingType::IdentityInvitation => wallet_info
                .accounts
                .identity_invitation
                .as_mut()
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Identity invitation account not found".to_string(),
                    )
                })?,
            AssetLockFundingType::AssetLockAddressTopUp => wallet_info
                .accounts
                .asset_lock_address_topup
                .as_mut()
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Asset lock address top-up account not found".to_string(),
                    )
                })?,
            AssetLockFundingType::AssetLockShieldedAddressTopUp => wallet_info
                .accounts
                .asset_lock_shielded_address_topup
                .as_mut()
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Asset lock shielded address top-up account not found".to_string(),
                    )
                })?,
        };

        let address = managed_account.next_address(None).map_err(|e| {
            PlatformWalletError::AssetLockTransaction(format!(
                "Failed to get next funding address: {}",
                e
            ))
        })?;
        let account_type = funding_account_type(funding_type, identity_index);
        if let Some(floor) = issuance_floors.get(&account_type) {
            let index = managed_account
                .managed_account_type()
                .address_pools()
                .iter()
                .find_map(|pool| pool.address_index(&address));
            if index.is_none_or(|index| index <= *floor) {
                return Err(PlatformWalletError::AssetLockTransaction(format!(
                    "The {account_type:?} funding keys up to index {floor} may already be \
                     handed out, but the wallet's stored addresses could not be restored that \
                     far; this account cannot fund an asset lock"
                )));
            }
        }
        Ok(address)
    }

    ///
    /// Returns the address it released, for a caller that also clears the
    /// stored mark ([`Self::hand_back_unsent_funding_index`]).
    fn release_discarded_funding_index(
        wallet_info: &mut ManagedWalletInfo,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        path: &DerivationPath,
    ) -> Option<ReleasedFundingAddress> {
        let account_type = funding_account_type(funding_type, identity_index);
        for mut account in wallet_info.accounts.all_accounts_mut() {
            if account.managed_account_type().to_account_type() != account_type {
                continue;
            }
            for pool in account.managed_account_type_mut().address_pools_mut() {
                let Some((address, index)) = pool
                    .addresses()
                    .values()
                    .find(|info| info.path == *path && info.is_used())
                    .map(|info| (info.address.clone(), info.index))
                else {
                    continue;
                };
                pool.unmark_used(&address);
                return Some(ReleasedFundingAddress {
                    account_type,
                    pool_type: pool.pool_type(),
                    index,
                    address,
                });
            }
        }
        None
    }

    /// Registers the top-up account of the identity at `identity_index`, asking `signer` for its
    /// key when the wallet cannot derive it. A no-op when the wallet holds the account.
    async fn ensure_identity_topup_account<S: ExtendedPubKeySigner>(
        &self,
        wallet: &mut Wallet,
        info: &mut PlatformWalletInfo,
        identity_index: ChildIndex,
        signer: &S,
        durable_cursors: &mut BTreeMap<WalletId, DurableCursor>,
    ) -> WalletResult<()> {
        let account_type = AccountType::IdentityTopUp {
            registration_index: identity_index,
        };
        let account_xpub = if wallet.is_external_signable()
            && !wallet.accounts.contains_account_type(&account_type)
        {
            let path = account_type.derivation_path(wallet.network);
            Some(signer.extended_public_key(&path).await.map_err(|e| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Failed to derive identity top-up account xpub for index {} via signer: {}",
                    identity_index, e
                ))
            })?)
        } else {
            None
        };
        self.register_identity_topup_account(
            wallet,
            info,
            identity_index,
            account_xpub,
            durable_cursors,
        )
    }

    /// Registers and stores the top-up account of the identity at `identity_index`. A no-op when
    /// the wallet holds it. `account_xpub` is `None` for a wallet that derives it from its own
    /// key.
    ///
    /// Adding the account rewinds the Core scan, which then finds the identity's earlier top-ups.
    /// The rewound position is stored with the account: a wallet that holds the account is not
    /// rewound again, so a restart that kept only the account would never run that scan.
    /// `durable_cursors` is the locked [`Self::durable_cursors`], taken before the wallet manager's
    /// lock.
    pub(crate) fn register_identity_topup_account(
        &self,
        wallet: &mut Wallet,
        info: &mut PlatformWalletInfo,
        identity_index: ChildIndex,
        account_xpub: Option<ExtendedPubKey>,
        durable_cursors: &mut BTreeMap<WalletId, DurableCursor>,
    ) -> WalletResult<()> {
        let account_type = AccountType::IdentityTopUp {
            registration_index: identity_index,
        };

        let created_xpub_side = !wallet.accounts.contains_account_type(&account_type);
        if created_xpub_side {
            wallet
                .add_account(account_type, account_xpub)
                .map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to add identity top-up account for index {}: {}",
                        identity_index, e
                    ))
                })?;
        }

        let created_managed_side = !info
            .core_wallet
            .accounts
            .identity_topup
            .contains_key(&identity_index);
        if created_managed_side {
            info.add_managed_account(wallet, account_type)
                .map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to register managed identity top-up account for index {}: {}",
                        identity_index, e
                    ))
                })?;
        }

        if !(created_xpub_side || created_managed_side) {
            return Ok(());
        }

        let account_xpub = wallet
            .accounts
            .identity_topup
            .get(&identity_index)
            .map(|a| a.account_xpub)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Identity top-up account for index {} missing after insert",
                    identity_index
                ))
            })?;
        let mut cs = PlatformWalletChangeSet {
            account_registrations: vec![AccountRegistrationEntry {
                account_type,
                account_xpub,
            }],
            ..Default::default()
        };
        if let Some(managed) = info
            .core_wallet
            .accounts
            .identity_topup
            .get(&identity_index)
        {
            cs.account_address_pools = crate::changeset::account_address_pool_entries(
                account_type,
                managed.managed_account_type().address_pools(),
            );
        }
        // Adding the account put the scan back to the wallet's birth. That is stored whatever
        // `durable_cursors` holds, in one change with the account: a restart keeps both or neither.
        let rewound_to = created_managed_side.then(|| info.core_wallet.synced_height());
        if let Some(rewound_to) = rewound_to {
            cs.core = Some(CoreChangeSet {
                synced_height: Some(rewound_to),
                synced_height_is_rewind: true,
                ..CoreChangeSet::default()
            });
        }
        if let Err(e) = self.persister.store(cs) {
            if created_xpub_side {
                wallet.accounts.identity_topup.remove(&identity_index);
            }
            if created_managed_side {
                info.core_wallet
                    .accounts
                    .identity_topup
                    .remove(&identity_index);
            }
            return Err(PlatformWalletError::Persistence(format!(
                "Failed to persist identity top-up account registration for index {}: {}",
                identity_index, e
            )));
        }
        if let Some(rewound_to) = rewound_to {
            durable_cursors.insert(self.core.wallet_id, DurableCursor::at(rewound_to));
        }

        Ok(())
    }

    fn asset_lock_account_pool_entries(
        wallet_info: &PlatformWalletInfo,
    ) -> Vec<AccountAddressPoolEntry> {
        wallet_info
            .core_wallet
            .all_managed_accounts()
            .iter()
            .filter(|managed| {
                matches!(
                    managed.managed_account_type().to_account_type(),
                    AccountType::IdentityRegistration
                        | AccountType::IdentityTopUp { .. }
                        | AccountType::IdentityTopUpNotBoundToIdentity
                        | AccountType::IdentityInvitation
                        | AccountType::AssetLockAddressTopUp
                        | AccountType::AssetLockShieldedAddressTopUp
                )
            })
            .flat_map(|managed| {
                crate::changeset::account_address_pool_entries(
                    managed.managed_account_type().to_account_type(),
                    managed.managed_account_type().address_pools(),
                )
            })
            .collect()
    }

    /// Build, broadcast, and wait for an asset lock proof.
    ///
    /// This is the **unified** entry point for obtaining a funded asset lock proof, replacing the
    /// earlier `create_registration_asset_lock_proof` and `create_topup_asset_lock_proof` methods.
    ///
    /// ## Flow
    ///
    /// 1. Build the asset lock transaction via the key-wallet
    ///    signer-driven builder.
    /// 2. Track the lifecycle as `Built` (in-memory).
    /// 3. Broadcast the transaction.
    /// 4. Wait for an InstantLock or ChainLock proof via the event channel.
    /// 5. Track the lifecycle as `InstantSendLocked` or `ChainLocked`.
    /// 6. Return `(proof, credit_output_derivation_path, txid)` — the
    ///    caller hands the path back to the same `signer` when
    ///    consuming the credit on Platform.
    ///
    /// ## Persistence
    ///
    /// The lock is tracked before it is broadcast, so it is recoverable even if the proof wait is
    /// interrupted. For an identity registration or top-up the `Built` row is also durable by then:
    /// a store that refuses it fails the call with
    /// [`PlatformWalletError::AssetLockAbandonedBeforeSend`] and nothing is sent. For the other
    /// funding types a row the store refuses does not stop the send, so a crash can lose it.
    ///
    /// ## Parameters
    ///
    /// * `amount_duffs` — Amount to lock. For a top-up with a chosen fee increase, at least its
    ///   [`min_top_up_duffs`] (see [`AssetLockBuildAmount`]).
    /// * `account_index` — Index addressing the standard (BIP44/BIP32)
    ///   families of [`ASSET_LOCK_FUNDING_SOURCES`]; DashPay contact accounts
    ///   span their own indices and are pooled in regardless.
    /// * `funding_type` — Which account to derive the one-time key from.
    /// * `identity_index` — HD identity index (for `IdentityTopUp`, this is
    ///   the registration index identifying which identity is being topped up).
    /// * `signer` — External ECDSA signer (Swift Keychain-backed in
    ///   production via `MnemonicResolverCoreSigner`).
    ///
    /// Not refused beside an unfinished lock of the same purpose, as the registration and top-up of
    /// [`IdentityWallet`](crate::IdentityWallet) are: a caller of this low-level build decides
    /// itself whether an earlier lock may still pay for the same.
    pub async fn create_funded_asset_lock_proof<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        self.create_funded_asset_lock_proof_observed(
            AssetLockBuildAmount::Exact(amount_duffs),
            account_index,
            funding_type,
            identity_index,
            None,
            None,
            signer,
            None,
            |_| {},
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_funded_asset_lock_proof_observed<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        admission: Option<&NewLockAdmission<'_>>,
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        self.create_funded_asset_lock_proof_pooled(
            amount,
            &ASSET_LOCK_FUNDING_SOURCES,
            account_index,
            funding_type,
            identity_index,
            recipient,
            admission,
            signer,
            on_built,
            on_dispatch,
        )
        .await
    }

    /// Whole-balance drain form of [`Self::create_funded_asset_lock_proof`]:
    /// the caller names the ONE account to drain (`AssetLockFundingAccount`),
    /// which is how the CoinJoin → shielded path funds a lock directly from
    /// mixed coins. A drain has no change output, so the question a pooled
    /// source list answers — which account supplies change — does not arise,
    /// and CoinJoin must not be pooled with transparent sources anyway.
    ///
    /// [`AssetLockBuildAmount::DrainAll`] requires a positive
    /// `minimum_lock_duffs` floor (`Some(floor)` with `floor > 0`); `None` or
    /// `Some(0)` is refused with [`PlatformWalletError::InvalidParameter`]
    /// before touching wallet state. `DrainAll` is also refused with
    /// [`PlatformWalletError::InvalidParameter`] for
    /// [`AssetLockFundingType::IdentityRegistration`] and
    /// [`AssetLockFundingType::IdentityInvitation`] because their required
    /// balance depends on the registration's key count. For single-recipient
    /// shielded (two-action bundle), single-output Platform-address, and
    /// identity top-up drains, the pre-broadcast floor is raised to at least
    /// the versioned DPP minimum needed to redeem that transition so small
    /// drains cannot burn Core coins into an unredeemable lock. Callers
    /// planning a larger redemption (more Platform-address outputs or shielded
    /// actions) must pass a `minimum_lock_duffs` that covers it.
    /// [`AssetLockFundingType::IdentityTopUpNotBound`] is refused here because
    /// these entry points cannot name the identity the lock pays.
    /// Shielded and Platform-address floors are priced under the network's
    /// verified protocol version, and a shielded drain whose SDK and network fee
    /// schedules differ is refused with
    /// [`PlatformWalletError::ShieldedProtocolVersionMismatch`], both before any
    /// input is reserved.
    pub async fn create_funded_asset_lock_proof_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        let amount = resolve_public_drain_amount(amount, funding_type, &self.core.sdk)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        self.create_funded_asset_lock_proof_with_funding_observed(
            amount,
            funding_account,
            funding_type,
            identity_index,
            None,
            None,
            signer,
            None,
            |_| {},
        )
        .await
    }

    /// Source-list form of [`Self::create_funded_asset_lock_proof`]: pools
    /// `funding_sources` at `source_index` with the amount semantics of
    /// `amount` (exact or whole-balance [`AssetLockBuildAmount::DrainAll`]),
    /// running the same build → track → broadcast → proof pipeline.
    ///
    /// Pass [`ASSET_LOCK_FUNDING_SOURCES`] with
    /// [`AssetLockBuildAmount::DrainAll`] to drain BIP44, BIP32 and every
    /// DashPay receiving account into one asset lock with no change output.
    ///
    /// * [`AssetLockBuildAmount::DrainAll`] requires a positive
    ///   `minimum_lock_duffs` floor (`Some(floor)` with `floor > 0`); `None` or
    ///   `Some(0)` is refused with [`PlatformWalletError::InvalidParameter`]
    ///   before touching wallet state. `DrainAll` is also refused with
    ///   [`PlatformWalletError::InvalidParameter`] for
    ///   [`AssetLockFundingType::IdentityRegistration`] and
    ///   [`AssetLockFundingType::IdentityInvitation`] because their required
    ///   balance depends on the registration's key count. For single-recipient
    ///   shielded (two-action bundle), single-output Platform-address, and
    ///   identity top-up drains, the pre-broadcast floor is raised to at least
    ///   the versioned DPP minimum needed to redeem that transition so small
    ///   drains cannot burn Core coins into an unredeemable lock. Callers
    ///   planning a larger redemption (more Platform-address outputs or
    ///   shielded actions) must pass a `minimum_lock_duffs` that covers it.
    ///   [`AssetLockFundingType::IdentityTopUpNotBound`] is refused here because
    ///   these entry points cannot name the identity the lock pays.
    ///   Shielded and Platform-address floors are priced under the network's
    ///   verified protocol version, and a shielded drain whose SDK and network fee
    ///   schedules differ is refused with
    ///   [`PlatformWalletError::ShieldedProtocolVersionMismatch`], both before any
    ///   input is reserved.
    /// * An empty `funding_sources` slice does **not** select zero sources:
    ///   key-wallet substitutes [`AccountTypePreference::DEFAULT`] (BIP44 and
    ///   BIP32 at `source_index`, without DashPay or CoinJoin), so `DrainAll`
    ///   with an empty slice drains those default accounts.
    /// * For exact forms (`Exact`, `ExactWithFeeCeiling`), the first source
    ///   supplies the change address (see
    ///   [`Self::build_asset_lock_transaction_with_funding`]).
    /// * `DrainAll` consumes the final (spendable, unreserved) inputs of the
    ///   selected sources, not necessarily every coin those accounts hold.
    /// * CoinJoin funding remains drain-only and unpooled (enforced by
    ///   key-wallet's builder).
    /// * Like [`Self::create_funded_asset_lock_proof`] and
    ///   [`Self::create_funded_asset_lock_proof_with_funding`], this is a
    ///   low-level `AssetLockManager` entry point: it passes no operation
    ///   context, shielded recipient, or pre-dispatch outpoint observer, so
    ///   the tracked lock row is persisted best-effort (durably before the
    ///   broadcast for an identity registration or top-up) and the outpoint is
    ///   returned only after proof resolution. A host-side intent journal
    ///   therefore does not hold the lock outpoint if the process exits
    ///   between broadcast and return, and recovery must reconcile from
    ///   tracked wallet state or a chain rescan. For shielded drains with
    ///   durable operation-ID tracking and recipient binding, use
    ///   `AssetLockFunding::DrainWalletBalance` (shielded-only, and requires a
    ///   persister advertising
    ///   [`PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS`], which
    ///   `SqlitePersister` does not advertise).
    pub async fn create_funded_asset_lock_proof_with_sources<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        let amount = resolve_public_drain_amount(amount, funding_type, &self.core.sdk)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        self.create_funded_asset_lock_proof_pooled(
            amount,
            funding_sources,
            source_index,
            funding_type,
            identity_index,
            None,
            None,
            signer,
            None,
            |_| {},
        )
        .await
    }

    /// [`Self::create_funded_asset_lock_proof_with_funding`] that reports the
    /// built lock's outpoint to `on_built` (see [`AssetLockBuiltObserver`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_funded_asset_lock_proof_with_funding_observed<
        S: ExtendedPubKeySigner,
    >(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        admission: Option<&NewLockAdmission<'_>>,
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        self.create_funded_asset_lock_proof_pooled(
            amount,
            &[AccountTypePreference::from(funding_account)],
            funding_account.account_index().get(),
            funding_type,
            identity_index,
            recipient,
            admission,
            signer,
            on_built,
            on_dispatch,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_funded_asset_lock_proof_pooled<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        admission: Option<&NewLockAdmission<'_>>,
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        let (path, out_point) = self
            .broadcast_funded_asset_lock_tracked_gated(
                amount,
                funding_sources,
                source_index,
                funding_type,
                identity_index,
                recipient,
                admission,
                signer,
                None,
                on_built,
                on_dispatch,
                None,
                None,
            )
            .await?;
        let proof = self
            .wait_for_funded_asset_lock_proof(&out_point, source_index)
            .await?;
        Ok((proof, path, out_point))
    }

    #[cfg(test)]
    pub(crate) async fn broadcast_funded_asset_lock<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        self.broadcast_funded_asset_lock_with_funding(
            AssetLockBuildAmount::Exact(amount_duffs),
            &ASSET_LOCK_FUNDING_SOURCES,
            account_index,
            funding_type,
            identity_index,
            signer,
            None,
        )
        .await
    }

    /// Funds and broadcasts an invitation's voucher lock. The invitation's
    /// entry (`terms`), the lock's `Built` row and its funding pool are stored
    /// in one durable changeset before the broadcast, so no voucher is ever
    /// sent that the wallet does not list, and the entry is removed only with
    /// that row.
    ///
    /// The caller already holds `held`'s generation lifecycle gate, from
    /// before it checked the generation until the link is made. The send runs
    /// under that permit instead of taking a second one: the gate is
    /// write-preferring, so a second take fails once a teardown queues behind
    /// the caller's permit. The teardown waits for the caller instead.
    pub(crate) async fn broadcast_invitation_lock_holding_gate<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        terms: InvitationTerms,
        signer: &S,
        held: HeldLifecycleGate<'_>,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        self.broadcast_funded_asset_lock_tracked_gated(
            AssetLockBuildAmount::Exact(amount_duffs),
            &ASSET_LOCK_FUNDING_SOURCES,
            account_index,
            AssetLockFundingType::IdentityInvitation,
            0,
            None,
            None,
            signer,
            None,
            None,
            |_| {},
            Some(held),
            Some(terms),
        )
        .await
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn broadcast_funded_asset_lock_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        self.broadcast_funded_asset_lock_with_operation(
            amount,
            funding_sources,
            source_index,
            funding_type,
            identity_index,
            signer,
            None,
            on_built,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_wallet_drain_asset_lock_proof<S: ExtendedPubKeySigner>(
        &self,
        account_index: u32,
        minimum_lock_duffs: Option<u64>,
        minimum_recipient_credits: Option<u64>,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        signer: &S,
        operation: &AssetLockOperationContext,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        self.require_wallet_drain_persistence()
            .map_err(PlatformWalletError::before_dispatch)?;
        let (path, out_point) = self
            .broadcast_funded_asset_lock_tracked(
                AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                &ASSET_LOCK_FUNDING_SOURCES,
                account_index,
                funding_type,
                identity_index,
                recipient,
                signer,
                Some((operation, minimum_recipient_credits)),
                on_built,
                on_dispatch,
            )
            .await?;
        let proof = self
            .wait_for_funded_asset_lock_proof(&out_point, account_index)
            .await?;
        Ok((proof, path, out_point))
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    async fn broadcast_funded_asset_lock_with_operation<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
        operation: Option<&AssetLockOperationContext>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        self.broadcast_funded_asset_lock_tracked(
            amount,
            funding_sources,
            source_index,
            funding_type,
            identity_index,
            None,
            signer,
            operation.map(|context| (context, None)),
            on_built,
            |_| {},
        )
        .await
    }

    /// Settles a build that is abandoned before it reached the broadcaster: the owner-guarded
    /// reservation is released across every contributing account and the in-broadcast fence comes
    /// down after it. The released verdict is recorded before the cleanup's first await, so a
    /// cancellation inside it still settles released — nothing was sent, and a pending-spend fence
    /// would wait for a spend that can never be observed. The caller drops the build→persist gate
    /// first.
    async fn abandon_unsent_build(
        &self,
        mut in_broadcast_pin: InBroadcastPin,
        funding_accounts: &[AccountType],
        tx: &Transaction,
        reservation_token: Option<key_wallet::ReservationToken>,
    ) {
        in_broadcast_pin.settle_released_on_drop();
        crate::wallet::reservations::release_reservation_after_rejected_broadcast(
            self.core.ledger(),
            funding_accounts,
            tx,
            reservation_token,
        )
        .await;
        in_broadcast_pin.settle_released();
    }

    /// Hand back the funding key index of a lock that provably never reached
    /// the network and can no longer be resumed: nothing was sent, and
    /// nothing on chain would ever mark the index used, so kept it would use
    /// up one of the account's few pre-generated addresses on every such exit,
    /// until none is left to build on. Only on the generation the build ran
    /// on, which a replacement wallet may since have built at this very
    /// index.
    ///
    /// An invitation's index goes back too, though its funding key becomes a
    /// bearer voucher: the key leaves the wallet only in a link, and a link is
    /// made only from a lock with a finality proof, never from one that did
    /// not reach the network.
    ///
    /// The stored used mark is cleared too
    /// ([`WalletPersister::release_unsent_pool_address`](crate::wallet::persister::WalletPersister::release_unsent_pool_address)),
    /// while the manager is still held, so no build can take the index in
    /// between. Kept stored, every such exit would move the account's next
    /// lock one address further after a restart, past the addresses a
    /// restore from the seed scans, and that lock would not be found again.
    /// A release that fails is only logged: the index is then skipped after a
    /// restart, as before, and nothing is lost that was sent.
    async fn hand_back_unsent_funding_index(
        &self,
        in_broadcast_pin: &InBroadcastPin,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        path: &DerivationPath,
        pool_stored: bool,
    ) {
        if let Ok(mut info) = self.core.write_info().await {
            if in_broadcast_pin.is_on(&info.generation) {
                let released = Self::release_discarded_funding_index(
                    &mut info.core_wallet,
                    funding_type,
                    identity_index,
                    path,
                );
                if let Some(released) = released.filter(|_| pool_stored) {
                    if let Err(error) = self.persister.release_unsent_pool_address(
                        &released.account_type,
                        released.pool_type,
                        released.index,
                        &released.address,
                    ) {
                        tracing::warn!(
                            account_type = ?released.account_type,
                            index = released.index,
                            %error,
                            "unsent funding index handed back in memory only; \
                             a restart will skip it"
                        );
                    }
                }
            }
        }
    }

    /// Stores the removal of an unsent lock's row before the caller releases the lock's inputs: a
    /// removal that is lost would bring the `Built` row back after a restart, resumable to its
    /// recipient, while the released inputs fund the user's next attempt, and the recipient would
    /// be paid twice. The `invitation` recorded with that row is removed in the same changeset.
    fn store_lock_removal(
        &self,
        removal: AssetLockChangeSet,
        invitation: Option<&InvitationEntry>,
    ) -> Result<(), PersistenceError> {
        self.persister.store(PlatformWalletChangeSet {
            asset_locks: Some(removal),
            invitations: invitation.map(|entry| InvitationChangeSet::remove(entry.out_point)),
            ..Default::default()
        })
    }

    /// An unbound identity top-up lock is built, and a recipient assigned,
    /// only for a backend that keeps the recipient and the lock's signing key
    /// across a restart
    /// ([`PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP`]). The recipient
    /// is not on chain, so a backend that loses it would reload the lock
    /// unassigned; it arrives beside the row in a separate write, so only an
    /// atomic changeset keeps a crash from committing one without the other;
    /// and the credit output's key index is recoverable only from the stored
    /// address pool. Checked before anything is built, reserved or assigned.
    pub(crate) fn require_identity_recipient_persistence(&self) -> WalletResult<()> {
        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP;
        if capabilities.contains(required) {
            Ok(())
        } else {
            Err(PlatformWalletError::Persistence(format!(
                "an unbound identity top-up requires persistence capabilities {:?}",
                capabilities.missing(required).names()
            )))
        }
    }

    fn require_a_writable_store_for_external_funding(&self) -> WalletResult<()> {
        if self.persister.refuses_writes() {
            return Err(PlatformWalletError::Persistence(
                "an external Platform-address funding requires a store that accepts writes: \
                 this one is open read-only"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// An external Platform-address funding is built only for a backend that
    /// keeps its recipients across a restart
    /// ([`PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING`]).
    /// Nothing on chain names the payee, so a backend that loses the record
    /// would reload the lock as an owned top-up, and a resume would refund
    /// the sender instead of paying the payee. A backend opened read-only
    /// declares what it can restore and stores nothing, so it is refused too.
    /// Checked before anything is built or reserved.
    pub(crate) fn require_platform_address_recipient_persistence(&self) -> WalletResult<()> {
        self.require_a_writable_store_for_external_funding()?;
        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING;
        if capabilities.contains(required) {
            Ok(())
        } else {
            Err(PlatformWalletError::Persistence(format!(
                "an external Platform-address funding requires persistence capabilities {:?}",
                capabilities.missing(required).names()
            )))
        }
    }

    /// A resumed external Platform-address funding is submitted only on a
    /// backend that can write the lock's row
    /// ([`PersistenceCapabilities::TRACKED_ASSET_LOCKS`]): reading the
    /// recipients back does not make the row's later `Consumed` status
    /// durable, and a backend that drops it would load the paid lock as
    /// pending after a restart. So would one opened read-only. Checked before
    /// anything is submitted.
    pub(crate) fn require_tracked_asset_lock_persistence(&self) -> WalletResult<()> {
        self.require_a_writable_store_for_external_funding()?;
        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::TRACKED_ASSET_LOCKS;
        if capabilities.contains(required) {
            Ok(())
        } else {
            Err(PlatformWalletError::Persistence(format!(
                "resuming an external Platform-address funding requires persistence \
                 capabilities {:?}",
                capabilities.missing(required).names()
            )))
        }
    }

    /// The build → persist → track → broadcast pipeline every funded lock
    /// goes through. `recipient` is who the lock will pay. For a shielded
    /// funding (Type 18, the Orchard address), an unbound identity top-up
    /// (the identity) and an external Platform-address funding (the
    /// recipient map) it is recorded on the row created here (see
    /// [`recorded_recipients`]), so it is exactly as durable before dispatch
    /// as `operation_id`: stored before the broadcast for a drain, and for a
    /// recipient the backend can record; best effort before it otherwise. The row
    /// itself is durable before the broadcast in those cases and for every lock
    /// that funds an identity ([`funds_identity_durably`]).
    ///
    /// An `IdentityInvitation` lock built here has its row but no invitation
    /// entry: only [`Self::broadcast_invitation_lock_holding_gate`] knows the
    /// terms an entry records.
    #[allow(clippy::too_many_arguments)]
    async fn broadcast_funded_asset_lock_tracked<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        signer: &S,
        drain: Option<(&AssetLockOperationContext, Option<u64>)>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        self.broadcast_funded_asset_lock_tracked_gated(
            amount,
            funding_sources,
            source_index,
            funding_type,
            identity_index,
            recipient,
            None,
            signer,
            drain,
            on_built,
            on_dispatch,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn broadcast_funded_asset_lock_tracked_gated<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        admission: Option<&NewLockAdmission<'_>>,
        signer: &S,
        drain: Option<(&AssetLockOperationContext, Option<u64>)>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
        held_gate: Option<HeldLifecycleGate<'_>>,
        invitation_terms: Option<InvitationTerms>,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        let source_index = asset_lock_child_index(source_index, "funding account index")?;
        let identity_index = asset_lock_child_index(identity_index, "identity index")?;
        let (operation, minimum_recipient_credits) = match drain {
            Some((context, minimum)) => (Some(context), minimum),
            None => (None, None),
        };
        if operation.is_some() {
            self.require_wallet_drain_persistence()
                .map_err(PlatformWalletError::before_dispatch)?;
        }
        let RecordedRecipients {
            shielded: shielded_recipient,
            identity: identity_recipient,
            platform_addresses: platform_address_recipients,
        } = recorded_recipients(funding_type, recipient)?;
        if identity_recipient.is_some() {
            self.require_identity_recipient_persistence()
                .map_err(PlatformWalletError::before_dispatch)?;
        }
        if platform_address_recipients.is_some() {
            self.require_platform_address_recipient_persistence()
                .map_err(PlatformWalletError::before_dispatch)?;
        }
        let amount = hold_top_up_to_minimum(funding_type, amount)?;
        // Serialize build→persist so a concurrent build cannot interleave its
        // pool snapshot with ours. The snapshot is collected under the build's
        // wallet-manager guard; without this serialization, build A's snapshot
        // (missing B's just-marked index) can be persisted AFTER B's,
        // rolling the durable used-index state back — after a restart the
        // next invitation would re-select B's index and re-export the same
        // bearer voucher key. Held through the store below and
        // dropped before the broadcast (only snapshot ordering needs
        // serializing; the UI's own single-flight guard is NOT sufficient —
        // a dismissed sheet's unstructured task keeps running).
        // Test-only occupancy gauge for the serialization gate (see
        // `build_serial_gate`). RAII so every exit path — including the
        // pre-broadcast aborts below — decrements.
        #[cfg(test)]
        struct GateGauge<'a>(&'a std::sync::atomic::AtomicUsize);
        #[cfg(test)]
        impl Drop for GateGauge<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        #[cfg(test)]
        let _gate_gauge = {
            self.operations
                .build_serial_gate
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            GateGauge(&self.operations.build_serial_gate)
        };
        // The build runs under its generation's lifecycle gate, taken without
        // waiting: a teardown queued for it refuses the build before anything
        // is reserved, and one queued after waits for the send. A caller that
        // holds the gate already (see `HeldLifecycleGate`) builds under its
        // permit: a second take would fail behind a teardown queued behind it.
        let gate_held_by_caller =
            held_gate.is_some_and(|held| Arc::ptr_eq(held.generation, self.core.generation()));
        let lifecycle = if gate_held_by_caller {
            None
        } else {
            Some(self.core.try_asset_lock_dispatch_guard().await?)
        };
        // Owned, so an abandoned build's settling task can carry it past a
        // cancelled caller.
        let build_persist_guard = Arc::clone(&self.operations.build_persist_serial)
            .lock_owned()
            .await;

        // Under the guard, so a lock another payment builds meanwhile is either tracked by now or
        // built only after this one is. Nothing is reserved yet.
        if let Some(admission) = admission {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            admission
                .refuse_beside_a_lock_built_since(&info)
                .map_err(PlatformWalletError::before_dispatch)?;
            // Only here does the slot stay as it is until the lock is tracked: the first look of
            // the rule may have taken in the identity an earlier lock registered at it.
            if funding_type == AssetLockFundingType::IdentityRegistration {
                refuse_a_new_lock_at_the_slot_of_an_identity(
                    &info,
                    &self.core.wallet_id,
                    identity_index.get(),
                )
                .map_err(PlatformWalletError::before_dispatch)?;
            }
        }

        let (tx, path, reservation_token, funding_accounts, in_broadcast_pin, funding_pools, fee) =
            self.build_asset_lock_transaction_fenced(
                amount,
                funding_sources,
                source_index,
                funding_type,
                identity_index,
                signer,
            )
            .await
            // Nothing is sent until the lock is built, whatever the variant alone would say.
            .map_err(PlatformWalletError::before_dispatch)?;

        let txid = tx.txid();
        let out_point = OutPoint::new(txid, 0);

        let locked_amount_duffs: u64 = match &tx.special_transaction_payload {
            Some(
                dashcore::blockdata::transaction::special_transaction::TransactionPayload::AssetLockPayloadType(p),
            ) => p.credit_outputs.iter().map(|o| o.value).sum(),
            _ => 0,
        };

        let (invitation, unrecordable) = match invitation_terms
            .map(|terms| terms.entry(out_point, &path, locked_amount_duffs))
            .transpose()
        {
            Ok(entry) => (entry, None),
            Err(error) => (None, Some(error)),
        };

        let abandon = input_cap_violation(&tx, self.core.sdk.version(), false)
            .or(unrecordable)
            .or_else(|| match amount {
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(minimum),
                } if locked_amount_duffs < minimum => {
                    Some(PlatformWalletError::AssetLockInsufficientFunds {
                        available: locked_amount_duffs,
                        required: minimum,
                    })
                }
                AssetLockBuildAmount::ExactWithFeeCeiling { max_fee_duffs, .. }
                    if fee > max_fee_duffs =>
                {
                    Some(PlatformWalletError::AssetLockFeeAboveCeiling {
                        fee_duffs: fee,
                        max_fee_duffs,
                    })
                }
                AssetLockBuildAmount::Exact(_)
                | AssetLockBuildAmount::ExactWithFeeCeiling { .. }
                | AssetLockBuildAmount::DrainAll { .. } => None,
            });
        if let Some(error) = abandon {
            {
                let mut in_broadcast_pin = in_broadcast_pin;
                in_broadcast_pin.settle_released_on_drop();
                crate::wallet::reservations::release_reservation_after_rejected_broadcast(
                    self.core.ledger(),
                    &funding_accounts,
                    &tx,
                    reservation_token,
                )
                .await;
                if let Ok(mut info) = self.core.write_info().await {
                    if in_broadcast_pin.is_on(&info.generation) {
                        Self::release_discarded_funding_index(
                            &mut info.core_wallet,
                            funding_type,
                            identity_index,
                            &path,
                        );
                    }
                }
                // The build→persist gate is held until the index is handed
                // back. Released earlier, a concurrent build could snapshot
                // every asset-lock funding pool with this index still used and
                // persist it, and a restart would restore it as used. Lock
                // order is the one every build takes: this gate, then the
                // manager.
                drop(build_persist_guard);
                in_broadcast_pin.settle_released();
                return Err(error);
            }
        }

        // Persist the funding account's address pool now that the build marked
        // its index used. These asset-lock accounts fund OP_RETURN-payload
        // credit outputs that never appear as on-chain UTXOs, so SPV can never
        // rediscover the used index — the persisted pool is the only thing that
        // carries `funding_index` across a restart.
        // For a lock whose row must be durable before it is sent the pool is
        // the only record of the credit output's key index, which a resume
        // after a restart needs to sign the funded transition: it is not
        // stored here but in the same durable changeset as that row (below),
        // so the two reach disk together or not at all. For an INVITATION that
        // write is also a security gate: the voucher key is exported into a
        // bearer link, so a failed persist would let the next restart reuse
        // this index/key.
        // Aborting BEFORE broadcast is harmless (no tx on the wire); the other
        // asset-lock accounts keep their keys on-device, so they stay best-effort.
        //
        // Those locks are the ones that fund an identity (see
        // `funds_identity_durably`) and an external Platform-address funding,
        // always: a crash after the broadcast would otherwise leave coins
        // locked with no row to resume them from. Whatever the backend
        // declares, one that refuses the row stops the send; the capability to
        // keep a recorded identity or Platform-address recipient was required
        // before the build. A shielded funding only where the backend can
        // record its recipient: a host without the capability keeps the
        // best-effort row every other funding has.
        let platform_address_recipients_recorded = platform_address_recipients.is_some();
        let funds_identity_or_external_address = operation.is_none()
            && (funds_identity_durably(funding_type) || platform_address_recipients_recorded);
        let row_must_be_durable = funds_identity_or_external_address
            || (operation.is_none()
                && shielded_recipient.is_some()
                && self
                    .persister
                    .persistence_capabilities()
                    .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS));
        let (funding_pools, row_funding_pools) = if row_must_be_durable {
            (Vec::new(), funding_pools)
        } else {
            (funding_pools, Vec::new())
        };
        let pool_must_be_durable = operation.is_some();
        let pools_stored = if funding_pools.is_empty() {
            Ok(())
        } else {
            let pools = PlatformWalletChangeSet {
                account_address_pools: funding_pools,
                ..Default::default()
            };
            if pool_must_be_durable {
                self.persister.store(pools)
            } else {
                self.persister.store_or_owe(pools)
            }
        };
        if let Err(e) = pools_stored {
            tracing::error!(error = %e, "failed to persist asset-lock funding index");
            if let Some(operation) = operation {
                operation.set(AssetLockOperationState::NotSent, None);
                drop(build_persist_guard);
                self.abandon_unsent_build(
                    in_broadcast_pin,
                    &funding_accounts,
                    &tx,
                    reservation_token,
                )
                .await;
                return Err(PlatformWalletError::Persistence(format!(
                    "drain funding indices could not be made durable before dispatch: {e}"
                )));
            }
        }

        let tracked = TrackedAssetLock {
            platform_address_recipients,
            operation_id: operation.map(|context| context.operation_id),
            out_point,
            transaction: tx.clone(),
            account_index: source_index.get(),
            funding_type,
            identity_index: identity_index.get(),
            amount: locked_amount_duffs,
            status: AssetLockStatus::Built,
            proof: None,
            shielded_recipient,
            identity_recipient,
            minimum_recipient_credits,
        };
        // A rejected lock's row is removed durably for a drain, for a lock
        // that funds an identity and for an external Platform-address funding:
        // a lost removal would let that row come back after a restart and be
        // resumed, paying a second time after the user funded another lock.
        // Every other row is removed best-effort (#6308).
        let removal_must_be_durable = operation.is_some() || funds_identity_or_external_address;
        // Put back if that durable removal fails (below). A drain's row is
        // not: its operation context recovers it.
        let kept_on_uncertain_removal = funds_identity_or_external_address.then(|| tracked.clone());
        if let Some(operation) = operation {
            operation.retain_checkpoint(tracked.clone());
            operation.set(AssetLockOperationState::Pending, Some(out_point));
            if let Some(on_built) = on_built {
                on_built(out_point);
            }
            let mut changeset = AssetLockChangeSet::default();
            changeset.asset_locks.insert(out_point, (&tracked).into());
            self.persister
                .store(PlatformWalletChangeSet {
                    asset_locks: Some(changeset),
                    ..Default::default()
                })
                .map_err(PlatformWalletError::persistence_failure(
                    "drain asset lock was not made durable before dispatch",
                ))?;
            self.track_asset_lock(tracked).await;
            operation.clear_checkpoint();
        } else if row_must_be_durable {
            if let Some(on_built) = on_built {
                on_built(out_point);
            }
            let mut changeset = AssetLockChangeSet::default();
            changeset.asset_locks.insert(out_point, (&tracked).into());
            // With the funding pool (see the pool gate above): a resume after
            // a restart signs with the key index it records. And with the
            // invitation's entry, so a kill at any point after this leaves
            // both the voucher and its entry, or neither.
            let durable = self.persister.store(PlatformWalletChangeSet {
                asset_locks: Some(changeset),
                account_address_pools: row_funding_pools,
                invitations: invitation.clone().map(InvitationChangeSet::record),
                ..Default::default()
            });
            if let Err(error) = durable {
                // A transient failure kept nothing of the row
                // ([`PersistenceErrorKind::Transient`]), so there is none to
                // remove, and the store may still be busy for a removal. After
                // any other failure the row may survive: a host without atomic
                // changesets can write the row and fail on its recipient
                // sidecar, and a restart would then surface a resumable row.
                // So its removal is stored before the inputs are released. If
                // that is refused, the row may outlive this call:
                // releasing its inputs would let the user's retry be funded
                // while a restart re-broadcasts the abandoned lock and pays
                // the recipient a second time. The reservation and the
                // in-broadcast fence then stay held, as for an uncertain
                // removal after a rejected broadcast. Once the removal is
                // durable nothing can send the lock, so its funding index is
                // handed back, before the build→persist gate is dropped.
                let nothing_kept = error.is_transient();
                let removal = if nothing_kept {
                    Ok(())
                } else {
                    self.store_lock_removal(
                        AssetLockChangeSet {
                            removed: [out_point].into(),
                            ..Default::default()
                        },
                        invitation.as_ref(),
                    )
                };
                // The row may have been written before its removal, and the wallet removed and
                // loaded again meanwhile: the replacement may then track the lock and resume it, so
                // nothing here may report the build abandoned. A load re-reads the store after the
                // wallet it replaces is gone, just before publishing, so once the removal is
                // durable a generation that is still the wallet's proves no replacement can hold
                // the row. Otherwise the outcome is unknown: the index, inputs and fence stay, as
                // on the send path's generation check.
                //
                // The check, the fence's verdict, the funding index's hand
                // back and the build gate's release run in a task of their
                // own, which owns the pin and the gate: a caller cancelled
                // while the manager lock waits must not drop the pin with its
                // default pending verdict for a lock that is durably gone
                // from a wallet still current, which nothing would ever
                // clear, nor leave the unsent lock's funding index marked
                // used.
                let Some((in_broadcast_pin, still_current)) = self
                    .settle_abandoned_build(
                        in_broadcast_pin,
                        removal.is_ok(),
                        build_persist_guard,
                        AbandonedFunding {
                            funding_type,
                            identity_index,
                            path: path.clone(),
                            pool_stored: !nothing_kept,
                        },
                    )
                    .await
                else {
                    // The runtime shut down and cancelled the task: its pin
                    // dropped with the verdict pending, so the inputs stay
                    // reserved, as for any outcome not known.
                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                        format!(
                            "asset lock {out_point} was not sent, but the runtime shut \
                             down while its abandoned row was being settled, so its \
                             outcome is unknown and its inputs stay reserved: {error}"
                        ),
                    ));
                };
                let unstored = if identity_recipient.is_some() {
                    "identity recipient"
                } else if platform_address_recipients_recorded {
                    "Platform-address recipient"
                } else if shielded_recipient.is_some() {
                    "shielded recipient"
                } else {
                    "row"
                };
                if let Err(removal_error) = removal {
                    tracing::warn!(
                        %out_point,
                        %error,
                        %removal_error,
                        "abandoned asset lock's row may survive; keeping its inputs reserved"
                    );
                    in_broadcast_pin.settle_pending_spend();
                    // Not `Persistence`, which the exit below returns once the
                    // row is gone and the inputs are free, so a retry is safe:
                    // here a retry funded from other coins would pay the
                    // recipient a second time when a restart resumes the row.
                    // The unknown outcome says what holds: do not retry,
                    // reconcile (resume or let the row settle) first.
                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                        format!(
                            "asset lock {out_point} was not sent, but its {unstored} \
                             was not made durable before dispatch and the abandoned row's \
                             removal was not made durable ({removal_error}), so a restart \
                             may still resume it and its inputs stay reserved: {error}"
                        ),
                    ));
                }
                if !still_current {
                    tracing::warn!(
                        %out_point,
                        %error,
                        "wallet removed while an unsent asset lock's row was abandoned; \
                         its outcome is unknown"
                    );
                    in_broadcast_pin.settle_pending_spend();
                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                        format!(
                            "asset lock {out_point} was not sent by this call, but its {unstored} \
                             was not made durable before dispatch and wallet {} was \
                             removed meanwhile, so a wallet now under that id may have \
                             restored the lock and may still send it; resume it instead of \
                             funding another: {error}",
                            hex::encode(self.core.wallet_id)
                        ),
                    ));
                }
                self.abandon_unsent_build(
                    in_broadcast_pin,
                    &funding_accounts,
                    &tx,
                    reservation_token,
                )
                .await;
                return Err(PlatformWalletError::AssetLockAbandonedBeforeSend {
                    out_point,
                    reason: format!("its {unstored} was not made durable before dispatch: {error}"),
                    retryable: error.is_reissuable(),
                });
            }
            self.track_asset_lock(tracked).await;
            self.core.outbox.reached(Stage::LockRowStored);
        } else {
            let cs_built = self.track_asset_lock(tracked).await;
            if cs_built.asset_locks.contains_key(&out_point) {
                if let Some(on_built) = on_built {
                    on_built(out_point);
                }
            }
            self.queue_asset_lock_changeset(cs_built);
        }
        drop(build_persist_guard);

        tracing::debug!(
            %txid,
            row_durable = row_must_be_durable,
            "Asset lock tracked as Built; broadcasting."
        );

        // The gate admitted the build, so no teardown can complete before
        // the send; the generation is checked again anyway, since a stale
        // handle must never push a removed wallet's transaction.
        if !self.core.is_current_generation().await {
            // Nothing was sent by this call, but the outcome is unknown, never
            // a retry-safe removal: the row was published (and possibly
            // stored) before the gate, so a resume may have sent it already,
            // a wallet re-created under this id may have restored it, or a
            // load may be about to publish it from the store. The row and the
            // in-broadcast fence stay; the caller resumes this outpoint (or
            // lets the row settle) instead of retrying.
            drop(lifecycle);
            in_broadcast_pin.settle_pending_spend();
            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                format!(
                    "asset lock {out_point} was not sent by this call: wallet {} was removed \
                     (or was being removed) before the send, and the lock may still be sent by \
                     a resume or by the \
                     wallet now under that id, so its row and inputs stay; resume it instead \
                     of funding another",
                    hex::encode(self.core.wallet_id)
                ),
            ));
        }
        on_dispatch(out_point);
        let broadcast_outcome = self.core.send(&tx).await;
        // On an error the gate stays held through the cleanup below (every
        // arm returns): a teardown that completed in between could otherwise
        // hand the outpoint to a wallet re-created under this id, whose
        // resume the cleanup's claim check would not see.
        if let Err(e) = broadcast_outcome {
            if e.frees_inputs() {
                let superseded = matches!(e, BroadcastError::Superseded { .. });
                let mut cs_untrack = self.untrack_asset_lock(&out_point).await;
                // The sweep that tells the send it lost also drops the row, from another task: a
                // row already gone is as good as removed here, and still has the cleanup to come.
                if superseded && self.tracked_resume_metadata(&out_point).await.is_none() {
                    cs_untrack.removed.insert(out_point);
                }
                let removed_built_row = cs_untrack.removed.contains(&out_point);
                // The row of a drain, of a lock funding an identity and of an
                // external Platform-address funding is removed durably (see
                // `removal_must_be_durable`): the retry verdict is given only
                // once the removal is durable.
                if removed_built_row && removal_must_be_durable {
                    let kind = match funding_type {
                        _ if operation.is_some() => "drain",
                        AssetLockFundingType::IdentityRegistration => "identity registration",
                        AssetLockFundingType::IdentityTopUp
                        | AssetLockFundingType::IdentityTopUpNotBound => "identity top-up",
                        AssetLockFundingType::IdentityInvitation => "invitation",
                        AssetLockFundingType::AssetLockAddressTopUp => "Platform-address funding",
                        AssetLockFundingType::AssetLockShieldedAddressTopUp => "asset lock",
                    };
                    if let Err(error) = self.store_lock_removal(cs_untrack, invitation.as_ref()) {
                        // The removal is not stored.
                        //
                        // The row may come back after a restart, so the inputs
                        // stay reserved and fenced, and the outcome is unknown
                        // rather than a retry-safe rejection: a retry funded
                        // from other coins could pay twice.
                        //
                        // A drain's row stays out of memory: a generic resume
                        // must never dispatch it, and its operation context,
                        // still `Pending` with this outpoint, recovers it.
                        // Any other row here (a lock funding an identity, an
                        // external Platform-address funding) is stored durably
                        // again, as at its build (a resume may send it at once,
                        // and a recorded recipient exists nowhere else), with its
                        // invitation's entry if it has one, then put
                        // back, `Built`: the unknown outcome's "resume this
                        // outpoint" finds it, a resume re-broadcasts it
                        // (`Rejected` with the production broadcaster means
                        // only that this send never left the device) and pays
                        // its recipient once, and the fence ends on its spend.
                        // If the store fails too, or the wallet was replaced
                        // meanwhile (the generation check in
                        // `track_asset_lock`), it stays out.
                        //
                        // A lock that lost its input stays out as well: no
                        // resume can send it.
                        let kept = match kept_on_uncertain_removal.filter(|_| !superseded) {
                            Some(row) => {
                                let mut again = AssetLockChangeSet::default();
                                again.asset_locks.insert(out_point, (&row).into());
                                let restored = self
                                    .persister
                                    .store(PlatformWalletChangeSet {
                                        asset_locks: Some(again),
                                        invitations: invitation.map(InvitationChangeSet::record),
                                        ..Default::default()
                                    })
                                    .is_ok();
                                restored
                                    && self
                                        .track_asset_lock(row)
                                        .await
                                        .asset_locks
                                        .contains_key(&out_point)
                            }
                            None => false,
                        };
                        return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                            if kept {
                                format!(
                                    "asset lock {out_point} was rejected at broadcast, but the \
                                     removal of its {kind} row could not be made durable, so \
                                     the row is kept, `Built`, with its inputs reserved: resume \
                                     this outpoint rather than funding another: {error}"
                                )
                            } else {
                                format!(
                                    "asset lock {out_point} was rejected at broadcast, but the \
                                     removal of its {kind} row could not be made durable, so the \
                                     row may survive a restart and its inputs stay reserved: \
                                     {error}"
                                )
                            },
                        ));
                    }
                } else {
                    self.queue_asset_lock_changeset(cs_untrack);
                }
                if removed_built_row {
                    if let Some(operation) = operation {
                        operation.set(AssetLockOperationState::NotSent, None);
                    }
                    let mut in_broadcast_pin = in_broadcast_pin;
                    in_broadcast_pin.settle_released_on_drop();
                    crate::wallet::reservations::release_reservation_after_rejected_broadcast(
                        self.core.ledger(),
                        &funding_accounts,
                        &tx,
                        reservation_token,
                    )
                    .await;
                    // Rejected, and its row durably gone: nothing can send the
                    // lock, so its funding index goes back too. Only after a
                    // durable removal (a drain, a lock that funds an identity,
                    // an external Platform-address funding): every other
                    // lock's removal is best effort (#6308), so its row may come
                    // back after a restart, and
                    // a handed-back index would let the next lock share its
                    // funding address. Those keep the index used.
                    //
                    // Under the build→persist gate, as on the pre-broadcast
                    // exits: a build that ran while this lock was out
                    // snapshotted every funding pool with the index still
                    // used, and stores that snapshot before it lets the gate
                    // go. Released before that store, the index would be
                    // marked used again on disk and skipped after a restart.
                    // Lock order is the one every build takes: this gate,
                    // then the manager.
                    if removal_must_be_durable {
                        let build_persist_guard = self.operations.build_persist_serial.lock().await;
                        self.hand_back_unsent_funding_index(
                            &in_broadcast_pin,
                            funding_type,
                            identity_index,
                            &path,
                            true,
                        )
                        .await;
                        drop(build_persist_guard);
                    }
                    in_broadcast_pin.settle_released();
                } else {
                    in_broadcast_pin.settle_pending_spend();
                    // Without cleanup a definite rejection would falsely promise released
                    // inputs. Report an unknown outcome and keep the row resumable: a competing
                    // resume may already have dispatched it.
                    tracing::warn!(
                        %txid,
                        error = %e,
                        "asset lock broadcast was rejected, but resume state excludes \
                         cleanup of the same row; keeping the row and its funding \
                         reservation and reporting an unknown outcome rather than a \
                         definite rejection"
                    );
                    let unconfirmed =
                        PlatformWalletError::TransactionBroadcastUnconfirmed(format!(
                            "asset lock {out_point} stays tracked and reserved: the \
                         broadcast was rejected, but resume state excludes cleanup \
                         of the same row, so the transaction may be on the network \
                         or committed to dispatch: {e}"
                        ));
                    return Err(self.funded_lock_error(unconfirmed, Some(out_point)).await);
                }
            } else {
                in_broadcast_pin.settle_pending_spend();
                return Err(self.funded_lock_error(e.into(), Some(out_point)).await);
            }
            return Err(e.into());
        }
        self.core.outbox.reached(Stage::LockBroadcast);
        drop(lifecycle);
        in_broadcast_pin.settle_pending_spend();

        //    The gate is no longer held, so the wallet can be removed, or the
        //    row with it, before this write. The network has the lock by then:
        //    a row missing here is the unknown outcome, and a removed wallet's
        //    `WalletNotFound` is reported as maybe sent, never as nothing sent.
        let advanced = self
            .with_funded_lock(Some(out_point), async {
                match self
                    .advance_asset_lock_status_if(
                        &out_point,
                        |current| *current == AssetLockStatus::Built,
                        AssetLockStatus::Broadcast,
                        None,
                    )
                    .await
                {
                    Ok(advanced) => Ok(advanced),
                    Err(error) => Err(self
                        .after_acceptance(&out_point, "the send was recorded", error)
                        .await),
                }
            })
            .await?;
        if let Some(broadcast) = advanced {
            self.queue_changeset(broadcast);
        }

        Ok((path, out_point))
    }

    ///
    /// Every caller has had the lock accepted by the network, so a row
    /// missing from a wallet still current (or a failed lookup of it) here is
    /// reported as the unknown outcome
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`]. A removed or
    /// replaced wallet ends the wait with `WalletNotFound`, reported as maybe
    /// sent. A finality timeout and a confirmed use keep their own errors.
    pub(crate) async fn wait_for_funded_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> WalletResult<dpp::prelude::AssetLockProof> {
        self.with_funded_lock(Some(*out_point), async {
            match self
                .wait_for_accepted_asset_lock_proof(out_point, account_index)
                .await
            {
                Ok(proof) => Ok(proof),
                Err(error) => Err(self
                    .after_acceptance(out_point, "its proof was recorded", error)
                    .await),
            }
        })
        .await
    }

    /// Converts an error met after the network accepted `out_point`.
    ///
    /// A `WalletNotFound` or `AssetLockProofWait` once the lock's row is gone
    /// from a wallet still current becomes the unknown outcome
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`]: the lock is
    /// out, nothing tracked is left to resume, and a retry that funds another
    /// lock would pay twice. While the row is still tracked (a read that
    /// failed, say) the error is kept, and the funded-lock seam names the
    /// lock as held. A removed or replaced wallet keeps its `WalletNotFound`,
    /// which the funded-lock seam reports as maybe sent. Every other error is
    /// kept too.
    async fn after_acceptance(
        &self,
        out_point: &OutPoint,
        before: &str,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        // A removed or replaced wallet ends the wait with its own error.
        if !matches!(
            error,
            PlatformWalletError::WalletNotFound(_) | PlatformWalletError::AssetLockProofWait(_)
        ) || !self.core.is_current_generation().await
            || self.tracked_resume_metadata(out_point).await.is_some()
        {
            return error;
        }
        tracing::warn!(
            %out_point,
            %error,
            "asset lock accepted by the network, but its wallet or row was removed \
             before {before}"
        );
        PlatformWalletError::TransactionBroadcastUnconfirmed(format!(
            "asset lock {out_point} was sent, but wallet {} or its row was removed before \
             {before}; resume it instead of funding another: {error}",
            hex::encode(self.core.wallet_id)
        ))
    }

    async fn wait_for_accepted_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> WalletResult<dpp::prelude::AssetLockProof> {
        // 5. Wait for proof via SPV events. The 300s bound is an
        //    InstantSend-preference window, NOT a finality timeout: on
        //    expiry the resolver falls back to an unbounded ChainLock wait
        //    (`upgrade_to_chain_lock_proof(None)`), so a broadcast lock is
        //    never surfaced as "failed" just because IS was slow.
        let proof = self
            .wait_for_proof(out_point, Some(Duration::from_secs(300)))
            .await?;

        // 5b. If we got an IS-lock proof, check whether the transaction is
        // old enough that Platform might reject it. If so, upgrade to a
        // ChainLock proof proactively.
        let proof = self
            .validate_or_upgrade_proof(proof, account_index, out_point)
            .await?;

        // 6. Attach the proof and queue the row. The build left the row at
        //    `Broadcast`; a row that moved on meanwhile keeps what it holds.
        self.record_flow_proof(out_point, &AssetLockStatus::Broadcast, &proof)
            .await?;

        Ok(proof)
    }
}

/// The recipients the tracked row of a new lock records (see
/// [`recorded_recipients`]).
#[derive(Debug, Default, PartialEq)]
struct RecordedRecipients {
    shielded: Option<ShieldedRecipientRaw>,
    identity: Option<Identifier>,
    platform_addresses: Option<PlatformAddressRecipients>,
}

/// The recipients the tracked row of a new lock records.
///
/// - A shielded funding records its Orchard address when it has one.
/// - An unbound identity top-up must name the identity it pays: its credit
///   output is the next address of the wallet's unbound top-up account, so
///   nothing on chain names the identity, and a lock built without a record
///   could later be resumed into whichever identity a recovery passes.
/// - A bound top-up may name its identity, but records nothing: the account's
///   registration index already names it.
/// - A Platform-address funding records its recipient map when it pays
///   someone else (an external funding); an owned one names none.
/// - Every other pairing of a funding type and a recipient is refused, so a
///   recipient is never silently dropped.
fn recorded_recipients(
    funding_type: AssetLockFundingType,
    recipient: Option<AssetLockRecipient>,
) -> WalletResult<RecordedRecipients> {
    match (funding_type, recipient) {
        (
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            Some(AssetLockRecipient::Shielded(raw)),
        ) => Ok(RecordedRecipients {
            shielded: Some(raw),
            ..Default::default()
        }),
        (AssetLockFundingType::IdentityTopUpNotBound, Some(AssetLockRecipient::Identity(id))) => {
            Ok(RecordedRecipients {
                identity: Some(id),
                ..Default::default()
            })
        }
        (
            AssetLockFundingType::AssetLockAddressTopUp,
            Some(AssetLockRecipient::PlatformAddresses(recipients)),
        ) => Ok(RecordedRecipients {
            platform_addresses: Some(recipients),
            ..Default::default()
        }),
        (
            AssetLockFundingType::IdentityTopUpNotBound,
            None | Some(AssetLockRecipient::Shielded(_) | AssetLockRecipient::PlatformAddresses(_)),
        ) => Err(PlatformWalletError::InvalidParameter(
            "an unbound identity top-up lock must name the identity it pays".into(),
        )),
        (AssetLockFundingType::IdentityTopUp, Some(AssetLockRecipient::Identity(_)))
        | (_, None) => Ok(RecordedRecipients::default()),
        (
            funding_type,
            Some(
                recipient @ (AssetLockRecipient::Shielded(_)
                | AssetLockRecipient::Identity(_)
                | AssetLockRecipient::PlatformAddresses(_)),
            ),
        ) => Err(PlatformWalletError::InvalidParameter(format!(
            "a {funding_type:?} asset lock cannot record recipient {recipient:?}"
        ))),
    }
}

/// Whether a lock of this type, built outside a wallet drain, has its `Built`
/// row and funding pool made durable before the broadcast, and the row
/// removed durably after a definite rejection: the locks that register one of
/// the wallet's identities, top up any identity or fund an invitation.
/// Without the row, a crash after the broadcast would leave the coins locked
/// with nothing to resume, and an invitation with nothing to make its link
/// from.
fn funds_identity_durably(funding_type: AssetLockFundingType) -> bool {
    match funding_type {
        AssetLockFundingType::IdentityRegistration
        | AssetLockFundingType::IdentityTopUp
        | AssetLockFundingType::IdentityTopUpNotBound
        | AssetLockFundingType::IdentityInvitation => true,
        AssetLockFundingType::AssetLockAddressTopUp
        | AssetLockFundingType::AssetLockShieldedAddressTopUp => false,
    }
}

fn asset_lock_child_index(index: u32, name: &str) -> WalletResult<ChildIndex> {
    ChildIndex::new(index).map_err(|e| {
        PlatformWalletError::AssetLockTransaction(format!("Invalid {name} {index}: {e}"))
            .before_dispatch()
    })
}

/// A public `DrainAll` floor is priced under the network's verified protocol version, not the
/// SDK's own, so a pinned or lagging SDK cannot lock coins below the active redemption minimum.
async fn resolve_public_drain_amount(
    amount: AssetLockBuildAmount,
    funding_type: AssetLockFundingType,
    sdk: &Sdk,
) -> WalletResult<AssetLockBuildAmount> {
    let AssetLockBuildAmount::DrainAll { minimum_lock_duffs } = amount else {
        return Ok(amount);
    };
    let Some(caller_floor) = minimum_lock_duffs.filter(|&floor| floor > 0) else {
        return Err(PlatformWalletError::InvalidParameter(
            "DrainAll requires a positive minimum_lock_duffs floor".to_string(),
        ));
    };
    let effective_floor = match funding_type {
        AssetLockFundingType::AssetLockShieldedAddressTopUp => {
            let network_version =
                verified_network_version(|| sdk.network_protocol_version_now()).await?;
            let sdk_version = sdk.version();
            let num_actions = shield_from_asset_lock_num_actions(0);
            let lock_fee = PlatformWallet::lock_floor_fee(num_actions, None, network_version)?;
            if sdk_version.protocol_version != network_version.protocol_version
                && (sdk_version.dpp.methods.archive_fee.is_some()
                    || network_version.dpp.methods.archive_fee.is_some()
                    || PlatformWallet::lock_floor_fee(num_actions, None, sdk_version)? != lock_fee)
            {
                return Err(PlatformWalletError::ShieldedProtocolVersionMismatch {
                    sdk_version: sdk_version.protocol_version,
                    network_version: network_version.protocol_version,
                });
            }
            drain_lock_floor(Some(caller_floor), lock_fee)
        }
        AssetLockFundingType::AssetLockAddressTopUp => {
            let network_version =
                verified_network_version(|| sdk.network_protocol_version_now()).await?;
            let network_floor = minimum_address_funding_asset_lock_duffs(1, network_version)?;
            let sdk_floor = minimum_address_funding_asset_lock_duffs(1, sdk.version())?;
            caller_floor.max(network_floor).max(sdk_floor)
        }
        AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound => {
            caller_floor.max(min_top_up_duffs(0)?)
        }
        AssetLockFundingType::IdentityRegistration | AssetLockFundingType::IdentityInvitation => {
            return Err(PlatformWalletError::InvalidParameter(
                "DrainAll is not supported for identity registration or invitation locks because \
                 the required balance depends on the registration's key count; use key-aware \
                 identity funding or pass an Exact amount"
                    .to_string(),
            ));
        }
    };
    Ok(AssetLockBuildAmount::DrainAll {
        minimum_lock_duffs: Some(effective_floor),
    })
}

/// Preserve exact builder and selection shortfalls as `AssetLockInsufficientFunds`. No candidates
/// means zero available against the request (the configured floor for a drain, not its zero
/// placeholder). Unconfirmed funds are `AssetLockFundsAwaitingFinality`, not a shortfall. Other
/// errors retain the generic `AssetLockTransaction` form.
fn map_builder_error(e: AssetLockError, requested: u64) -> PlatformWalletError {
    match e {
        AssetLockError::Builder(
            BuilderError::InsufficientFunds {
                available,
                required,
            }
            | BuilderError::CoinSelection(SelectionError::InsufficientFunds {
                available,
                required,
            }),
        ) => PlatformWalletError::AssetLockInsufficientFunds {
            available,
            required,
        },
        AssetLockError::Builder(BuilderError::CoinSelection(SelectionError::NoUtxosAvailable)) => {
            PlatformWalletError::AssetLockInsufficientFunds {
                available: 0,
                required: requested,
            }
        }
        AssetLockError::Builder(BuilderError::TooManyInputs { count, max }) => {
            PlatformWalletError::AssetLockTooManyInputs {
                count,
                max,
                resumed: false,
            }
        }
        AssetLockError::Builder(BuilderError::FundsAwaitingFinality { waiting }) => {
            PlatformWalletError::AssetLockFundsAwaitingFinality { waiting }
        }
        other => {
            PlatformWalletError::AssetLockTransaction(format!("Asset lock builder failed: {other}"))
        }
    }
}

/// The funding of an abandoned build whose index is handed back once the
/// lock is durably gone from a wallet still current.
struct AbandonedFunding {
    funding_type: AssetLockFundingType,
    identity_index: ChildIndex,
    path: DerivationPath,
    /// Whether the store may hold the address as used.
    pool_stored: bool,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Whether an abandoned build's wallet is still on the pin's generation,
    /// read once the row's removal is durable (`removal_durable`), with the
    /// pin settled released and the build's funding index handed back when it
    /// is; the build gate is released after both. Runs in a task of its own
    /// that owns the pin and the gate, so cancelling the caller can neither
    /// leave the fence pending for a lock no wallet can send nor its funding
    /// index marked used: the task finishes, and the pin it then drops (or
    /// hands back) carries the verdict the read decided.
    ///
    /// `None` when the runtime cancelled the task (it is shutting down): the
    /// pin dropped with it, its verdict still pending. A panic in the task is
    /// resumed.
    async fn settle_abandoned_build(
        &self,
        mut pin: InBroadcastPin,
        removal_durable: bool,
        build_persist_guard: tokio::sync::OwnedMutexGuard<()>,
        funding: AbandonedFunding,
    ) -> Option<(InBroadcastPin, bool)> {
        let manager = self.shared_handle();
        let task = tokio::spawn(async move {
            let still_current = removal_durable
                && manager
                    .core
                    .read_info()
                    .await
                    .is_ok_and(|info| pin.is_on(&info.generation));
            if still_current {
                pin.settle_released_on_drop();
                manager
                    .hand_back_unsent_funding_index(
                        &pin,
                        funding.funding_type,
                        funding.identity_index,
                        &funding.path,
                        funding.pool_stored,
                    )
                    .await;
            }
            drop(build_persist_guard);
            (pin, still_current)
        });
        match task.await {
            Ok(settled) => Some(settled),
            Err(join_error) if join_error.is_panic() => {
                std::panic::resume_unwind(join_error.into_panic())
            }
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests;
