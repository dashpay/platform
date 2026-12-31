use super::*;
use crate::test_support::prelude::*;
use dpp::util::ecdsa_p384;
use dpp::{address_funds::AddressWitness, ProtocolError};
use tokio::sync::Notify;

use crate::test_support::test_platform_wallet_manager;
use crate::PaymentDelivery;

const EXPIRES_AT: TimestampMillis = 1_800_000_000_000;

/// Holds the ids of the keys it can sign with; nothing is signed in these tests.
#[derive(Debug)]
struct KeyIdSigner(Vec<KeyID>);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for KeyIdSigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic(
            "not signing in this test".to_string(),
        ))
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "not signing in this test".to_string(),
        ))
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.0.contains(&key.id())
    }
}

fn authentication_key(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(vec![id as u8; 33]),
        disabled_at: None,
    })
}

/// [`authentication_key`] as an `ECDSA_P384` key: above MEDIUM, with an expiry, a temporary
/// classical key from protocol version 16. An `ECDSA_SECP256K1` key is none: Platform still
/// takes one without an expiry.
fn p384_authentication_key(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    let mut key = authentication_key(id, security_level);
    key.set_key_type(KeyType::ECDSA_P384);
    key.set_data(
        ecdsa_p384::public_key_from_private_key(&[id as u8 + 1; 48])
            .expect("a public key")
            .into(),
    );
    key
}

fn identity() -> Identity {
    let keys = [
        authentication_key(0, SecurityLevel::MASTER),
        authentication_key(1, SecurityLevel::HIGH),
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
        p384_authentication_key(3, SecurityLevel::HIGH).with_limits(None, Some(EXPIRES_AT)),
        p384_authentication_key(4, SecurityLevel::HIGH).with_limits(Some(1_000), Some(EXPIRES_AT)),
    ];
    IdentityV0 {
        id: Identifier::from([1; 32]),
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    }
    .into()
}

fn master_signer() -> KeyIdSigner {
    KeyIdSigner(vec![0])
}

const DAY: TimestampMillis = 24 * 60 * 60 * 1000;
/// A block time the wallet proved in these tests: a day before the keys expire.
const NOW: TimestampMillis = EXPIRES_AT - DAY;

fn previewed(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    signer: &KeyIdSigner,
) -> WalletResult<IdentityKeyLimitsUpdatePreview> {
    preview_key_limits_update(
        identity,
        key_id,
        add_budget,
        expires_at,
        proved_time,
        signer,
        PlatformVersion::latest(),
    )
}

fn to_submit(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    reviewed: Option<&IdentityKeyLimitsUpdatePreview>,
    signer: &KeyIdSigner,
) -> WalletResult<IdentityKeyLimitsUpdatePreview> {
    preview_to_submit(
        identity,
        key_id,
        add_budget,
        expires_at,
        proved_time,
        reviewed,
        signer,
        PlatformVersion::latest(),
    )
}

#[test]
fn should_report_the_limits_a_key_carries_and_the_signing_key_when_no_change_is_asked() {
    let preview = previewed(&identity(), 2, None, None, None, &master_signer()).unwrap();
    assert_eq!(
        preview,
        IdentityKeyLimitsUpdatePreview {
            identity_id: Identifier::from([1; 32]),
            key_id: 2,
            signing_key_id: 0,
            current_total_budget: Some(1_000),
            current_expires_at: None,
            new_total_budget: None,
            new_expires_at: None,
        }
    );

    let preview = previewed(&identity(), 3, None, None, None, &master_signer()).unwrap();
    assert_eq!(preview.current_total_budget, None);
    assert_eq!(preview.current_expires_at, Some(EXPIRES_AT));
}

#[test]
fn should_report_the_absolute_limits_the_update_would_set() {
    let preview = previewed(
        &identity(),
        4,
        Some(500),
        Some(EXPIRES_AT + 1),
        Some(NOW),
        &master_signer(),
    )
    .unwrap();
    assert_eq!(
        preview,
        IdentityKeyLimitsUpdatePreview {
            identity_id: Identifier::from([1; 32]),
            key_id: 4,
            signing_key_id: 0,
            current_total_budget: Some(1_000),
            current_expires_at: Some(EXPIRES_AT),
            new_total_budget: Some(1_500),
            new_expires_at: Some(EXPIRES_AT + 1),
        }
    );
}

