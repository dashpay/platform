//! Generation two adds one final-state snapshot. A key shared between items
//! is authenticated once and can have a different commitment comparison per item.
use crate::drive::balances::balance_path_vec;
use crate::drive::contract::fee_pots::types::{decode_fee_share_holding, decode_fee_share_offer};
use crate::drive::contract::paths::{
    contract_fee_share_holdings_path_vec, contract_fee_share_offers_path_vec,
};
use crate::drive::document::index_only_row_commitment;
use crate::drive::group::paths::{
    group_action_signers_path_vec,
    group_closed_action_signers_path_vec,
};
use crate::drive::shielded::paths::{
    token_shielded_pool_nullifiers_path_vec,
    token_shielded_pool_path_vec,
};
use crate::drive::tokens::paths::{
    token_balances_path_vec,
    token_direct_purchase_root_path_vec,
    token_identity_infos_path_vec,
};
use crate::drive::{Drive, RootTree};
use crate::error::Error;
use crate::error::proof::ProofError;
use crate::query::{ContractLookupFn, SingleDocumentDriveQueryContestedStatus};
use crate::query::index_only_synthesis::index_only_proof_index;
use crate::util::common::batch_proof::{
    check_wire_bounds, merged_batch, merged_query, BatchQuery, Terminal,
};
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::{with_proved_root_on_client_refusal, RootHash};
use bincode::de::{read::SliceReader, DecodeUntrusted, Decoder, DecoderImpl};
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::document::Document;
use dpp::group::group_action_status::GroupActionStatus;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::prelude::{DataContract, Identifier};
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::StateTransition;
use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::v0::v0_methods::DocumentIndexOnlyDeleteTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition,
    BatchedTransitionRef,
    DocumentTransition,
    ShareTransition,
    TokenTransition,
};
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_create_transition::DocumentFromCreateTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::proof_result::{
    BatchItemResult,
    EntryState,
    StateEntry,
    StateKey,
    StateTransitionProofOutcome,
    StateTransitionProofResult,
    StateValue,
    VerifiedBatchFinalState,
};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tokens::info::IdentityTokenInfo;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::PlatformVersion;
use grovedb::operations::proof::{GroveDBProof, LayerProof, ProofBytes};
use grovedb::{Element, GroveDb, MerkProofDecoder, MerkProofOp, PathQuery};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::verify::state_transition) fn incorrect(message: &str) -> Error {
    ProofError::IncorrectProof(message.into()).into()
}

pub(in crate::verify::state_transition) fn amount(element: &Element) -> Result<u64, Error> {
    match element {
        Element::SumItem(value, _) => {
            u64::try_from(*value).map_err(|_| incorrect("negative balance"))
        }
        _ => Err(incorrect("expected a sum item for a balance")),
    }
}

impl Drive {
    pub(super) fn verify_state_transition_proof_root_before_contract_build_v2(
        state_transition: &StateTransition,
        proof: &[u8],
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<RootHash>, Error> {
        let carries_owner_balance = Self::proof_carries_owner_balance(query_platform_version)?;
        if let StateTransition::Batch(batch) = state_transition {
            if let Some(batch) = merged_batch(batch, query_platform_version)? {
                check_wire_bounds(batch, proof.len(), query_platform_version)?;
                require_supported_grovedb_proof_envelope(proof, "batch proof")?;
                // This entry point has no contract provider. Every merged layout
                // includes this key independently of any contract definition.
                let (root, balance) = Self::verify_identity_balance_for_identity_id(
                    proof,
                    batch.owner_id.to_buffer(),
                    true,
                    platform_version,
                )?;
                balance.ok_or(ProofError::IncompleteProof("missing batch signer balance"))?;
                return Ok(Some(root));
            }
            if batch.transitions_len() > 1 {
                return Err(ProofError::InvalidTransition(
                    "merged batch proof is not active for this batch".into(),
                )
                .into());
            }
        }
        Self::verify_state_transition_proof_root_before_contract_build_v0(
            state_transition,
            proof,
            carries_owner_balance,
            platform_version,
        )
    }

    pub(super) fn verify_batch_final_state_v2(
        batch: &BatchTransitionV1,
        block: &BlockInfo,
        proof: &[u8],
        lookup: &ContractLookupFn,
        producer: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        check_wire_bounds(batch, proof.len(), producer)?;
        require_supported_grovedb_proof_envelope(proof, "batch proof")?;
        Self::proof_document_history_layout(producer)?;
        let plan = merged_query(batch, lookup, producer)?;
        let items: Vec<_> = batch
            .transitions
            .iter()
            .map(BatchedTransition::borrow_as_ref)
            .collect();
        let (root, state, balance) = Self::read_batch_items(
            batch.owner_id,
            &items,
            plan,
            block,
            proof,
            producer,
            platform_version,
        )?;
        // A batch that executed was paid for, so its signer has a balance after it
        let balance = balance.ok_or(ProofError::IncompleteProof("missing batch signer balance"))?;
        Ok((
            root,
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedBatchFinalState(state),
            )
            .with_owner_balance(Some(balance)),
        ))
    }

