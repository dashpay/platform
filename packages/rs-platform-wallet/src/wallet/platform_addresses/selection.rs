//! Shared witness-aware input candidate gathering, balance fetching, and subset search
//! used by both `transfer` and `withdrawal`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::state_transition::validate_state_transition_size;
use dpp::version::{PlatformVersion, ProtocolVersion};

use super::{address_lookup_batches, saturating_sum_credits, P2pqkhAddressBook};
use crate::wallet::PlatformAddressWallet;
use crate::PlatformWalletError;

/// Candidates of automatic selection: `(address, balance)` pairs.
pub(super) type AutoSelectCandidates = Vec<(PlatformAddress, Credits)>;

/// Guard that explicit input maps are non-empty before dispatch.
pub(super) fn require_non_empty_inputs<V>(
    inputs: &BTreeMap<PlatformAddress, V>,
    op: &str,
) -> Result<(), PlatformWalletError> {
    if inputs.is_empty() {
        return Err(PlatformWalletError::AddressOperation(format!(
            "{op} requires at least one input address"
        )));
    }
    Ok(())
}

/// All `P2pqkh` addresses of `account_index` in `book` paired with their key type.
pub(super) fn p2pqkh_addresses_of_account(
    book: &P2pqkhAddressBook,
    account_index: u32,
) -> Vec<(PlatformAddress, KeyType)> {
    book.records()
        .filter(|record| record.slot.branch.account_index == account_index)
        .map(|record| (record.address(), record.slot.branch.key_type))
        .collect()
}

/// Partition spendable candidates between `P2pkh` and `P2pqkh` addresses.
///
/// A `P2pqkh` address is included iff `signer.can_sign_with` accepts it. When the signer accepts
/// no `P2pqkh` addresses (legacy signers), all `P2pkh` addresses are kept unasked; otherwise
/// `P2pkh` addresses are filtered through `can_sign_with` too (e.g. a `P2pqkhSeedSigner` alone).
pub(super) fn auto_select_candidate_addresses<S: Signer<PlatformAddress>>(
    p2pkh_addresses: BTreeSet<PlatformAddress>,
    p2pqkh_addresses: Vec<(PlatformAddress, KeyType)>,
    signer: &S,
) -> (
    BTreeSet<PlatformAddress>,
    BTreeMap<PlatformAddress, KeyType>,
) {
    let p2pqkh_key_types: BTreeMap<PlatformAddress, KeyType> = p2pqkh_addresses
        .into_iter()
        .filter(|(address, _)| signer.can_sign_with(address))
        .collect();
    let mut candidates = if p2pqkh_key_types.is_empty() {
        p2pkh_addresses
    } else {
        p2pkh_addresses
            .into_iter()
            .filter(|address| signer.can_sign_with(address))
            .collect()
    };
    candidates.extend(p2pqkh_key_types.keys().copied());
    (candidates, p2pqkh_key_types)
}

/// Whether an explicit planning version is below `since`.
pub(super) fn explicit_version_is_below(
    explicit_version: Option<&PlatformVersion>,
    since: ProtocolVersion,
) -> bool {
    explicit_version.is_some_and(|version| version.protocol_version < since)
}

/// Highest initial protocol version required by any candidate in `p2pqkh_key_types`.
pub(super) fn p2pqkh_candidates_since(
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Option<ProtocolVersion> {
    p2pqkh_key_types
        .keys()
        .map(PlatformAddress::initial_protocol_version)
        .max()
}

/// Build full-size unsigned placeholder witnesses for each input address.
/// Returns `None` if any input lacks a known witness size (unmapped `P2pqkh`, `P2sh`, `P2pqsh`).
pub(super) fn placeholder_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Option<Vec<AddressWitness>> {
    inputs
        .keys()
        .map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
        })
        .collect()
}

