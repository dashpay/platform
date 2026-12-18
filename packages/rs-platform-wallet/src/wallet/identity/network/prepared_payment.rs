//! Two-step DashPay contact payment: sign and reserve now, broadcast or
//! abandon after the user has seen the exact fee.

use crate::wallet::core::core_transaction_builder;
use dashcore::Address;
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use std::sync::Arc;

use super::contact_requests::ContactCryptoProvider;
use super::payments::{
    contact_address_paid_on_chain, contact_external_account, record_contact_addresses_paid_on_chain,
};
use super::DashPayView;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{account_address_pool_entries, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::util::now_secs;
use crate::wallet::core::{CoreWallet, SignedCoreTransaction, WalletGeneration};
use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::reservations::reservation_expired;
use crate::SEND_FUNDING_SOURCES;

pub(super) const CONTACT_ACCOUNT_INDEX: ChildIndex = ChildIndex::ZERO;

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

    /// The exact network fee of the signed transaction, in duffs — Σ(selected inputs) − Σ(outputs),
    /// a dropped sub-dust change remainder included.
    pub fn fee_duffs(&self) -> u64 {
        self.signed.fee()
    }

    /// What leaves the wallet: the amount plus the fee.
    pub fn total_duffs(&self) -> u64 {
        self.amount_duffs.saturating_add(self.signed.fee())
    }

    /// The signed transaction's id.
    pub fn txid(&self) -> dashcore::Txid {
        self.signed.transaction().txid()
    }

    /// The signed transaction itself.
    pub fn transaction(&self) -> &dashcore::Transaction {
        self.signed.transaction()
    }

    pub fn from_identity_id(&self) -> &Identifier {
        &self.from_identity_id
    }

    pub fn to_contact_id(&self) -> &Identifier {
        &self.to_contact_id
    }

    /// The core wallet the payment was funded from. A host compares its generation with its own
    /// handle's; it must not take that generation's lifecycle gate around
    /// [`DashPayView::send_prepared_payment`], which takes it itself.
    pub fn core_wallet(&self) -> &CoreWallet<B> {
        &self.core
    }
}

#[cfg(any(test, feature = "test-utils"))]
impl<B: TransactionBroadcaster + ?Sized> PreparedDashPayPayment<B> {
    /// A prepared payment around an already signed transaction, for tests
    /// that need a payment to hand over without funding and signing one.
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
    ///
    /// Runs the first half of [`Self::send_payment`]: drains any deferred contact-crypto build
    /// behind the seed-binding gate, reads the contact's next available DIP-15 address, and funds,
    /// reserves and signs the transaction from the same pooled sources a plain send uses
    /// ([`SEND_FUNDING_SOURCES`]: BIP44 first, so change keeps returning to BIP44). `core` must be
    /// this wallet's core handle; it funds the payment and later broadcasts it.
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
        S: key_wallet::signer::Signer + Sync,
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
    ///
    /// Takes the funding generation's lifecycle gate itself: a caller must not hold it, since a
    /// teardown queued between the two reads would wait on the outer one forever. A wallet removed
    /// or re-created since the payment was prepared fails it with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], nothing sent.
    pub async fn send_prepared_payment<Bc>(
        &self,
        prepared: PreparedDashPayPayment<Bc>,
    ) -> Result<(dashcore::Txid, PaymentEntry, u64), PlatformWalletError>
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
            .reserve_contact_payment_address(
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

        let entry = PaymentEntry::new_sent(to_contact_id, amount_duffs, memo);
        {
            // Stored under the write guard, like every payment-record write:
            // the record's changeset carries the identity's whole payment map,
            // and a confirmation recorded right after the guard dropped would
            // otherwise be overwritten on disk by this older snapshot.
            let mut wm = self.wallet_manager.write().await;
            // Bound to the funding generation like every other write here: a
            // wallet re-created meanwhile must not receive this payment.
            let recorded = match self
                .generation_info_mut(&mut wm, core.generation())
                .ok()
                .and_then(|info| {
                    info.identity_manager
                        .managed_identity_mut(&from_identity_id)
                }) {
                Some(managed) => managed
                    .record_dashpay_payment(txid.to_string(), entry.clone(), &self.persister)
                    .map_err(|e| e.to_string()),
                None => Err(
                    "sender identity not found, or the wallet was removed or re-created"
                        .to_string(),
                ),
            };
            if let Err(e) = recorded {
                tracing::error!(
                    %txid,
                    error = %e,
                    "DashPay payment broadcast but not recorded locally"
                );
            }
        }

        Ok((txid, entry, signed.fee()))
    }

    /// Drop a prepared contact payment: release its inputs (owner-guarded, so inputs a TTL sweep
    /// has since handed to another build stay with it). The payment's address was never claimed, so
    /// there is nothing else to undo and nothing is persisted.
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

    async fn reserve_contact_payment_address(
        &self,
        generation: &Arc<WalletGeneration>,
        signed: &SignedCoreTransaction,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        payment_address: &Address,
    ) -> Result<PlatformWalletChangeSet, ReserveRefusal> {
        let mut wm = self.wallet_manager.write().await;
        let info = self.generation_info_mut(&mut wm, generation)?;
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
                .into())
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