#[test]
fn should_refuse_a_key_that_cannot_be_raised() {
    let mut disabled = identity();
    disabled
        .public_keys_mut()
        .get_mut(&2)
        .unwrap()
        .set_disabled_at(1);

    for (identity, key_id, reason) in [
        (identity(), 1, "no budget and no expiry"),
        (identity(), 0, "no budget and no expiry"),
        (identity(), 9, "no key 9"),
        (disabled, 2, "disabled"),
    ] {
        let result = previewed(&identity, key_id, None, None, None, &master_signer());
        assert_matches!(
                &result,
                Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains(reason),
            "key {key_id} must be refused with `{reason}`: {result:?}");
    }
}

#[test]
fn should_refuse_a_change_that_is_not_a_raise() {
    for (key_id, add_budget, expires_at) in [
        (2, Some(0), None),
        (2, None, Some(EXPIRES_AT + 1)),
        (3, Some(10), None),
        (3, None, Some(EXPIRES_AT)),
        (4, Some(10), Some(EXPIRES_AT - 1)),
    ] {
        let result = previewed(
            &identity(),
            key_id,
            add_budget,
            expires_at,
            None,
            &master_signer(),
        );
        assert_matches!(
            result,
            Err(PlatformWalletError::InvalidIdentityData(_)),
            "key {key_id} {add_budget:?} {expires_at:?} must be refused: {result:?}"
        );
    }
}

#[test]
fn should_refuse_to_submit_an_update_that_raises_nothing() {
    let result = to_submit(&identity(), 2, None, None, None, None, &master_signer());
    assert_matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains("needs a budget to add"));
}

#[test]
fn should_submit_only_the_limits_and_signing_key_that_were_reviewed() {
    let reviewed = previewed(&identity(), 2, Some(500), None, None, &master_signer()).unwrap();
    assert_eq!(reviewed.new_total_budget, Some(1_500));

    let submitted = to_submit(
        &identity(),
        2,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &master_signer(),
    )
    .unwrap();
    assert_eq!(submitted, reviewed);

    let mut moved = identity();
    let raised = moved.public_keys()[&2]
        .clone()
        .with_limits(Some(1_200), None);
    moved.public_keys_mut().insert(2, raised);
    let result = to_submit(
        &moved,
        2,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &master_signer(),
    );
    assert_matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("changed since they were reviewed") && !message.contains("Some("));

    let mut twin = identity();
    twin.public_keys_mut().insert(
        5,
        authentication_key(5, SecurityLevel::HIGH).with_limits(Some(1_000), None),
    );
    let result = to_submit(
        &twin,
        5,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &master_signer(),
    );
    assert_matches!(&result, Err(PlatformWalletError::InvalidIdentityData(_)));

    let mut critical = identity();
    critical
        .public_keys_mut()
        .insert(5, authentication_key(5, SecurityLevel::CRITICAL));
    let result = to_submit(
        &critical,
        2,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &KeyIdSigner(vec![5]),
    );
    assert_matches!(result, Err(PlatformWalletError::InvalidIdentityData(_)));
}

#[test]
fn should_derive_the_change_a_reviewed_preview_stands_for() {
    let reviewed = previewed(
        &identity(),
        4,
        Some(500),
        Some(EXPIRES_AT + 1),
        Some(NOW),
        &master_signer(),
    )
    .unwrap();
    assert_matches!(
        reviewed_change(4, &reviewed),
        Ok((Some(500), Some(expires))) if expires == EXPIRES_AT + 1);

    let lowered = IdentityKeyLimitsUpdatePreview {
        new_total_budget: Some(10),
        ..reviewed
    };
    assert_matches!(
        reviewed_change(4, &lowered),
        Err(PlatformWalletError::InvalidIdentityData(_))
    );
}

#[test]
fn should_keep_a_later_raise_or_disable_when_a_delayed_proof_is_applied() {
    let proved =
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(1_500), Some(EXPIRES_AT));
    let mut held =
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(2_000), Some(EXPIRES_AT + 5));
    held.set_disabled_at(7);
    let merged = merge_proved_key(Some(&held), proved.clone());
    assert_eq!(merged.total_budget(), Some(2_000));
    assert_eq!(merged.expires_at(), Some(EXPIRES_AT + 5));
    assert_eq!(merged.disabled_at(), Some(7));

    let older =
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(1_000), Some(EXPIRES_AT - 5));
    let merged = merge_proved_key(Some(&older), proved.clone());
    assert_eq!(merged.total_budget(), Some(1_500));
    assert_eq!(merged.expires_at(), Some(EXPIRES_AT));
    assert_eq!(merged.disabled_at(), None);

    assert_eq!(merge_proved_key(None, proved.clone()), proved);

    let mut proved_disabled = proved.clone();
    proved_disabled.set_disabled_at(3);
    let merged = merge_proved_key(Some(&held), proved_disabled.clone());
    assert_eq!(merged.disabled_at(), Some(7));
    let mut held_earlier = held.clone();
    held_earlier.set_disabled_at(1);
    let merged = merge_proved_key(Some(&held_earlier), proved_disabled);
    assert_eq!(merged.disabled_at(), Some(3));
}

