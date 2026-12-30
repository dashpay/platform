use super::*;
use crate::test_support::signing::wallet_with_signing_keys_on;
use crate::test_support::RecordingPersister;
use crate::write_evidence::test_waits::full_wait;

use crate::PaymentDelivery;

use crate::{
    changeset::IdentityKeyDerivationIndices,
    error::is_instant_lock_timeout,
    test_support::prelude::*,
    wallet::{
        asset_lock::tracked::{AssetLockStatus, TrackedAssetLock},
        identity::network::new_identity_keys,
    },
};

use dashcore::{BlockHash, InstantLock, Txid};
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::TransactionType;

use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;
use std::sync::Mutex;
use zeroize::Zeroizing;

/// Refuses every changeset that carries an identity and records the rest.
#[derive(Default)]
struct IdentityRefusingStore(Mutex<Vec<PlatformWalletChangeSet>>);

impl PlatformWalletPersistence for IdentityRefusingStore {
    fn store(
        &self,
        _: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if changeset.identities.is_some() || changeset.identity_keys.is_some() {
            return Err(PersistenceError::backend("identity rows refused"));
        }
        self.0.lock().unwrap().push(changeset);
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[tokio::test]
async fn should_consume_the_asset_lock_when_the_accepted_identity_cannot_be_stored() {
    let store = Arc::new(IdentityRefusingStore::default());
    let wallet = wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), store.clone()).await;
    let wallet = wallet.identity();
    let transaction = fixtures::transaction(3, vec![], vec![]);
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.core.wallet_id);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 1,
                amount: 10_000,
                status: AssetLockStatus::ChainLocked,
                proof: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
            },
        );
    }
    let identity = fixtures::identity(Identifier::from([0xA1; 32]), BTreeMap::new());
    store.0.lock().unwrap().clear();

    wallet
        .finish_accepted_registration(&identity, 1, Some(out_point), None, None)
        .await;

    let wm = wallet.core.wallet_manager.read().await;
    let info = wm.info(&wallet.core.wallet_id);
    assert!(info.identity_manager.identity(&identity.id()).is_some());
    assert_eq!(
        info.tracked_asset_locks[&out_point].status,
        AssetLockStatus::Consumed
    );
    let stored = store.0.lock().unwrap();
    let consumed = stored
        .iter()
        .filter_map(|changeset| changeset.asset_locks.as_ref())
        .find_map(|locks| locks.asset_locks.get(&out_point))
        .unwrap();
    assert_eq!(consumed.status, AssetLockStatus::Consumed);
}

/// What the wait for the identity create established reaches the caller whole, beside the
/// identity at its slot, and the identity is in the wallet.
#[tokio::test]
async fn should_return_the_evidence_of_an_asset_lock_registrations_wait() {
    let wallet =
        wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), Arc::new(NoPlatformPersistence))
            .await;
    let identity = fixtures::identity(Identifier::from([0xA1; 32]), BTreeMap::new());

    let registered = wallet
        .identity()
        .settle_accepted_registration(full_wait(identity.clone()), 1, None, None, None)
        .await;

    assert_eq!(
        registered.value,
        RegisteredAtSlot {
            identity: identity.clone(),
            identity_index: 1,
        }
    );
    assert_eq!(
        registered.evidence,
        WriteEvidence::waited(WriteStep::IdentityCreate, full_wait(()))
    );
    assert!(wallet.managed_identity_ids().await.contains(&identity.id()));
}

use crate::test_support::{
    funded_wallet_manager, platform_wallet_in, platform_wallet_with_sdk, WalletSigner,
};

use crate::wallet::platform_wallet::PlatformWallet;

use key_wallet::account::account_type::StandardAccountType;

