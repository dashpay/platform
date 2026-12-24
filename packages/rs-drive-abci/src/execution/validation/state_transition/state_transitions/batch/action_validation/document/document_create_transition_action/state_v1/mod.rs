use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::InvalidDocumentTypeError;
use dpp::consensus::ConsensusError;
use dpp::consensus::state::document::document_already_present_error::DocumentAlreadyPresentError;
use dpp::consensus::state::document::document_contest_currently_locked_error::DocumentContestCurrentlyLockedError;
use dpp::consensus::state::document::document_contest_document_with_same_id_already_present_error::DocumentContestDocumentWithSameIdAlreadyPresentError;
use dpp::consensus::state::document::document_contest_identity_already_contestant::DocumentContestIdentityAlreadyContestantError;
use dpp::consensus::state::document::document_contest_not_joinable_error::DocumentContestNotJoinableError;
use dpp::consensus::state::state_error::StateError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentFromCreateTransitionAction;
use dpp::prelude::{ConsensusValidationResult, Identifier};
use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::{DocumentCreateTransitionAction, DocumentCreateTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;
use dpp::voting::vote_info_storage::contested_document_vote_poll_stored_info::{ContestedDocumentVotePollStatus, ContestedDocumentVotePollStoredInfoV0Getters};
use drive::drive::document::ContestWindows;
use drive::error::drive::DriveError;
use drive::query::TransactionArg;
use crate::error::Error;
use crate::execution::validation::state_transition::state_transitions::batch::action_validation::document::uniqueness::validate_uniqueness_with_fee;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0};
use crate::execution::validation::state_transition::batch::action_validation::document::document_base_transaction_action::DocumentBaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::state::v0::fetch_contender::fetch_contender;
use crate::execution::validation::state_transition::batch::state::v0::fetch_documents::{fetch_document_with_id, has_contested_document_with_document_id};
use crate::platform_types::platform::PlatformStateRef;

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentCreateTransitionActionStateValidationV1 {
    fn validate_state_v1(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}
impl DocumentCreateTransitionActionStateValidationV1 for DocumentCreateTransitionAction {
    fn validate_state_v1(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let validation_result = self.base().validate_state(
            platform,
            owner_id,
            block_info,
            "create",
            execution_context,
            transaction,
            platform_version,
        )?;
        if !validation_result.is_valid() {
            return Ok(validation_result);
        }

        let contract_fetch_info = self.base().data_contract_fetch_info();

        let contract = &contract_fetch_info.contract;

        let document_type_name = self.base().document_type_name();

        let Some(document_type) = contract.document_type_optional_for_name(document_type_name)
        else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidDocumentTypeError::new(document_type_name.clone(), contract.id()).into(),
            ));
        };

        // indexOnly document types have no primary-storage tree to probe by
        // id, and the unique-index engine does not apply (their indexes are
        // non-unique by declaration; uniqueness is structural). Instead,
        // probe every index's entry computed from the action's values and
        // owner: the create writes all of them atomically, so ANY existing
        // entry is a duplicate — which is also what makes a shorter or
        // owner-less index act as a uniqueness constraint over its value
        // projection. `index_only()` can only be true on a PV14+ contract,
        // so this branch is unreachable for every historical transition.
        if document_type.index_only() {
            let document = dpp::document::Document::try_from_create_transition_action(
                self,
                owner_id,
                platform_version,
            )?;

            let mut probe_operations = vec![];
            let mut duplicate_index = None;
            // An index whose entries outlive a delete may hold an entry an
            // earlier document with the same values left: the create keeps
            // it rather than colliding, so it is not probed. The rest of the
            // create's entries still decide whether it is a duplicate. A
            // summableOffCountIndex index keeps no entries (it yields no paths),
            // so it decides nothing. Nor is an index of a typed array (protocol
            // version 14) probed: registration puts the whole key of another
            // probed index, one keeping each document once, inside its key
            // without the array, so a create colliding on one of its element
            // entries collides on that index's entry, and the reads per element
            // would never be the first to find it.
            for index in document_type
                .indexes()
                .values()
                .filter(|index| !index.outlives_delete && index.indexed_array.is_none())
            {
                let entry_exists = platform
                    .drive
                    .has_index_only_document_entry(
                        contract.id(),
                        document_type,
                        index,
                        &document,
                        transaction,
                        &mut probe_operations,
                        platform_version,
                    )
                    .map_err(Error::Drive)?;
                if entry_exists {
                    duplicate_index = Some(index);
                    break;
                }
            }

            // Every probe is a stateful grove read validators actually
            // perform — bill them all, on the duplicate path included.
            let fee_result = platform
                .drive
                .calculate_fee(
                    None,
                    Some(probe_operations),
                    &block_info.epoch,
                    platform_version,
                )
                .map_err(Error::Drive)?;
            execution_context
                .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

            if let Some(index) = duplicate_index {
                return Ok(ConsensusValidationResult::new_with_error(
                    ConsensusError::StateError(StateError::DuplicateUniqueIndexError(
                        dpp::consensus::state::document::duplicate_unique_index_error::DuplicateUniqueIndexError::new(
                            self.base().id(),
                            index
                                .properties
                                .iter()
                                .map(|property| property.name.clone())
                                .chain(index.terminal_components().iter().cloned())
                                .collect(),
                        ),
                    )),
                ));
            }

            return Ok(SimpleConsensusValidationResult::new());
        }

        // TODO: Use multi get https://github.com/facebook/rocksdb/wiki/MultiGet-Performance
        // We should check to see if a document already exists in the state
        // `fetch_document_with_id` bills the query cost internally via
        // execution_context on transform_into_action: 1+.
        let already_existing_document = fetch_document_with_id(
            platform.drive,
            contract,
            document_type,
            self.base().id(),
            &block_info.epoch,
            execution_context,
            transaction,
            platform_version,
        )?;

        if already_existing_document.is_some() {
            return Ok(ConsensusValidationResult::new_with_error(
                ConsensusError::StateError(StateError::DocumentAlreadyPresentError(
                    DocumentAlreadyPresentError::new(self.base().id()),
                )),
            ));
        }

        // we also need to validate that the new document wouldn't conflict with any other document
        // this means for example having overlapping unique indexes

        if document_type.indexes().values().any(|index| index.unique) {
            let validation_result = validate_uniqueness_with_fee(
                platform.drive,
                block_info,
                execution_context,
                |operations| {
                    platform
                        .drive
                        .validate_document_create_transition_action_uniqueness(
                            contract,
                            document_type,
                            self,
                            owner_id,
                            transaction,
                            operations,
                            platform_version,
                        )
                },
                platform_version,
            )?;

            if !validation_result.is_valid() {
                return Ok(validation_result);
            }
        }

        if let Some((contested_document_resource_vote_poll, _)) = self.prefunded_voting_balance() {
            // -->> Introduced in V1 <<--
            // We should check to see if a contested document already exists in the state with the same id
            // This could happen if we used the same entropy for multiple different contests
            let (contested_document_already_exists, fee_result) =
                has_contested_document_with_document_id(
                    platform.drive,
                    contested_document_resource_vote_poll.contract.as_ref(),
                    contested_document_resource_vote_poll.document_type()?,
                    self.base().id(),
                    Some(&block_info.epoch),
                    transaction,
                    platform_version,
                )?;

            execution_context
                .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

            if contested_document_already_exists {
                return Ok(ConsensusValidationResult::new_with_error(
                    ConsensusError::StateError(
                        StateError::DocumentContestDocumentWithSameIdAlreadyPresentError(
                            DocumentContestDocumentWithSameIdAlreadyPresentError::new(
                                self.base().id(),
                            ),
                        ),
                    ),
                ));
            }

            // -->> End Introduced in V1 <<--

            if let Some(stored_info) = self.current_store_contest_info() {
                // We have previous stored info
                match stored_info.vote_poll_status() {
                    ContestedDocumentVotePollStatus::NotStarted => {
                        Ok(SimpleConsensusValidationResult::new())
                    }
                    ContestedDocumentVotePollStatus::Awarded(_) => {
                        // This is weird as it should have already been found when querying the document, however it is possible
                        // That it was destroyed
                        Ok(SimpleConsensusValidationResult::new_with_error(
                            ConsensusError::StateError(StateError::DocumentAlreadyPresentError(
                                DocumentAlreadyPresentError::new(self.base().id()),
                            )),
                        ))
                    }
                    ContestedDocumentVotePollStatus::Locked => {
                        Ok(SimpleConsensusValidationResult::new_with_error(
                            ConsensusError::StateError(StateError::DocumentContestCurrentlyLockedError(
                                DocumentContestCurrentlyLockedError::new(
                                    contested_document_resource_vote_poll.into(),
                                    stored_info.clone(),
                                    platform_version.fee_version.vote_resolution_fund_fees.contested_document_vote_resolution_unlock_fund_required_amount,
                                ))),
                        ))
                    }
                    ContestedDocumentVotePollStatus::Started(start_block) => {
                        // We need to make sure that if there is a contest, it is in its first week
                        // The week might be more or less, as it's a versioned parameter
                        let time_ms_since_start = block_info.time_ms.checked_sub(start_block.time_ms).ok_or(Error::Drive(drive::error::Error::Drive(DriveError::CorruptedDriveState(format!("it makes no sense that the start block time {} is before our current block time {}", start_block.time_ms, block_info.time_ms)))))?;
                        // A moderation election (protocol version 14) is joinable for the join
                        // window its target contract declares. Before 14 the method's version is
                        // `None`: it reads nothing, bills nothing and answers `None`, so every
                        // protocol version that selects this module directly keeps the generic
                        // window below
                        let (charter_election_fee, charter_election_windows) = platform
                            .drive
                            .fetch_charter_election_windows(
                                contested_document_resource_vote_poll,
                                &block_info.epoch,
                                transaction,
                                platform_version,
                            )
                            .map_err(Error::Drive)?;
                        // The target is read, and billed, exactly for a moderation election
                        let is_charter_election = charter_election_fee.is_some();
                        if let Some(fee_result) = charter_election_fee {
                            execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee_result));
                        }
                        let join_time_allowed = match charter_election_windows {
                            Some(windows) => windows.join_window_ms,
                            // A moderation election whose target is missing or declares no
                            // elected moderation has no join window to refuse it by: the
                            // reference validation that follows at 14 refuses it with the
                            // error that names why
                            None if is_charter_election => u64::MAX,
                            None => ContestWindows::generic(platform.config.network, platform_version).join_window_ms,
                        };
                        if time_ms_since_start > join_time_allowed {
                            return Ok(SimpleConsensusValidationResult::new_with_error(ConsensusError::StateError(StateError::DocumentContestNotJoinableError(
                                DocumentContestNotJoinableError::new(
                                    contested_document_resource_vote_poll.into(),
                                    stored_info.clone(),
                                    start_block.time_ms,
                                    block_info.time_ms,
                                    join_time_allowed,
                                )))))
                        }

                        // In a vote among documents (protocol version 15) each document is a
                        // contender of its own, kept under its id, which the check above
                        // found no contender under: an identity may enter several. No
                        // contract registered before that version declares the resolution,
                        // so every other contest reads its owner's contender as it always did
                        if contested_document_resource_vote_poll
                            .index()
                            .map_err(Error::Drive)?
                            .contested_index
                            .as_ref()
                            .is_some_and(|contested| contested.resolution.contenders_are_documents())
                        {
                            return Ok(SimpleConsensusValidationResult::new());
                        }

                        // we need to also make sure that we are not already a contestant

                        let (maybe_existing_contender, fee_result) = fetch_contender(platform.drive, contested_document_resource_vote_poll, owner_id, block_info, transaction, platform_version)?;

                        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                        if maybe_existing_contender.is_some() {
                            Ok(SimpleConsensusValidationResult::new_with_error(ConsensusError::StateError(StateError::DocumentContestIdentityAlreadyContestantError(DocumentContestIdentityAlreadyContestantError::new(contested_document_resource_vote_poll.into(), owner_id)))))
                        } else {
                            Ok(SimpleConsensusValidationResult::new())
                        }
                    }
                }
            } else {
                Ok(SimpleConsensusValidationResult::new())
            }
        } else {
            Ok(SimpleConsensusValidationResult::new())
        }
    }
}
