use super::*;
use crate::error::payment_delivery_tests::table;
use crate::test_support::prelude::*;
use dashcore::Txid;
use std::collections::HashSet;
use std::mem::discriminant;

#[test]
fn should_read_a_resume_refusal_through_the_payment_class_wrappers() {
    let consumed = || PlatformWalletError::AssetLockAlreadyConsumed(OutPoint::null());
    assert!(refuses_resume(&consumed()));
    assert!(refuses_resume(
        &PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: None,
            source: Box::new(consumed()),
        }
    ));
    assert!(refuses_resume(
        &PlatformWalletError::RefusedBeforeDispatch {
            source: Box::new(consumed()),
        }
    ));
    assert!(!refuses_resume(&PlatformWalletError::WalletLocked));
}

/// Pins the resume refusal of every variant: the nine listed refuse, every other one does not.
/// The answer is that of the error a payment-class wrapper carries.
#[test]
fn should_refuse_a_resume_for_exactly_the_listed_variants() {
    use PlatformWalletError as E;
    let mut refusing = HashSet::new();
    for (error, _) in table() {
        let expected = matches!(
            error.dispatched_source(),
            E::AssetLockNotTracked(_)
                | E::AssetLockAlreadyConsumed(_)
                | E::AssetLockFundingMismatch { .. }
                | E::AssetLockRegistrationSlotMismatch { .. }
                | E::AssetLockInputConflict { .. }
                | E::AssetLockTooManyInputs { .. }
                | E::AssetLockRecipientUnknown(_)
                | E::AssetLockConsumptionUnknown(_)
                | E::AssetLockAbandonedBeforeSend { .. }
        );
        assert_eq!(refuses_resume(&error), expected, "{error:?}");
        if expected {
            refusing.insert(discriminant(&error));
        }
    }
    assert_eq!(refusing.len(), 9);
}

/// A new identity's keys refused by the check made again before submitting (the classical
/// DashPay pair, once the network has key exchanges) after its lock was funded: the lock still
/// funds a registration with other keys, so the refusal names it as held.
#[test]
fn should_hold_the_lock_of_a_funded_create_whose_keys_the_wallet_refuses() {
    let out_point = OutPoint::new(Txid::from_byte_array([5; 32]), 0);
    let refused = PlatformWalletError::NewIdentityClassicalDashPayKeys {
        key_ids: vec![4, 5],
        network_version: 16,
    }
    .before_dispatch();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);

    let held = hold_resumable_lock(refused, Some(out_point));
    assert_eq!(
        held.payment_delivery(),
        PaymentDelivery::LockHeld(out_point)
    );
    assert!(matches!(
        held.dispatched_source(),
        PlatformWalletError::NewIdentityClassicalDashPayKeys { .. }
    ));
}

/// A new identity's keys Platform's rules refuse, found by the check made again before
/// submitting (a wait for the lock's proof that crossed a protocol upgrade) after the lock was
/// funded: the lock still funds a registration with other keys, so the refusal names it as
/// held and keeps its own error.
#[test]
fn should_hold_the_lock_of_a_funded_create_whose_keys_the_network_refuses() {
    let out_point = OutPoint::new(Txid::from_byte_array([6; 32]), 0);
    let refused =
        PlatformWalletError::NewIdentityKeysRefused("key 0 is refused".into()).before_dispatch();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);

    let held = hold_resumable_lock(refused, Some(out_point));
    assert_eq!(
        held.payment_delivery(),
        PaymentDelivery::LockHeld(out_point)
    );
    assert!(matches!(
        held.dispatched_source(),
        PlatformWalletError::NewIdentityKeysRefused(_)
    ));
}

fn every_address_type() -> [PlatformAddress; 4] {
    [
        PlatformAddress::P2pkh([1; 20]),
        PlatformAddress::P2sh([2; 20]),
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqsh([4; 32]),
    ]
}

#[test]
fn should_depend_on_the_network_version_for_every_address_type_this_build_has() {
    for address in every_address_type() {
        assert!(
            validity_depends_on_network_version(&[&address]),
            "{address}"
        );
    }
    assert!(!validity_depends_on_network_version(&[]));
}

/// Whether a version stopped crediting an address type is a yes or a no only for a rule this
/// build knows. An unknown generation of the rule is an error, not a payment nobody can make.
#[test]
fn should_not_take_an_unknown_address_rule_for_a_deprecated_address() {
    let [p2pkh, p2sh, p2pqkh, p2pqsh] = every_address_type();
    let latest = PlatformVersion::latest();
    for deprecated in [&p2pkh, &p2sh] {
        assert!(credits_a_deprecated_address(&[&p2pqkh, deprecated], latest).unwrap());
        let before = PlatformVersion::get(15).unwrap();
        assert!(!credits_a_deprecated_address(&[deprecated], before).unwrap());
    }
    assert!(!credits_a_deprecated_address(&[&p2pqkh, &p2pqsh], latest).unwrap());

    let mut unknown = latest.clone();
    unknown
        .dpp
        .state_transitions
        .deprecated_output_address_types = Some(u16::MAX);
    let error = credits_a_deprecated_address(&[&p2pkh], &unknown).unwrap_err();
    let PlatformWalletError::Sdk(source) = &error else {
        panic!("{error:?}");
    };
    assert!(
        matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::UnsupportedVersionError(_)
            ))
        ),
        "{error:?}"
    );
}

