//! Restore persisted address rows into a key-wallet [`AddressPool`].

use std::collections::{BTreeSet, HashSet};

use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{ScriptBuf, Transaction};
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::error::Error as KeyWalletError;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
use key_wallet::transaction_checking::DerivedAddressInfo;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::AddressInfo;

use crate::wallet::asset_lock::funding_account::funding_family;

#[cfg(not(test))]
pub(crate) const MAX_RESTORE_GAP_FILL: u32 = 10_000;
#[cfg(test)]
pub(crate) const MAX_RESTORE_GAP_FILL: u32 = 50;

/// Why [`restore_address_rows`] skipped a row; logged, not returned.
#[derive(Debug, thiserror::Error)]
enum RowRefusal {
    #[error(
        "the {gap} addresses missing below it exceed the {budget} the restore may still derive"
    )]
    GapTooLarge { gap: u32, budget: u32 },
    #[error("the addresses missing below it could not be derived: {0}")]
    GapUnderivable(#[source] KeyWalletError),
    #[error("the address pool refused it: {0}")]
    Refused(#[source] KeyWalletError),
}

/// How [`restore_address_rows`] treats addresses that no persisted row restored.
/// This applies through the highest valid normal index in the persisted rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GapRows {
    /// Free to hand out, for pools whose usage the chain shows.
    Available,
    /// Marked used, for pools whose usage the chain cannot show: a lost row
    /// may hold a key already handed out.
    Used,
}

/// The restored and refused row counts and the cutoff from [`restore_address_rows`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AddressRowsRestore {
    pub(crate) restored: usize,
    pub(crate) refused: usize,
    pub(crate) highest_valid_index: Option<u32>,
}

/// Derive every address of `pool` up to and including `index` that it has not
/// derived yet. A no-op when `index` is already derived.
///
/// # Errors
/// Fails when `key_source` cannot derive the pool's addresses, or `index` is
/// not a normal (non-hardened) child index.
pub fn derive_through(
    pool: &mut AddressPool,
    key_source: &KeySource,
    index: u32,
) -> Result<(), KeyWalletError> {
    ChildIndex::new(index).map_err(KeyWalletError::Bip32)?;
    let next = pool.highest_generated().map_or(0, |highest| highest + 1);
    pool.generate_addresses(index.saturating_add(1).saturating_sub(next), key_source)?;
    Ok(())
}

/// The scripts the credit outputs of `transaction` pay. None unless it is an asset lock.
pub fn credit_output_scripts(transaction: &Transaction) -> impl Iterator<Item = ScriptBuf> + '_ {
    let credit_outputs = match &transaction.special_transaction_payload {
        Some(TransactionPayload::AssetLockPayloadType(payload)) => {
            payload.credit_outputs.as_slice()
        }
        _ => &[],
    };
    credit_outputs
        .iter()
        .map(|output| output.script_pubkey.clone())
}

/// A funding pool [`extend_funding_pools_past_paid`] could not extend.
#[derive(Debug)]
pub struct FundingPoolNotExtended {
    pub account_type: AccountType,
    pub pool_type: AddressPoolType,
    pub error: KeyWalletError,
}

/// Moves the window of each asset-lock funding pool past every address `paid_on_chain` holds, as
/// sync does on seeing the lock, and returns the pools that could not be extended.
///
/// `paid_on_chain` holds the credit-output scripts of locks that reached the network. A used mark
/// alone moves nothing: a lock built past the addresses a restore from the phrase scans could not
/// be found again, so a pool used up by locks that never went out refuses the next one instead.
pub fn extend_funding_pools_past_paid(
    wallet: &Wallet,
    wallet_info: &mut ManagedWalletInfo,
    paid_on_chain: &HashSet<ScriptBuf>,
) -> Vec<FundingPoolNotExtended> {
    let mut not_extended = Vec::new();
    if paid_on_chain.is_empty() {
        return not_extended;
    }
    for mut account in wallet_info.accounts.all_accounts_mut() {
        let account_type = account.managed_account_type().to_account_type();
        if funding_family(&account_type).is_none() {
            continue;
        }
        let key_source = wallet.key_source_for_account(account_type);
        for pool in account.managed_account_type_mut().address_pools_mut() {
            if let Err(error) = extend_past_paid(pool, &key_source, paid_on_chain) {
                not_extended.push(FundingPoolNotExtended {
                    account_type,
                    pool_type: pool.pool_type(),
                    error,
                });
            }
        }
    }
    not_extended
}