#[test]
fn should_refuse_a_change_that_leaves_the_key_expired_at_a_proved_block() {
    let proved_time = Some(EXPIRES_AT + 10);
    let signer = master_signer();

    let result = previewed(
        &identity(),
        3,
        None,
        Some(EXPIRES_AT + 5),
        proved_time,
        &signer,
    );
    assert_matches!(
            &result,
            Err(PlatformWalletError::IdentityKeysUpdateRefused(message))
                if message.contains("still be expired") && message.contains(&utc_text(EXPIRES_AT + 10)));
    let result = previewed(&identity(), 4, Some(10), None, proved_time, &signer);
    assert!(result.is_err(), "{result:?}");
    let result = to_submit(
        &identity(),
        3,
        None,
        Some(EXPIRES_AT + 5),
        proved_time,
        None,
        &signer,
    );
    assert!(result.is_err(), "{result:?}");

    let preview = previewed(
        &identity(),
        4,
        None,
        Some(EXPIRES_AT + 20),
        proved_time,
        &signer,
    )
    .unwrap();
    assert_eq!(preview.new_expires_at, Some(EXPIRES_AT + 20));
    let preview = previewed(&identity(), 3, None, None, proved_time, &signer).unwrap();
    assert_eq!(preview.current_expires_at, Some(EXPIRES_AT));
}

#[test]
fn should_refuse_a_signer_that_holds_no_key_allowed_to_raise_limits() {
    let result = previewed(
        &identity(),
        2,
        Some(10),
        None,
        None,
        &KeyIdSigner(vec![1, 4]),
    );
    assert_matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains("MASTER"));
}

/// Signs once released, after reporting that it was asked: a host signing prompt the
/// person leaves open.
#[derive(Debug)]
struct PausingSigner {
    reached: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for PausingSigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.reached.notify_one();
        self.release.notified().await;
        Ok(BinaryData::new(vec![1; 65]))
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "not signing witnesses in this test".to_string(),
        ))
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

#[tokio::test]
async fn should_refuse_a_signature_that_returns_after_the_wallet_was_removed() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let host = PausingSigner {
        reached: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
    };
    let gated = GatedSigner::new(&host, wallet.identity());
    let key = authentication_key(0, SecurityLevel::MASTER);

    let mut signing = Box::pin(gated.sign(&key, b"key limits update"));
    tokio::select! {
        signed = &mut signing => panic!("the host signed without being released: {signed:?}"),
        _ = host.reached.notified() => {}
    }
    manager.remove_wallet(&wallet_id).await.unwrap();
    host.release.notify_one();

    let signed = signing.await;
    assert!(signed.is_err(), "{signed:?}");
    assert!(gated.removed());
}

#[tokio::test]
async fn should_sign_an_update_with_the_next_key_unless_it_was_reviewed() {
    use crate::test_support::signing::{
        assert_sent_once_with_the_next_key, sdk_answering_the_identity_nonce,
        wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;

    let wallet = wallet_with_signing_keys_on(
        sdk_answering_the_identity_nonce().await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&identity_wallet.core.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .add_public_key(
                authentication_key(3, SecurityLevel::HIGH).with_limits(Some(1_000), None),
            );
    }
    let identity_wallet = wallet.identity();
    network_at_the_latest_version(identity_wallet);

    let signer = MismatchedStoredKeys::new(&[1]);
    let error = identity_wallet
        .update_identity_key_limits_with_external_signer(
            &Identifier::default(),
            3,
            Some(100),
            None,
            &signer,
            None,
        )
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);

    let reviewed = identity_wallet
        .preview_identity_key_limits_update(
            &Identifier::default(),
            3,
            Some(100),
            None,
            &MismatchedStoredKeys::new(&[]),
        )
        .await
        .unwrap();
    assert_eq!(reviewed.signing_key_id, 1);
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = identity_wallet
        .update_identity_key_limits_as_reviewed_with_external_signer(&reviewed, &signer, None)
        .await
        .unwrap_err();
    assert_eq!(signer.asked(), vec![1], "{error:?}");
}

