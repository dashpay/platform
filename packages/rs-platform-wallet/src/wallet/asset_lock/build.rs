//! Asset lock transaction building, durability gating, and broadcast pipeline.

use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Address as DashAddress, OutPoint, Transaction, TxOut};
use dpp::prelude::AssetLockProof;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::{
    AssetLockCreditKeys, AssetLockError, AssetLockFundingAccount, AssetLockFundingType,
    CreditOutputFunding,
};
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionError;
use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;
use key_wallet::wallet::managed_wallet_info::transaction_builder::BuilderError;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::ReservationToken;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::{
    account_address_pool_entries, AccountAddressPoolEntry, AccountRegistrationEntry,
    AssetLockChangeSet, PersistenceCapabilities, PersistenceError, PlatformWalletChangeSet,
    ShieldedRecipientRaw,
};
use crate::error::PlatformWalletError;
use crate::wallet::core::{InBroadcastPin, CORE_FEE_RATE_DUFFS_PER_KB};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::reservations::release_reservation_after_rejected_broadcast;
use crate::ASSET_LOCK_FUNDING_SOURCES;

use super::funding_account::funding_account_type;
use super::manager::AssetLockManager;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::{input_cap_violation, AssetLockOperationContext, AssetLockOperationState};

/// Synchronous observer invoked with a newly built lock's outpoint once signed
/// and before its row is persisted or broadcast. Must not block, panic, or call
/// back into the wallet (runs under `build_persist_serial`).
pub type AssetLockBuiltObserver<'a> = dyn Fn(OutPoint) + Send + Sync + 'a;

/// Amount semantics of a funded asset-lock build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockBuildAmount {
    /// Lock an exact amount in duffs; coin-selects inputs and returns change.
    Exact(u64),
    /// [`Self::Exact`] refusing a build whose Core miner fee exceeds
    /// `max_fee_duffs` (enforced only by the funded pipeline).
    ExactWithFeeCeiling {
        amount_duffs: u64,
        max_fee_duffs: u64,
    },
    /// Drain every final UTXO of the source account(s) (`Σ inputs − fee`),
    /// optionally enforcing a minimum drained value before tracking/broadcast.
    DrainAll { minimum_lock_duffs: Option<u64> },
}

/// Internal request unifying pooled, single-account, and wallet-drain builds.
pub(super) struct AssetLockBuildRequest<'a, 'b, S: ExtendedPubKeySigner> {
    pub(super) amount: AssetLockBuildAmount,
    pub(super) funding_sources: &'a [AccountTypePreference],
    pub(super) source_index: u32,
    pub(super) funding_type: AssetLockFundingType,
    pub(super) identity_index: u32,
    pub(super) shielded_recipient: Option<ShieldedRecipientRaw>,
    pub(super) signer: &'a S,
    pub(super) operation: Option<&'a AssetLockOperationContext>,
    pub(super) on_built: Option<&'a AssetLockBuiltObserver<'b>>,
}

/// Pre-dispatch persistence policy derived from the build request.
enum DurabilityPolicy<'a> {
    WalletDrain(&'a AssetLockOperationContext),
    DurableInvitationPool,
    DurableShieldedRecipient,
    BestEffort,
}

