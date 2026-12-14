//! Asset lock transaction building.
//!
//! Contains methods for building asset lock transactions, peeking at funding
//! addresses, and the unified `create_funded_asset_lock_proof` entry point.

use crate::broadcaster::TransactionBroadcaster;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::changeset::{AssetLockRecipient, ShieldedRecipientRaw};
use dashcore::Address as DashAddress;
use dashcore::{OutPoint, ScriptBuf, Transaction, TxOut};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, DerivationPath};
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
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;

use crate::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, AssetLockChangeSet, PersistenceCapabilities,
    PersistenceError, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::core::{InBroadcastPin, CORE_FEE_RATE_DUFFS_PER_KB};
use crate::wallet::persister::NotDurable;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::ASSET_LOCK_FUNDING_SOURCES;

use super::funding_account::funding_account_type;
use super::manager::AssetLockManager;
use super::top_up_floor::min_top_up_duffs;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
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
///   `DrainAccountBalance`) the lock is tracked in memory first, so
///   in-memory listings can show it just before the callback runs, and its
///   row is queued best-effort afterwards. The callback does not run when
///   the wallet is gone at tracking. A broadcaster rejection is not by
///   itself the verdict: the lock is removed again only if its `Built` row
///   is still there to remove. If a concurrent resume has claimed or
///   advanced the row, the wallet keeps it and its inputs reserved and the
///   call fails with [`PlatformWalletError::TransactionBroadcastUnconfirmed`],
///   so callers go by the wallet's returned error, not the broadcaster's.
///   Once removed, only an unbound identity top-up recording the identity
///   it pays (below) has that removal made durable; every other lock's
///   removal is queued best-effort and the call fails with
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
/// - For a lock whose row records its recipient durably (an unbound identity
///   top-up, or a shielded funding on a backend that records shielded
///   recipients) the callback likewise runs before the row is stored and
///   flushed and before the lock is tracked. If that store fails, the row's
///   removal is stored behind it: once that removal is durable the inputs are
///   released and the call fails with
///   [`PlatformWalletError::AssetLockAbandonedBeforeSend`], and nothing was
///   sent; otherwise the row may come back after a restart, the inputs stay
///   reserved, and the call fails with
///   [`PlatformWalletError::TransactionBroadcastUnconfirmed`].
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