/// A wallet at the latest protocol version whose identity holds key 4 with a budget and an expiry.
async fn wallet_with_a_limited_key() -> Arc<PlatformWallet> {
    use crate::test_support::signing::{
        sdk_answering_the_identity_nonce, wallet_with_signing_keys_on,
    };

    let sdk = sdk_answering_the_identity_nonce().await;
    sdk.mock_verified_block_time(NOW).unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&identity_wallet.core.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .add_public_key(
                authentication_key(4, SecurityLevel::HIGH)
                    .with_limits(Some(1_000), Some(EXPIRES_AT)),
            );
    }
    network_at_the_latest_version(wallet.identity());
    wallet
}

#[tokio::test]
async fn should_report_a_refused_key_limits_change_as_not_sent() {
    use crate::test_support::signing::CancelledPrompt;

    let wallet = wallet_with_a_limited_key().await;
    let wallet = wallet.identity();
    let (held, unknown) = (Identifier::default(), Identifier::from([9; 32]));
    let signer = CancelledPrompt::default();
    for (case, identity_id, key_id, add_budget, expires_at) in [
        (
            "an expiry that is not later",
            held,
            4,
            None,
            Some(EXPIRES_AT),
        ),
        ("a zero top-up", held, 4, Some(0), None),
        ("a key without limits", held, 1, Some(100), None),
        ("a key the identity does not hold", held, 9, Some(100), None),
        (
            "an identity the wallet does not hold",
            unknown,
            4,
            Some(100),
            None,
        ),
    ] {
        let previewed = wallet
            .preview_identity_key_limits_update(
                &identity_id,
                key_id,
                add_budget,
                expires_at,
                &signer,
            )
            .await
            .unwrap_err();
        let updated = wallet
            .update_identity_key_limits_with_external_signer(
                &identity_id,
                key_id,
                add_budget,
                expires_at,
                &signer,
                None,
            )
            .await
            .unwrap_err();
        for (call, error) in [("preview", previewed), ("update", updated)] {
            assert_eq!(
                error.payment_delivery(),
                PaymentDelivery::NotSent,
                "{call}, {case}: {error:?}"
            );
        }
    }
    assert_eq!(signer.times_asked(), 0);
}

#[tokio::test]
async fn should_report_a_key_limits_update_nobody_signed_as_not_sent() {
    use crate::test_support::signing::CancelledPrompt;

    let wallet = wallet_with_a_limited_key().await;
    let wallet = wallet.identity();
    let signer = CancelledPrompt::default();
    let reviewed = wallet
        .preview_identity_key_limits_update(&Identifier::default(), 4, Some(100), None, &signer)
        .await
        .unwrap();
    let stale = IdentityKeyLimitsUpdatePreview {
        current_total_budget: Some(900),
        ..reviewed
    };

    let error = wallet
        .update_identity_key_limits_as_reviewed_with_external_signer(&stale, &signer, None)
        .await
        .unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert_eq!(signer.times_asked(), 0);

    let cancelled = [
        wallet
            .update_identity_key_limits_as_reviewed_with_external_signer(&reviewed, &signer, None)
            .await
            .unwrap_err(),
        wallet
            .update_identity_key_limits_with_external_signer(
                &Identifier::default(),
                4,
                Some(100),
                None,
                &signer,
                None,
            )
            .await
            .unwrap_err(),
    ];
    for error in cancelled {
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }
    assert_eq!(signer.times_asked(), 2);
}

#[tokio::test]
async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
    use crate::test_support::signing::{
        sdk_answering_the_identity_nonce, wallet_and_signer_disabling_key_2,
    };

    let (wallet, signer) =
        wallet_and_signer_disabling_key_2(sdk_answering_the_identity_nonce().await).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&identity_wallet.core.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .add_public_key(
                authentication_key(4, SecurityLevel::HIGH).with_limits(Some(1_000), None),
            );
    }

    network_at_the_latest_version(wallet.identity());
    let error = wallet
        .identity()
        .update_identity_key_limits_with_external_signer(
            &Identifier::default(),
            4,
            Some(100),
            None,
            &signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {error:?}"
    );
}

