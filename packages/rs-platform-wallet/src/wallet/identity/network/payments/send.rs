//! Direct contact payment (`send_payment`) and payout-address reservation
//! (`reserve_payment_address`).

use std::collections::HashMap;
use std::sync::Arc;

use dashcore::{Address, Txid};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::DerivationPath;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::Signer;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::{
    contact_key, record_contact_addresses_paid_on_chain, release_unsent_contact_address,
    reserve_contact_payment_address, AddressOutcome, ContactAddressClaim, CONTACT_ACCOUNT_INDEX,
};
use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::error::PlatformWalletError;
use crate::wallet::core::{
    core_transaction_builder, funds_awaiting_finality, resolve_source_accounts,
};
use crate::wallet::identity::crypto::provider::ContactCryptoProvider;
use crate::wallet::identity::network::DashPayView;
use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
use crate::wallet::persister::NotDurable;
use crate::wallet::reservations::release_reservation_after_rejected_broadcast;
use crate::SEND_FUNDING_SOURCES;

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Reserve a fresh DIP-15 Core payout address without selecting Core funds.
    ///
    /// Shares the Core send pool; the used flag is persisted before returning
    /// and is never released once exposed.
    pub async fn reserve_payment_address<C>(
        &self,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        provider: &C,
    ) -> Result<Address, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.drain_pending_contact_crypto_verified(provider, None)
            .await?;
        let _payment_guard = self.persister.lock_contact_payments().await;
        let (address, changeset) = {
            let mut wm = self.wallet_manager.write().await;
            record_contact_addresses_paid_on_chain(
                &mut wm,
                self.wallet_id,
                None,
                from_identity_id,
                to_contact_id,
            )?;
            reserve_contact_payment_address(
                &mut wm,
                self.wallet_id,
                from_identity_id,
                to_contact_id,
                ContactAddressClaim::Used,
            )?
        };
        self.persister
            .store_durably(changeset)
            .map_err(|not_durable| match not_durable {
                NotDurable::Store(e) => self.persister.classify_store_failure(e),
                not_flushed => PlatformWalletError::Persistence(format!(
                    "failed to flush payment-address reservation: {not_flushed}"
                )),
            })?;
        Ok(address)
    }

    /// Send a Core payment to a DashPay contact.
    ///
    /// Drains pending contact-crypto behind the seed-binding gate, derives the
    /// next payment address from the contact's `DashpayExternalAccount`, builds
    /// and broadcasts the signed transaction, and records the [`PaymentEntry`].
    pub async fn send_payment<S, C>(
        &self,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        amount_duffs: u64,
        memo: Option<String>,
        signer: &S,
        provider: &C,
    ) -> Result<(Txid, PaymentEntry, u64), PlatformWalletError>
    where
        S: Signer,
        C: ContactCryptoProvider + Sync,
    {
        let account_index = CONTACT_ACCOUNT_INDEX.get();
        self.drain_pending_contact_crypto_verified(provider, None)
            .await?;

        // Lifecycle gate before contact-payment gate (matches `send_prepared_payment`).
        let lifecycle_generation = self
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .map(|info| Arc::clone(&info.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let _lifecycle = lifecycle_generation.payment_guard().await;
        let still_current = self
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &lifecycle_generation));
        if !still_current {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        let payment_guard = self.persister.lock_contact_payments().await;

        let found_paid = {
            let mut wm = self.wallet_manager.write().await;
            record_contact_addresses_paid_on_chain(
                &mut wm,
                self.wallet_id,
                None,
                from_identity_id,
                to_contact_id,
            )?
        };
        if let Some(changeset) = found_paid {
            self.store_durably(changeset)?;
        }

        let (
            payment_address,
            reservation_changeset,
            tx,
            fee,
            funding_accounts,
            mut in_broadcast_pin,
            generation,
        ) = {
            let mut wm = self.wallet_manager.write().await;
            let (payment_address, reservation_changeset) = reserve_contact_payment_address(
                &mut wm,
                self.wallet_id,
                from_identity_id,
                to_contact_id,
                ContactAddressClaim::Reserved,
            )?;
            let key = contact_key(from_identity_id, to_contact_id);
            let (wallet, info) = wm
                .get_wallet_and_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

            let mut builder = core_transaction_builder()
                .set_current_height(info.core_wallet.synced_height())
                .set_selection_strategy(SelectionStrategy::LargestFirst)
                .add_output(&payment_address, amount_duffs);

            let mut funding_paths: HashMap<Address, DerivationPath> = HashMap::new();
            let mut offered_accounts: Vec<AccountType> = Vec::new();
            for &preference in SEND_FUNDING_SOURCES.iter() {
                for at in
                    resolve_source_accounts(&info.core_wallet.accounts, preference, account_index)
                {
                    if offered_accounts.contains(&at) {
                        continue;
                    }
                    let (Some(account), Some(managed)) = (
                        wallet.accounts.account_of_type(at),
                        info.core_wallet.accounts.funds_account_mut(&at),
                    ) else {
                        continue;
                    };
                    for utxo in managed.utxos.values() {
                        if let Some(path) = managed.address_derivation_path(&utxo.address) {
                            funding_paths.insert(utxo.address.clone(), path);
                        }
                    }
                    builder = builder.add_funding(managed, account);
                    offered_accounts.push(at);
                }
            }
            if offered_accounts.is_empty() {
                release_unsent_contact_address(info, &key, &payment_address);
                return Err(PlatformWalletError::TransactionBuild(
                    "no spendable funding account (BIP44/BIP32/DashPay receiving) found"
                        .to_string(),
                ));
            }

            let (tx, fee) = match builder
                .build_signed(signer, |addr| funding_paths.get(&addr).cloned())
                .await
            {
                Ok(built) => built,
                Err(e) => {
                    release_unsent_contact_address(info, &key, &payment_address);
                    return Err(funds_awaiting_finality(&e)
                        .unwrap_or_else(|| PlatformWalletError::TransactionBuild(e.to_string())));
                }
            };

            if let Some(outpoint) = info.generation.in_broadcast_conflict(&tx) {
                for at in &offered_accounts {
                    if let Some(managed) = info.core_wallet.accounts.funds_account_mut(at) {
                        managed.release_reservation(&tx);
                    }
                }
                release_unsent_contact_address(info, &key, &payment_address);
                return Err(PlatformWalletError::InputMidBroadcast { outpoint });
            }

            let in_broadcast_pin = info.generation.pin_in_broadcast(&tx);
            (
                payment_address,
                reservation_changeset,
                tx,
                fee,
                offered_accounts,
                in_broadcast_pin,
                info.generation.clone(),
            )
        };

        // Persist the address reservation before broadcasting.
        if let Err(e) = self.store_durably(reservation_changeset) {
            in_broadcast_pin.settle_released_on_drop();
            self.settle_payment_address_gated(
                &generation,
                from_identity_id,
                to_contact_id,
                &payment_address,
                AddressOutcome::NotSent,
            )
            .await;
            release_reservation_after_rejected_broadcast(
                &self.wallet_manager,
                &self.wallet_id,
                &funding_accounts,
                &tx,
                None,
            )
            .await;
            in_broadcast_pin.settle_released();
            return Err(e);
        }
        drop(payment_guard);

        let broadcast_result = match self.broadcaster.broadcast(&tx).await {
            Err(e @ BroadcastError::Rejected { .. }) => {
                in_broadcast_pin.settle_released_on_drop();
                release_reservation_after_rejected_broadcast(
                    &self.wallet_manager,
                    &self.wallet_id,
                    &funding_accounts,
                    &tx,
                    None,
                )
                .await;
                in_broadcast_pin.settle_released();
                self.settle_payment_address(
                    &generation,
                    from_identity_id,
                    to_contact_id,
                    &payment_address,
                    AddressOutcome::NotSent,
                )
                .await;
                Err(e)
            }
            other => {
                in_broadcast_pin.settle_pending_spend();
                self.settle_payment_address(
                    &generation,
                    from_identity_id,
                    to_contact_id,
                    &payment_address,
                    AddressOutcome::Sent,
                )
                .await;
                other
            }
        };
        let txid = broadcast_result?;

        tracing::info!(
            from_identity = %from_identity_id,
            to_contact = %to_contact_id,
            amount_duffs,
            %txid,
            payment_address = %payment_address,
            "DashPay payment broadcast"
        );

        let entry = self
            .record_sent_dashpay_payment(
                &generation,
                from_identity_id,
                to_contact_id,
                amount_duffs,
                memo,
                txid,
            )
            .await;
        Ok((txid, entry, fee))
    }
}