async fn decide_at(
    sdk_version: &PlatformVersion,
    credited: &[&PlatformAddress],
    network: Result<u32, dash_sdk::Error>,
) -> (WalletResult<()>, bool) {
    let asked = Cell::new(false);
    let result = refuse_uncreditable_addresses(
        credited,
        StateTransitionType::ShieldFromAssetLock,
        sdk_version,
        true,
        || {
            asked.set(true);
            async { network }
        },
    )
    .await;
    (result, asked.get())
}

async fn decide_at_14(
    credited: &[&PlatformAddress],
    network: Result<u32, dash_sdk::Error>,
) -> (WalletResult<()>, bool) {
    decide_at(PlatformVersion::get(14).unwrap(), credited, network).await
}

#[tokio::test]
async fn should_ask_the_network_for_a_post_quantum_address_from_an_sdk_pinned_above_it() {
    let latest = PlatformVersion::latest();
    for address in [
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqsh([4; 32]),
    ] {
        let from = address.initial_protocol_version();
        assert!(latest.protocol_version >= from, "{address}");

        let (refused, asked) = decide_at(latest, &[&address], Ok(from - 1)).await;

        assert!(asked, "{address}: the network is asked");
        let refused = refused.unwrap_err();
        match consensus_refusal(&refused) {
            ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)) => {
                assert_eq!(error.current_protocol_version(), from - 1);
                assert_eq!(error.required_protocol_version(), from);
            }
            other => panic!("{address}: expected the not-active refusal, got {other:?}"),
        }
        let (admitted, asked) = decide_at(latest, &[&address], Ok(from)).await;
        assert!(asked, "{address}: the network is asked");
        admitted.unwrap_or_else(|error| panic!("{address}: {error:?}"));
    }
}

fn consensus_refusal(refusal: &PlatformWalletError) -> &ConsensusError {
    match refusal.dispatched_source() {
        PlatformWalletError::Sdk(source) => source
            .consensus_error()
            .unwrap_or_else(|| panic!("expected a consensus refusal, got {refusal:?}")),
        other => panic!("expected the SDK's consensus refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn should_refuse_by_a_fresh_answer_showing_16_while_a_probe_hold_covers_15() {
    let sdk = cold_mock_sdk_on_network_at(15);
    assert!(sdk.network_proven_below(16).await.unwrap());
    let p2pkh = PlatformAddress::P2pkh([1; 20]);

    let (refused, asked) = decide_at_14(&[&p2pkh], Ok(16)).await;

    assert!(asked);
    let refused = refused.unwrap_err();
    assert_matches!(
            consensus_refusal(&refused),
            ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(error))
                if error.address() == &p2pkh);
    let (admitted, _) = decide_at_14(&[&p2pkh], Ok(15)).await;
    admitted.unwrap();
}

#[tokio::test]
async fn should_refuse_a_post_quantum_address_until_the_network_has_its_type() {
    for address in [
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqsh([4; 32]),
    ] {
        let from = address.initial_protocol_version();

        let (refused, asked) = decide_at_14(&[&address], Ok(from - 1)).await;

        assert!(asked, "{address}");
        let refused = refused.unwrap_err();
        match consensus_refusal(&refused) {
            ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)) => {
                assert_eq!(error.state_transition_type(), "ShieldFromAssetLock");
                assert_eq!(error.current_protocol_version(), from - 1);
                assert_eq!(error.required_protocol_version(), from);
            }
            other => panic!("{address}: expected the not-active refusal, got {other:?}"),
        }
        let (admitted, _) = decide_at_14(&[&address], Ok(from)).await;
        admitted.unwrap_or_else(|error| panic!("{address}: {error:?}"));
    }
}

#[tokio::test]
async fn should_refuse_with_the_typed_sdk_error_when_the_network_version_cannot_be_read() {
    let p2pkh = PlatformAddress::P2pkh([1; 20]);
    let fresh = AssetLockFunding::FromWalletBalance {
        amount_duffs: 1,
        account_index: 0,
        max_fee_duffs: None,
    };

    let (failed, _) = decide_at_14(
        &[&p2pkh],
        Err(dash_sdk::Error::Generic("connection refused".into())),
    )
    .await;

    let failed = fresh.refused_before_funding(failed.unwrap_err());
    assert_eq!(failed.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
            failed.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(reason))
                if reason == "connection refused");

    let latest = PlatformVersion::latest().protocol_version;
    let (unknown, _) = decide_at_14(&[&p2pkh], Ok(latest + 1)).await;
    let unknown = fresh.refused_before_funding(unknown.unwrap_err());
    assert_eq!(unknown.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        unknown.dispatched_source(),
        PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
            if *network == latest + 1);
}

