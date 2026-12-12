//! Shielded spend, transfer, unshield, withdrawal, identity, token, and private
//! document entry points on [`PlatformWallet`].

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dashcore::address::NetworkUnchecked;
use dashcore::{Address as CoreAddress, Network};
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::TokenContractPosition;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::shielded::builder::OrchardProver;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use grovedb_commitment_tree::PaymentAddress;
use tokio::sync::{MutexGuard, RwLockReadGuard};

use super::note_selection::{
    ensure_positive_amount, ShieldedSpendAmount, ShieldedSpendKind, ShieldedSpendPlan,
};
use super::operations::{
    discharge_read_back_private_payments, identity_create_from_shielded_pool,
    identity_top_up_from_pool_with_metadata, plan_spend,
    private_document_create_from_pool_with_metadata, shield_from_identity_to, shield_to,
    token_purchase_from_pool, token_shielded_transfer, token_unshield, transfer_once_claimed,
    unshield_with_plan, withdraw_with_plan, PrivateDocumentPurpose, ShieldedTokenPurchaseOutcome,
    ShieldedTokenSpendOutcome,
};
use super::sync::balances_across;
use super::token_pool_identity::{
    token_direct_purchase_to_pool_from_identity, token_mint_to_pool_from_identity,
    token_shield_from_identity, TokenPoolDepositor,
};
use super::token_pool_identity_spend::{
    token_shielded_transfer_from_identity, TokenPoolIdentitySpender,
};
use super::{
    is_shielded_identity_account, AccountViewingKeys, NetworkShieldedCoordinator, OrchardKeySet,
    ShieldedStore, SubwalletId,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{dashpay_contract, seed_verified_key_ids};
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::{
    AutoAcceptProofSource, BlockTime, ContactCryptoProvider, ContactRequest, EstablishedContact,
    NewPrivateDocumentEntry, PaymentStarted, PrivateDocumentEntryCreated,
};

/// Payment parameters supplied only when [`PlatformWallet::accept_contact_request_replying_in_kind`]
/// replies privately.
pub struct PrivateReplyPayment<P, Seed> {
    pub coordinator: Arc<NetworkShieldedCoordinator>,
    pub seed: Seed,
    pub account: u32,
    pub prover: P,
}

/// Guards held while a shielded spend runs: wallet generation lifecycle gate
/// and coordinator operation admission.
pub(crate) struct ShieldedSpendAdmission<'a> {
    _lifecycle: RwLockReadGuard<'a, ()>,
    _operation: RwLockReadGuard<'a, ()>,
}

/// Guards held while a config-serialized token-pool spend runs.
struct ShieldedSpendConfigAdmission<'a> {
    _admission: ShieldedSpendAdmission<'a>,
    _config: MutexGuard<'a, ()>,
}

/// Decode a 43-byte raw Orchard payment address.
fn parse_orchard_address(raw: &[u8; 43]) -> Result<PaymentAddress, PlatformWalletError> {
    Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(raw)).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError("invalid Orchard payment address bytes".to_string())
    })
}