/// A funded wallet over a mock SDK whose identity fetch for `id` answers
/// `answer` (`None`: Platform does not know it).
async fn wallet_where_platform_answers(
    id: Identifier,
    answer: Option<Identity>,
) -> (PlatformWallet, WalletSigner) {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let network = {
        let wm = wallet_manager.read().await;
        wm.get_wallet_and_info(&wallet_id).unwrap().0.network
    };
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(network)
        .with_version(dpp::version::PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    sdk.mock()
        .expect_fetch(id, answer)
        .await
        .expect("identity expectation");
    (
        platform_wallet_with_sdk(wallet_manager, wallet_id, sdk).await,
        signer,
    )
}

/// Track a proof-less lock of `funding_type` recording `recorded`.
async fn track_lock(
    wallet: &PlatformWallet,
    vout: u32,
    funding_type: AssetLockFundingType,
    recorded: Option<Identifier>,
) -> OutPoint {
    let transaction = dashcore::Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let out_point = OutPoint::new(Txid::from([0x61u8; 32]), vout);
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .insert(
            out_point,
            TrackedAssetLock {
                platform_address_recipients: None,
                operation_id: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::Broadcast,
                proof: None,
                shielded_recipient: None,
                identity_recipient: recorded,
                minimum_recipient_credits: None,
            },
        );
    out_point
}

/// An identity Platform does not know is refused before any lock is
/// built: nothing is tracked afterwards.
#[tokio::test]
async fn should_refuse_an_external_top_up_of_an_identity_platform_does_not_know() {
    let unknown = Identifier::from([0x62u8; 32]);
    let (wallet, signer) = wallet_where_platform_answers(unknown, None).await;
    let built = std::sync::Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| built.lock().unwrap().push(out_point);

    let result = wallet
        .identity()
        .top_up_external_identity_with_funding(
            &unknown,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            &signer,
            None,
            Some(&observer),
        )
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::IdentityNotFound(id)) if id == unknown),
        "{result:?}"
    );
    assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
    assert!(
        built.lock().unwrap().is_empty(),
        "nothing was built, so no outpoint is reported"
    );
}

/// A lookup Platform cannot answer (here the mock has no answer for the
/// identity) is the not-sent lookup failure, not the SDK's error, on both
/// the external top-up and the assignment: nothing is built or assigned,
/// so the call may be retried as it is.
#[tokio::test]
async fn should_report_a_failed_identity_lookup_before_building_or_assigning() {
    let answered = Identifier::from([0x63u8; 32]);
    let target = Identifier::from([0x64u8; 32]);
    let (wallet, signer) = wallet_where_platform_answers(answered, None).await;
    let out_point = track_lock(
        &wallet,
        0,
        AssetLockFundingType::IdentityTopUpNotBound,
        None,
    )
    .await;

    let top_up = wallet
        .identity()
        .top_up_external_identity_with_funding(
            &target,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            &signer,
            None,
            None,
        )
        .await;
    let assign = wallet
        .identity()
        .assign_identity_top_up_recipient(&out_point, &target, false)
        .await;

    assert!(
        matches!(&top_up, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
                if *identity_id == target),
        "{top_up:?}"
    );
    assert!(
        matches!(&assign, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
                if *identity_id == target),
        "{assign:?}"
    );
    let tracked = wallet.asset_locks().list_tracked_locks().await;
    assert_eq!(tracked.len(), 1, "only the pre-tracked lock exists");
    assert!(tracked[0].is_unassigned_identity_top_up());
}

/// A known identity is still refused before any lock is built when the
/// host's persister cannot keep the lock's recipient across a restart.
#[tokio::test]
async fn should_refuse_an_external_top_up_a_persister_cannot_record() {
    let known = Identifier::from([0x64u8; 32]);
    let identity = Identity::V0(IdentityV0 {
        id: known,
        public_keys: BTreeMap::new(),
        balance: 5,
        revision: 0,
    });
    let (wallet, signer) = wallet_where_platform_answers(known, Some(identity)).await;

    let result = wallet
        .identity()
        .top_up_external_identity_with_funding(
            &known,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            &signer,
            None,
            None,
        )
        .await;

    let error = result.expect_err("the persister cannot record the recipient");
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::Persistence(message)
                if message.contains("asset_lock_identity_recipients")),
        "{error:?}"
    );
    // Nothing was built, so nothing was sent: never "maybe sent".
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
}

/// The managed top-up of a tracked lock names the lock as held when the
/// identity lookup fails: the lock went out before this call, so the
/// failure is never `NotSent`.
#[tokio::test]
async fn should_hold_a_tracked_lock_when_a_managed_top_up_cannot_find_its_identity() {
    let unknown = Identifier::from([0x67u8; 32]);
    let (wallet, signer) = wallet_where_platform_answers(unknown, None).await;
    let lock = track_lock(&wallet, 7, AssetLockFundingType::IdentityTopUp, None).await;

    let error = wallet
        .identity()
        .top_up_identity_with_funding(
            &unknown,
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock,
                consume_invitation_voucher: false,
            },
            &signer,
            None,
        )
        .await
        .expect_err("the wallet does not hold the identity");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityNotFound(id) if *id == unknown
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(lock));
}

