use super::*;
use key_wallet::bip32::ChildIndex;

/// A refusal of the lock's resume keeps refusing it inside a
/// payment-class wrapper, and an unrelated error does not.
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

/// One address of every type this build has.
fn every_address_type() -> [PlatformAddress; 4] {
    [
        PlatformAddress::P2pkh([1; 20]),
        PlatformAddress::P2sh([2; 20]),
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqsh([4; 32]),
    ]
}

/// The network's version can decide a request crediting an address of any type this build
/// has, whatever the SDK's version: a P2PKH or P2SH address is refused from protocol
/// version 16, and a post-quantum one exists only from 16. No address type is judged alike
/// by every version this build knows, so only a request crediting no address needs no
/// answer.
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

/// The decision under test, for a fresh lock, at an SDK at `sdk_version`, reading the
/// network's version from `network`, and whether it was asked.
async fn decide_at(
    sdk_version: &PlatformVersion,
    credited: &[&PlatformAddress],
    network: Result<u32, dash_sdk::Error>,
) -> (Result<(), PlatformWalletError>, bool) {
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

/// [`decide_at`] an SDK still at protocol version 14, as an unpinned SDK is before its
/// first proved read.
async fn decide_at_14(
    credited: &[&PlatformAddress],
    network: Result<u32, dash_sdk::Error>,
) -> (Result<(), PlatformWalletError>, bool) {
    decide_at(
        PlatformVersion::get(14).expect("protocol version 14"),
        credited,
        network,
    )
    .await
}

/// An SDK pinned at the latest protocol version admits a post-quantum address by its own
/// version, while the network it faces can still run 15, where a node cannot decode a
/// transition naming one. The network is asked all the same: an answer showing 15 refuses
/// the request with the consensus error Platform gives, and one showing 16 admits it.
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
        let refused = refused.expect_err("the network does not have the type yet");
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

/// The consensus error `refusal` carries.
fn consensus_refusal(refusal: &PlatformWalletError) -> &ConsensusError {
    match refusal.dispatched_source() {
        PlatformWalletError::Sdk(source) => source
            .consensus_error()
            .unwrap_or_else(|| panic!("expected a consensus refusal, got {refusal:?}")),
        other => panic!("expected the SDK's consensus refusal, got {other:?}"),
    }
}

/// A probe hold still covering protocol version 15 answers `network_proven_below(16)` from
/// the hold, though the epoch it proved can have ended and the network moved to 16. The
/// request's version is read from an answer obtained for it instead: one showing 16
/// refuses a P2PKH recipient before any lock is built, and one showing 15 admits it. The
/// mock SDK cannot hold one version and answer a fresh query with another, so the decision
/// is driven directly with the hold's SDK on one side and the fresh answer on the other.
#[tokio::test]
async fn should_refuse_by_a_fresh_answer_showing_16_while_a_probe_hold_covers_15() {
    let sdk = cold_mock_sdk_on_network_at(15);
    assert!(
        sdk.network_proven_below(16).await.expect("a mock answers"),
        "the hold shows the network below 16"
    );
    let p2pkh = PlatformAddress::P2pkh([1; 20]);

    let (refused, asked) = decide_at_14(&[&p2pkh], Ok(16)).await;

    assert!(asked, "the network is asked for this request");
    let refused = refused.expect_err("the fresh answer shows 16");
    assert!(
        matches!(
            consensus_refusal(&refused),
            ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(error))
                if error.address() == &p2pkh
        ),
        "{refused:?}"
    );
    let (admitted, _) = decide_at_14(&[&p2pkh], Ok(15)).await;
    admitted.expect("a fresh answer showing 15 admits it");
}

