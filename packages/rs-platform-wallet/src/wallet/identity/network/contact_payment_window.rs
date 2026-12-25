//! Keeps the next payment address of a contact among the addresses the contact watches.
//!
//! A contact watches [`DEFAULT_CONTACT_GAP_LIMIT`] addresses past the last one it was paid at
//! (DIP-15) and never sees a payment further out. The sender's own used marks do not show where
//! that is: a send that was cut off, or an address row lost from the store, marks an address no
//! payment reached.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use dashcore::prelude::CoreBlockHeight;
use dashcore::{Address, ScriptBuf, Txid};
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::transaction_checking::transaction_context::TransactionContext;

use super::payments::contact_external_account;
use super::DashPayView;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::DEFAULT_CONTACT_GAP_LIMIT;
use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentStatus};
use crate::wallet::ledger::WalletLedger;
use crate::wallet::persister::TransientMissTally;
use crate::WalletResult;

/// The highest index a contact watches before its first payment.
const UNPAID_CONTACT_WATCHES_THROUGH: u32 = DEFAULT_CONTACT_GAP_LIMIT - 1;

/// A payment a transaction record shows at one of the contact's addresses.
#[derive(Debug, Clone, Copy)]
struct RecordedPayment {
    /// The block the contact saw it in, [`CoreBlockHeight::MAX`] for one that is InstantSend-locked
    /// and will be in a later block. `None` while neither holds the transaction: it can still drop
    /// out, so it takes its address but does not show that the contact saw it.
    height: Option<CoreBlockHeight>,
    index: u32,
}

/// The payments to one contact that transaction records show.
struct RecordedPayments {
    indices: HashMap<ScriptBuf, u32>,
    read: HashSet<Txid>,
    payments: Vec<RecordedPayment>,
}

impl RecordedPayments {
    fn new(account: &ManagedCoreFundsAccount) -> Self {
        let mut recorded = Self {
            indices: account
                .managed_account_type()
                .address_pools()
                .into_iter()
                .flat_map(|pool| pool.addresses().values())
                .map(|info| (info.address.script_pubkey(), info.index))
                .collect(),
            read: HashSet::new(),
            payments: Vec::new(),
        };
        recorded.add_resident(account);
        recorded
    }

    fn add_resident(&mut self, account: &ManagedCoreFundsAccount) {
        for record in account.transactions().values() {
            self.add(record);
        }
    }

    /// Take in `record`, once. Returns whether it pays the contact.
    fn add(&mut self, record: &TransactionRecord) -> bool {
        if !self.read.insert(record.txid) {
            return false;
        }
        let before = self.payments.len();
        let height = match &record.context {
            TransactionContext::Mempool => None,
            TransactionContext::InstantSend(_) => Some(CoreBlockHeight::MAX),
            TransactionContext::InBlock(block) | TransactionContext::InChainLockedBlock(block) => {
                Some(block.height())
            }
        };
        for output in &record.transaction.output {
            if let Some(index) = self.indices.get(&output.script_pubkey) {
                self.payments.push(RecordedPayment {
                    height,
                    index: *index,
                });
            }
        }
        self.payments.len() > before
    }

    fn pays(&self, index: u32) -> bool {
        self.payments.iter().any(|payment| payment.index == index)
    }

    /// The highest index the contact watches after these payments, taken in block order: a
    /// payment outside the window of its time was missed and widened nothing, and a window that
    /// later grows over it does not scan its block again. Payments of one block, or in none yet,
    /// count highest index first, which gives the narrowest window. A payment missing here can
    /// only make the result smaller, never larger.
    fn watched_through(&self) -> u32 {
        let mut seen: Vec<(CoreBlockHeight, Reverse<u32>)> = self
            .payments
            .iter()
            .filter_map(|payment| Some((payment.height?, Reverse(payment.index))))
            .collect();
        seen.sort_unstable();
        seen.into_iter().fold(
            UNPAID_CONTACT_WATCHES_THROUGH,
            |watched, (_, Reverse(index))| {
                if index <= watched {
                    watched.max(index.saturating_add(DEFAULT_CONTACT_GAP_LIMIT))
                } else {
                    watched
                }
            },
        )
    }
}

/// The contact's next payment address, refused when the contact does not watch it.
pub(super) fn next_watched_contact_address(
    account: &mut ManagedCoreFundsAccount,
    contact_xpub: &ExtendedPubKey,
    to_contact_id: &Identifier,
    watched_through: u32,
) -> WalletResult<Address> {
    let (index, address) = next_contact_address(account, contact_xpub)?;
    if index > watched_through {
        return Err(no_watched_address(to_contact_id));
    }
    Ok(address)
}

fn next_contact_address(
    account: &mut ManagedCoreFundsAccount,
    contact_xpub: &ExtendedPubKey,
) -> WalletResult<(u32, Address)> {
    let address = account
        .next_address(Some(contact_xpub))
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
    let index = account
        .managed_account_type()
        .address_pools()
        .iter()
        .find_map(|pool| pool.address_index(&address))
        .ok_or_else(|| {
            PlatformWalletError::TransactionBuild(format!(
                "derived payment address {address} is not in the external account pool"
            ))
        })?;
    Ok((index, address))
}