/// Marks used each address of `pool` in `paid_on_chain` and derives the gap past the highest of
/// them, until no newly derived address is paid.
fn extend_past_paid(
    pool: &mut AddressPool,
    key_source: &KeySource,
    paid_on_chain: &HashSet<ScriptBuf>,
) -> Result<(), KeyWalletError> {
    let mut scanned_from = 0;
    loop {
        let paid: Vec<_> = pool
            .addresses()
            .range(scanned_from..)
            .filter(|(_, info)| paid_on_chain.contains(&info.address.script_pubkey()))
            .map(|(index, info)| (*index, info.address.clone()))
            .collect();
        let Some(highest_paid) = paid.iter().map(|(index, _)| *index).max() else {
            return Ok(());
        };
        for (_, address) in &paid {
            pool.mark_used(address);
        }
        scanned_from = pool.highest_generated().map_or(0, |highest| highest + 1);
        derive_through(
            pool,
            key_source,
            highest_paid.saturating_add(pool.gap_limit()),
        )?;
    }
}

/// Marks used each asset-lock funding address a credit output of `transaction` pays, and returns
/// the ones it marked. Their windows stay where they are: sync moves them when it sees the lock.
pub(crate) fn mark_funding_addresses_paid_by(
    transaction: &Transaction,
    wallet_info: &mut ManagedWalletInfo,
) -> Vec<DerivedAddressInfo> {
    let paid: HashSet<ScriptBuf> = credit_output_scripts(transaction).collect();
    let mut marked = Vec::new();
    for mut account in wallet_info.accounts.all_accounts_mut() {
        let account_type = account.managed_account_type().to_account_type();
        if funding_family(&account_type).is_none() {
            continue;
        }
        for pool in account.managed_account_type_mut().address_pools_mut() {
            let unused: Vec<_> = pool
                .addresses()
                .values()
                .filter(|info| !info.is_used() && paid.contains(&info.address.script_pubkey()))
                .map(|info| info.address.clone())
                .collect();
            for address in unused {
                pool.mark_used(&address);
                marked.extend(pool.address_info(&address).map(|info| DerivedAddressInfo {
                    account_type,
                    pool_type: pool.pool_type(),
                    info: info.clone(),
                }));
            }
        }
    }
    marked
}

pub(crate) fn restore_address_rows(
    pool: &mut AddressPool,
    key_source: &KeySource,
    mut rows: Vec<AddressInfo>,
    gap_rows: GapRows,
) -> AddressRowsRestore {
    rows.sort_by_key(|row| row.index);
    let mut restored = BTreeSet::new();
    let mut outcome = AddressRowsRestore::default();
    let mut first_refusal: Option<(u32, RowRefusal)> = None;
    let mut budget = MAX_RESTORE_GAP_FILL;
    for mut row in rows {
        let index = row.index;
        let gap_fill = match ChildIndex::new(index) {
            Ok(_) => {
                outcome.highest_valid_index = Some(index);
                fill_gap_below(pool, key_source, index, &mut budget)
            }
            Err(error) => Err(RowRefusal::Refused(KeyWalletError::Bip32(error))),
        };
        if let Err(error) = gap_fill {
            outcome.refused += 1;
            first_refusal.get_or_insert((index, error));
            continue;
        }
        if row.public_key.is_none() {
            if let Some(existing) = pool.addresses().get(&index) {
                row.public_key = existing.public_key.clone();
            }
        }
        match pool.insert(row) {
            Ok(()) => {
                outcome.restored += 1;
                restored.insert(index);
            }
            Err(error) => {
                outcome.refused += 1;
                first_refusal.get_or_insert((index, RowRefusal::Refused(error)));
            }
        }
    }
    if let (GapRows::Used, Some(cutoff)) = (gap_rows, outcome.highest_valid_index) {
        let missing: Vec<_> = pool
            .addresses()
            .range(..=cutoff)
            .filter(|(index, _)| !restored.contains(*index))
            .map(|(_, info)| info.address.clone())
            .collect();
        for address in missing {
            pool.mark_used(&address);
        }
    }
    if let Some((address_index, error)) = first_refusal {
        tracing::warn!(
            pool_type = ?pool.pool_type(),
            refused = outcome.refused,
            first_refused_index = address_index,
            %error,
            "load: address pool refused persisted address rows; those addresses are not \
             watched until a rescan finds them"
        );
    }
    outcome
}

fn fill_gap_below(
    pool: &mut AddressPool,
    key_source: &KeySource,
    index: u32,
    budget: &mut u32,
) -> Result<(), RowRefusal> {
    let next = pool.highest_generated().map_or(0, |highest| highest + 1);
    if pool.pool_type() == AddressPoolType::AbsentHardened || index <= next {
        return Ok(());
    }
    let gap = index - next;
    if gap > *budget {
        return Err(RowRefusal::GapTooLarge {
            gap,
            budget: *budget,
        });
    }
    derive_through(pool, key_source, index - 1).map_err(RowRefusal::GapUnderivable)?;
    *budget -= gap;
    Ok(())
}

#[cfg(test)]
mod tests;
