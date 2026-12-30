//! The execution query is fixed by the signed items and trusted contracts.
//! Keep the singleton and merged paths on the same document and token builders.
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::index_only_synthesis::index_only_transition_entry_path_query;
use crate::query::{
    ContractLookupFn, SingleDocumentDriveQuery, SingleDocumentDriveQueryContestedStatus,
};
use crate::verify::state_transition::state_transition_execution_path_queries::TryTransitionIntoPathQuery;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionRef, DocumentTransition, ShareTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_mint_transition::v0::v0_methods::TokenMintTransitionV0Methods;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::version::PlatformVersion;
use grovedb::PathQuery;
use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::sync::Arc;

pub(crate) type Terminal = (Vec<Vec<u8>>, Vec<u8>);

pub(crate) struct BatchQuery {
    pub query: PathQuery,
    pub keys: BTreeSet<Terminal>,
    pub items: Vec<(Arc<DataContract>, Vec<Terminal>)>,
}

fn invalid(reason: &str) -> ProofError {
    ProofError::InvalidTransition(reason.to_owned())
}

/// Whether `batch` is a V1 batch carrying at least two items, the only batch
/// wire shape eligible for Drive's merged multi-item proof layout.
pub(crate) fn is_v1_multi_item_batch(batch: &BatchTransition) -> bool {
    matches!(batch, BatchTransition::V1(v1) if v1.transitions.len() >= 2)
}

/// Only protocol versions enabling multi-item proofs set this slot. An out-of-range
/// count stays on the singleton path, which retains its version-specific refusal.
pub(crate) fn merged_batch<'a>(
    batch: &'a BatchTransition,
    platform_version: &PlatformVersion,
) -> Result<Option<&'a BatchTransitionV1>, Error> {
    if !is_v1_multi_item_batch(batch) {
        return Ok(None);
    }
    let BatchTransition::V1(batch) = batch else {
        return Ok(None);
    };
    let cap = platform_version
        .system_limits
        .max_transitions_in_documents_batch;
    if cap <= 1 || !(2..=usize::from(cap)).contains(&batch.transitions.len()) {
        return Ok(None);
    }
    match platform_version
        .drive
        .methods
        .prove
        .prove_batch_state_transition
    {
        None => Ok(None),
        Some(0) => Ok(Some(batch)),
        Some(received) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
            method: "prove_batch_state_transition".into(),
            known_versions: vec![0],
            received,
        })),
    }
}

/// Raw proof requests need not have passed basic structure. Check every item before
/// the first contract lookup or GroveDB call, including the preliminary root read.
pub(crate) fn check_wire_bounds(
    batch: &BatchTransitionV1,
    proof_bytes: usize,
    platform_version: &PlatformVersion,
) -> Result<(), ProofError> {
    if PlatformVersion::get_optional(platform_version.protocol_version).is_none() {
        return Err(invalid("unknown batch proof producer version"));
    }
    let limits = &platform_version.system_limits;
    if limits.max_batch_proof_bytes == 0 || proof_bytes > limits.max_batch_proof_bytes as usize {
        return Err(invalid("merged batch proof exceeds the byte limit"));
    }
    // Bound work even before contracts are available. Every legal item has one
    // terminal except transfers (at most two) and nullifier queries. A group
    // adds both signer branches. The merged plan also checks the exact union.
    let mut expansion = 1 + batch.transitions.len();
    let mut has_bundle = false;
    for item in &batch.transitions {
        match item {
            BatchedTransition::Document(DocumentTransition::Erase(_)) => {
                return Err(invalid("history erase requires a single-item batch"))
            }
            BatchedTransition::Document(_) => {}
            BatchedTransition::Token(token) => {
                if token.base().using_group_info().is_some() {
                    expansion += 2;
                }
                if matches!(token, TokenTransition::Transfer(_)) {
                    expansion += 1;
                }
                if matches!(token, TokenTransition::Mint(mint) if mint.issued_to_identity_id().is_none())
                {
                    return Err(invalid("a multi-item mint must name its recipient"));
                }
            }
            // A transfer of fee shares names three keys: the holdings of the signer and of
            // the recipient, and the signer's offer of shares for sale
            BatchedTransition::Share(ShareTransition::Transfer(_)) => expansion += 2,
            // An offer of fee shares for sale names one: the signer's offer
            BatchedTransition::Share(ShareTransition::SetPrice(_)) => {}
            // A purchase names five: the holdings of the buyer and of the seller, the
            // seller's offer and the seller's balance, and the buyer's balance, which is the
            // signer's and is counted once for the batch above
            BatchedTransition::Share(ShareTransition::Purchase(_)) => expansion += 3,
        }
        if let Some(actions) = item.shielded_actions() {
            if has_bundle
                || actions.is_empty()
                || actions.len() > usize::from(limits.max_shielded_transition_actions)
            {
                return Err(invalid("a batch permits one bounded shielded bundle"));
            }
            has_bundle = true;
            // A shielded document payment still selects only the document.
            if matches!(
                item,
                BatchedTransition::Token(
                    TokenTransition::ShieldedTransfer(_) | TokenTransition::BurnFromPool(_)
                )
            ) {
                expansion += actions.len() - 1;
            }
        }
    }
    if expansion > usize::from(limits.max_batch_proof_keys) {
        return Err(invalid("batch proof exceeds the key expansion limit"));
    }
    Ok(())
}

