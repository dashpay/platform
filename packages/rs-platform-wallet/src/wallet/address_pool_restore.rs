//! Restore persisted address rows into a key-wallet [`AddressPool`].
//!
//! Hosts persisting the wallet through the FFI keep one row per derived
//! address and hand those rows back at load; this module owns how they land in
//! the pool, so the FFI layer only marshals them.

use std::collections::BTreeSet;

use key_wallet::bip32::ChildIndex;
use key_wallet::error::Error as KeyWalletError;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
use key_wallet::AddressInfo;

/// The most missing addresses one [`restore_address_rows`] call derives to
/// close gaps below persisted rows, so a damaged store cannot make load derive
/// without bound.
#[cfg(not(test))]
pub(crate) const MAX_RESTORE_GAP_FILL: u32 = 10_000;
/// The same bound, smaller in unit tests so crossing it derives little.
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
    /// The highest valid normal index in the persisted rows, even if its row was refused.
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

/// Store persisted `rows` in `pool`, in index order. A row overwrites the
/// entry the pool pre-derived at its index.
///
/// A row whose public key is missing (written before rows carried one) keeps
/// the typed key the pool already holds at that index, so pre-derived BLS
/// operator keys survive a legacy store.
///
/// Rows missing below a row's index (a lost persistence round) are derived
/// from `key_source` first, at most [`MAX_RESTORE_GAP_FILL`] per call, so the
/// row is watched and its index is never handed out again. The cutoff is the
/// highest valid normal index in the persisted rows, even if its row is refused.
/// Any address at or below the cutoff that no row restored is left as `gap_rows`
/// specifies, including pre-derived addresses and addresses derived to fill gaps.
/// Hardened pools, which cannot derive, accept sparse rows at valid indices.
///
/// A row is refused, counted and skipped when the gap below it cannot be
/// derived or exceeds the bound, its address is already stored at another
/// index, or its index is not a normal child index.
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