    /// Reads from `proof` the state of every key `plan` lists: each of `items`' own keys, as
    /// a value or as absent, and the credit balance of `owner_id`, `None` when it has none.
    ///
    /// Nothing is compared with what an item writes, so the state read is the one the proof
    /// was made at, whether before the items executed or after. `plan` is the query of
    /// `items`, built for the producer's version.
    pub(in crate::verify::state_transition) fn read_batch_items(
        owner_id: Identifier,
        items: &[BatchedTransitionRef],
        mut plan: BatchQuery,
        block: &BlockInfo,
        proof: &[u8],
        producer: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, VerifiedBatchFinalState, Option<Credits>), Error> {
        let (root, facts) = read_listed_keys(
            proof,
            &mut plan.query,
            std::mem::take(&mut plan.keys),
            producer,
            platform_version,
        )?;
        let signer = owner_id;
        let balance = facts
            .get(&(balance_path_vec(), signer.to_vec()))
            .ok_or(ProofError::IncompleteProof("missing batch signer balance"))?
            .as_ref()
            .map(amount)
            .transpose()?;
        let snapshot = Snapshot {
            proof,
            root,
            block,
            signer,
            platform_version,
        };
        let mut entries_of_items = Vec::with_capacity(items.len());
        for (index, (item, (contract, terminals))) in items.iter().zip(plan.items).enumerate() {
            let mut entries = Vec::with_capacity(terminals.len());
            for terminal in terminals {
                let value = facts
                    .get(&terminal)
                    .ok_or(ProofError::IncompleteProof("missing item key"))?
                    .as_ref();
                let entry = match item {
                    BatchedTransitionRef::Document(doc) => {
                        snapshot.document_entry(doc, &contract, terminal, value)?
                    }
                    BatchedTransitionRef::Token(token) => {
                        snapshot.token_entry(token, terminal, value)?
                    }
                    BatchedTransitionRef::Share(share) => {
                        snapshot.share_entry(share, terminal, value)?
                    }
                };
                entries.push(entry);
            }
            entries_of_items.push(BatchItemResult {
                item_index: u16::try_from(index)
                    .map_err(|_| incorrect("batch item index overflow"))?,
                kind: (*item).into(),
                entries,
            });
        }
        Ok((
            root,
            VerifiedBatchFinalState {
                items: entries_of_items,
                batch_entries: Vec::new(),
            },
            balance,
        ))
    }
}

struct Snapshot<'a> {
    proof: &'a [u8],
    root: RootHash,
    block: &'a BlockInfo,
    signer: Identifier,
    platform_version: &'a PlatformVersion,
}

