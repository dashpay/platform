use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::{
    holds_contract_role, judge_contract_action, judge_token_transfer_of_contract,
};
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::{DataContract, Identifier};
use dpp::smart_contract::abi::host::StoragePayer;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
use dpp::state_transition::batch_transition::TokenTransferTransition;
use dpp::tokens::contract_info::v0::TokenContractInfoV0Accessors;
use dpp::validation::ConsensusValidationResult;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use drive::grovedb::Transaction;
use drive::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::record_gas_sponsor_as_storage_owner;
use drive::state_transition_action::StateTransitionAction;
use drive::util::batch::drive_op_batch::TokenOperationType;
use drive::util::batch::{DocumentOperationType, DriveOperation, IdentityOperationType};
use drive::util::object_size_info::DataContractInfo;
use drive_contracts::native::{Denied, Judged, NativeRules, TokenMove};
use drive_contracts::Error as ContractError;

/// The rules every transaction goes by, applied to what a contract does.
pub(super) struct NativeTransactionRules<'a, 'db: 'a, C> {
    pub platform: &'a PlatformRef<'a, C>,
    pub block_info: &'a BlockInfo,
    pub transaction: &'a Transaction<'db>,
    /// Who pays for what the call stores, and is owed its refund, where the contract does not.
    pub payer_id: Identifier,
    pub platform_version: &'a PlatformVersion,
}

impl<C: CoreRPCLike> NativeTransactionRules<'_, '_, C> {
    /// Judges an action for no more processing than `left` and, unless a rule refuses it, does it.
    /// The storage of what it writes belongs to `payer_id`.
    fn perform(
        &self,
        payer_id: Identifier,
        entropy: [u8; 32],
        left: Credits,
        judge: impl FnOnce(
            &mut StateTransitionExecutionContext,
        ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>,
    ) -> Result<Judged<()>, Error> {
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(self.platform_version)?;
        execution_context.set_fee_limit(left);
        let judged = judge(&mut execution_context);
        let mut fee = execution_context.fee_cost(self.platform_version)?;
        let denied = |denied, fee| {
            Ok(Judged {
                result: Err(denied),
                fee,
            })
        };
        let mut judged = match judged {
            Err(Error::Execution(ExecutionError::TooExpensive)) => {
                return denied(Denied::TooExpensive, fee)
            }
            judged => judged?,
        };
        if let Some(error) = judged.errors.pop() {
            return denied(Denied::Refused(Box::new(error)), fee);
        }

        let mut action = judged.into_data()?;
        let deletions = take_consumed_documents(&mut action);
        let mut operations: Vec<DriveOperation> = action
            .into_high_level_drive_operations(&self.block_info.epoch, self.platform_version)?
            .into_iter()
            .filter_map(|operation| operation_of_contract(operation, entropy))
            .collect();
        record_gas_sponsor_as_storage_owner(&mut operations, payer_id);
        fee.checked_add_assign(self.apply(operations)?)?;
        for deletion in deletions {
            if fee.processing_fee > left {
                return denied(Denied::TooExpensive, fee);
            }
            fee.checked_add_assign(self.apply(vec![deletion])?)?;
        }
        Ok(Judged {
            result: Ok(()),
            fee,
        })
    }

    fn apply(&self, operations: Vec<DriveOperation>) -> Result<FeeResult, Error> {
        Ok(self.platform.drive.apply_drive_operations(
            operations,
            true,
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )?)
    }

    fn act(
        &self,
        owner_id: Identifier,
        transition: BatchedTransition,
        storage_payer: StoragePayer,
        entropy: [u8; 32],
        left: Credits,
    ) -> Result<Judged<()>, Error> {
        let payer_id = match storage_payer {
            StoragePayer::Call => self.payer_id,
            StoragePayer::Contract => owner_id,
        };
        self.perform(payer_id, entropy, left, |execution_context| {
            judge_contract_action(
                owner_id,
                transition,
                self.platform,
                self.block_info,
                execution_context,
                Some(self.transaction),
                self.platform_version,
            )
        })
    }

    fn move_tokens(&self, tokens: TokenMove, entropy: [u8; 32]) -> Result<Judged<()>, Error> {
        let (issued_by, fee) = self.platform.drive.fetch_token_contract_info_with_costs(
            tokens.token_id.to_buffer(),
            self.block_info,
            true,
            Some(self.transaction),
            self.platform_version,
        )?;
        let issued_by = issued_by.ok_or(Error::Execution(
            ExecutionError::CorruptedCodeExecution("a contract moves tokens that were issued"),
        ))?;
        let transition = BatchedTransition::Token(TokenTransition::Transfer(
            TokenTransferTransition::V0(TokenTransferTransitionV0 {
                base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                    identity_contract_nonce: 0,
                    token_contract_position: issued_by.token_contract_position(),
                    data_contract_id: issued_by.contract_id(),
                    token_id: tokens.token_id,
                    using_group_info: None,
                }),
                amount: tokens.amount,
                recipient_id: tokens.recipient_id,
                public_note: None,
                shared_encrypted_note: None,
                private_encrypted_note: None,
            }),
        ));
        // It reads no contract but that of the token, whatever the call has left.
        let mut judged =
            self.perform(self.payer_id, entropy, Credits::MAX, |execution_context| {
                judge_token_transfer_of_contract(
                    tokens.sender_id,
                    transition,
                    self.platform,
                    self.block_info,
                    execution_context,
                    Some(self.transaction),
                    self.platform_version,
                )
            })?;
        judged.fee.checked_add_assign(fee)?;
        Ok(judged)
    }
}

