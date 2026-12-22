mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// What one run of [`Drive::remove_expired_documents`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemovedExpiredDocuments {
    /// Expired documents deleted
    pub deleted_documents: u16,
    /// Entries removed without a document to delete: the document belongs to a wiped contract,
    /// or it was gone or no longer matched its entry, which is never expected and logged.
    pub orphaned_entries: u16,
}

impl Drive {
    /// Deletes up to `limit` documents whose time to live has passed at the block's time,
    /// oldest first, stopping before one that would take the block's removals past
    /// `weight_budget` (each weighs 1 plus the weighted index levels of its type; the first
    /// always runs). Nobody pays: the documents prepaid their deletion when they were
    /// created. Every removal goes into one batch in `transaction`, each built against those
    /// queued before it; the entries of the deleted documents go with them, and the tree of
    /// an expiry time with its last entry.
    ///
    /// # Parameters
    /// - `block_info`: the block the cleanup runs at the end of.
    /// - `limit`: the most documents to delete (`max_document_expirations_per_block`).
    /// - `weight_budget`: the most weight to remove
    ///   (`max_document_expiration_weight_per_block`).
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version.
    ///
    /// # Returns
    /// What was deleted.
    pub fn remove_expired_documents(
        &self,
        block_info: &BlockInfo,
        limit: u16,
        weight_budget: u32,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<RemovedExpiredDocuments, Error> {
        match platform_version
            .drive
            .methods
            .document
            .expiration
            .remove_expired_documents
        {
            0 => self.remove_expired_documents_v0(
                block_info,
                limit,
                weight_budget,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "remove_expired_documents".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