impl Snapshot<'_> {
    fn decode_document(&self, element: &Element, ty: DocumentTypeRef) -> Result<StateValue, Error> {
        let doc = Document::from_bytes_bounded(element.as_item_bytes()?, ty, self.platform_version)
            .map_err(|e| with_proved_root_on_client_refusal(self.root, e.into()))?;
        Ok(StateValue::Document(Box::new(doc)))
    }

    fn document_entry(
        &self,
        doc: &DocumentTransition,
        contract: &DataContract,
        (path, key): Terminal,
        element: Option<&Element>,
    ) -> Result<StateEntry, Error> {
        let contract_id = contract.id();
        let document_type = doc.document_type_name().clone();
        let document_id = doc.base().id();
        let ty = contract.document_type_for_name(&document_type)?;
        if !ty.index_only() {
            return Ok(StateEntry {
                key: StateKey::Document {
                    contract_id,
                    document_type,
                    document_id,
                    contested: SingleDocumentDriveQueryContestedStatus::of_document_transition(doc)
                        == SingleDocumentDriveQueryContestedStatus::Contested,
                },
                state: match element {
                    None => EntryState::Absent,
                    Some(value) => EntryState::Value(self.decode_document(value, ty)?),
                },
            });
        }
        let key = StateKey::IndexOnly {
            contract_id,
            document_type,
            path,
            key,
        };
        let Some(element) = element else {
            return Ok(StateEntry {
                key,
                state: EntryState::Absent,
            });
        };
        let payload = match (element, index_only_proof_index(&ty)?.summable.is_some()) {
            (Element::Item(bytes, _), false) | (Element::ItemWithSumItem(bytes, _, _), true) => {
                bytes
            }
            _ => return Err(incorrect("unexpected indexOnly entry shape")),
        };
        let stored = payload
            .first_chunk::<32>()
            .copied()
            .ok_or_else(|| incorrect("missing indexOnly commitment"))?;
        // The transient projection supplies only the comparison. It never
        // supplies the proved value or a document in the result.
        let projection = match doc {
            DocumentTransition::Create(create) => Document::try_from_create_transition(
                create,
                self.signer,
                self.block,
                contract,
                &ty,
                self.platform_version,
            )?,
            DocumentTransition::IndexOnlyDelete(delete) => Drive::index_only_document_from_values(
                document_id,
                self.signer,
                ty.data_as_stored(delete.data(), self.platform_version)?
                    .into_owned(),
            )?,
            _ => return Err(incorrect("invalid indexOnly operation")),
        };
        let matches_item =
            stored == index_only_row_commitment(&projection, ty, self.platform_version)?;
        Ok(StateEntry {
            key,
            state: EntryState::Commitment {
                stored,
                matches_item,
            },
        })
    }

    /// The entry of a key a fee share item names: an identity's holding of the item's
    /// contract's fee shares, its offer of them for sale, or its credit balance, as what is
    /// stored or as absent.
    fn share_entry(
        &self,
        share: &ShareTransition,
        (path, key): Terminal,
        element: Option<&Element>,
    ) -> Result<StateEntry, Error> {
        let contract_id = share.data_contract_id();
        let identity_id = Identifier::from_bytes(&key)?;
        if path == contract_fee_share_holdings_path_vec(contract_id.as_slice()) {
            let state = match element {
                None => EntryState::Absent,
                Some(Element::Item(value, _)) => EntryState::Value(StateValue::FeeShareHolding(
                    decode_fee_share_holding(value)
                        .map_err(|_| incorrect("malformed fee share holding"))?,
                )),
                Some(_) => return Err(incorrect("expected an item for a fee share holding")),
            };
            Ok(StateEntry {
                key: StateKey::FeeShareHolding {
                    contract_id,
                    identity_id,
                },
                state,
            })
        } else if path == contract_fee_share_offers_path_vec(contract_id.as_slice()) {
            let state = match element {
                None => EntryState::Absent,
                Some(Element::Item(value, _)) => EntryState::Value(StateValue::FeeShareOffer(
                    decode_fee_share_offer(value)
                        .map_err(|_| incorrect("malformed fee share offer"))?,
                )),
                Some(_) => return Err(incorrect("expected an item for a fee share offer")),
            };
            Ok(StateEntry {
                key: StateKey::FeeShareOffer {
                    contract_id,
                    identity_id,
                },
                state,
            })
        } else if path == balance_path_vec() {
            Ok(StateEntry {
                key: StateKey::IdentityCreditBalance { identity_id },
                state: match element {
                    None => EntryState::Absent,
                    Some(element) => EntryState::Value(StateValue::Credits(amount(element)?)),
                },
            })
        } else {
            Err(incorrect("unexpected fee share branch"))
        }
    }

    fn token_entry(
        &self,
        token: &TokenTransition,
        (path, key): Terminal,
        element: Option<&Element>,
    ) -> Result<StateEntry, Error> {
        let token_id = token.token_id();
        let id = token_id.to_buffer();
        // Classify the actual terminals of the shared query. In particular a history
        // policy selects a document instead of the otherwise applicable balance.
        let state_key = if path == token_balances_path_vec(id) {
            StateKey::TokenBalance {
                token_id,
                identity_id: Identifier::from_bytes(&key)?,
            }
        } else if path == token_identity_infos_path_vec(id) {
            StateKey::TokenInfo {
                token_id,
                identity_id: Identifier::from_bytes(&key)?,
            }
        } else if path == token_direct_purchase_root_path_vec() {
            StateKey::TokenDirectPurchasePrice { token_id }
        } else if path == token_shielded_pool_path_vec(id) {
            StateKey::TokenPoolState { token_id }
        } else if path == token_shielded_pool_nullifiers_path_vec(id) {
            StateKey::TokenPoolNullifier {
                token_id,
                nullifier: key
                    .try_into()
                    .map_err(|_| incorrect("invalid nullifier length"))?,
            }
        } else if path
            .first()
            .is_some_and(|root| root == &[RootTree::DataContractDocuments as u8])
        {
            StateKey::TokenHistoryDocument {
                token_id,
                document_type: token.historical_document_type_name().into(),
                document_id: token.historical_document_id(self.signer),
            }
        } else if let Some(group) = token.base().using_group_info() {
            let contract_id = token.data_contract_id();
            let group_position = group.group_contract_position;
            let action_id = group.action_id;
            let status = if path
                == group_action_signers_path_vec(
                    contract_id.as_bytes(),
                    group_position,
                    action_id.as_bytes(),
                ) {
                GroupActionStatus::ActionActive
            } else if path
                == group_closed_action_signers_path_vec(
                    contract_id.as_bytes(),
                    group_position,
                    action_id.as_bytes(),
                )
            {
                GroupActionStatus::ActionClosed
            } else {
                return Err(incorrect("unexpected group branch"));
            };
            StateKey::GroupActionSigner {
                contract_id,
                group_position,
                action_id,
                status,
                signer_id: self.signer,
            }
        } else {
            StateKey::Other { path, key }
        };
        let state = match element {
            None => EntryState::Absent,
            Some(element) => EntryState::Value(match &state_key {
                StateKey::TokenBalance { .. } | StateKey::TokenPoolState { .. } => {
                    StateValue::TokenAmount(amount(element)?)
                }
                StateKey::TokenInfo { .. } => StateValue::TokenInfo(
                    IdentityTokenInfo::deserialize_from_bytes_untrusted(element.as_item_bytes()?)?,
                ),
                StateKey::TokenDirectPurchasePrice { .. } => StateValue::TokenPricingSchedule(
                    TokenPricingSchedule::deserialize_from_bytes_untrusted(
                        element.as_item_bytes()?,
                    )?,
                ),
                StateKey::TokenHistoryDocument { document_type, .. } => {
                    let contract = load_system_data_contract(
                        SystemDataContract::TokenHistory,
                        self.platform_version,
                    )?;
                    self.decode_document(element, contract.document_type_for_name(document_type)?)?
                }
                StateKey::GroupActionSigner {
                    contract_id,
                    group_position,
                    status,
                    action_id,
                    signer_id,
                } => {
                    // The member leaf alone says nothing about other signers.
                    // Only expose the parent sum if its proof has this very root.
                    let total_power = match Drive::verify_action_signer_and_total_power(
                        self.proof,
                        *contract_id,
                        *group_position,
                        Some(*status),
                        *action_id,
                        *signer_id,
                        true,
                        self.platform_version,
                    ) {
                        Ok((root, _, power)) if root == self.root => Some(power),
                        Ok(_) => {
                            return Err(incorrect(
                                "group aggregate root differs from the batch root",
                            ))
                        }
                        Err(_) => None,
                    };
                    StateValue::GroupSignerPower {
                        member_power: amount(element)?
                            .try_into()
                            .map_err(|_| incorrect("invalid group signer power"))?,
                        total_power,
                    }
                }
                _ => StateValue::RawBytes(element.as_item_bytes()?.to_vec()),
            }),
        };
        Ok(StateEntry {
            key: state_key,
            state,
        })
    }
}