    pub(super) async fn settle_payment_address(
        &self,
        generation: &Arc<WalletGeneration>,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        payment_address: &Address,
        outcome: AddressOutcome,
    ) {
        let _contact_gate = self.persister.lock_contact_payments().await;
        self.settle_payment_address_gated(
            generation,
            from_identity_id,
            to_contact_id,
            payment_address,
            outcome,
        )
        .await;
    }

    pub(super) async fn settle_payment_address_gated(
        &self,
        generation: &Arc<WalletGeneration>,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        payment_address: &Address,
        outcome: AddressOutcome,
    ) {
        let settled = {
            let mut wm = self.wallet_manager.write().await;
            let Ok(info) = self.generation_info_mut(&mut wm, generation) else {
                return;
            };
            let Some(external_account) = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&contact_key(from_identity_id, to_contact_id))
            else {
                tracing::warn!(
                    to_contact = %to_contact_id,
                    ?outcome,
                    "external account not found while settling a contact payment's address"
                );
                return;
            };
            let paid =
                contact_address_paid_on_chain(external_account, &payment_address.script_pubkey());
            let changed = match outcome {
                AddressOutcome::NotSent if !paid => {
                    release_address_reservation(external_account, payment_address)
                }
                _ => external_account.mark_address_used(payment_address),
            };
            if !changed {
                let in_pool = external_account
                    .managed_account_type()
                    .address_pools()
                    .iter()
                    .any(|pool| pool.address_info(payment_address).is_some());
                if !in_pool {
                    tracing::warn!(
                        to_contact = %to_contact_id,
                        payment_address = %payment_address,
                        ?outcome,
                        "a contact payment's address left the pool while it was sent; \
                         it could not be settled"
                    );
                    return;
                }
            }
            pool_changeset(from_identity_id, to_contact_id, external_account)
        };
        let stored = match outcome {
            AddressOutcome::NotSent => self.store_durably(settled),
            AddressOutcome::Sent => self
                .persister
                .store(settled)
                .map_err(|e| self.persister.classify_store_failure(e)),
        };
        if let Err(e) = stored {
            tracing::warn!(
                error = %e,
                ?outcome,
                "failed to persist a contact payment's settled address"
            );
        }
    }

    /// Store `changeset` and answer `Ok` only once it is on disk
    /// (`WalletPersister::store_durably`): at once on a backend that commits
    /// a store inline, and otherwise after a flush that no other flush of the
    /// wallet's records can have emptied. A failed flush is `PersisterFlush`
    /// with the backend's own kind: the round may still be buffered and
    /// commit at a later flush, so it is not proof that nothing was stored.
    ///
    /// A flush that succeeded is not trusted by itself: another flush may
    /// have taken what the store buffered and failed for good, dropping it.
    /// That is reported as the flush failure it is, `PersisterFlush` of kind
    /// `Fatal`, the buffered round discarded. Another flush that is still in
    /// progress, or that failed and put back what it took, leaves the round
    /// buffered for a later flush: `PersisterFlush` of kind `Transient`, to
    /// be tried again.
    pub(super) fn store_durably(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PlatformWalletError> {
        self.persister
            .store_durably(changeset)
            .map_err(|not_durable| self.persister.classify_not_durable(not_durable))
    }

    fn generation_info_mut<'w>(
        &self,
        wm: &'w mut key_wallet_manager::WalletManager<PlatformWalletInfo>,
        generation: &Arc<WalletGeneration>,
    ) -> Result<&'w mut PlatformWalletInfo, PlatformWalletError> {
        wm.get_wallet_info_mut(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }
}

/// Whether a send's transaction went out (or may have), or provably did not.
#[derive(Debug, Clone, Copy)]
pub(super) enum AddressOutcome {
    Sent,
    NotSent,
}

/// Why [`DashPayView::reserve_contact_payment_address`] refused a send, and —
/// when it found the address paid on-chain but not yet marked — the pool
/// snapshot recording that, to store after the guard drops.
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

/// Mark `address` reserved in whichever of `account`'s pools holds it, if it
/// is available there — a used address is never downgraded to a reservation
/// a release could then free. Returns whether it was reserved.
pub(super) fn reserve_address(account: &mut ManagedCoreFundsAccount, address: &Address) -> bool {
    let reserved_at = now_secs();
    let mut reserved = false;
    for pool in account.managed_account_type_mut().address_pools_mut() {
        reserved |= pool.reserve(address, reserved_at);
    }
    reserved
}

pub(super) fn release_address_reservation(
    account: &mut ManagedCoreFundsAccount,
    address: &Address,
) -> bool {
    account
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .any(|pool| {
            pool.address_index(address)
                .is_some_and(|index| pool.release_reservation(index))
        })
}

pub(super) fn contact_key(
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
) -> DashpayAccountKey {
    DashpayAccountKey {
        index: CONTACT_ACCOUNT_INDEX,
        user_identity_id: from_identity_id.to_buffer(),
        friend_identity_id: to_contact_id.to_buffer(),
    }
}

pub(super) fn pool_changeset(
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
    external_account: &ManagedCoreFundsAccount,
) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        account_address_pools: account_address_pool_entries(
            AccountType::DashpayExternalAccount {
                index: CONTACT_ACCOUNT_INDEX,
                user_identity_id: from_identity_id.to_buffer(),
                friend_identity_id: to_contact_id.to_buffer(),
            },
            external_account.managed_account_type().address_pools(),
        ),
        ..Default::default()
    }
}
