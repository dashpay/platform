mod v0;
mod v1;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeListItem;
use dpp::identity::Identity;
use dpp::version::PlatformVersion;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Creates an operator identity based on the given masternode list item.
    ///
    /// This function constructs an identity for an operator using details from the masternode.
    /// It delegates to a version-specific method depending on the platform version.
    ///
    /// # Arguments
    ///
    /// * masternode - A reference to the masternode list item.
    /// * platform_version - The version of the platform to determine which method to delegate to.
    ///
    /// # Returns
    ///
    /// * Result<Identity, Error> - Returns the constructed identity for the operator if successful.
    ///   Otherwise, returns an error.
    pub(crate) fn create_operator_identity(
        masternode: &MasternodeListItem,
        platform_version: &PlatformVersion,
    ) -> Result<Identity, Error> {
        match platform_version
            .drive_abci
            .methods
            .core_based_updates
            .masternode_updates
            .create_operator_identity
        {
            0 => Self::create_operator_identity_v0(masternode, platform_version),
            1 => Self::create_operator_identity_v1(masternode, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "create_operator_identity".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod payout_kind_gate {
    use crate::platform_types::platform::Platform;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::dashcore_rpc::json::MasternodeListDiff;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_hold_a_script_payout_as_a_key_hash_at_protocol_version_15_and_as_a_script_hash_from_16(
    ) {
        let mut list: MasternodeListDiff = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/supporting_files/core_v24_protx_list_diffs/before_v24/1-1000.json"
        )))
        .unwrap();
        let mn = &mut list.added_mns[0];
        mn.state.operator_payout_address =
            Some("8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm".parse().unwrap());
        for (version, expected) in [
            (PlatformVersion::get(15).unwrap(), KeyType::ECDSA_HASH160),
            (PlatformVersion::latest(), KeyType::BIP13_SCRIPT_HASH),
        ] {
            let identity =
                Platform::<MockCoreRPCLike>::create_operator_identity(mn, version).unwrap();
            let key = &identity.public_keys()[&1];
            assert_eq!(key.key_type(), expected);
            assert_eq!(key.data().as_slice(), [0xa1; 20]);
        }
    }
}