/// The external top-up hands the built lock's outpoint to `on_built`, so
/// a caller can tell "nothing was built" from "this lock was built" and
/// resume that lock instead of paying the identity again. Here the
/// unstarted SPV client rejects the broadcast: the observer saw the lock,
/// and the definite rejection removed it again.
#[tokio::test]
async fn should_report_the_built_lock_of_an_external_top_up_to_on_built() {
    let known = Identifier::from([0x67u8; 32]);
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let network = {
        let wm = wallet_manager.read().await;
        wm.get_wallet_and_info(&wallet_id).unwrap().0.network
    };
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(network)
        .with_version(dpp::version::PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    sdk.mock()
        .expect_fetch(
            known,
            Some(Identity::V0(IdentityV0 {
                id: known,
                public_keys: BTreeMap::new(),
                balance: 5,
                revision: 0,
            })),
        )
        .await
        .expect("identity expectation");
    let wallet = crate::test_support::platform_wallet_with_sdk_and_persister(
        wallet_manager,
        wallet_id,
        sdk,
        std::sync::Arc::new(
            RecordingPersister::default()
                .attesting(crate::changeset::PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP),
        ),
    )
    .await;
    let built = std::sync::Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| built.lock().unwrap().push(out_point);

    let result = wallet
        .identity()
        .top_up_external_identity_with_funding(
            &known,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            &signer,
            None,
            Some(&observer),
        )
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "{result:?}"
    );
    let built = built.into_inner().unwrap();
    assert_eq!(built.len(), 1, "the built lock is reported once");
    assert_ne!(built[0], OutPoint::null());
    assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
}

/// A new top-up lock below the minimum is refused on both routes before
/// the identity is looked up or anything is built.
#[tokio::test]
async fn should_refuse_a_top_up_below_the_minimum_on_both_routes() {
    let id = Identifier::from([0x65u8; 32]);
    // No fetch expectation: reaching Platform would fail differently.
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let wallet = platform_wallet_in(wallet_manager, wallet_id).await;
    let below = min_top_up_duffs().unwrap() - 1;
    let funding = || AssetLockFunding::FromWalletBalance {
        amount_duffs: below,
        account_index: 0,
        max_fee_duffs: None,
    };
    let identity = wallet.identity();
    for result in [
        identity
            .top_up_identity_with_funding(&id, funding(), &signer, None)
            .await,
        identity
            .top_up_external_identity_with_funding(&id, funding(), &signer, None, None)
            .await,
    ] {
        assert!(
            matches!(result, Err(PlatformWalletError::InvalidParameter(_))),
            "{result:?}"
        );
    }
    assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
}

/// A drain cannot build a top-up lock below the minimum either: its floor
/// is raised to [`min_top_up_duffs`], a higher floor is kept, and an amount
/// at the minimum passes unchanged.
#[test]
fn should_hold_every_new_top_up_funding_to_the_minimum() {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;
    use key_wallet::ChildIndex;

    let min = min_top_up_duffs().unwrap();
    let drain = |minimum_lock_duffs| AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs,
    };
    let floor_of = |funding| match apply_top_up_minimum(funding) {
        Ok(AssetLockFunding::DrainAccountBalance {
            minimum_lock_duffs, ..
        }) => minimum_lock_duffs,
        other => panic!("a drain stays a drain: {other:?}"),
    };
    assert_eq!(floor_of(drain(None)), Some(min));
    assert_eq!(floor_of(drain(Some(1))), Some(min));
    assert_eq!(floor_of(drain(Some(min + 1))), Some(min + 1));
    assert!(matches!(
        apply_top_up_minimum(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: min,
                account_index: 0,
                max_fee_duffs: None,
            },
        ),
        Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. })
            if amount_duffs == min
    ));
}