/// A post-quantum address exists from protocol version 16: on a network at 15 a node cannot
/// decode a transition naming one, so it is refused with the consensus error Platform gives,
/// naming the transition, the network's version and the first version that has the type.
/// At 16 it is admitted.
#[tokio::test]
async fn should_refuse_a_post_quantum_address_until_the_network_has_its_type() {
    for address in [
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqsh([4; 32]),
    ] {
        let from = address.initial_protocol_version();

        let (refused, asked) = decide_at_14(&[&address], Ok(from - 1)).await;

        assert!(asked, "{address}");
        let refused = refused.expect_err("the type does not exist yet");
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

/// A query for the network's version that fails refuses the request with the SDK's own
/// error, kept typed, and a version this build has no tables for refuses it too; before a
/// fresh lock both are `NotSent`.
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

    let failed = fresh.refused_before_funding(failed.expect_err("no verified answer"));
    assert_eq!(failed.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(
            failed.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(reason))
                if reason == "connection refused"
        ),
        "{failed:?}"
    );

    let latest = PlatformVersion::latest().protocol_version;
    let (unknown, _) = decide_at_14(&[&p2pkh], Ok(latest + 1)).await;
    let unknown = fresh.refused_before_funding(unknown.expect_err("no tables"));
    assert_eq!(unknown.payment_delivery(), PaymentDelivery::NotSent);
    assert!(matches!(
        unknown.dispatched_source(),
        PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
            if *network == latest + 1
    ));
}

/// The network is not asked when the request puts no Core lock on it, when the SDK's own
/// version already refuses it, or when it credits no address, whatever the SDK's version.
/// Every request crediting an address that may put a Core lock on the network is asked
/// about (see the tests above); the rule is asked at the SDK's version either way.
#[tokio::test]
async fn should_ask_the_network_only_when_a_core_lock_may_be_sent_for_a_request_crediting_an_address(
) {
    let p2pkh = PlatformAddress::P2pkh([1; 20]);
    let p2pqkh = PlatformAddress::P2pqkh([3; 32]);
    let at_latest = PlatformVersion::latest();
    let at_14 = PlatformVersion::get(14).expect("protocol version 14");
    let cases: [(&[&PlatformAddress], &PlatformVersion, bool, bool); 6] = [
        // Nothing new reaches the network: the SDK's version decides.
        (&[&p2pkh], at_14, false, false),
        (&[&p2pqkh], at_latest, false, false),
        (&[&p2pkh], at_latest, false, true),
        // The SDK's own version refuses it before anything is asked.
        (&[&p2pkh], at_latest, true, true),
        // No address for any version to refuse.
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

/// Every refusal before a fresh lock is built is `NotSent`, whatever its own class; one of a
/// resume is never `NotSent`, whatever its own class, as an earlier attempt may have sent
/// the lock.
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
            None,
            actual,
            actual_index,
            None,
        )
    };

    assert!(validate(
        AssetLockFundingType::IdentityRegistration,
        7,
        AssetLockFundingType::IdentityRegistration,
        7,
    )
    .is_ok());
    for error in [
        validate(
            AssetLockFundingType::IdentityRegistration,
            7,
            AssetLockFundingType::IdentityRegistration,
            8,
        ),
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
        assert!(matches!(
            error,
            Err(PlatformWalletError::AssetLockFundingMismatch { .. })
        ));
    }

    assert!(validate(
        AssetLockFundingType::IdentityTopUp,
        11,
        AssetLockFundingType::IdentityTopUp,
        11,
    )
    .is_ok());
    assert!(matches!(
        validate(
            AssetLockFundingType::IdentityTopUp,
            11,
            AssetLockFundingType::IdentityTopUp,
            12,
        ),
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    ));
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
                the_pair,
                "{expected:?} <- {actual:?} under the shielded-remainder authority"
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
            requested,
            AssetLockFundingType::IdentityTopUpNotBound,
            999,
            recorded,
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

// -----------------------------------------------------------------
// Reconciliation promotion-failure regressions
//
// Two tests pin the two failure shapes of the IS→CL promotion inside
// `reconcile_asset_lock_submit_result`, one per arm of the deliberate
// catch-all on its `Err` branch:
//   - `already_consumed_reconciliation_terminates_without_a_chainlock`
//     pins the BOUNDED-WAIT shape (`FinalityTimeout`);
//   - `already_consumed_reconciliation_downgrades_non_timeout_promotion_failure`
//     pins the DEGRADED-LOCAL-STATE shape (`AssetLockProofWait`, from a
//     failing record lookup).
// Each first asserts the promotion error variant DIRECTLY, so the two
// scenarios cannot silently collapse onto the same path, then asserts
// the shared downgrade outcome.
// -----------------------------------------------------------------

