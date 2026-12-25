use crate::error::Error;
use crate::platform_types::masternode::payout_address::MasternodePayout;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    pub(super) fn get_owner_identity_withdrawal_key_v1(
        payout: MasternodePayout,
        key_id: KeyID,
    ) -> Result<IdentityPublicKey, Error> {
        Ok(IdentityPublicKeyV0 {
            id: key_id,
            key_type: payout.key_type(),
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            read_only: true,
            data: BinaryData::new(payout.hash().to_vec()),
            disabled_at: None,
            contract_bounds: None,
        }
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::identity::KeyType;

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
            assert_eq!(
                Platform::<MockCoreRPCLike>::get_owner_identity_withdrawal_key_v1(payout, 1)
                    .unwrap(),
                expected
            );
        }
    }
}