/// Has the wallet's mock SDK prove the latest protocol version as the network's.
fn network_at_the_latest_version(wallet: &IdentityWallet) {
    wallet
        .core
        .sdk
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
}

/// The bounds of a temporary classical key, as the latest version's tables give them.
fn temporary_key_bounds() -> (Credits, TimestampMillis) {
    let limits = &PlatformVersion::latest().system_limits;
    (
        limits.max_temporary_classical_key_budget.unwrap(),
        limits.max_temporary_classical_key_lifetime_ms.unwrap(),
    )
}

#[test]
fn should_refuse_a_budget_above_what_a_temporary_key_may_carry() {
    let (most, _) = temporary_key_bounds();
    let signer = master_signer();
    let room = most - 1_000;
    let proved = Some(NOW);

    let raised = previewed(&identity(), 4, Some(room), None, proved, &signer).unwrap();
    assert_eq!(raised.new_total_budget, Some(most));

    let result = previewed(&identity(), 4, Some(room + 1), None, proved, &signer);
    assert_matches!(
        &result,
        Err(PlatformWalletError::IdentityKeysUpdateRefused(message))
            if message == "key 4 is a temporary key, whose total budget may be at most 10 DASH: \
                this update would leave it at 10.00000000001 DASH");
    let result = to_submit(&identity(), 4, Some(room + 1), None, proved, None, &signer);
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn should_refuse_an_expiry_later_than_a_temporary_key_may_last_from_the_proved_block() {
    let (_, longest) = temporary_key_bounds();
    let signer = master_signer();
    let proved = Some(NOW);

    let extended = previewed(&identity(), 4, None, Some(NOW + longest), proved, &signer).unwrap();
    assert_eq!(extended.new_expires_at, Some(NOW + longest));
    let result = previewed(
        &identity(),
        4,
        None,
        Some(NOW + longest + DAY),
        proved,
        &signer,
    );
    let expected = format!(
        "key 4 is a temporary key, whose expiry may be at most 14 days after the last proved \
         block, {}: this update would leave it at {}; ask for an earlier expiry, or refresh the \
         identity",
        utc_text(NOW + longest),
        utc_text(NOW + longest + DAY)
    );
    assert_matches!(
        &result,
        Err(PlatformWalletError::IdentityKeysUpdateRefused(message)) if *message == expected);
    let result = to_submit(
        &identity(),
        4,
        None,
        Some(NOW + longest + 1),
        proved,
        None,
        &signer,
    );
    assert!(result.is_err(), "{result:?}");

    // A later proved block moves the bound with it.
    let later = Some(NOW + DAY / 2);
    previewed(
        &identity(),
        4,
        None,
        Some(NOW + longest + 1),
        later,
        &signer,
    )
    .unwrap();
}

#[test]
fn should_refuse_to_raise_a_temporary_key_with_no_proved_block_time() {
    let signer = master_signer();
    let result = previewed(&identity(), 4, None, Some(EXPIRES_AT + 1), None, &signer);
    assert_matches!(
        &result,
        Err(PlatformWalletError::IdentityKeysUpdateRefused(message))
            if message.contains("proved no block time"));

    // A budget alone too: the network holds the stored expiry to the bound as well.
    let result = previewed(&identity(), 4, Some(10), None, None, &signer);
    assert_matches!(
        &result,
        Err(PlatformWalletError::IdentityKeysUpdateRefused(message))
            if message.contains("proved no block time"));
    // What the key carries is still reported, and a key that is not temporary is raised.
    previewed(&identity(), 4, None, None, None, &signer).unwrap();
    previewed(&identity(), 2, Some(10), None, None, &signer).unwrap();
}

#[test]
fn should_refuse_to_raise_a_temporary_key_stored_without_a_budget_or_far_from_expiry() {
    let (_, longest) = temporary_key_bounds();
    let signer = master_signer();
    let proved = Some(NOW);

    // Key 3 has an expiry and no budget: none can be added, so no update can bring it within.
    let result = previewed(&identity(), 3, None, Some(EXPIRES_AT + 1), proved, &signer);
    assert_matches!(
        &result,
        Err(PlatformWalletError::IdentityKeysUpdateRefused(message)) if message.contains("without a budget"));

    // A key whose stored expiry is already too far cannot have its budget raised.
    let mut far = identity();
    let key = p384_authentication_key(4, SecurityLevel::HIGH)
        .with_limits(Some(1_000), Some(NOW + longest + DAY));
    far.public_keys_mut().insert(4, key);
    let result = previewed(&far, 4, Some(10), None, proved, &signer);
    assert!(result.is_err(), "{result:?}");

    // What the key carries is still reported when no change is asked.
    previewed(&identity(), 3, None, None, proved, &signer).unwrap();
    previewed(&far, 4, None, None, proved, &signer).unwrap();
}

#[test]
fn should_hold_no_key_to_temporary_key_bounds_before_protocol_version_16() {
    let (most, longest) = temporary_key_bounds();
    let preview = preview_key_limits_update(
        &identity(),
        4,
        Some(most),
        Some(NOW + 2 * longest),
        Some(NOW),
        &master_signer(),
        PlatformVersion::get(15).unwrap(),
    )
    .unwrap();
    assert_eq!(preview.new_total_budget, Some(most + 1_000));
}

#[test]
fn should_hold_only_a_temporary_classical_key_to_the_bounds() {
    let (most, _) = temporary_key_bounds();
    // Key 2 has a budget and no expiry: not a temporary key.
    let preview = previewed(&identity(), 2, Some(most), None, None, &master_signer()).unwrap();
    assert_eq!(preview.new_total_budget, Some(most + 1_000));
}

#[test]
fn should_skip_temporary_bounds_for_post_quantum_secp256k1_and_medium_p384_keys() {
    let (most, _) = temporary_key_bounds();
    for (key_type, level) in [
        (KeyType::ML_DSA_65, SecurityLevel::HIGH),
        (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH),
        (KeyType::ECDSA_SECP256K1, SecurityLevel::CRITICAL),
        (KeyType::ECDSA_P384, SecurityLevel::MEDIUM),
    ] {
        let mut identity = identity();
        let key = identity.public_keys_mut().get_mut(&4).unwrap();
        key.set_key_type(key_type);
        key.set_security_level(level);
        previewed(
            &identity,
            4,
            Some(most),
            Some(u64::MAX),
            None,
            &master_signer(),
        )
        .unwrap();
    }
}

#[tokio::test]
async fn should_preview_temporary_bounds_at_the_proved_version_and_latest_proved_time() {
    use crate::test_support::signing::wallet_with_signing_keys_on;

    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    sdk.mock_verified_block_time(NOW).unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let wallet = wallet.identity();
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.core.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .add_public_key(
                p384_authentication_key(4, SecurityLevel::HIGH)
                    .with_limits(Some(1_000), Some(EXPIRES_AT)),
            );
    }
    let (most, longest) = temporary_key_bounds();
    let signer = KeyIdSigner(vec![1, 2]);
    let id = Identifier::default();
    wallet
        .preview_identity_key_limits_update(
            &id,
            4,
            Some(most - 1_000),
            Some(NOW + longest),
            &signer,
        )
        .await
        .unwrap();
    for (budget, expiry, reason) in [
        (Some(most), None, "budget"),
        (None, Some(NOW + longest + 1), "expiry"),
    ] {
        let result = wallet
            .preview_identity_key_limits_update(&id, 4, budget, expiry, &signer)
            .await;
        assert_matches!(result, Err(PlatformWalletError::IdentityKeysUpdateRefused(message)) if message.contains("key 4") && message.contains(reason));
    }
}

/// What the update's wait established reaches the caller whole, beside the key its proof
/// shows, which is stored as before.
#[tokio::test]
async fn should_return_the_evidence_of_a_key_limits_updates_wait_and_store_the_proved_key() {
    use crate::write_evidence::test_waits::full_wait;

    let wallet = wallet_with_a_limited_key().await;
    let proved =
        authentication_key(4, SecurityLevel::HIGH).with_limits(Some(5_000), Some(EXPIRES_AT + 1));

    let written = wallet
        .identity()
        .settle_key_limits_update(&Identifier::default(), 4, full_wait(proved.clone()))
        .await
        .expect("the proved key is stored");

    assert_eq!(
        written,
        Written {
            value: proved.clone(),
            evidence: WriteEvidence::waited(WriteStep::IdentityKeyLimitsUpdate, full_wait(())),
        }
    );
    let wm = wallet.identity().core.wallet_manager.read().await;
    let held = wm
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .managed_identity(&Identifier::default())
        .unwrap()
        .identity
        .public_keys()
        .get(&4)
        .cloned();
    assert_eq!(
        held.map(|key| (key.total_budget(), key.expires_at())),
        Some((Some(5_000), Some(EXPIRES_AT + 1)))
    );
}
