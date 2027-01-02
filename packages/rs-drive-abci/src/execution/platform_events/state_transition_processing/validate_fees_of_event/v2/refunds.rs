use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentTypeRef, PropertyReference,
};
use dpp::data_contract::errors::DataContractError;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::contract::moderation::types::ContractTeamActionWrite;
use drive::drive::document::expiration::pricing::document_type_weighted_index_levels;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::util::batch::drive_op_batch::{
    ContractModerationOperationType, DocumentOperationType, GroupOperationType,
    SmartContractOperationType, TokenOperationType,
};
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::DriveOperation;

/// A primary entry plus, per property of every index path, its name and value trees,
/// the references tree and the reference itself. Shared paths and owners only lower
/// the number of distinct recipients. Count each window and indexed array element.
fn document_recipients(document_type: DocumentTypeRef) -> u64 {
    document_type_weighted_index_levels(document_type)
        .saturating_mul(4)
        .saturating_add(1)
}

/// Check tx can see a create before its lookups have supplied the documents to delete.
/// Reserve each possible consume, including every element of a reference array.
fn consumed_recipients(
    contract: &DataContract,
    document_type: DocumentTypeRef,
) -> Result<u64, DataContractError> {
    let mut recipients = 0u64;
    for (_, reference) in document_type.reference_declarations() {
        let Some(target) = reference.target() else {
            continue;
        };
        let values = match reference {
            PropertyReference::Elements { max_items, .. } => u64::from(max_items),
            _ => 1,
        };
        for leaf in target.leaves() {
            let DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                document_type_name,
                lookup,
                ..
            } = leaf
            else {
                continue;
            };
            if !lookup.consume {
                continue;
            }
            let consumed = contract.document_type_for_name(document_type_name)?;
            recipients =
                recipients.saturating_add(values.saturating_mul(document_recipients(consumed)));
        }
    }
    Ok(recipients)
}