/// Verify a bech32m recipient's network class matches `network` before decoding.
fn check_recipient_hrp(recipient: &str, network: Network) -> Result<(), PlatformWalletError> {
    let addr_is_mainnet = PlatformAddress::is_mainnet_bech32m(recipient).map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("invalid platform address: {e}"))
    })?;
    if addr_is_mainnet != (network == Network::Mainnet) {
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

impl PlatformWallet {
    // -----------------------------------------------------------------
    // Admission & key helpers
    // -----------------------------------------------------------------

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

    /// Admit a spend: lifecycle gate -> operation guard -> brief config-locked binding check.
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

    /// Admit a spend while keeping `shielded_config_lock` held through settlement.
    async fn admit_shielded_spend_with_config<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<ShieldedSpendConfigAdmission<'a>, PlatformWalletError> {
        let admission = self.admit_current_generation(coordinator).await?;
        let config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        Ok(ShieldedSpendConfigAdmission {
            _admission: admission,
            _config: config,
        })
    }

    /// Admit a pool payment without waiting on `shielded_config_lock`.
    async fn admit_shielded_payment<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<ShieldedSpendAdmission<'a>, PlatformWalletError> {
        let admission = self.admit_current_generation(coordinator).await?;
        self.ensure_shielded_bound_on(coordinator)?;
        Ok(admission)
    }

    /// Admit a single-flight shield-class spend (`shield_guard`), releasing
    /// admission while waiting on an in-flight operation.
    async fn admit_single_flight_shielded_spend<'a>(
        &'a self,
        coordinator: &'a Arc<NetworkShieldedCoordinator>,
    ) -> Result<(ShieldedSpendAdmission<'a>, MutexGuard<'a, ()>), PlatformWalletError> {
        let _turn = match self.shielded.shield_turn.try_lock() {
            Ok(turn) => turn,
            Err(_) => {
                drop(self.admit_shielded_spend(coordinator).await?);
                self.shielded.shield_turn.lock().await
            }
        };
        loop {
            let admission = self.admit_shielded_spend(coordinator).await?;
            if let Ok(single_flight) = self.shield_guard.try_lock() {
                return Ok((admission, single_flight));
            }
            drop(admission);
            drop(self.shield_guard.lock().await);
        }
    }

    /// Read and clone the bound viewing keys for `account`.
    async fn read_bound_account_views(
        &self,
        account: u32,
    ) -> Result<AccountViewingKeys, PlatformWalletError> {
        let guard = self.shielded_keys.read().await;
        guard
            .as_ref()
            .ok_or(PlatformWalletError::ShieldedNotBound)?
            .get(&account)
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "shielded account {account} not bound"
                ))
            })
    }

    /// Transiently re-derive `account`'s full `OrchardKeySet` from `seed` and
    /// verify it matches the bound viewing key.
    pub(crate) async fn derive_spend_keyset(
        &self,
        seed: &[u8],
        account: u32,
    ) -> Result<OrchardKeySet, PlatformWalletError> {
        let bound_fvk = self
            .read_bound_account_views(account)
            .await?
            .full_viewing_key
            .to_bytes();
        let keyset = OrchardKeySet::from_seed(seed, self.sdk.network, account)?;
        if keyset.full_viewing_key.to_bytes() != bound_fvk {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed does not derive the bound viewing key for shielded account {account}"
            )));
        }
        Ok(keyset)
    }

    /// Write back a proof-attested identity balance if `identity_id` is managed locally.
    async fn persist_identity_balance_writeback(
        &self,
        identity_id: &Identifier,
        balance: Credits,
        metadata: ResponseMetadata,
    ) -> Credits {
        let mut wm = self.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&self.wallet_id)
            .and_then(|info| info.identity_manager.managed_identity_mut(identity_id));
        match managed {
            Some(managed) => managed.persist_confirmed_balance(
                balance,
                BlockTime::from(metadata),
                &self.persister,
            ),
            None => balance,
        }
    }

    // -----------------------------------------------------------------
    // Read-only account / address / balance accessors
    // -----------------------------------------------------------------

    /// Bound ZIP-32 account indices on the shielded sub-wallet, in ascending order.
    pub async fn shielded_account_indices(&self) -> Vec<u32> {
        self.shielded_keys
            .read()
            .await
            .as_ref()
            .map(|keys| keys.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Bound ordinary (non-identity) ZIP-32 account indices, in ascending order.
    pub async fn shielded_ordinary_account_indices(&self) -> Vec<u32> {
        self.shielded_account_indices()
            .await
            .into_iter()
            .filter(|account| !is_shielded_identity_account(*account))
            .collect()
    }

    /// Default raw 43-byte Orchard payment address for `account`, if bound.
    pub async fn shielded_default_address(&self, account: u32) -> Option<[u8; 43]> {
        self.shielded_keys
            .read()
            .await
            .as_ref()
            .and_then(|keys| keys.get(&account))
            .map(|ks| ks.default_address.to_raw_address_bytes())
    }

    /// Fresh diversified raw 43-byte Orchard payment address for `account`, if bound.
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

    /// Whether raw `recipient` bytes belong to `account` at any diversifier index.
    pub async fn is_own_shielded_address(&self, account: u32, recipient: &[u8]) -> Option<bool> {
        self.shielded_keys
            .read()
            .await
            .as_ref()
            .and_then(|keys| keys.get(&account))
            .map(|views| views.is_own_recipient(recipient))
    }

    /// Per-account default Orchard payment addresses (raw 43 bytes).
    pub async fn shielded_default_addresses(&self) -> BTreeMap<u32, [u8; 43]> {
        let guard = self.shielded_keys.read().await;
        let Some(keys) = guard.as_ref() else {
            return BTreeMap::new();
        };
        keys.iter()
            .map(|(account, ks)| (*account, ks.default_address.to_raw_address_bytes()))
            .collect()
    }

    /// Per-account unspent shielded credit balances from `coordinator`'s store.
    pub async fn shielded_balances(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<BTreeMap<u32, u64>, PlatformWalletError> {
        let guard = self.shielded_keys.read().await;
        let Some(keys) = guard.as_ref() else {
            return Ok(BTreeMap::new());
        };
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = keys
            .iter()
            .map(|(account, views)| (SubwalletId::new(self.wallet_id, *account), views.clone()))
            .collect();
        let per_sub = balances_across(coordinator.store(), &subwallets).await?;
        Ok(per_sub
            .into_iter()
            .filter(|(id, _)| id.wallet_id == self.wallet_id)
            .map(|(id, v)| (id.account_index, v))
            .collect())
    }

    // -----------------------------------------------------------------
    // Credit-pool spend & transfer operations
    // -----------------------------------------------------------------

    /// Plan a shielded spend of `kind` from `account`'s notes without reserving.
    pub async fn shielded_plan_spend(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        kind: ShieldedSpendKind,
        amount: ShieldedSpendAmount,
    ) -> Result<ShieldedSpendPlan, PlatformWalletError> {
        self.shielded_plan_spend_inner(coordinator, account, kind, amount)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    async fn shielded_plan_spend_inner(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        kind: ShieldedSpendKind,
        amount: ShieldedSpendAmount,
    ) -> Result<ShieldedSpendPlan, PlatformWalletError> {
        let _ = self.read_bound_account_views(account).await?;
        plan_spend(
            &self.sdk,
            coordinator.store(),
            self.wallet_id,
            account,
            kind,
            amount,
        )
        .await
    }

    /// Send a private shielded -> shielded transfer from `account`.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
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

    /// [`Self::shielded_transfer_to`] pinned to an optional plan digest.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_transfer_to_with_plan<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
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

    /// Pre-admitted shielded transfer running `once_claimed` right after note reservation.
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
        let recipient = parse_orchard_address(recipient_raw_43)
            .map_err(PlatformWalletError::before_dispatch)?;
        transfer_once_claimed(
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

    /// Unshield from `account` to a transparent Platform address (`dash1…`/`tdash1…`).
    pub async fn shielded_unshield_to<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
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

    /// [`Self::shielded_unshield_to`] pinned to an optional plan digest.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_unshield_to_with_plan<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_platform_addr_bech32m: &str,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        check_recipient_hrp(to_platform_addr_bech32m, self.sdk.network)?;
        let to = PlatformAddress::from_bech32m_string(to_platform_addr_bech32m).map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!("invalid platform address: {e}"))
        })?;
        unshield_with_plan(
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

    /// Withdraw from `account` to a Core L1 Base58Check address.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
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

    /// [`Self::shielded_withdraw_to`] pinned to an optional plan digest.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_withdraw_to_with_plan<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        to_core_address: &str,
        amount: u64,
        core_fee_per_byte: u32,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        let parsed = to_core_address
            .parse::<CoreAddress<NetworkUnchecked>>()
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!("invalid core address: {e}"))
            })?
            .require_network(self.sdk.network)
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "core address network mismatch: {e}"
                ))
            })?;
        withdraw_with_plan(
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

    /// Top up an existing Platform identity from `account`'s shielded notes.
    pub async fn shielded_identity_top_up_from_pool<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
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

    /// [`Self::shielded_identity_top_up_from_pool`] pinned to an optional plan digest.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_top_up_from_pool_with_plan<P: OrchardProver>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_id: &Identifier,
        amount: u64,
        prover: P,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<Option<Credits>, PlatformWalletError> {
        ensure_positive_amount(amount)?;
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        let (proven_balance, metadata) = identity_top_up_from_pool_with_metadata(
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

        let updated = match proven_balance {
            Some(balance) => Some(
                self.persist_identity_balance_writeback(identity_id, balance, metadata)
                    .await,
            ),
            None => None,
        };
        Ok(updated)
    }

    /// Create a new Platform identity funded from `account`'s shielded notes
    /// and register it locally in `IdentityManager`.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_identity_create_from_pool<P, IS>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        identity_index: u32,
        public_keys: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        identity_signer: &IS,
        prover: P,
    ) -> Result<Identifier, PlatformWalletError>
    where
        P: OrchardProver,
        IS: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _admission = self.admit_shielded_spend(coordinator).await?;
        let (identity_id, identity) = {
            let keyset = self.derive_spend_keyset(seed, account).await?;
            identity_create_from_shielded_pool(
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

    // -----------------------------------------------------------------
    // Shielded token pool operations
    // -----------------------------------------------------------------

    /// Buy tokens directly into the token's shielded pool from `account`'s credit notes.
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

    /// Transfer tokens within a token's shielded pool, paying fees from credit notes.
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
        let _admission = self.admit_shielded_spend_with_config(coordinator).await?;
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

    /// Transfer tokens within a token's shielded pool with `identity_id` paying fees.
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
        let _admission = self
            .admit_shielded_spend_with_config(coordinator)
            .await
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

    /// Unshield tokens from a token's shielded pool into `recipient_id`'s balance.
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
        let _admission = self.admit_shielded_spend_with_config(coordinator).await?;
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

    /// Shared admission + key resolution for identity-signed token pool deposits.
    #[allow(clippy::too_many_arguments)]
    async fn deposit_token_from_identity<S, T, F, Fut>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        data_contract_id: &Identifier,
        token_contract_position: TokenContractPosition,
        action: TokenTransitionActionType,
        signer: &S,
        run: F,
    ) -> Result<T, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        F: FnOnce(TokenPoolDepositor, AccountViewingKeys, IdentityPublicKey) -> Fut,
        Fut: Future<Output = Result<T, PlatformWalletError>>,
    {
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let (keys, signing_key) = self
            .token_pool_deposit_keys(
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                action,
                signer,
            )
            .await?;
        let depositor = TokenPoolDepositor {
            wallet_id: self.wallet_id,
            identity_id: *identity_id,
            data_contract_id: *data_contract_id,
            token_contract_position,
        };
        run(depositor, keys, signing_key).await
    }

    /// Shield tokens from `identity_id`'s balance into the token's shielded pool.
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
        self.deposit_token_from_identity(
            coordinator,
            shielded_account,
            identity_id,
            data_contract_id,
            token_contract_position,
            TokenTransitionActionType::Shield,
            signer,
            |depositor, keys, signing_key| async move {
                token_shield_from_identity(
                    &self.sdk,
                    coordinator.store(),
                    &depositor,
                    &keys,
                    &signing_key,
                    amount,
                    signer,
                    &prover,
                )
                .await
            },
        )
        .await
    }

    /// Direct-purchase tokens from `identity_id`'s credits into the token's shielded pool.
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
        self.deposit_token_from_identity(
            coordinator,
            shielded_account,
            identity_id,
            data_contract_id,
            token_contract_position,
            TokenTransitionActionType::DirectPurchaseToPool,
            signer,
            |depositor, keys, signing_key| async move {
                token_direct_purchase_to_pool_from_identity(
                    &self.sdk,
                    coordinator.store(),
                    &depositor,
                    &keys,
                    &signing_key,
                    token_count,
                    total_agreed_price,
                    signer,
                    &prover,
                )
                .await
            },
        )
        .await
    }

    /// Mint new tokens directly into the token's shielded pool, signed by `identity_id`.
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
        self.deposit_token_from_identity(
            coordinator,
            shielded_account,
            identity_id,
            data_contract_id,
            token_contract_position,
            TokenTransitionActionType::MintToPool,
            signer,
            |depositor, keys, signing_key| async move {
                token_mint_to_pool_from_identity(
                    &self.sdk,
                    coordinator.store(),
                    &depositor,
                    &keys,
                    &signing_key,
                    amount,
                    public_note,
                    signer,
                    &prover,
                )
                .await
            },
        )
        .await
    }

    /// Resolve viewing keys and signing key for an identity-signed token pool operation.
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
        let keys = self.read_bound_account_views(shielded_account).await?;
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

    // -----------------------------------------------------------------
    // Private contact requests & private documents
    // -----------------------------------------------------------------

    /// Send a DashPay private contact request paid from `account`'s shielded notes.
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

    /// Accept a private DashPay contact request, replying privately from `account`.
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

    /// Accept a DashPay contact request replying in kind (privately only if needed).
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
        RFut: Future<Output = Result<PrivateReplyPayment<P, Seed>, PlatformWalletError>> + Send,
    {
        self.identity
            .dashpay()
            .accept_contact_request_replying_in_kind(
                request,
                signer,
                crypto,
                |entry, started| async move {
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn pay_private_contact_request<P>(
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
        let _admission = self.admit_shielded_payment(coordinator).await?;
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
            vec![entry],
            purpose,
            &started,
            &prover,
        )
        .await
    }

    /// Seal and create an entry of any private document type, paid from `account`.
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
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        let sealed = self
            .identity
            .seal_private_document_entry(crypto, new)
            .await?;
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

    // -----------------------------------------------------------------
    // Shielding into the credit pool (from Platform account or identity)
    // -----------------------------------------------------------------

    /// Shield credits from a Platform Payment account to `shielded_account`'s default address.
    pub async fn shielded_shield_from_account<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            None,
            amount,
            [0u8; 36],
            signer,
            prover,
        )
        .await
    }

    /// Shield credits from a Platform Payment account to a third-party Orchard address.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = parse_orchard_address(recipient_raw_43)?;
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

    #[allow(clippy::too_many_arguments)]
    async fn shielded_shield_from_account_impl<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient: Option<PaymentAddress>,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }
        let (_admission, _shield_guard) =
            self.admit_single_flight_shielded_spend(coordinator).await?;
        let inputs = self
            .shielded_shield_plan_for_account(payment_account)
            .await?
            .select_inputs(amount)?;
        let keyset = self.read_bound_account_views(shielded_account).await?;
        shield_to(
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

    /// Stop retrying a selected identity debit while retaining its unknown outcome.
    pub async fn abandon_shielded_identity_debit(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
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

    /// Shield credits from a managed Platform identity to `shielded_account`'s default address.
    pub async fn shielded_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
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

    /// Shield credits from a managed Platform identity to a third-party Orchard address.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_identity_to_recipient<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = parse_orchard_address(recipient_raw_43)?;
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

    #[allow(clippy::too_many_arguments)]
    async fn shielded_shield_from_identity_impl<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        recipient: Option<PaymentAddress>,
        identity_id: &Identifier,
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }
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
        let keyset = self.read_bound_account_views(shielded_account).await?;
        let (new_balance, metadata) = shield_from_identity_to(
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
        Ok(self
            .persist_identity_balance_writeback(identity_id, new_balance, metadata)
            .await)
    }
}