use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::test_support::{
    cold_mock_sdk_on_network_at, funded_wallet_manager, pinned_mock_sdk_on_network_at,
    AlwaysRejectedBroadcaster, DurabilityTestPersister, FlushAnswer, NoopTestPersister,
};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use std::cell::Cell;
use std::sync::Arc;
use tokio::sync::Notify;

/// A manager on `sdk` over a funded wallet that tracks one proofless lock, of the
/// platform-address funding type, at `status`.
struct TrackedLockContext {
    manager: AssetLockManager<AlwaysRejectedBroadcaster>,
    wallet_manager: Arc<tokio::sync::RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    out_point: OutPoint,
}

impl TrackedLockContext {
    async fn new(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Self {
        let (wallet_manager, wallet_id, generation, _signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let manager = AssetLockManager::new(
            Arc::new(sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
            generation,
        );
        let transaction = dashcore::Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet registered")
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    identity_recipient: None,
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
            .expect("the lock stays tracked")
    }
}

/// A resume relays a lock's Core transaction with no finality proof from a `Built` or a
/// `Broadcast` row whose record does not already prove the transaction final, whether or not
/// an earlier attempt sent it, so then its recorded amount is given; a lock holding a proof,
/// consumed or recovered gives none, and neither does a `Built` or `Broadcast` row whose
/// record holds the InstantSend lock.
#[tokio::test]
async fn should_give_the_amount_of_a_lock_only_while_a_resume_would_relay_it_unproven() {
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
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
        let ctx = TrackedLockContext::new(
            dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"),
            status.clone(),
        )
        .await;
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
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InstantSend(dashcore::InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            let mut wm = ctx.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&ctx.wallet_id)
                .expect("wallet must remain registered");
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(ctx.out_point.txid, record);
            let lock = info
                .tracked_asset_locks
                .get_mut(&ctx.out_point)
                .expect("the lock is tracked");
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

/// A resume may put its Core lock on the network only while its row still needs a send
/// (`Built`, `Broadcast`, whose resume broadcasts the Core transaction): then the network
/// is asked, and on one at protocol version 16 a P2PKH recipient is refused, never as
/// `NotSent` and naming no lock, with the row left as it was; on one at 15 it is admitted.
/// A resume of a lock with a proof, or of a consumed one, sends no Core transaction and is
/// left to the steps after (an SDK still at 14 admits the address by its own version).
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
                assert!(
                    matches!(
                        consensus_refusal(&refused),
                        ConsensusError::BasicError(
                            BasicError::DeprecatedPlatformAddressTypeError(error)
                        ) if error.address() == &p2pkh
                    ),
                    "{context}: {refused:?}"
                );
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

/// An SDK pinned at the latest protocol version admits a post-quantum address by its own
/// version. Before a fresh lock it asks the network all the same: on one a verified answer
/// shows at 15 the request is refused, `NotSent`, with the consensus error Platform gives;
/// on one at 16 it is admitted.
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
            let refused = result.expect_err("the network does not have the type yet");
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert!(
                matches!(
                    consensus_refusal(&refused),
                    ConsensusError::BasicError(
                        BasicError::StateTransitionNotActiveError(error)
                    ) if error.current_protocol_version() == 15
                ),
                "{refused:?}"
            );
        } else {
            result.unwrap_or_else(|error| panic!("on {network}: {error:?}"));
        }
    }
}

/// Shared fixture: a funded wallet with ONE tracked, IS-locked asset
/// lock whose effective proof is an Instant proof — the shape that
/// routes `reconcile_asset_lock_submit_result` through the
/// `upgrade_to_chain_lock_proof` promotion (a Chain proof would
/// short-circuit past it).
///
/// The built funding transaction is deliberately NOT registered as a
/// `TransactionRecord` anywhere: `build_asset_lock_transaction` only
/// reserves inputs, nothing is broadcast, and `NoopTestPersister`
/// keeps the persistence trait's `Ok(None)` record lookup. Out of the
/// box the promotion therefore fast-fails with `AssetLockProofWait`
/// ("transaction not found"); a test that wants the bounded-wait
/// `FinalityTimeout` shape instead must register a (non-chain-locked)
/// record for `transaction` first.
struct InstantReconciliationContext {
    manager: AssetLockManager<AlwaysRejectedBroadcaster>,
    wallet_manager: Arc<tokio::sync::RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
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
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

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
    use dashcore::{InstantLock, Network};
    use key_wallet::account::account_type::StandardAccountType;
    use tokio::sync::Notify;

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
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
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);