/// A top-up's proved balance lands on the identity when this wallet holds
/// it, on either route; an identity it does not hold is left alone.
#[tokio::test]
async fn should_record_a_top_up_balance_on_an_identity_the_wallet_holds() {
    let (wallet_manager, wallet_id, _generation, _signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let wallet = platform_wallet_in(wallet_manager, wallet_id).await;
    let own = Identifier::from([0x67u8; 32]);
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity_unstored(
                Identity::V0(IdentityV0 {
                    id: own,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                wallet.wallet_id(),
            )
            .unwrap();
    }

    let reported = wallet
        .identity()
        .record_core_top_up_balance(&own, 7_000_000, ResponseMetadata::default())
        .await;
    assert_eq!(reported, 7_000_000);
    let wm = wallet.identity().core.wallet_manager.read().await;
    let identities = &wm
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .identity_manager;
    assert_eq!(
        identities.identity(&own).unwrap().identity.balance(),
        7_000_000
    );
    drop(wm);

    let stranger = Identifier::from([0x68u8; 32]);
    assert_eq!(
        wallet
            .identity()
            .record_core_top_up_balance(&stranger, 5, ResponseMetadata::default())
            .await,
        5
    );
}

/// What a Core-funded top-up's wait established reaches the caller whole, beside the proved
/// balance, which is stored on an identity the wallet holds.
#[tokio::test]
async fn should_return_the_evidence_of_a_core_funded_top_ups_wait() {
    let own = Identifier::default();
    let wallet =
        wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), Arc::new(NoPlatformPersistence))
            .await;

    let topped_up = wallet
        .identity()
        .settle_core_top_up(&own, full_wait(7_000_000))
        .await;

    assert_eq!(topped_up.value, (7_000_000, 7_000_000));
    assert_eq!(
        topped_up.evidence,
        WriteEvidence::waited(WriteStep::IdentityTopUp, full_wait(()))
    );
    assert_eq!(wallet.managed_balance(&own).await, 7_000_000);
}

/// An assignment is permanent, so an identity Platform does not know is
/// refused before anything is recorded: the lock stays unassigned.
#[tokio::test]
async fn should_refuse_to_assign_an_identity_platform_does_not_know() {
    let unknown = Identifier::from([0x66u8; 32]);
    let (wallet, _signer) = wallet_where_platform_answers(unknown, None).await;
    let out_point = track_lock(
        &wallet,
        0,
        AssetLockFundingType::IdentityTopUpNotBound,
        None,
    )
    .await;

    let result = wallet
        .identity()
        .assign_identity_top_up_recipient(&out_point, &unknown, false)
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::IdentityNotFound(id)) if id == unknown),
        "{result:?}"
    );
    let tracked = wallet.asset_locks().list_tracked_locks().await;
    assert!(tracked[0].is_unassigned_identity_top_up());
}

/// The recipient is someone else's identity: that its owner gave it more keys than a plain
/// fetch returns does not stop a lock from paying it.
#[tokio::test]
async fn should_find_an_identity_to_pay_that_holds_more_keys_than_a_plain_fetch_returns() {
    use dash_sdk::platform::types::identity_with_keys::WHOLE_IDENTITY_MAX_KEYS;
    use dash_sdk::platform::Fetch;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;

    let recipient = Identifier::from([0x6au8; 32]);
    let public_keys = (0..=WHOLE_IDENTITY_MAX_KEYS as KeyID)
        .map(|id| {
            let key = IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: dpp::identity::KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: vec![2; 33].into(),
                disabled_at: None,
            };
            (id, key.into())
        })
        .collect();
    let identity: Identity = dpp::identity::v0::IdentityV0 {
        id: recipient,
        public_keys,
        balance: 7,
        revision: 1,
    }
    .into();
    let (wallet, _signer) = wallet_where_platform_answers(recipient, Some(identity.clone())).await;
    let wallet = wallet.identity();
    assert!(
        Identity::fetch(&wallet.core.sdk, recipient).await.is_err(),
        "the plain fetch refuses it"
    );
    assert_eq!(
        wallet
            .fetch_identity_to_pay(&recipient)
            .await
            .expect("the recipient is found"),
        identity
    );
}

