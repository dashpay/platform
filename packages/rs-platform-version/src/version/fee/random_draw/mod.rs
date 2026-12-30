use bincode::{Decode, Encode};

pub mod v1;

/// What a create pays for the random draw of its document (protocol version 17), beside the
/// storage the draw takes.
///
/// The block after the create draws the values, which nobody pays for then, and it cannot start
/// before the quorum has made the seed they are drawn from. So the create pays in advance for
/// both: for the draw with the insert of its document, and for the seed with a fixed fee of its
/// batch, which a batch that is refused does not pay, since no block waits for a seed then.
///
/// Every earlier schedule carries the same group; it is unread there because no document type
/// draws a value before protocol version 17.
#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeRandomDrawVersion {
    /// The credits each unit of draw work costs (`DocumentTypeBasicMethods::random_draw_work`):
    /// a share of the processing that writes the document again with its values, adds it to the
    /// indexes holding them, refreshes its entries in the others and reads the documents its
    /// indexes take values from.
    pub draw_processing_per_work: u64,
    /// The flat credits each create of a drawing type pays for the seed. One create makes the
    /// quorum sign it and the next block wait for it, so every create pays the whole price, with
    /// no discount for a later one in the same block.
    pub seed_price: u64,
}
