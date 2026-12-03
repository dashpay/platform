use super::codec::{decode_policy, encode_policy};
use super::paths::{
    enrollment_query, owner_path, policies_path, policy_query, MASTERNODE_PAYOUT_POLICIES_KEY,
    PAYOUT_POLICY_KEY,
};
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::{drive::DriveError, Error};
use crate::util::batch::grovedb_op_batch::GroveDbOpBatch;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::PayoutPolicy;
use grovedb::batch::QualifiedGroveDbOp;
use grovedb::{Element, Transaction, TransactionArg};

impl Drive {
    /// Creates the empty policy tree used by both genesis and the protocol upgrade.
    pub fn insert_masternode_payout_policies_tree(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        check_payout_policy_storage_version(platform_version)?;
        self.grove_insert_if_not_exists(
            misc_path().as_slice().into(),
            MASTERNODE_PAYOUT_POLICIES_KEY,
            Element::empty_tree(),
            transaction,
            None,
            &platform_version.drive,
        )?;
        Ok(())
    }

    /// Reads an owner's current policy from the supplied state snapshot.
    ///
    /// An absent owner tree means the owner has never been enrolled.
    pub fn fetch_masternode_payout_policy(
        &self,
        owner: &Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<PayoutPolicy>, Error> {
        check_payout_policy_storage_version(platform_version)?;
        let grove_version = &platform_version.drive.grove_version;
        match self
            .grove
            .get_raw_optional(
                policies_path().as_slice().into(),
                owner.as_slice(),
                transaction,
                grove_version,
            )
            .value?
        {
            None => return Ok(None),
            Some(Element::Tree(..)) => {}
            Some(_) => {
                return Err(
                    DriveError::UnexpectedElementType("payout enrollment must be a tree").into(),
                )
            }
        }

        match self
            .grove
            .get_raw_optional(
                owner_path(owner).as_slice().into(),
                PAYOUT_POLICY_KEY,
                transaction,
                grove_version,
            )
            .value?
        {
            Some(Element::Item(bytes, _)) => decode_policy(&bytes)
                .map(Some)
                .map_err(|error| DriveError::CorruptedSerialization(error).into()),
            _ => Err(DriveError::CorruptedCodeExecution(
                "enrolled masternode must have a payout policy item",
            )
            .into()),
        }
    }

    /// Enrolls an owner or replaces its current policy in the caller's transaction.
    /// The owner tree remains in place across policy updates.
    pub fn store_masternode_payout_policy(
        &self,
        owner: &Identifier,
        policy: &PayoutPolicy,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let previous =
            self.fetch_masternode_payout_policy(owner, Some(transaction), platform_version)?;
        if previous.as_ref() == Some(policy) {
            return Ok(());
        }

        let mut operations = Vec::with_capacity(2);
        if previous.is_none() {
            operations.push(QualifiedGroveDbOp::insert_if_not_exists_op(
                policies_path().iter().map(|part| part.to_vec()).collect(),
                owner.to_vec(),
                Element::empty_tree(),
            ));
        }
        operations.push(QualifiedGroveDbOp::insert_or_replace_op(
            owner_path(owner).iter().map(|part| part.to_vec()).collect(),
            PAYOUT_POLICY_KEY.to_vec(),
            Element::new_item(encode_policy(policy)),
        ));
        self.apply_batch_grovedb_operations(
            None,
            Some(transaction),
            GroveDbOpBatch {
                operations,
                ..Default::default()
            },
            &mut vec![],
            &platform_version.drive,
        )?;
        Ok(())
    }

    /// Proves the committed payout policy or the absence of the owner's enrollment tree.
    pub fn prove_masternode_payout_policy(
        &self,
        owner: &Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let query = if self
            .fetch_masternode_payout_policy(owner, None, platform_version)?
            .is_some()
        {
            policy_query(owner)
        } else {
            enrollment_query(owner)
        };
        self.grove_get_proved_path_query(&query, None, &mut vec![], &platform_version.drive)
    }
}

fn check_payout_policy_storage_version(platform_version: &PlatformVersion) -> Result<(), Error> {
    match platform_version
        .drive
        .methods
        .platform_system
        .masternode_payout_policies
    {
        Some(0) => Ok(()),
        Some(version) => Err(DriveError::UnknownVersionMismatch {
            method: "masternode_payout_policies".to_string(),
            known_versions: vec![0],
            received: version,
        }
        .into()),
        None => Err(DriveError::VersionNotActive {
            method: "masternode_payout_policies".to_string(),
            known_versions: vec![0],
        }
        .into()),
    }
}
