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

/// A document a block created, whose pending `sys.random` properties the block's random seed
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

/// What [`Drive::draw_random_document_properties`] did.
#[derive(Debug, Default)]
pub struct RandomDocumentDraws {
    /// How many documents had properties drawn.
    pub drawn: u32,
    /// The documents whose drawn values could not be written, each with the error, in the order
    /// of the requests. State holds them as they were, without the values.
    pub undrawn: Vec<(RandomDocumentRequest, Error)>,
}

impl Drive {
    /// Writes the pending `sys.random` properties of the documents `requests` names
    /// (`DocumentTypeBasicMethods::pending_random_properties`), each with a value drawn from
    /// `seed`, the random seed of the block that created them. A document lacks such a
    /// property until this draw, which rewrites the document in place: its primary storage, the
    /// entries the value adds to the indexes, and a refresh of those it is in already. A
    /// document deleted since its creation is skipped.
    /// Nobody pays: the document's creation prepaid the draw
    /// ([`Self::prepay_random_document_draw`]).
    ///
    /// Every block carries the draw the last one asked for, so nobody could refuse a write that
    /// failed here. Each document is written on its own: when its values cannot be encoded, or
    /// GroveDB refuses its batch, everything the write did is undone, the document stays without
    /// them, and the draw goes on with the next one. Those errors follow from the state and the
    /// request alone, so every node leaves out the same documents. Any other error ends the
    /// draw, among them all that depend on the node: its storage, its version, its
    /// configuration.
    ///
    /// The contracts are read without entering the block cache, so a draw at the protocol
    /// version of the last block leaves no definition parsed under it for a block at the next.
    ///
    /// # Parameters
    /// - `seed`: the random seed of the block that created the documents.
    /// - `requests`: the documents the block created, in the order the block created them.
    /// - `block_info`: the block that created them, whose epoch the draw writes in.
    /// - `transaction`: the transaction to draw in. Without one a write cannot be undone, so its
    ///   error ends the draw.
    /// - `platform_version`: selects the method version, that of the block that created them;
    ///   `None` before protocol version 17, the first whose Drive draws a `sys.random`
    ///   property.
    ///
    /// # Returns
    /// How many documents had properties drawn, and those left without them.
    pub fn draw_random_document_properties(
        &self,
        seed: &[u8],
        requests: &[RandomDocumentRequest],
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<RandomDocumentDraws, Error> {
        match platform_version
            .drive
            .methods
            .document
            .draw_random_document_properties
        {
            Some(0) => self.draw_random_document_properties_v0(
                seed,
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
    /// * the entries the document takes in each index holding such a property. The draw adds
    ///   them, since the index skips a document without the value, and the branch they go into
    ///   may not exist yet: its elements carry the document's storage flags, so its owner is refunded for them on delete. They are priced at what
    ///   Drive's fee estimation gives for inserting them without reading state: the average
    ///   layer information it prices a dry run with, as if the branches had to be created (the
    ///   average case, whatever the draw finds);
    /// * the draw's work (`DocumentTypeBasicMethods::random_draw_work`), at the schedule's
    ///   `draw_processing_per_work`.
    ///
    /// The price of the seed is not part of it: the batch pays that as a fixed fee, and only when
    /// it executes (`BatchTransitionAction::random_documents_created`).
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

    /// What a change of a document that still waits for its draw pays in advance for the bytes
    /// the draw then writes beyond those its creation prepaid
    /// ([`Self::prepay_random_document_draw`]): the entries the draw adds hold the document's
    /// other values too, and a change may make those longer. The draw's work and the seed stay
    /// as the creation paid them.
    ///
    /// # Parameters
    /// - `stored`: the document before the change; `None` in a dry run, which prices all the draw
    ///   writes.
    /// - `changed`: the document the change writes.
    /// - `owner_id`: its owner, whose storage flags the entries carry.
    /// - `contract`: the contract defining its type.
    /// - `document_type`: its type.
    /// - `block_info`: the block, whose epoch prices the entries.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version, the draw's.
    ///
    /// # Returns
    /// The fee; zero for a document that waits for no value and before protocol version 17,
    /// where no type declares a `sys.random` property.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepay_random_document_draw_change(
        &self,
        stored: Option<&Document>,
        changed: &Document,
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
            None => Ok(FeeResult::default()),
            Some(0) => self.prepay_random_document_draw_change_v0(
                stored,
                changed,
                owner_id,
                contract,
                document_type,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prepay_random_document_draw_change".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