    // An INSTANT proof: this is what selects the `upgrade_to_chain_lock_proof`
    // arm. A Chain proof would short-circuit and never exercise the wait.
    let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock::default(),
        transaction.clone(),
        0,
    ));
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    identity_recipient: None,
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

/// The fixture's lock on `persister`, with a ChainLock proof of it.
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
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock")
        .clone()
}

/// A flush that succeeds over a buffer another drain emptied wrote no
/// recovery marker, and none is left to write: memory goes back to the
/// row the disk still has.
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

    assert!(matches!(dropped, Err(PlatformWalletError::Persistence(_))));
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

    assert!(matches!(failed, Err(PlatformWalletError::Persistence(_))));
    assert_eq!(
        tracked_lock(&ctx).await.status,
        AssetLockStatus::InstantSendLocked
    );
}

/// A transient failure keeps the marker buffered for a later flush, so
/// memory keeps it too.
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

    assert!(matches!(failed, Err(PlatformWalletError::Persistence(_))));
    let lock = tracked_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(lock.proof, Some(chain_proof));
}

/// A one-step store refused before staging left nothing for a later
/// commit to write, even when the refusal is transient: memory goes back
/// to the row the disk still has.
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

    assert!(matches!(refused, Err(PlatformWalletError::Persistence(_))));
    let lock = tracked_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
    assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
}

/// Where the store is the commit the flush only notifies the host: it
/// is still made, and its failure is reported without taking the marker
/// back.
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

    assert!(matches!(notified, Err(PlatformWalletError::Persistence(_))));
    assert_eq!(persister.flush_count(), flushes_before + 1);
    assert_eq!(
        tracked_lock(&ctx).await.status,
        AssetLockStatus::RecoveredFromChain
    );
}

/// The unauthenticated code-24 consensus response that puts
/// `reconcile_asset_lock_submit_result` on the reconciliation path.
fn already_consumed_error(out_point: OutPoint) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            out_point.txid,
            out_point.vout as usize,
        )
        .into(),
    )))
}

/// A matching already-consumed report whose consumption-unknown status
/// cannot be recorded (here the backend lacks the reconciliation
/// capability, so the row is left as it was) names no lock: Platform
/// answered that the lock is spent, so it is not the way on, though the
/// old row still reads as resumable. An unconfirmed submission names
/// none either: it may still spend the lock. Both stay `MaybeSent`
/// through the funded-lock seam.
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
        .expect_err("the consumption-unknown status cannot be recorded");
    assert!(
        matches!(
            unrecorded.dispatched_source(),
            PlatformWalletError::Persistence(_)
        ),
        "{unrecorded:?}"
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
        .expect_err("unconfirmed");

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

/// The downgrade outcome both promotion-failure shapes must share:
/// `reconcile_asset_lock_submit_result` (called with `None`, exactly
/// what every production call site passes) still returns the typed
/// code-24 `AssetLockAlreadyConsumed`, and the tracked row keeps what
/// it had — no ChainLock proof was obtainable, so nothing may claim
/// consumption-unknown state, and a later retry can still pick the
/// proof up.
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

    assert!(
        matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
        ),
        "a failed IS→CL promotion must DOWNGRADE to the code-24 signal the hosts \
             branch on — not propagate the promotion's own error, got {error:?}"
    );

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("lock stays tracked");
    assert_eq!(
        lock.status,
        AssetLockStatus::InstantSendLocked,
        "without a chain proof the lock must NOT be promoted to RecoveredFromChain"
    );
    assert_eq!(
        lock.proof,
        Some(ctx.instant_proof.clone()),
        "the tracked proof must be untouched by a failed promotion"
    );
}