/// The resume names no identity: it pays the one the lock recorded (or,
/// for a bound lock, the wallet's identity at its index), or nobody. A
/// lock that is not a top-up, a bound lock whose identity is not loaded,
/// and an unbound lock recording no identity are refused; a recorded identity this wallet does not manage takes the
/// external route (here Platform does not know it, so nothing is paid).
/// Every refused lock stays tracked.
#[tokio::test]
async fn should_resume_a_top_up_lock_only_to_the_identity_it_pays() {
    let recorded = Identifier::from([0x63u8; 32]);
    let (wallet, signer) = wallet_where_platform_answers(recorded, None).await;
    let resume = |out_point| {
        wallet
            .identity()
            .resume_identity_top_up_to_recorded_recipient(out_point, &signer, None)
    };

    let missing = OutPoint::new(Txid::from([0x60u8; 32]), 0);
    assert!(matches!(
        resume(missing).await,
        Err(PlatformWalletError::AssetLockNotTracked(o)) if o == missing
    ));

    let registration =
        track_lock(&wallet, 4, AssetLockFundingType::IdentityRegistration, None).await;
    assert!(matches!(
        resume(registration).await,
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    ));

    // A bound lock pays the wallet's identity at its index: none is
    // loaded at index 0, so nothing is paid.
    let bound = track_lock(&wallet, 0, AssetLockFundingType::IdentityTopUp, None).await;
    assert!(matches!(
        resume(bound).await,
        Err(PlatformWalletError::AssetLockIdentityNotLoaded { out_point, identity_index: 0 })
            if out_point == bound
    ));
    let error = resume(bound).await.expect_err("no identity at index 0");
    assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(bound));
    // Recovered from the chain, Platform may already have used it: still
    // not loaded, but no longer held for a resume.
    wallet
        .identity()
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get_mut(&bound)
        .unwrap()
        .status = AssetLockStatus::RecoveredFromChain;
    let error = resume(bound).await.expect_err("no identity at index 0");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockIdentityNotLoaded { out_point, .. } if *out_point == bound
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());
    // Once consumed it is spent whether or not its identity is loaded
    // (a removed identity leaves its consumed lock tracked): never
    // offered as a lock to resume.
    let bound_consumed = track_lock(&wallet, 6, AssetLockFundingType::IdentityTopUp, None).await;
    wallet
        .identity()
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get_mut(&bound_consumed)
        .unwrap()
        .status = AssetLockStatus::Consumed;
    assert!(matches!(
        resume(bound_consumed).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(o)) if o == bound_consumed
    ));
    // With an identity loaded at the lock's index, the lock resolves to
    // it and takes the managed route, which refuses a consumed lock.
    let own = Identifier::from([0x64u8; 32]);
    let bound_to_own = track_lock(&wallet, 5, AssetLockFundingType::IdentityTopUp, None).await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        info.identity_manager
            .add_identity_unstored(
                Identity::V0(IdentityV0 {
                    id: own,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                3,
                wallet.wallet_id(),
            )
            .unwrap();
        let lock = info.tracked_asset_locks.get_mut(&bound_to_own).unwrap();
        lock.identity_index = 3;
        lock.status = AssetLockStatus::Consumed;
    }
    assert!(matches!(
        resume(bound_to_own).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(o)) if o == bound_to_own
    ));

    let unassigned = track_lock(
        &wallet,
        1,
        AssetLockFundingType::IdentityTopUpNotBound,
        None,
    )
    .await;
    assert!(matches!(
        resume(unassigned).await,
        Err(PlatformWalletError::AssetLockRecipientUnknown(o)) if o == unassigned
    ));
    // Once consumed it pays no one: that is the answer, not the missing
    // recipient, as listing and assignment already say.
    wallet
        .identity()
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get_mut(&unassigned)
        .unwrap()
        .status = AssetLockStatus::Consumed;
    assert!(matches!(
        resume(unassigned).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(o)) if o == unassigned
    ));

    let external = track_lock(
        &wallet,
        2,
        AssetLockFundingType::IdentityTopUpNotBound,
        Some(recorded),
    )
    .await;
    // The lookup runs after the lock went out, so its failure names
    // the lock as held: the payment goes on by resuming it.
    let error = resume(external)
        .await
        .expect_err("Platform does not know it");
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::IdentityNotFound(id) if *id == recorded),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(external)
    );
    // Recovered from the chain, the lock is no longer one a resume takes
    // on, and Platform may already have used it: the failed lookup is
    // `MaybeSent` and names no lock, never a retryable `NotSent`.
    wallet
        .identity()
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get_mut(&external)
        .unwrap()
        .status = AssetLockStatus::RecoveredFromChain;
    let error = resume(external)
        .await
        .expect_err("Platform does not know it");
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::IdentityNotFound(id) if *id == recorded),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());

    assert_eq!(wallet.asset_locks().list_tracked_locks().await.len(), 6);
}