#[tokio::test]
async fn should_ask_the_network_only_when_a_core_lock_may_be_sent_for_a_request_crediting_an_address(
) {
    let p2pkh = PlatformAddress::P2pkh([1; 20]);
    let p2pqkh = PlatformAddress::P2pqkh([3; 32]);
    let at_latest = PlatformVersion::latest();
    let at_14 = PlatformVersion::get(14).unwrap();
    let cases: [(&[&PlatformAddress], &PlatformVersion, bool, bool); 6] = [
        (&[&p2pkh], at_14, false, false),
        (&[&p2pqkh], at_latest, false, false),
        (&[&p2pkh], at_latest, false, true),
        (&[&p2pkh], at_latest, true, true),
        (&[], at_14, true, false),
        (&[], at_latest, true, false),
    ];
    for (credited, sdk_version, sends_core_lock, expect_refused) in cases {
        let asked = Cell::new(false);
        let result = refuse_uncreditable_addresses(
            credited,
            StateTransitionType::AddressFundingFromAssetLock,
            sdk_version,
            sends_core_lock,
            || {
                asked.set(true);
                async { Ok::<u32, dash_sdk::Error>(sdk_version.protocol_version) }
            },
        )
        .await;
        let context = format!(
            "{credited:?} at {} sending {sends_core_lock}",
            sdk_version.protocol_version
        );
        assert!(!asked.get(), "{context}: no round trip");
        assert_eq!(result.is_err(), expect_refused, "{context}: {result:?}");
    }
}

#[test]
fn should_class_a_refusal_before_funding_by_whether_the_lock_may_have_been_sent() {
    let fresh = AssetLockFunding::FromWalletBalance {
        amount_duffs: 1,
        account_index: 0,
        max_fee_duffs: None,
    };
    let resume = AssetLockFunding::FromExistingAssetLock {
        out_point: OutPoint::null(),
        consume_invitation_voucher: false,
    };
    let not_sent = || PlatformWalletError::NetworkProtocolVersionUnsupported {
        network: 99,
        latest_supported: 16,
    };
    let maybe_sent = || PlatformWalletError::Sdk(dash_sdk::Error::Generic("down".into()));

    for refusal in [not_sent(), maybe_sent()] {
        let rendered = format!("{refusal:?}");
        assert_eq!(
            fresh.refused_before_funding(refusal).payment_delivery(),
            PaymentDelivery::NotSent,
            "{rendered}"
        );
    }
    for refusal in [not_sent(), maybe_sent()] {
        let rendered = format!("{refusal:?}");
        let refused = resume.refused_before_funding(refusal);
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{rendered}"
        );
        assert_eq!(refused.held_asset_lock(), None, "{rendered}");
        assert_eq!(format!("{:?}", refused.dispatched_source()), rendered);
    }
}

#[test]
fn should_resume_a_top_up_fallback_only_to_the_recorded_identity() {
    use crate::wallet::asset_lock::tracked::AssetLockStatus;
    let out_point = OutPoint::null();
    let identity = Identifier::from([7u8; 32]);
    let other = Identifier::from([8u8; 32]);
    let row = |funding_type, status, identity_recipient| TrackedResumeMetadata {
        funding_type,
        identity_index: 0,
        status,
        identity_recipient,
        platform_address_recipients: None,
        minimum_recipient_credits: None,
        shielded_recipient: None,
        built_here_for_no_wallet_drain: false,
    };
    let unbound = AssetLockFundingType::IdentityTopUpNotBound;

    assert!(authorize_top_up_resume(
        out_point,
        identity,
        &row(unbound, AssetLockStatus::ChainLocked, Some(identity))
    )
    .is_ok());
    assert!(matches!(
        authorize_top_up_resume(
            out_point,
            identity,
            &row(unbound, AssetLockStatus::ChainLocked, None)
        ),
        Err(PlatformWalletError::AssetLockRecipientUnknown(_))
    ));
    assert!(matches!(
        authorize_top_up_resume(
            out_point,
            identity,
            &row(unbound, AssetLockStatus::ChainLocked, Some(other))
        ),
        Err(PlatformWalletError::AssetLockIdentityRecipientMismatch { .. })
    ));
    assert!(matches!(
        authorize_top_up_resume(
            out_point,
            identity,
            &row(unbound, AssetLockStatus::Consumed, Some(identity))
        ),
        Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
    ));
    assert!(authorize_top_up_resume(
        out_point,
        identity,
        &row(
            AssetLockFundingType::IdentityTopUp,
            AssetLockStatus::ChainLocked,
            None
        )
    )
    .is_ok());
}

