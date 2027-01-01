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

/// What a transaction record shows was paid to the contact.
struct RecordedPayment {
    /// The block it is in. `None` for a transaction in no block yet, InstantSend-locked or not: a
    /// payment made now can still be mined with it or before it, so it takes its addresses but does
    /// not widen what the contact watches.
    height: Option<CoreBlockHeight>,
    indices: Vec<u32>,
}

/// The payments to one contact that transaction records show.
#[derive(Default)]
struct RecordedPayments {
    indices: HashMap<ScriptBuf, u32>,
    /// Every transaction read, also those that pay the contact nothing.
    read: HashMap<Txid, RecordedPayment>,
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
            read: HashMap::new(),
        };
        recorded.add_resident(account);
        recorded
    }

    fn add_resident(&mut self, account: &ManagedCoreFundsAccount) {
        for record in account.transactions().values() {
            self.add(record);
        }
    }

    fn add(&mut self, record: &TransactionRecord) {
        let indices = record
            .transaction
            .output
            .iter()
            .filter_map(|output| self.indices.get(&output.script_pubkey).copied())
            .collect();
        let height = record.context.block_info().map(|block| block.height());
        self.add_payment(record.txid, RecordedPayment { height, indices });
    }

    /// A record from a block replaces one read before the transaction was mined.
    fn add_payment(&mut self, txid: Txid, payment: RecordedPayment) {
        let known = self.read.entry(txid).or_insert(RecordedPayment {
            height: None,
            indices: Vec::new(),
        });
        if known.height.is_none() {
            *known = payment;
        }
    }

    fn pays(&self, index: u32) -> bool {
        self.read
            .values()
            .any(|payment| payment.indices.contains(&index))
    }

    /// The highest index the contact watches after these payments, taken in block order: a
    /// payment outside the window of its time was missed and widened nothing, and a window that
    /// later grows over it does not scan its block again. Payments of one block count highest index
    /// first, which gives the narrowest window. A payment missing here can only make the result
    /// smaller, never larger.
    fn watched_through(&self) -> u32 {
        let mut seen: Vec<(CoreBlockHeight, Reverse<u32>)> = self
            .read
            .values()
            .filter_map(|payment| Some((payment.height?, &payment.indices)))
            .flat_map(|(height, indices)| {
                indices.iter().map(move |index| (height, Reverse(*index)))
            })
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

/// Where the next payment to a contact can go.
pub(super) struct WatchedContactAddresses {
    /// The highest index the contact watches.
    through: u32,
    /// The used address to pay again, set when every address through `through` is taken.
    pub(super) reuse: Option<Address>,
}

impl WatchedContactAddresses {
    /// The address to pay, refused when the contact does not watch it. A reused one is still used
    /// in the pool: [`make_address_available`] before claiming it.
    pub(super) fn next_address(
        &self,
        account: &mut ManagedCoreFundsAccount,
        contact_xpub: &ExtendedPubKey,
        to_contact_id: &Identifier,
    ) -> WalletResult<Address> {
        if let Some(address) = &self.reuse {
            return Ok(address.clone());
        }
        let (index, address) = next_contact_address(account, contact_xpub)?;
        if index > self.through {
            return Err(no_watched_address(to_contact_id));
        }
        Ok(address)
    }
}

/// Make a used address available. A reserved one belongs to a send in progress and stays so.
pub(super) fn make_address_available(account: &mut ManagedCoreFundsAccount, address: &Address) {
    for pool in account.managed_account_type_mut().address_pools_mut() {
        pool.unmark_used(address);
    }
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
        "every address contact {to_contact_id} watches is taken by a payment being sent now; \
         nothing was sent, try again in a moment"
    ))
}

