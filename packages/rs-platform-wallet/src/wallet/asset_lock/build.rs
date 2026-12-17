//! Asset lock transaction building.

use crate::broadcaster::TransactionBroadcaster;
use crate::WalletResult;
use std::collections::BTreeMap;
use std::time::Duration;

use crate::changeset::ShieldedRecipientRaw;
use dashcore::Address as DashAddress;
use dashcore::{OutPoint, ScriptBuf, Transaction, TxOut};
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::{
    AssetLockError, AssetLockFundingAccount, AssetLockFundingType, CreditOutputFunding,
};
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionError;
use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;
use key_wallet::wallet::managed_wallet_info::transaction_builder::BuilderError;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;

use crate::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, AssetLockChangeSet, AssetLockRecipient,
    PersistenceCapabilities, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::core::{InBroadcastPin, CORE_FEE_RATE_DUFFS_PER_KB};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::ASSET_LOCK_FUNDING_SOURCES;

use super::funding_account::funding_account_type;
use super::manager::AssetLockManager;
use super::top_up_floor::min_top_up_duffs;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::{input_cap_violation, AssetLockOperationContext, AssetLockOperationState};

/// Callback that receives the outpoint of an asset lock built for a
/// [`AssetLockFunding::FromWalletBalance`](super::AssetLockFunding::FromWalletBalance),
/// [`AssetLockFunding::DrainAccountBalance`](super::AssetLockFunding::DrainAccountBalance) or
/// [`AssetLockFunding::DrainWalletBalance`](super::AssetLockFunding::DrainWalletBalance) request.
/// It runs synchronously once the transaction is signed, before the lock's row is persisted or the
/// lock is broadcast. A caller that watches persisted lock rows uses it to tell its own new lock
/// apart from rows the wallet re-inserts during recovery; it must record the outpoint before
/// returning, durably if that distinction has to survive a restart. The ordering covers persisted
/// rows only, and only for calls that pass an observer: a fresh lock from a call that passes none
/// (identity registration and top-up, a generic funded proof, a wallet drain over FFI) also appears
/// as a row nobody reported.
///
/// It runs while the wallet serializes asset-lock builds, so it must not
/// block and must not call back into the wallet: another build would wait
/// for it. It runs at most once per call and must not panic.
///
/// - Without an operation context (`FromWalletBalance`,
///   `DrainAccountBalance`) the lock is tracked in memory first, so
///   in-memory listings can show it just before the callback runs, and its
///   row is queued best-effort afterwards. The callback does not run when
///   the wallet is gone at tracking. A lock whose broadcast then fails is
///   removed again after a definite rejection; otherwise it stays tracked
///   and can be resumed by its outpoint (a resume may then find it already
///   consumed). Both hold in memory; on disk they hold only when the
///   best-effort row store or removal succeeded, so after a restart a
///   failed store can leave no row for a broadcast lock, or the row of a
///   removed one.
/// - For a wallet drain (`DrainWalletBalance`) the callback runs before the
///   row is stored durably and before the lock is tracked. If that store
///   fails, the lock is not tracked and is recovered by resuming the drain
///   with the same operation UUID, not by its outpoint.
///
/// It does not run for [`AssetLockFunding::FromExistingAssetLock`](super::AssetLockFunding::FromExistingAssetLock) (a resumed
/// drain included), whose outpoint the caller already holds, nor when the
/// build itself fails or is abandoned before the outpoint is handed out.
pub type AssetLockBuiltObserver<'a> = dyn Fn(OutPoint) + Send + Sync + 'a;

