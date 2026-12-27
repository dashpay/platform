use super::*;
use dash_sdk::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchStatus, EmergencySwitchStatuses, EmergencySwitchStatusesQuery,
};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::KeyType;
use std::slice;

const NONE_STOPPED: [KeyType; 0] = [];

fn key(id: KeyID, purpose: Purpose, security_level: SecurityLevel) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose,
        security_level,
        key_type: KeyType::ECDSA_SECP256K1,
        data: vec![id as u8 + 2; 33].into(),
        ..Default::default()
    }
    .into()
}

fn auth(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    key(id, Purpose::AUTHENTICATION, security_level)
}

fn transfer(id: KeyID) -> IdentityPublicKey {
    key(id, Purpose::TRANSFER, SecurityLevel::CRITICAL)
}

fn of_type(mut key: IdentityPublicKey, key_type: KeyType) -> IdentityPublicKey {
    key.set_key_type(key_type);
    key
}

fn disabled(mut key: IdentityPublicKey) -> IdentityPublicKey {
    key.set_disabled_at(1);
    key
}

fn bound(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        security_level,
        key_type: KeyType::ECDSA_SECP256K1,
        contract_bounds: Some(ContractBounds::SingleContract {
            id: Identifier::from([4; 32]),
        }),
        ..Default::default()
    }
    .into()
}

/// MASTER 0, CRITICAL 1 and HIGH 2 authentication keys, TRANSFER 3, and `extra`.
fn identity_with(extra: impl IntoIterator<Item = IdentityPublicKey>) -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).expect("identity");
    for key in [
        auth(0, SecurityLevel::MASTER),
        auth(1, SecurityLevel::CRITICAL),
        auth(2, SecurityLevel::HIGH),
        transfer(3),
    ]
    .into_iter()
    .chain(extra)
    {
        identity.add_public_key(key);
    }
    identity
}

fn check(
    identity: &Identity,
    add: &[IdentityPublicKey],
    disable: &[KeyID],
) -> Result<(), KeyDisableRefusal> {
    check_keys_can_be_disabled(
        identity,
        add,
        disable,
        &StoppedKeyTypes::new(NONE_STOPPED),
        PlatformVersion::latest(),
    )
}

fn last_critical(key_id: KeyID) -> Result<(), KeyDisableRefusal> {
    Err(KeyDisableRefusal::LastAuthenticationKey {
        key_id,
        security_level: SecurityLevel::CRITICAL,
    })
}

#[test]
fn should_refuse_the_last_authentication_key_of_a_level_whatever_other_levels_hold() {
    let identity = identity_with([]);
    for (key_id, security_level) in [
        (0, SecurityLevel::MASTER),
        (1, SecurityLevel::CRITICAL),
        (2, SecurityLevel::HIGH),
    ] {
        assert_eq!(
            check(&identity, &[], &[key_id]),
            Err(KeyDisableRefusal::LastAuthenticationKey {
                key_id,
                security_level,
            })
        );
    }
}

#[test]
fn should_let_a_full_key_of_the_same_level_stand_in() {
    let second = auth(4, SecurityLevel::CRITICAL);
    assert_eq!(check(&identity_with([second.clone()]), &[], &[1]), Ok(()));
    assert_eq!(
        check(&identity_with([]), slice::from_ref(&second), &[1]),
        Ok(())
    );
    let hash = of_type(second.clone(), KeyType::ECDSA_HASH160);
    assert_eq!(check(&identity_with([hash]), &[], &[1]), Ok(()));
    // Both at once leave none.
    assert_eq!(
        check(&identity_with([second]), &[], &[1, 4]),
        last_critical(1)
    );
}

#[test]
fn should_not_let_a_key_that_cannot_replace_a_full_one_stand_in() {
    let critical = || auth(4, SecurityLevel::CRITICAL);
    for candidate in [
        disabled(critical()),
        critical().with_limits(Some(1_000), None),
        critical().with_limits(None, Some(u64::MAX)),
        bound(4, SecurityLevel::CRITICAL),
        of_type(critical(), KeyType::BIP13_SCRIPT_HASH),
        of_type(critical(), KeyType::ML_KEM_768),
    ] {
        assert_eq!(
            check(&identity_with([candidate.clone()]), &[], &[1]),
            last_critical(1),
            "{candidate:?}"
        );
    }
}

#[test]
fn should_count_an_added_key_only_when_its_type_is_active() {
    let added = [of_type(
        auth(4, SecurityLevel::CRITICAL),
        KeyType::ML_DSA_65,
    )];
    let from = KeyType::ML_DSA_65.initial_protocol_version();
    for (version, expected) in [(from - 1, last_critical(1)), (from, Ok(()))] {
        let result = check_keys_can_be_disabled(
            &identity_with([]),
            &added,
            &[1],
            &StoppedKeyTypes::new(NONE_STOPPED),
            PlatformVersion::get(version).expect("version"),
        );
        assert_eq!(result, expected, "protocol version {version}");
    }
}

/// The keys an app is given: each the only one of its kind at MEDIUM.
#[test]
fn should_let_a_limited_or_bound_app_key_be_revoked_without_a_replacement() {
    let medium = || auth(4, SecurityLevel::MEDIUM);
    for app_key in [
        medium().with_limits(Some(1_000), Some(2_000)),
        medium().with_limits(Some(1_000), None),
        medium().with_limits(None, Some(2_000)),
        bound(4, SecurityLevel::MEDIUM),
        bound(4, SecurityLevel::MEDIUM).with_limits(Some(1_000), Some(2_000)),
    ] {
        assert_eq!(
            check(&identity_with([app_key.clone()]), &[], &[4]),
            Ok(()),
            "{app_key:?}"
        );
    }
}

