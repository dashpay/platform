//! Asset lock transaction building.
//!
//! Contains methods for building asset lock transactions, peeking at funding
//! addresses, and the unified `create_funded_asset_lock_proof` entry point.

use crate::broadcaster::TransactionBroadcaster;
use std::collections::BTreeMap;
use std::time::Duration;

use crate::changeset::ShieldedRecipientRaw;
use dashcore::Address as DashAddress;
use dashcore::{OutPoint, Transaction, TxOut};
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
    AccountAddressPoolEntry, AccountRegistrationEntry, AssetLockChangeSet, PersistenceCapabilities,
    PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::core::{InBroadcastPin, CORE_FEE_RATE_DUFFS_PER_KB};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::ASSET_LOCK_FUNDING_SOURCES;

use super::funding_account::funding_account_type;
use super::manager::AssetLockManager;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::{input_cap_violation, AssetLockOperationContext, AssetLockOperationState};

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
/// that passes none (identity registration and top-up, a generic funded
/// proof, a wallet drain over FFI) also appears as a row nobody reported.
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

// ---------------------------------------------------------------------------
// Asset lock transaction building
// ---------------------------------------------------------------------------

/// Amount semantics of a funded asset-lock build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockBuildAmount {
    /// Lock exactly this many duffs; funding UTXOs are coin-selected and
    /// change returns to the funding account.
    Exact(u64),
    /// [`Self::Exact`] that refuses a build whose miner fee is above
    /// `max_fee_duffs`: the fee the caller showed and the user approved.
    /// Coin selection decides the inputs, so the fee is known only once the
    /// lock is built. The funded pipeline
    /// ([`AssetLockManager::broadcast_funded_asset_lock_with_funding`] and the
    /// flows on it) abandons an over-ceiling build before it is tracked or
    /// broadcast, with its reservation released
    /// ([`PlatformWalletError::AssetLockFeeAboveCeiling`]). The build-only
    /// [`AssetLockManager::build_asset_lock_transaction_with_funding`], whose
    /// result carries no fee, rejects this variant with
    /// [`PlatformWalletError::InvalidParameter`] before it selects or reserves
    /// anything; no transaction is built.
    ExactWithFeeCeiling {
        /// Amount to lock, in duffs.
        amount_duffs: u64,
        /// Highest Core miner fee the build may pay, in duffs.
        max_fee_duffs: u64,
    },
    /// Drain the funding account: every final UTXO is consumed and the
    /// lock value is `Σ inputs − fee`, computed by the key-wallet builder
    /// (see `build_asset_lock_with_signer`'s drain mode). Required for
    /// CoinJoin funding, whose accounts have no change semantics.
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

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Build an asset lock transaction using the key-wallet builder.
    ///
    /// Delegates UTXO selection, fee calculation, and signing to
    /// `ManagedWalletInfo::build_asset_lock_with_signer`. The host
    /// never sees a raw credit-output private key — the returned
    /// `DerivationPath` is what the caller hands back to the same
    /// `signer` when the credit output is later consumed on Platform.
    ///
    /// Exact-amount form, **pooled**: it funds from
    /// [`ASSET_LOCK_FUNDING_SOURCES`] (BIP44 + BIP32 + every DashPay
    /// contact-receiving account), so the lock does not need its whole amount
    /// sitting in one account and change returns to BIP44. The
    /// funding-parameterized form is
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
        // Historical callers never had the reservation token or the funding
        // account list; the funded pipeline
        // (`broadcast_funded_asset_lock_with_funding`) threads both.
        .map(|(tx, path, _token, _accounts)| (tx, path))
    }

    /// Funding-parameterized form of [`Self::build_asset_lock_transaction`]:
    /// `funding_sources` names the account families to POOL, in order — the
    /// first supplies the change address — and `amount` picks exact-amount vs
    /// whole-balance drain semantics (see [`AssetLockBuildAmount`]).
    /// `source_index` addresses the standard families; DashPay set selectors
    /// span their own indices.
    ///
    /// A single-element list reproduces the old one-account behavior, including
    /// its strict account-not-found error; a pooled list skips the sources this
    /// wallet has nothing for. CoinJoin funding is drain-only *and* cannot be
    /// pooled — the key-wallet builder rejects both a non-drain CoinJoin build
    /// and a CoinJoin source combined with any other.
    ///
    /// Returns the transaction, the credit-output derivation path, the build's
    /// reservation token, and the accounts that contributed inputs — the
    /// caller's release path needs every one of them, since a pooled build
    /// reserves in each contributing account's own set under the one token.
    ///
    /// # This form hands the transaction back UNSENT
    ///
    /// It is the build-only entry point: the caller broadcasts through some
    /// other surface, or not at all. So the in-broadcast fence
    /// [`build_asset_lock_transaction_fenced`](Self::build_asset_lock_transaction_fenced)
    /// installs is released again before returning — there is no dispatch here
    /// to keep it alive, and a fence with no settler behind it would hold these
    /// inputs against every later build for the life of the process. The
    /// reservation is left held exactly as before. The internal funded pipeline
    /// ([`Self::broadcast_funded_asset_lock_with_funding`]) takes the fenced
    /// form instead and carries the pin through to its own broadcast.
    ///
    /// The drain floor of [`AssetLockBuildAmount::DrainAll`] is judged on the
    /// built transaction by that pipeline and is not run here. A fee ceiling
    /// is not either, so [`AssetLockBuildAmount::ExactWithFeeCeiling`] is
    /// refused with [`PlatformWalletError::InvalidParameter`] before anything
    /// is selected or reserved: this form returns no fee to judge it by.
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
            Option<key_wallet::ReservationToken>,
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

    /// [`build_asset_lock_transaction_with_funding`](Self::build_asset_lock_transaction_with_funding)
    /// that additionally returns the selection's IN-BROADCAST PIN, installed
    /// atomically with the reservation while the wallet-manager write guard was
    /// still held.
    ///
    /// The conflict check this build runs (below) stops it from consuming an
    /// input another dispatch has fenced. On its own that is only half of the
    /// contract: the transaction it just built carries no fence of its own, so
    /// everything the caller does afterwards — the pool durability gate, the
    /// tracking write, and the broadcast await itself — runs unfenced. The
    /// broadcaster can suspend before submission, catch-up can advance
    /// `last_processed_height` past key-wallet's 24-block reservation TTL in
    /// that gap, and a competing build can then sweep and re-reserve this very
    /// input, find no fence, pass its own copy of the check, and complete —
    /// after which this build's already-signed asset lock still goes to the wire
    /// against an input reassigned to another payment.
    ///
    /// The returned pin closes that. The CALLER OWNS ITS SETTLEMENT and must
    /// account for every exit: [`InBroadcastPin::settle_released`] on a
    /// definitive pre-send failure (an abort before the broadcaster is reached,
    /// or a definitive rejection), and
    /// [`InBroadcastPin::settle_pending_spend`] — or simply dropping it — on
    /// every other outcome, which leaves the pending-spend fence standing until
    /// the wallet observes the spend.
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
            Option<key_wallet::ReservationToken>,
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
            // The credit-output value is a placeholder — the key-wallet
            // drain build rewrites it to Σ inputs − fee. The minimum is
            // enforced by `broadcast_funded_asset_lock_with_funding`
            // against the built payload.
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

        // 0. For a per-index identity top-up, lazily derive + insert the
        //    `IdentityTopUp { registration_index }` account (both the
        //    xpub-bearing `Wallet.accounts` side and the managed
        //    `ManagedWalletInfo.accounts` side) if it isn't there yet.
        //    Wallet setup only derives the *singleton* special accounts
        //    (identity_registration, etc.); per-index topup accounts are
        //    keyed by the identity's registration index and can't be
        //    enumerated ahead of time, so we derive one on demand here.
        if funding_type == AssetLockFundingType::IdentityTopUp {
            self.ensure_identity_topup_account(wallet, info, identity_index, signer)
                .await?;
        }

        // 1. Peek at the next unused address from the funding account to
        //    build the credit output P2PKH script.
        let funding_address = Self::peek_next_funding_address(
            &mut info.core_wallet,
            funding_type,
            identity_index,
            &info.funding_issuance_floors,
        )?;

        // 2. Build the credit output for the asset lock payload.
        let credit_output = TxOut {
            value: amount_duffs,
            script_pubkey: funding_address.script_pubkey(),
        };

        let funding = CreditOutputFunding {
            output: credit_output,
            funding_type,
            identity_index,
        };

        // 3. Delegate to the key-wallet signer-driven builder with the
        // caller's funding sources + drain semantics (the key-wallet side
        // pools the sources, enforces that CoinJoin funding is drain-only and
        // unpooled, and reserves the selected inputs in each contributing
        // account's own set under one owner token).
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

        // Refuse a selection that picked an input pinned by an IN-FLIGHT
        // BROADCAST dispatch (`WalletGeneration::pin_in_broadcast`): this
        // build's own selection swept that dispatch's aged reservation
        // (catch-up advanced past key-wallet's TTL while it was suspended
        // pre-submission) and re-reserved the input, so broadcasting this
        // asset lock would race the pinned, already-signed transaction on
        // the wire. Same backstop as `finalize_transaction` and the
        // contact-payment build. The release runs under the write guard
        // held since selection, so it is exact; the token form is
        // owner-guarded like the drain-floor abandon below. The funding key
        // index the build consumed is handed back, as for every discarded
        // build.
        if let Some(outpoint) = info.generation.in_broadcast_conflict(&result.transaction) {
            // The pooled build reserves in EVERY contributing account's own
            // set under the one owner token, so the release must sweep
            // `result.funding_accounts` — the same per-account idiom as
            // `release_reservation_after_rejected_broadcast`; accounts that
            // supplied nothing no-op.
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
            // Typed and shared with the other two choke points rather than an
            // `AssetLockTransaction` string — the condition and the correct
            // caller response are identical on all three
            // (`PlatformWalletError::InputMidBroadcast`).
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

        // 4. Pull the (pubkey, path) for our single credit output.
        //
        // `build_asset_lock_with_signer` always returns the `Public`
        // variant. The `Private` arm would only come from the soft-
        // wallet `build_asset_lock` path, which platform-wallet does not
        // call — defensively bail if it appears.
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockCreditKeys;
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

        // FENCE THIS SELECTION IN TURN, before the write guard drops — the
        // other half of the conflict check above. Installed here rather than
        // beside that check so the two credit-key error paths in between cannot
        // return past a live pin: with the pending-spend phase carrying no
        // deadline, a pin dropped on an abort would fence these inputs against
        // every later build with no transaction to protect and nothing able to
        // clear it.
        //
        // Nothing between the check and this line touches reservations or the
        // fence map, and the wallet-manager WRITE guard has been held across
        // both, so check-and-pin is still one atomic step against the TTL sweep
        // and against `last_processed_height` advancement — the two mutations
        // that could otherwise interleave. See the method docs for the race
        // this closes.
        // Capture used funding indices under the build's existing manager guard.
        // The funded path must not reacquire it after reserving inputs: a
        // cancellation there has no durable row from which to recover.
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

    /// Peek at the next unused address from a funding account without
    /// consuming it (i.e. without marking it as used).
    ///
    /// The key-wallet builder's `next_private_key` will later find the same
    /// address, derive the private key, and mark it as used.
    ///
    /// Refuses an address at or below the account's entry in
    /// `issuance_floors`: its key may already be handed out.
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

        // The first generated, unused address of the pool. It is NOT marked
        // used yet: the builder does that once the signer returns the
        // credit-output key. The builder resolves that key from the pool alone,
        // with no key source, so the pool must already hold an unused address;
        // no key source is passed here either, so nothing is derived. The window
        // moves when a lock is seen on chain; a discarded build hands its
        // index back (`release_discarded_funding_index`).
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

    /// Hand back the funding-key index a discarded build consumed.
    ///
    /// The builder marks the credit-output index used once the signer returns
    /// its key, and a lock refused after that (input cap, drain floor,
    /// in-broadcast conflict) never reaches the wire. Left used, each refusal
    /// costs one of the pool's few generated addresses: key-wallet derives
    /// further funding addresses only for a lock it sees on chain, so after
    /// five refusals every build of that funding type fails with "No unused
    /// address available". Extending the window instead would leave a gap
    /// seed-only discovery cannot cross: it matches credit outputs only against
    /// the first `DEFAULT_SPECIAL_GAP_LIMIT` addresses until one is seen on
    /// chain, so the next lock would not be recovered from the seed. Nothing
    /// was broadcast or exported with this key, so the next build reuses it.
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

    /// Idempotently derive + insert the per-index `IdentityTopUp`
    /// derivation account into BOTH the xpub-bearing `Wallet.accounts`
    /// and the managed `ManagedWalletInfo.accounts`, and persist its
    /// registration.
    ///
    /// Wallet setup (`create_special_purpose_accounts`) only derives the
    /// *singleton* special accounts (`identity_registration`, etc.);
    /// per-index topup accounts are keyed by the identity's registration
    /// index, so we derive one on demand the first time a given identity
    /// is topped up. Safe to call on every build / retry: existing
    /// accounts are left untouched by the `contains_*` guards.
    ///
    /// ## Persistence
    ///
    /// A newly created account is persisted as an
    /// [`AccountRegistrationEntry`] plus its initial address-pool
    /// snapshot(s) — the same round shape `manager::wallet_lifecycle`
    /// emits at wallet registration — before this method returns. This
    /// is load-bearing for crash recovery: the load path rebuilds
    /// `Wallet.accounts` from persisted registrations only (the
    /// `account_registrations` / `account_address_pools` changeset
    /// fields are not replayed by `apply_changeset`), so without this
    /// round a restart between broadcast and consumption leaves
    /// `resume_asset_lock` unable to re-derive the credit-output path
    /// ("Funding account IdentityTopUp not found for re-derivation")
    /// and the already-broadcast top-up stranded. Re-deriving the
    /// account at resume time instead is not an option: the hardened
    /// topup xpub needs the external signer on production wallets, and
    /// `resume_asset_lock` (and the FFI launch-time catch-up that
    /// drives it) runs without one.
    ///
    /// A failed store rolls back the in-memory inserts, so a later
    /// retry re-creates AND re-persists the account instead of the
    /// `contains_*` guards skipping a persist that never happened.
    ///
    /// ## Two derivation paths
    ///
    /// The production platform wallet is **external-signable**: at
    /// registration it is `downgrade_to_external_signable()`'d and holds
    /// only account xpubs — no root xpriv/seed (that lives behind the
    /// Swift Keychain, reachable only through the `signer`). The
    /// `IdentityTopUp` derivation path is HARDENED, so the seedless
    /// `Wallet::add_account(_, None)` "derive from root xpriv" path fails
    /// for such wallets. We therefore derive the account xpub through the
    /// `signer` (`ExtendedPubKeySigner::extended_public_key`, which the
    /// `MnemonicResolverCoreSigner` resolves via the Keychain mnemonic) and
    /// insert the resulting xpub explicitly.
    ///
    /// Full-signable wallets (unit tests, in-memory soft wallets) keep the
    /// cheaper local `add_account(_, None)` path — no signer round-trip.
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

        // (a) xpub side — insert the account into `Wallet.accounts` if it
        //     isn't there yet.
        let created_xpub_side = !wallet.accounts.contains_account_type(&account_type);
        if created_xpub_side {
            // NOTE: gate on `is_external_signable()`, NOT `can_sign()` —
            // `can_sign()` is `!watch_only`, so it's TRUE for external-signable
            // wallets (they CAN sign, just via the external signer), which
            // would wrongly take the local `add_account(_, None)` path and fail
            // with "External signable wallet has no private key".
            if !wallet.is_external_signable() {
                // Full-signable wallet (tests / soft wallets): derive the
                // account xpub locally from the wallet's root xpriv.
                wallet.add_account(account_type, None).map_err(|e| {
                    PlatformWalletError::AssetLockTransaction(format!(
                        "Failed to derive identity top-up account for index {}: {}",
                        identity_index, e
                    ))
                })?;
            } else {
                // External-signable wallet (production): no root key at
                // rest — derive the hardened account xpub through the
                // external signer, then insert it explicitly.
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

        // (b) managed side — mirror the account (keys-bearing, with its
        //     address pool initialized from the xpub) into
        //     `ManagedWalletInfo.accounts.identity_topup`.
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

        // (c) persist the new account as an `AccountRegistrationEntry`
        //     + initial pool snapshot(s) — the only record the load
        //     path can rebuild the account from (see the method docs).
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
            // Roll back whichever sides this call inserted: a resident
            // but unpersisted account would make every retry hit the
            // `contains_*` guards above and skip the persist forever.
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

    /// Capture the asset-lock funding accounts' address-pool snapshots so a
    /// consumed `funding_index` survives an app restart.
    ///
    /// The `IdentityRegistration` / `IdentityTopUp` / `IdentityInvitation` /
    /// asset-lock-top-up accounts fund credit outputs that live only in an
    /// asset-lock special-tx payload; the on-chain output is an `OP_RETURN`
    /// burn, so these addresses never appear as UTXOs and SPV can never
    /// rediscover their used indices. Without persisting the pool, the
    /// in-memory `mark_used` is lost on restart and `next_unused` resets to 0 —
    /// which for `IdentityInvitation` reuses the EXPORTED one-time voucher key
    /// across invitations (a bearer-key reuse: one leaked link could then claim
    /// every same-key invite). The pool round-trips through the existing
    /// `account_address_pools` persist path and is rebuilt by
    /// `restore_address_pool` on load. Funds accounts are skipped — they already
    /// persist their pools via the normal address-sync path. Best-effort.
    ///
    /// Capture under the build's existing guard. The funded caller holds
    /// `build_persist_serial` until this snapshot is durably recorded, so
    /// another funded build cannot persist an older used-index snapshot later.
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
    /// This is the **unified** entry point for obtaining a funded asset lock
    /// proof, replacing the earlier `create_registration_asset_lock_proof` and
    /// `create_topup_asset_lock_proof` methods.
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
    /// This method tracks the asset lock in memory before broadcasting, so
    /// the lock is recoverable even if the proof wait is interrupted. However,
    /// the `AssetLockManager` does not persist state directly — **callers MUST
    /// persist the wallet state** after this method returns (or after broadcast
    /// if crash-safety before finality is required). The changeset system
    /// (`AssetLockChangeSet`) will capture the tracked lock state when the
    /// persister flushes.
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
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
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

    /// [`Self::create_funded_asset_lock_proof`] that reports the built lock's
    /// outpoint to `on_built` (see [`AssetLockBuiltObserver`]) and takes the
    /// amount as an exact [`AssetLockBuildAmount`] form, with or without a
    /// fee ceiling.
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
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        self.create_funded_asset_lock_proof_pooled(
            amount,
            &ASSET_LOCK_FUNDING_SOURCES,
            account_index,
            funding_type,
            identity_index,
            shielded_recipient,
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
    /// balance depends on the registration's key count. For shielded,
    /// Platform-address, and identity top-up drains, the pre-broadcast floor
    /// is raised to at least the versioned DPP minimum needed to redeem that
    /// transition so small drains cannot burn Core coins into an unredeemable
    /// lock.
    pub async fn create_funded_asset_lock_proof_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        let amount = resolve_public_drain_amount(amount, funding_type, self.sdk.version())?;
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
    ///   balance depends on the registration's key count. For shielded,
    ///   Platform-address, and identity top-up drains, the pre-broadcast floor
    ///   is raised to at least the versioned DPP minimum needed to redeem that
    ///   transition so small drains cannot burn Core coins into an
    ///   unredeemable lock.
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
    ///   the tracked lock row is persisted best-effort and the outpoint is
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
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        let amount = resolve_public_drain_amount(amount, funding_type, self.sdk.version())?;
        self.create_funded_asset_lock_proof_pooled(
            amount,
            funding_sources,
            source_index,
            funding_type,
            identity_index,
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
        shielded_recipient: Option<ShieldedRecipientRaw>,
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        self.create_funded_asset_lock_proof_pooled(
            amount,
            &[AccountTypePreference::from(funding_account)],
            funding_account.account_index().get(),
            funding_type,
            identity_index,
            shielded_recipient,
            signer,
            on_built,
            on_dispatch,
        )
        .await
    }

    /// Source-list form of [`Self::create_funded_asset_lock_proof`] — same
    /// build → broadcast → proof pipeline with the pooled funding and amount
    /// semantics of [`Self::build_asset_lock_transaction_with_funding`].
    ///
    /// `on_built` receives the new lock's outpoint once the lock is tracked,
    /// before its row is persisted or it is broadcast (see
    /// [`AssetLockBuiltObserver`]).
    /// `on_dispatch` receives it after persistence admission, before awaiting
    /// network acceptance, which may arrive only with the InstantSend lock.
    #[allow(clippy::too_many_arguments)]
    async fn create_funded_asset_lock_proof_pooled<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
        signer: &S,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        let (path, out_point) = self
            .broadcast_funded_asset_lock_tracked(
                amount,
                funding_sources,
                source_index,
                funding_type,
                identity_index,
                shielded_recipient,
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

    /// Broadcast half of [`Self::create_funded_asset_lock_proof`] — steps 1–4:
    /// build + fund the asset-lock transaction, persist the funding account's
    /// address pool, track the lifecycle row, and broadcast. Returns as soon as
    /// the broadcaster accepts the transaction, with the row at `Broadcast` or
    /// a later status installed by a concurrent resume, BEFORE any proof wait.
    /// This lets a caller durably record its own bookkeeping for the funded lock
    /// (e.g. the inviter-side invitation row) between the broadcast and the
    /// potentially long proof wait in
    /// [`Self::wait_for_funded_asset_lock_proof`].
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

    /// Funding-parameterized form of [`Self::broadcast_funded_asset_lock`].
    /// `on_built` receives the new lock's outpoint once the lock is tracked,
    /// before its row is persisted or it is broadcast (see
    /// [`AssetLockBuiltObserver`]).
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

    /// `on_built` receives the new lock's outpoint before its row is stored
    /// (see [`AssetLockBuiltObserver`]).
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
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
        self.require_wallet_drain_persistence()?;
        let (path, out_point) = self
            .broadcast_funded_asset_lock_tracked(
                AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                &ASSET_LOCK_FUNDING_SOURCES,
                account_index,
                funding_type,
                identity_index,
                shielded_recipient,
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
    ) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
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

    /// Settles a build that is abandoned before it reached the broadcaster:
    /// the owner-guarded reservation is released across every contributing
    /// account and the in-broadcast fence comes down after it. The released
    /// verdict is recorded before the cleanup's first await, so a cancellation
    /// inside it still settles released — nothing was sent, and a pending-spend
    /// fence would wait for a spend that can never be observed. The caller
    /// drops the build→persist gate first.
    async fn abandon_unsent_build(
        &self,
        mut in_broadcast_pin: InBroadcastPin,
        funding_accounts: &[AccountType],
        tx: &Transaction,
        reservation_token: Option<key_wallet::ReservationToken>,
    ) {
        in_broadcast_pin.settle_released_on_drop();
        crate::wallet::reservations::release_reservation_after_rejected_broadcast(
            &self.wallet_manager,
            &self.wallet_id,
            funding_accounts,
            tx,
            reservation_token,
        )
        .await;
        in_broadcast_pin.settle_released();
    }

    /// The build → persist → track → broadcast pipeline every funded lock
    /// goes through. `shielded_recipient` is the Orchard address a shielded
    /// funding (Type 18) will pay; it is recorded on the row created here,
    /// so it is exactly as durable before dispatch as `operation_id`: flushed
    /// before the broadcast for a drain, queued before it otherwise.
    #[allow(clippy::too_many_arguments)]
    async fn broadcast_funded_asset_lock_tracked<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_sources: &[AccountTypePreference],
        source_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
        signer: &S,
        operation: Option<&AssetLockOperationContext>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_dispatch: impl FnOnce(OutPoint) + Send,
    ) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
        let source_index = asset_lock_child_index(source_index, "funding account index")?;
        let identity_index = asset_lock_child_index(identity_index, "identity index")?;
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
            self.build_serial_gate
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            GateGauge(&self.build_serial_gate)
        };
        let build_persist_guard = self.build_persist_serial.lock().await;

        // 1. Build the asset lock transaction. `funding_accounts` are the
        //    accounts that actually contributed inputs — a pooled build
        //    reserves in each of their own sets under the one token, so every
        //    release below has to reach all of them.
        //    `in_broadcast_pin` fences those inputs from the moment they were
        //    reserved — installed under the build's own write guard, so no
        //    competing build can sweep and re-reserve them across the durability
        //    gate and the broadcast await below. Every
        //    exit from here on settles it: released on the aborts that never
        //    reach the broadcaster and leave no row a restart could resume,
        //    and on a definitive rejection; left pending otherwise.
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

        // The tracked/logged amount is read back from the built payload —
        // for `Exact` it equals the requested value; for `DrainAll` the
        // builder computed it (Σ inputs − fee) and this is the only place
        // it is known.
        let locked_amount_duffs: u64 = match &tx.special_transaction_payload {
            Some(
                dashcore::blockdata::transaction::special_transaction::TransactionPayload::AssetLockPayloadType(p),
            ) => p.credit_outputs.iter().map(|o| o.value).sum(),
            _ => 0,
        };

        // Authoritative drain floor: judged on the BUILT payload, before the
        // lock is tracked or broadcast. An undersized drain (its consumers
        // derive `shield_amount = lock_value − pool_fee`, so a lock at or
        // below the fee is unconsumable) is abandoned: owner-guarded
        // reservation release (the build `.await`ed, so the reservation may
        // have been swept and re-owned) and no transaction reaches the wire.
        // The funding key index the build consumed is handed back, so the
        // next build of that funding type reuses it.
        //
        // The same verdict covers the asset-lock input cap: Dash Core relays
        // at most `max_asset_lock_transaction_inputs` (100) inputs and drops a
        // larger lock silently (`assetlocktx-too-many-inputs`), and Platform
        // consensus holds an instant proof to the same versioned bound —
        // tighter than the standard-transaction limit key-wallet's builder
        // applies. Any amount can cross it: a drain pools every eligible
        // input, and a fixed amount held only in many small coins selects as
        // many. An oversized lock is abandoned here rather than stranded on
        // the wire; the caller can consolidate the coins and build again.
        //
        // A fixed amount with a fee ceiling is abandoned the same way when the
        // selection pays more than the ceiling: the user approved a fee, and
        // this build would charge a higher one.
        let abandon =
            input_cap_violation(&tx, self.sdk.version(), false).or_else(|| match amount {
                AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(minimum),
                } if locked_amount_duffs < minimum => {
                    // Nothing was broadcast: `NotSent`, as a short selection.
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
                // Nothing reached the broadcaster, so the fence has no
                // transaction to protect: release it alongside the reservation
                // — but AFTER the cleanup, never before it. The cleanup awaits
                // the manager read lock, and an input that is unfenced while
                // still reserved-or-reusable is exactly the window the
                // contact-send path closes. This site's release is
                // owner-guarded by `reservation_token`, so a newer build's
                // reservation cannot be clobbered here even so; the ordering is
                // uniform across every settle-with-cleanup site rather than
                // resting on that one argument.
                //
                // The RELEASED verdict is recorded before the cleanup's first
                // await, so cancellation inside it still settles the fence as
                // released on drop: the abort is established and nothing was
                // sent, so a pending-spend settle there would fence inputs no
                // observed spend could ever clear — same shape as the
                // contact-send rejection arm.
                let mut in_broadcast_pin = in_broadcast_pin;
                in_broadcast_pin.settle_released_on_drop();
                crate::wallet::reservations::release_reservation_after_rejected_broadcast(
                    &self.wallet_manager,
                    &self.wallet_id,
                    &funding_accounts,
                    &tx,
                    reservation_token,
                )
                .await;
                {
                    // Only on the generation this build ran on. The build's
                    // guard has ended: the wallet may since have been removed
                    // and re-created from the same seed, and the new generation
                    // may already have published a lock at this very index.
                    let mut wm = self.wallet_manager.write().await;
                    if let Some((_, info)) = wm.get_wallet_mut_and_info_mut(&self.wallet_id) {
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

        // Persist the funding account's address pool now that the build marked
        // its index used. These asset-lock accounts fund OP_RETURN-payload
        // credit outputs that never appear as on-chain UTXOs, so SPV can never
        // rediscover the used index — the persisted pool is the only thing that
        // carries `funding_index` across a restart. For an INVITATION this write
        // is a security gate: the voucher key is exported into a bearer link, so
        // a failed persist would let the next restart reuse this index/key.
        // `store()` alone is only a buffer hint under the persistence contract
        // (backends may defer I/O until `flush`), so the invitation gate also
        // drives `flush()` — the contract's durability boundary — before
        // anything hits the wire. That flush succeeding is no proof by itself:
        // another flush of the wallet's records may have taken the buffered
        // pool and failed for good, dropping it, or have written an older
        // pool after it, so the gate trusts only a store no other flush can
        // have emptied or written over (`WalletPersister::store_durably`).
        // Aborting BEFORE broadcast is harmless (no tx on the wire); the other
        // asset-lock accounts keep their keys on-device, so they stay best-effort.
        let pool_durability = if operation.is_some() {
            // A drain runs only where a store is the commit
            // (`require_wallet_drain_persistence`), so no flush can drop its
            // pools: the flush here only notifies the host.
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
                // Only funding pools have been written: no lock row can be
                // recovered and no transaction was sent. Keep the consumed
                // funding index, but discard the unpublished outpoint.
                if let Some(operation) = operation {
                    operation.set(AssetLockOperationState::NotSent, None);
                }
                // The pooled build reserved every selected input across its
                // contributing accounts under `reservation_token`. Nothing
                // was broadcast, so abandon like the drain-floor branch
                // above: drop the serialization guard, owner-release across
                // every contributor, THEN surface the durability error —
                // otherwise an immediate retry cannot reselect the BIP44 /
                // BIP32 / DashPay inputs until the TTL sweep frees them. The
                // fence goes with the reservation for the same reason: the
                // broadcaster was never reached, so it protects nothing, and
                // leaving it would block the retry the release exists to enable.
                // It comes down AFTER the cleanup, not before — see the
                // drain-floor branch above for why every settle-with-cleanup
                // site keeps that order —
                // and the released verdict is recorded BEFORE the cleanup's
                // first await, so a cancellation inside it settles released
                // rather than opening an uncleanable pending-spend fence over
                // inputs that provably never went to the wire (same shape as
                // the drain-floor branch).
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

        // Only where the backend can record a recipient at all: a host without
        // the capability keeps the best-effort row every other funding has.
        let recipient_must_be_durable = operation.is_none()
            && shielded_recipient.is_some()
            && self
                .persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS);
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
        };
        if let Some(operation) = operation {
            operation.retain_checkpoint(tracked.clone());
            // No await separates the successful build, pool checkpoint and row
            // store. Only this boundary can durably expose the outpoint; retain
            // it if store/flush fails because the row may already be committed.
            operation.set(AssetLockOperationState::Pending, Some(out_point));
            // Hand the outpoint to the caller before the row is stored, so a
            // caller that watches persisted rows never sees this lock unowned.
            if let Some(on_built) = on_built {
                on_built(out_point);
            }
            // Durable BEFORE visible: a generic resume can broadcast any
            // tracked Built row immediately. No in-memory insertion is allowed
            // until both the row and the previously stored pools are flushed.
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
            operation.clear_checkpoint();
        } else if recipient_must_be_durable {
            // The recipient exists nowhere but this row: a lock recovered from
            // the chain after a kill carries none, and a resume would then pay
            // whatever address the caller names. So, like the drain above, the
            // row is durable BEFORE it is visible or sent, and a backend that
            // cannot record it stops the funding while nothing is on the wire.
            if let Some(on_built) = on_built {
                on_built(out_point);
            }
            let mut changeset = AssetLockChangeSet::default();
            changeset.asset_locks.insert(out_point, (&tracked).into());
            // Durable only once no other flush of the wallet's records can
            // have dropped the row (`WalletPersister::store_durably`): a flush
            // that succeeded over a buffer another one emptied would send a
            // lock whose recipient is on no disk.
            let durable = self.persister.store_durably(PlatformWalletChangeSet {
                asset_locks: Some(changeset),
                ..Default::default()
            });
            if let Err(error) = durable {
                // The row may be buffered (a backend that restores a failed
                // flush to its buffer) or on disk (a store that succeeded
                // before a failed flush, the row's own flush where another
                // one failed or was in progress beside it, or a flush still
                // in progress that took the row), and a restart would then
                // resume a funding reported here as not made. So its removal
                // is made durable too, before the inputs are released: only
                // queued behind the row, it would be lost with the process
                // where the row was not. A backend writes what it buffered in
                // the order it was stored, and applies removals after
                // upserts, so once the removal is on disk the row is not:
                // unless a flush inside the backend while the removal was
                // stored took the row without it and writes it afterwards,
                // which the removal's store does not answer for
                // (`WalletPersister::withdraw_durably`). The
                // funding index stays consumed, as for the pool gate above.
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
                        // Nothing was sent and no row is left to resume: an
                        // abort like the pool gate's, and the inputs come
                        // back for the next build.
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
                // Only the removal on disk, with no flush left that could
                // write the row after it, proves the row is gone. No way the
                // row's own store or flush failed does: a backend that does
                // not roll a failed round back may have written the row
                // before a later part of the store failed, one that keeps a
                // failed store or flush for later writes the row then, and a
                // flush that failed may have run beside another that wrote
                // it. So the row may be on disk, or reach it with a later
                // flush, where a restart resumes and sends it, and whether
                // this funding is made is not known here. It is reported as
                // that, not as a failure, and the inputs stay reserved and
                // fenced as after a send that may have gone out: a row is
                // never resumable while its inputs are re-spendable (see the
                // broadcast below), and a caller told the funding failed
                // would build it again from other inputs, a second lock
                // beside the one the restart sends. The fence ends on an
                // observed spend, which only a restart that finds the row
                // can bring; one that does not finds the inputs free.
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
            // Hand the outpoint to the caller before the row is persisted, so a
            // caller that watches persisted rows never sees this lock unowned.
            // Nothing is awaited between here and the queueing below, so once
            // the caller has the outpoint the lock is tracked and its row is
            // queued (the persist itself is best-effort: a failed store is only
            // logged).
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

        // 3. Broadcast. On a definitive pre-send rejection, untrack the
        //    `Built` row BEFORE releasing the funding reservation (held in
        //    every account of `funding_accounts`, under the one owner token):
        //    while the reservation is held the inputs
        //    cannot be re-selected by a new build, and once the row is gone
        //    `resume_asset_lock` can no longer re-drive the rejected
        //    transaction — so at no point is the row resumable while its
        //    inputs are re-spendable. A `MaybeSent` failure keeps both the
        //    reservation and the resumable row.
        //
        //    A resume that has snapshotted the row but not yet recorded its
        //    send is still `Built`, so `claim_resume_dispatch` excludes the
        //    removal. The exclusion survives an ambiguous cancellation after
        //    a possible send or observed proof, until the row advances.
        //
        //    The reported error type and the in-broadcast fence both follow the
        //    cleanup, never the broadcaster's verdict alone — they are decided
        //    by the one predicate. The definite-rejection contract is reported
        //    only when the row was actually untracked AND its reservation
        //    released, because that contract is precisely the promise that both
        //    happened; the fence — held ACROSS this await, which is what it is
        //    for — is freed on exactly that same condition and left as a
        //    pending-spend fence everywhere else, until the wallet observes the
        //    spend. A cancellation or unwind inside `broadcast` reaches no arm
        //    at all and settles as pending through `InBroadcastPin::drop`.
        on_dispatch(out_point);
        let broadcast_outcome = self.broadcaster.broadcast(&tx).await;
        if let Err(e) = broadcast_outcome {
            if matches!(e, crate::broadcaster::BroadcastError::Rejected { .. }) {
                // The rejection alone does NOT establish the released verdict
                // on this path — that is what the untrack guard below decides
                // — so nothing can be recorded on the pin before this await.
                // A cancellation inside it settles the pin as pending, which
                // is the correct least-informed state here: the `Built` row is
                // then still tracked (`untrack_asset_lock`'s only await is its
                // lock acquisition, before the removal — a cancelled call
                // cannot have half-removed the row), so `resume_asset_lock`
                // can still re-drive the transaction and the fence's observed
                // spend can still arrive.
                let cs_untrack = self.untrack_asset_lock(&out_point).await;
                // Release only when the Built row was actually removed. If
                // an untrack guard fired instead — the row advanced past
                // `Built`, or active/sticky resume state says this transaction
                // may already be live or committed to dispatch — the inputs
                // must stay reserved exactly like a `MaybeSent` outcome, or the
                // still-tracked row would be resumable while its inputs are
                // re-spendable.
                let removed_built_row = cs_untrack.removed.contains(&out_point);
                if operation.is_some() && removed_built_row {
                    if let Err(error) = self.persister.store(PlatformWalletChangeSet {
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
                    if let Err(error) = self.persister.flush() {
                        tracing::warn!(%out_point, %error, "rejected drain removed inline; flush notification failed");
                    }
                } else {
                    self.queue_asset_lock_changeset(cs_untrack);
                }
                if removed_built_row {
                    // Provably nothing on the wire and the row is gone: free the
                    // fence with the reservation so the rebuild can reselect —
                    // the fence coming down LAST, after the cleanup await, so
                    // the input is never unfenced while still reusable (see
                    // the drain-floor branch for the full window).
                    //
                    // The released verdict IS established now — rejected AND
                    // unresumable — so it is recorded before the cleanup's
                    // first await: a cancellation inside the cleanup must
                    // settle released, not fence inputs whose transaction was
                    // never sent and can no longer be resumed (same shape as
                    // the contact-send rejection arm).
                    // The durable row is gone. Publish the known-unsent result
                    // before cancellable cleanup can leave a stale context.
                    if let Some(operation) = operation {
                        operation.set(AssetLockOperationState::NotSent, None);
                    }
                    let mut in_broadcast_pin = in_broadcast_pin;
                    in_broadcast_pin.settle_released_on_drop();
                    crate::wallet::reservations::release_reservation_after_rejected_broadcast(
                        &self.wallet_manager,
                        &self.wallet_id,
                        &funding_accounts,
                        &tx,
                        reservation_token,
                    )
                    .await;
                    in_broadcast_pin.settle_released();
                } else {
                    // An untrack guard fired: the row advanced past `Built`, or
                    // resume state says the transaction may already be live or
                    // committed to dispatch. The reservation stays held, and
                    // so must the fence.
                    in_broadcast_pin.settle_pending_spend();
                    // The cleanup did not run, so the definite-rejection
                    // contract does not hold either. `TransactionBroadcast`
                    // promises the caller that the row is gone, the inputs are
                    // free, and a rebuild is safe; here the row is still
                    // tracked and resumable and its inputs are still reserved
                    // and fenced, so a caller honouring that promise would
                    // rebuild from other UTXOs and create a SECOND asset lock.
                    // The concurrent resume may have sent the transaction or
                    // may still be committed to dispatch. The contract that
                    // matches what is actually true is the unknown outcome: do
                    // not retry; the row and its reservation are intact, so
                    // resume the existing lock.
                    //
                    // The price is that the reservation and the fence outlive
                    // this call: the fence ends on an observed spend, and no
                    // second cleanup pass exists to reconsider once the
                    // concurrent resume settles. That is the same price every
                    // ambiguous outcome already pays, and it is the only side
                    // that is safe to be wrong on — the row stays tracked and
                    // resumable, so the value behind it is recovered by a
                    // later resume rather than lost.
                    tracing::warn!(
                        %txid,
                        error = %e,
                        "asset lock broadcast was rejected, but resume state excludes \
                         cleanup of the same row; keeping the row and its funding \
                         reservation and reporting an unknown outcome rather than a \
                         definite rejection"
                    );
                    // The row stays tracked; the outcome is unknown, so the
                    // error is `MaybeSent` and names no lock.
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
                // Ambiguous `MaybeSent`: the transaction may be on the network.
                // Its row stays tracked and resumable (the tracked asset-lock
                // list offers it); the error names no lock.
                in_broadcast_pin.settle_pending_spend();
                return Err(self.funded_lock_error(e.into(), Some(out_point)).await);
            }
            // Rejected, and the row is gone with its reservation: provably
            // never sent.
            return Err(e.into());
        }
        // Accepted. On the DAPI broadcaster nothing was injected locally, so the
        // inputs are still selectable here until the spend is observed.
        in_broadcast_pin.settle_pending_spend();

        // 4. Transition to Broadcast only if no concurrent flow advanced the
        //    row while this call awaited the network. Replacing a finalized
        //    status here would retain its proof under the weaker status.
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

    /// Proof half of [`Self::create_funded_asset_lock_proof`] — steps 5–6:
    /// wait for the InstantSend/ChainLock proof of an already-broadcast asset
    /// lock, upgrade it when Platform would reject it, and attach it to the
    /// tracked row.
    pub(crate) async fn wait_for_funded_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        // The lock is broadcast: every failure here leaves it held (or, once
        // it is gone, `MaybeSent`), never `NotSent`.
        self.with_funded_lock(Some(*out_point), async {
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

            // 6. Attach proof — status matches the proof type received —
            //    and queue the final changeset.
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

/// `index` as a BIP32 child index. One of 2^31 or above names no account, so
/// the build is refused before anything is reserved.
fn asset_lock_child_index(index: u32, name: &str) -> Result<ChildIndex, PlatformWalletError> {
    ChildIndex::new(index).map_err(|e| {
        PlatformWalletError::AssetLockTransaction(format!("Invalid {name} {index}: {e}"))
    })
}

fn resolve_public_drain_amount(
    amount: AssetLockBuildAmount,
    funding_type: AssetLockFundingType,
    platform_version: &dpp::version::PlatformVersion,
) -> Result<AssetLockBuildAmount, PlatformWalletError> {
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
            let pool_fee = super::shield_from_asset_lock_pool_fee(
                super::shield_from_asset_lock_num_actions(0),
                platform_version,
            )?;
            super::drain_lock_floor(Some(caller_floor), pool_fee)
        }
        AssetLockFundingType::AssetLockAddressTopUp => {
            let required =
                crate::wallet::platform_addresses::minimum_address_funding_asset_lock_duffs(
                    1,
                    platform_version,
                );
            caller_floor.max(required)
        }
        AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound => {
            let required = super::minimum_identity_top_up_asset_lock_duffs(platform_version)?;
            caller_floor.max(required)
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

/// Map a key-wallet [`AssetLockError`] to a [`PlatformWalletError`], promoting
/// every coin-selection shortfall shape to the typed
/// [`PlatformWalletError::AssetLockInsufficientFunds`] so callers get one
/// structured shortfall contract instead of a string
/// they must pattern-match:
///
///   - `BuilderError::InsufficientFunds` / `SelectionError::InsufficientFunds`
///     carry their own exact `available`/`required` duff amounts — preserved
///     verbatim.
///   - `SelectionError::NoUtxosAvailable` — the zero-spendable-candidate case,
///     the MOST extreme shortfall — carries no amounts, so it would otherwise
///     fall through to the generic string form while *partial* shortfalls
///     stayed typed. It maps to `available: 0` against the caller's
///     `requested` target, keeping the empty candidate set on the same
///     structured path.
///
/// `requested` is the caller's target in duffs. On a drain build the target is
/// the zero credit-output placeholder (key-wallet rewrites the value to
/// `Σ inputs − fee`), so the mapper substitutes the drain floor —
/// `minimum_lock_duffs.unwrap_or(0)` — as `required`: an empty account reports
/// `available: 0` against the configured floor (positive for the shielded
/// flow, which installs the Type 18 pool-fee floor before building), and 0
/// only when no floor was supplied. The floor is additionally enforced
/// downstream by `broadcast_funded_asset_lock_with_funding` against the built
/// payload.
///
/// `BuilderError::FundsAwaitingFinality` is not a shortfall: the coins exist
/// but are not final yet, so it maps to the typed
/// [`PlatformWalletError::AssetLockFundsAwaitingFinality`] instead.
///
/// Every other builder error keeps the pre-existing generic
/// `AssetLockTransaction` string form.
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