/// Amount semantics of a funded asset-lock build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockBuildAmount {
    /// Lock exactly this many duffs; funding UTXOs are coin-selected and
    /// change returns to the funding account.
    Exact(u64),
    /// [`Self::Exact`] that refuses a build whose miner fee is above `max_fee_duffs`: the fee the
    /// caller showed and the user approved. Coin selection decides the inputs, so the fee is known
    /// only once the lock is built. The funded pipeline
    /// ([`AssetLockManager::broadcast_funded_asset_lock_with_funding`] and the flows on it)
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
        /// release and nothing reaches the wire. Identity top-ups enforce the
        /// protocol minimum even when this is `None`.
        minimum_lock_duffs: Option<u64>,
    },
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) fn require_identity_recipient_persistence(&self) -> Result<(), PlatformWalletError> {
        let required = PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP;
        let capabilities = self.persister.persistence_capabilities();
        if capabilities.contains(required) {
            Ok(())
        } else {
            Err(PlatformWalletError::Persistence(format!(
                "an unbound identity top-up requires persistence capabilities {:?}",
                capabilities.missing(required).names()
            )))
        }
    }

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
    /// * `amount_duffs` — Amount to lock in duffs.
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
    /// ([`Self::broadcast_funded_asset_lock_with_funding`]) takes the fenced form instead and
    /// carries the pin through to its own broadcast.
    ///
    /// The drain floor of [`AssetLockBuildAmount::DrainAll`] is judged on the
    /// built transaction before this unsent result is returned. Top-up drains
    /// always use the protocol minimum, including when the caller leaves the
    /// optional floor unset. A fee ceiling is not available here, so
    /// [`AssetLockBuildAmount::ExactWithFeeCeiling`] is refused with
    /// [`PlatformWalletError::InvalidParameter`] before anything is selected
    /// or reserved.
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
        if funding_type == AssetLockFundingType::IdentityTopUpNotBound {
            return Err(PlatformWalletError::InvalidParameter(
                "an unbound identity top-up lock must record its recipient; use the funded top-up API".into(),
            ));
        }
        if let AssetLockBuildAmount::ExactWithFeeCeiling { .. } = amount {
            return Err(PlatformWalletError::InvalidParameter(
                "a fee ceiling is enforced only by the funded asset-lock pipeline".to_string(),
            ));
        }
        let minimum_lock_duffs = effective_drain_minimum(amount, funding_type)?;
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
        if let Some(minimum) = minimum_lock_duffs {
            let available = locked_amount_duffs(&transaction);
            if available < minimum {
                self.abandon_unsent_build_with_index(
                    pin,
                    &accounts,
                    &transaction,
                    token,
                    funding_type,
                    identity_index,
                    &path,
                )
                .await;
                return Err(PlatformWalletError::AssetLockInsufficientFunds {
                    available,
                    required: minimum,
                });
            }
        }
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
        let amount = match (funding_type, amount) {
            (
                AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound,
                AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
            ) => AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(
                    minimum_lock_duffs
                        .unwrap_or_default()
                        .max(min_top_up_duffs()?),
                ),
            },
            (_, amount) => amount,
        };
        let (amount_duffs, drain) = match amount {
            AssetLockBuildAmount::Exact(v)
            | AssetLockBuildAmount::ExactWithFeeCeiling {
                amount_duffs: v, ..
            } => (v, false),
            AssetLockBuildAmount::DrainAll { .. } => (0, true),
        };
        if matches!(
            funding_type,
            AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound
        ) && !drain
        {
            let minimum = min_top_up_duffs()?;
            if amount_duffs < minimum {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "a top-up of {amount_duffs} duffs is below the minimum top-up asset-lock balance of {minimum} duffs"
                )));
            }
        }
        if amount_duffs == 0 && !drain {
            return Err(PlatformWalletError::AssetLockTransaction(
                "Amount must be greater than zero".to_string(),
            ));
        }

        let mut wm = self.core.wallet_manager.write().await;
        let (wallet, info) = wm
            .get_wallet_mut_and_info_mut(&self.core.wallet_id)
            .filter(|(_, info)| self.core.owns(info))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id)))?;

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

        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockCreditKeys;
        let (credit_key, path) = match result.keys {
            AssetLockCreditKeys::Public(mut keys) => {
                let (credit_key, path) = keys.drain(..).next().ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "Builder returned no credit-output keys".to_string(),
                    )
                })?;
                (credit_key, path)
            }
            AssetLockCreditKeys::Private(_) => {
                return Err(PlatformWalletError::AssetLockTransaction(
                    "Builder returned Private keys; signer-driven path expected Public".to_string(),
                ));
            }
        };

        let signed_for = ScriptBuf::new_p2pkh(&dashcore::PublicKey::new(credit_key).pubkey_hash());
        if signed_for != funding_address.script_pubkey() {
            Self::release_discarded_build_inputs(
                &mut info.core_wallet,
                &result.transaction,
                &result.funding_accounts,
                result.reservation_token,
            );
            return Err(PlatformWalletError::AssetLockTransaction(format!(
                "the funding address {funding_address} is not the one its derivation path {path} derives; nothing was sent"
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

    async fn ensure_identity_topup_account<S: ExtendedPubKeySigner>(
        &self,
        wallet: &mut Wallet,
        info: &mut PlatformWalletInfo,
        identity_index: ChildIndex,
        signer: &S,
    ) -> WalletResult<()> {
        let account_type = AccountType::IdentityTopUp {
            registration_index: identity_index,
        };

        let created_xpub_side = !wallet.accounts.contains_account_type(&account_type);
        if created_xpub_side {
            if !wallet.is_external_signable() {
                wallet.add_account(account_type, None).map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to derive identity top-up account for index {}: {}",
                        identity_index, e
                    ))
                })?;
            } else {
                let path = account_type.derivation_path(wallet.network);
                let account_xpub = signer.extended_public_key(&path).await.map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to derive identity top-up account xpub for index {} via signer: {}",
                        identity_index, e
                    ))
                })?;
                wallet
                    .add_account(account_type, Some(account_xpub))
                    .map_err(|e| {
                        PlatformWalletError::AssetLockTransaction(format!(
                            "Failed to add identity top-up account for index {}: {}",
                            identity_index, e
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

    fn persist_asset_lock_account_pools(
        &self,
        entries: Vec<AccountAddressPoolEntry>,
    ) -> Result<(), crate::changeset::PersistenceError> {
        if entries.is_empty() {
            return Ok(());
        }
        self.persister.store(PlatformWalletChangeSet {
            account_address_pools: entries,
            ..Default::default()
        })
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
    /// This method tracks the asset lock in memory before broadcasting, so the lock is recoverable
    /// even if the proof wait is interrupted. However, the `AssetLockManager` does not persist
    /// state directly — **callers MUST persist the wallet state** after this method returns (or
    /// after broadcast if crash-safety before finality is required). The changeset system
    /// (`AssetLockChangeSet`) will capture the tracked lock state when the persister flushes.
    ///
    /// ## Parameters
    ///
    /// * `amount_duffs` — Amount to lock.
    /// * `account_index` — Index addressing the standard (BIP44/BIP32)
    ///   families of [`ASSET_LOCK_FUNDING_SOURCES`]; DashPay contact accounts
    ///   span their own indices and are pooled in regardless.
    /// * `funding_type` — Which account to derive the one-time key from.
    /// * `identity_index` — HD identity index (for `IdentityTopUp`, this is
    ///   the registration index identifying which identity is being topped up).
    /// * `signer` — External ECDSA signer (Swift Keychain-backed in
    ///   production via `MnemonicResolverCoreSigner`).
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
        shielded_recipient: Option<ShieldedRecipientRaw>,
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
            shielded_recipient.map(AssetLockRecipient::Shielded),
            signer,
            on_built,
            on_dispatch,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_funded_asset_lock_proof_observed_with_recipient<
        S: ExtendedPubKeySigner,
    >(
        &self,
        amount: AssetLockBuildAmount,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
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
            signer,
            on_built,
            on_dispatch,
        )
        .await
    }

    /// Whole-balance drain form of [`Self::create_funded_asset_lock_proof`]: the caller names the
    /// ONE account to drain (`AssetLockFundingAccount`), which is how the CoinJoin → shielded path
    /// funds a lock directly from mixed coins. A drain has no change output, so the question a
    /// pooled source list answers — which account supplies change — does not arise, and CoinJoin
    /// must not be pooled with transparent sources anyway.
    pub async fn create_funded_asset_lock_proof_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        self.create_funded_asset_lock_proof_with_funding_observed(
            amount,
            funding_account,
            funding_type,
            identity_index,
            None,
            signer,
            None,
            |_| {},
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_funded_asset_lock_proof_with_funding_observed<
        S: ExtendedPubKeySigner,
    >(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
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
            shielded_recipient.map(AssetLockRecipient::Shielded),
            signer,
            on_built,
            on_dispatch,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_funded_asset_lock_proof_with_funding_observed_with_recipient<
        S: ExtendedPubKeySigner,
    >(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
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
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        let (path, out_point) = self
            .broadcast_funded_asset_lock_tracked(
                amount,
                funding_sources,
                source_index,
                funding_type,
                identity_index,
                recipient,
                signer,
                None,
                on_built,
                on_dispatch,
            )
            .await?;
        let proof = self
            .wait_for_funded_asset_lock_proof(&out_point, source_index)
            .await?;
        Ok((proof, path, out_point))
    }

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
    pub(crate) async fn create_wallet_drain_asset_lock_proof_with_recipient<
        S: ExtendedPubKeySigner,
    >(
        &self,
        account_index: u32,
        minimum_lock_duffs: Option<u64>,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        recipient: Option<AssetLockRecipient>,
        signer: &S,
        operation: &AssetLockOperationContext,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint)> {
        self.require_wallet_drain_persistence()?;
        let (path, out_point) = self
            .broadcast_funded_asset_lock_tracked(
                AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                &ASSET_LOCK_FUNDING_SOURCES,
                account_index,
                funding_type,
                identity_index,
                recipient,
                signer,
                Some(operation),
                on_built,
                on_dispatch,
            )
            .await?;
        let proof = self
            .wait_for_funded_asset_lock_proof(&out_point, account_index)
            .await?;
        Ok((proof, path, out_point))
    }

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
            operation,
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
            &self.core.wallet_manager,
            &self.core.wallet_id,
            funding_accounts,
            tx,
            reservation_token,
        )
        .await;
        in_broadcast_pin.settle_released();
    }

    /// Abandon a build before dispatch and return the funding address index as well as the input
    /// reservations. The generation check prevents a replacement wallet from having its index
    /// mutated by cleanup belonging to the old build.
    #[allow(clippy::too_many_arguments)]
    async fn abandon_unsent_build_with_index(
        &self,
        mut in_broadcast_pin: InBroadcastPin,
        funding_accounts: &[AccountType],
        tx: &Transaction,
        reservation_token: Option<key_wallet::ReservationToken>,
        funding_type: AssetLockFundingType,
        identity_index: ChildIndex,
        path: &DerivationPath,
    ) {
        in_broadcast_pin.settle_released_on_drop();
        crate::wallet::reservations::release_reservation_after_rejected_broadcast(
            &self.core.wallet_manager,
            &self.core.wallet_id,
            funding_accounts,
            tx,
            reservation_token,
        )
        .await;
        {
            let mut wm = self.core.wallet_manager.write().await;
            if let Some((_, info)) = wm
                .get_wallet_mut_and_info_mut(&self.core.wallet_id)
                .filter(|(_, info)| self.core.owns(info))
            {
                if in_broadcast_pin.is_on(&info.generation) {
                    Self::release_discarded_funding_index(
                        &mut info.core_wallet,
                        funding_type,
                        identity_index,
                        path,
                    );
                }
            }
        }
        in_broadcast_pin.settle_released();
    }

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
        operation: Option<&AssetLockOperationContext>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        let source_index = asset_lock_child_index(source_index, "funding account index")?;
        let identity_index = asset_lock_child_index(identity_index, "identity index")?;
        let drain_minimum = effective_drain_minimum(amount, funding_type)?;
        if operation.is_some() {
            self.require_wallet_drain_persistence()?;
        }
        // Serialize build→persist so a concurrent build cannot interleave its
        // pool snapshot with ours. The snapshot is collected under the build's
        // wallet-manager guard; without this serialization, build A's snapshot
        // (missing B's just-marked index) can be persisted AFTER B's,
        // rolling the durable used-index state back — after a restart the
        // next invitation would re-select B's index and re-export the same
        // bearer voucher key. Held through the persist/flush gate below and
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
        let _generation = self.core.try_asset_lock_dispatch_guard().await?;
        let build_persist_guard = self.operations.build_persist_serial.lock().await;

        let (shielded_recipient, identity_recipient) =
            recorded_recipients(funding_type, recipient)?;
        if identity_recipient.is_some() {
            self.require_identity_recipient_persistence()?;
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
            .await?;

        let txid = tx.txid();
        let out_point = OutPoint::new(txid, 0);

        let locked_amount_duffs = locked_amount_duffs(&tx);

        let abandon = input_cap_violation(&tx, self.core.sdk.version(), false).or_else(|| {
            drain_minimum
                .filter(|minimum| locked_amount_duffs < *minimum)
                .map(|minimum| PlatformWalletError::AssetLockInsufficientFunds {
                    available: locked_amount_duffs,
                    required: minimum,
                })
                .or_else(|| match amount {
                    AssetLockBuildAmount::ExactWithFeeCeiling { max_fee_duffs, .. }
                        if fee > max_fee_duffs =>
                    {
                        Some(PlatformWalletError::AssetLockFeeAboveCeiling {
                            fee_duffs: fee,
                            max_fee_duffs,
                        })
                    }
                    _ => None,
                })
        });
        if let Some(error) = abandon {
            {
                let mut in_broadcast_pin = in_broadcast_pin;
                in_broadcast_pin.settle_released_on_drop();
                crate::wallet::reservations::release_reservation_after_rejected_broadcast(
                    &self.core.wallet_manager,
                    &self.core.wallet_id,
                    &funding_accounts,
                    &tx,
                    reservation_token,
                )
                .await;
                {
                    let mut wm = self.core.wallet_manager.write().await;
                    if let Some((_, info)) = wm
                        .get_wallet_mut_and_info_mut(&self.core.wallet_id)
                        .filter(|(_, info)| self.core.owns(info))
                    {
                        if in_broadcast_pin.is_on(&info.generation) {
                            Self::release_discarded_funding_index(
                                &mut info.core_wallet,
                                funding_type,
                                identity_index,
                                &path,
                            );
                        }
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

        // Persist the used funding index before dispatch. An invitation exports its bearer key,
        // so reuse after restart is unsafe: require a durable round no other flush can empty or
        // overwrite. Other account keys stay on device and use best-effort storage.
        let pool_durability = if operation.is_some() {
            self.persist_asset_lock_account_pools(funding_pools)
                .and_then(|()| self.persister.flush())
                .map_err(|e| e.to_string())
        } else if funding_type == AssetLockFundingType::IdentityInvitation {
            self.persister
                .store_durably(PlatformWalletChangeSet {
                    account_address_pools: funding_pools,
                    ..Default::default()
                })
                .map_err(|e| e.to_string())
        } else {
            self.persist_asset_lock_account_pools(funding_pools)
                .map_err(|e| e.to_string())
        };
        if let Err(e) = pool_durability {
            tracing::error!(error = %e, "failed to persist asset-lock funding index");
            if operation.is_some() || funding_type == AssetLockFundingType::IdentityInvitation {
                if let Some(operation) = operation {
                    operation.set(AssetLockOperationState::NotSent, None);
                }
                drop(build_persist_guard);
                self.abandon_unsent_build(
                    in_broadcast_pin,
                    &funding_accounts,
                    &tx,
                    reservation_token,
                )
                .await;
                if operation.is_some() {
                    return Err(PlatformWalletError::Persistence(format!(
                        "drain funding indices could not be made durable before dispatch: {e}"
                    )));
                }
                return Err(PlatformWalletError::AssetLockTransaction(format!(
                    "aborted before broadcast: could not durably record the invitation \
                     funding index (broadcasting anyway would risk voucher-key reuse on \
                     restart): {e}"
                )));
            }
        }

        let capabilities = self.persister.persistence_capabilities();
        let recipient_must_be_durable = operation.is_none()
            && ((identity_recipient.is_some()
                && capabilities.contains(PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP))
                || (shielded_recipient.is_some()
                    && capabilities
                        .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS)));
        let tracked = TrackedAssetLock {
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
        };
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
                .and_then(|()| self.persister.flush())
                .map_err(PlatformWalletError::persistence_failure(
                    "drain asset lock was not made durable before dispatch",
                ))?;
            self.track_asset_lock(tracked).await;
            operation.clear_checkpoint();
        } else if recipient_must_be_durable {
            if let Some(on_built) = on_built {
                on_built(out_point);
            }
            let mut changeset = AssetLockChangeSet::default();
            changeset.asset_locks.insert(out_point, (&tracked).into());
            let durable = self.persister.store_durably(PlatformWalletChangeSet {
                asset_locks: Some(changeset),
                ..Default::default()
            });
            if let Err(error) = durable {
                // A failed flush may have buffered or persisted the row. Withdraw it durably
                // before releasing inputs or a restart could resume a supposedly refused
                // payment. Keep the funding index consumed.
                let removed = self.persister.withdraw_durably(PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        removed: [out_point].into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
                drop(build_persist_guard);
                let removal = match removed {
                    Ok(()) => {
                        self.abandon_unsent_build(
                            in_broadcast_pin,
                            &funding_accounts,
                            &tx,
                            reservation_token,
                        )
                        .await;
                        return Err(PlatformWalletError::Persistence(format!(
                            "shielded recipient was not made durable before dispatch: {error}"
                        )));
                    }
                    Err(removal) => removal,
                };
                tracing::error!(
                    %out_point,
                    %error,
                    %removal,
                    "an unsent shielded funding's row may be on disk, and its removal is \
                     not known to be; keeping its inputs reserved"
                );
                in_broadcast_pin.settle_pending_spend();
                return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                    format!(
                        "asset lock {out_point} was not sent, but its row may be on disk and \
                         the removal of that row is not known to be, so a restart may still \
                         resume it; its inputs stay reserved. Shielded recipient was not \
                         made durable before dispatch: {error}; removal: {removal}"
                    ),
                ));
            }
            self.track_asset_lock(tracked).await;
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
            "Asset lock tracked as Built and queued for persistence; broadcasting."
        );

        on_dispatch(out_point);
        let broadcast_outcome = self.core.broadcaster.broadcast(&tx).await;
        if let Err(e) = broadcast_outcome {
            if matches!(e, crate::broadcaster::BroadcastError::Rejected { .. }) {
                let cs_untrack = self.untrack_asset_lock(&out_point).await;
                let removed_built_row = cs_untrack.removed.contains(&out_point);
                if removed_built_row && (operation.is_some() || identity_recipient.is_some()) {
                    if let Err(error) = self.persister.withdraw_durably(PlatformWalletChangeSet {
                        asset_locks: Some(cs_untrack),
                        ..Default::default()
                    }) {
                        // The durable removal is unknown. Keep the context
                        // and input fence pending, but do NOT re-expose the row:
                        // the removal may have committed, and a generic resume
                        // must never dispatch a row with uncertain durability.
                        return Err(PlatformWalletError::Persistence(format!(
                            "could not durably remove rejected drain asset lock: {error}"
                        )));
                    }
                    // Drains run on inline-committing backends only (see
                    // `require_wallet_drain_persistence`), so the removal is
                    // already durable: a failed host notification must not
                    // strand its context or inputs.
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
                        &self.core.wallet_manager,
                        &self.core.wallet_id,
                        &funding_accounts,
                        &tx,
                        reservation_token,
                    )
                    .await;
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
        in_broadcast_pin.settle_pending_spend();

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

        Ok((path, out_point))
    }

    pub(crate) async fn wait_for_funded_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> WalletResult<dpp::prelude::AssetLockProof> {
        self.with_funded_lock(Some(*out_point), async {
            let proof = self
                .wait_for_proof(out_point, Some(Duration::from_secs(300)))
                .await?;

            let proof = self
                .validate_or_upgrade_proof(proof, account_index, out_point)
                .await?;

            let status = match &proof {
                dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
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

fn recorded_recipients(
    funding_type: AssetLockFundingType,
    recipient: Option<AssetLockRecipient>,
) -> Result<
    (
        Option<ShieldedRecipientRaw>,
        Option<dpp::prelude::Identifier>,
    ),
    PlatformWalletError,
> {
    match (funding_type, recipient) {
        (
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            Some(AssetLockRecipient::Shielded(raw)),
        ) => Ok((Some(raw), None)),
        (AssetLockFundingType::IdentityTopUpNotBound, Some(AssetLockRecipient::Identity(id))) => {
            Ok((None, Some(id)))
        }
        (AssetLockFundingType::IdentityTopUpNotBound, None) => {
            Err(PlatformWalletError::InvalidParameter(
                "an unbound identity top-up lock must record its recipient".to_string(),
            ))
        }
        (_, None) => Ok((None, None)),
        (funding_type, Some(recipient)) => Err(PlatformWalletError::InvalidParameter(format!(
            "a {funding_type:?} asset lock cannot record recipient {recipient:?}"
        ))),
    }
}

fn asset_lock_child_index(index: u32, name: &str) -> WalletResult<ChildIndex> {
    ChildIndex::new(index).map_err(|e| {
        PlatformWalletError::AssetLockTransaction(format!("Invalid {name} {index}: {e}"))
    })
}

fn effective_drain_minimum(
    amount: AssetLockBuildAmount,
    funding_type: AssetLockFundingType,
) -> WalletResult<Option<u64>> {
    match (funding_type, amount) {
        (
            AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound,
            AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
        ) => Ok(Some(
            minimum_lock_duffs
                .unwrap_or_default()
                .max(min_top_up_duffs()?),
        )),
        (_, AssetLockBuildAmount::DrainAll { minimum_lock_duffs }) => Ok(minimum_lock_duffs),
        _ => Ok(None),
    }
}

fn locked_amount_duffs(transaction: &Transaction) -> u64 {
    match &transaction.special_transaction_payload {
        Some(
            dashcore::blockdata::transaction::special_transaction::TransactionPayload::AssetLockPayloadType(p),
        ) => p.credit_outputs.iter().map(|output| output.value).sum(),
        _ => 0,
    }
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

#[cfg(test)]
mod tests;