/// The used address through `watched_through` to pay again: the lowest one no recorded payment
/// reached, which was taken first and so is the least likely to have a payment still on its way.
/// With a payment recorded at each, the highest one: once a block takes the new payment, the
/// contact watches further addresses again. A reserved address belongs to a send in progress and is
/// left out.
fn address_to_reuse(
    account: &ManagedCoreFundsAccount,
    recorded: &RecordedPayments,
    watched_through: u32,
) -> Option<(u32, Address)> {
    let pools = account.managed_account_type().address_pools();
    let mut used = pools
        .iter()
        .flat_map(|pool| pool.addresses().range(..=watched_through))
        .filter(|(_, info)| info.is_used());
    used.clone()
        .find(|(index, _)| !recorded.pays(**index))
        .or_else(|| used.next_back())
        .map(|(index, info)| (*index, info.address.clone()))
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Where the next payment to a contact can go so that the contact sees it.
    ///
    /// When every watched address is taken, one of them is paid again ([`address_to_reuse`]). Two
    /// payments at one address cost privacy; a payment past the window would cost the contact the
    /// sight of its funds. A payout is never recorded for long: the wallet drops its record at the
    /// ChainLock, and no store keeps a transaction that touches only a contact's address.
    ///
    /// Nothing is changed in the pool: whoever claims the address does that, and gives a reused one
    /// back as used when nothing was sent.
    ///
    /// The caller holds the contact-payment gate, and has marked the addresses resident records
    /// pay.
    pub(super) async fn watched_contact_addresses(
        &self,
        ledger: &WalletLedger,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
    ) -> WalletResult<WatchedContactAddresses> {
        let (next_index, sent, failed, mut recorded) = {
            let mut state = ledger
                .write()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            let (contact_xpub, account) =
                contact_external_account(&mut state, from_identity_id, to_contact_id)?;
            let (next_index, _) = next_contact_address(account, &contact_xpub)?;
            if next_index <= UNPAID_CONTACT_WATCHES_THROUGH {
                return Ok(WatchedContactAddresses {
                    through: UNPAID_CONTACT_WATCHES_THROUGH,
                    reuse: None,
                });
            }
            let recorded = RecordedPayments::new(account);
            let mut sent = Vec::new();
            let mut failed = HashSet::new();
            for (txid, entry) in state
                .identity_manager
                .managed_identity(from_identity_id)
                .into_iter()
                .flat_map(|managed| managed.dashpay().payments.iter())
                .filter(|(_, entry)| {
                    entry.direction == PaymentDirection::Sent
                        && entry.counterparty_id == *to_contact_id
                })
            {
                let Ok(txid) = txid.parse::<Txid>() else {
                    continue;
                };
                if entry.status == PaymentStatus::Failed {
                    failed.insert(txid);
                } else {
                    sent.push(txid);
                }
            }
            (next_index, sent, failed, recorded)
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
                .filter(|entry| entry.spends_wallet_input && !failed.contains(&entry.txid))
                .map(|entry| entry.txid);
            self.read_recorded_payments(&mut recorded, listed, next_index);
        }

        let mut state = ledger
            .write()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (_, account) = contact_external_account(&mut state, from_identity_id, to_contact_id)?;
        recorded.add_resident(account);
        let through = recorded.watched_through();
        if next_index <= through {
            return Ok(WatchedContactAddresses {
                through,
                reuse: None,
            });
        }
        let (index, address) = address_to_reuse(account, &recorded, through)
            .ok_or_else(|| no_watched_address(to_contact_id))?;
        tracing::warn!(
            to_contact = %to_contact_id,
            next_index,
            watched_through = through,
            index,
            "the next address of a contact is past what the contact watches; an earlier address \
             is to be paid again"
        );
        Ok(WatchedContactAddresses {
            through,
            reuse: Some(address),
        })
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
            if recorded.read.contains_key(&txid) {
                continue;
            }
            match self
                .persister
                .get_core_tx_record_or_transient_miss(&txid, &mut transient_misses)
            {
                Ok(Some(record)) => {
                    recorded.add(&record);
                    if recorded.watched_through() >= next_index {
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
