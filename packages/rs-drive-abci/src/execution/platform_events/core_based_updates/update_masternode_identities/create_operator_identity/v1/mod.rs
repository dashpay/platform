use crate::error::Error;
use crate::platform_types::masternode::payout_address::typed_payout;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeListItem;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::version::PlatformVersion;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    #[inline(always)]
    pub(super) fn create_operator_identity_v1(
        masternode: &MasternodeListItem,
        platform_version: &PlatformVersion,
    ) -> Result<Identity, Error> {
        let operator_identifier =
            Self::get_operator_identifier_from_masternode_list_item(masternode, platform_version)?;
        let mut identity = Identity::create_basic_identity(operator_identifier, platform_version)?;
        identity.add_public_keys(Self::get_operator_identity_keys(
            masternode.state.pub_key_operator.clone(),
            typed_payout(masternode.state.operator_payout_address.as_ref()),
            masternode.state.platform_node_id,
            platform_version,
        )?);

        Ok(identity)
    }
}

#[cfg(test)]
mod tests {
    use crate::platform_types::masternode::payout_address::stored_payout_address;
    use crate::platform_types::platform::Platform;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::{ProTxHash, Txid};
    use dpp::dashcore_rpc::dashcore_rpc_json::{DMNState, MasternodeListItem, MasternodeType};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;
    use std::net::SocketAddr;
    use std::str::FromStr;

    fn make_masternode(
        pro_tx: [u8; 32],
        operator_payout_address: Option<[u8; 20]>,
        platform_node_id: Option<[u8; 20]>,
    ) -> MasternodeListItem {
        MasternodeListItem {
            node_type: MasternodeType::Regular,
            pro_tx_hash: ProTxHash::from_byte_array(pro_tx),
            collateral_hash: Txid::from_byte_array([0u8; 32]),
            collateral_index: 0,
            collateral_address: Some([0u8; 20]),
            operator_reward: 0.0,
            state: DMNState {
                service: SocketAddr::from_str("1.2.3.4:1234").unwrap(),
                registered_height: 0,
                pose_revived_height: None,
                pose_ban_height: None,
                revocation_reason: 0,
                owner_address: Some([0u8; 20]),
                voting_address: [0u8; 20],
                payout_address: Some(stored_payout_address([0u8; 20])),
                payouts: None,
                pub_key_operator: vec![1u8; 48],
                operator_payout_address: operator_payout_address.map(stored_payout_address),
                platform_node_id,
                #[allow(deprecated)]
                legacy_platform_p2p_port: None,
                #[allow(deprecated)]
                legacy_platform_http_port: None,
                addresses: None,
            },
        }
    }

    #[test]
    fn should_give_the_operator_a_transfer_key_of_the_kind_of_its_payout() {
        let mut mn = make_masternode([1; 32], None, None);
        for (address, ty) in [
            ("yb45GS2r4K4wtMN8eER2PTToFRyUzsehET", KeyType::ECDSA_HASH160),
            (
                "8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm",
                KeyType::BIP13_SCRIPT_HASH,
            ),
        ] {
            mn.state.operator_payout_address = Some(address.parse().unwrap());
            let identity = Platform::<MockCoreRPCLike>::create_operator_identity(
                &mn,
                PlatformVersion::latest(),
            )
            .unwrap();
            assert_eq!(identity.public_keys()[&1].key_type(), ty);
            assert_eq!(identity.public_keys()[&1].data().as_slice(), [0xa1; 20]);
        }
    }

    #[test]
    fn should_give_no_transfer_key_without_an_operator_payout() {
        let identity = Platform::<MockCoreRPCLike>::create_operator_identity(
            &make_masternode([1; 32], None, None),
            PlatformVersion::latest(),
        )
        .unwrap();
        assert_eq!(identity.public_keys().len(), 1);
        assert_eq!(identity.public_keys()[&0].key_type(), KeyType::BLS12_381);
    }
}
