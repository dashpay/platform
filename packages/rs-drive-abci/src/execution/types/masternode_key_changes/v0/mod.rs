use dpp::identity::{IdentityPublicKey, KeyID};
use drive::util::batch::DriveOperation;
use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::{
    AddNewKeysToMasternodeIdentity, DisableIdentityKeys, ReEnableIdentityKeys,
};

/// The key operations of one update of one masternode identity.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MasternodeKeyChanges {
    /// Enabled keys to disable.
    pub to_disable: Vec<KeyID>,
    /// Disabled keys to enable again.
    pub to_re_enable: Vec<KeyID>,
    /// Keys to add.
    pub to_add: Vec<IdentityPublicKey>,
}

impl MasternodeKeyChanges {
    /// Queues the changes on `identity_id`: disables, then re-enables, then additions.
    /// Queues nothing for an empty list.
    pub fn queue(self, identity_id: [u8; 32], drive_operations: &mut Vec<DriveOperation>) {
        let Self {
            to_disable,
            to_re_enable,
            to_add,
        } = self;
        if !to_disable.is_empty() {
            drive_operations.push(IdentityOperation(DisableIdentityKeys {
                identity_id,
                keys_ids: to_disable,
            }));
        }
        if !to_re_enable.is_empty() {
            drive_operations.push(IdentityOperation(ReEnableIdentityKeys {
                identity_id,
                keys_ids: to_re_enable,
            }));
        }
        if !to_add.is_empty() {
            drive_operations.push(IdentityOperation(AddNewKeysToMasternodeIdentity {
                identity_id,
                non_unique_keys_to_add: to_add,
            }));
        }
    }
}