/// Signed transaction + resources held before broadcast is settled.
struct UnpublishedBuild {
    tx: Transaction,
    path: DerivationPath,
    reservation_token: Option<ReservationToken>,
    funding_accounts: Vec<AccountType>,
    in_broadcast_pin: InBroadcastPin,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Build a pooled exact-amount asset lock transaction without broadcasting.
    pub async fn build_asset_lock_transaction<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<(Transaction, DerivationPath), PlatformWalletError> {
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

    /// Build an unsent asset lock from explicit `funding_sources` and `amount`.
    /// Releases the in-broadcast fence on return (reservation stays held).
    #[allow(clippy::type_complexity)]
    pub async fn build_asset_lock_transaction_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<
        (
            Transaction,
            DerivationPath,
            Option<ReservationToken>,
            Vec<AccountType>,
        ),
        PlatformWalletError,
    > {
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

    /// Build an asset lock and atomically install its `InBroadcastPin` under the
    /// wallet-manager write guard. Caller must settle the returned pin on every exit.
    #[allow(clippy::type_complexity)]
    pub(crate) async fn build_asset_lock_transaction_fenced<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: ChildIndex,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        signer: &S,
    ) -> Result<
        (
            Transaction,
            DerivationPath,
            Option<ReservationToken>,
            Vec<AccountType>,
            InBroadcastPin,
            Vec<AccountAddressPoolEntry>,
            u64,
        ),
        PlatformWalletError,
    > {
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

        let mut wm = self.wallet_manager.write().await;
        let (wallet, info) = wm
            .get_wallet_mut_and_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

        if funding_type == AssetLockFundingType::IdentityTopUp {
            self.ensure_identity_topup_account(wallet, info, identity_index, signer)
                .await?;
        }

        let funding_address = Self::peek_next_funding_address(
            &mut info.core_wallet,
            funding_type,
            identity_index,
            &info.funding_issuance_floors,
        )?;

        let funding = CreditOutputFunding {
            output: TxOut {
                value: amount_duffs,
                script_pubkey: funding_address.script_pubkey(),
            },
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
                let required = match amount {
                    AssetLockBuildAmount::Exact(v)
                    | AssetLockBuildAmount::ExactWithFeeCeiling {
                        amount_duffs: v, ..
                    } => v,
                    AssetLockBuildAmount::DrainAll { minimum_lock_duffs } => {
                        minimum_lock_duffs.unwrap_or(0)
                    }
                };
                map_builder_error(e, required)
            })?;

        // Reject selection colliding with an in-flight broadcast fence; release
        // reservations and the discarded funding key index under the write guard.
        if let Some(outpoint) = info.generation.in_broadcast_conflict(&result.transaction) {
            for funding_account in &result.funding_accounts {
                if let Some(account) = info.core_wallet.accounts.funds_account(funding_account) {
                    match result.reservation_token {
                        Some(token) => {
                            account.release_reservation_if_owner(&result.transaction, token)
                        }
                        None => account.release_reservation(&result.transaction),
                    }
                }
            }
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

        let path = match result.keys {
            AssetLockCreditKeys::Public(mut keys) => {
                let (_pubkey, path) = keys.drain(..).next().ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Builder returned no credit-output keys".to_string(),
                    )
                })?;
                path
            }
            AssetLockCreditKeys::Private(_) => {
                return Err(PlatformWalletError::AssetLockTransaction(
                    "Builder returned Private keys; signer-driven path expected Public".to_string(),
                ));
            }
        };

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

    /// Peek at the next unused funding address without marking it used,
    /// refusing any index at or below `issuance_floors`.
    fn peek_next_funding_address(
        wallet_info: &mut ManagedWalletInfo,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        issuance_floors: &BTreeMap<AccountType, u32>,
    ) -> Result<DashAddress, PlatformWalletError> {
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
                        "Identity top-up account for index {identity_index} not found"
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
                "Failed to get next funding address: {e}"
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

    /// Hand back the funding-key index consumed by a build discarded before dispatch.
    fn release_discarded_funding_index(
        wallet_info: &mut ManagedWalletInfo,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        path: &DerivationPath,
    ) {
        let account_type = funding_account_type(funding_type, identity_index);
        for mut account in wallet_info.accounts.all_accounts_mut() {
            if account.managed_account_type().to_account_type() != account_type {
                continue;
            }
            for pool in account.managed_account_type_mut().address_pools_mut() {
                let Some(address) = pool
                    .addresses()
                    .values()
                    .find(|info| info.path == *path && info.is_used())
                    .map(|info| info.address.clone())
                else {
                    continue;
                };
                pool.unmark_used(&address);
                return;
            }
        }
    }

    /// Lazily derive, insert, and persist a per-index `IdentityTopUp` account
    /// (rolling back in-memory inserts if persistence fails).
    async fn ensure_identity_topup_account<S: ExtendedPubKeySigner>(
        &self,
        wallet: &mut Wallet,
        info: &mut PlatformWalletInfo,
        identity_index: ChildIndex,
        signer: &S,
    ) -> Result<(), PlatformWalletError> {
        let account_type = AccountType::IdentityTopUp {
            registration_index: identity_index,
        };

        let created_xpub_side = !wallet.accounts.contains_account_type(&account_type);
        if created_xpub_side {
            if !wallet.is_external_signable() {
                wallet.add_account(account_type, None).map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to derive identity top-up account for index {identity_index}: {e}"
                    ))
                })?;
            } else {
                let path = account_type.derivation_path(wallet.network);
                let account_xpub = signer.extended_public_key(&path).await.map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to derive identity top-up account xpub for index {identity_index} via signer: {e}"
                    ))
                })?;
                wallet
                    .add_account(account_type, Some(account_xpub))
                    .map_err(|e| {
                        PlatformWalletError::AssetLockTransaction(format!(
                            "Failed to add identity top-up account for index {identity_index}: {e}"
                        ))
                    })?;
            }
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
                        "Failed to register managed identity top-up account for index {identity_index}: {e}"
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
                    "Identity top-up account for index {identity_index} missing after insert"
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
            cs.account_address_pools = account_address_pool_entries(
                account_type,
                managed.managed_account_type().address_pools(),
            );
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
                "Failed to persist identity top-up account registration for index {identity_index}: {e}"
            )));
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
                account_address_pool_entries(
                    managed.managed_account_type().to_account_type(),
                    managed.managed_account_type().address_pools(),
                )
            })
            .collect()
    }

    fn persist_asset_lock_account_pools(
        &self,
        entries: Vec<AccountAddressPoolEntry>,
    ) -> Result<(), PersistenceError> {
        if entries.is_empty() {
            return Ok(());
        }
        self.persister.store(PlatformWalletChangeSet {
            account_address_pools: entries,
            ..Default::default()
        })
    }

    // -----------------------------------------------------------------------
    // Public & crate entry points (thin wrappers over `AssetLockBuildRequest`)
    // -----------------------------------------------------------------------

    /// Build, broadcast, and wait for a pooled exact-amount asset lock proof.
    pub async fn create_funded_asset_lock_proof<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<(AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        self.create_funded_asset_lock_proof_for(
            AssetLockBuildRequest {
                amount: AssetLockBuildAmount::Exact(amount_duffs),
                funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
                source_index: account_index,
                funding_type,
                identity_index,
                shielded_recipient: None,
                signer,
                operation: None,
                on_built: None,
            },
            |_| {},
        )
        .await
    }

    /// Build, broadcast, and wait for an asset lock proof funded from a single
    /// account (e.g. CoinJoin → Shielded drain).
    pub async fn create_funded_asset_lock_proof_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<(AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        let sources = [AccountTypePreference::from(funding_account)];
        self.create_funded_asset_lock_proof_for(
            AssetLockBuildRequest {
                amount,
                funding_sources: &sources,
                source_index: funding_account.account_index().get(),
                funding_type,
                identity_index,
                shielded_recipient: None,
                signer,
                operation: None,
                on_built: None,
            },
            |_| {},
        )
        .await
    }

    /// Broadcast half of [`Self::create_funded_asset_lock_proof`] (pooled).
    pub(crate) async fn broadcast_funded_asset_lock<S: ExtendedPubKeySigner>(
        &self,
        amount_duffs: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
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

    /// Funding-parameterized broadcast half of the funded asset-lock pipeline.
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
    ) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
        self.broadcast_funded_asset_lock_for(
            AssetLockBuildRequest {
                amount,
                funding_sources,
                source_index,
                funding_type,
                identity_index,
                shielded_recipient: None,
                signer,
                operation: None,
                on_built,
            },
            |_| {},
        )
        .await
    }

    /// Build, broadcast, and wait for a pooled wallet-drain asset lock proof.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_wallet_drain_asset_lock_proof<S: ExtendedPubKeySigner>(
        &self,
        account_index: u32,
        minimum_lock_duffs: Option<u64>,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
        signer: &S,
        operation: &AssetLockOperationContext,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> Result<(AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        self.require_wallet_drain_persistence()?;
        self.create_funded_asset_lock_proof_for(
            AssetLockBuildRequest {
                amount: AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
                source_index: account_index,
                funding_type,
                identity_index,
                shielded_recipient,
                signer,
                operation: Some(operation),
                on_built,
            },
            on_dispatch,
        )
        .await
    }

    /// Unified build → broadcast → proof pipeline invoked by `orchestration.rs`
    /// and the public wrappers above.
    pub(super) async fn create_funded_asset_lock_proof_for<S: ExtendedPubKeySigner>(
        &self,
        req: AssetLockBuildRequest<'_, '_, S>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> Result<(AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        let source_index = req.source_index;
        let (path, out_point) = self
            .broadcast_funded_asset_lock_for(req, on_dispatch)
            .await?;
        let proof = self
            .wait_for_funded_asset_lock_proof(&out_point, source_index)
            .await?;
        Ok((proof, path, out_point))
    }

    // -----------------------------------------------------------------------
    // Unified abandon & core build → persist → track → broadcast pipeline
    // -----------------------------------------------------------------------

    /// Settle an unsent or definitively rejected build: optionally mark the
    /// drain `NotSent`, arm release-on-drop, release UTXO reservations across
    /// all contributing accounts, optionally return the funding index while
    /// holding `build_persist_guard`, drop the guard, then release the fence.
    async fn abandon_unsent_build(
        &self,
        mut build: UnpublishedBuild,
        release_index: Option<(AssetLockFundingType, ChildIndex)>,
        operation: Option<&AssetLockOperationContext>,
        build_persist_guard: Option<tokio::sync::MutexGuard<'_, ()>>,
    ) {
        if let Some(op) = operation {
            op.set(AssetLockOperationState::NotSent, None);
        }
        build.in_broadcast_pin.settle_released_on_drop();
        release_reservation_after_rejected_broadcast(
            &self.wallet_manager,
            &self.wallet_id,
            &build.funding_accounts,
            &build.tx,
            build.reservation_token,
        )
        .await;
        if let Some((funding_type, identity_index)) = release_index {
            let mut wm = self.wallet_manager.write().await;
            if let Some((_, info)) = wm.get_wallet_mut_and_info_mut(&self.wallet_id) {
                if build.in_broadcast_pin.is_on(&info.generation) {
                    Self::release_discarded_funding_index(
                        &mut info.core_wallet,
                        funding_type,
                        identity_index,
                        &build.path,
                    );
                }
            }
        }
        drop(build_persist_guard);
        build.in_broadcast_pin.settle_released();
    }

    async fn broadcast_funded_asset_lock_for<S: ExtendedPubKeySigner>(
        &self,
        req: AssetLockBuildRequest<'_, '_, S>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
        let source_index = asset_lock_child_index(req.source_index, "funding account index")?;
        let identity_index = asset_lock_child_index(req.identity_index, "identity index")?;
        if req.operation.is_some() {
            self.require_wallet_drain_persistence()?;
        }

        #[cfg(test)]
        struct GateGauge<'a>(&'a AtomicUsize);
        #[cfg(test)]
        impl Drop for GateGauge<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        #[cfg(test)]
        let _gate_gauge = {
            self.build_serial_gate.fetch_add(1, Ordering::SeqCst);
            GateGauge(&self.build_serial_gate)
        };
        let build_persist_guard = self.build_persist_serial.lock().await;

        let (tx, path, reservation_token, funding_accounts, in_broadcast_pin, funding_pools, fee) =
            self.build_asset_lock_transaction_fenced(
                req.amount,
                req.funding_sources,
                source_index,
                req.funding_type,
                identity_index,
                req.signer,
            )
            .await?;

        let build = UnpublishedBuild {
            tx,
            path,
            reservation_token,
            funding_accounts,
            in_broadcast_pin,
        };
        let txid = build.tx.txid();
        let out_point = OutPoint::new(txid, 0);
        let locked_amount_duffs: u64 = match &build.tx.special_transaction_payload {
            Some(TransactionPayload::AssetLockPayloadType(p)) => {
                p.credit_outputs.iter().map(|o| o.value).sum()
            }
            _ => 0,
        };

        // Post-build validation: input cap, drain floor, and fee ceiling.
        let abandon =
            input_cap_violation(&build.tx, self.sdk.version(), false).or_else(|| {
                match req.amount {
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
                }
            });
        if let Some(error) = abandon {
            self.abandon_unsent_build(
                build,
                Some((req.funding_type, identity_index)),
                None,
                Some(build_persist_guard),
            )
            .await;
            return Err(error);
        }

        let durability = if let Some(op) = req.operation {
            DurabilityPolicy::WalletDrain(op)
        } else if req.funding_type == AssetLockFundingType::IdentityInvitation {
            DurabilityPolicy::DurableInvitationPool
        } else if req.shielded_recipient.is_some()
            && self
                .persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS)
        {
            DurabilityPolicy::DurableShieldedRecipient
        } else {
            DurabilityPolicy::BestEffort
        };

        // Persist funding account address pools (security gate for drains & invitations).
        let pool_result = match durability {
            DurabilityPolicy::WalletDrain(_) => self
                .persist_asset_lock_account_pools(funding_pools)
                .and_then(|()| self.persister.flush())
                .map_err(|e| e.to_string()),
            DurabilityPolicy::DurableInvitationPool => self
                .persister
                .store_durably(PlatformWalletChangeSet {
                    account_address_pools: funding_pools,
                    ..Default::default()
                })
                .map_err(|e| e.to_string()),
            DurabilityPolicy::DurableShieldedRecipient | DurabilityPolicy::BestEffort => self
                .persist_asset_lock_account_pools(funding_pools)
                .map_err(|e| e.to_string()),
        };
        if let Err(e) = pool_result {
            tracing::error!(error = %e, "failed to persist asset-lock funding index");
            match durability {
                DurabilityPolicy::WalletDrain(op) => {
                    drop(build_persist_guard);
                    self.abandon_unsent_build(build, None, Some(op), None).await;
                    return Err(PlatformWalletError::Persistence(format!(
                        "drain funding indices could not be made durable before dispatch: {e}"
                    )));
                }
                DurabilityPolicy::DurableInvitationPool => {
                    drop(build_persist_guard);
                    self.abandon_unsent_build(build, None, None, None).await;
                    return Err(PlatformWalletError::AssetLockTransaction(format!(
                        "aborted before broadcast: could not durably record the invitation \
                         funding index (broadcasting anyway would risk voucher-key reuse on \
                         restart): {e}"
                    )));
                }
                DurabilityPolicy::DurableShieldedRecipient | DurabilityPolicy::BestEffort => {}
            }
        }

        let tracked = TrackedAssetLock {
            operation_id: req.operation.map(|ctx| ctx.operation_id),
            out_point,
            transaction: build.tx.clone(),
            account_index: source_index.get(),
            funding_type: req.funding_type,
            identity_index: identity_index.get(),
            amount: locked_amount_duffs,
            status: AssetLockStatus::Built,
            proof: None,
            shielded_recipient: req.shielded_recipient,
        };

        // Persist & track the Built row according to durability policy.
        match durability {
            DurabilityPolicy::WalletDrain(op) => {
                op.retain_checkpoint(tracked.clone());
                op.set(AssetLockOperationState::Pending, Some(out_point));
                if let Some(on_built) = req.on_built {
                    on_built(out_point);
                }
                let mut changeset = AssetLockChangeSet::default();
                changeset.asset_locks.insert(out_point, (&tracked).into());
                self.persister
                    .store(PlatformWalletChangeSet {
                        asset_locks: Some(changeset),
                        ..Default::default()
                    })
                    .and_then(|()| self.persister.flush())
                    .map_err(|error| {
                        PlatformWalletError::Persistence(format!(
                            "drain asset lock was not made durable before dispatch: {error}"
                        ))
                    })?;
                self.track_asset_lock(tracked).await;
                op.clear_checkpoint();
            }
            DurabilityPolicy::DurableShieldedRecipient => {
                if let Some(on_built) = req.on_built {
                    on_built(out_point);
                }
                let mut changeset = AssetLockChangeSet::default();
                changeset.asset_locks.insert(out_point, (&tracked).into());
                if let Err(error) = self.persister.store_durably(PlatformWalletChangeSet {
                    asset_locks: Some(changeset),
                    ..Default::default()
                }) {
                    let removed = self.persister.withdraw_durably(PlatformWalletChangeSet {
                        asset_locks: Some(AssetLockChangeSet {
                            removed: [out_point].into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    });
                    drop(build_persist_guard);
                    match removed {
                        Ok(()) => {
                            self.abandon_unsent_build(build, None, None, None).await;
                            return Err(PlatformWalletError::Persistence(format!(
                                "shielded recipient was not made durable before dispatch: {error}"
                            )));
                        }
                        Err(removal) => {
                            tracing::error!(
                                %out_point,
                                %error,
                                %removal,
                                "unsent shielded funding row may be on disk and removal is not durable"
                            );
                            build.in_broadcast_pin.settle_pending_spend();
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                format!(
                                    "asset lock {out_point} was not sent, but its row may be on \
                                     disk and the removal of that row is not known to be, so a \
                                     restart may still resume it; its inputs stay reserved. \
                                     Shielded recipient was not made durable before dispatch: \
                                     {error}; removal: {removal}"
                                ),
                            ));
                        }
                    }
                }
                self.track_asset_lock(tracked).await;
            }
            DurabilityPolicy::DurableInvitationPool | DurabilityPolicy::BestEffort => {
                let cs_built = self.track_asset_lock(tracked).await;
                if cs_built.asset_locks.contains_key(&out_point) {
                    if let Some(on_built) = req.on_built {
                        on_built(out_point);
                    }
                }
                self.queue_asset_lock_changeset(cs_built);
            }
        }
        drop(build_persist_guard);

        tracing::debug!(%txid, "Asset lock tracked as Built; broadcasting.");
        on_dispatch(out_point);

        if let Err(e) = self.broadcaster.broadcast(&build.tx).await {
            if matches!(e, BroadcastError::Rejected { .. }) {
                let cs_untrack = self.untrack_asset_lock(&out_point).await;
                let removed_built_row = cs_untrack.removed.contains(&out_point);
                if req.operation.is_some() && removed_built_row {
                    if let Err(error) = self.persister.store(PlatformWalletChangeSet {
                        asset_locks: Some(cs_untrack),
                        ..Default::default()
                    }) {
                        return Err(PlatformWalletError::Persistence(format!(
                            "could not durably remove rejected drain asset lock: {error}"
                        )));
                    }
                    if let Err(error) = self.persister.flush() {
                        tracing::warn!(%out_point, %error, "rejected drain removed inline; flush notification failed");
                    }
                } else {
                    self.queue_asset_lock_changeset(cs_untrack);
                }
                if removed_built_row {
                    self.abandon_unsent_build(build, None, req.operation, None)
                        .await;
                    return Err(e.into());
                }
                build.in_broadcast_pin.settle_pending_spend();
                tracing::warn!(
                    %txid,
                    error = %e,
                    "broadcast rejected, but resume state excludes cleanup; keeping row and reservation"
                );
                let unconfirmed = PlatformWalletError::TransactionBroadcastUnconfirmed(format!(
                    "asset lock {out_point} stays tracked and reserved: the broadcast was \
                     rejected, but resume state excludes cleanup of the same row, so the \
                     transaction may be on the network or committed to dispatch: {e}"
                ));
                return Err(self.funded_lock_error(unconfirmed, Some(out_point)).await);
            }
            build.in_broadcast_pin.settle_pending_spend();
            return Err(self.funded_lock_error(e.into(), Some(out_point)).await);
        }
        build.in_broadcast_pin.settle_pending_spend();

        let advanced = self
            .with_funded_lock(
                Some(out_point),
                self.advance_asset_lock_status_if(
                    &out_point,
                    |current| *current == AssetLockStatus::Built,
                    AssetLockStatus::Broadcast,
                    None,
                ),
            )
            .await?;
        if let Some(cs_broadcast) = advanced {
            self.queue_asset_lock_changeset(cs_broadcast);
        }

        Ok((build.path, out_point))
    }

    /// Proof half of [`Self::create_funded_asset_lock_proof`]: wait for an
    /// InstantSend/ChainLock proof, proactively upgrade stale IS proofs, and
    /// attach the proof to the tracked row.
    pub(crate) async fn wait_for_funded_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        self.with_funded_lock(Some(*out_point), async {
            let proof = self
                .wait_for_proof(out_point, Some(Duration::from_secs(300)))
                .await?;
            let proof = self
                .validate_or_upgrade_proof(proof, account_index, out_point)
                .await?;
            let status = match &proof {
                AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
            };
            let cs_final = self
                .advance_asset_lock_status(out_point, status, Some(proof.clone()))
                .await?;
            self.queue_asset_lock_changeset(cs_final);
            Ok(proof)
        })
        .await
    }
}

