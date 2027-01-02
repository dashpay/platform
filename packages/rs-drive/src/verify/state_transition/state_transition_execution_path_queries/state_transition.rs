//! The path query a state transition's proof is of.
//!
//! The prover proves it and every reader of the proof rebuilds it, so it is built here, once,
//! for both: a prover and a reader that each built their own could drift apart.

use crate::drive::contract::moderation::types::{
    ContractDocumentRemovalsQuery, ContractDocumentRemovalsSelection,
};
use crate::drive::identity::key::fetch::IdentityKeysRequest;
use crate::drive::shielded::paths::{
    shielded_credit_pool_nullifiers_path_vec, shielded_pool_nullifiers_path_query,
    shielded_pool_state_path_query, token_shielded_pool_nullifiers_path_vec,
    token_shielded_pool_path_vec,
};
use crate::drive::votes::emergency_switch::paths::emergency_switch_flip_path_query;
use crate::drive::{Drive, RootTree};
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::masternode_yes_no_vote_query::MasternodeYesNoVoteDriveQuery;
use crate::query::smart_contract_query::SmartContractDriveQuery;
use crate::query::{
    IdentityBasedVoteDriveQuery, SingleDocumentDriveQuery, SingleDocumentDriveQueryContestedStatus,
};
use crate::util::common::batch_proof::batch_item_query;
use crate::verify::smart_contracts::smart_contract_execution_path_query;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::moderation::ContractModerationList;
use dpp::data_contract::config::v0::DataContractConfigGettersV0;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contracts::withdrawals_contract;
use dpp::data_contracts::withdrawals_contract::v1::document_types::withdrawal;
use dpp::document::Document;
use dpp::identifier::Identifier;
use dpp::identity::state_transition::AssetLockProved;
use dpp::identity::KeyID;
use dpp::prelude::DataContract;
use dpp::state_transition::address_credit_withdrawal_transition::accessors::AddressCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::address_funds_transfer_transition::accessors::AddressFundsTransferTransitionAccessorsV0;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationAction;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::accessors::IdentityTopUpFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_topup_transition::accessors::IdentityTopUpTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::shielded_transfer_transition::accessors::ShieldedTransferTransitionAccessorsV0;
use dpp::state_transition::shielded_withdrawal_transition::accessors::ShieldedWithdrawalTransitionAccessorsV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
use dpp::state_transition::StateTransitionIdentityIdFromInputs;
use dpp::state_transition::StateTransitionWitnessSigned;
use dpp::state_transition::{StateTransition, StateTransitionLike, StateTransitionOwned};
use dpp::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use dpp::voting::votes::yes_no_vote::accessors::v0::YesNoVoteGettersV0;
use dpp::voting::votes::Vote;
use grovedb::PathQuery;
use platform_version::version::PlatformVersion;

/// The ids of the keys an identity is created with: the keys the proof of its create names.
/// The prover and every reader of the proof take them from here.
pub(crate) fn created_key_ids(public_keys: &[IdentityPublicKeyInCreation]) -> Vec<KeyID> {
    public_keys.iter().map(|key| key.id()).collect()
}

/// The ids of the keys the proof of an identity update names: the ones it adds, then the ones
/// it disables. The prover and every reader of the proof take them from here.
pub(crate) fn updated_key_ids(update: &IdentityUpdateTransition) -> Vec<KeyID> {
    update
        .public_keys_to_add()
        .iter()
        .map(|key| key.id())
        .chain(update.public_key_ids_to_disable().iter().copied())
        .collect()
}

fn contract_ids_to_non_historical_path_query(contract_ids: &[Identifier]) -> PathQuery {
    let contract_ids: Vec<_> = contract_ids.iter().map(|id| id.to_buffer()).collect();

    let mut path_query = Drive::fetch_non_historical_contracts_query(&contract_ids);
    path_query.query.limit = None;
    path_query
}

fn contract_ids_to_historical_path_query(contract_ids: &[Identifier]) -> PathQuery {
    let contract_ids: Vec<_> = contract_ids.iter().map(|id| id.to_buffer()).collect();

    let mut path_query = Drive::fetch_historical_contracts_query(&contract_ids);
    path_query.query.limit = None;
    path_query
}