/// Verifies `proof` for exactly the `keys` that `query` names, and reads each as the element
/// it holds or as absent.
///
/// The proof must hold every one of the keys, once, and may reveal no other: this is what
/// makes an absent key absent and not merely left out. It is the one place that rule is
/// enforced, for the final state of a batch and for the state before any state transition.
pub(in crate::verify::state_transition) fn read_listed_keys(
    proof: &[u8],
    query: &mut PathQuery,
    mut keys: BTreeSet<Terminal>,
    query_platform_version: &PlatformVersion,
    platform_version: &PlatformVersion,
) -> Result<(RootHash, BTreeMap<Terminal, Option<Element>>), Error> {
    // GroveDB needs a finite limit for absence, but hitting a limit could
    // make a prefix look complete. The extra slot must never be consumed.
    query.query.limit =
        Some(u16::try_from(keys.len() + 1).map_err(|_| incorrect("too many proof keys"))?);
    let (root, entries) = GroveDb::verify_query_with_absence_proof(
        proof,
        query,
        &platform_version.drive.grove_version,
    )?;
    check_revealed_keys(proof, &keys, query_platform_version)?;
    let mut facts = BTreeMap::new();
    for (path, key, value) in entries {
        let terminal = (path, key);
        if !keys.remove(&terminal) {
            return Err(incorrect("unexpected or duplicate proof key"));
        }
        facts.insert(terminal, value);
    }
    if !keys.is_empty() {
        return Err(incorrect("missing proof keys"));
    }
    Ok((root, facts))
}

