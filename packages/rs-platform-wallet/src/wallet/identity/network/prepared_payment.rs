//! Two-step DashPay contact payment: sign and reserve now, broadcast or
//! abandon after the user has seen the exact fee.

use std::sync::Arc;

use dashcore::{Address, Transaction, Txid};
use dpp::prelude::Identifier;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::Signer;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::contact_requests::ContactCryptoProvider;
use super::payments::{
    contact_address_paid_on_chain, contact_external_account, contact_key, pool_changeset,
    record_contact_addresses_paid_on_chain, reserve_address, AddressOutcome, CONTACT_ACCOUNT_INDEX,
};
use super::DashPayView;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::PlatformWalletChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::core::{
    core_transaction_builder, CoreWallet, SignedCoreTransaction, WalletGeneration,
};
use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
use crate::wallet::reservations::reservation_expired;
use crate::SEND_FUNDING_SOURCES;

/// A signed DashPay contact payment that has not been broadcast yet.
#[must_use = "a prepared payment holds its funding inputs until it is sent or abandoned"]
pub struct PreparedDashPayPayment<B: TransactionBroadcaster + ?Sized> {
    core: CoreWallet<B>,
    signed: SignedCoreTransaction,
    payment_address: Address,
    from_identity_id: Identifier,
    to_contact_id: Identifier,
    amount_duffs: u64,
    memo: Option<String>,
}

impl<B: TransactionBroadcaster + ?Sized> PreparedDashPayPayment<B> {
    /// The amount the contact receives, in duffs.
    pub fn amount_duffs(&self) -> u64 {
        self.amount_duffs
    }

    /// The exact network fee of the signed transaction, in duffs.
    pub fn fee_duffs(&self) -> u64 {
        self.signed.fee()
    }

    /// What leaves the wallet: the amount plus the fee.
    pub fn total_duffs(&self) -> u64 {
        self.amount_duffs.saturating_add(self.signed.fee())
    }

    /// The signed transaction's id.
    pub fn txid(&self) -> Txid {
        self.signed.transaction().txid()
    }

    /// The signed transaction itself.
    pub fn transaction(&self) -> &Transaction {
        self.signed.transaction()
    }

    pub fn from_identity_id(&self) -> &Identifier {
        &self.from_identity_id
    }

    pub fn to_contact_id(&self) -> &Identifier {
        &self.to_contact_id
    }

    /// The core wallet the payment was funded from.
    pub fn core_wallet(&self) -> &CoreWallet<B> {
        &self.core
    }
}

#[cfg(any(test, feature = "test-utils"))]
impl<B: TransactionBroadcaster + ?Sized> PreparedDashPayPayment<B> {
    /// A prepared payment around an already signed transaction, for tests.
    pub fn new_for_test(
        core: CoreWallet<B>,
        signed: SignedCoreTransaction,
        payment_address: Address,
        from_identity_id: Identifier,
        to_contact_id: Identifier,
        amount_duffs: u64,
    ) -> Self {
        Self {
            core,
            signed,
            payment_address,
            from_identity_id,
            to_contact_id,
            amount_duffs,
            memo: None,
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Sign a Core payment to a DashPay contact without broadcasting it.
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_payment<Bc, S, C>(
        &self,
        core: &CoreWallet<Bc>,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        amount_duffs: u64,
        memo: Option<String>,
        signer: &S,
        provider: &C,
    ) -> Result<PreparedDashPayPayment<Bc>, PlatformWalletError>
    where
        Bc: TransactionBroadcaster + ?Sized,
        S: Signer + Sync,
        C: ContactCryptoProvider + Sync,
    {
        self.ensure_same_wallet(core)?;
        self.drain_pending_contact_crypto_verified(provider, None)
            .await?;

        let payment_address = {
            let _lifecycle = core.generation_payment_guard().await;
            if !core.is_current_generation().await {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id,
                )));
            }
            let _contact_gate = self.persister.lock_contact_payments().await;
            let (payment_address, found_paid) = self
                .next_contact_payment_address(core.generation(), from_identity_id, to_contact_id)
                .await?;
            if let Some(changeset) = found_paid {
                self.store_durably(changeset)?;
            }
            payment_address
        };

        let builder = core_transaction_builder()
            .set_selection_strategy(SelectionStrategy::LargestFirst)
            .add_output(&payment_address, amount_duffs);
        let signed = core
            .finalize_transaction(
                builder,
                &SEND_FUNDING_SOURCES,
                CONTACT_ACCOUNT_INDEX.get(),
                signer,
            )
            .await?;