#[test]
fn existing_lock_role_validation_binds_identity_funding() {
    let out_point = OutPoint::null();
    let validate = |expected, expected_index, actual, actual_index| {
        validate_existing_asset_lock_role(
            out_point,
            expected,
            expected_index,
            RecipientCheck::default(),
            actual,
            actual_index,
        )
    };

    assert!(validate(
        AssetLockFundingType::IdentityRegistration,
        7,
        AssetLockFundingType::IdentityRegistration,
        7,
    )
    .is_ok());
    // A registration lock resumed for another slot is refused as such.
    assert_matches!(
        validate(
            AssetLockFundingType::IdentityRegistration,
            7,
            AssetLockFundingType::IdentityRegistration,
            8,
        ),
        Err(PlatformWalletError::AssetLockRegistrationSlotMismatch {
            recorded_identity_index: 8,
            requested_identity_index: 7,
            ..
        })
    );
    for error in [
        validate(
            AssetLockFundingType::IdentityRegistration,
            7,
            AssetLockFundingType::IdentityTopUp,
            7,
        ),
        validate(
            AssetLockFundingType::IdentityRegistration,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
        ),
    ] {
        assert_matches!(
            error,
            Err(PlatformWalletError::AssetLockFundingMismatch { .. })
        );
    }

    assert!(validate(
        AssetLockFundingType::IdentityTopUp,
        11,
        AssetLockFundingType::IdentityTopUp,
        11,
    )
    .is_ok());
    assert_matches!(
        validate(
            AssetLockFundingType::IdentityTopUp,
            11,
            AssetLockFundingType::IdentityTopUp,
            12,
        ),
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    );
}

const ALL_FUNDING_TYPES: [AssetLockFundingType; 6] = [
    AssetLockFundingType::IdentityRegistration,
    AssetLockFundingType::IdentityTopUp,
    AssetLockFundingType::IdentityTopUpNotBound,
    AssetLockFundingType::IdentityInvitation,
    AssetLockFundingType::AssetLockAddressTopUp,
    AssetLockFundingType::AssetLockShieldedAddressTopUp,
];

#[test]
fn should_admit_only_a_shielded_lock_as_address_funding_under_the_shielded_remainder_authority() {
    for expected in ALL_FUNDING_TYPES {
        for actual in ALL_FUNDING_TYPES {
            let the_pair = expected == AssetLockFundingType::AssetLockAddressTopUp
                && actual == AssetLockFundingType::AssetLockShieldedAddressTopUp;
            assert_eq!(
                authorized_shielded_remainder_to_addresses(
                    actual,
                    expected,
                    ExistingLockAuthority::ShieldedRemainderToAddresses,
                ),
                the_pair
            );
            assert!(
                !authorized_shielded_remainder_to_addresses(
                    actual,
                    expected,
                    ExistingLockAuthority::RoleMatch,
                ),
                "{expected:?} <- {actual:?} must stay with the role check under RoleMatch"
            );
        }
    }
}

/// A shielded lock's remainder funds addresses only while its row shows
/// this wallet built it for no wallet drain. A row swept and rebuilt from
/// the chain keeps the role but has no recorded recipient, and a drain's
/// lock carries its operation id: both are refused, on the row read
/// first and on the row a resume claims alike.
#[test]
fn should_admit_a_shielded_remainder_only_on_a_row_built_here_for_no_wallet_drain() {
    use crate::changeset::ShieldedRecipientRaw;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};

    let lock = |shielded_recipient: Option<ShieldedRecipientRaw>, operation_id| {
        TrackedResumeMetadata::of(&TrackedAssetLock {
            operation_id,
            shielded_recipient,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
            out_point: OutPoint::null(),
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            amount: 100_000,
            status: AssetLockStatus::Broadcast,
            proof: None,
        })
    };
    let admits = |row: &TrackedResumeMetadata| {
        admits_shielded_remainder(
            row.funding_type,
            row.built_here_for_no_wallet_drain,
            AssetLockFundingType::AssetLockAddressTopUp,
            ExistingLockAuthority::ShieldedRemainderToAddresses,
        )
    };

    let recipient = Some([0x33; 43]);
    assert!(admits(&lock(recipient, None)), "built here, for no drain");
    assert!(
        !admits(&lock(None, None)),
        "rebuilt from the chain: the role stays, the provenance is gone"
    );
    assert!(
        !admits(&lock(recipient, Some([0x44; 16]))),
        "a wallet drain's lock is settled only by the drain"
    );
    assert!(
        !admits_shielded_remainder(
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            true,
            AssetLockFundingType::AssetLockAddressTopUp,
            ExistingLockAuthority::RoleMatch,
        ),
        "never without the authority"
    );
}