pub(crate) fn document_query(
    document: &DocumentTransition,
    document_type: DocumentTypeRef,
) -> SingleDocumentDriveQuery {
    SingleDocumentDriveQuery {
        contract_id: document.data_contract_id().into_buffer(),
        document_type_name: document.document_type_name().clone(),
        document_type_keeps_history: document_type.documents_keep_history(),
        document_id: document.base().id().into_buffer(),
        block_time_ms: None,
        contested_status: SingleDocumentDriveQueryContestedStatus::of_document_transition(document),
    }
}

pub(crate) fn batch_item_query(
    item: BatchedTransitionRef,
    contract: &DataContract,
    owner: Identifier,
    platform_version: &PlatformVersion,
) -> Result<PathQuery, Error> {
    match item {
        BatchedTransitionRef::Token(token) => {
            token.try_transition_into_path_query_with_contract(contract, owner, platform_version)
        }
        // The keys a fee share item writes. They follow from the item and its signer alone,
        // so the same keys are proved whether the contract declares fee shares or not: a
        // contract may gain its fee shares in the block the proof is of, and whoever verifies
        // holds one copy of it.
        BatchedTransitionRef::Share(share) => {
            let queries = fee_share_item_queries(share, owner);
            Ok(PathQuery::merge(
                queries.iter().collect(),
                &platform_version.drive.grove_version,
            )?)
        }
        BatchedTransitionRef::Document(doc) => {
            let ty = contract
                .document_type_for_name(doc.document_type_name())
                .map_err(|e| {
                    Error::Proof(ProofError::UnknownContract(format!(
                        "cannot fetch contract for document {} with id {}: {}",
                        doc.document_type_name(),
                        doc.data_contract_id(),
                        e
                    )))
                })?;
            if ty.index_only() {
                let values = match doc {
                    DocumentTransition::Create(_) | DocumentTransition::IndexOnlyDelete(_) => {
                        doc.data()
                    }
                    _ => None,
                }
                .ok_or_else(|| {
                    invalid("indexOnly documents only support create and indexOnlyDelete")
                })?;
                index_only_transition_entry_path_query(
                    contract.id(),
                    ty,
                    values,
                    owner,
                    platform_version,
                )
            } else {
                let mut query = document_query(doc, ty).construct_path_query(platform_version)?;
                query.query.limit = None;
                Ok(query)
            }
        }
    }
}