        Ok(PreparedDashPayPayment {
            core: core.clone(),
            signed,
            payment_address,
            from_identity_id: *from_identity_id,
            to_contact_id: *to_contact_id,
            amount_duffs,
            memo,
        })
    }

    /// Broadcast a prepared contact payment and record it on the sender.
    pub async fn send_prepared_payment<Bc>(
        &self,
        prepared: PreparedDashPayPayment<Bc>,
    ) -> Result<(Txid, PaymentEntry, u64), PlatformWalletError>
    where
        Bc: TransactionBroadcaster + ?Sized,
    {
        if let Err(e) = self.ensure_same_wallet(&prepared.core) {
            prepared.core.abandon_transaction(&prepared.signed).await;
            return Err(e);
        }
        let PreparedDashPayPayment {
            core,
            signed,
            payment_address,
            from_identity_id,
            to_contact_id,
            amount_duffs,
            memo,
        } = prepared;

        let _lifecycle = core.generation_payment_guard().await;
        if !core.is_current_generation().await {
            core.abandon_transaction(&signed).await;
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }

        let contact_gate = self.persister.lock_contact_payments().await;
        let generation = core.generation();
        let reserved = match self
            .reserve_prepared_payment_address(
                generation,
                &signed,
                &from_identity_id,
                &to_contact_id,
                &payment_address,
            )
            .await
        {
            Ok(changeset) => changeset,
            Err(refusal) => {
                let stored = refusal
                    .found_paid
                    .map_or(Ok(()), |found_paid| self.store_durably(*found_paid));
                core.abandon_transaction(&signed).await;
                return Err(match stored {
                    Ok(()) => refusal.error,
                    Err(e) => {
                        tracing::warn!(
                            refusal = %refusal.error,
                            "a contact payment was refused and the address found paid could \
                             not be stored"
                        );
                        e
                    }
                });
            }
        };
        if let Err(e) = self.store_durably(reserved) {
            self.settle_payment_address_gated(
                generation,
                &from_identity_id,
                &to_contact_id,
                &payment_address,
                AddressOutcome::NotSent,
            )
            .await;
            drop(contact_gate);
            core.abandon_transaction(&signed).await;
            return Err(e);
        }
        drop(contact_gate);

        let broadcast = core.broadcast_finalized_transaction(&signed).await;
        let outcome = match &broadcast {
            Err(
                PlatformWalletError::TransactionBroadcast(_)
                | PlatformWalletError::StaleReservation,
            ) => AddressOutcome::NotSent,
            _ => AddressOutcome::Sent,
        };
        self.settle_payment_address(
            generation,
            &from_identity_id,
            &to_contact_id,
            &payment_address,
            outcome,
        )
        .await;
        let txid = broadcast?;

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
                generation,
                &from_identity_id,
                &to_contact_id,
                amount_duffs,
                memo,
                txid,
            )
            .await;
        Ok((txid, entry, signed.fee()))
    }

    /// Drop a prepared contact payment, releasing its owner-guarded inputs.
    pub async fn abandon_prepared_payment<Bc>(&self, prepared: PreparedDashPayPayment<Bc>)
    where
        Bc: TransactionBroadcaster + ?Sized,
    {
        prepared.core.abandon_transaction(&prepared.signed).await;
    }

    fn ensure_same_wallet<Bc>(&self, core: &CoreWallet<Bc>) -> Result<(), PlatformWalletError>
    where
        Bc: TransactionBroadcaster + ?Sized,
    {
        if core.wallet_id == self.wallet_id
            && Arc::ptr_eq(&core.wallet_manager, &self.wallet_manager)
        {
            Ok(())
        } else {
            Err(PlatformWalletError::InvalidParameter(
                "the core wallet does not belong to this identity wallet".to_string(),
            ))
        }
    }

    async fn next_contact_payment_address(
        &self,
        generation: &Arc<WalletGeneration>,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
    ) -> Result<(Address, Option<PlatformWalletChangeSet>), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let found_paid = record_contact_addresses_paid_on_chain(
            &mut wm,
            self.wallet_id,
            Some(generation),
            from_identity_id,
            to_contact_id,
        )?;
        let (contact_xpub, external_account) = contact_external_account(
            &mut wm,
            self.wallet_id,
            Some(generation),
            from_identity_id,
            to_contact_id,
        )?;
        let payment_address = external_account
            .next_address(Some(&contact_xpub))
            .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
        Ok((payment_address, found_paid))
    }

    async fn reserve_prepared_payment_address(
        &self,
        generation: &Arc<WalletGeneration>,
        signed: &SignedCoreTransaction,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        payment_address: &Address,
    ) -> Result<PlatformWalletChangeSet, ReserveRefusal> {
        let mut wm = self.wallet_manager.write().await;
        let info = self.generation_info_mut_or_err(&mut wm, generation)?;
        if reservation_expired(
            signed.reservation_height(),
            Some(info.core_wallet.last_processed_height()),
        ) {
            return Err(PlatformWalletError::StaleReservation.into());
        }
        let external_account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get_mut(&contact_key(from_identity_id, to_contact_id))
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the payment account for contact {to_contact_id} was removed while the \
                     payment waited; nothing was sent"
                ))
            })?;
        let state = external_account
            .managed_account_type()
            .address_pools()
            .iter()
            .find_map(|pool| pool.address_info(payment_address))
            .map(|info| info.is_available());
        match state {
            None => {
                return Err(PlatformWalletError::PreparedPaymentAddressTaken(
                    "the payment's address is no longer in the contact's address pool".to_string(),
                )
                .into());
            }
            Some(true)
                if !contact_address_paid_on_chain(
                    external_account,
                    &payment_address.script_pubkey(),
                ) => {}
            Some(available) => {
                let found_paid = (available && external_account.mark_address_used(payment_address))
                    .then(|| {
                        Box::new(pool_changeset(
                            from_identity_id,
                            to_contact_id,
                            external_account,
                        ))
                    });
                return Err(ReserveRefusal {
                    error: PlatformWalletError::PreparedPaymentAddressTaken(
                        "another payment to this contact took the same address while this one \
                         waited"
                            .to_string(),
                    ),
                    found_paid,
                });
            }
        }
        reserve_address(external_account, payment_address);
        Ok(pool_changeset(
            from_identity_id,
            to_contact_id,
            external_account,
        ))
    }
}

struct ReserveRefusal {
    error: PlatformWalletError,
    found_paid: Option<Box<PlatformWalletChangeSet>>,
}

impl From<PlatformWalletError> for ReserveRefusal {
    fn from(error: PlatformWalletError) -> Self {
        Self {
            error,
            found_paid: None,
        }
    }
}