// GroveDB checks for extra subtrees, but its absence result is projected onto
// the requested keys. A wider proof can therefore reveal another value in the
// same leaf layer without putting it in the result. Check the disclosure as
// well as the result. Digest-only neighbours are necessary for absence.
fn check_revealed_keys(
    proof: &[u8],
    keys: &BTreeSet<Terminal>,
    query_platform_version: &PlatformVersion,
) -> Result<(), Error> {
    // Bincode's limit is const-generic. Reserve the unused portion of GroveDB's
    // canonical envelope budget up front, leaving twice the producer's byte
    // limit for the encoded proof and the decoded child maps.
    const ENVELOPE_LIMIT: usize = 256 * 1024 * 1024;
    let budget =
        (query_platform_version.system_limits.max_batch_proof_bytes as usize).saturating_mul(2);
    let mut decoder = DecoderImpl::new_untrusted(
        SliceReader::new(proof),
        PLATFORM_BINCODE_CONFIG.with_limit::<ENVELOPE_LIMIT>(),
        (),
    );
    let decoded = decoder
        .claim_bytes_read(ENVELOPE_LIMIT.saturating_sub(budget))
        .and_then(|()| GroveDBProof::decode_untrusted(&mut decoder))
        .map_err(|e| ProofError::CorruptedProof(e.to_string()))?;
    let GroveDBProof::V1(proof) = decoded else {
        return Err(incorrect("expected a V1 GroveDB proof"));
    };
    check_layer(&proof.root_layer, &mut Vec::new(), keys)
}

fn check_layer(
    layer: &LayerProof,
    path: &mut Vec<Vec<u8>>,
    keys: &BTreeSet<Terminal>,
) -> Result<(), Error> {
    let ProofBytes::Merk(bytes) = &layer.merk_proof else {
        return Err(incorrect("unexpected batch proof layer"));
    };
    for op in MerkProofDecoder::new(bytes) {
        let node = match op.map_err(|e| ProofError::CorruptedProof(e.to_string()))? {
            MerkProofOp::Push(node) | MerkProofOp::PushInverted(node) => node,
            _ => continue,
        };
        if let Some((key, _)) = node.key_and_value() {
            let expected = keys.iter().any(|(parent, terminal)| {
                parent.starts_with(path) && parent.get(path.len()).unwrap_or(terminal) == key
            });
            if !expected {
                return Err(incorrect("batch proof reveals an unrequested key"));
            }
        }
    }
    for (key, child) in &layer.lower_layers {
        path.push(key.clone());
        check_layer(child, path, keys)?;
        path.pop();
    }
    Ok(())
}
