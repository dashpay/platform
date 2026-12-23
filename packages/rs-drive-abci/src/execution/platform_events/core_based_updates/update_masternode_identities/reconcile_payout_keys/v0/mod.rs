use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::masternode_key_changes::v0::MasternodeKeyChanges;
use crate::platform_types::masternode::payout_address::MasternodePayout;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::KeyID;
use dpp::identity::{Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use drive::drive::identity::key::fetch::KeyIDIdentityPublicKeyPairBTreeMap;

impl<C: CoreRPCLike> Platform<C> {
    #[inline(always)]
    pub(super) fn reconcile_payout_keys_v0(
        keys: &KeyIDIdentityPublicKeyPairBTreeMap,
        payout: Option<MasternodePayout>,
        last_key_id: &mut KeyID,
        changes: &mut MasternodeKeyChanges,
    ) -> Result<(), Error> {
        let reusable = payout.and_then(|payout| {
            keys.iter()
                .filter(|(_, key)| {
                    key.purpose() == Purpose::TRANSFER
                        && key.key_type() == payout.key_type()
                        && key.data().as_slice() == payout.hash()
                })
                .min_by_key(|(id, key)| (key.is_disabled(), **id))
        });
        for (id, key) in keys {
            if key.purpose() == Purpose::TRANSFER
                && !key.is_disabled()
                && reusable.map(|(id, _)| id) != Some(id)
            {
                changes.to_disable.push(*id);
            }
        }
        if let Some((id, key)) = reusable {
            if key.is_disabled() {
                changes.to_re_enable.push(*id);
            }
        } else if let Some(payout) = payout {
            *last_key_id = last_key_id.checked_add(1).ok_or(ExecutionError::Overflow(
                "masternode identity key id exhausted",
            ))?;
            changes.to_add.push(
                IdentityPublicKeyV0 {
                    id: *last_key_id,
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::version::PlatformVersion;
    use MasternodePayout::{P2pkh, P2sh};

    type Node = Platform<MockCoreRPCLike>;
    const A: [u8; 20] = [1; 20];
    const B: [u8; 20] = [2; 20];

    fn key(id: KeyID, payout: MasternodePayout, disabled: bool) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id,
            key_type: payout.key_type(),
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            read_only: true,
            data: payout.hash().to_vec().into(),
            disabled_at: disabled.then_some(1),
            contract_bounds: None,
        }
    }

    fn check(
        keys: Vec<IdentityPublicKeyV0>,
        payout: Option<MasternodePayout>,
        disable: &[KeyID],
        enable: &[KeyID],
        add: Option<IdentityPublicKeyV0>,
        expected_last: KeyID,
    ) {
        let keys: KeyIDIdentityPublicKeyPairBTreeMap =
            keys.into_iter().map(|key| (key.id, key.into())).collect();
        let mut last = *keys.last_key_value().unwrap().0;
        let mut changes = MasternodeKeyChanges::default();
        Node::reconcile_payout_keys_v0(&keys, payout, &mut last, &mut changes).unwrap();
        assert_eq!(last, expected_last);
        assert_eq!(
            changes,
            MasternodeKeyChanges {
                to_disable: disable.to_vec(),
                to_re_enable: enable.to_vec(),
                to_add: add.into_iter().map(IdentityPublicKey::from).collect()
            }
        );
    }

    fn owner() -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            purpose: Purpose::OWNER,
            ..key(1, P2pkh(A), false)
        }
    }

    #[test]
    fn should_keep_the_key_of_an_unchanged_payout() {
        check(
            vec![key(0, P2pkh(A), false)],
            Some(P2pkh(A)),
            &[],
            &[],
            None,
            0,
        )
    }

    #[test]
    fn should_add_a_script_hash_key_and_disable_the_key_hash_key_of_the_same_bytes() {
        check(
            vec![key(0, P2pkh(A), false), owner()],
            Some(P2sh(A)),
            &[0],
            &[],
            Some(key(2, P2sh(A), false)),
            2,
        )
    }

    #[test]
    fn should_re_enable_the_key_hash_key_when_the_payout_returns_to_it() {
        check(
            vec![key(0, P2pkh(A), true), key(2, P2sh(A), false)],
            Some(P2pkh(A)),
            &[2],
            &[0],
            None,
            2,
        )
    }

    #[test]
    fn should_add_a_transfer_key_when_the_payout_hash_is_the_owner_key_hash() {
        for payout in [P2sh(A), P2pkh(A)] {
            check(
                vec![owner()],
                Some(payout),
                &[],
                &[],
                Some(key(2, payout, false)),
                2,
            )
        }
    }

    #[test]
    fn should_not_match_a_key_of_another_purpose_or_type() {
        let system = |id, key_type| IdentityPublicKeyV0 {
            purpose: Purpose::SYSTEM,
            key_type,
            ..key(id, P2pkh(A), false)
        };
        check(
            vec![
                system(0, KeyType::BLS12_381),
                key(1, P2pkh(B), false),
                system(2, KeyType::EDDSA_25519_HASH160),
            ],
            Some(P2pkh(A)),
            &[1],
            &[],
            Some(key(3, P2pkh(A), false)),
            3,
        )
    }

    #[test]
    fn should_prefer_an_enabled_key_and_then_the_lower_id() {
        check(
            vec![
                key(0, P2pkh(A), true),
                key(2, P2pkh(A), false),
                key(3, P2pkh(A), false),
            ],
            Some(P2pkh(A)),
            &[3],
            &[],
            None,
            3,
        )
    }

    #[test]
    fn should_disable_every_transfer_key_without_a_payout() {
        check(
            vec![key(0, P2pkh(A), false), key(2, P2sh(A), false)],
            None,
            &[0, 2],
            &[],
            None,
            2,
        )
    }

    #[test]
    fn should_change_nothing_the_second_time() {
        check(
            vec![key(0, P2pkh(A), true), owner(), key(2, P2sh(A), false)],
            Some(P2sh(A)),
            &[],
            &[],
            None,
            2,
        )
    }

    #[test]
    fn should_fail_when_the_key_id_space_is_exhausted_only_if_a_key_is_added() {
        let mut last = KeyID::MAX;
        check(
            vec![key(last, P2pkh(A), false)],
            Some(P2pkh(A)),
            &[],
            &[],
            None,
            last,
        );
        let keys = [(last, key(last, P2pkh(A), false).into())]
            .into_iter()
            .collect();
        assert!(matches!(
            Node::reconcile_payout_keys_v0(
                &keys,
                Some(P2pkh(B)),
                &mut last,
                &mut Default::default()
            ),
            Err(Error::Execution(ExecutionError::Overflow(_)))
        ));
        assert_eq!(last, KeyID::MAX);
    }

    #[test]
    fn should_fail_as_not_active_before_protocol_version_16() {
        assert!(matches!(
            Node::reconcile_payout_keys(
                &Default::default(),
                None,
                &mut 0,
                &mut Default::default(),
                PlatformVersion::get(15).unwrap()
            ),
            Err(Error::Execution(ExecutionError::VersionNotActive { .. }))
        ));
    }

    #[test]
    fn should_build_the_transfer_key_the_owner_and_operator_builders_build() {
        let version = PlatformVersion::latest();
        for payout in [P2pkh(A), P2sh(A)] {
            let mut changes = MasternodeKeyChanges::default();
            Node::reconcile_payout_keys_v0(&Default::default(), Some(payout), &mut 0, &mut changes)
                .unwrap();
            let owner = Node::get_owner_identity_withdrawal_key(payout, 1, version).unwrap();
            let operator =
                Node::get_operator_identity_keys(vec![1; 48], Some(payout), None, version).unwrap();
            assert_eq!(operator[1], owner);
            assert_eq!(changes.to_add, vec![owner]);
        }
    }
}