impl<C: CoreRPCLike> NativeRules for NativeTransactionRules<'_, '_, C> {
    fn act(
        &self,
        owner_id: Identifier,
        transition: BatchedTransition,
        storage_payer: StoragePayer,
        entropy: [u8; 32],
        left: Credits,
    ) -> Result<Judged<()>, ContractError> {
        self.act(owner_id, transition, storage_payer, entropy, left)
            .map_err(native)
    }

    fn move_tokens(
        &self,
        tokens: TokenMove,
        entropy: [u8; 32],
    ) -> Result<Judged<()>, ContractError> {
        self.move_tokens(tokens, entropy).map_err(native)
    }

    fn holds_role(
        &self,
        contract: &DataContract,
        role: &str,
        identity_id: Identifier,
        left: Credits,
    ) -> Result<Judged<Option<bool>>, ContractError> {
        holds_contract_role(
            contract,
            role,
            identity_id,
            left,
            &self.platform.into(),
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )
        .map_err(native)
    }
}

/// Tells what this node alone may fail at from what comes from the state and the action, which is
/// the same on every node. Only the latter can become the result of a scheduled call, so a new kind
/// of error has to be put on one side here.
fn native(error: Error) -> ContractError {
    use ExecutionError::*;
    match error {
        Error::Drive(error) | Error::Execution(UpdateValidatorProposedAppVersionError(error)) => {
            ContractError::Drive(error)
        }
        Error::Protocol(error) => error.into(),
        Error::Execution(
            error @ (MissingRequiredKey(_)
            | StateNotInitialized(_)
            | Overflow(_)
            | Conversion(_)
            | CorruptedCodeExecution(_)
            | CorruptedCodeVersionMismatch(_)
            | UnknownVersionMismatch { .. }
            | VersionNotActive { .. }
            | DriveIncoherence(_)
            | ProtocolUpgradeIncoherence(_)
            | DriveMissingData(_)
            | CorruptedCreditsNotBalanced(_)
            | CorruptedTokensNotBalanced(_)
            | CorruptedDriveResponse(_)
            | DataTriggerExecutionError(_)
            | BlockContractWorkExhausted
            | TooExpensive),
        ) => ContractError::Corrupted(error.to_string()),
        error @ Error::Execution(
            CorruptedCachedState(_)
            | InitializationForkNotActive(_)
            | InitializationHeightIsNotLocked { .. }
            | InitializationGenesisTimeInFuture { .. }
            | InitializationError(_)
            | NotInTransaction(_)
            | DashCoreConsensusEncodeError(_)
            | DashCoreBadResponseError(_)
            | BlsErrorFromDashCoreResponse(_)
            | BlsErrorGeneral(_)
            | IOError(_)
            | CheckTxProofVerificationBusy
            | CheckTxIdentityNonceCooldown { .. }
            | CandidateStateUnrecoverable
            | InvalidConsensusActivationParams(_),
        ) => ContractError::Native(Box::new(error)),
        Error::SmartContracts(error) => error,
        error @ (Error::Abci(_)
        | Error::CoreRpc(_)
        | Error::BLSError(_)
        | Error::Serialization(_)
        | Error::Configuration(_)
        | Error::Logging(_)
        | Error::Metrics(_)) => ContractError::Native(Box::new(error)),
    }
}

/// Takes the documents an action consumes out of it, and returns their deletions. One may consume
/// hundreds, each with hundreds of index entries, and Drive tells what a deletion costs only once it
/// is done: apart, no more than one of them is done that the call cannot pay for.
fn take_consumed_documents(action: &mut StateTransitionAction) -> Vec<DriveOperation<'static>> {
    let StateTransitionAction::BatchAction(batch) = action else {
        return vec![];
    };
    let mut deletions = vec![];
    for transition in batch.transitions_mut() {
        if let BatchedTransitionAction::DocumentAction(DocumentTransitionAction::CreateAction(
            create,
        )) = transition
        {
            let contract = create.base().data_contract_fetch_info();
            deletions.extend(create.take_consumed_documents().into_iter().map(
                |consumed_document| {
                    DriveOperation::DocumentOperation(
                        DocumentOperationType::ForceDeleteReadDocument {
                            consumed_document,
                            contract_info: DataContractInfo::DataContractFetchInfo(
                                contract.clone(),
                            ),
                        },
                    )
                },
            ));
        }
    }
    deletions
}

/// What becomes of an operation of a batch when a contract does it. There is no nonce to use, so
/// the record of what the contract did to a document or a token takes its id from the entropy of
/// the action.
fn operation_of_contract(operation: DriveOperation, entropy: [u8; 32]) -> Option<DriveOperation> {
    match operation {
        DriveOperation::IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
            ..
        }) => None,
        DriveOperation::TokenOperation(TokenOperationType::TokenHistory {
            token_id,
            owner_id,
            nonce: _,
            event,
        }) => Some(DriveOperation::TokenOperation(
            TokenOperationType::TokenHistoryOfContract {
                token_id,
                owner_id,
                entropy,
                event,
            },
        )),
        DriveOperation::DocumentOperation(DocumentOperationType::DocumentHistory {
            source_data_contract_id,
            source_document_type_name,
            source_document_id,
            owner_id,
            nonce: _,
            event,
        }) => Some(DriveOperation::DocumentOperation(
            DocumentOperationType::DocumentHistoryOfContract {
                source_data_contract_id,
                source_document_type_name,
                source_document_id,
                owner_id,
                entropy,
                event,
            },
        )),
        operation => Some(operation),
    }
}
