use crate::drive::identity::identity_path;
use crate::drive::identity::IdentityRootStructure::{IdentityTreeKeyReferences, IdentityTreeKeys};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::epoch::Epoch;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::IdentityPublicKey;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::collections::BTreeSet;

impl Drive {
    /// Creates the key tree of a new identity like version 0, except that the OWNER and TRANSFER
    /// keys of a masternode identity are listed under their hash
    /// ([`Self::lists_masternode_key_by_hash`]), as the keys such an identity gets later are.
    /// Version 0 lists none of the keys a masternode identity is created with.
    ///
    /// The keys come from Core, which holds no two of them apart: one hash can be the owner and
    /// the payout address of a masternode, and an address someone registered as a unique key of
    /// an identity. The first is listed once. The second is left out, since a hash is never in
    /// both tables; the masternode identity is created all the same.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_key_tree_with_keys_operations_v1(
        &self,
        identity_id: [u8; 32],
        keys: Vec<IdentityPublicKey>,
        register_all_keys_as_non_unique_for_masternode: bool,
        epoch: &Epoch,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let drive_version = &platform_version.drive;
        if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info {
            Self::add_estimation_costs_for_keys_for_identity_id(
                identity_id,
                estimated_costs_only_with_layer_info,
                drive_version,
            )?;
        }
        let mut batch_operations: Vec<LowLevelDriveOperation> = vec![];
        let identity_path = identity_path(identity_id.as_slice());
        self.batch_insert_empty_tree(
            identity_path,
            IdentityTreeKeys.to_drive_key_info(),
            None,
            &mut batch_operations,
            drive_version,
        )?;

        self.batch_insert_empty_tree(
            identity_path,
            IdentityTreeKeyReferences.to_drive_key_info(),
            None,
            &mut batch_operations,
            drive_version,
        )?;

        // We create the query trees structure
        self.create_new_identity_key_query_trees_operations(
            identity_id,
            estimated_costs_only_with_layer_info,
            &mut batch_operations,
            drive_version,
        )?;

        let (unique_keys, non_unique_keys): (Vec<IdentityPublicKey>, Vec<IdentityPublicKey>) =
            if register_all_keys_as_non_unique_for_masternode {
                (vec![], keys)
            } else {
                keys.into_iter()
                    .partition(|key| key.key_type().is_unique_key_type())
            };

        for key in unique_keys.into_iter() {
            self.insert_new_unique_key_operations(
                identity_id,
                key,
                true,
                epoch,
                estimated_costs_only_with_layer_info,
                transaction,
                &mut batch_operations,
                platform_version,
            )?;
        }

        let mut listed_hashes = BTreeSet::new();
        for key in non_unique_keys.into_iter() {
            let with_reference_to_non_unique_key = if register_all_keys_as_non_unique_for_masternode
            {
                // An estimate has no state to look in, so it assumes the entry, as
                // `add_new_keys_to_masternode_identity` 1 does. The lookup records no cost.
                Self::lists_masternode_key_by_hash(&key) && {
                    let public_key_hash = key.public_key_hash()?;
                    let held_as_unique = estimated_costs_only_with_layer_info.is_none()
                        && self.has_unique_public_key_hash(
                            public_key_hash,
                            transaction,
                            drive_version,
                        )?;
                    !held_as_unique && listed_hashes.insert(public_key_hash)
                }
            } else {
                true
            };
            self.insert_new_non_unique_key_operations(
                identity_id,
                key,
                with_reference_to_non_unique_key,
                true,
                epoch,
                estimated_costs_only_with_layer_info,
                transaction,
                &mut batch_operations,
                platform_version,
            )?;
        }
        Ok(batch_operations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::batch::DriveOperation::IdentityOperation;
    use crate::util::batch::IdentityOperationType::AddNewIdentity;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, KeyType, Purpose, SecurityLevel};

    const OWNER: [u8; 20] = [0x0a; 20];
    const PAYOUT: [u8; 20] = [0x0b; 20];
    const VOTING: [u8; 20] = [0x0c; 20];

