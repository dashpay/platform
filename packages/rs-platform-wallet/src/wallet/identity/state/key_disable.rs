//! Which of an identity's keys this wallet lets an identity update disable.
//!
//! Two refusals, both client policy that Platform does not enforce:
//!
//! - **DIP-11** — the last valid authentication key of a security level,
//!   judged by dpp's [`dpp_check_keys_can_be_disabled`].
//! - **Last enabled TRANSFER key able to sign** — wallet policy, not a DIP
//!   rule: without one the identity can no longer withdraw or transfer credits
//!   until a new transfer key is added.
//!
//! [`check_keys_can_be_disabled`] is the single place both are decided. The
//! identity-update entry points refuse with it before fetching a nonce, and
//! hosts ask it through `IdentityWallet::check_keys_can_be_disabled` to offer
//! only the keys it allows.

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::key_disable_rule::{
    check_keys_can_be_disabled as dpp_check_keys_can_be_disabled, LastAuthenticationKeyError,
};
use dpp::identity::{Identity, IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::version::feature_initial_protocol_versions::EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;

/// Disabling `key_id` would leave the identity without an enabled key of
/// `purpose` able to sign. Wallet policy, not a DIP rule or consensus:
/// Platform accepts the update.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "cannot disable {purpose} key {key_id}: no other enabled {purpose} key able to sign \
     withdrawals and transfers would remain"
)]
pub struct LastEnabledKeyError {
    /// The key the update would disable.
    pub key_id: KeyID,
    /// The purpose that would be left without an enabled key able to sign.
    pub purpose: Purpose,
}