impl Drive {
    /// The path query the proof of `state_transition` is of at `platform_version`: the keys
    /// the transition writes, as `prove_state_transition` proves them.
    ///
    /// A contract a document, a token or a moderation names is read through
    /// `contract_lookup`: a node looks it up in its state, a client in the contracts it
    /// trusts. With `carries_owner_balance` (generation 1 of `prove_state_transition` on), the
    /// query of an owned, fee-paying transition also selects the owner's credit balance.
    ///
    /// With `names_identity_keys` (generation 2 of `prove_state_transition`), a transition
    /// that creates, updates or tops up an identity proves the keys it names, with the
    /// identity's balance and revision where it changes them, in place of every key the
    /// identity holds.
    ///
    /// The claim of a contract's owner fee pot is of the keys
    /// [`Drive::contract_owner_pot_claim_queries`] lists, which follow from the transition
    /// alone, where `platform_version` proves it so
    /// (`proof_of_owner_pot_claim_covers_fee_shares`). Elsewhere it is of the pot, its last
    /// claim and the balances of the recipients the contract names, as protocol versions 14 and
    /// 15 prove it. The prover and the readers both ask here, each with the producer's version.
    ///
    /// A multi-item batch is not built here: its merged query has its own builder.
    ///
    /// The inner error is a refusal of the transition itself, which a prover reports to its
    /// caller as a proof it cannot make; the outer one is a failure to build the query.
    pub(crate) fn state_transition_execution_path_query<C: AsRef<DataContract>>(
        state_transition: &StateTransition,
        contract_lookup: &dyn Fn(&Identifier) -> Result<Option<C>, Error>,
        carries_owner_balance: bool,
        names_identity_keys: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Result<PathQuery, ProofError>, Error> {
        let grove_version = &platform_version.drive.grove_version;
        let path_query = match state_transition {
            StateTransition::DataContractCreate(st) => {
                if st.data_contract().config().keeps_history() {
                    contract_ids_to_historical_path_query(&st.modified_data_ids())
                } else {
                    contract_ids_to_non_historical_path_query(&st.modified_data_ids())
                }
            }
            StateTransition::DataContractUpdate(st) => {
                if st.data_contract().config().keeps_history() {
                    contract_ids_to_historical_path_query(&st.modified_data_ids())
                } else {
                    contract_ids_to_non_historical_path_query(&st.modified_data_ids())
                }
            }
            StateTransition::Batch(st) => {
                if st.transitions_len() > 1 {
                    return Ok(Err(ProofError::InvalidTransition(
                        "batch state transition must have only one batched transition".to_string(),
                    )));
                }
                let Some(transition) = st.first_transition() else {
                    return Ok(Err(ProofError::InvalidTransition(
                        "batch state transition must have one batched transition".to_string(),
                    )));
                };

                let id = transition.data_contract_id();
                let Some(info) = contract_lookup(&id)? else {
                    return match transition {
                        BatchedTransitionRef::Document(_) => {
                            Err(Error::Proof(ProofError::UnknownContract(format!(
                                "unknown contract with id {} in document proving",
                                id
                            ))))
                        }
                        BatchedTransitionRef::Token(_) => Ok(Err(ProofError::UnknownContract(
                            format!("unknown contract with id {} in token proving", id),
                        ))),
                        BatchedTransitionRef::Share(_) => Ok(Err(ProofError::UnknownContract(
                            format!("unknown contract with id {} in fee share proving", id),
                        ))),
                    };
                };
                // The same singleton query and error channels are used at every shipped version.
                match batch_item_query(transition, info.as_ref(), st.owner_id(), platform_version) {
                    Err(Error::Proof(error @ ProofError::InvalidTransition(_))) => {
                        return Ok(Err(error))
                    }
                    result => result?,
                }
            }
            StateTransition::IdentityCreate(st) if names_identity_keys => {
                Drive::identity_named_keys_query(
                    &st.identity_id().into_buffer(),
                    &created_key_ids(st.public_keys()),
                    true,
                    grove_version,
                )?
            }
            StateTransition::IdentityCreate(st) => Drive::full_identity_query(
                &st.identity_id().into_buffer(),
                &platform_version.drive.grove_version,
            )?,
            StateTransition::IdentityTopUp(st) => {
                // we expect to get a new balance and revision
                Drive::revision_and_balance_path_query(
                    st.identity_id().to_buffer(),
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::IdentityCreditWithdrawal(st) => {
                Drive::identity_balance_query(&st.identity_id().to_buffer())
            }
            // The keys the update adds and the ones it disables, with the revision it bumps
            StateTransition::IdentityUpdate(st) if names_identity_keys => {
                Drive::identity_named_keys_query(
                    &st.identity_id().to_buffer(),
                    &updated_key_ids(st),
                    false,
                    grove_version,
                )?
            }
            StateTransition::IdentityUpdate(st) => Drive::identity_all_keys_query(
                &st.identity_id().to_buffer(),
                &platform_version.drive.grove_version,
            )?,
            // The lists the moderation touched: a ban also removes a suspension, so it proves
            // every list the contract keeps (the banlist entry present, the suspension absent);
            // an unban, a suspend and an unsuspend prove the one entry they edit.
            // A document deletion proves the record it left: a document id is produced at most
            // once, so the record is of that document and the document is gone. On a type whose
            // moderators' deletions keep no record, it proves the document gone. A document
            // restore proves the same record, now marked restored; the document's id is in
            // the header of the bytes the transition carries. A
            // document field change proves the document itself, holding the fields it set. An
            // proposal of a settled document's deletion or the approval of a team action proves
            // the signer's approval, active or closed.
            StateTransition::ContractUserModeration(st) => {
                let contract_id = st.data_contract_id();
                if let Some((document_type_name, document_id)) = st.action().document() {
                    let Some(contract_fetch_info) = contract_lookup(&contract_id)? else {
                        return Err(Error::Proof(ProofError::UnknownContract(format!(
                            "unknown contract with id {} in contract moderation proving",
                            contract_id
                        ))));
                    };
                    let document_type = contract_fetch_info
                        .as_ref()
                        .document_type_for_name(document_type_name)?;
                    // The query the verifier rebuilds from the transition and the contract: the
                    // removal record, or on a type whose moderators' deletions keep none, the
                    // document's absence.
                    if document_type.moderator_deletions_keep_records() {
                        Drive::contract_document_removals_query(
                            contract_id.to_buffer(),
                            &ContractDocumentRemovalsQuery {
                                document_type_name: document_type_name.to_string(),
                                selection: ContractDocumentRemovalsSelection::DocumentIds(vec![
                                    document_id,
                                ]),
                            },
                        )
                    } else {
                        let query = SingleDocumentDriveQuery::latest_not_contested(
                            contract_id.into_buffer(),
                            document_type_name.to_string(),
                            document_type.documents_keep_history(),
                            document_id.into_buffer(),
                        );
                        let mut path_query = query.construct_path_query(platform_version)?;
                        path_query.query.limit = None;
                        path_query
                    }
                } else if let Some((document_type_name, document_bytes)) =
                    st.action().restored_document()
                {
                    // The record's key is the document's id, read from the header of the
                    // bytes the transition carries, as the verifier of the executed restore
                    // reads it: a reader that knows no contract builds this query too.
                    let document_id = Document::id_from_bytes(document_bytes, platform_version)?;
                    Drive::contract_document_removals_query(
                        contract_id.to_buffer(),
                        &ContractDocumentRemovalsQuery {
                            document_type_name: document_type_name.to_string(),
                            selection: ContractDocumentRemovalsSelection::DocumentIds(vec![
                                document_id,
                            ]),
                        },
                    )
                } else if let Some(action_id) = st.team_action_id() {
                    // The proposal of a settled document's deletion, or the approval of a team
                    // action, proves the signer's approval wherever it is, active or closed:
                    // whether it closed the action and ran it is where it is. The verifier
                    // rebuilds the query from the transition alone. Only a contract user
                    // moderation takes this arm, a transition protocol version 14 introduced,
                    // so no earlier proof changes.
                    Drive::contract_team_action_signer_query(
                        contract_id.to_buffer(),
                        action_id.to_buffer(),
                        st.owner_id().to_buffer(),
                    )
                } else if let Some((document_type_name, document_id, _)) =
                    st.action().changed_document()
                {
                    // A field change proves the document as it now stands, the same single
                    // document query a replace is proved by, which the verifier rebuilds.
                    let Some(contract_fetch_info) = contract_lookup(&contract_id)? else {
                        return Err(Error::Proof(ProofError::UnknownContract(format!(
                            "unknown contract with id {} in contract moderation proving",
                            contract_id
                        ))));
                    };
                    let document_type = contract_fetch_info
                        .as_ref()
                        .document_type_for_name(document_type_name)?;
                    let query = SingleDocumentDriveQuery::latest_not_contested(
                        contract_id.into_buffer(),
                        document_type_name.to_string(),
                        document_type.documents_keep_history(),
                        document_id.into_buffer(),
                    );
                    let mut path_query = query.construct_path_query(platform_version)?;
                    path_query.query.limit = None;
                    path_query
                } else {
                    let target_identity_id = st.target_identity_id().ok_or(Error::Drive(
                        DriveError::CorruptedCodeExecution(
                            "a moderation that names no document names an identity",
                        ),
                    ))?;
                    let lists = match st.action() {
                        ContractUserModerationAction::Ban { .. } => {
                            let Some(contract_fetch_info) = contract_lookup(&contract_id)? else {
                                return Err(Error::Proof(ProofError::UnknownContract(format!(
                                    "unknown contract with id {} in contract moderation proving",
                                    contract_id
                                ))));
                            };
                            // A ban removes a suspension too, so its proof covers the lists
                            // that bar; the warning list, which a ban leaves alone, is not
                            // among them.
                            contract_fetch_info
                                .as_ref()
                                .config()
                                .moderation()
                                .map(|moderation| moderation.barring_lists().collect::<Vec<_>>())
                                .unwrap_or_else(|| vec![ContractModerationList::Banlist])
                        }
                        ContractUserModerationAction::Unban { .. } => {
                            vec![ContractModerationList::Banlist]
                        }
                        ContractUserModerationAction::Suspend { .. }
                        | ContractUserModerationAction::Unsuspend { .. } => {
                            vec![ContractModerationList::Suspensions]
                        }
                        ContractUserModerationAction::Warn { .. }
                        | ContractUserModerationAction::ClearWarnings { .. } => {
                            vec![ContractModerationList::Warnings]
                        }
                        ContractUserModerationAction::DeleteDocument { .. }
                        | ContractUserModerationAction::RestoreDocument { .. }
                        | ContractUserModerationAction::ChangeDocumentFields { .. }
                        | ContractUserModerationAction::DeleteSettledDocument { .. }
                        | ContractUserModerationAction::ApproveTeamAction { .. } => {
                            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                                "a document deletion, restore, field change or team action \
                                 is proved by the arms above",
                            )))
                        }
                    };
                    Drive::contract_moderation_status_query(
                        contract_id.to_buffer(),
                        target_identity_id.to_buffer(),
                        &lists,
                        &platform_version.drive.grove_version,
                    )?
                }
            }
            // The pot the claim paid out with its last claim (epoch, time, claimant), and the balance
            // of every identity the contract names as a recipient of that pot, or the claimant's
            // alone when the contract does not name it (a seated moderation team's member).
            // From a producer that can hold a contract with fee shares, the claim of an owner
            // pot is of one set of keys instead, whatever the contract declares.
            StateTransition::ContractFeeClaim(st) => {
                let contract_id = st.data_contract_id();
                let Some(contract_fetch_info) = contract_lookup(&contract_id)? else {
                    return Err(Error::Proof(ProofError::UnknownContract(format!(
                        "unknown contract with id {} in contract fee claim proving",
                        contract_id
                    ))));
                };
                if st.pot() == ContractFeePot::Owner
                    && Drive::proof_of_owner_pot_claim_covers_fee_shares(platform_version)?
                {
                    // The keys follow from the transition alone, so the prover and a reader
                    // build the same query whichever revision of the contract each holds: an
                    // update may add fee shares in the block that pays the owner pot out. The
                    // contract is looked up above only so that a claim of a contract nobody
                    // knows is not proved, as before.
                    Drive::contract_owner_pot_claim_query(
                        contract_id.to_buffer(),
                        st.owner_id().to_buffer(),
                        grove_version,
                    )?
                } else {
                    // A claimant the contract does not name as a recipient is on a seated
                    // moderation team, which the contract does not name either: its balance
                    // alone is proved. Only a contract fee claim takes this arm, a transition
                    // protocol version 14 introduced, so no earlier proof changes.
                    let recipients: Vec<[u8; 32]> = st
                        .pot()
                        .claim_proof_identities(contract_fetch_info.as_ref(), st.owner_id())
                        .into_iter()
                        .map(|recipient| recipient.to_buffer())
                        .collect();
                    let pot_query = Drive::contract_fee_pots_query(
                        contract_id.to_buffer(),
                        &[st.pot()],
                        &platform_version.drive.grove_version,
                    )?;
                    let balances_query = Drive::balances_for_identity_ids_query(&recipients);
                    PathQuery::merge(
                        vec![&pot_query, &balances_query],
                        &platform_version.drive.grove_version,
                    )?
                }
            }
            // What the action left, by the same query the verifier reads it with.
            StateTransition::SmartContract(st) => {
                smart_contract_execution_path_query(st, platform_version)?
            }
            // Only the rewritten key: the verifier compares that one key.
            StateTransition::IdentityKeyLimitsUpdate(st) => {
                IdentityKeysRequest::new_specific_key_query_without_limit(
                    &st.identity_id().to_buffer(),
                    st.key_id(),
                )
                .into_path_query()
            }
            StateTransition::IdentityCreditTransfer(st) => {
                let sender_query = Drive::identity_balance_query(&st.identity_id().into_buffer());
                let recipient_query =
                    Drive::identity_balance_query(&st.recipient_id().into_buffer());

                PathQuery::merge(
                    vec![&sender_query, &recipient_query],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::MasternodeVote(st) => {
                let pro_tx_hash = st.pro_tx_hash();

                // Shared by versions 0 and 1, and off the block execution path (it answers
                // proof queries). A resource vote on a contested poll gets the same path query
                // as before. A yes/no vote, which decodes only from protocol version 15, names
                // its poll by id: the masternode's answer under that id, the path query the
                // identity votes query builds for a yes/no poll.
                let mut path_query = match st.vote() {
                    Vote::ResourceVote(resource_vote) => IdentityBasedVoteDriveQuery {
                        identity_id: pro_tx_hash,
                        vote_poll: resource_vote.vote_poll().clone(),
                    }
                    // The path query construction can only fail if the serialization fails.
                    // Because the serialization will pretty much never fail, we can do this.
                    .construct_path_query(platform_version)?,
                    Vote::YesNoVote(yes_no_vote) => MasternodeYesNoVoteDriveQuery {
                        pro_tx_hash,
                        vote_poll_id: yes_no_vote.vote_poll_id(),
                    }
                    .construct_path_query(),
                    // A vote on an emergency switch, which decodes only from protocol version
                    // 16: the evonode's stored flip of the switch.
                    Vote::EmergencySwitchVote(emergency_switch_vote) => {
                        emergency_switch_flip_path_query(
                            emergency_switch_vote.switch(),
                            &pro_tx_hash.to_buffer(),
                        )
                    }
                    // A vote in a poll about a contract, which decodes only from protocol
                    // version 17: the evonode's stored vote.
                    Vote::ContractVote(contract_vote) => SmartContractDriveQuery::PollVote {
                        poll_id: contract_vote.poll_id(),
                        pro_tx_hash,
                    }
                    .construct_path_query(),
                };
                path_query.query.limit = None;
                path_query
            }
            StateTransition::IdentityCreditTransferToAddresses(st) => {
                let identity_query = Drive::revision_and_balance_path_query(
                    st.identity_id().to_buffer(),
                    &platform_version.drive.grove_version,
                )?;
                let mut addresses_query =
                    Drive::balances_for_clear_addresses_query(st.recipient_addresses().keys());

                // TODO: fix this limit setting - "can not merge pathqueries with limits, consider setting the limit after the merge"
                addresses_query.query.limit = None;

                PathQuery::merge(
                    vec![&identity_query, &addresses_query],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::IdentityCreateFromAddresses(st) => {
                let identity_id = st.identity_id_from_inputs().map_err(|e| {
                    Error::Proof(ProofError::CorruptedProof(format!(
                        "Failed to calculate identity_id from inputs: {}",
                        e
                    )))
                })?;
                let identity_query = if names_identity_keys {
                    Drive::identity_named_keys_query(
                        &identity_id.into_buffer(),
                        &created_key_ids(st.public_keys()),
                        true,
                        grove_version,
                    )?
                } else {
                    Drive::full_identity_query(
                        &identity_id.into_buffer(),
                        &platform_version.drive.grove_version,
                    )?
                };
                let change_output = st.output().into_iter().map(|(address, _)| address);
                let addresses_to_check = st.inputs().keys().chain(change_output);

                let mut addresses_query =
                    Drive::balances_for_clear_addresses_query(addresses_to_check);

                // TODO: fix this limit setting - "can not merge pathqueries with limits, consider setting the limit after the merge"
                addresses_query.query.limit = None;

                PathQuery::merge(
                    vec![&identity_query, &addresses_query],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::IdentityTopUpFromAddresses(st) => {
                // we expect to get a new balance and revision
                let identity_query = Drive::revision_and_balance_path_query(
                    st.identity_id().to_buffer(),
                    &platform_version.drive.grove_version,
                )?;
                let change_output = st.output().into_iter().map(|(address, _)| address);
                let addresses_to_check = st.inputs().keys().chain(change_output);
                let addresses_query = Drive::balances_for_clear_addresses_query(addresses_to_check);

                // TODO: not sure if just setting this to unlimited is correct
                let mut addresses_query = addresses_query;
                addresses_query.query.limit = None;

                PathQuery::merge(
                    vec![&identity_query, &addresses_query],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::AddressFundsTransfer(st) => Drive::balances_for_clear_addresses_query(
                st.inputs().keys().chain(st.outputs().keys()),
            ),
            StateTransition::AddressFundingFromAssetLock(st) => {
                Drive::balances_for_clear_addresses_query(
                    st.inputs().keys().chain(st.outputs().keys()),
                )
            }
            StateTransition::AddressCreditWithdrawal(st) => {
                let addresses_to_check = st
                    .inputs()
                    .keys()
                    .chain(st.output().into_iter().map(|(address, _)| address));
                Drive::balances_for_clear_addresses_query(addresses_to_check)
            }
            StateTransition::ShieldedTransfer(st) => {
                let nullifiers: Vec<[u8; 32]> = st.nullifiers();
                shielded_pool_nullifiers_path_query(
                    shielded_credit_pool_nullifiers_path_vec(),
                    &nullifiers,
                )?
            }
            // The bundle's spent nullifiers, as a shielded transfer's. The entries are found by
            // scanning the store: the sender knows them.
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => {
                let nullifiers: Vec<[u8; 32]> = st.nullifiers();
                shielded_pool_nullifiers_path_query(
                    shielded_credit_pool_nullifiers_path_vec(),
                    &nullifiers,
                )?
            }
            StateTransition::Shield(st) => {
                Drive::balances_for_clear_addresses_query(st.inputs().keys())
            }
            StateTransition::Unshield(st) => {
                let nullifier_keys: Vec<Vec<u8>> = st.nullifiers();
                let mut nf_query = grovedb::Query::new();
                nf_query.insert_keys(nullifier_keys);
                let nullifier_pq = PathQuery::new(
                    shielded_credit_pool_nullifiers_path_vec(),
                    grovedb::SizedQuery::new(nf_query, None, None),
                );

                let mut address_pq =
                    Drive::balances_for_clear_addresses_query(std::iter::once(st.output_address()));
                address_pq.query.limit = None;

                PathQuery::merge(
                    vec![&nullifier_pq, &address_pq],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::ShieldedWithdrawal(st) => {
                let nullifier_keys: Vec<Vec<u8>> = st.nullifiers();
                let mut nf_query = grovedb::Query::new();
                nf_query.insert_keys(nullifier_keys.clone());
                let nullifier_pq = PathQuery::new(
                    shielded_credit_pool_nullifiers_path_vec(),
                    grovedb::SizedQuery::new(nf_query, None, None),
                );

                // Compute withdrawal document ID deterministically
                let first_nullifier = nullifier_keys.first().ok_or_else(|| {
                    Error::Proof(ProofError::InvalidTransition(
                        "shielded withdrawal has no nullifiers".to_string(),
                    ))
                })?;
                let mut entropy = Vec::new();
                entropy.extend_from_slice(first_nullifier);
                entropy.extend_from_slice(st.output_script().as_bytes());
                let document_id = Document::generate_document_id_v0(
                    &withdrawals_contract::ID,
                    &withdrawals_contract::OWNER_ID,
                    withdrawal::NAME,
                    &entropy,
                );

                let doc_query = SingleDocumentDriveQuery {
                    contract_id: withdrawals_contract::ID.to_buffer(),
                    document_type_name: withdrawal::NAME.to_string(),
                    document_type_keeps_history: false,
                    document_id: document_id.to_buffer(),
                    block_time_ms: None,
                    contested_status: SingleDocumentDriveQueryContestedStatus::NotContested,
                };
                let mut doc_pq = doc_query.construct_path_query(platform_version)?;
                doc_pq.query.limit = None;

                PathQuery::merge(
                    vec![&nullifier_pq, &doc_pq],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::ShieldFromAssetLock(st) => {
                let outpoint = st.asset_lock_proof().out_point().ok_or_else(|| {
                    Error::Proof(ProofError::InvalidTransition(
                        "shield from asset lock has no outpoint".to_string(),
                    ))
                })?;
                let outpoint_bytes: [u8; 36] = outpoint.into();

                let mut query = grovedb::Query::new();
                query.insert_key(outpoint_bytes.to_vec());

                let outpoint_pq = PathQuery::new(
                    vec![vec![RootTree::SpentAssetLockTransactions as u8]],
                    grovedb::SizedQuery::new(query, Some(1), None),
                );

                // Reading the surplus output through the accessor rather than destructuring
                // the version 0 body is forced by the transition becoming a versioned enum. For
                // a version 0 transition the accessor returns that same field, so the proof this
                // builds for a transition the released protocol versions admit is byte-identical.
                match st.surplus_output() {
                    Some(surplus_address) => {
                        // Mirror the Unshield arm: also prove the balance of the signed
                        // surplus-output address so a light client can confirm the surplus
                        // credit landed there. `PathQuery::merge` rejects sub-queries that carry
                        // limits, so clear both before merging. The verifier rebuilds this exact
                        // merged query (same sub-queries, same cleared limits, same merge) and
                        // verifies it STRICTLY, so the proof cannot carry any extra data beyond
                        // {outpoint, surplus-address}.
                        let mut outpoint_pq = outpoint_pq;
                        outpoint_pq.query.limit = None;

                        let mut address_pq = Drive::balances_for_clear_addresses_query(
                            std::iter::once(surplus_address),
                        );
                        address_pq.query.limit = None;

                        PathQuery::merge(
                            vec![&outpoint_pq, &address_pq],
                            &platform_version.drive.grove_version,
                        )?
                    }
                    None => outpoint_pq,
                }
            }
            StateTransition::IdentityCreateFromShieldedPool(st) => {
                // Prove BOTH the spent nullifiers AND the newly-created identity in a single merged
                // multi-root proof. Built STRICT from day one (per #3812): the verifier rebuilds this
                // exact merged query and verifies it with `verify_query` (succinctness on), so the
                // proof cannot carry any branch beyond {nullifiers, identity}. The absence-proof
                // variant is unusable here: it enumerates the query's terminal keys, which is
                // impossible for `full_identity_query`'s unbounded all-keys range.
                let nullifier_keys: Vec<Vec<u8>> = st.nullifiers();
                let mut nf_query = grovedb::Query::new();
                nf_query.insert_keys(nullifier_keys);
                // `PathQuery::merge` rejects sub-queries that carry a limit, so leave it None.
                let nullifier_pq = PathQuery::new(
                    shielded_credit_pool_nullifiers_path_vec(),
                    grovedb::SizedQuery::new(nf_query, None, None),
                );

                let mut identity_pq = if names_identity_keys {
                    Drive::identity_named_keys_query(
                        &st.identity_id().to_buffer(),
                        &created_key_ids(st.public_keys()),
                        true,
                        grove_version,
                    )?
                } else {
                    Drive::full_identity_query(
                        &st.identity_id().to_buffer(),
                        &platform_version.drive.grove_version,
                    )?
                };
                identity_pq.query.limit = None;

                PathQuery::merge(
                    vec![&nullifier_pq, &identity_pq],
                    &platform_version.drive.grove_version,
                )?
            }
            // The token bundle's spent nullifiers in the token pool bind the exact actions of
            // this transfer.
            // The three arms below are not dead code: this body is shared by both prove
            // generations, and the later one reaches them. They cannot be reached on the released
            // protocol versions, because `active_version_range` places all three of these
            // transitions at the version that admits token pools and above, and
            // `decode_untrusted_in_version` refuses a transition outside its range.
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => {
                let nullifiers: Vec<[u8; 32]> = st.token_nullifiers();
                shielded_pool_nullifiers_path_query(
                    token_shielded_pool_nullifiers_path_vec(st.token_id().to_buffer()),
                    &nullifiers,
                )?
            }
            // The recipient's token balance after the unshield.
            StateTransition::TokenUnshieldWithShieldedFee(st) => {
                Drive::token_balance_for_identity_id_query(
                    st.token_id().to_buffer(),
                    st.recipient_id().to_buffer(),
                )
            }
            // The token pool's total balance after the notes were minted into it.
            StateTransition::TokenPurchaseFromShieldedPool(st) => shielded_pool_state_path_query(
                token_shielded_pool_path_vec(st.token_id().to_buffer()),
            ),
            StateTransition::IdentityTopUpFromShieldedPool(st) => {
                // Spent nullifiers AND the credited identity in one STRICT merged proof,
                // exactly the IdentityCreateFromShieldedPool shape.
                let nullifier_keys: Vec<Vec<u8>> = st.nullifiers();
                let mut nf_query = grovedb::Query::new();
                nf_query.insert_keys(nullifier_keys);
                let nullifier_pq = PathQuery::new(
                    shielded_credit_pool_nullifiers_path_vec(),
                    grovedb::SizedQuery::new(nf_query, None, None),
                );

                // A top-up changes the balance and the revision, and no key
                let mut identity_pq = if names_identity_keys {
                    Drive::identity_named_keys_query(
                        &st.identity_id().to_buffer(),
                        &[],
                        true,
                        grove_version,
                    )?
                } else {
                    Drive::full_identity_query(
                        &st.identity_id().to_buffer(),
                        &platform_version.drive.grove_version,
                    )?
                };
                identity_pq.query.limit = None;

                PathQuery::merge(
                    vec![&nullifier_pq, &identity_pq],
                    &platform_version.drive.grove_version,
                )?
            }
            StateTransition::ShieldFromIdentity(st) => {
                // The identity's post-debit balance; the shielded note is not proven
                // (the client learns it through shielded sync, as after `Shield`).
                Drive::identity_balance_query(&st.identity_id().to_buffer())
            }
        };

        // From version 1 the proof of an owned, fee-paying transition carries
        // the owner's credit balance next to its result, so a wallet learns
        // what the write left it with without a second query. The verifier
        // rebuilds a document batch's merged query and verifies it strictly,
        // and reads the other kinds' result and balance as subsets of the
        // merged proof.
        let path_query =
            if carries_owner_balance && Self::proof_merges_owner_balance_after(state_transition) {
                let owner_id = state_transition.owner_id().ok_or(Error::Proof(
                    ProofError::InvalidTransition(
                        "an owned transition names its owner".to_string(),
                    ),
                ))?;
                let mut path_query = path_query;
                path_query.query.limit = None;
                let owner_balance_query = Drive::identity_balance_query(&owner_id.to_buffer());
                PathQuery::merge(
                    vec![&path_query, &owner_balance_query],
                    &platform_version.drive.grove_version,
                )?
            } else {
                path_query
            };

        Ok(Ok(path_query))
    }

    /// The owned, fee-paying transitions whose version 1 proof gains the owner's
    /// balance by a merge after their own path query is built: document and token
    /// batches, contract creates and updates, identity updates and key limit
    /// updates, and contract moderation.
    pub(crate) fn proof_merges_owner_balance_after(state_transition: &StateTransition) -> bool {
        matches!(
            state_transition,
            StateTransition::Batch(_)
                | StateTransition::DataContractCreate(_)
                | StateTransition::DataContractUpdate(_)
                | StateTransition::IdentityUpdate(_)
                | StateTransition::IdentityKeyLimitsUpdate(_)
                | StateTransition::ContractUserModeration(_)
        )
    }
}