/// An existing lock recording another identity is refused, and is named
/// as held only while a resume can take it on: recovered from the chain,
/// Platform may already have used it, so the refusal names no lock.
#[tokio::test]
async fn should_name_a_mismatched_lock_as_held_only_while_it_is_resumable() {
    let requested = Identifier::from([0x65u8; 32]);
    let recorded = Identifier::from([0x66u8; 32]);
    let known = Identity::V0(IdentityV0 {
        id: requested,
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let (wallet, signer) = wallet_where_platform_answers(requested, Some(known)).await;
    let lock = track_lock(
        &wallet,
        7,
        AssetLockFundingType::IdentityTopUpNotBound,
        Some(recorded),
    )
    .await;
    let top_up = || {
        wallet.identity().top_up_external_identity_with_funding(
            &requested,
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock,
                consume_invitation_voucher: false,
            },
            &signer,
            None,
            None,
        )
    };

    let error = top_up().await.expect_err("the lock pays another identity");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockIdentityRecipientMismatch { out_point, .. }
                if *out_point == lock
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(lock));

    wallet
        .identity()
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get_mut(&lock)
        .unwrap()
        .status = AssetLockStatus::RecoveredFromChain;
    let error = top_up().await.expect_err("the lock pays another identity");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockIdentityRecipientMismatch { out_point, .. }
                if *out_point == lock
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

const WALLET_SEED: [u8; 64] = [7; 64];

fn stored_breadcrumb(
    store: &RecordingPersister,
    identity_id: Identifier,
    key_id: u32,
) -> Option<IdentityKeyDerivationIndices> {
    store
        .stored_changesets()
        .iter()
        .rev()
        .find_map(|changeset| {
            changeset
                .identity_keys
                .as_ref()?
                .upserts
                .get(&(identity_id, key_id))
        })
        .unwrap()
        .derivation_indices
}

#[tokio::test]
async fn should_give_the_post_quantum_keys_of_an_accepted_identity_checked_breadcrumbs() {
    const IDENTITY_INDEX: u32 = 1;
    for with_seed in [true, false] {
        let store = Arc::new(RecordingPersister::default());
        let wallet = wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), store.clone()).await;
        let wallet = wallet.identity();
        let keys = new_identity_keys(
            &WALLET_SEED,
            wallet.core.sdk.network,
            IDENTITY_INDEX,
            PlatformVersion::latest().protocol_version,
        )
        .unwrap()
        .keys;
        assert!(keys
            .iter()
            .all(|key| key.key.key_type() != KeyType::ECDSA_SECP256K1));
        let identity = fixtures::identity(
            Identifier::from([0xB2; 32]),
            keys.iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
        );
        let resolve = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new(WALLET_SEED)) };
        store.clear_stored();

        wallet
            .finish_accepted_registration(
                &identity,
                IDENTITY_INDEX,
                None,
                with_seed.then_some(&resolve as IdentityKeySeedResolver<'_>),
                None,
            )
            .await;

        for key in &keys {
            let key_id = key.key.id();
            let expected = with_seed.then_some(IdentityKeyDerivationIndices {
                identity_index: IDENTITY_INDEX,
                key_index: key_id,
            });
            assert_eq!(
                stored_breadcrumb(&store, identity.id(), key_id),
                expected,
                "key {key_id}, with seed: {with_seed}"
            );
        }
    }
}

#[tokio::test]
async fn should_give_no_breadcrumb_to_a_post_quantum_key_another_seed_derived() {
    const IDENTITY_INDEX: u32 = 1;
    let store = Arc::new(RecordingPersister::default());
    let wallet = wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), store.clone()).await;
    let wallet = wallet.identity();
    let keys = new_identity_keys(
        &[0x33; 64],
        wallet.core.sdk.network,
        IDENTITY_INDEX,
        PlatformVersion::latest().protocol_version,
    )
    .unwrap()
    .keys;
    let identity = fixtures::identity(
        Identifier::from([0xB3; 32]),
        keys.iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
    );
    let resolve = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new(WALLET_SEED)) };

    wallet
        .finish_accepted_registration(&identity, IDENTITY_INDEX, None, Some(&resolve), None)
        .await;

    for key in &keys {
        assert_eq!(stored_breadcrumb(&store, identity.id(), key.key.id()), None);
    }
}

