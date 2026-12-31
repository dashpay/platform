use crate::shielded::SerializedAction;
use platform_value::{BinaryData, Identifier};

/// One store a `PrivateDocumentCreateFromShieldedPoolTransition` appends to, with its entries,
/// read the same way from every version of the transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrivateDocumentEntriesTargetRef<'a> {
    /// The contract that defines the private document type.
    pub data_contract_id: Identifier,
    /// The private document type the entries are appended to.
    pub document_type_name: &'a str,
    /// The bucket of the type the entries are appended to.
    pub bucket: u16,
    /// The entries, in the order they are appended.
    pub entries: &'a [BinaryData],
}

/// Accessors for the fields of a `PrivateDocumentCreateFromShieldedPoolTransition`.
///
/// The transition has no accessor for "its" contract, type, bucket or entries: from version 1
/// it may append to several stores, so a caller goes through [`Self::targets`] and says what
/// it does with each.
pub trait PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0 {
    /// The stores the transition appends to, each with its entries, in the order they are
    /// appended: the targets version 1 names, and for version 0 its one contract and type at
    /// bucket 0, as a type without buckets has only bucket 0.
    fn targets(&self) -> Vec<PrivateDocumentEntriesTargetRef<'_>>;

    /// How many entries the transition appends, over all its targets.
    fn entry_count(&self) -> usize {
        self.targets()
            .iter()
            .map(|target| target.entries.len())
            .sum()
    }

    /// Get the serialized Orchard actions (spend/output pairs).
    fn actions(&self) -> &[SerializedAction];
    /// Replace the serialized Orchard actions.
    fn set_actions(&mut self, actions: Vec<SerializedAction>);

    /// Credits leaving the credit pool: the bundle's value balance, which is the fee.
    fn value_balance(&self) -> u64;
    /// Set the value balance.
    fn set_value_balance(&mut self, value_balance: u64);

    /// Get the Orchard anchor (Sinsemilla root of the note commitment tree).
    fn anchor(&self) -> [u8; 32];
    /// Set the Orchard anchor.
    fn set_anchor(&mut self, anchor: [u8; 32]);

    /// Get the Halo2 proof bytes.
    fn proof(&self) -> &[u8];
    /// Set the Halo2 proof bytes.
    fn set_proof(&mut self, proof: Vec<u8>);

    /// Get the RedPallas binding signature.
    fn binding_signature(&self) -> [u8; 64];
    /// Set the RedPallas binding signature.
    fn set_binding_signature(&mut self, binding_signature: [u8; 64]);

    /// Extract nullifier bytes from each action.
    fn nullifiers<N: From<[u8; 32]>>(&self) -> Vec<N> {
        self.actions()
            .iter()
            .map(|a| N::from(a.nullifier))
            .collect()
    }
}