/// Check tx and block admission price the same upper bound before the fee increase.
/// Only execution knows which storage flags actually receive a refund.
pub(in crate::execution::platform_events::state_transition_processing) fn refund_read_reservation(
    drive: &Drive,
    operations: &[DriveOperation],
    block_info: &BlockInfo,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Credits, Error> {
    let forfeits_documents = operations
        .iter()
        .any(DriveOperation::forfeits_storage_refunds);
    let mut reads = 0u64;
    for operation in operations {
        let bound = match operation {
            DriveOperation::DocumentOperation(_) if forfeits_documents => 0,
            DriveOperation::DocumentOperation(DocumentOperationType::EraseDocument { .. }) => {
                // The chunk's revisions, the lifecycle record and the history subtree.
                u64::from(
                    platform_version
                        .system_limits
                        .max_document_revisions_erased_per_transition
                        .unwrap_or_default(),
                )
                .saturating_add(2)
            }
            DriveOperation::DocumentOperation(document) => {
                let mut bound = 0u64;
                document.for_each_document_type(
                    drive,
                    block_info,
                    transaction,
                    |contract, ty, insert| {
                        let count =
                            match document {
                                DocumentOperationType::AddDocument {
                                    override_document: false,
                                    ..
                                } => consumed_recipients(contract, ty)?,
                                // Moving the poll end removes the join-window entry and
                                // may also empty its time tree.
                                DocumentOperationType::AddContestedDocument { .. } => {
                                    consumed_recipients(contract, ty)?.saturating_add(2)
                                }
                                // The visitor also counts the actual deletes in a combined write.
                                DocumentOperationType::AddDocumentAndDeleteConsumed { .. }
                                | DocumentOperationType::AddDocumentAndDeleteReadConsumed {
                                    ..
                                } if insert => 0,
                                _ => document_recipients(ty),
                            };
                        bound = bound.saturating_add(count);
                        Ok(())
                    },
                    platform_version,
                )?;
                bound
            }
            DriveOperation::ContractModerationOperation(
                ContractModerationOperationType::AddDocumentRemoval {
                    replaced_record_size: None,
                    ..
                }
                | ContractModerationOperationType::ForfeitStorageRefunds
                | ContractModerationOperationType::RemoveActionCounts { .. }
                | ContractModerationOperationType::SetActionCount { .. },
            ) => 0,
            DriveOperation::ContractModerationOperation(
                ContractModerationOperationType::AddTeamActionSignature { write, .. },
            ) => match write {
                ContractTeamActionWrite::Propose { .. } => 0,
                ContractTeamActionWrite::Approve { dropped_signers } => {
                    dropped_signers.len() as u64
                }
                ContractTeamActionWrite::Close {
                    earlier_signers,
                    dropped_signers,
                    ..
                } => 1u64
                    .saturating_add(earlier_signers.len() as u64)
                    .saturating_add(dropped_signers.len() as u64),
            },
            // Only closing an existing action moves the proposer's record and approvals.
            // Check tx assumes an approval closes the action when it lacks the votes.
            DriveOperation::GroupOperation(GroupOperationType::AddGroupAction {
                initialize_with_insert_action_info: None,
                closes_group_action: true,
                ..
            }) => 1u64.saturating_add(u64::from(
                platform_version.system_limits.max_group_member_count,
            )),
            DriveOperation::GroveDBOpBatch(batch) => batch.len() as u64,
            // A single record or schedule with one storage holder.
            DriveOperation::DataContractOperation(_)
            | DriveOperation::ContractModerationOperation(_)
            | DriveOperation::TokenOperation(
                TokenOperationType::TokenMarkPreProgrammedReleaseAsDistributed { .. }
                | TokenOperationType::TokenMarkPerpetualReleaseAsDistributed { .. },
            )
            | DriveOperation::GroveDBOperation(_) => 1,
            // The record of a scheduled call or a receipt names who paid for it, and nothing else
            // about contracts does.
            DriveOperation::SmartContractOperation(
                SmartContractOperationType::SetJob {
                    previous_due_at_ms: Some(_),
                    ..
                }
                | SmartContractOperationType::RemoveJob { .. }
                | SmartContractOperationType::RemoveReceipt { .. },
            ) => 1,
            // Other writes insert new entries, keep a fixed size, or carry no owner flags.
            DriveOperation::TokenOperation(_)
            | DriveOperation::GroupOperation(_)
            | DriveOperation::WithdrawalOperation(_)
            | DriveOperation::IdentityOperation(_)
            | DriveOperation::PrefundedSpecializedBalanceOperation(_)
            | DriveOperation::SystemOperation(_)
            | DriveOperation::ContractGroupOperation(_)
            | DriveOperation::ContractFeePotOperation(_)
            | DriveOperation::AddressFundsOperation(_)
            | DriveOperation::ShieldedPoolOperation(_)
            | DriveOperation::PrivateDocumentOperation(_)
            | DriveOperation::SmartContractOperation(_)
            | DriveOperation::VotePollOperation(_)
            | DriveOperation::FinalizeOperation(_) => 0,
        };
        reads = reads.saturating_add(bound);
    }
    reads
        .checked_mul(
            platform_version
                .fee_version
                .processing
                .fetch_identity_balance_processing_cost,
        )
        .ok_or_else(|| ProtocolError::Overflow("storage refund read reservation").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::tests::json_document::json_document_to_contract;

    #[test]
    fn should_require_the_consumed_document_type_for_the_refund_reservation() {
        let mut contract = json_document_to_contract(
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-commit-reveal.json",
            false,
            PlatformVersion::latest(),
        ).unwrap();
        let domain = contract.document_type_for_name("domain").unwrap();
        assert!(consumed_recipients(&contract, domain).unwrap() > 0);
        contract.document_types_mut().remove("preorder").unwrap();
        let domain = contract.document_type_for_name("domain").unwrap();
        assert!(consumed_recipients(&contract, domain).is_err());
    }
}