#[test]
fn should_resume_an_unbound_top_up_lock_only_to_the_identity_it_recorded() {
    let out_point = OutPoint::null();
    let recorded = Identifier::from([0x21; 32]);
    let other = Identifier::from([0x22; 32]);
    let validate = |expected, requested, recorded| {
        validate_existing_asset_lock_role(
            out_point,
            expected,
            11,
            RecipientCheck {
                requested_identity: requested,
                recorded_identity: recorded,
                ..Default::default()
            },
            AssetLockFundingType::IdentityTopUpNotBound,
            999,
        )
    };

    // The recorded identity, through the managed or the unbound route.
    for expected in [
        AssetLockFundingType::IdentityTopUp,
        AssetLockFundingType::IdentityTopUpNotBound,
    ] {
        assert!(validate(expected, Some(recorded), Some(recorded)).is_ok());
    }
    // Any other identity, the holder's own included, is refused.
    assert!(matches!(
        validate(AssetLockFundingType::IdentityTopUp, Some(other), Some(recorded)),
        Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
            out_point: o,
            recorded: r,
            requested: q,
        }) if o == out_point && r == recorded && q == other
    ));
    // A lock that records no identity pays nobody until one is assigned.
    for requested in [Some(other), None] {
        assert!(matches!(
            validate(AssetLockFundingType::IdentityTopUp, requested, None),
            Err(PlatformWalletError::AssetLockRecipientUnknown(o)) if o == out_point
        ));
    }
    // An operation that names no identity cannot pay the recorded one.
    assert!(matches!(
        validate(
            AssetLockFundingType::IdentityTopUpNotBound,
            None,
            Some(recorded)
        ),
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    ));
    // Not a top-up operation at all.
    assert!(matches!(
        validate(
            AssetLockFundingType::IdentityRegistration,
            Some(recorded),
            Some(recorded)
        ),
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    ));
}

/// A Platform-address lock that recorded the addresses it pays serves only
/// a funding to exactly those addresses. One that records none serves any
/// funding naming its own payees, but not a resume to recipients read from
/// the row. No other operation takes an address-funding lock.
#[test]
fn should_resume_an_external_address_funding_lock_only_to_the_recipients_it_recorded() {
    let out_point = OutPoint::null();
    let recipients = |payee: u8| {
        PlatformAddressRecipients::new(
            [
                (PlatformAddress::P2pkh([payee; 20]), Some(1_000)),
                (PlatformAddress::P2pkh([0x01; 20]), None),
            ]
            .into(),
        )
        .unwrap()
    };
    let (recorded, other) = (recipients(0x41), recipients(0x42));
    let validate = |requested, recorded, must_be_recorded| {
        validate_existing_asset_lock_role(
            out_point,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            RecipientCheck {
                requested_platform_addresses: requested,
                recorded_platform_addresses: recorded,
                platform_addresses_must_be_recorded: must_be_recorded,
                ..Default::default()
            },
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
        )
    };

    // The recorded recipients resume it, read from the row or named.
    for must_be_recorded in [false, true] {
        assert!(validate(Some(&recorded), Some(&recorded), must_be_recorded).is_ok());
    }
    // Other recipients, or an owned funding naming none, are refused.
    for requested in [Some(&other), None] {
        for must_be_recorded in [false, true] {
            let refused = validate(requested, Some(&recorded), must_be_recorded);
            assert_matches!(
                &refused,
                Err(PlatformWalletError::AssetLockPlatformAddressRecipientMismatch {
                    out_point: o,
                    recorded: r,
                }) if *o == out_point && **r == recorded
            );
            assert_eq!(
                refused.unwrap_err().payment_delivery(),
                PaymentDelivery::LockHeld(out_point)
            );
        }
    }
    // A lock that records none (owned, or tracked before recipients were
    // recorded) is not refused: any funding naming its own payees resumes it.
    for requested in [Some(&other), None] {
        assert!(validate(requested, None, false).is_ok());
    }
    // A resume to the recipients read from the row needs the row to record
    // them still.
    assert_matches!(
        validate(Some(&recorded), None, true),
        Err(PlatformWalletError::InvalidParameter(_))
    );
    // Another operation cannot take an address-funding lock at all.
    assert_matches!(
        validate_existing_asset_lock_role(
            out_point,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            RecipientCheck::default(),
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
        ),
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    );
}

#[test]
fn explicit_invitation_reclaim_allows_registration_and_topup_only() {
    for expected in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
    ] {
        assert!(authorized_invitation_reclaim(
            AssetLockFundingType::IdentityInvitation,
            expected,
            true,
        ));
        assert!(!authorized_invitation_reclaim(
            AssetLockFundingType::IdentityInvitation,
            expected,
            false,
        ));
    }
    assert!(!authorized_invitation_reclaim(
        AssetLockFundingType::IdentityInvitation,
        AssetLockFundingType::AssetLockAddressTopUp,
        true,
    ));
    assert!(!authorized_invitation_reclaim(
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityRegistration,
        true,
    ));
}

use crate::{
    test_support::{
        cold_mock_sdk_on_network_at, pinned_mock_sdk_on_network_at, AlwaysRejectedBroadcaster,
        DurabilityTestPersister, FlushAnswer, NoopTestPersister,
    },
    wallet::asset_lock::{
        manager::AssetLockManager,
        tracked::{AssetLockStatus, TrackedAssetLock},
    },
};

use dpp::{
    consensus::{
        basic::{identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError, BasicError},
        ConsensusError,
    },
    identity::state_transition::asset_lock_proof::{
        chain::ChainAssetLockProof, InstantAssetLockProof,
    },
};

use key_wallet::managed_account::transaction_record::TransactionRecord;

use std::cell::Cell;

use tokio::sync::Notify;

