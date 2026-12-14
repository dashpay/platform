use super::*;
use dpp::address_funds::AddressWitness;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use std::sync::Arc;
use tokio::sync::Notify;

use crate::test_support::test_platform_wallet_manager;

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

/// MASTER key 0, an unlimited HIGH key 1, a HIGH key 2 with a budget, a HIGH key 3 with an
/// expiry, and a HIGH key 4 with both.
fn identity() -> Identity {
    let keys = [
        authentication_key(0, SecurityLevel::MASTER),
        authentication_key(1, SecurityLevel::HIGH),
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
        authentication_key(3, SecurityLevel::HIGH).with_limits(None, Some(EXPIRES_AT)),
        authentication_key(4, SecurityLevel::HIGH).with_limits(Some(1_000), Some(EXPIRES_AT)),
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

#[test]
fn should_report_the_limits_a_key_carries_and_the_signing_key_when_no_change_is_asked() {
    let preview = preview_key_limits_update(&identity(), 2, None, None, None, &master_signer())
        .expect("expected a budgeted key to be raisable");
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

    let preview = preview_key_limits_update(&identity(), 3, None, None, None, &master_signer())
        .expect("expected an expiring key to be raisable");
    assert_eq!(preview.current_total_budget, None);
    assert_eq!(preview.current_expires_at, Some(EXPIRES_AT));
}

#[test]
fn should_report_the_absolute_limits_the_update_would_set() {
    let preview = preview_key_limits_update(
        &identity(),
        4,
        Some(500),
        Some(EXPIRES_AT + 1),
        None,
        &master_signer(),
    )
    .expect("expected a raise of both limits");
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
        .expect("expected key 2")
        .set_disabled_at(1);

    for (identity, key_id, reason) in [
        (identity(), 1, "no budget and no expiry"),
        (identity(), 0, "no budget and no expiry"),
        (identity(), 9, "no key 9"),
        (disabled, 2, "disabled"),
    ] {
        let result =
            preview_key_limits_update(&identity, key_id, None, None, None, &master_signer());
        assert!(
            matches!(
                &result,
                Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains(reason)
            ),
            "key {key_id} must be refused with `{reason}`: {result:?}"
        );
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
        let result = preview_key_limits_update(
            &identity(),
            key_id,
            add_budget,
            expires_at,
            None,
            &master_signer(),
        );
        assert!(
            matches!(result, Err(PlatformWalletError::InvalidIdentityData(_))),
            "key {key_id} {add_budget:?} {expires_at:?} must be refused: {result:?}"
        );
    }
}

#[test]
fn should_refuse_to_submit_an_update_that_raises_nothing() {
    let result = preview_to_submit(&identity(), 2, None, None, None, None, &master_signer());
    assert!(
        matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains("needs a budget to add")
        ),
        "{result:?}"
    );
}

#[test]
fn should_submit_only_the_limits_and_signing_key_that_were_reviewed() {
    let reviewed =
        preview_key_limits_update(&identity(), 2, Some(500), None, None, &master_signer())
            .expect("expected a raise");
    assert_eq!(reviewed.new_total_budget, Some(1_500));

    let submitted = preview_to_submit(
        &identity(),
        2,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &master_signer(),
    )
    .expect("expected the reviewed preview to be submitted");
    assert_eq!(submitted, reviewed);

    // The held key's total moved from 1_000 to 1_200 after the review: the same
    // increment would now sign 1_700, which the user never saw.
    let mut moved = identity();
    let raised = moved.public_keys()[&2]
        .clone()
        .with_limits(Some(1_200), None);
    moved.public_keys_mut().insert(2, raised);
    let result = preview_to_submit(
        &moved,
        2,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &master_signer(),
    );
    assert!(
        matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains("changed since they were reviewed")
        ),
        "{result:?}"
    );

    // Key 5 has exactly the limits key 2 had: its preview differs only in its target,
    // which is part of the comparison, so key 2's preview cannot raise key 5.
    let mut twin = identity();
    twin.public_keys_mut().insert(
        5,
        authentication_key(5, SecurityLevel::HIGH).with_limits(Some(1_000), None),
    );
    let result = preview_to_submit(
        &twin,
        5,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &master_signer(),
    );
    assert!(
        matches!(&result, Err(PlatformWalletError::InvalidIdentityData(_))),
        "{result:?}"
    );

    // Same limits, another signing key: refused too.
    let mut critical = identity();
    critical
        .public_keys_mut()
        .insert(5, authentication_key(5, SecurityLevel::CRITICAL));
    let result = preview_to_submit(
        &critical,
        2,
        Some(500),
        None,
        None,
        Some(&reviewed),
        &KeyIdSigner(vec![5]),
    );
    assert!(
        matches!(result, Err(PlatformWalletError::InvalidIdentityData(_))),
        "{result:?}"
    );
}