/// Hold a top-up lock (bound or unbound) to Platform's top-up minimum
/// ([`min_top_up_duffs`]) wherever it is built, before anything is selected,
/// reserved or broadcast: Core accepts a smaller lock, but Platform refuses to
/// top up from it, stranding its funds. An exact amount below the minimum is
/// refused, with or without a fee ceiling; a drain gets it as its floor, which the build enforces on the
/// built lock's value. Other funding types pass through unchanged.
fn hold_top_up_to_minimum(
    funding_type: AssetLockFundingType,
    amount: AssetLockBuildAmount,
) -> Result<AssetLockBuildAmount, PlatformWalletError> {
    if !matches!(
        funding_type,
        AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound
    ) {
        return Ok(amount);
    }
    let min_duffs = min_top_up_duffs()?;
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
        // Every top-up lock, whichever entry builds it: the funded pipeline,
        // the funded-proof export and the build-only (signed-transaction)
        // export all come through here.
        let amount = hold_top_up_to_minimum(funding_type, amount)?;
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

        // Only on the generation this manager was created for. A caller can
        // await (an identity lookup, a quote) between taking its handle and
        // building, and the wallet can be removed and re-created under the
        // same id meanwhile: the info found here would be the replacement's,
        // and the pin below would be created on its generation, so the
        // pre-broadcast generation check would pass and the stale handle would
        // spend the replacement's funds. Checked before anything is derived,
        // reserved or signed, under the write guard the pin is created under,
        // so the generation cannot change in between.
        if !Arc::ptr_eq(&info.generation, &self.generation) {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }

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
            Self::release_discarded_build_inputs(
                &mut info.core_wallet,
                &result.transaction,
                &result.funding_accounts,
                result.reservation_token,
            );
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
    ) -> Result<(), PersistenceError> {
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
        recipient: Option<AssetLockRecipient>,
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
            recipient,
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
    pub async fn create_funded_asset_lock_proof_with_funding<S: ExtendedPubKeySigner>(
        &self,
        amount: AssetLockBuildAmount,
        funding_account: AssetLockFundingAccount,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        signer: &S,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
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
            recipient,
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
        recipient: Option<AssetLockRecipient>,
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
        recipient: Option<AssetLockRecipient>,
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

    /// Hand back the funding key index of a lock that provably never reached
    /// the network and can no longer be resumed: nothing was sent, and
    /// nothing on chain would ever mark the index used, so kept it would use
    /// up one of the account's few pre-generated addresses on every such exit,
    /// until none is left to build on. Only on the generation the build ran
    /// on, which a replacement wallet may since have built at this very
    /// index. Not for an invitation: its funding key becomes a bearer
    /// voucher, so an index once handed out is never reused.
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
    ) {
        if funding_type == AssetLockFundingType::IdentityInvitation {
            return;
        }
        let mut wm = self.wallet_manager.write().await;
        if let Some((_, info)) = wm.get_wallet_mut_and_info_mut(&self.wallet_id) {
            if in_broadcast_pin.is_on(&info.generation) {
                let released = Self::release_discarded_funding_index(
                    &mut info.core_wallet,
                    funding_type,
                    identity_index,
                    path,
                );
                if let Some(released) = released {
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

    /// Stores the removal of an unsent lock's row and makes it durable, before
    /// the caller releases the lock's inputs: a removal that is lost would
    /// bring the `Built` row back after a restart, resumable to its
    /// recipient, while the released inputs fund the user's next attempt, and
    /// the recipient would be paid twice.
    ///
    /// Through [`WalletPersister::withdraw_durably`](crate::wallet::persister::WalletPersister::withdraw_durably):
    /// `Ok` only once the removal is on disk and no flush can still write the
    /// row after it.
    fn store_lock_removal_durably(&self, removal: AssetLockChangeSet) -> Result<(), NotDurable> {
        self.persister.withdraw_durably(PlatformWalletChangeSet {
            asset_locks: Some(removal),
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
    pub(crate) fn require_identity_recipient_persistence(&self) -> Result<(), PlatformWalletError> {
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

    /// The build → persist → track → broadcast pipeline every funded lock
    /// goes through. `recipient` is who the lock will pay. For a shielded
    /// funding (Type 18, the Orchard address) and an unbound identity top-up
    /// (the identity) it is recorded on the row created here (see
    /// [`recorded_recipients`]), so it is exactly as durable before dispatch
    /// as `operation_id`: flushed before the broadcast for a drain, and for a
    /// recipient the backend can record; queued before it otherwise.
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
    ) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
        let source_index = asset_lock_child_index(source_index, "funding account index")?;
        let identity_index = asset_lock_child_index(identity_index, "identity index")?;
        if operation.is_some() {
            self.require_wallet_drain_persistence()?;
        }
        let (shielded_recipient, identity_recipient) =
            recorded_recipients(funding_type, recipient)?;
        if identity_recipient.is_some() {
            self.require_identity_recipient_persistence()?;
        }
        let amount = hold_top_up_to_minimum(funding_type, amount)?;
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
        // Owned, so an abandoned build's settling task can carry it past a
        // cancelled caller.
        let build_persist_guard = Arc::clone(&self.build_persist_serial).lock_owned().await;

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
        // For an unbound identity top-up the pool is the only record of the
        // credit output's key index, which a resume after a restart needs to
        // sign the top-up: it is not stored here but in the same durable
        // changeset as the row that records the recipient (below), so the two
        // reach disk together or not at all, and a flush between two separate
        // writes cannot commit the row without it.
        // Aborting BEFORE broadcast is harmless (no tx on the wire); the other
        // asset-lock accounts keep their keys on-device, so they stay best-effort.
        let (funding_pools, row_funding_pools) = if identity_recipient.is_some() {
            (Vec::new(), funding_pools)
        } else {
            (funding_pools, Vec::new())
        };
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
        // An identity recipient always: the backend's capability was required
        // before the build.
        let recipient_must_be_durable = operation.is_none()
            && (identity_recipient.is_some()
                || (shielded_recipient.is_some()
                    && self
                        .persister
                        .persistence_capabilities()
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
        // A rejected lock's row is removed durably only for a drain and for an
        // unbound top-up recording the identity it pays: a lost removal would
        // let that row come back after a restart and be resumed, paying a
        // third party a second time after the user re-sent. Every other row is
        // removed best-effort, as before #5924; the case where its removal is
        // lost is tracked in a follow-up issue (#6308).
        let pays_recorded_identity = operation.is_none() && tracked.identity_recipient.is_some();
        let removal_must_be_durable = operation.is_some() || pays_recorded_identity;
        // Put back if that durable removal fails (below). A drain's row is
        // not: its operation context recovers it.
        let kept_on_uncertain_removal = pays_recorded_identity.then(|| tracked.clone());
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
            self.track_asset_lock(tracked, in_broadcast_pin.generation())
                .await;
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
            // have dropped the row (`WalletPersister::store_durably`), and
            // with the funding pool for an unbound top-up (see the pool gate
            // above): a resume after a restart signs with the key index it
            // records.
            let durable = self.persister.store_durably(PlatformWalletChangeSet {
                asset_locks: Some(changeset),
                account_address_pools: row_funding_pools,
                ..Default::default()
            });
            if let Err(error) = durable {
                // Only a transient failure lets a new call get past it: a
                // backend's transient error, or another flush still settling.
                let transient = match &error {
                    NotDurable::Store(source) | NotDurable::Flush(source) => source.is_transient(),
                    NotDurable::OtherFlushUnsettled => true,
                    NotDurable::Lost => false,
                };
                // The row may survive the failure: a failed flush may leave it
                // buffered (a backend that restores a failed flush to its
                // buffer) or committed (a store that succeeded before it), and
                // a refused store may still have written it (a host without
                // atomic changesets can write the row and fail on its recipient
                // sidecar). A later flush or a restart would then surface a
                // resumable row. Its removal is stored behind it — stores apply
                // removals after upserts, and a buffered removal commits with
                // the row it cancels — and made durable before the inputs are
                // released: on a buffered backend another flush may already
                // have committed the row, and a removal left only buffered
                // would be lost with a crash. If the removal is refused or
                // cannot be made durable, the row may outlive this call:
                // releasing its inputs would let the user's retry be funded
                // while a restart re-broadcasts the abandoned lock and pays
                // the recipient a second time. The reservation and the
                // in-broadcast fence then stay held, as for an uncertain
                // removal after a rejected broadcast. Once the removal is
                // durable nothing can send the lock, so its funding index is
                // handed back, before the build→persist gate is dropped.
                let removal = self.store_lock_removal_durably(AssetLockChangeSet {
                    removed: [out_point].into(),
                    ..Default::default()
                });
                // The row may have been committed by another flush before its
                // removal, and the wallet removed and loaded again meanwhile:
                // the replacement may then track the lock and resume it, so
                // nothing here may report the build abandoned. A load
                // re-reads the store after the wallet it replaces is gone,
                // just before publishing, so once the removal is durable a
                // generation that is still the wallet's proves no replacement
                // can hold the row. Otherwise the outcome is unknown: the
                // index, inputs and fence stay, as on the send path's
                // generation check.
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
                let kind = if identity_recipient.is_some() {
                    "identity"
                } else {
                    "shielded"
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
                            "asset lock {out_point} was not sent, but its {kind} recipient \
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
                            "asset lock {out_point} was not sent by this call, but its {kind} \
                             recipient was not made durable before dispatch and wallet {} was \
                             removed meanwhile, so a wallet now under that id may have \
                             restored the lock and may still send it; resume it instead of \
                             funding another: {error}",
                            hex::encode(self.wallet_id)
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
                    reason: format!(
                        "its {kind} recipient was not made durable before dispatch: {error}"
                    ),
                    retryable: transient,
                });
            }
            self.track_asset_lock(tracked, in_broadcast_pin.generation())
                .await;
        } else {
            let cs_built = self
                .track_asset_lock(tracked, in_broadcast_pin.generation())
                .await;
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
        //
        //    The send runs under the build generation's lifecycle gate, after
        //    checking that generation is still the wallet's: a removal can
        //    otherwise complete while the build or its durability gate is
        //    awaiting, discarding the reservation, and a stale handle would then
        //    push the removed wallet's transaction onto the network beside
        //    whatever the wallet (or one re-created under its id) builds from
        //    the same inputs. A removed generation sends nothing. The gate is
        //    taken holding no manager lock, as teardown takes it.
        //
        //    It is taken without waiting. A shielded funding reaches here
        //    holding `shield_guard`, which ranks after the gate: a bind holds
        //    the gate and waits for `shield_guard`, so waiting here behind a
        //    teardown queued behind that bind would deadlock all three. A
        //    gate held or queued for by a teardown means the generation is
        //    being removed; waiting would only reach the removed-generation
        //    outcome below, so it is reported now.
        let lifecycle = in_broadcast_pin.generation().try_payment_guard_owned();
        let is_current = lifecycle.is_some()
            && self
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&self.wallet_id)
                .is_some_and(|info| in_broadcast_pin.is_on(&info.generation));
        if !is_current {
            // This generation's teardown has completed; there is nothing left
            // for its gate to exclude.
            drop(lifecycle);
            // Nothing was sent by this call, but the outcome is unknown, never
            // a retry-safe removal: the row was published (and possibly
            // stored) before the gate, so a resume may have sent it already,
            // a wallet re-created under this id may have restored it, or a
            // load may be about to publish it from the store. None of that can
            // be ruled out from here, and deleting the row then releasing the
            // inputs would let the caller's retry pay the recipient twice. The
            // row and the in-broadcast fence stay; the caller resumes this
            // outpoint (or lets the row settle) instead of retrying.
            in_broadcast_pin.settle_pending_spend();
            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                format!(
                    "asset lock {out_point} was not sent by this call: wallet {} was removed \
                     (or was being removed) before the send, and the lock may still be sent by \
                     a resume or by the \
                     wallet now under that id, so its row and inputs stay; resume it instead \
                     of funding another",
                    hex::encode(self.wallet_id)
                ),
            ));
        }
        on_dispatch(out_point);
        let broadcast_outcome = self.broadcaster.broadcast(&tx).await;
        // On an error the gate stays held through the cleanup below (every
        // arm returns): a teardown that completed in between could otherwise
        // hand the outpoint to a wallet re-created under this id, whose
        // resume the cleanup's claim check would not see.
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
                // A drain's or a recorded-identity top-up's row is removed
                // durably (see `removal_must_be_durable`): the retry verdict
                // is given only once its removal is durable.
                if removed_built_row && removal_must_be_durable {
                    let kind = if operation.is_some() {
                        "drain"
                    } else {
                        "identity top-up"
                    };
                    if let Err(error) = self.store_lock_removal_durably(cs_untrack) {
                        // The durable removal is unknown. A failed flush lands
                        // here only on a buffered backend, which may not have
                        // committed the removal; on one that commits each
                        // store inline the removal is already durable, and a
                        // failed notification must not strand the context or
                        // the inputs.
                        //
                        // The row may come back after a restart, so the inputs
                        // stay reserved and fenced, and the outcome is unknown
                        // rather than a retry-safe rejection: a retry funded
                        // from other coins could pay twice.
                        //
                        // A drain's row stays out of memory: a generic resume
                        // must never dispatch it, and its operation context,
                        // still `Pending` with this outpoint, recovers it.
                        // A recorded-identity top-up's row is stored durably
                        // again, as at its build (a resume may send it at once,
                        // and the recipient exists nowhere else), then put
                        // back, `Built`: the unknown outcome's "resume this
                        // outpoint" finds it, a resume re-broadcasts it
                        // (`Rejected` with the production broadcaster means
                        // only that this send never left the device) and pays
                        // the identity once, and the fence ends on its spend.
                        // If the store fails too, or the wallet was replaced
                        // meanwhile (the generation check in
                        // `track_asset_lock`), it stays out.
                        let kept = match kept_on_uncertain_removal {
                            Some(row) => {
                                let mut again = AssetLockChangeSet::default();
                                again.asset_locks.insert(out_point, (&row).into());
                                let restored = self
                                    .persister
                                    .store_durably(PlatformWalletChangeSet {
                                        asset_locks: Some(again),
                                        ..Default::default()
                                    })
                                    .is_ok();
                                restored
                                    && self
                                        .track_asset_lock(row, in_broadcast_pin.generation())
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
                    // Rejected, and its row durably gone: nothing can send the
                    // lock, so its funding index goes back too. Only after a
                    // durable removal (a drain or a recorded-identity
                    // top-up): every other type's removal is only queued
                    // (#6308), so its row may come back after a restart, and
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
                        let build_persist_guard = self.build_persist_serial.lock().await;
                        self.hand_back_unsent_funding_index(
                            &in_broadcast_pin,
                            funding_type,
                            identity_index,
                            &path,
                        )
                        .await;
                        drop(build_persist_guard);
                    }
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
        drop(lifecycle);
        // Accepted. On the DAPI broadcaster nothing was injected locally, so the
        // inputs are still selectable here until the spend is observed.
        in_broadcast_pin.settle_pending_spend();

        // 4. Transition to Broadcast only if no concurrent flow advanced the
        //    row while this call awaited the network. Replacing a finalized
        //    status here would retain its proof under the weaker status.
        //    The gate is no longer held, so the wallet can be removed, or the
        //    row with it, before this write. The network has the lock by then:
        //    a "wallet not found" or "not tracked" here must not reach the
        //    caller as one, since `WalletNotFound` reads as nothing sent and a
        //    retry would fund a second lock. Such a miss is the unknown
        //    outcome the removed-generation path reports.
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
        if let Some(cs_broadcast) = advanced {
            self.queue_asset_lock_changeset(cs_broadcast);
        }

        Ok((path, out_point))
    }

    /// Proof half of [`Self::create_funded_asset_lock_proof`] — steps 5–6:
    /// wait for the InstantSend/ChainLock proof of an already-broadcast asset
    /// lock, upgrade it when Platform would reject it, and attach it to the
    /// tracked row.
    ///
    /// Every caller has had the lock accepted by the network, so a missing
    /// wallet or row (or a failed lookup of it) here is reported as the
    /// unknown outcome [`PlatformWalletError::TransactionBroadcastUnconfirmed`],
    /// never as `WalletNotFound`, which reads as nothing sent. A finality
    /// timeout and a confirmed use keep their own errors.
    pub(crate) async fn wait_for_funded_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        // The lock is broadcast: every failure here leaves it held (or, once
        // it is gone, `MaybeSent`), never `NotSent`.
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
    /// A `WalletNotFound` or `AssetLockProofWait` once the wallet or the
    /// lock's row is gone becomes the unknown outcome
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`]: the lock is
    /// out, nothing tracked is left to resume, and a retry that funds another
    /// lock would pay twice. While the row is still tracked (a read that
    /// failed, say) the error is kept, and the funded-lock seam names the
    /// lock as held. Every other error is kept too.
    async fn after_acceptance(
        &self,
        out_point: &OutPoint,
        before: &str,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        if !matches!(
            error,
            PlatformWalletError::WalletNotFound(_) | PlatformWalletError::AssetLockProofWait(_)
        ) || self.tracked_resume_metadata(out_point).await.is_some()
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
            hex::encode(self.wallet_id)
        ))
    }

    async fn wait_for_accepted_asset_lock_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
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
    }
}

/// The recipients the tracked row of a new lock records, as
/// `(shielded_recipient, identity_recipient)`.
///
/// - A shielded funding records its Orchard address when it has one.
/// - An unbound identity top-up must name the identity it pays: its credit
///   output is the next address of the wallet's unbound top-up account, so
///   nothing on chain names the identity, and a lock built without a record
///   could later be resumed into whichever identity a recovery passes.
/// - A bound top-up may name its identity, but records nothing: the account's
///   registration index already names it.
/// - Every other pairing of a funding type and a recipient is refused, so a
///   recipient is never silently dropped.
fn recorded_recipients(
    funding_type: AssetLockFundingType,
    recipient: Option<AssetLockRecipient>,
) -> Result<(Option<ShieldedRecipientRaw>, Option<Identifier>), PlatformWalletError> {
    match (funding_type, recipient) {
        (
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            Some(AssetLockRecipient::Shielded(raw)),
        ) => Ok((Some(raw), None)),
        (AssetLockFundingType::IdentityTopUpNotBound, Some(AssetLockRecipient::Identity(id))) => {
            Ok((None, Some(id)))
        }
        (AssetLockFundingType::IdentityTopUpNotBound, _) => {
            Err(PlatformWalletError::InvalidParameter(
                "an unbound identity top-up lock must name the identity it pays".into(),
            ))
        }
        (AssetLockFundingType::IdentityTopUp, Some(AssetLockRecipient::Identity(_)))
        | (_, None) => Ok((None, None)),
        (funding_type, Some(recipient)) => Err(PlatformWalletError::InvalidParameter(format!(
            "a {funding_type:?} asset lock cannot record recipient {recipient:?}"
        ))),
    }
}

/// `index` as a BIP32 child index. One of 2^31 or above names no account, so
/// the build is refused before anything is reserved.
fn asset_lock_child_index(index: u32, name: &str) -> Result<ChildIndex, PlatformWalletError> {
    ChildIndex::new(index).map_err(|e| {
        PlatformWalletError::AssetLockTransaction(format!("Invalid {name} {index}: {e}"))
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

/// The funding of an abandoned build whose index is handed back once the
/// lock is durably gone from a wallet still current.
struct AbandonedFunding {
    funding_type: AssetLockFundingType,
    identity_index: ChildIndex,
    path: DerivationPath,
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
                    .wallet_manager
                    .read()
                    .await
                    .get_wallet_info(&manager.wallet_id)
                    .is_some_and(|info| pin.is_on(&info.generation));
            if still_current {
                pin.settle_released_on_drop();
                manager
                    .hand_back_unsent_funding_index(
                        &pin,
                        funding.funding_type,
                        funding.identity_index,
                        &funding.path,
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
