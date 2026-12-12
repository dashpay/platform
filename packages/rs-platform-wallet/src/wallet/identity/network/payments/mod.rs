//! DashPay payment recording, reconciliation, rescan backfill, and shared
//! contact external-account address selection / settlement core.

pub(super) mod reconcile;
mod rescan;
mod send;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::Arc;

use dashcore::{Address, ScriptBuf};
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet_manager::WalletManager;

use super::DashPayView;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{account_address_pool_entries, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::util::now_secs;
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

pub(crate) use reconcile::{record_incoming_dashpay_payments, sent_payment_status_for_record};

/// DashPay contact account index pinned across direct and prepared sends.
pub(super) const CONTACT_ACCOUNT_INDEX: ChildIndex = ChildIndex::ZERO;

/// Whether a send's transaction went out (or may have), or provably did not.
#[derive(Debug, Clone, Copy)]
pub(super) enum AddressOutcome {
    Sent,
    NotSent,
}

/// How [`reserve_contact_payment_address`] claims the selected address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContactAddressClaim {
    Used,
    Reserved,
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

/// Mark `address` reserved in whichever pool holds it, if available.
pub(super) fn reserve_address(account: &mut ManagedCoreFundsAccount, address: &Address) -> bool {
    let reserved_at = now_secs();
    let mut reserved = false;
    for pool in account.managed_account_type_mut().address_pools_mut() {
        reserved |= pool.reserve(address, reserved_at);
    }
    reserved
}

/// Release `address`'s reservation; leaves used or available addresses untouched.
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

pub(super) fn release_unsent_contact_address(
    info: &mut PlatformWalletInfo,
    key: &DashpayAccountKey,
    payment_address: &Address,
) {
    if let Some(external_account) = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(key)
    {
        release_address_reservation(external_account, payment_address);
    }
}

/// Whether a resident transaction record of this contact account pays `script`.
pub(super) fn contact_address_paid_on_chain(
    account: &ManagedCoreFundsAccount,
    script: &ScriptBuf,
) -> bool {
    account.transactions().values().any(|record| {
        record
            .transaction
            .output
            .iter()
            .any(|output| &output.script_pubkey == script)
    })
}

/// Look up the contact's external account and xpub, optionally fenced to `generation`.
pub(super) fn contact_external_account<'w>(
    wm: &'w mut WalletManager<PlatformWalletInfo>,
    wallet_id: WalletId,
    generation: Option<&Arc<WalletGeneration>>,
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
) -> Result<(ExtendedPubKey, &'w mut ManagedCoreFundsAccount), PlatformWalletError> {
    let key = contact_key(from_identity_id, to_contact_id);
    let contact_xpub = wm
        .get_wallet(&wallet_id)
        .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?
        .accounts
        .dashpay_external_accounts
        .get(&key)
        .map(|a| a.account_xpub)
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "No DashpayExternalAccount found for contact {to_contact_id} — call \
                 register_external_contact_account first"
            ))
        })?;
    let external_account = wm
        .get_wallet_info_mut(&wallet_id)
        .filter(|info| generation.is_none_or(|g| Arc::ptr_eq(&info.generation, g)))
        .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&key)
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "No managed DashpayExternalAccount found for contact {to_contact_id}"
            ))
        })?;
    Ok((contact_xpub, external_account))
}

fn mark_contact_addresses_paid_on_chain(
    external_account: &mut ManagedCoreFundsAccount,
    contact_xpub: &ExtendedPubKey,
) -> Result<bool, PlatformWalletError> {
    let mut paid_scripts: Option<HashSet<ScriptBuf>> = None;
    let mut marked = false;
    loop {
        let candidate = external_account
            .next_address(Some(contact_xpub))
            .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
        let script = candidate.script_pubkey();
        let paid = match &paid_scripts {
            Some(scripts) => scripts.contains(&script),
            None => contact_address_paid_on_chain(external_account, &script),
        };
        if !paid {
            return Ok(marked);
        }
        if paid_scripts.is_none() {
            paid_scripts = Some(
                external_account
                    .transactions()
                    .values()
                    .flat_map(|record| record.transaction.output.iter())
                    .map(|output| output.script_pubkey.clone())
                    .collect(),
            );
        }
        if !external_account.mark_address_used(&candidate) {
            return Err(PlatformWalletError::TransactionBuild(format!(
                "derived payment address {candidate} is not in the external account pool"
            )));
        }
        marked = true;
    }
}

/// Mark every consecutive next available contact address paid by a resident
/// record as used, returning a pool snapshot if any address changed.
pub(super) fn record_contact_addresses_paid_on_chain(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: WalletId,
    generation: Option<&Arc<WalletGeneration>>,
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
) -> Result<Option<PlatformWalletChangeSet>, PlatformWalletError> {
    let (contact_xpub, external_account) =
        contact_external_account(wm, wallet_id, generation, from_identity_id, to_contact_id)?;
    Ok(
        mark_contact_addresses_paid_on_chain(external_account, &contact_xpub)?
            .then(|| pool_changeset(from_identity_id, to_contact_id, external_account)),
    )
}

/// Select and claim the next available payment address from the contact's
/// external pool and return its pool changeset.
pub(super) fn reserve_contact_payment_address(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: WalletId,
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
    claim: ContactAddressClaim,
) -> Result<(Address, PlatformWalletChangeSet), PlatformWalletError> {
    let (contact_xpub, external_account) =
        contact_external_account(wm, wallet_id, None, from_identity_id, to_contact_id)?;
    let payment_address = external_account
        .next_address(Some(&contact_xpub))
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
    let claimed = match claim {
        ContactAddressClaim::Used => external_account.mark_address_used(&payment_address),
        ContactAddressClaim::Reserved => reserve_address(external_account, &payment_address),
    };
    if !claimed {
        return Err(PlatformWalletError::TransactionBuild(format!(
            "derived payment address {payment_address} is not in the external \
             account pool — cannot claim it"
        )));
    }
    let claim_changeset = pool_changeset(from_identity_id, to_contact_id, external_account);
    Ok((payment_address, claim_changeset))
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Settle a contact payment address reservation under the contact-payment gate.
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

    /// Settle a contact payment address reservation while the caller holds the
    /// contact-payment gate.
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
            let Ok(info) = self.generation_info_mut_or_err(&mut wm, generation) else {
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
}