#[test]
fn should_derive_the_change_a_reviewed_preview_stands_for() {
    let reviewed = preview_key_limits_update(
        &identity(),
        4,
        Some(500),
        Some(EXPIRES_AT + 1),
        None,
        &master_signer(),
    )
    .expect("expected a raise of both limits");
    assert!(matches!(
        reviewed_change(4, &reviewed),
        Ok((Some(500), Some(expires))) if expires == EXPIRES_AT + 1
    ));

    let lowered = IdentityKeyLimitsUpdatePreview {
        new_total_budget: Some(10),
        ..reviewed
    };
    assert!(matches!(
        reviewed_change(4, &lowered),
        Err(PlatformWalletError::InvalidIdentityData(_))
    ));
}

#[test]
fn should_keep_a_later_raise_or_disable_when_a_delayed_proof_is_applied() {
    let proved =
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(1_500), Some(EXPIRES_AT));
    // The cache took a further raise and a disable while the proof was on its way.
    let mut held =
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(2_000), Some(EXPIRES_AT + 5));
    held.set_disabled_at(7);
    let merged = merge_proved_key(Some(&held), proved.clone());
    assert_eq!(merged.total_budget(), Some(2_000));
    assert_eq!(merged.expires_at(), Some(EXPIRES_AT + 5));
    assert_eq!(merged.disabled_at(), Some(7));

    // An older held key takes the proved limits.
    let older =
        authentication_key(2, SecurityLevel::HIGH).with_limits(Some(1_000), Some(EXPIRES_AT - 5));
    let merged = merge_proved_key(Some(&older), proved.clone());
    assert_eq!(merged.total_budget(), Some(1_500));
    assert_eq!(merged.expires_at(), Some(EXPIRES_AT));
    assert_eq!(merged.disabled_at(), None);

    assert_eq!(merge_proved_key(None, proved.clone()), proved);

    // Both disabled: the later stamp is kept, whichever side carries it.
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
    // Key 3 expires at EXPIRES_AT; the wallet proved a block 10 ms after it.
    let proved_time = Some(EXPIRES_AT + 10);
    let signer = master_signer();

    // An extension that is later than the expiry but not past the proved block.
    let result = preview_key_limits_update(
        &identity(),
        3,
        None,
        Some(EXPIRES_AT + 5),
        proved_time,
        &signer,
    );
    assert!(
        matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains("still be expired")
        ),
        "{result:?}"
    );
    // A budget top-up of key 4, which expires at EXPIRES_AT too, leaves it expired.
    let result = preview_key_limits_update(&identity(), 4, Some(10), None, proved_time, &signer);
    assert!(result.is_err(), "{result:?}");
    // So does a reviewed submission of such an extension.
    let result = preview_to_submit(
        &identity(),
        3,
        None,
        Some(EXPIRES_AT + 5),
        proved_time,
        None,
        &signer,
    );
    assert!(result.is_err(), "{result:?}");

    // An extension past the proved block revives the key.
    let preview = preview_key_limits_update(
        &identity(),
        3,
        None,
        Some(EXPIRES_AT + 20),
        proved_time,
        &signer,
    )
    .expect("a late enough extension");
    assert_eq!(preview.new_expires_at, Some(EXPIRES_AT + 20));
    // Asked with no change, the expired key is still answered.
    let preview = preview_key_limits_update(&identity(), 3, None, None, proved_time, &signer)
        .expect("no-change answer");
    assert_eq!(preview.current_expires_at, Some(EXPIRES_AT));
}