/// Why this wallet refuses an identity update's key disables.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyDisableRefusal {
    /// DIP-11: the last valid authentication key of a security level.
    #[error(transparent)]
    LastAuthenticationKey(#[from] LastAuthenticationKeyError),
    /// Wallet policy: the last enabled key of a purpose that must keep one.
    #[error(transparent)]
    LastEnabledKey(#[from] LastEnabledKeyError),
}

/// Purposes an identity must keep an enabled key of. TRANSFER only: it
/// authorizes credit withdrawals and transfers.
const PURPOSES_KEPT_ENABLED: [Purpose; 1] = [Purpose::TRANSFER];

/// Whether `key` signs a credit withdrawal or transfer from the protocol
/// version that activates its type: both require a CRITICAL key of a type that
/// signs state transitions. `ECDSA_HASH160` keys, which identities created by
/// older Dash Evo Tool versions carry, do.
fn signs_withdrawals_and_transfers(key: &IdentityPublicKey) -> bool {
    key.security_level() == SecurityLevel::CRITICAL && key.key_type().can_sign_state_transitions()
}

/// Whether identity-signed validation at `protocol_version` lets `key` sign a
/// credit withdrawal or transfer: [`signs_withdrawals_and_transfers`], with a
/// type the version supports.
fn can_sign_withdrawals_and_transfers(key: &IdentityPublicKey, protocol_version: u32) -> bool {
    signs_withdrawals_and_transfers(key)
        && key.key_type().initial_protocol_version() <= protocol_version
}

/// Whether an identity update that adds `add_public_keys` and disables
/// `disable_public_keys` is one this wallet lets through: DIP-11 first (see
/// [`dpp_check_keys_can_be_disabled`] for what counts as a valid
/// authentication key), then the last enabled TRANSFER key able to sign. A
/// TRANSFER key counts as remaining only when no emergency switch stops its
/// type, as `stopped_key_types` (the SDK's last read of the switches) says, and
/// it can sign at `platform_version`; one the identity holds also counts when it
/// can sign at `verified_network_version`, a verified answer showing the network
/// newer, but only from the protocol version that brought the switches: below
/// it the SDK cannot read whether a switch stops the type. One disabled is
/// protected whenever its type signs at some version, since the identity may
/// come from a network newer than `platform_version` (an SDK pinned below it, or
/// not yet told the network's version); one that never signs is not: disabling
/// it costs no ability.
///
/// No clock, exactly like dpp's identity update builder: an authentication
/// key with any expiry does not count as remaining. So for the same keys, the
/// answer hosts are shown and the one the update gets are the same.
pub fn check_keys_can_be_disabled(
    identity: &Identity,
    add_public_keys: &[IdentityPublicKey],
    disable_public_keys: &[KeyID],
    verified_network_version: Option<u32>,
    stopped_key_types: &StoppedKeyTypes,
    platform_version: &PlatformVersion,
) -> Result<(), KeyDisableRefusal> {
    dpp_check_keys_can_be_disabled(
        identity,
        add_public_keys,
        disable_public_keys,
        None,
        platform_version,
    )?;

    // Only an SDK at the version that brought the emergency switches reads them; below it, a
    // switch that stops a type a later version brought cannot be seen, so a held key counts
    // at the network's verified version only from there.
    let held_keys_version =
        if platform_version.protocol_version >= EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION {
            verified_network_version
                .unwrap_or_default()
                .max(platform_version.protocol_version)
        } else {
            platform_version.protocol_version
        };
    for key_id in disable_public_keys {
        let Some(key) = identity.public_keys().get(key_id) else {
            continue;
        };
        let purpose = key.purpose();
        if !PURPOSES_KEPT_ENABLED.contains(&purpose)
            || key.disabled_at().is_some()
            || !signs_withdrawals_and_transfers(key)
        {
            continue;
        }
        let another_remains = identity
            .public_keys()
            .values()
            .filter(|remaining| !disable_public_keys.contains(&remaining.id()))
            .map(|held| (held, held_keys_version))
            .chain(
                add_public_keys
                    .iter()
                    .map(|added| (added, platform_version.protocol_version)),
            )
            .any(|(remaining, protocol_version)| {
                remaining.purpose() == purpose
                    && remaining.disabled_at().is_none()
                    && can_sign_withdrawals_and_transfers(remaining, protocol_version)
                    && !stopped_key_types.contains(remaining.key_type())
            });
        if !another_remains {
            return Err(LastEnabledKeyError {
                key_id: *key_id,
                purpose,
            }
            .into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use dpp::platform_value::{BinaryData, Identifier};
    use std::collections::BTreeMap;

    fn key(id: KeyID, purpose: Purpose, security_level: SecurityLevel) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 33]),
            disabled_at: None,
        })
    }

    /// MASTER 0, CRITICAL 1 authentication keys and TRANSFER 3.
    fn identity_with(extra: Vec<IdentityPublicKey>) -> Identity {
        let keys = [
            key(0, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            key(1, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            key(3, Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ]
        .into_iter()
        .chain(extra);
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: keys.map(|key| (key.id(), key)).collect::<BTreeMap<_, _>>(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    #[test]
    fn should_refuse_disabling_the_last_enabled_transfer_key() {
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
                key_id: 3,
                purpose: Purpose::TRANSFER,
            }))
        );
    }

    #[test]
    fn should_allow_disabling_a_transfer_key_another_enabled_one_replaces() {
        let second = key(4, Purpose::TRANSFER, SecurityLevel::CRITICAL);
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![second.clone()]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Ok(())
        );
        // A transfer key added in the same update counts.
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![]),
                &[second],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Ok(())
        );
    }

    #[test]
    fn should_not_count_a_disabled_transfer_key_as_remaining() {
        let mut disabled = key(4, Purpose::TRANSFER, SecurityLevel::CRITICAL);
        disabled.set_disabled_at(1_700_000_000_000);
        assert!(matches!(
            check_keys_can_be_disabled(
                &identity_with(vec![disabled]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Err(KeyDisableRefusal::LastEnabledKey(_))
        ));
        // Disabling both transfer keys at once leaves none.
        let second = key(4, Purpose::TRANSFER, SecurityLevel::CRITICAL);
        assert!(matches!(
            check_keys_can_be_disabled(
                &identity_with(vec![second]),
                &[],
                &[3, 4],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Err(KeyDisableRefusal::LastEnabledKey(_))
        ));
    }

    fn transfer_key(id: KeyID, key_type: KeyType, level: SecurityLevel) -> IdentityPublicKey {
        let data = match key_type {
            KeyType::ECDSA_SECP256K1 => vec![id as u8 + 2; 33],
            KeyType::BLS12_381 => vec![id as u8 + 2; 48],
            _ => vec![id as u8 + 2; 20],
        };
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            security_level: level,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(data),
            disabled_at: None,
        })
    }

    #[test]
    fn should_not_count_a_transfer_key_that_cannot_sign_as_remaining() {
        for key_type in [KeyType::BIP13_SCRIPT_HASH, KeyType::EDDSA_25519_HASH160] {
            let unusable = transfer_key(4, key_type, SecurityLevel::CRITICAL);
            let refused = Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
                key_id: 3,
                purpose: Purpose::TRANSFER,
            }));
            assert_eq!(
                check_keys_can_be_disabled(
                    &identity_with(vec![unusable.clone()]),
                    &[],
                    &[3],
                    None,
                    &StoppedKeyTypes::none(),
                    PlatformVersion::latest()
                ),
                refused,
                "{key_type:?} held by the identity"
            );
            assert_eq!(
                check_keys_can_be_disabled(
                    &identity_with(vec![]),
                    &[unusable],
                    &[3],
                    None,
                    &StoppedKeyTypes::none(),
                    PlatformVersion::latest()
                ),
                refused,
                "{key_type:?} added in the same update"
            );
        }
    }

    #[test]
    fn should_count_a_protocol_version_16_transfer_key_only_from_protocol_version_16() {
        let refused = Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
            key_id: 3,
            purpose: Purpose::TRANSFER,
        }));
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_44,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let candidate = transfer_key(4, key_type, SecurityLevel::CRITICAL);
            for (version, expected) in [(15, refused.clone()), (16, Ok(()))] {
                let platform_version = PlatformVersion::get(version).unwrap();
                assert_eq!(
                    check_keys_can_be_disabled(
                        &identity_with(vec![candidate.clone()]),
                        &[],
                        &[3],
                        None,
                        &StoppedKeyTypes::none(),
                        platform_version
                    ),
                    expected,
                    "{key_type:?} held by the identity at version {version}"
                );
                assert_eq!(
                    check_keys_can_be_disabled(
                        &identity_with(vec![]),
                        std::slice::from_ref(&candidate),
                        &[3],
                        None,
                        &StoppedKeyTypes::none(),
                        platform_version
                    ),
                    expected,
                    "{key_type:?} added in the same update at version {version}"
                );
            }
        }
    }

    /// The identity may come from a network newer than the version judged by (an SDK pinned
    /// below it, or not yet told the network's version), so a sole TRANSFER key of a type a
    /// later version activates is protected at every version.
    #[test]
    fn should_protect_a_sole_transfer_key_of_a_type_a_later_version_activates() {
        let refused = Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
            key_id: 3,
            purpose: Purpose::TRANSFER,
        }));
        let sole = identity_with(vec![transfer_key(
            3,
            KeyType::ML_DSA_65,
            SecurityLevel::CRITICAL,
        )]);
        for version in [15, 16] {
            assert_eq!(
                check_keys_can_be_disabled(
                    &sole,
                    &[],
                    &[3],
                    None,
                    &StoppedKeyTypes::none(),
                    PlatformVersion::get(version).unwrap()
                ),
                refused,
                "version {version}"
            );
        }
    }

    /// An SDK pinned below protocol version 16 cannot read the emergency switches, so it
    /// cannot tell whether a switch stops a held TRANSFER key of a type version 16 brings: such
    /// a key does not replace a disabled one, whatever version the network verified. Added in
    /// the same update, it counts only from the version judged by.
    #[test]
    fn should_not_count_a_held_transfer_key_whose_switch_a_pinned_sdk_cannot_read() {
        let refused = Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
            key_id: 3,
            purpose: Purpose::TRANSFER,
        }));
        let post_quantum = |id| transfer_key(id, KeyType::ML_DSA_65, SecurityLevel::CRITICAL);
        let pinned = PlatformVersion::get(15).unwrap();
        let both_held = identity_with(vec![post_quantum(3), post_quantum(4)]);
        for verified in [Some(16), Some(15), None] {
            assert_eq!(
                check_keys_can_be_disabled(
                    &both_held,
                    &[],
                    &[3],
                    verified,
                    &StoppedKeyTypes::none(),
                    pinned
                ),
                refused,
                "held replacement, verified network version {verified:?}"
            );
        }
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![post_quantum(3)]),
                &[post_quantum(4)],
                &[3],
                Some(16),
                &StoppedKeyTypes::none(),
                pinned
            ),
            refused,
            "added replacement on a verified version 16 network"
        );
    }

    /// A TRANSFER key of a type an emergency switch stops cannot sign a credit transfer, so it
    /// replaces no disabled key, held or added; once the switch is off again, it does.
    #[test]
    fn should_not_count_a_transfer_key_of_a_stopped_type() {
        let refused = Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
            key_id: 3,
            purpose: Purpose::TRANSFER,
        }));
        let post_quantum = transfer_key(4, KeyType::ML_DSA_65, SecurityLevel::CRITICAL);
        let version = PlatformVersion::get(16).unwrap();
        let stopped = StoppedKeyTypes::new([KeyType::ML_DSA_65]);
        let mixed = identity_with(vec![post_quantum.clone()]);
        for (stopped_key_types, expected) in [
            (&stopped, refused.clone()),
            (&StoppedKeyTypes::none(), Ok(())),
        ] {
            assert_eq!(
                check_keys_can_be_disabled(&mixed, &[], &[3], Some(16), stopped_key_types, version),
                expected,
                "held, stopped: {stopped_key_types:?}"
            );
            assert_eq!(
                check_keys_can_be_disabled(
                    &identity_with(vec![]),
                    std::slice::from_ref(&post_quantum),
                    &[3],
                    Some(16),
                    stopped_key_types,
                    version
                ),
                expected,
                "added, stopped: {stopped_key_types:?}"
            );
        }
    }

    #[test]
    fn should_not_count_a_transfer_key_below_critical_as_remaining() {
        let high = transfer_key(4, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
        assert!(matches!(
            check_keys_can_be_disabled(
                &identity_with(vec![high]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Err(KeyDisableRefusal::LastEnabledKey(_))
        ));
    }

    #[test]
    fn should_count_a_hash160_transfer_key_as_remaining() {
        let hash160 = transfer_key(4, KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL);
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![hash160.clone()]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Ok(())
        );
        // And the last one is protected like any other that can sign.
        let only_hash160 = transfer_key(3, KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL);
        assert!(matches!(
            check_keys_can_be_disabled(
                &identity_with(vec![only_hash160]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Err(KeyDisableRefusal::LastEnabledKey(_))
        ));
    }

    #[test]
    fn should_allow_disabling_a_transfer_key_that_cannot_sign() {
        // Key id 3 replaces the signing TRANSFER key of `identity_with`, so this
        // is the identity's only TRANSFER key and disabling it costs no ability.
        let only_unusable = transfer_key(3, KeyType::BIP13_SCRIPT_HASH, SecurityLevel::CRITICAL);
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![only_unusable]),
                &[],
                &[3],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Ok(())
        );
    }

    #[test]
    fn should_say_the_remaining_transfer_key_must_be_able_to_sign() {
        let unusable = transfer_key(4, KeyType::BIP13_SCRIPT_HASH, SecurityLevel::CRITICAL);
        let refusal = check_keys_can_be_disabled(
            &identity_with(vec![unusable]),
            &[],
            &[3],
            None,
            &StoppedKeyTypes::none(),
            PlatformVersion::latest(),
        )
        .expect_err("an unusable key does not replace the last one that can sign");
        assert_eq!(
            refusal.to_string(),
            "cannot disable TRANSFER key 3: no other enabled TRANSFER key able to sign \
             withdrawals and transfers would remain"
        );
    }

    #[test]
    fn should_report_the_dip11_refusal_for_authentication_keys() {
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![]),
                &[],
                &[1],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Err(KeyDisableRefusal::LastAuthenticationKey(
                LastAuthenticationKeyError {
                    key_id: 1,
                    security_level: SecurityLevel::CRITICAL,
                }
            ))
        );
    }

    #[test]
    fn should_allow_disabling_keys_of_other_purposes() {
        let encryption = key(5, Purpose::ENCRYPTION, SecurityLevel::MEDIUM);
        assert_eq!(
            check_keys_can_be_disabled(
                &identity_with(vec![encryption]),
                &[],
                &[5],
                None,
                &StoppedKeyTypes::none(),
                PlatformVersion::latest()
            ),
            Ok(())
        );
    }
}
