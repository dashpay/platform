use crate::error::Error;
use crate::platform_types::masternode::payout_address::MasternodePayout;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    pub(super) fn get_operator_identity_keys_v1(
        pub_key_operator: Vec<u8>,
        operator_payout: Option<MasternodePayout>,
        platform_node_id: Option<[u8; 20]>,
    ) -> Result<Vec<IdentityPublicKey>, Error> {
        let mut identity_public_keys = vec![IdentityPublicKeyV0 {
            id: 0,
            key_type: KeyType::BLS12_381,
            purpose: Purpose::SYSTEM,
            security_level: SecurityLevel::CRITICAL,
            read_only: true,
            data: BinaryData::new(pub_key_operator),
            disabled_at: None,
            contract_bounds: None,
        }
        .into()];
        if let Some(payout) = operator_payout {
            identity_public_keys.push(
                IdentityPublicKeyV0 {
                    id: 1,
                    key_type: payout.key_type(),
                    purpose: Purpose::TRANSFER,
                    security_level: SecurityLevel::CRITICAL,
                    read_only: true,
                    data: BinaryData::new(payout.hash().to_vec()),
                    disabled_at: None,
                    contract_bounds: None,
                }
                .into(),
            );
        }
        if let Some(node_id) = platform_node_id {
            identity_public_keys.push(
                IdentityPublicKeyV0 {
                    id: 2,
                    key_type: KeyType::EDDSA_25519_HASH160,
                    purpose: Purpose::SYSTEM,
                    security_level: SecurityLevel::CRITICAL,
                    read_only: true,
                    data: BinaryData::new(node_id.to_vec()),
                    disabled_at: None,
                    contract_bounds: None,
                }
                .into(),
            );
        }

        Ok(identity_public_keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_build_a_key_hash_key_for_a_key_hash_payout_and_a_script_hash_key_for_a_script_hash_payout(
    ) {
        for (payout, key_type) in [
            (MasternodePayout::P2pkh([7; 20]), KeyType::ECDSA_HASH160),
            (MasternodePayout::P2sh([7; 20]), KeyType::BIP13_SCRIPT_HASH),
        ] {
            let expected: IdentityPublicKey = IdentityPublicKeyV0 {
                id: 1,
                key_type,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                read_only: true,
                data: BinaryData::new(vec![7; 20]),
                disabled_at: None,
                contract_bounds: None,
            }
            .into();
            let keys = Platform::<MockCoreRPCLike>::get_operator_identity_keys_v1(
                vec![2; 48],
                Some(payout),
                Some([3; 20]),
            )
            .unwrap();
            let mut reference = Platform::<MockCoreRPCLike>::get_operator_identity_keys(
                vec![2; 48],
                Some(payout),
                Some([3; 20]),
                PlatformVersion::get(15).unwrap(),
            )
            .unwrap();
            reference[1] = expected;
            assert_eq!(keys, reference);
        }
    }
}