#[test]
fn should_refuse_the_last_transfer_key_that_can_sign() {
    let refused = Err(KeyDisableRefusal::LastTransferKey { key_id: 3 });
    assert_eq!(check(&identity_with([]), &[], &[3]), refused);
    for candidate in [
        disabled(transfer(4)),
        of_type(transfer(4), KeyType::BIP13_SCRIPT_HASH),
        key(4, Purpose::TRANSFER, SecurityLevel::HIGH),
    ] {
        assert_eq!(check(&identity_with([candidate]), &[], &[3]), refused);
    }
    assert_eq!(check(&identity_with([transfer(4)]), &[], &[3]), Ok(()));
    assert_eq!(check(&identity_with([]), &[transfer(4)], &[3]), Ok(()));
}

/// A key of a stopped type stands in for no other, held or added, and is itself still kept while
/// no working key fills its role.
#[test]
fn should_judge_a_stopped_key_but_never_count_it_as_remaining() {
    let check = |identity: &Identity, add: &[IdentityPublicKey], key_id| {
        check_keys_can_be_disabled(
            identity,
            add,
            &[key_id],
            &StoppedKeyTypes::new([KeyType::ML_DSA_65]),
            PlatformVersion::latest(),
        )
    };
    let transfer_refused = |key_id| Err(KeyDisableRefusal::LastTransferKey { key_id });
    for (working, stopped, refused) in [
        (1, auth(4, SecurityLevel::CRITICAL), last_critical(1)),
        (3, transfer(4), transfer_refused(3)),
    ] {
        let stopped = of_type(stopped, KeyType::ML_DSA_65);
        let held = identity_with([stopped.clone()]);
        assert_eq!(check(&held, &[], working), refused);
        assert_eq!(check(&identity_with([]), &[stopped], working), refused);
        assert_eq!(check(&held, &[], 4), Ok(()), "a working key remains");
    }

    let only_stopped = identity_with([
        of_type(auth(4, SecurityLevel::MEDIUM), KeyType::ML_DSA_65),
        of_type(transfer(3), KeyType::ML_DSA_65),
    ]);
    assert_eq!(check(&only_stopped, &[], 3), transfer_refused(3));
    assert_eq!(
        check(&only_stopped, &[], 4),
        Err(KeyDisableRefusal::LastAuthenticationKey {
            key_id: 4,
            security_level: SecurityLevel::MEDIUM,
        })
    );
}

/// Transfer keys 3 and 4 and MEDIUM keys 6 and 7, the second of each of the type the switches
/// may stop, and the app key 8. `replacement_paused` is what the switches answer when
/// read; `None` leaves the read without an answer.
async fn refusal_now(
    network_version: u32,
    replacement_paused: Option<bool>,
    disable: KeyID,
) -> Result<Option<KeyDisableRefusal>, dash_sdk::Error> {
    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;
    let mut sdk = Sdk::new_mock();
    sdk.mock_verified_protocol_version(network_version).unwrap();
    if let Some(paused) = replacement_paused {
        let status = EmergencySwitchStatus::default()
            .advance(1, 4, BLOCK_TIME_MS, PlatformVersion::latest())
            .unwrap();
        let statuses = paused.then(|| {
            EmergencySwitchStatuses(
                [(EmergencySwitch::for_key_type(KeyType::ML_DSA_65), status)].into(),
            )
        });
        sdk.mock().set_response_time_ms(BLOCK_TIME_MS);
        sdk.mock()
            .expect_fetch(EmergencySwitchStatusesQuery, statuses)
            .await
            .unwrap();
    }
    let identity = identity_with([
        auth(5, SecurityLevel::CRITICAL),
        of_type(transfer(4), KeyType::ML_DSA_65),
        auth(6, SecurityLevel::MEDIUM),
        of_type(auth(7, SecurityLevel::MEDIUM), KeyType::ML_DSA_65),
        auth(8, SecurityLevel::HIGH).with_limits(Some(1), None),
    ]);
    key_disable_refusal_now(&sdk, &identity, &[], &[disable], PlatformVersion::latest()).await
}

#[tokio::test]
async fn should_read_the_emergency_switches_before_a_key_with_a_replacement_is_disabled() {
    let switches = EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;
    assert_eq!(
        refusal_now(switches, Some(true), 3).await.unwrap(),
        Some(KeyDisableRefusal::LastTransferKey { key_id: 3 })
    );
    assert_eq!(
        refusal_now(switches, Some(true), 6).await.unwrap(),
        Some(KeyDisableRefusal::LastAuthenticationKey {
            key_id: 6,
            security_level: SecurityLevel::MEDIUM,
        })
    );
    for key_id in [3, 6] {
        assert_eq!(
            refusal_now(switches, Some(false), key_id).await.unwrap(),
            None
        );
        refusal_now(switches, None, key_id)
            .await
            .expect_err("a failed read allows nothing");
    }
}

/// The mock answers no read, so one would fail.
#[tokio::test]
async fn should_not_read_the_emergency_switches_when_no_answer_depends_on_them() {
    let switches = EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;
    assert_eq!(refusal_now(switches, None, 8).await.unwrap(), None);
    assert_eq!(refusal_now(switches - 1, None, 3).await.unwrap(), None);
}

#[test]
fn should_not_judge_unknown_disabled_or_other_purpose_keys() {
    let identity = identity_with([
        disabled(auth(4, SecurityLevel::MEDIUM)),
        key(5, Purpose::ENCRYPTION, SecurityLevel::MEDIUM),
    ]);
    assert_eq!(check(&identity, &[], &[4, 5, 99]), Ok(()));
}