fn no_watched_address(to_contact_id: &Identifier) -> PlatformWalletError {
    PlatformWalletError::TransactionBuild(format!(
        "every address contact {to_contact_id} watches is taken by a payment that has not \
         settled; nothing was sent, try again once one of them has"
    ))
}

/// Make the lowest used address through `watched_through` that no recorded payment reached
/// available again: the lowest was taken first, so it is the least likely to have a payment still
/// on its way. A reserved one belongs to a send in progress and is left alone.
fn free_unpaid_address(
    account: &mut ManagedCoreFundsAccount,
    recorded: &RecordedPayments,
    watched_through: u32,
) -> Option<u32> {
    account
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .find_map(|pool| {
            let (index, address) = pool
                .addresses()
                .range(..=watched_through)
                .find(|(index, info)| info.is_used() && !recorded.pays(**index))
                .map(|(index, info)| (*index, info.address.clone()))?;
            pool.unmark_used(&address).then_some(index)
        })
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Make sure the next payment address of a contact is one the contact watches, and return the
    /// highest index it does watch.
    ///
    /// When every watched address is taken, the lowest one no recorded payment reached is made
    /// available again. If its payment does exist after all, the contact is paid twice at one
    /// address, which costs privacy; a payment past the window would cost the contact the sight of
    /// its funds. A payout is such a payment from its ChainLock on: the wallet drops its record
    /// then, and no store keeps a transaction that touches only a contact's address.
    ///
    /// The change is not stored: whoever claims the address stores it, and until then a restart
    /// reaches the same choice again.
    ///
    /// The caller holds the contact-payment gate, and has marked the addresses resident records
    /// pay.
    pub(super) async fn ready_watched_contact_address(
        &self,
        ledger: &WalletLedger,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
    ) -> WalletResult<u32> {
        let (next_index, sent, mut recorded) = {
            let mut state = ledger
                .write()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            let (contact_xpub, account) =
                contact_external_account(&mut state, from_identity_id, to_contact_id)?;
            let (next_index, _) = next_contact_address(account, &contact_xpub)?;
            if next_index <= UNPAID_CONTACT_WATCHES_THROUGH {
                return Ok(UNPAID_CONTACT_WATCHES_THROUGH);
            }
            let recorded = RecordedPayments::new(account);
            let sent: Vec<Txid> = state
                .identity_manager
                .managed_identity(from_identity_id)
                .into_iter()
                .flat_map(|managed| managed.dashpay().payments.iter())
                .filter(|(_, entry)| {
                    entry.direction == PaymentDirection::Sent
                        && entry.counterparty_id == *to_contact_id
                        && entry.status != PaymentStatus::Failed
                })
                .filter_map(|(txid, _)| txid.parse().ok())
                .collect();
            (next_index, sent, recorded)
        };

        // The wallet drops a record once its block is ChainLocked and loads none at start, so
        // most payments are found only in the host's store. It is read without the wallet lock:
        // the host may call back into the wallet.
        self.read_recorded_payments(&mut recorded, sent, next_index);
        if recorded.watched_through() < next_index {
            // A payment whose broadcast outcome was unknown, and one of a wallet restored from its
            // phrase, can lack a payment entry.
            let listed = self.persister.list_wallet_core_txids().unwrap_or_else(|e| {
                tracing::warn!(error = %e, "could not list the transactions that may pay a contact");
                None
            });
            let listed = listed
                .into_iter()
                .flatten()
                .filter(|entry| entry.spends_wallet_input)
                .map(|entry| entry.txid);
            self.read_recorded_payments(&mut recorded, listed, next_index);
        }

        let mut state = ledger
            .write()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_, account) = contact_external_account(&mut state, from_identity_id, to_contact_id)?;
        recorded.add_resident(account);
        let watched_through = recorded.watched_through();
        if next_index > watched_through {
            let freed = free_unpaid_address(account, &recorded, watched_through)
                .ok_or_else(|| no_watched_address(to_contact_id))?;
            tracing::warn!(
                to_contact = %to_contact_id,
                next_index,
                watched_through,
                freed,
                "the next address of a contact is past what the contact watches; paying at an \
                 earlier address no recorded payment reached"
            );
        }
        Ok(watched_through)
    }

    /// Read the stored records of `txids` into `recorded` until they show that the contact
    /// watches `next_index`. A record that cannot be read counts as no payment, which can only
    /// narrow the window.
    fn read_recorded_payments(
        &self,
        recorded: &mut RecordedPayments,
        txids: impl IntoIterator<Item = Txid>,
        next_index: u32,
    ) {
        if recorded.watched_through() >= next_index {
            return;
        }
        let mut transient_misses = TransientMissTally::default();
        for txid in txids {
            if recorded.read.contains(&txid) {
                continue;
            }
            match self
                .persister
                .get_core_tx_record_or_transient_miss(&txid, &mut transient_misses)
            {
                Ok(Some(record)) => {
                    if recorded.add(&record) && recorded.watched_through() >= next_index {
                        return;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(%txid, error = %e, "could not read a payment to a contact");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