/// The parts of the query the proof of a fee share item is of, by its kind:
///
/// * a transfer: the holdings of the signer and of the recipient, and the signer's offer of
///   shares for sale, which the transfer lowers when it leaves the signer with fewer shares
///   than it offers;
/// * the setting of a price: the signer's offer;
/// * a purchase: the holdings and the credit balances of the buyer and of the seller, and the
///   seller's offer.
///
/// The contract is the one the item names. The prover merges the parts into the query it
/// proves, and the readers list the keys of the same parts.
pub(crate) fn fee_share_item_queries(share: &ShareTransition, owner: Identifier) -> Vec<PathQuery> {
    let contract_id = share.data_contract_id().to_buffer();
    let owner_id = owner.to_buffer();
    match share {
        ShareTransition::Transfer(transfer) => Drive::contract_fee_share_transfer_queries(
            contract_id,
            owner_id,
            transfer.recipient_id().to_buffer(),
        ),
        ShareTransition::SetPrice(_) => {
            vec![Drive::contract_fee_share_offer_query(contract_id, owner_id)]
        }
        ShareTransition::Purchase(purchase) => Drive::contract_fee_share_purchase_queries(
            contract_id,
            owner_id,
            purchase.seller_id().to_buffer(),
        ),
    }
}

/// Keep each item's own terminals for partitioning, independently of merge order.
pub(crate) fn merged_query(
    batch: &BatchTransitionV1,
    lookup: &ContractLookupFn,
    platform_version: &PlatformVersion,
) -> Result<BatchQuery, Error> {
    let items: Vec<_> = batch
        .transitions
        .iter()
        .map(BatchedTransition::borrow_as_ref)
        .collect();
    items_query(batch.owner_id, &items, lookup, platform_version)
}

/// The query of the keys `items` name and of their owner's credit balance, with each item's
/// own terminals. A batch of one item is proved by this query too, from the generation of
/// `prove_state_transition` on that proves an owner's balance beside a batch: its one item's
/// query merged with the balance.
pub(crate) fn items_query(
    owner_id: Identifier,
    batch_items: &[BatchedTransitionRef],
    lookup: &ContractLookupFn,
    platform_version: &PlatformVersion,
) -> Result<BatchQuery, Error> {
    let grove = &platform_version.drive.grove_version;
    let bound = usize::from(platform_version.system_limits.max_batch_proof_keys);
    let mut queries = Vec::with_capacity(batch_items.len() + 1);
    let mut items = Vec::with_capacity(batch_items.len());
    let mut keys = BTreeSet::new();
    let mut contracts = BTreeMap::<Identifier, Arc<DataContract>>::new();
    for &item in batch_items {
        let id = item.data_contract_id();
        let contract = match contracts.entry(id) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => entry
                .insert(
                    lookup(&id)?
                        .filter(|c| c.id() == id)
                        .ok_or_else(|| ProofError::UnknownContract(format!("{id}")))?,
                )
                .clone(),
        };
        let mut query = batch_item_query(item, &contract, owner_id, platform_version)?;
        query.query.limit = None;
        let terminals = query.terminal_keys(bound + 1, grove)?;
        keys.extend(terminals.iter().cloned());
        // The signer's balance, one of a purchase's own keys, joins the others below, where
        // the whole union is held to the limit.
        if terminals.is_empty() || keys.len() > bound {
            return Err(invalid("invalid batch proof key count").into());
        }
        items.push((contract, terminals));
        queries.push(query);
    }
    let mut balance = Drive::identity_balance_query(&owner_id.to_buffer());
    balance.query.limit = None;
    keys.extend(balance.terminal_keys(bound + 1, grove)?);
    queries.push(balance);
    let query = PathQuery::merge(queries.iter().collect(), grove)?;
    let expanded = query.terminal_keys(bound + 1, grove)?;
    if keys.len() > bound
        || expanded.len() != keys.len()
        || expanded.into_iter().collect::<BTreeSet<_>>() != keys
    {
        return Err(invalid("merged query must select exactly the batch's keys").into());
    }
    Ok(BatchQuery { query, keys, items })
}