#[cfg(test)]
mod check_recipient_hrp_tests {
    use super::*;

    fn recipient(network: Network) -> String {
        PlatformAddress::P2pkh([0x11; 20]).to_bech32m_string(network)
    }

    #[test]
    fn accepts_matching_and_shared_tdash_networks_and_uppercase() {
        for (addr_net, wallet_net) in [
            (Network::Devnet, Network::Devnet),
            (Network::Testnet, Network::Testnet),
            (Network::Testnet, Network::Devnet),
            (Network::Testnet, Network::Regtest),
            (Network::Devnet, Network::Testnet),
        ] {
            let addr = recipient(addr_net);
            assert!(addr.starts_with("tdash1"));
            assert!(check_recipient_hrp(&addr, wallet_net).is_ok());
        }
        let upper = recipient(Network::Testnet).to_uppercase();
        assert!(check_recipient_hrp(&upper, Network::Testnet).is_ok());
    }

    #[test]
    fn rejects_wrong_network_and_malformed_addresses() {
        let mainnet = recipient(Network::Mainnet);
        assert!(mainnet.starts_with("dash1"));
        for net in [Network::Testnet, Network::Devnet] {
            let err = check_recipient_hrp(&mainnet, net).unwrap_err();
            assert!(matches!(
                &err,
                PlatformWalletError::ShieldedBuildError(m) if m.contains("network mismatch")
            ));
        }

        let cases = [
            (
                "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
                "not a platform address",
            ),
            ("nodelimiterhere", "invalid platform address"),
            ("", "invalid platform address"),
        ];
        for (input, expected) in cases {
            let err = check_recipient_hrp(input, Network::Testnet).unwrap_err();
            assert!(
                matches!(&err, PlatformWalletError::ShieldedBuildError(m) if m.contains(expected)),
                "input {input:?}: {err:?}"
            );
        }
    }
}