/// Regression: the already-consumed reconciliation must TERMINATE when
/// the ChainLock it wants never arrives.
///
/// Shape: the funding transaction is present and tracked and its record
/// is registered but not in a chain-locked block, the effective proof
/// is an InstantSend proof (so the IS→CL promotion runs and dispatches
/// to `wait_for_chain_lock`), and no SPV chainlock is ever delivered.
///
/// Before the fix a `None` reconciliation timeout meant "wait forever"
/// and this future never resolved. Under FFI that is a permanently
/// pinned host thread, since every production call site is reached
/// through `runtime().block_on(...)`. The realistic trigger is
/// ordinary: a lock consumed seconds after broadcast is IS-locked but
/// not yet chain-locked (~2.5 min away), and never chain-locked at all
/// when the device is offline.
///
/// `start_paused` lets the runtime auto-advance the bounded sleep, so
/// the assertion is that the call resolves at all — and resolves as the
/// typed code-24 `AssetLockAlreadyConsumed` the hosts branch on, not as
/// the `FinalityTimeout` of the failed promotion.
#[tokio::test(start_paused = true)]
async fn already_consumed_reconciliation_terminates_without_a_chainlock() {
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let ctx = instant_reconciliation_context().await;

    // Register the funding tx's record (mempool context, NOT chain-
    // locked) under BIP44 account 0, so the promotion's record lookup
    // succeeds and the wait reads the record's own context rather than
    // only the mined-height locator.
    {
        let record = TransactionRecord::new(
            ctx.transaction.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        let mut wm = ctx.wallet_manager.write().await;
        wm.get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(ctx.out_point.txid, record);
    }

    // Pin the SCENARIO, not just the outcome: the promotion itself must
    // burn the bound and report `FinalityTimeout` (auto-advanced under
    // `start_paused`), proving this test exercises the timeout arm of
    // the reconciliation catch-all and not the fast-fail one.
    let promotion_err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
        .await
        .expect_err("no ChainLock ever arrives: the promotion must fail");
    assert!(
        matches!(
            promotion_err,
            PlatformWalletError::FinalityTimeout(actual) if actual == ctx.out_point
        ),
        "expected the promotion to time out waiting for a ChainLock, got {promotion_err:?}"
    );

    assert_downgraded_to_already_consumed(&ctx).await;
}

/// Companion regression pinning the DELIBERATE breadth of the
/// promotion's `Err` catch-all in `reconcile_asset_lock_submit_result`
/// (see the comment on that arm): a NON-timeout promotion failure must
/// be downgraded to the code-24 signal exactly like a timeout, because
/// the already-consumed classification came from Platform's
/// outpoint-matched consensus error — a failed local lookup does not
/// invalidate it, and the non-timeout failures occur precisely in the
/// degraded-local-state scenarios where the host's code-24 branch is
/// the only path that can still resolve the operation.
///
/// Shape: the lock is tracked, its transaction record is not in memory
/// (the fixture never broadcasts), and the persister's record lookup
/// fails. The promotion fails at once with `AssetLockProofWait` instead
/// of waiting. (A lookup that answers `Ok(None)` is not this shape: the
/// promotion then waits for the ChainLock through the mined-height
/// locator, and ends in `FinalityTimeout` at the bound.)
///
/// "Fixing" the catch-all to propagate everything but
/// `FinalityTimeout` turns the reconcile result below into
/// `AssetLockProofWait` and fails this test — that narrowing was
/// proposed and declined in review (finding 9237664c50df); this test
/// keeps the decision from silently regressing.
#[tokio::test(start_paused = true)]
async fn already_consumed_reconciliation_downgrades_non_timeout_promotion_failure() {
    let ctx = instant_reconciliation_context_with(Arc::new(FailingLookupPersister)).await;

    // Pin the SCENARIO first: with the record lookup failing, the
    // promotion must fail with the NON-timeout `AssetLockProofWait`
    // fast-fail. If a future fixture change made the record findable,
    // this assertion — not a silently green downgrade check — fails.
    let promotion_err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
        .await
        .expect_err("record lookup failed: the promotion must fail");
    assert!(
        matches!(promotion_err, PlatformWalletError::AssetLockProofWait(_)),
        "expected the non-timeout AssetLockProofWait fast-fail, got {promotion_err:?}"
    );

    assert_downgraded_to_already_consumed(&ctx).await;
}
