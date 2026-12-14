use super::super::signing_key::tests::wallet_with_signing_keys_on;
use super::*;
use crate::changeset::IdentityKeyDerivationIndices;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::is_instant_lock_timeout;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::identity::network::new_identity_keys;
use crate::wallet::platform_wallet::WalletId;
use dashcore::{Transaction, Txid};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::KeyType;
use dpp::version::PlatformVersion;
use std::sync::{Arc, Mutex};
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
    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Platform accepted the registration, so the lock is spent. A store
/// that refuses the identity must not leave the lock resumable: it is
/// consumed in memory and in what reaches the store, and the identity
/// is held for the session.
#[tokio::test]
async fn should_consume_the_asset_lock_when_the_accepted_identity_cannot_be_stored() {
    let store = Arc::new(IdentityRefusingStore::default());
    let wallet = wallet_with_signing_keys_on(
        dash_sdk::SdkBuilder::new_mock().build().unwrap(),
        store.clone(),
    )
    .await;
    let wallet = wallet.identity();
    let transaction = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id).unwrap();
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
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
            },
        );
    }
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([0xA1; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    store.0.lock().unwrap().clear();

    wallet
        .finish_accepted_registration(&identity, 1, Some(out_point), None)
        .await;

    let wm = wallet.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id).unwrap();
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
        .expect("the consumed lock reaches the store");
    assert_eq!(consumed.status, AssetLockStatus::Consumed);
}

/// Records every changeset stored.
#[derive(Default)]
struct RecordingStore(Mutex<Vec<PlatformWalletChangeSet>>);

impl PlatformWalletPersistence for RecordingStore {
    fn store(
        &self,
        _: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.lock().unwrap().push(changeset);
        Ok(())
    }
    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// The seed of the wallet `wallet_with_signing_keys_on` creates.
const WALLET_SEED: [u8; 64] = [7; 64];

/// The breadcrumb of the last row stored for `key_id` of `identity_id`.
fn stored_breadcrumb(
    store: &RecordingStore,
    identity_id: Identifier,
    key_id: u32,
) -> Option<IdentityKeyDerivationIndices> {
    store
        .0
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|changeset| {
            changeset
                .identity_keys
                .as_ref()?
                .upserts
                .get(&(identity_id, key_id))
        })
        .expect("the key is stored")
        .derivation_indices
}

/// Platform accepted a new identity registering the `ML_DSA_65` keys the wallet makes
/// at the latest protocol version. With the wallet's seed to check them against, each key
/// the wallet derives at its slot takes its breadcrumb; without it, none does, and the keys
/// are stored all the same.
#[tokio::test]
async fn should_give_the_post_quantum_keys_of_an_accepted_identity_checked_breadcrumbs() {
    const IDENTITY_INDEX: u32 = 1;
    for with_seed in [true, false] {
        let store = Arc::new(RecordingStore::default());
        let wallet = wallet_with_signing_keys_on(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            store.clone(),
        )
        .await;
        let wallet = wallet.identity();
        let keys = new_identity_keys(
            &WALLET_SEED,
            wallet.sdk.network,
            IDENTITY_INDEX,
            PlatformVersion::latest().protocol_version,
        )
        .expect("the new identity's keys")
        .keys;
        assert!(keys
            .iter()
            .all(|key| key.key.key_type() == KeyType::ML_DSA_65));
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from([0xB2; 32]),
            public_keys: keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            balance: 0,
            revision: 0,
        });
        let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
            Ok(Zeroizing::new(WALLET_SEED))
        };
        store.0.lock().unwrap().clear();

        wallet
            .finish_accepted_registration(
                &identity,
                IDENTITY_INDEX,
                None,
                with_seed.then_some(&resolve as IdentityKeySeedResolver<'_>),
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

/// A seed that is not the one the keys came from verifies none of them: no breadcrumb is
/// stored for a key the wallet cannot derive.
#[tokio::test]
async fn should_give_no_breadcrumb_to_a_post_quantum_key_another_seed_derived() {
    const IDENTITY_INDEX: u32 = 1;
    let store = Arc::new(RecordingStore::default());
    let wallet = wallet_with_signing_keys_on(
        dash_sdk::SdkBuilder::new_mock().build().unwrap(),
        store.clone(),
    )
    .await;
    let wallet = wallet.identity();
    let keys = new_identity_keys(
        &[0x33; 64],
        wallet.sdk.network,
        IDENTITY_INDEX,
        PlatformVersion::latest().protocol_version,
    )
    .expect("the new identity's keys")
    .keys;
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([0xB3; 32]),
        public_keys: keys
            .iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
        balance: 0,
        revision: 0,
    });
    let resolve =
        || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> { Ok(Zeroizing::new(WALLET_SEED)) };

    wallet
        .finish_accepted_registration(&identity, IDENTITY_INDEX, None, Some(&resolve))
        .await;

    for key in &keys {
        assert_eq!(stored_breadcrumb(&store, identity.id(), key.key.id()), None);
    }
}