/// A manager on `sdk` over a funded wallet that tracks one proofless lock, of the
/// platform-address funding type, at `status`.
struct TrackedLockContext {
    manager: AssetLockManager<AlwaysRejectedBroadcaster>,
    wallet_manager: Arc<tokio::sync::RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    out_point: OutPoint,
}

impl TrackedLockContext {
    async fn new(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Self {
        let (wallet_manager, wallet_id, generation, _signer) = fixtures::funded_bip44().await;
        let manager = AssetLockManager::new(
            Arc::new(sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
            generation,
        );
        let transaction = fixtures::transaction(3, vec![], vec![]);
        let out_point = OutPoint::new(transaction.txid(), 0);
        wallet_manager
            .write()
            .await
            .info_mut(&wallet_id)
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    identity_recipient: None,
                    operation_id: None,
                    shielded_recipient: None,
                    minimum_recipient_credits: None,
                    platform_address_recipients: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    identity_index: 0,
                    amount: 1_000_000,
                    status,
                    proof: None,
                },
            );
        Self {
            manager,
            wallet_manager,
            wallet_id,
            out_point,
        }
    }

    async fn status(&self) -> AssetLockStatus {
        self.wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(&self.out_point))
            .map(|lock| lock.status.clone())
            .unwrap()
    }
}

#[tokio::test]
async fn should_give_the_amount_of_a_lock_only_while_a_resume_would_relay_it_unproven() {
    use key_wallet::managed_account::transaction_record::TransactionDirection;
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    for (status, expected) in [
        (AssetLockStatus::Built, Some(1_000_000)),
        (AssetLockStatus::Broadcast, Some(1_000_000)),
        (AssetLockStatus::InstantSendLocked, None),
        (AssetLockStatus::ChainLocked, None),
        (AssetLockStatus::RecoveredFromChain, None),
        (AssetLockStatus::Consumed, None),
    ] {
        let ctx = TrackedLockContext::new(dash_sdk::Sdk::new_mock(), status.clone()).await;
        assert_eq!(
            ctx.manager
                .amount_of_a_lock_a_resume_would_send(&ctx.out_point)
                .await,
            expected,
            "{status:?}"
        );
    }

    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let ctx = instant_reconciliation_context().await;
        {
            let record = TransactionRecord::new(
                ctx.transaction.clone(),
                fixtures::BIP44,
                TransactionContext::InstantSend(dashcore::InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            let mut wm = ctx.wallet_manager.write().await;
            let info = wm.info_mut(&ctx.wallet_id);
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .insert(ctx.out_point.txid, record);
            let lock = info.tracked_asset_locks.get_mut(&ctx.out_point).unwrap();
            lock.status = status.clone();
            lock.proof = None;
        }
        assert_eq!(
            ctx.manager
                .amount_of_a_lock_a_resume_would_send(&ctx.out_point)
                .await,
            None,
            "{status:?}: the record proves the lock final, so the resume sends nothing"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_resume_only_while_it_may_still_send_its_core_lock() {
    let p2pkh = PlatformAddress::P2pkh([1; 20]);
    for (status, may_send) in [
        (AssetLockStatus::Built, true),
        (AssetLockStatus::Broadcast, true),
        (AssetLockStatus::InstantSendLocked, false),
        (AssetLockStatus::ChainLocked, false),
        (AssetLockStatus::RecoveredFromChain, false),
        (AssetLockStatus::Consumed, false),
    ] {
        for network in [15, 16] {
            let ctx =
                TrackedLockContext::new(cold_mock_sdk_on_network_at(network), status.clone()).await;
            let resume = AssetLockFunding::FromExistingAssetLock {
                out_point: ctx.out_point,
                consume_invitation_voucher: false,
            };
            let context = format!("{status:?} on a network at {network}");

            let result = ctx
                .manager
                .refuse_uncreditable_addresses_before_funding(
                    &resume,
                    StateTransitionType::AddressFundingFromAssetLock,
                    [&p2pkh],
                )
                .await;

            if may_send && network == 16 {
                let refused = result.expect_err(&context);
                assert_matches!(
                        consensus_refusal(&refused),
                        ConsensusError::BasicError(
                            BasicError::DeprecatedPlatformAddressTypeError(error)
                        ) if error.address() == &p2pkh,
                    "{context}: {refused:?}");
                assert_eq!(
                    refused.payment_delivery(),
                    PaymentDelivery::MaybeSent,
                    "{context}"
                );
                assert_eq!(refused.held_asset_lock(), None, "{context}");
            } else {
                result.unwrap_or_else(|error| panic!("{context}: {error:?}"));
            }
            assert_eq!(
                ctx.status().await,
                status,
                "{context}: the row is as it was"
            );
        }
    }
}

#[tokio::test]
async fn should_refuse_a_fresh_lock_for_a_post_quantum_address_from_a_pinned_sdk_on_a_network_at_15(
) {
    let address = PlatformAddress::P2pqkh([3; 32]);
    let fresh = AssetLockFunding::FromWalletBalance {
        amount_duffs: 1,
        account_index: 0,
        max_fee_duffs: None,
    };
    for network in [15, 16] {
        let ctx = TrackedLockContext::new(
            pinned_mock_sdk_on_network_at(network),
            AssetLockStatus::Built,
        )
        .await;

        let result = ctx
            .manager
            .refuse_uncreditable_addresses_before_funding(
                &fresh,
                StateTransitionType::AddressFundingFromAssetLock,
                [&address],
            )
            .await;

        if network == 15 {
            let refused = result.unwrap_err();
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert_matches!(
                    consensus_refusal(&refused),
                    ConsensusError::BasicError(
                        BasicError::StateTransitionNotActiveError(error)
                    ) if error.current_protocol_version() == 15);
        } else {
            result.unwrap_or_else(|error| panic!("on {network}: {error:?}"));
        }
    }
}

/// Shared fixture: a funded wallet with ONE tracked, IS-locked asset lock whose effective proof is
/// an Instant proof — the shape that routes `reconcile_asset_lock_submit_result` through the
/// `upgrade_to_chain_lock_proof` promotion (a Chain proof would short-circuit past it).
struct InstantReconciliationContext {
    manager: AssetLockManager<AlwaysRejectedBroadcaster>,
    wallet_manager: Arc<tokio::sync::RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    transaction: dashcore::Transaction,
    out_point: OutPoint,
    instant_proof: AssetLockProof,
    signer: crate::test_support::WalletSigner,
}

async fn instant_reconciliation_context() -> InstantReconciliationContext {
    instant_reconciliation_context_with(Arc::new(NoopTestPersister)).await
}

/// A persister whose transaction-record lookup fails, as a backend error
/// would.
struct FailingLookupPersister;

impl PlatformWalletPersistence for FailingLookupPersister {
    noop_persistence!(store, flush, load);

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &dashcore::Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Err(PersistenceError::LockPoisoned)
    }
}

async fn instant_reconciliation_context_with(
    persistence: Arc<dyn PlatformWalletPersistence>,
) -> InstantReconciliationContext {
    use dashcore::InstantLock;
    use tokio::sync::Notify;

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, persistence),
        Arc::clone(&generation),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);

    let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock::default(),
        transaction.clone(),
        0,
    ));
    {
        let mut wm = wallet_manager.write().await;
        wm.info_mut(&wallet_id).tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
                out_point,
                transaction: transaction.clone(),
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::InstantSendLocked,
                proof: Some(instant_proof.clone()),
            },
        );
    }

    InstantReconciliationContext {
        manager,
        wallet_manager,
        wallet_id,
        transaction,
        out_point,
        instant_proof,
        signer,
    }
}

