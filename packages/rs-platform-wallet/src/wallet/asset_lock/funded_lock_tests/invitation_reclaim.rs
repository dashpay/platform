use super::*;
use crate::test_support::{platform_wallet_with_sdk_and_persister, RecordingPersister};
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
use key_wallet::signer::{ExtendedPubKeySigner, Signer as CoreSigner, SignerMethod};

struct CountingSigner {
    signer: WalletSigner,
    signatures: AtomicUsize,
}

#[async_trait::async_trait]
impl CoreSigner for CountingSigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        self.signer.supported_methods()
    }

    async fn sign_ecdsa(
        &self,
        path: &DerivationPath,
        digest: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        self.signatures.fetch_add(1, Ordering::Relaxed);
        self.signer.sign_ecdsa(path, digest).await
    }

    async fn public_key(&self, path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        self.signer.public_key(path).await
    }
}

#[async_trait::async_trait]
impl ExtendedPubKeySigner for CountingSigner {
    async fn extended_public_key(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, Self::Error> {
        self.signer.extended_public_key(path).await
    }
}

enum Claim {
    OtherWallet,
    ThisWallet,
    Unclaimed,
    LookupFailed,
}

struct TopUp {
    wallet: PlatformWallet,
    store: Arc<RecordingPersister>,
    signer: CountingSigner,
    out_point: OutPoint,
    prospective_id: Identifier,
}

impl TopUp {
    async fn new(funding_type: AssetLockFundingType, claim: Claim) -> Self {
        let (manager, id, _, signer) = fixtures::funded_bip44().await;
        let store = Arc::new(RecordingPersister::new().committing_inline());
        let mut sdk = mock_testnet();
        let wallet =
            platform_wallet_with_sdk_and_persister(manager.clone(), id, sdk.clone(), store.clone())
                .await;
        let out_point = track_chain_locked_lock(&wallet, &signer, funding_type, 0).await;
        let prospective_id = manager.read().await.info(&id).tracked_asset_locks[&out_point]
            .proof
            .as_ref()
            .unwrap()
            .create_identifier()
            .unwrap();
        let identity = fixtures::identity(prospective_id, BTreeMap::new());
        // No expectation makes the proved fetch fail. The mock never answers a broadcast.
        if !matches!(claim, Claim::LookupFailed) {
            let answer = (!matches!(claim, Claim::Unclaimed)).then_some(identity.clone());
            sdk.mock()
                .expect_fetch(prospective_id, answer)
                .await
                .unwrap();
        }
        {
            let mut wm = manager.write().await;
            let info = wm.info_mut(&id);
            info.identity_manager
                .add_identity_unstored(fixtures::identity(identifier(1), BTreeMap::new()), 0, id)
                .unwrap();
            if matches!(claim, Claim::ThisWallet) {
                info.identity_manager
                    .add_identity_unstored(identity, 1, id)
                    .unwrap();
            }
        }
        Self {
            wallet,
            store,
            signer: CountingSigner {
                signer,
                signatures: AtomicUsize::new(0),
            },
            out_point,
            prospective_id,
        }
    }

    async fn attempt(&self, consume_invitation_voucher: bool) -> PlatformWalletError {
        self.wallet
            .identity()
            .top_up_identity_with_funding(
                &identifier(1),
                AssetLockFunding::FromExistingAssetLock {
                    out_point: self.out_point,
                    consume_invitation_voucher,
                },
                &self.signer,
                None,
            )
            .await
            .unwrap_err()
    }