/// Filter candidates to `balance >= min_input_amount` excluding `outputs`, sorted balance-descending.
pub(super) fn build_auto_select_candidates<I>(
    address_balances: I,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    min_input_amount: Credits,
) -> AutoSelectCandidates
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let mut candidates: AutoSelectCandidates = address_balances
        .into_iter()
        .filter(|(addr, balance)| *balance >= min_input_amount && !outputs.contains_key(addr))
        .collect();
    candidates.sort_by_key(|candidate| Reverse(candidate.1));
    candidates
}

/// Enforce DPP's `max_address_inputs` cap on a finalized Auto-selected input map.
pub(super) fn enforce_max_address_inputs(
    selected: &BTreeMap<PlatformAddress, Credits>,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    if selected.len() > max_address_inputs {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Too many funded addresses to cover this transfer at once: {} addresses are \
             needed but the protocol allows at most {} inputs per transfer. Consolidate \
             funds onto fewer addresses, or send a smaller amount.",
            selected.len(),
            max_address_inputs
        )));
    }
    Ok(())
}

/// Group `candidates` by witness-size equivalence class (`P2pkh`, or `P2pqkh` per `KeyType`),
/// preserving each group's input order (balance-descending).
pub(super) fn candidates_by_witness_kind(
    candidates: AutoSelectCandidates,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Vec<AutoSelectCandidates> {
    let mut kinds: Vec<(Option<KeyType>, AutoSelectCandidates)> = Vec::new();
    for candidate in candidates {
        let key_type = p2pqkh_key_types.get(&candidate.0).copied();
        match kinds.iter_mut().find(|(kind, _)| *kind == key_type) {
            Some((_, group)) => group.push(candidate),
            None => kinds.push((key_type, vec![candidate])),
        }
    }
    kinds.into_iter().map(|(_, group)| group).collect()
}

/// Enumerate every count vector across witness-kind groups summing to at most `max_inputs`.
pub(super) fn counts_per_kind(kind_sizes: &[usize], max_inputs: usize) -> Vec<Vec<usize>> {
    let mut all: Vec<Vec<usize>> = vec![Vec::new()];
    for kind_size in kind_sizes {
        all = all
            .into_iter()
            .flat_map(|taken| {
                let left = max_inputs.saturating_sub(taken.iter().sum());
                (0..=(*kind_size).min(left)).map(move |count| {
                    let mut taken = taken.clone();
                    taken.push(count);
                    taken
                })
            })
            .collect();
    }
    all
}

/// Visit every witness-kind prefix subset of `candidates` (optionally fixing `fixed_first` as
/// the lex-smallest input) with at most `max_inputs` total elements, sorted balance-descending.
pub(super) fn for_each_witness_kind_subset(
    candidates: &[(PlatformAddress, Credits)],
    fixed_first: Option<(PlatformAddress, Credits)>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    max_inputs: usize,
    mut visit: impl FnMut(AutoSelectCandidates) -> Result<(), PlatformWalletError>,
) -> Result<(), PlatformWalletError> {
    let beside: AutoSelectCandidates = match fixed_first {
        Some((first_address, _)) => candidates
            .iter()
            .filter(|(address, _)| *address > first_address)
            .copied()
            .collect(),
        None => candidates.to_vec(),
    };
    let kinds = candidates_by_witness_kind(beside, p2pqkh_key_types);
    let kind_sizes: Vec<usize> = kinds.iter().map(Vec::len).collect();
    let room = max_inputs.saturating_sub(usize::from(fixed_first.is_some()));
    for taken in counts_per_kind(&kind_sizes, room) {
        let mut subset: AutoSelectCandidates = fixed_first
            .into_iter()
            .chain(
                kinds
                    .iter()
                    .zip(&taken)
                    .flat_map(|(kind, count)| kind[..*count].iter().copied()),
            )
            .collect();
        subset.sort_by_key(|candidate| Reverse(candidate.1));
        visit(subset)?;
    }
    Ok(())
}

/// Find the selection with the fewest inputs (breaking ties by smallest serialized byte size)
/// whose signed size satisfies `validate_state_transition_size`.
pub(super) fn smallest_selection_that_fits(
    candidates: &[(PlatformAddress, Credits)],
    total_output: Credits,
    first_input_pays_the_fee: bool,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    select: impl Fn(
        AutoSelectCandidates,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError>,
    size_of: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<usize, PlatformWalletError>,
    platform_version: &PlatformVersion,
) -> Result<Option<BTreeMap<PlatformAddress, Credits>>, PlatformWalletError> {
    let first_inputs: Vec<Option<(PlatformAddress, Credits)>> = if first_input_pays_the_fee {
        candidates.iter().copied().map(Some).collect()
    } else {
        vec![None]
    };
    let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    let mut looked_at: BTreeSet<Vec<PlatformAddress>> = BTreeSet::new();
    let mut best: Option<(usize, usize, BTreeMap<PlatformAddress, Credits>)> = None;

    for first in first_inputs {
        for_each_witness_kind_subset(candidates, first, p2pqkh_key_types, max_inputs, |subset| {
            if saturating_sum_credits(subset.iter().map(|(_, bal)| *bal)) < total_output {
                return Ok(());
            }
            let Ok(selected) = select(subset) else {
                return Ok(());
            };
            if !looked_at.insert(selected.keys().copied().collect()) {
                return Ok(());
            }
            let size = size_of(&selected)?;
            if validate_state_transition_size(size as u64, platform_version).is_err() {
                return Ok(());
            }
            let better = best
                .as_ref()
                .is_none_or(|(inputs, bytes, _)| (selected.len(), size) < (*inputs, *bytes));
            if better {
                best = Some((selected.len(), size, selected));
            }
            Ok(())
        })?;
    }
    Ok(best.map(|(_, _, selected)| selected))
}

impl PlatformAddressWallet {
    /// Gather spendable candidate addresses for `account_index` across `P2pkh` and signer-supported
    /// `P2pqkh` addresses, dropping `P2pqkh` candidates when below their activation version.
    pub(super) async fn spendable_candidate_addresses<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<
        (
            BTreeSet<PlatformAddress>,
            BTreeMap<PlatformAddress, KeyType>,
        ),
        PlatformWalletError,
    > {
        let p2pkh_addresses = self.candidate_address_set(account_index).await?;
        let p2pqkh_addresses = p2pqkh_addresses_of_account(&self.p2pqkh_book(), account_index);
        let (mut candidate_addresses, mut p2pqkh_key_types) =
            auto_select_candidate_addresses(p2pkh_addresses, p2pqkh_addresses, address_signer);

        if let Some(since) = p2pqkh_candidates_since(&p2pqkh_key_types) {
            if explicit_version_is_below(explicit_version, since)
                || !self.sdk.can_use_protocol_version(since).await?
            {
                candidate_addresses.retain(|address| !address.is_p2pqkh());
                p2pqkh_key_types.clear();
            }
        }

        Ok((candidate_addresses, p2pqkh_key_types))
    }

    /// Fetch authoritative on-chain balances for `candidate_addresses` in batches of `lookup_limit`.
    /// Absent addresses (`None`) map to `0`.
    pub(super) async fn fetch_authoritative_balances(
        &self,
        candidate_addresses: BTreeSet<PlatformAddress>,
        lookup_limit: usize,
    ) -> Result<Vec<(PlatformAddress, Credits)>, PlatformWalletError> {
        let mut balances = Vec::new();
        for batch in address_lookup_batches(candidate_addresses, lookup_limit) {
            let on_chain: AddressInfos = AddressInfo::fetch_many(self.sdk.as_ref(), batch).await?;
            balances.extend(
                on_chain
                    .into_iter()
                    .map(|(address, info)| (address, info.map(|i| i.balance).unwrap_or(0))),
            );
        }
        Ok(balances)
    }
}