/// Re-track the fixture's lock as an unbound top-up recording
/// `recorded` (or nothing).
async fn track_as_unbound_top_up(ctx: &InstantReconciliationContext, recorded: Option<Identifier>) {
    let mut wm = ctx.wallet_manager.write().await;
    let lock = wm
        .get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet must remain registered")
        .tracked_asset_locks
        .get_mut(&ctx.out_point)
        .expect("fixture lock is tracked");
    lock.funding_type = AssetLockFundingType::IdentityTopUpNotBound;
    lock.identity_recipient = recorded;
}

/// The managed top-up's resume of an existing unbound lock goes through
/// the recorded recipient: another identity and a lock that records none
/// are refused before any proof is awaited, and the lock stays tracked
/// and unconsumed for the right resume.
#[tokio::test]
async fn should_refuse_to_resume_an_unbound_top_up_lock_to_another_identity() {
    let ctx = instant_reconciliation_context().await;
    let recorded = Identifier::from([0x31; 32]);
    let holder = Identifier::from([0x32; 32]);
    let resolve = |identity| {
        ctx.manager.resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromExistingAssetLock {
                out_point: ctx.out_point,
                consume_invitation_voucher: false,
            },
            AssetLockFundingType::IdentityTopUp,
            0,
            Some(AssetLockRecipient::Identity(identity)),
            &ctx.signer,
            None,
        )
    };

    track_as_unbound_top_up(&ctx, Some(recorded)).await;
    assert!(matches!(
        resolve(holder).await,
        Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
            recorded: r,
            requested: q,
            ..
        }) if r == recorded && q == holder
    ));

    track_as_unbound_top_up(&ctx, None).await;
    assert!(matches!(
        resolve(holder).await,
        Err(PlatformWalletError::AssetLockRecipientUnknown(o)) if o == ctx.out_point
    ));

    let wm = ctx.wallet_manager.read().await;
    let lock = &wm
        .get_wallet_info(&ctx.wallet_id)
        .unwrap()
        .tracked_asset_locks[&ctx.out_point];
    assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
}

async fn recoverable_lock_on(
    persister: &Arc<DurabilityTestPersister>,
) -> (InstantReconciliationContext, AssetLockProof) {
    let ctx = instant_reconciliation_context_with(
        Arc::clone(persister) as Arc<dyn PlatformWalletPersistence>
    )
    .await;
    let chain_proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point: ctx.out_point,
    });
    (ctx, chain_proof)
}