#[test]
fn should_refuse_a_signer_that_holds_no_key_allowed_to_raise_limits() {
    // Key 1 is HIGH and key 4 is limited: neither may sign a key limits update.
    let result = preview_key_limits_update(
        &identity(),
        2,
        Some(10),
        None,
        None,
        &KeyIdSigner(vec![1, 4]),
    );
    assert!(
        matches!(
            &result,
            Err(PlatformWalletError::InvalidIdentityData(message)) if message.contains("MASTER")
        ),
        "{result:?}"
    );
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

/// `submit_key_limits_update` signs through `GatedSigner`, and the SDK broadcasts only a
/// signature it was handed. A wallet removed while the host signs gets the signature
/// refused, so nothing is broadcast and the call reports `WalletRemovedBeforeSend`.
#[tokio::test]
async fn should_refuse_a_signature_that_returns_after_the_wallet_was_removed() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let host = PausingSigner {
        reached: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
    };
    let gated = GatedSigner {
        signer: &host,
        wallet: wallet.identity(),
        gate: std::sync::Mutex::new(SigningGate::Unsigned),
    };
    let key = authentication_key(0, SecurityLevel::MASTER);

    let mut signing = Box::pin(gated.sign(&key, b"key limits update"));
    tokio::select! {
        signed = &mut signing => panic!("the host signed without being released: {signed:?}"),
        _ = host.reached.notified() => {}
    }
    // The host's prompt holds no gate, so the removal completes while it is open.
    manager.remove_wallet(&wallet_id).await.expect("removed");
    host.release.notify_one();

    let signed = signing.await;
    assert!(signed.is_err(), "{signed:?}");
    assert!(gated.removed());
}

/// An update whose first signing key the host reports unavailable when asked to sign is
/// signed with the next key allowed to raise limits (#6588): one transition is signed, so
/// one is sent (see `assert_sent_once_with_the_next_key`). A reviewed update keeps the key
/// the user was shown: the signer's refusal is its result, and no other key is asked.
#[tokio::test]
async fn should_sign_an_update_with_the_next_key_unless_it_was_reviewed() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, sdk_answering_the_identity_nonce,
        wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;

    // Keys 1 and 2 are CRITICAL authentication keys without limits; key 3 has a budget.
    let wallet = wallet_with_signing_keys_on(
        sdk_answering_the_identity_nonce().await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.wallet_manager.write().await;
        wm.get_wallet_info_mut(&identity_wallet.wallet_id)
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .expect("the identity")
            .identity
            .add_public_key(
                authentication_key(3, SecurityLevel::HIGH).with_limits(Some(1_000), None),
            );
    }
    let identity_wallet = wallet.identity();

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
        .expect_err("the mock answers no broadcast");
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);

    let reviewed = identity_wallet
        .preview_identity_key_limits_update(
            &Identifier::default(),
            3,
            Some(100),
            None,
            &MismatchedStoredKeys::new(&[]),
        )
        .await
        .expect("the preview");
    assert_eq!(reviewed.signing_key_id, 1);
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = identity_wallet
        .update_identity_key_limits_as_reviewed_with_external_signer(&reviewed, &signer, None)
        .await
        .expect_err("the reviewed key is unavailable");
    assert_eq!(signer.asked(), vec![1], "{error:?}");
}

/// The next key is chosen from the identity as the wallet holds it then: key 2, disabled
/// while the host refused key 1, is not asked, and key 3 signs the one transition sent.
#[tokio::test]
async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
    use super::super::signing_key::tests::{
        sdk_answering_the_identity_nonce, wallet_and_signer_disabling_key_2,
    };

    // Keys 1, 2 and 3 may raise limits; key 4 has a budget to raise.
    let (wallet, signer) =
        wallet_and_signer_disabling_key_2(sdk_answering_the_identity_nonce().await).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.wallet_manager.write().await;
        wm.get_wallet_info_mut(&identity_wallet.wallet_id)
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .expect("the identity")
            .identity
            .add_public_key(
                authentication_key(4, SecurityLevel::HIGH).with_limits(Some(1_000), None),
            );
    }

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
        .expect_err("the mock answers no broadcast");

    assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {error:?}"
    );
}