/// A resolver mapped to the wrong wallet gives another wallet's seed, one that derives the
/// accepted identity's keys: it is not this wallet's, so it counts as no seed. The identity
/// is still recorded, and none of its keys takes a breadcrumb.
#[tokio::test]
async fn should_give_no_breadcrumb_from_the_seed_of_another_wallet() {
    const IDENTITY_INDEX: u32 = 1;
    const OTHER_WALLET_SEED: [u8; 64] = [0x33; 64];
    let store = Arc::new(RecordingStore::default());
    let wallet = wallet_with_signing_keys_on(
        dash_sdk::SdkBuilder::new_mock().build().unwrap(),
        store.clone(),
    )
    .await;
    let wallet = wallet.identity();
    let keys = new_identity_keys(
        &OTHER_WALLET_SEED,
        wallet.sdk.network,
        IDENTITY_INDEX,
        PlatformVersion::latest().protocol_version,
    )
    .expect("the new identity's keys")
    .keys;
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([0xB4; 32]),
        public_keys: keys
            .iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
        balance: 0,
        revision: 0,
    });
    let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
        Ok(Zeroizing::new(OTHER_WALLET_SEED))
    };

    wallet
        .finish_accepted_registration(&identity, IDENTITY_INDEX, None, Some(&resolve))
        .await;

    {
        let wm = wallet.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet.wallet_id).unwrap();
        assert!(
            info.identity_manager.identity(&identity.id()).is_some(),
            "the accepted identity is recorded"
        );
    }
    for key in &keys {
        assert_eq!(stored_breadcrumb(&store, identity.id(), key.key.id()), None);
    }
}

/// A new lock is checked against the estimate for the keys it funds, at the network's
/// version, rounded up to whole duffs: one duff below is refused, typed and before anything
/// was dispatched; the minimum itself passes. A drain's floor is raised to the minimum, and a
/// resumed lock is returned as it is.
#[test]
fn should_refuse_a_new_lock_below_the_estimate_for_its_keys() {
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

    let latest = PlatformVersion::latest();
    let keys = new_identity_keys(
        &[0x5A; 64],
        dashcore::Network::Testnet,
        0,
        latest.protocol_version,
    )
    .expect("keys")
    .keys;
    let public_keys: Vec<IdentityPublicKey> = keys.iter().map(|key| key.key.clone()).collect();
    let minimum_duffs =
        IdentityCreateTransition::estimated_funding_for_keys(&public_keys, 0, latest)
            .expect("an estimate")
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
    .expect_err("one duff short");
    assert!(
        matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs: minimum }
                if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs
        ),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());

    assert!(matches!(
        refuse_funding_below_the_keys_minimum(
            from_wallet(minimum_duffs),
            &public_keys,
            latest.protocol_version,
            0,
        ),
        Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. }) if amount_duffs == minimum_duffs
    ));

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
        .expect("a drain is not refused");
        assert!(matches!(
            raised,
            AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(raised), .. }
                if raised == floor.unwrap_or(0).max(minimum_duffs)
        ));
    }

    let out_point = OutPoint::new(Txid::from_byte_array([9; 32]), 0);
    assert!(matches!(
        refuse_funding_below_the_keys_minimum(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            &public_keys,
            latest.protocol_version,
            0,
        ),
        Ok(AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }) if resumed == out_point
    ));
}

/// A user fee increase raises what a lock must hold, as Drive raises the processing before
/// it checks the lock can pay: at 2,000 percent, the default minimum is refused before
/// anything is funded, with the raised minimum, which itself passes; a drain's floor is
/// raised to it. A resumed lock about to be relayed unproven is held to the same raised
/// minimum.
#[test]
fn should_hold_a_lock_to_the_minimum_its_fee_increase_raises() {
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

    const INCREASE: UserFeeIncrease = 2_000;
    let latest = PlatformVersion::latest();
    let public_keys: Vec<IdentityPublicKey> = new_identity_keys(
        &[0x5A; 64],
        dashcore::Network::Testnet,
        0,
        latest.protocol_version,
    )
    .expect("keys")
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
        .expect("an estimate")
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
    .expect_err("enough at default pricing, short at the increase");
    assert!(
        matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
                if *funding_duffs == default_minimum && *minimum_duffs == raised_minimum
        ),
        "{refused:?}"
    );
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
    assert!(matches!(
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
            if raised == raised_minimum
    ));

    let refused = refuse_a_lock_below_the_keys_minimum(
        raised_minimum - 1,
        &public_keys,
        latest.protocol_version,
        INCREASE,
    )
    .expect_err("a resumed lock one duff short");
    assert!(
        matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { minimum_duffs, .. }
                if *minimum_duffs == raised_minimum
        ),
        "{refused:?}"
    );
    assert!(refuse_a_lock_below_the_keys_minimum(
        raised_minimum,
        &public_keys,
        latest.protocol_version,
        INCREASE,
    )
    .is_ok());
}

/// Pins the IS-timeout discriminator: only `FinalityTimeout`
/// matches, so the IS→CL fallback arms route exactly the cases
/// we expect. Companion to `is_instant_lock_proof_invalid`
/// (which discriminates SDK errors at the Platform-rejection
/// boundary).
#[test]
fn is_instant_lock_timeout_only_matches_finality_timeout() {
    let timeout = PlatformWalletError::FinalityTimeout(OutPoint {
        txid: Txid::from([0u8; 32]),
        vout: 0,
    });
    assert!(
        is_instant_lock_timeout(&timeout),
        "FinalityTimeout must route to IS→CL fallback"
    );

    // Adjacent error shapes that share the asset-lock domain but
    // are NOT timeouts — must NOT trigger the fallback.
    let expired = PlatformWalletError::AssetLockExpired("CL not yet available".to_string());
    assert!(
        !is_instant_lock_timeout(&expired),
        "AssetLockExpired must NOT trigger IS→CL fallback \
             (the lock is already past the CL grace window)"
    );

    let not_cl = PlatformWalletError::AssetLockNotChainLocked {
        message: "missing".to_string(),
        after_broadcast: false,
    };
    assert!(
        !is_instant_lock_timeout(&not_cl),
        "AssetLockNotChainLocked must NOT trigger IS→CL fallback"
    );

    let wait_err = PlatformWalletError::AssetLockProofWait("not tracked".to_string());
    assert!(
        !is_instant_lock_timeout(&wait_err),
        "AssetLockProofWait must NOT trigger IS→CL fallback \
             (wallet-state mismatch is a hard failure)"
    );
}
