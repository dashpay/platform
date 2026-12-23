mod transformer;

use crate::drive::contract::DataContractFetchInfo;
use crate::state_transition_action::shielded::ShieldedActionNote;
use dpp::fee::Credits;
use std::sync::Arc;

/// One store a private document create appends to, with what the transform read of it.
#[derive(Debug, Clone)]
pub struct PrivateDocumentEntriesActionTarget {
    /// The contract that defines the private document type
    pub data_contract: Arc<DataContractFetchInfo>,
    /// The private document type the entries are appended to
    pub document_type_name: String,
    /// The bucket of the type whose store takes the entries
    pub bucket: u16,
    /// The entries, in the order they are appended, each the type's `entrySize`
    pub entries: Vec<Vec<u8>>,
    /// The chunk power the bucket's store committed, read at transform time
    pub store_chunk_power: u8,
}

/// Entries appended to the stores of private document types, paid from the credit shielded
/// pool, version 0.
///
/// A transition of version 0 gives one target, its type's bucket 0. A transition of version 1
/// gives the targets it names, in its order.
#[derive(Debug, Clone)]
pub struct PrivateDocumentCreateFromShieldedPoolTransitionActionV0 {
    /// The stores appended to, in the transition's order
    pub targets: Vec<PrivateDocumentEntriesActionTarget>,
    /// Notes built 1:1 from the on-wire Orchard actions
    pub notes: Vec<ShieldedActionNote>,
    /// The anchor the spend was proven against
    pub anchor: [u8; 32],
    /// The fee, the bundle's whole value balance, routed to the fee pools
    pub fee_amount: Credits,
    /// Pool total balance read at transform time
    pub current_total_balance: Credits,
}
