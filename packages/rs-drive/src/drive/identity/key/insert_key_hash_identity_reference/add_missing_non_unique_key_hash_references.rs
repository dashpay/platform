use crate::drive::{
    non_unique_key_hashes_sub_tree_path_vec, non_unique_key_hashes_tree_path_vec, Drive,
};
use crate::error::Error;
use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use crate::util::batch::GroveDbOpBatch;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, Purpose};
use dpp::version::PlatformVersion;
use grovedb::{Element, Transaction};
use std::collections::{BTreeMap, BTreeSet};

/// What [`Drive::add_missing_non_unique_key_hash_references`] did with the entries it was given.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AddedKeyHashReferences {
    /// Entries written.
    pub added: usize,
    /// Entries that were there already.
    pub already_listed: usize,
    /// Entries left out because an identity holds the hash as a unique key.
    pub held_as_unique: usize,
}

impl Drive {
    /// Whether a masternode identity is found by the hash of `key` from the moment it gets the
    /// key (protocol version 16): its owner key and its payout keys, which are nowhere else to be
    /// looked up. The voting key, the operator key and the platform node id are in the masternode
    /// list everyone can read.
    ///
    /// Shared by the creation of a masternode identity (`create_key_tree_with_keys` 1) and the
    /// upgrade that lists the identities created before.
    pub fn lists_masternode_key_by_hash(key: &IdentityPublicKey) -> bool {
        matches!(key.purpose(), Purpose::OWNER | Purpose::TRANSFER)
    }

    /// Lists identities under the hashes of keys they hold, in the table of the key hashes that
    /// are not unique, where an entry is missing. `references` names the identities by key hash.
    ///
    /// CONSENSUS-CRITICAL: the first block of protocol version 16 calls this for the masternode
    /// identities created before it. An entry that exists is left as it is, and a hash an
    /// identity holds as a unique key is left out, since a hash is never in both tables. All
    /// entries are written in one batch in the caller's transaction, in the order of the map.
    pub fn add_missing_non_unique_key_hash_references(
        &self,
        references: &BTreeMap<[u8; 20], BTreeSet<[u8; 32]>>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<AddedKeyHashReferences, Error> {
        let drive_version = &platform_version.drive;
        let mut outcome = AddedKeyHashReferences::default();
        let mut batch = GroveDbOpBatch::new();
        for (public_key_hash, identity_ids) in references {
            if self.has_unique_public_key_hash(
                *public_key_hash,
                Some(transaction),
                drive_version,
            )? {
                outcome.held_as_unique += identity_ids.len();
                continue;
            }
            let hash_is_listed = self.has_non_unique_public_key_hash(
                *public_key_hash,
                Some(transaction),
                drive_version,
            )?;
            if !hash_is_listed && !identity_ids.is_empty() {
                batch.add_insert_empty_tree(
                    non_unique_key_hashes_tree_path_vec(),
                    public_key_hash.to_vec(),
                );
            }
            for identity_id in identity_ids {
                if hash_is_listed
                    && self.has_non_unique_public_key_hash_already_for_identity_operations(
                        *public_key_hash,
                        *identity_id,
                        Some(transaction),
                        &mut vec![],
                        drive_version,
                    )?
                {
                    outcome.already_listed += 1;
                    continue;
                }
                batch.add_insert(
                    non_unique_key_hashes_sub_tree_path_vec(*public_key_hash),
                    identity_id.to_vec(),
                    Element::new_item(vec![]),
                );
                outcome.added += 1;
            }
        }
        if !batch.is_empty() {
            self.grove_apply_batch(batch, false, Some(transaction), drive_version)?;
        }
        Ok(outcome)
    }
}