#[tokio::test]
async fn should_give_no_breadcrumb_from_the_seed_of_another_wallet() {
    const IDENTITY_INDEX: u32 = 1;
    const OTHER_WALLET_SEED: [u8; 64] = [0x33; 64];
    let store = Arc::new(RecordingPersister::default());
    let wallet = wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), store.clone()).await;
    let wallet = wallet.identity();
    let keys = new_identity_keys(
        &OTHER_WALLET_SEED,
        wallet.core.sdk.network,
        IDENTITY_INDEX,
        PlatformVersion::latest().protocol_version,
    )
    .unwrap()
    .keys;
    let identity = fixtures::identity(
        Identifier::from([0xB4; 32]),
        keys.iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
    );
    let resolve = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new(OTHER_WALLET_SEED)) };

    wallet
        .finish_accepted_registration(&identity, IDENTITY_INDEX, None, Some(&resolve), None)
        .await;

    {
        let wm = wallet.core.wallet_manager.read().await;
        let info = wm.info(&wallet.core.wallet_id);
        assert!(info.identity_manager.identity(&identity.id()).is_some());
    }
    for key in &keys {
        assert_eq!(stored_breadcrumb(&store, identity.id(), key.key.id()), None);
    }
}

#[tokio::test(start_paused = true)]
async fn should_upgrade_a_large_instant_registration_proof_before_submission() {
    let version = PlatformVersion::latest();
    let keys = new_identity_keys(&[0x5A; 64], Network::Testnet, 0, version.protocol_version)
        .unwrap()
        .keys;
    let keys: Vec<_> = keys.into_iter().map(|key| key.key).collect();
    let amount = IdentityCreateTransition::estimated_funding_for_keys(&keys, 0, version)
        .unwrap()
        .div_ceil(CREDITS_PER_DUFF);
    let (manager, id, _, signer) = fixtures::funded_bip44().await;
    let wallet = platform_wallet_in(manager.clone(), id).await;
    let (mut transaction, _) = wallet
        .asset_locks()
        .build_asset_lock_transaction(
            amount,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();
    let input = transaction.input[0].clone();
    transaction.input = (0..50)
        .map(|index| {
            let mut input = input.clone();
            input.previous_output.vout = index;
            input
        })
        .collect();
    let out_point = OutPoint::new(transaction.txid(), 0);
    let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock {
            inputs: InstantLock::lock_inputs(&transaction),
            txid: out_point.txid,
            ..Default::default()
        },
        transaction.clone(),
        0,
    ));
    let bytes = instant.serialized_len_in_state_transition().unwrap() as u64;
    assert!(bytes > 8_000);
    assert!(
        amount * CREDITS_PER_DUFF
            < IdentityCreateTransition::estimated_funding_for_keys_with_proof_bytes(
                &keys, bytes, 0, version
            )
            .unwrap()
    );
    {
        let mut wm = manager.write().await;
        let info = wm.info_mut(&id);
        let record = TransactionRecord::new(
            transaction.clone(),
            fixtures::BIP44,
            TransactionContext::InChainLockedBlock(BlockInfo::new(120, BlockHash::all_zeros(), 0)),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            vec![],
            vec![],
            0,
        );
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(out_point.txid, record);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                platform_address_recipients: None,
                operation_id: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 0,
                amount,
                status: AssetLockStatus::InstantSendLocked,
                proof: Some(instant.clone()),
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
            },
        );
    }
    let identity = wallet.identity();
    let previous = identity
        .registration_proof(
            instant.clone(),
            keys.iter(),
            0,
            PlatformVersion::get(15).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(previous, instant);
    let proof = identity
        .registration_proof(instant, keys.iter(), 0, version)
        .await
        .unwrap();
    assert_matches!(&proof, AssetLockProof::Chain(chain) if chain.out_point == out_point && chain.core_chain_locked_height == 120);
    let wm = manager.read().await;
    let tracked = &wm.info(&id).tracked_asset_locks[&out_point];
    assert_eq!(tracked.status, AssetLockStatus::ChainLocked);
    assert_eq!(tracked.proof, Some(proof));
}

