mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use bincode::{Decode, Encode};
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// A document a block created, whose pending `sys.random` properties the block's random beacon
/// fills in.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct RandomDocumentRequest {
    /// The contract defining the document's type.
    pub contract_id: Identifier,
    /// The document's type.
    pub document_type_name: String,
    /// The document.
    pub document_id: Identifier,
}

impl Drive {
    /// Writes the pending `sys.random` properties of the documents `requests` names
    /// (`DocumentTypeBasicMethods::pending_random_properties`), each with a value drawn from
    /// `beacon`, the random beacon of the block that created them. A document lacks such a
    /// property until this draw, which rewrites the document in place: its primary storage, and
    /// each index entry the value moves. A document deleted since its creation is skipped.
    /// Nobody pays: the document's creation prepaid the draw
    /// ([`Self::prepay_random_document_draw`]).
    ///
    /// The contracts are read without entering the block cache, so a draw at the protocol
    /// version of the last block leaves no definition parsed under it for a block at the next.
    ///
    /// # Parameters
    /// - `beacon`: the random beacon of the block that created the documents.
    /// - `requests`: the documents the block created, in the order the block created them.
    /// - `block_info`: the block that created them, whose epoch the draw writes in.
    /// - `transaction`: the transaction to draw in.
    /// - `platform_version`: selects the method version, that of the block that created them;
    ///   `None` before protocol version 17, the first whose Drive draws a `sys.random`
    ///   property.
    ///
    /// # Returns
    /// How many documents had properties drawn.
    pub fn draw_random_document_properties(
        &self,
        beacon: &[u8],
        requests: &[RandomDocumentRequest],
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<u32, Error> {
        match platform_version
            .drive
            .methods
            .document
            .draw_random_document_properties
        {
            Some(0) => self.draw_random_document_properties_v0(
                beacon,
                requests,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "draw_random_document_properties".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "draw_random_document_properties".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// What a create of `document`, of `document_type` in `contract`, written by `owner_id`,
    /// pays in advance for the draw of its pending `sys.random` properties
    /// ([`Self::draw_random_document_properties`]), which nobody pays for then:
    ///
    /// * the bytes the drawn values add to the stored document;
    /// * the entries the document takes in each index holding such a property. The draw moves
    ///   them to the drawn value, or creates them where the index skips a document without it,
    ///   and the branch they move into may not exist yet: its elements carry the document's
    ///   storage flags, so its owner is refunded for them on delete. They are priced at what
    ///   Drive's fee estimation gives for inserting them without reading state: the average
    ///   layer information it prices a dry run with, as if the branches had to be created (the
    ///   average case, whatever the draw finds);
    /// * the draw's work (`DocumentTypeBasicMethods::random_draw_work`) and the seed, at the
    ///   schedule's `random_draw` fees.
    ///
    /// Selected by the draw's method version, whose cost model it is part of.
    ///
    /// # Parameters
    /// - `document`: the document the create writes, without the values.
    /// - `owner_id`: its owner, whose storage flags the entries carry.
    /// - `contract`: the contract defining its type.
    /// - `document_type`: its type.
    /// - `block_info`: the block, whose epoch prices the entries.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 17, the
    ///   first whose Drive draws a `sys.random` property.
    ///
    /// # Returns
    /// The fee; zero for a document that waits for no value.
    #[allow(clippy::too_many_arguments)]
    pub fn prepay_random_document_draw(
        &self,
        document: &Document,
        owner_id: Identifier,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive
            .methods
            .document
            .draw_random_document_properties
        {
            Some(0) => self.prepay_random_document_draw_v0(
                document,
                owner_id,
                contract,
                document_type,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prepay_random_document_draw".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prepay_random_document_draw".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