async fn tracked_lock(ctx: &InstantReconciliationContext) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn should_roll_back_a_recovered_lock_another_flush_dropped() {
    let persister = Arc::new(DurabilityTestPersister::buffered(
        PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
    ));
    let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
    persister.answer_flushes_with(FlushAnswer::FindsTheBufferDropped);

    let dropped = ctx
        .manager
        .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
        .await;

    assert_matches!(dropped, Err(PlatformWalletError::Persistence(_)));
    let lock = tracked_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
    assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
}

#[tokio::test]
async fn should_roll_back_a_recovered_lock_whose_flush_failed_for_good() {
    let persister = Arc::new(DurabilityTestPersister::buffered(
        PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
    ));
    let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
    persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));

    let failed = ctx
        .manager
        .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
        .await;

    assert_matches!(failed, Err(PlatformWalletError::Persistence(_)));
    assert_eq!(
        tracked_lock(&ctx).await.status,
        AssetLockStatus::InstantSendLocked
    );
}

#[tokio::test]
async fn should_keep_a_recovered_lock_after_a_transient_flush_failure() {
    let persister = Arc::new(DurabilityTestPersister::buffered(
        PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
    ));
    let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
    persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Transient));

    let failed = ctx
        .manager
        .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof.clone())
        .await;

    assert_matches!(failed, Err(PlatformWalletError::Persistence(_)));
    let lock = tracked_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(lock.proof, Some(chain_proof));
}

#[tokio::test]
async fn should_roll_back_a_recovered_lock_refused_before_staging() {
    let persister = Arc::new(DurabilityTestPersister::one_step(
        PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
    ));
    let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
    persister.refuse_before_staging_with(PersistenceErrorKind::Transient);

    let refused = ctx
        .manager
        .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
        .await;

    assert_matches!(refused, Err(PlatformWalletError::Persistence(_)));
    let lock = tracked_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
    assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
}

#[tokio::test]
async fn should_notify_the_host_and_keep_the_lock_when_the_store_commits_inline() {
    let persister = Arc::new(DurabilityTestPersister::inline(
        PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
    ));
    let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
    let flushes_before = persister.flush_count();
    persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));

    let notified = ctx
        .manager
        .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
        .await;

    assert_matches!(notified, Err(PlatformWalletError::Persistence(_)));
    assert_eq!(persister.flush_count(), flushes_before + 1);
    assert_eq!(
        tracked_lock(&ctx).await.status,
        AssetLockStatus::RecoveredFromChain
    );
}

fn already_consumed_error(out_point: OutPoint) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            out_point.txid,
            out_point.vout as usize,
        )
        .into(),
    )))
}

#[tokio::test]
async fn should_name_no_lock_after_platform_evidence_of_a_spend() {
    let ctx = instant_reconciliation_context_with(Arc::new(FailingLookupPersister)).await;
    let chain_proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point: ctx.out_point,
    });
    let unrecorded = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &chain_proof,
            None,
        )
        .await
        .unwrap_err();
    assert_matches!(
        unrecorded.dispatched_source(),
        PlatformWalletError::Persistence(_)
    );
    let unconfirmed = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::Generic("no proof".into()),
            ))),
            &ctx.out_point,
            &chain_proof,
            None,
        )
        .await
        .unwrap_err();

    for error in [unrecorded, unconfirmed] {
        let rendered = format!("{error:?}");
        let seam = ctx
            .manager
            .funded_lock_error(error, Some(ctx.out_point))
            .await;
        assert_eq!(
            seam.payment_delivery(),
            crate::PaymentDelivery::MaybeSent,
            "{rendered}"
        );
        assert_eq!(seam.held_asset_lock(), None, "{rendered}");
    }
}

async fn assert_downgraded_to_already_consumed(ctx: &InstantReconciliationContext) {
    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.instant_proof,
            None,
        )
        .await
        .expect_err("an already-consumed report always ends as a typed error");

    assert_matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point);

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
    assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
}

#[tokio::test(start_paused = true)]
async fn already_consumed_reconciliation_terminates_without_a_chainlock() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let ctx = instant_reconciliation_context().await;

    {
        let record = TransactionRecord::new(
            ctx.transaction.clone(),
            fixtures::BIP44,
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        let mut wm = ctx.wallet_manager.write().await;
        wm.info_mut(&ctx.wallet_id)
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(ctx.out_point.txid, record);
    }

    let promotion_err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
        .await
        .unwrap_err();
    assert_matches!(
            promotion_err,
            PlatformWalletError::FinalityTimeout(actual) if actual == ctx.out_point);

    assert_downgraded_to_already_consumed(&ctx).await;
}

#[tokio::test(start_paused = true)]
async fn already_consumed_reconciliation_downgrades_non_timeout_promotion_failure() {
    let ctx = instant_reconciliation_context_with(Arc::new(FailingLookupPersister)).await;

    let promotion_err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
        .await
        .unwrap_err();
    assert_matches!(promotion_err, PlatformWalletError::AssetLockProofWait(_));

    assert_downgraded_to_already_consumed(&ctx).await;
}