#[test]
fn should_refuse_a_new_lock_below_the_estimate_for_its_keys() {
    let latest = PlatformVersion::latest();
    let keys = new_identity_keys(&[0x5A; 64], Network::Testnet, 0, latest.protocol_version)
        .unwrap()
        .keys;
    let public_keys: Vec<IdentityPublicKey> = keys.iter().map(|key| key.key.clone()).collect();
    let minimum_duffs =
        IdentityCreateTransition::estimated_funding_for_keys(&public_keys, 0, latest)
            .unwrap()
            .div_ceil(CREDITS_PER_DUFF);
    let from_wallet = |amount_duffs| AssetLockFunding::FromWalletBalance {
        amount_duffs,
        account_index: 0,
        max_fee_duffs: None,
    };

    let refused = refuse_funding_below_the_keys_minimum(
        from_wallet(minimum_duffs - 1),
        &public_keys,
        latest.protocol_version,
        0,
    )
    .unwrap_err();
    assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs: minimum }
                if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs);
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());

    assert_matches!(
        refuse_funding_below_the_keys_minimum(
            from_wallet(minimum_duffs),
            &public_keys,
            latest.protocol_version,
            0,
        ),
        Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. }) if amount_duffs == minimum_duffs);

    for floor in [None, Some(1), Some(minimum_duffs + 7)] {
        let raised = refuse_funding_below_the_keys_minimum(
            AssetLockFunding::DrainAccountBalance {
                account: AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                minimum_lock_duffs: floor,
            },
            &public_keys,
            latest.protocol_version,
            0,
        )
        .unwrap();
        assert_matches!(
            raised,
            AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(raised), .. }
                if raised == floor.unwrap_or(0).max(minimum_duffs));
    }

    let out_point = OutPoint::new(Txid::from_byte_array([9; 32]), 0);
    assert_matches!(
        refuse_funding_below_the_keys_minimum(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            &public_keys,
            latest.protocol_version,
            0,
        ),
        Ok(AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }) if resumed == out_point);
}

#[test]
fn should_hold_a_lock_to_the_minimum_its_fee_increase_raises() {
    const INCREASE: UserFeeIncrease = 2_000;
    let latest = PlatformVersion::latest();
    let public_keys: Vec<IdentityPublicKey> =
        new_identity_keys(&[0x5A; 64], Network::Testnet, 0, latest.protocol_version)
            .unwrap()
            .keys
            .into_iter()
            .map(|key| key.key)
            .collect();
    let minimum_at = |user_fee_increase| {
        IdentityCreateTransition::estimated_funding_for_keys(
            &public_keys,
            user_fee_increase,
            latest,
        )
        .unwrap()
        .div_ceil(CREDITS_PER_DUFF)
    };
    let default_minimum = minimum_at(0);
    let raised_minimum = minimum_at(INCREASE);
    assert!(raised_minimum > default_minimum);

    let refused = refuse_funding_below_the_keys_minimum(
        AssetLockFunding::FromWalletBalance {
            amount_duffs: default_minimum,
            account_index: 0,
            max_fee_duffs: None,
        },
        &public_keys,
        latest.protocol_version,
        INCREASE,
    )
    .unwrap_err();
    assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
                if *funding_duffs == default_minimum && *minimum_duffs == raised_minimum);
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);

    assert!(refuse_funding_below_the_keys_minimum(
        AssetLockFunding::FromWalletBalance {
            amount_duffs: raised_minimum,
            account_index: 0,
            max_fee_duffs: None,
        },
        &public_keys,
        latest.protocol_version,
        INCREASE,
    )
    .is_ok());
    assert_matches!(
        refuse_funding_below_the_keys_minimum(
            AssetLockFunding::DrainAccountBalance {
                account: AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                minimum_lock_duffs: None,
            },
            &public_keys,
            latest.protocol_version,
            INCREASE,
        ),
        Ok(AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(raised), .. })
            if raised == raised_minimum);

    let refused = refuse_a_lock_below_the_keys_minimum(
        raised_minimum - 1,
        &public_keys,
        latest.protocol_version,
        INCREASE,
    )
    .unwrap_err();
    assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { minimum_duffs, .. }
                if *minimum_duffs == raised_minimum);
    assert!(refuse_a_lock_below_the_keys_minimum(
        raised_minimum,
        &public_keys,
        latest.protocol_version,
        INCREASE,
    )
    .is_ok());
}

#[test]
fn is_instant_lock_timeout_only_matches_finality_timeout() {
    let timeout = PlatformWalletError::FinalityTimeout(OutPoint {
        txid: Txid::from([0u8; 32]),
        vout: 0,
    });
    assert!(is_instant_lock_timeout(&timeout));

    // Adjacent error shapes that share the asset-lock domain but
    // are NOT timeouts — must NOT trigger the fallback.
    let expired = PlatformWalletError::AssetLockExpired("CL not yet available".to_string());
    assert!(!is_instant_lock_timeout(&expired));

    let not_cl = PlatformWalletError::AssetLockNotChainLocked {
        message: "missing".to_string(),
        after_broadcast: false,
    };
    assert!(!is_instant_lock_timeout(&not_cl));

    let wait_err = PlatformWalletError::AssetLockProofWait("not tracked".to_string());
    assert!(!is_instant_lock_timeout(&wait_err));
}