    async fn assert_claimed(&self) -> PlatformWalletError {
        let error = self.attempt(true).await;
        assert_eq!(
            self.signer.signatures.load(Ordering::Relaxed),
            0,
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!error.is_retryable());
        let wm = self.wallet.wallet_manager().read().await;
        let lock = &wm.info(&self.wallet.wallet_id()).tracked_asset_locks[&self.out_point];
        assert_eq!(lock.status, AssetLockStatus::Consumed);
        assert!(lock.proof.is_none());
        let saved = self.store.committed(&self.wallet.wallet_id());
        let row = saved
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .filter_map(|locks| locks.asset_locks.get(&self.out_point))
            .next_back()
            .unwrap();
        assert_eq!(row.status, AssetLockStatus::Consumed);
        assert!(row.proof.is_none());
        error
    }
}

#[tokio::test]
async fn should_refuse_a_voucher_another_wallet_claimed_before_signing() {
    let top_up = TopUp::new(AssetLockFundingType::IdentityInvitation, Claim::OtherWallet).await;
    // A second tap must not turn the proved claim into a possibly sent top-up.
    for _ in 0..2 {
        assert_matches!(
            top_up.assert_claimed().await.dispatched_source(),
            PlatformWalletError::InvitationAlreadyClaimed { identity_id }
                if *identity_id == top_up.prospective_id
        );
    }
}

#[tokio::test]
async fn should_refuse_a_voucher_this_wallet_claimed_before_signing() {
    let top_up = TopUp::new(AssetLockFundingType::IdentityInvitation, Claim::ThisWallet).await;
    assert_matches!(
        top_up.assert_claimed().await.dispatched_source(),
        PlatformWalletError::InvitationClaimedByThisWallet { identity_id }
            if *identity_id == top_up.prospective_id
    );
}

#[tokio::test]
async fn should_keep_a_consumed_voucher_maybe_sent_without_a_proved_claim() {
    for claim in [Claim::Unclaimed, Claim::LookupFailed] {
        let top_up = TopUp::new(AssetLockFundingType::IdentityInvitation, claim).await;
        top_up
            .wallet
            .asset_locks()
            .consume_asset_lock(&top_up.out_point)
            .await
            .unwrap();

        let error = top_up.attempt(true).await;
        assert_eq!(top_up.signer.signatures.load(Ordering::Relaxed), 0);
        assert_matches!(error, PlatformWalletError::AssetLockAlreadyConsumed(point)
            if point == top_up.out_point);
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());
    }
}

#[tokio::test]
async fn should_keep_a_proved_claim_when_recording_consumption_fails() {
    let top_up = TopUp::new(AssetLockFundingType::IdentityInvitation, Claim::ThisWallet).await;
    // A drain marker makes the ordinary consumption write refuse the row.
    top_up
        .wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&top_up.wallet.wallet_id())
        .tracked_asset_locks
        .get_mut(&top_up.out_point)
        .unwrap()
        .operation_id = Some([7; 16]);

    let error = top_up.attempt(true).await;
    assert_eq!(top_up.signer.signatures.load(Ordering::Relaxed), 0);
    assert_matches!(error.dispatched_source(),
        PlatformWalletError::InvitationClaimedByThisWallet { identity_id }
        if *identity_id == top_up.prospective_id);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let wm = top_up.wallet.wallet_manager().read().await;
    let lock = &wm.info(&top_up.wallet.wallet_id()).tracked_asset_locks[&top_up.out_point];
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
}

#[tokio::test]
async fn should_require_the_managed_identity_to_belong_to_this_wallet() {
    let top_up = TopUp::new(AssetLockFundingType::IdentityInvitation, Claim::ThisWallet).await;
    top_up
        .wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&top_up.wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&top_up.prospective_id)
        .unwrap()
        .wallet_id = None;

    assert_matches!(
        top_up.assert_claimed().await.dispatched_source(),
        PlatformWalletError::InvitationAlreadyClaimed { identity_id }
            if *identity_id == top_up.prospective_id
    );
}

#[tokio::test]
async fn should_sign_and_submit_an_unclaimed_voucher() {
    let top_up = TopUp::new(AssetLockFundingType::IdentityInvitation, Claim::Unclaimed).await;
    let error = top_up.attempt(true).await;
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "{error:?}"
    );
    assert_eq!(top_up.signer.signatures.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn should_leave_the_voucher_unsigned_and_retryable_after_a_failed_lookup() {
    let top_up = TopUp::new(
        AssetLockFundingType::IdentityInvitation,
        Claim::LookupFailed,
    )
    .await;
    let error = top_up.attempt(true).await;
    assert_eq!(
        top_up.signer.signatures.load(Ordering::Relaxed),
        0,
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(error.is_retryable());
    assert_matches!(error, PlatformWalletError::IdentityLookupFailed { identity_id, .. }
        if identity_id == top_up.prospective_id);
    let wm = top_up.wallet.wallet_manager().read().await;
    let lock = &wm.info(&top_up.wallet.wallet_id()).tracked_asset_locks[&top_up.out_point];
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert!(lock.proof.is_some());
}

#[tokio::test]
async fn should_skip_the_claim_lookup_for_a_regular_top_up_even_with_voucher_permission() {
    let top_up = TopUp::new(AssetLockFundingType::IdentityTopUp, Claim::OtherWallet).await;
    let error = top_up.attempt(true).await;
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "{error:?}"
    );
    assert_eq!(top_up.signer.signatures.load(Ordering::Relaxed), 1);
    top_up
        .wallet
        .asset_locks()
        .consume_asset_lock(&top_up.out_point)
        .await
        .unwrap();
    let error = top_up.attempt(false).await;
    assert_matches!(error, PlatformWalletError::AssetLockAlreadyConsumed(point) if point == top_up.out_point);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}