fn asset_lock_child_index(index: u32, name: &str) -> Result<ChildIndex, PlatformWalletError> {
    ChildIndex::new(index).map_err(|e| {
        PlatformWalletError::AssetLockTransaction(format!("Invalid {name} {index}: {e}"))
    })
}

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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use dashcore::consensus::serialize;
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::Txid;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::bip32::ChildNumber;
    use key_wallet::managed_account::address_pool::AddressState;
    use key_wallet::transaction_checking::TransactionContext;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use key_wallet_manager::WalletManager;
    use tokio::sync::{Barrier, Notify, RwLock};

    use super::super::test_harness::{
        bip44_account_type, committed_lock_outpoints, removed_lock_outpoints,
        stored_lock_outpoints, tx_record, wallet_recording_persister, AssetLockHarness,
        HookedCoreTxPersister,
    };
    use super::*;
    use crate::changeset::{PersistenceErrorKind, PlatformWalletPersistence};
    use crate::manager::restore_account_address_pools;
    use crate::test_support::doubles::{mock_testnet_sdk, BroadcastOutcome, ScriptedBroadcaster};
    use crate::test_support::persisters::{GatedPersister, RecordingPersister};
    use crate::test_support::{
        funded_wallet_manager, funded_wallet_manager_dual_standard,
        funded_wallet_manager_with_contact, funded_wallet_manager_with_outputs,
        wallet_manager_with_registered_collateral, DurabilityTestPersister, FlushAnswer,
        WalletSigner,
    };
    use crate::util::lock_unpoisoned;
    use crate::wallet::address_pool_restore::{derive_through, MAX_RESTORE_GAP_FILL};
    use crate::wallet::asset_lock::AssetLockFunding;
    use crate::wallet::core::core_fee_rate;
    use crate::wallet::platform_wallet::WalletId;
    use crate::PaymentDelivery;

    async fn catch_up_past_reservation_ttl(
        wm: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
    ) {
        let mut wm = wm.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        let h = info.core_wallet.metadata.last_processed_height;
        info.core_wallet.metadata.last_processed_height = h.saturating_add(30);
    }

    async fn the_only_funded_outpoint(
        wm: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
    ) -> OutPoint {
        let wm = wm.read().await;
        let utxos: Vec<OutPoint> = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip44 0")
            .utxos
            .keys()
            .copied()
            .collect();
        assert_eq!(utxos.len(), 1);
        utxos[0]
    }

    async fn the_only_tracked_outpoint(
        wm: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
    ) -> OutPoint {
        let wm = wm.read().await;
        let locks = &wm
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks;
        assert_eq!(locks.len(), 1);
        *locks.keys().next().expect("one tracked lock")
    }

    async fn shielded_harness(
        persistence: Arc<dyn PlatformWalletPersistence>,
        broadcaster: Arc<ScriptedBroadcaster>,
    ) -> AssetLockHarness<ScriptedBroadcaster> {
        AssetLockHarness::funded_with(broadcaster, persistence).await
    }

    fn drain_req<'a, 'b>(
        signer: &'a WalletSigner,
        operation: Option<&'a AssetLockOperationContext>,
        on_built: Option<&'a AssetLockBuiltObserver<'b>>,
    ) -> AssetLockBuildRequest<'a, 'b, WalletSigner> {
        AssetLockBuildRequest {
            amount: AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
            source_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            shielded_recipient: None,
            signer,
            operation,
            on_built,
        }
    }

    fn shielded_recipient_req<'a>(
        signer: &'a WalletSigner,
    ) -> AssetLockBuildRequest<'a, 'a, WalletSigner> {
        AssetLockBuildRequest {
            amount: AssetLockBuildAmount::Exact(1_000_000),
            funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
            source_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            shielded_recipient: Some([7; 43]),
            signer,
            operation: None,
            on_built: None,
        }
    }

    /// Broadcaster coordinating build-rejection vs concurrent-resume interleavings.
    struct BarrierBroadcaster {
        calls: AtomicUsize,
        dispatched: Mutex<Vec<(Txid, bool)>>,
        at_broadcast: Arc<Barrier>,
        reject_gate: Arc<Barrier>,
        resume_parked: Arc<Barrier>,
        transport_gate: Arc<Barrier>,
        resume_sent: Option<Arc<Barrier>>,
        accept_resume: bool,
    }

    impl BarrierBroadcaster {
        fn new(accept_resume: bool, resume_sent: Option<Arc<Barrier>>) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                dispatched: Mutex::default(),
                at_broadcast: Arc::new(Barrier::new(2)),
                reject_gate: Arc::new(Barrier::new(2)),
                resume_parked: Arc::new(Barrier::new(2)),
                transport_gate: Arc::new(Barrier::new(2)),
                resume_sent,
                accept_resume,
            })
        }

        fn dispatched(&self) -> Vec<(Txid, bool)> {
            lock_unpoisoned(&self.dispatched).clone()
        }
    }

    #[async_trait]
    impl TransactionBroadcaster for BarrierBroadcaster {
        async fn broadcast(&self, tx: &Transaction) -> Result<Txid, BroadcastError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                self.at_broadcast.wait().await;
                self.reject_gate.wait().await;
                lock_unpoisoned(&self.dispatched).push((tx.txid(), false));
                return Err(BroadcastError::Rejected {
                    reason: "build broadcast rejected".into(),
                });
            }
            lock_unpoisoned(&self.dispatched).push((tx.txid(), self.accept_resume));
            if let Some(gate) = &self.resume_sent {
                gate.wait().await;
            }
            if self.accept_resume {
                Ok(tx.txid())
            } else {
                Err(BroadcastError::Rejected {
                    reason: "resume pre-dispatch rejection".into(),
                })
            }
        }

        async fn wait_until_ready(&self, _timeout: Duration) -> bool {
            self.resume_parked.wait().await;
            self.transport_gate.wait().await;
            true
        }
    }

    /// Signer pausing inside `sign_ecdsa` while the builder holds the wallet write lock.
    struct PausedSigner {
        inner: WalletSigner,
        resume: Notify,
    }

    #[async_trait]
    impl key_wallet::signer::Signer for PausedSigner {
        type Error = String;
        fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
            self.inner.supported_methods()
        }
        async fn sign_ecdsa(
            &self,
            path: &DerivationPath,
            sighash: [u8; 32],
        ) -> Result<
            (
                dashcore::crypto::ecdsa::EcdsaSignature,
                dashcore::crypto::ecdsa::EcdsaPublicKey,
            ),
            String,
        > {
            let sig = self.inner.sign_ecdsa(path, sighash).await?;
            self.resume.notified().await;
            Ok(sig)
        }
        async fn public_key(
            &self,
            path: &DerivationPath,
        ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, String> {
            self.inner.public_key(path).await
        }
    }

    #[async_trait]
    impl ExtendedPubKeySigner for PausedSigner {
        async fn extended_public_key(
            &self,
            path: &DerivationPath,
        ) -> Result<key_wallet::bip32::ExtendedPubKey, String> {
            self.inner.extended_public_key(path).await
        }
    }

    #[test]
    fn should_refuse_a_funding_key_below_a_row_the_restore_could_not_reach() {
        let wallet = Wallet::from_seed_bytes(
            [5u8; 64],
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet");
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
        let mut probe = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("invitation account")
            .managed_account_type_mut()
            .address_pools_mut()
            .remove(0)
            .clone();
        let far = probe.highest_generated().map_or(0, |h| h + 1) + MAX_RESTORE_GAP_FILL + 1;
        derive_through(&mut probe, &key_source, far).expect("derive");
        let mut row = probe.addresses()[&far].clone();
        row.state = AddressState::Used;

        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![AccountAddressPoolEntry {
                account_type: AccountType::IdentityInvitation,
                pool_type: probe.pool_type(),
                addresses: vec![row],
            }],
        );
        assert_eq!(
            stats.funding_issuance_floors,
            BTreeMap::from([(AccountType::IdentityInvitation, far)])
        );
        let account = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("invitation account");
        account.mark_address_used(&probe.addresses()[&0].address.clone());
        for pool in account.managed_account_type_mut().address_pools_mut() {
            pool.maintain_gap_limit(&key_source).expect("refill");
        }
        assert!(matches!(
            AssetLockManager::<ScriptedBroadcaster>::peek_next_funding_address(
                &mut info,
                AssetLockFundingType::IdentityInvitation,
                ChildIndex::ZERO,
                &stats.funding_issuance_floors,
            ),
            Err(PlatformWalletError::AssetLockTransaction(_))
        ));
    }

    #[test]
    fn coin_selection_shortfalls_map_to_typed_insufficient_funds() {
        assert!(matches!(
            map_builder_error(
                AssetLockError::Builder(BuilderError::CoinSelection(
                    SelectionError::NoUtxosAvailable
                )),
                12_345,
            ),
            PlatformWalletError::AssetLockInsufficientFunds {
                available: 0,
                required: 12_345,
            }
        ));
        assert!(matches!(
            map_builder_error(
                AssetLockError::Builder(BuilderError::CoinSelection(
                    SelectionError::InsufficientFunds {
                        available: 100,
                        required: 500,
                    }
                )),
                999,
            ),
            PlatformWalletError::AssetLockInsufficientFunds {
                available: 100,
                required: 500,
            }
        ));
        assert!(matches!(
            map_builder_error(
                AssetLockError::Builder(BuilderError::FundsAwaitingFinality { waiting: 600 }),
                999,
            ),
            PlatformWalletError::AssetLockFundsAwaitingFinality { waiting: 600 }
        ));
        assert!(matches!(
            map_builder_error(AssetLockError::WatchOnlyWallet, 42),
            PlatformWalletError::AssetLockTransaction(m) if m.starts_with("Asset lock builder failed: ")
        ));
    }

    #[tokio::test]
    async fn should_notify_speculation_before_network_acceptance() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let broadcaster = Arc::new(
            ScriptedBroadcaster::accepting().with_gate(Arc::clone(&entered), Arc::clone(&release)),
        );
        let (h, _p) = AssetLockHarness::funded_recording(Arc::clone(&broadcaster)).await;
        let observed = Arc::new(Mutex::new(None));
        let obs_clone = Arc::clone(&observed);

        let mut fut = Box::pin(h.manager.broadcast_funded_asset_lock_for(
            AssetLockBuildRequest {
                amount: AssetLockBuildAmount::Exact(1_000_000),
                funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
                source_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 0,
                shielded_recipient: None,
                signer: &h.signer,
                operation: None,
                on_built: None,
            },
            move |op| {
                *lock_unpoisoned(&obs_clone) = Some(op);
            },
        ));

        tokio::select! {
            _ = entered.notified() => {}
            res = &mut fut => panic!("should suspend in broadcast, got {res:?}"),
        }
        let op = lock_unpoisoned(&observed).expect("on_dispatch fired before broadcast resolved");
        assert_eq!(
            op,
            the_only_tracked_outpoint(&h.wallet_manager, h.wallet_id).await
        );

        release.notify_one();
        let (_, finished) = fut.await.expect("broadcast succeeds");
        assert_eq!(finished, op);
    }

    #[tokio::test]
    async fn a_suspended_asset_lock_fences_its_inputs_against_a_competing_build() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let broadcaster = Arc::new(
            ScriptedBroadcaster::accepting().with_gate(Arc::clone(&entered), Arc::clone(&release)),
        );
        let (h, _p) = AssetLockHarness::funded_recording(broadcaster).await;
        let coin = the_only_funded_outpoint(&h.wallet_manager, h.wallet_id).await;

        let mut first = Box::pin(h.manager.broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &h.signer,
        ));
        tokio::select! {
            _ = entered.notified() => {}
            res = &mut first => panic!("first build should pause in broadcast: {res:?}"),
        }

        // Advance height past reservation TTL so key-wallet sweeps the reservation;
        // the in-broadcast fence must still reject a competing build.
        catch_up_past_reservation_ttl(&h.wallet_manager, h.wallet_id).await;
        let second = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await;
        assert!(matches!(
            second,
            Err(PlatformWalletError::InputMidBroadcast { outpoint }) if outpoint == coin
        ));

        release.notify_one();
        first.await.expect("first build completes");
    }

    #[tokio::test]
    async fn undersized_drain_and_fee_ceiling_abandoned_before_broadcast() {
        let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
        let (h, p) = AssetLockHarness::funded_recording(Arc::clone(&broadcaster)).await;

        // 1. Undersized drain abandoned before tracking or broadcast; inputs released.
        let err = h
            .manager
            .broadcast_funded_asset_lock_with_funding(
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(u64::MAX),
                },
                &[AccountTypePreference::BIP44],
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &h.signer,
                None,
            )
            .await
            .expect_err("undersized drain");
        assert!(matches!(
            err,
            PlatformWalletError::AssetLockInsufficientFunds {
                required: u64::MAX,
                ..
            }
        ));
        assert_eq!(broadcaster.call_count(), 0);
        assert!(h.manager.list_tracked_locks().await.is_empty());
        assert!(stored_lock_outpoints(&p).is_empty());

        // 2. Fee above ceiling abandoned before broadcast; inputs released.
        let fee_err = h
            .manager
            .broadcast_funded_asset_lock_with_funding(
                AssetLockBuildAmount::ExactWithFeeCeiling {
                    amount_duffs: 1_000_000,
                    max_fee_duffs: 1,
                },
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
                None,
            )
            .await
            .expect_err("fee above ceiling");
        assert!(matches!(
            fee_err,
            PlatformWalletError::AssetLockFeeAboveCeiling {
                fee_duffs,
                max_fee_duffs: 1,
            } if fee_duffs > 1
        ));
        assert_eq!(broadcaster.call_count(), 0);

        // 3. Build-only form refuses ExactWithFeeCeiling.
        assert!(matches!(
            h.manager
                .build_asset_lock_transaction_with_funding(
                    AssetLockBuildAmount::ExactWithFeeCeiling {
                        amount_duffs: 1_000_000,
                        max_fee_duffs: 10_000,
                    },
                    &ASSET_LOCK_FUNDING_SOURCES,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &h.signer,
                )
                .await,
            Err(PlatformWalletError::InvalidParameter(_))
        ));

        // 4. Subsequent normal build still succeeds (inputs + funding index released).
        h.manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("released inputs can fund next build");
        assert_eq!(broadcaster.call_count(), 1);
    }

    #[tokio::test]
    async fn should_report_built_outpoint_before_persisting_and_across_outcomes() {
        let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let ev_store = Arc::clone(&events);
        let ev_bcast = Arc::clone(&events);
        let ev_obs = Arc::clone(&events);

        let broadcaster = Arc::new(ScriptedBroadcaster::accepting().with_probe(move |_| {
            lock_unpoisoned(&ev_bcast).push("broadcast");
        }));
        let persister = Arc::new(RecordingPersister::new().on_store(move |_, cs| {
            if let Some(locks) = &cs.asset_locks {
                let tag = match locks.asset_locks.values().next().map(|l| &l.status) {
                    Some(AssetLockStatus::Built) => "store_built",
                    Some(AssetLockStatus::Broadcast) => "store_broadcast",
                    _ => "store_lock",
                };
                lock_unpoisoned(&ev_store).push(tag);
            }
        }));
        let h = AssetLockHarness::funded_with(broadcaster, Arc::clone(&persister) as _).await;

        let reported = Arc::new(Mutex::new(Vec::new()));
        let rep = Arc::clone(&reported);
        let obs = move |op: OutPoint| {
            lock_unpoisoned(&ev_obs).push("on_built");
            lock_unpoisoned(&rep).push(op);
        };
        let (_, op) = h
            .manager
            .broadcast_funded_asset_lock_with_funding(
                AssetLockBuildAmount::Exact(1_000_000),
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
                Some(&obs),
            )
            .await
            .expect("ok");
        assert_eq!(*lock_unpoisoned(&reported), vec![op]);
        assert_eq!(
            *lock_unpoisoned(&events),
            vec!["on_built", "store_built", "broadcast", "store_broadcast"]
        );

        // MaybeSent & Rejected both report the built outpoint; abandoned build does not.
        for outcome in [
            BroadcastOutcome::MaybeSent("ambiguous".into()),
            BroadcastOutcome::Rejected("rejected".into()),
        ] {
            let b = Arc::new(ScriptedBroadcaster::with_default(outcome.clone()));
            let (h, _) = AssetLockHarness::funded_recording(b).await;
            let seen = Arc::new(Mutex::new(Vec::new()));
            let seen_c = Arc::clone(&seen);
            let obs = move |op: OutPoint| lock_unpoisoned(&seen_c).push(op);
            assert!(h
                .manager
                .broadcast_funded_asset_lock_with_funding(
                    AssetLockBuildAmount::Exact(1_000_000),
                    &ASSET_LOCK_FUNDING_SOURCES,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &h.signer,
                    Some(&obs),
                )
                .await
                .is_err());
            assert_eq!(lock_unpoisoned(&seen).len(), 1);
            let tracked = h.manager.list_tracked_locks().await;
            match outcome {
                BroadcastOutcome::MaybeSent(_) => assert_eq!(tracked.len(), 1),
                BroadcastOutcome::Rejected(_) => assert!(tracked.is_empty()),
                BroadcastOutcome::Ok => unreachable!(),
            }
        }

        // Abandoned build (undersized drain) never invokes on_built.
        let (h, _) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_c = Arc::clone(&seen);
        let obs = move |op: OutPoint| lock_unpoisoned(&seen_c).push(op);
        assert!(h
            .manager
            .broadcast_funded_asset_lock_with_funding(
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(u64::MAX),
                },
                &[AccountTypePreference::BIP44],
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &h.signer,
                Some(&obs),
            )
            .await
            .is_err());
        assert!(lock_unpoisoned(&seen).is_empty());
    }

    #[tokio::test]
    async fn should_report_lock_through_resolve_funding_for_wallet_and_account_drain() {
        for funding in [
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            AssetLockFunding::DrainAccountBalance {
                account: AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                minimum_lock_duffs: Some(1),
            },
        ] {
            let (h, _) =
                AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::rejecting("no")))
                    .await;
            let seen = Arc::new(Mutex::new(Vec::new()));
            let seen_c = Arc::clone(&seen);
            let obs = move |op: OutPoint| lock_unpoisoned(&seen_c).push(op);
            let _ = h
                .manager
                .resolve_funding_with_is_timeout_fallback(
                    funding,
                    AssetLockFundingType::AssetLockShieldedAddressTopUp,
                    0,
                    None,
                    &h.signer,
                    Some(&obs),
                )
                .await;
            assert_eq!(lock_unpoisoned(&seen).len(), 1);
        }
    }

    #[tokio::test]
    async fn drain_shortfall_reports_minimum_lock_floor_as_required() {
        let (h, _) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        // Drain all coins once so BIP44 has zero spendable UTXOs left.
        let _ = h
            .manager
            .build_asset_lock_transaction_with_funding(
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: None,
                },
                &[AccountTypePreference::BIP44],
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &h.signer,
            )
            .await
            .expect("first drain");
        let err = h
            .manager
            .build_asset_lock_transaction_with_funding(
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(77_777),
                },
                &[AccountTypePreference::BIP44],
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &h.signer,
            )
            .await
            .expect_err("empty account");
        assert!(matches!(
            err,
            PlatformWalletError::AssetLockInsufficientFunds {
                available: 0,
                required: 77_777,
            }
        ));
    }

    #[tokio::test]
    async fn broadcast_outcomes_persist_pools_untrack_rejected_and_keep_ambiguous() {
        // 1. Successful broadcast persists funding account used index.
        let (h, p) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let (_, op) = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &h.signer,
            )
            .await
            .expect("invitation broadcast");
        assert!(p.stored().iter().any(|(_, cs)| {
            cs.account_address_pools.iter().any(|pool| {
                pool.account_type == AccountType::IdentityInvitation
                    && pool
                        .addresses
                        .iter()
                        .any(|a| matches!(a.state, AddressState::Used))
            })
        }));
        assert_eq!(
            h.tracked(&op).await.expect("tracked").status,
            AssetLockStatus::Broadcast
        );

        // 2. Rejected broadcast untracks Built row, queues removal, and releases reservation.
        let (h, p) = AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::rejecting(
            "no peers",
        )))
        .await;
        let err = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect_err("rejected");
        assert!(matches!(err, PlatformWalletError::TransactionBroadcast(_)));
        assert!(h.manager.list_tracked_locks().await.is_empty());
        assert_eq!(removed_lock_outpoints(&p).len(), 1);
        h.manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("released inputs can be rebuilt");

        // 3. MaybeSent keeps reservation and Built row; error names no held lock.
        let (h, p) = AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::maybe_sent(
            "timeout",
        )))
        .await;
        let err = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect_err("maybe sent");
        assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(err.held_asset_lock(), None);
        assert_eq!(h.manager.list_tracked_locks().await.len(), 1);
        assert!(removed_lock_outpoints(&p).is_empty());
        assert!(matches!(
            h.manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &h.signer,
                )
                .await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ));
    }

    #[tokio::test]
    async fn rejected_broadcast_racing_concurrent_resume_and_finalized_row_not_downgraded() {
        // 1. Concurrent resume advances row to Broadcast before initial rejection -> keep row & inputs.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let wm_probe = Arc::clone(&wm);
        let broadcaster = Arc::new(ScriptedBroadcaster::rejecting("rejected").with_probe(
            move |tx| {
                let op = OutPoint::new(tx.txid(), 0);
                let mut guard = wm_probe.try_write().expect("unlocked during broadcast");
                guard
                    .get_wallet_info_mut(&wid)
                    .expect("wallet")
                    .tracked_asset_locks
                    .get_mut(&op)
                    .expect("row")
                    .status = AssetLockStatus::Broadcast;
            },
        ));
        let p = Arc::new(RecordingPersister::new());
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            broadcaster,
            Arc::clone(&p) as _,
        );
        let err = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect_err("unknown outcome");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));
        assert!(removed_lock_outpoints(&p).is_empty());
        assert_eq!(
            h.manager.list_tracked_locks().await[0].status,
            AssetLockStatus::Broadcast
        );

        // 2. Accepted broadcast does not downgrade a concurrently finalized row.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let wm_probe = Arc::clone(&wm);
        let broadcaster = Arc::new(ScriptedBroadcaster::accepting().with_probe(move |tx| {
            let op = OutPoint::new(tx.txid(), 0);
            let mut guard = wm_probe.try_write().expect("unlocked during broadcast");
            let lock = guard
                .get_wallet_info_mut(&wid)
                .expect("wallet")
                .tracked_asset_locks
                .get_mut(&op)
                .expect("row");
            lock.status = AssetLockStatus::ChainLocked;
            lock.proof = Some(super::super::test_harness::chain_proof(op, 50));
        }));
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            broadcaster,
            Arc::new(RecordingPersister::new()),
        );
        let (_, op) = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("ok");
        assert_eq!(
            h.tracked(&op).await.expect("row").status,
            AssetLockStatus::ChainLocked
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_invitation_builds_cannot_roll_back_used_index_snapshot() {
        let (wm, wid, _, signer) = funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[5_000_000, 5_000_000],
        )
        .await;
        let gated = Arc::new(GatedPersister::new(
            RecordingPersister::new().committing_inline(),
        ));
        let gate = gated.gate();
        gate.close();
        let h = Arc::new(AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            Arc::clone(&gated) as _,
        ));

        let h1 = Arc::clone(&h);
        let t1 = tokio::spawn(async move {
            h1.manager
                .broadcast_funded_asset_lock(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityInvitation,
                    0,
                    &h1.signer,
                )
                .await
        });
        let gate_wait = gate.clone();
        tokio::task::spawn_blocking(move || gate_wait.wait_for_held(1))
            .await
            .expect("first build at gate");

        let h2 = Arc::clone(&h);
        let t2 = tokio::spawn(async move {
            h2.manager
                .broadcast_funded_asset_lock(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityInvitation,
                    0,
                    &h2.signer,
                )
                .await
        });
        while h.manager.build_serial_gate.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        gate.open();

        let (p1, _) = t1.await.unwrap().expect("first invite");
        let (p2, _) = t2.await.unwrap().expect("second invite");
        assert_ne!(p1, p2);

        let pool_snapshots: Vec<usize> = gated
            .inner()
            .stored()
            .into_iter()
            .filter_map(|(_, cs)| {
                cs.account_address_pools
                    .into_iter()
                    .find(|p| p.account_type == AccountType::IdentityInvitation)
            })
            .map(|p| {
                p.addresses
                    .iter()
                    .filter(|a| matches!(a.state, AddressState::Used))
                    .count()
            })
            .collect();
        assert!(pool_snapshots.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*pool_snapshots.last().expect("snapshot"), 2);
    }

    #[tokio::test]
    async fn invitation_durability_gate_aborts_on_flush_failure_or_dropped_buffer() {
        // 1. Flush failure gates invitation, releases inputs, does not gate non-invitation.
        let p = Arc::new(RecordingPersister::new());
        p.fail_next_write(PersistenceErrorKind::Fatal);
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let h = shielded_harness(Arc::clone(&p) as _, Arc::clone(&b)).await;
        let err = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &h.signer,
            )
            .await
            .expect_err("invitation aborted");
        assert!(
            matches!(err, PlatformWalletError::AssetLockTransaction(m) if m.contains("aborted before broadcast"))
        );
        assert_eq!(b.call_count(), 0);
        // Non-invitation succeeds despite best-effort store/flush failure.
        h.manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("non-invitation succeeds on released inputs");
        assert_eq!(b.call_count(), 1);

        // 2. Dropped buffer aborts invitation and releases inputs for retry.
        let p = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::NONE,
        ));
        p.answer_flushes_with(FlushAnswer::FindsTheBufferDropped);
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let h = shielded_harness(Arc::clone(&p) as _, Arc::clone(&b)).await;
        assert!(h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &h.signer,
            )
            .await
            .is_err());
        assert_eq!(b.call_count(), 0);
        p.answer_flushes_with(FlushAnswer::Commits);
        h.manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &h.signer,
            )
            .await
            .expect("retry succeeds");
        assert_eq!(b.call_count(), 1);
    }

    #[tokio::test]
    async fn shielded_recipient_durability_gate_handles_drop_withdraw_and_unconfirmed_removal() {
        let caps = PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS;

        // 1. Dropped buffer -> withdraw_durably succeeds -> Persistence error & inputs released.
        let p = Arc::new(DurabilityTestPersister::buffered(caps));
        p.answer_flushes_with(FlushAnswer::FindsTheBufferDropped);
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let h = shielded_harness(Arc::clone(&p) as _, Arc::clone(&b)).await;
        // First flush drops buffer (row not durable); second flush (withdraw) commits.
        let p_rec = Arc::new(RecordingPersister::new().attesting(caps));
        p_rec.fail_next_write(PersistenceErrorKind::Fatal);
        let b2 = Arc::new(ScriptedBroadcaster::accepting());
        let h2 = shielded_harness(Arc::clone(&p_rec) as _, Arc::clone(&b2)).await;
        let err = h2
            .manager
            .broadcast_funded_asset_lock_for(shielded_recipient_req(&h2.signer), |_| {})
            .await
            .expect_err("row write failed, withdrawal succeeded");
        assert!(matches!(
            err,
            PlatformWalletError::Persistence(m) if m.contains("shielded recipient was not made durable")
        ));
        assert_eq!(b2.call_count(), 0);
        assert!(h2.manager.list_tracked_locks().await.is_empty());
        assert!(committed_lock_outpoints(&p_rec, &h2.wallet_id).is_empty());
        // Inputs released for retry.
        let (_, op) = h2
            .manager
            .broadcast_funded_asset_lock_for(shielded_recipient_req(&h2.signer), |_| {})
            .await
            .expect("retry succeeds");
        assert_eq!(b2.call_count(), 1);
        assert_eq!(
            h2.tracked(&op).await.unwrap().shielded_recipient,
            Some([7; 43])
        );

        // 2. Row flush fails AND withdrawal flush fails -> TransactionBroadcastUnconfirmed, inputs stay reserved & fenced.
        let p_rec = Arc::new(RecordingPersister::new().attesting(caps));
        p_rec.fail_next_write(PersistenceErrorKind::Transient);
        p_rec.fail_next_write(PersistenceErrorKind::Fatal);
        let b3 = Arc::new(ScriptedBroadcaster::accepting());
        let h3 = shielded_harness(Arc::clone(&p_rec) as _, Arc::clone(&b3)).await;
        let err = h3
            .manager
            .broadcast_funded_asset_lock_for(shielded_recipient_req(&h3.signer), |_| {})
            .await
            .expect_err("unconfirmed removal");
        assert!(matches!(
            err,
            PlatformWalletError::TransactionBroadcastUnconfirmed(m) if m.contains("a restart may still resume it")
        ));
        assert_eq!(b3.call_count(), 0);
        assert!(h3.manager.list_tracked_locks().await.is_empty());
        // Inputs still reserved/fenced so rebuild fails with insufficient funds.
        assert!(matches!(
            h3.manager
                .broadcast_funded_asset_lock_for(shielded_recipient_req(&h3.signer), |_| {})
                .await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ));

        // 3. Dropped buffer on DurabilityTestPersister -> fails row durability and withdrawal.
        let err = h
            .manager
            .broadcast_funded_asset_lock_for(shielded_recipient_req(&h.signer), |_| {})
            .await
            .expect_err("dropped buffer");
        assert!(matches!(
            err,
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));
        assert_eq!(b.call_count(), 0);
    }

    #[tokio::test]
    async fn generic_resume_refuses_invitation_voucher_locks() {
        let (h, _) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let (_, op) = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &h.signer,
            )
            .await
            .expect("broadcast invite");
        let err = h
            .manager
            .resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: op,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::IdentityRegistration,
                0,
                None,
                &h.signer,
                None,
            )
            .await
            .err()
            .expect("generic resume must refuse invitation voucher");
        assert!(matches!(
            err,
            PlatformWalletError::AssetLockFundingMismatch {
                actual_funding_type: AssetLockFundingType::IdentityInvitation,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn pooled_asset_lock_spans_standard_and_dashpay_and_releases_all_on_rejection() {
        // 1. Spans BIP44 + BIP32.
        let (wm, wid, _, signer) =
            funded_wallet_manager_dual_standard(&[600_000], &[600_000]).await;
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            Arc::new(RecordingPersister::new()),
        );
        let (_, op) = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("pooled across BIP44 + BIP32");
        assert!(h.tracked(&op).await.unwrap().transaction.input.len() >= 2);

        // 2. Spends DashPay contact-receiving funds.
        let (wm, wid, _, signer, _) =
            funded_wallet_manager_with_contact(&[500_000], &[700_000]).await;
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            Arc::new(RecordingPersister::new()),
        );
        h.manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("pooled DashPay contact funds");

        // 3. Rejected pooled broadcast releases every contributing account.
        let (wm, wid, _, signer) =
            funded_wallet_manager_dual_standard(&[600_000], &[600_000]).await;
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::rejecting("rejected")),
            Arc::new(RecordingPersister::new()),
        );
        assert!(h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .is_err());
        h.manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("all contributing accounts released");
    }

    #[tokio::test]
    async fn resume_dispatch_claim_excludes_and_releases_rejection_cleanup() {
        // 1. Parked resume excludes rejection cleanup, keeping row and inputs reserved.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let b = BarrierBroadcaster::new(true, None);
        let p = Arc::new(RecordingPersister::new());
        let h = Arc::new(AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            Arc::clone(&wm),
            wid,
            signer,
            Arc::clone(&b),
            Arc::clone(&p) as _,
        ));
        let build = {
            let h = Arc::clone(&h);
            async move {
                h.manager
                    .create_funded_asset_lock_proof(
                        1_000_000,
                        0,
                        AssetLockFundingType::IdentityRegistration,
                        0,
                        &h.signer,
                    )
                    .await
            }
        };
        let coord = async {
            b.at_broadcast.wait().await;
            let op = the_only_tracked_outpoint(&wm, wid).await;
            let resume = tokio::spawn({
                let h = Arc::clone(&h);
                async move {
                    h.manager
                        .resume_asset_lock(&op, Some(Duration::from_millis(1)))
                        .await
                }
            });
            b.resume_parked.wait().await;
            b.reject_gate.wait().await;
            (op, resume)
        };
        let (build_res, (op, resume)) = tokio::join!(build, coord);
        assert_eq!(
            build_res.as_ref().err().and_then(|e| e.held_asset_lock()),
            None
        );
        assert!(matches!(
            build_res.as_ref().map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(r)) if r.contains("resume")
        ));
        assert!(removed_lock_outpoints(&p).is_empty());
        assert_eq!(
            wm.read()
                .await
                .get_wallet_info(&wid)
                .unwrap()
                .tracked_asset_locks[&op]
                .status,
            AssetLockStatus::Built
        );
        b.transport_gate.wait().await;
        let _ = resume.await.unwrap();
        let dispatched = b.dispatched();
        assert_eq!(dispatched.len(), 2);
        assert!(dispatched[1].1);
        assert_eq!(dispatched[0].0, dispatched[1].0);

        // 2. Pre-dispatch resume rejection releases its claim so build rejection cleans up.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let b = BarrierBroadcaster::new(false, None);
        let p = Arc::new(RecordingPersister::new());
        let h = Arc::new(AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            Arc::clone(&wm),
            wid,
            signer,
            Arc::clone(&b),
            Arc::clone(&p) as _,
        ));
        let build = {
            let h = Arc::clone(&h);
            async move {
                h.manager
                    .create_funded_asset_lock_proof(
                        1_000_000,
                        0,
                        AssetLockFundingType::IdentityRegistration,
                        0,
                        &h.signer,
                    )
                    .await
            }
        };
        let coord = async {
            b.at_broadcast.wait().await;
            let op = the_only_tracked_outpoint(&wm, wid).await;
            let resume = tokio::spawn({
                let h = Arc::clone(&h);
                async move {
                    h.manager
                        .resume_asset_lock(&op, Some(Duration::from_millis(1)))
                        .await
                }
            });
            b.resume_parked.wait().await;
            b.transport_gate.wait().await;
            let _ = resume.await.unwrap();
            b.reject_gate.wait().await;
        };
        let (build_res, ()) = tokio::join!(build, coord);
        assert!(matches!(
            build_res,
            Err(PlatformWalletError::TransactionBroadcast(_))
        ));
        assert!(h.manager.list_tracked_locks().await.is_empty());
        assert_eq!(removed_lock_outpoints(&p).len(), 1);

        // 3. Cancelling resume after observable send keeps cleanup excluded (sticky claim).
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sent_gate = Arc::new(Barrier::new(2));
        let b = BarrierBroadcaster::new(true, Some(Arc::clone(&sent_gate)));
        let h = Arc::new(AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            Arc::clone(&wm),
            wid,
            signer,
            Arc::clone(&b),
            Arc::new(RecordingPersister::new()),
        ));
        let build = {
            let h = Arc::clone(&h);
            async move {
                h.manager
                    .create_funded_asset_lock_proof(
                        1_000_000,
                        0,
                        AssetLockFundingType::IdentityRegistration,
                        0,
                        &h.signer,
                    )
                    .await
            }
        };
        let coord = async {
            b.at_broadcast.wait().await;
            let op = the_only_tracked_outpoint(&wm, wid).await;
            let resume = tokio::spawn({
                let h = Arc::clone(&h);
                async move {
                    h.manager
                        .resume_asset_lock(&op, Some(Duration::from_millis(1)))
                        .await
                }
            });
            b.resume_parked.wait().await;
            b.transport_gate.wait().await;
            sent_gate.wait().await;
            resume.abort();
            let _ = resume.await;
            b.reject_gate.wait().await;
        };
        let (build_res, ()) = tokio::join!(build, coord);
        assert!(matches!(
            build_res
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ));
        assert_eq!(h.manager.list_tracked_locks().await.len(), 1);
    }

    #[tokio::test]
    async fn cancelling_after_observing_local_proof_keeps_cleanup_excluded() {
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let b = Arc::new(
            ScriptedBroadcaster::rejecting("rejected")
                .with_gate(Arc::clone(&entered), Arc::clone(&release)),
        );
        let seen_tx = Arc::new(Mutex::new(None::<Transaction>));
        let seen_tx_p = Arc::clone(&seen_tx);
        let hooked = HookedCoreTxPersister::new(RecordingPersister::new(), move |_, _| {
            let tx = lock_unpoisoned(&seen_tx_p).clone();
            Ok(tx.map(|t| {
                tx_record(
                    t,
                    bip44_account_type(0),
                    TransactionContext::InstantSend(InstantLock::default()),
                )
            }))
        });
        let h = Arc::new(AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            Arc::clone(&wm),
            wid,
            signer,
            b,
            hooked,
        ));

        let build = {
            let h = Arc::clone(&h);
            async move {
                h.manager
                    .create_funded_asset_lock_proof(
                        1_000_000,
                        0,
                        AssetLockFundingType::IdentityRegistration,
                        0,
                        &h.signer,
                    )
                    .await
            }
        };
        let coord = async {
            entered.notified().await;
            let op = the_only_tracked_outpoint(&wm, wid).await;
            let tx = wm
                .read()
                .await
                .get_wallet_info(&wid)
                .unwrap()
                .tracked_asset_locks[&op]
                .transaction
                .clone();
            *lock_unpoisoned(&seen_tx) = Some(tx);
            let write_guard = wm.write().await;
            let mut resume = Box::pin(h.manager.resume_asset_lock(&op, Some(Duration::ZERO)));
            assert!(futures::poll!(&mut resume).is_pending());
            drop(write_guard);
            // Poll resume while holding no lock? No: let it pass the local probe then drop.
            let _ = futures::poll!(&mut resume);
            drop(resume);
            release.notify_one();
        };
        let (build_res, ()) = tokio::join!(build, coord);
        assert!(build_res.is_err());
    }

    #[tokio::test]
    async fn released_dispatch_claim_lets_cleanup_remove_row() {
        let (h, _) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let (op, _, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Built,
                None,
            )
            .await;
        let claim = h.manager.claim_resume_dispatch(op);
        assert!(h.manager.untrack_asset_lock(&op).await.removed.is_empty());
        drop(claim);
        assert!(h
            .manager
            .untrack_asset_lock(&op)
            .await
            .removed
            .contains(&op));
    }

    #[tokio::test]
    async fn input_cap_enforcement_for_drain_and_fixed_amount_and_index_reuse() {
        // 1. Drain refuses 101 inputs before dispatch and allows 100.
        for count in [101, 100] {
            let (wm, wid, _, signer) = funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &vec![1_000_000; count],
            )
            .await;
            let (wallet, core_wallet) = {
                let guard = wm.read().await;
                let (w, i) = guard.get_wallet_and_info(&wid).unwrap();
                (w.clone(), i.core_wallet.clone())
            };
            let p = wallet_recording_persister(
                wallet,
                core_wallet,
                wid,
                PersistenceCapabilities::WALLET_DRAIN,
                true,
                true,
            );
            let b = Arc::new(ScriptedBroadcaster::accepting());
            let h = AssetLockHarness::over(
                Arc::new(mock_testnet_sdk()),
                wm,
                wid,
                signer,
                Arc::clone(&b),
                p,
            );
            let op_ctx = AssetLockOperationContext::new([31; 16]);
            let res = h
                .manager
                .broadcast_funded_asset_lock_for(drain_req(&h.signer, Some(&op_ctx), None), |_| {})
                .await;
            if count == 101 {
                assert!(matches!(
                    res,
                    Err(PlatformWalletError::AssetLockTooManyInputs {
                        count: 101,
                        max: 100,
                        resumed: false,
                    })
                ));
                assert_eq!(
                    res.unwrap_err().payment_delivery(),
                    PaymentDelivery::NotSent
                );
                assert_eq!(b.call_count(), 0);
                assert!(h.manager.list_tracked_locks().await.is_empty());
            } else {
                assert!(res.is_ok(), "{res:?}");
                assert_eq!(b.call_count(), 1);
            }
        }

        // 2. Fixed-amount refuses 101 inputs, reuses funding index across repeated refusals,
        //    and succeeds at 100 inputs using index 0.
        let (wm, wid, _, signer) = funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &vec![1_000_000; 101],
        )
        .await;
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::clone(&b),
            Arc::new(RecordingPersister::new()),
        );
        for _ in 0..6 {
            let err = h
                .manager
                .broadcast_funded_asset_lock(
                    99_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &h.signer,
                )
                .await
                .expect_err("101 inputs refused");
            assert!(matches!(
                err,
                PlatformWalletError::AssetLockTooManyInputs {
                    count: 101,
                    max: 100,
                    resumed: false,
                }
            ));
        }
        assert_eq!(b.call_count(), 0);

        // 100 inputs succeeds and gets funding index 0 (reused after all 6 refusals).
        let (path, _) = h
            .manager
            .broadcast_funded_asset_lock(
                98_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("100 inputs admitted");
        assert_eq!(
            path.into_iter().last(),
            Some(&ChildNumber::Normal(ChildIndex::ZERO))
        );
        assert_eq!(b.call_count(), 1);
    }

    #[tokio::test]
    async fn wallet_drain_registration_snapshot_pooling_and_dashpay() {
        // 1. Missing durable wallet snapshot refused.
        let h = AssetLockHarness::funded_with(
            Arc::new(ScriptedBroadcaster::accepting()),
            Arc::new(
                RecordingPersister::new()
                    .committing_inline()
                    .attesting(PersistenceCapabilities::WALLET_DRAIN),
            ),
        )
        .await;
        let op = Arc::new(AssetLockOperationContext::new([11; 16]));
        let _reg = h.manager.register_wallet_drain_operation(Arc::clone(&op));
        assert!(matches!(
            h.manager.begin_wallet_drain(&op).await,
            Err(PlatformWalletError::Persistence(m)) if m.contains("missing from durable snapshot")
        ));

        // 2. Last matching pre-build registration releases the slot; load failure can retry.
        let (h, p) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let op = Arc::new(AssetLockOperationContext::new([12; 16]));
        let reg1 = h.manager.register_wallet_drain_operation(Arc::clone(&op));
        let reg2 = h.manager.register_wallet_drain_operation(Arc::clone(&op));
        drop(reg1);
        assert_eq!(
            h.manager
                .wallet_drain_operation_status([12; 16])
                .await
                .unwrap()
                .state,
            AssetLockOperationState::Pending
        );
        drop(reg2);
        assert_eq!(
            h.manager
                .wallet_drain_operation_status([12; 16])
                .await
                .unwrap()
                .state,
            AssetLockOperationState::NotSent
        );
        p.fail_next_load(PersistenceErrorKind::Transient);
        {
            let _reg3 = h.manager.register_wallet_drain_operation(Arc::clone(&op));
            assert!(h.manager.begin_wallet_drain(&op).await.is_err());
        }
        let retry_op = Arc::new(AssetLockOperationContext::new([12; 16]));
        let _reg4 = h
            .manager
            .register_wallet_drain_operation(Arc::clone(&retry_op));
        assert_eq!(h.manager.begin_wallet_drain(&retry_op).await.unwrap(), None);

        // 3. Pools BIP44 + BIP32 with zero change outputs.
        let (wm, wid, _, signer) =
            funded_wallet_manager_dual_standard(&[700_000], &[800_000]).await;
        let (w, cw) = {
            let g = wm.read().await;
            let (w, i) = g.get_wallet_and_info(&wid).unwrap();
            (w.clone(), i.core_wallet.clone())
        };
        let p = wallet_recording_persister(
            w,
            cw,
            wid,
            PersistenceCapabilities::WALLET_DRAIN,
            true,
            true,
        );
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            p,
        );
        let op = AssetLockOperationContext::new([13; 16]);
        let (_, out_point) = h
            .manager
            .broadcast_funded_asset_lock_for(drain_req(&h.signer, Some(&op), None), |_| {})
            .await
            .expect("pooled drain");
        let lock = h.tracked(&out_point).await.unwrap();
        assert_eq!(lock.transaction.input.len(), 2);
        assert_eq!(lock.transaction.output.len(), 1); // OP_RETURN burn only, no change
        assert!(lock.transaction.output[0].script_pubkey.is_op_return());
        assert_eq!(lock.transaction.output[0].value, lock.amount);
        assert!(lock.amount < 1_500_000);
        assert!(
            lock.amount + core_fee_rate().calculate_fee(serialize(&lock.transaction).len())
                <= 1_500_000
        );

        // 4. Includes DashPay contact receiving funds.
        let (wm, wid, _, signer, _) =
            funded_wallet_manager_with_contact(&[500_000], &[1_200_000]).await;
        let (w, cw) = {
            let g = wm.read().await;
            let (w, i) = g.get_wallet_and_info(&wid).unwrap();
            (w.clone(), i.core_wallet.clone())
        };
        let p = wallet_recording_persister(
            w,
            cw,
            wid,
            PersistenceCapabilities::WALLET_DRAIN,
            true,
            true,
        );
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            p,
        );
        let op = AssetLockOperationContext::new([14; 16]);
        let (_, out_point) = h
            .manager
            .broadcast_funded_asset_lock_for(drain_req(&h.signer, Some(&op), None), |_| {})
            .await
            .expect("dashpay drain");
        assert!(h.tracked(&out_point).await.unwrap().amount > 1_000_000);
    }

    #[tokio::test]
    async fn wallet_drain_checkpoint_retry_rejection_observer_and_panic_contracts() {
        // 1. Pool store or flush failure releases inputs and marks NotSent for retry.
        for fail_flush in [false, true] {
            let (h, p) =
                AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting()))
                    .await;
            let op = Arc::new(AssetLockOperationContext::new([21; 16]));
            let _reg = h.manager.register_wallet_drain_operation(Arc::clone(&op));
            h.manager.begin_wallet_drain(&op).await.unwrap();
            if fail_flush {
                p.fail_next_write(PersistenceErrorKind::Fatal);
            } else {
                p.fail_next_store(PersistenceErrorKind::Fatal);
            }
            assert!(matches!(
                h.manager
                    .broadcast_funded_asset_lock_for(drain_req(&h.signer, Some(&op), None), |_| {})
                    .await,
                Err(PlatformWalletError::Persistence(_))
            ));
            assert_eq!(op.snapshot().state, AssetLockOperationState::NotSent);
            assert!(h.manager.list_tracked_locks().await.is_empty());
            h.manager
                .broadcast_funded_asset_lock_for(drain_req(&h.signer, Some(&op), None), |_| {})
                .await
                .expect("retry succeeds after pool failure");
        }

        // 2. Definite rejection removes durable row and marks NotSent; failed removal store keeps pending.
        let (h, p) = AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::rejecting(
            "rejected",
        )))
        .await;
        let op = Arc::new(AssetLockOperationContext::new([22; 16]));
        let _reg = h.manager.register_wallet_drain_operation(Arc::clone(&op));
        h.manager.begin_wallet_drain(&op).await.unwrap();
        assert!(matches!(
            h.manager
                .broadcast_funded_asset_lock_for(drain_req(&h.signer, Some(&op), None), |_| {})
                .await,
            Err(PlatformWalletError::TransactionBroadcast(_))
        ));
        assert_eq!(op.snapshot().state, AssetLockOperationState::NotSent);
        assert!(committed_lock_outpoints(&p, &h.wallet_id).is_empty());

        // 3. on_built fires before drain row store; rolled-back checkpoint retries without rebuilding.
        let saw_row_stored = Arc::new(AtomicBool::new(false));
        let saw_c = Arc::clone(&saw_row_stored);
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let (w, cw) = {
            let g = wm.read().await;
            let (w, i) = g.get_wallet_and_info(&wid).unwrap();
            (w.clone(), i.core_wallet.clone())
        };
        let p = wallet_recording_persister(
            w,
            cw,
            wid,
            PersistenceCapabilities::WALLET_DRAIN,
            true,
            true,
        );
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::clone(&b),
            Arc::clone(&p) as _,
        );
        let op = Arc::new(AssetLockOperationContext::new([23; 16]));
        let _reg = h.manager.register_wallet_drain_operation(Arc::clone(&op));
        h.manager.begin_wallet_drain(&op).await.unwrap();
        // Fail the second store (the drain row store, after pool store succeeds).
        let p_check = Arc::clone(&p);
        let obs = move |_out_point: OutPoint| {
            saw_c.store(
                !stored_lock_outpoints(&p_check).is_empty(),
                Ordering::SeqCst,
            );
            p_check.fail_next_store(PersistenceErrorKind::Transient);
        };
        assert!(matches!(
            h.manager
                .broadcast_funded_asset_lock_for(
                    drain_req(&h.signer, Some(&op), Some(&obs)),
                    |_| {}
                )
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert!(
            !saw_row_stored.load(Ordering::SeqCst),
            "on_built runs before row store"
        );
        let checkpoint_op = op.snapshot().out_point.expect("outpoint retained");
        assert!(h.manager.list_tracked_locks().await.is_empty());
        // Retrying same UUID hydrates the exact checkpoint without rebuilding.
        assert_eq!(
            h.manager.begin_wallet_drain(&op).await.unwrap(),
            Some(checkpoint_op)
        );
        assert_eq!(
            h.manager.list_tracked_locks().await[0].out_point,
            checkpoint_op
        );

        // 4. Panic during broadcast keeps exact outpoint and Pending status.
        let (h, _) = AssetLockHarness::funded_recording(Arc::new(
            ScriptedBroadcaster::accepting().with_probe(|_| panic!("simulated broadcast panic")),
        ))
        .await;
        let h = Arc::new(h);
        let op = Arc::new(AssetLockOperationContext::new([71; 16]));
        let _reg = h.manager.register_wallet_drain_operation(Arc::clone(&op));
        h.manager.begin_wallet_drain(&op).await.unwrap();
        let h_task = Arc::clone(&h);
        let op_task = Arc::clone(&op);
        let join = tokio::spawn(async move {
            h_task
                .manager
                .broadcast_funded_asset_lock_for(
                    drain_req(&h_task.signer, Some(&op_task), None),
                    |_| {},
                )
                .await
        });
        assert!(join.await.unwrap_err().is_panic());
        let snap = op.snapshot();
        assert_eq!(snap.state, AssetLockOperationState::Pending);
        assert_eq!(
            Some(h.manager.list_tracked_locks().await[0].out_point),
            snap.out_point
        );
        assert_eq!(
            h.manager
                .wallet_drain_operation_status([71; 16])
                .await
                .unwrap(),
            snap
        );
    }

    #[tokio::test]
    async fn should_checkpoint_drain_before_post_build_cancellation() {
        let (
            AssetLockHarness {
                manager,
                wallet_manager,
                wallet_id,
                broadcaster,
                signer,
                ..
            },
            p,
        ) = AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let paused = PausedSigner {
            inner: signer,
            resume: Notify::new(),
        };
        let op = Arc::new(AssetLockOperationContext::new([42; 16]));
        let reg = manager.register_wallet_drain_operation(Arc::clone(&op));
        manager.begin_wallet_drain(&op).await.unwrap();
        let mut fut = Box::pin(manager.broadcast_funded_asset_lock_for(
            AssetLockBuildRequest {
                amount: AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
                source_index: 0,
                funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                identity_index: 0,
                shielded_recipient: None,
                signer: &paused,
                operation: Some(&op),
                on_built: None,
            },
            |_| {},
        ));
        assert!(futures::poll!(&mut fut).is_pending());
        let mut writer = Box::pin(wallet_manager.write());
        assert!(futures::poll!(&mut writer).is_pending());
        paused.resume.notify_one();
        assert!(futures::poll!(&mut fut).is_pending());
        let blocker = writer.await;
        let out_point = op.snapshot().out_point.expect("checkpointed outpoint");
        assert!(committed_lock_outpoints(&p, &wallet_id).contains(&out_point));
        assert_eq!(p.flush_count(), 2);
        assert_eq!(broadcaster.call_count(), 0);
        drop(fut);
        drop(reg);
        drop(blocker);

        let retry = Arc::new(AssetLockOperationContext::new([42; 16]));
        let _reg = manager.register_wallet_drain_operation(Arc::clone(&retry));
        assert_eq!(
            manager.begin_wallet_drain(&retry).await.unwrap(),
            Some(out_point)
        );
        let _ = manager
            .resume_asset_lock(&out_point, Some(Duration::ZERO))
            .await;
        assert_eq!(broadcaster.call_count(), 1);
        assert_eq!(
            wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .unwrap()
                .tracked_asset_locks[&out_point]
                .status,
            AssetLockStatus::Broadcast
        );
    }

    #[tokio::test]
    async fn should_route_proof_half_failure_through_funded_lock_seam() {
        let record_slot = Arc::new(Mutex::new(None));
        let slot_p = Arc::clone(&record_slot);
        let hooked =
            HookedCoreTxPersister::new(
                RecordingPersister::new(),
                move |_, _| match lock_unpoisoned(&slot_p).take() {
                    Some(r) => Ok(Some(r)),
                    None => Err(PersistenceError::backend("simulated backend failure")),
                },
            );
        let h =
            AssetLockHarness::funded_with(Arc::new(ScriptedBroadcaster::accepting()), hooked).await;
        let (_, op) = h
            .manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("broadcast");
        let tx = h.tracked(&op).await.unwrap().transaction;
        *lock_unpoisoned(&record_slot) = Some(tx_record(
            tx,
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ));

        let err = h
            .manager
            .wait_for_funded_asset_lock_proof(&op, 0)
            .await
            .expect_err("proof check fails");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::AssetLockProofWait(_)
        ));
        assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(err.held_asset_lock(), None);
        assert!(!err.is_retryable());
    }

    #[tokio::test]
    async fn should_fund_an_asset_lock_without_the_masternode_collateral() {
        const DASH: u64 = 100_000_000;
        let (wm, wid, _, signer, _, spare) =
            wallet_manager_with_registered_collateral(StandardAccountType::BIP44Account, 5 * DASH)
                .await;
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            Arc::new(RecordingPersister::new()),
        );
        assert!(matches!(
            h.manager
                .build_asset_lock_transaction(
                    6 * DASH,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &h.signer,
                )
                .await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { .. })
        ));
        let (tx, _, _, _) = h
            .manager
            .build_asset_lock_transaction_with_funding(
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: None,
                },
                &[AccountTypePreference::BIP44],
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &h.signer,
            )
            .await
            .expect("drain locks spare coin");
        let inputs: Vec<OutPoint> = tx.input.iter().map(|i| i.previous_output).collect();
        assert_eq!(inputs, vec![spare]);
    }
}
