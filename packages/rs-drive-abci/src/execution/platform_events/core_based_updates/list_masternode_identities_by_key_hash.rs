use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use drive::drive::identity::key::AddedKeyHashReferences;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use std::collections::{BTreeMap, BTreeSet};

impl<C: CoreRPCLike> Platform<C> {
    /// Lists the owner and operator identities of every masternode in the full list under the
    /// hashes of their owner and payout keys, where the entry is missing, on activation of
    /// protocol version 16.
    ///
    /// Identities created before that version are listed only under the keys they got after their
    /// creation. A disabled key is listed too, as it would be had the identity been created at
    /// this version. The identities of masternodes that left the list are not: nothing in state
    /// names them, and reading every identity to find them would have no bound. A masternode
    /// without one of the identities is passed over and counted in the log; the reconciliation
    /// that runs before this names each of them.
    ///
    /// The work is two reads of an identity's keys for each masternode, up to three reads for
    /// each entry, and one batch.
    pub(in crate::execution::platform_events) fn list_masternode_identities_by_key_hash(
        &self,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<AddedKeyHashReferences, Error> {
        let mut references = BTreeMap::<[u8; 20], BTreeSet<[u8; 32]>>::new();
        let mut owners_without_identity = 0usize;
        let mut operators_without_identity = 0usize;
        for (pro_tx_hash, masternode) in block_platform_state.full_masternode_list() {
            let operator_id = Self::get_operator_identifier_from_masternode_list_item(
                masternode,
                platform_version,
            )?;
            // A shared masternode has no owner address, and no owner identity to miss.
            let has_owner = masternode.state.owner_address.is_some();
            for (identity_id, is_expected, without_identity) in [
                (
                    pro_tx_hash.to_byte_array(),
                    has_owner,
                    &mut owners_without_identity,
                ),
                (
                    operator_id.to_buffer(),
                    true,
                    &mut operators_without_identity,
                ),
            ] {
                let keys = self
                    .drive
                    .fetch_identity_keys::<KeyIDIdentityPublicKeyPairBTreeMap>(
                        IdentityKeysRequest {
                            identity_id,
                            request_type: KeyRequestType::AllKeys,
                            limit: None,
                            offset: None,
                        },
                        Some(transaction),
                        platform_version,
                    )?;
                if keys.is_empty() && is_expected {
                    *without_identity += 1;
                }
                for key in keys
                    .values()
                    .filter(|key| Drive::lists_masternode_key_by_hash(key))
                {
                    references
                        .entry(key.public_key_hash()?)
                        .or_default()
                        .insert(identity_id);
                }
            }
        }
        let outcome = self.drive.add_missing_non_unique_key_hash_references(
            &references,
            transaction,
            platform_version,
        )?;
        tracing::info!(
            masternodes = block_platform_state.full_masternode_list().len(),
            key_hashes = references.len(),
            owners_without_identity,
            operators_without_identity,
            ?outcome,
            "listed the masternode identities by their owner and payout keys"
        );
        Ok(outcome)
    }
}
