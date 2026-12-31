use crate::error::Error;
use crate::platform_types::masternode::payout_address::owner_payout;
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
    /// An owner gets key 1 and, for a single key or script payout, a TRANSFER
    /// key of that kind at id 0. Shared masternodes have no owner identity.
    pub(super) fn create_owner_identity_v3(
        masternode: &MasternodeListItem,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Identity>, Error> {
        let Some(owner_address) = masternode.state.owner_address else {
            tracing::debug!(
                pro_tx_hash = %masternode.pro_tx_hash,
                method = "create_owner_identity_v3",
                "no owner identity: the masternode has no owner address"
            );
            return Ok(None);
        };
        let owner_identifier = Self::get_owner_identifier(masternode)?;
        let mut identity = Identity::create_basic_identity(owner_identifier, platform_version)?;
        match owner_payout(&masternode.state) {
            Some(payout_address) => identity.add_public_keys([
                Self::get_owner_identity_withdrawal_key(payout_address, 0, platform_version)?,
                Self::get_owner_identity_owner_key(owner_address, 1, platform_version)?,
            ]),
            None => {
                tracing::debug!(
                    pro_tx_hash = %masternode.pro_tx_hash,
                    method = "create_owner_identity_v3",
                    "owner identity with only the OWNER key: no single payout address"
                );
                identity.add_public_keys([Self::get_owner_identity_owner_key(
                    owner_address,
                    1,
                    platform_version,
                )?]);
            }
        }
        Ok(Some(identity))
    }
}

#[cfg(test)]
mod tests {
    use crate::platform_types::masternode::payout_address::stored_payout_address;
    use crate::platform_types::platform::Platform;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::{ProTxHash, PubkeyHash, ScriptBuf, ScriptHash, Txid};
    use dpp::dashcore_rpc::dashcore_rpc_json::{
        DMNPayout, DMNState, MasternodeListItem, MasternodeType,
    };
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, KeyType, Purpose};

    use dpp::serialization::PlatformSerializable;
    use dpp::version::PlatformVersion;

    const OWNER_ADDRESS: [u8; 20] = [0x22; 20];
    const PAYOUT_ADDRESS: [u8; 20] = [0x24; 20];
    const SECOND_PAYOUT_ADDRESS: [u8; 20] = [0x25; 20];

    /// A Regular masternode as Core lists it: a shared one has neither owner, payout nor
    /// collateral address; an extended-address one has `payouts` instead of `payout_address`.
    fn masternode(
        owner_address: Option<[u8; 20]>,
        payout_address: Option<[u8; 20]>,
        payouts: Option<Vec<DMNPayout>>,
    ) -> MasternodeListItem {
        MasternodeListItem {
            node_type: MasternodeType::Regular,
            pro_tx_hash: ProTxHash::from_byte_array([0x21; 32]),
            collateral_hash: Txid::from_byte_array([0x27; 32]),
            collateral_index: 0,
            collateral_address: owner_address.map(|_| [0x28; 20]),
            operator_reward: 0.0,
            state: DMNState {
                service: "1.2.3.4:9999".parse().expect("socket address"),
                registered_height: 0,
                pose_revived_height: None,
                pose_ban_height: None,
                revocation_reason: 0,
                owner_address,
                voting_address: [0x23; 20],
                payout_address: payout_address.map(stored_payout_address),
                payouts,
                pub_key_operator: vec![0x26; 48],
                operator_payout_address: None,
                platform_node_id: None,
                #[allow(deprecated)]
                legacy_platform_p2p_port: None,
                #[allow(deprecated)]
                legacy_platform_http_port: None,
                addresses: None,
            },
        }
    }

    fn p2pkh_payout(key_hash: [u8; 20], reward: u16) -> DMNPayout {
        DMNPayout {
            address: Some(stored_payout_address(key_hash)),
            script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(key_hash)),
            reward,
        }
    }

    fn legacy_masternode() -> MasternodeListItem {
        masternode(Some(OWNER_ADDRESS), Some(PAYOUT_ADDRESS), None)
    }

    fn create_owner_identity(
        masternode: &MasternodeListItem,
        platform_version: &PlatformVersion,
    ) -> Option<Identity> {
        Platform::<MockCoreRPCLike>::create_owner_identity(masternode, platform_version)
            .expect("expected to decide the owner identity")
    }

    fn serialized(identity: Option<Identity>) -> Vec<u8> {
        identity
            .expect("expected an owner identity")
            .serialize_to_bytes()
            .expect("expected to serialize the owner identity")
    }

    #[test]
    fn should_give_a_script_hash_transfer_key_to_an_owner_paid_to_a_script() {
        let mut mn = legacy_masternode();
        mn.state.payout_address = Some("8uA68Hxz9UzvvuVegU7TiHXc6PoM394jvm".parse().unwrap());
        let identity = create_owner_identity(&mn, PlatformVersion::latest()).unwrap();
        assert_eq!(
            identity.public_keys()[&0].key_type(),
            KeyType::BIP13_SCRIPT_HASH
        );
        assert_eq!(identity.public_keys()[&0].data().as_slice(), [0xa1; 20]);
    }

    #[test]
    fn should_give_a_script_hash_transfer_key_to_an_owner_whose_only_list_entry_pays_a_script() {
        let mn = masternode(
            Some(OWNER_ADDRESS),
            None,
            Some(vec![DMNPayout {
                address: None,
                script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array(PAYOUT_ADDRESS)),
                reward: 10000,
            }]),
        );
        let identity = create_owner_identity(&mn, PlatformVersion::latest()).unwrap();
        assert_eq!(
            identity.public_keys()[&0].key_type(),
            KeyType::BIP13_SCRIPT_HASH
        );
        assert_eq!(identity.public_keys()[&0].data().as_slice(), PAYOUT_ADDRESS);
    }

    #[test]
    fn should_give_the_key_hash_identity_of_version_2_byte_for_byte() {
        for mn in [
            legacy_masternode(),
            masternode(
                Some(OWNER_ADDRESS),
                None,
                Some(vec![p2pkh_payout(PAYOUT_ADDRESS, 10000)]),
            ),
        ] {
            assert_eq!(
                serialized(create_owner_identity(&mn, PlatformVersion::latest())),
                serialized(create_owner_identity(
                    &mn,
                    PlatformVersion::get(15).unwrap()
                ))
            );
        }
    }

    #[test]
    fn should_give_only_the_owner_key_for_a_split_list_or_an_unknown_script() {
        for entries in [
            vec![
                p2pkh_payout(PAYOUT_ADDRESS, 5000),
                p2pkh_payout(SECOND_PAYOUT_ADDRESS, 5000),
            ],
            vec![DMNPayout {
                script: ScriptBuf::new(),
                ..p2pkh_payout(PAYOUT_ADDRESS, 10000)
            }],
        ] {
            let identity = create_owner_identity(
                &masternode(Some(OWNER_ADDRESS), None, Some(entries)),
                PlatformVersion::latest(),
            )
            .unwrap();
            assert_eq!(identity.public_keys().len(), 1);
            assert_eq!(identity.public_keys()[&1].purpose(), Purpose::OWNER);
        }
    }

    #[test]
    fn should_give_no_owner_identity_without_an_owner_address() {
        assert!(
            create_owner_identity(&masternode(None, None, None), PlatformVersion::latest())
                .is_none()
        );
    }
}