    fn key(id: u32, purpose: Purpose, key_type: KeyType, hash: [u8; 20]) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            key_type,
            purpose,
            security_level: SecurityLevel::CRITICAL,
            read_only: true,
            data: hash.to_vec().into(),
            disabled_at: None,
            contract_bounds: None,
        }
        .into()
    }

    fn masternode_identity(
        id: u8,
        owner: [u8; 20],
        payout: [u8; 20],
        platform_version: &PlatformVersion,
    ) -> Identity {
        let mut identity = Identity::create_basic_identity([id; 32].into(), platform_version)
            .expect("expected an identity");
        identity.add_public_keys([
            key(0, Purpose::TRANSFER, KeyType::BIP13_SCRIPT_HASH, payout),
            key(1, Purpose::OWNER, KeyType::ECDSA_HASH160, owner),
            key(2, Purpose::VOTING, KeyType::ECDSA_HASH160, VOTING),
            key(3, Purpose::SYSTEM, KeyType::EDDSA_25519_HASH160, [id; 20]),
        ]);
        identity
    }

    /// Creates the identities in one batch, as a block with several new masternodes does.
    fn create(drive: &Drive, identities: Vec<Identity>, platform_version: &PlatformVersion) {
        let operations = identities
            .into_iter()
            .map(|identity| {
                IdentityOperation(AddNewIdentity {
                    identity,
                    is_masternode_identity: true,
                })
            })
            .collect::<Vec<_>>();
        for apply in [false, true] {
            drive
                .apply_drive_operations(
                    operations.clone(),
                    apply,
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("expected to create the masternode identities");
        }
    }

    fn listed(drive: &Drive, hash: [u8; 20], platform_version: &PlatformVersion) -> Vec<[u8; 32]> {
        drive
            .fetch_identity_ids_by_non_unique_public_key_hash(
                hash,
                None,
                None,
                None,
                platform_version,
            )
            .expect("expected to read the identities of a key hash")
    }

    #[test]
    fn should_list_new_masternode_identities_by_their_owner_and_payout_keys_only() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        // The first two share the payout, which is also the owner key of the third.
        create(
            &drive,
            vec![
                masternode_identity(1, OWNER, PAYOUT, platform_version),
                masternode_identity(2, [0x0d; 20], PAYOUT, platform_version),
                masternode_identity(3, PAYOUT, PAYOUT, platform_version),
            ],
            platform_version,
        );
        assert_eq!(listed(&drive, OWNER, platform_version), [[1; 32]]);
        assert_eq!(
            listed(&drive, PAYOUT, platform_version),
            [[1; 32], [2; 32], [3; 32]]
        );
        assert!(listed(&drive, VOTING, platform_version).is_empty());
        assert!(listed(&drive, [1; 20], platform_version).is_empty());
    }

    #[test]
    fn should_create_a_masternode_identity_whose_owner_key_another_identity_holds_as_unique() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let holder = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected an identity");
        let unique = holder
            .public_keys()
            .values()
            .find(|key| key.key_type().is_unique_key_type())
            .expect("expected a key of a unique type")
            .public_key_hash()
            .expect("expected a hash");
        let holder_id = holder.id().to_buffer();
        drive
            .add_new_identity(
                holder,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to create an identity");

        create(
            &drive,
            vec![masternode_identity(1, unique, PAYOUT, platform_version)],
            platform_version,
        );

        let created = drive
            .fetch_full_identity([1; 32], None, platform_version)
            .expect("expected to read the identity")
            .expect("expected the masternode identity");
        assert_eq!(created.public_keys().len(), 4);
        assert!(listed(&drive, unique, platform_version).is_empty());
        assert_eq!(listed(&drive, PAYOUT, platform_version), [[1; 32]]);
        assert_eq!(
            drive
                .fetch_identity_id_by_unique_public_key_hash(unique, None, platform_version)
                .expect("expected to read the unique key"),
            Some(holder_id)
        );
    }

    #[test]
    fn should_list_no_key_a_masternode_identity_is_created_with_before_protocol_version_16() {
        for protocol_version in [14, 15] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the version");
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            create(
                &drive,
                vec![masternode_identity(1, OWNER, PAYOUT, platform_version)],
                platform_version,
            );
            assert!(listed(&drive, OWNER, platform_version).is_empty());
            assert!(listed(&drive, PAYOUT, platform_version).is_empty());
        }
    }
}
