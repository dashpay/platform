use super::*;
use key_wallet::bip32::ChildIndex;

#[test]
fn funding_index_extracted_from_non_hardened_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Normal(ChildIndex::new_const(1)), // coin type — non-hardened in practice
        ChildNumber::Hardened(ChildIndex::new_const(5)),
        ChildNumber::Hardened(ChildIndex::new_const(3)),
        ChildNumber::Normal(ChildIndex::new_const(42)), // funding index — non-hardened
    ]);
    assert_eq!(funding_index_from_path(&path), Some(42));
}

#[test]
fn funding_index_extracted_from_hardened_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Hardened(ChildIndex::new_const(3)),
        ChildNumber::Hardened(ChildIndex::new_const(7)),
    ]);
    assert_eq!(funding_index_from_path(&path), Some(7));
}

#[test]
fn funding_index_none_for_256bit_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Normal(ChildIndex::new_const(3)),
        ChildNumber::Normal256([0u8; 32]),
    ]);
    assert_eq!(funding_index_from_path(&path), None);
}

#[test]
fn funding_index_none_for_empty_path() {
    let path = DerivationPath::from(Vec::<ChildNumber>::new());
    assert_eq!(funding_index_from_path(&path), None);
}

mod claimant {
    use crate::test_support::fixtures;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::dashpay::{InvitationClaimStatus, InvitationError};
    use dpp::consensus::basic::identity::{
        IdentityAssetLockTransactionOutPointAlreadyConsumedError,
        IdentityAssetLockTransactionOutPointNotEnoughBalanceError,
    };
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;

    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::identity::network::identity_handle::{
        derive_ecdsa_identity_auth_keypair_from_master, MASTER_KEY_INDEX,
    };
    use crate::wallet::identity::network::IdentityWallet;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::{PaymentDelivery, PlatformWalletError};

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    fn seed() -> zeroize::Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("")
    }

    async fn wallet() -> IdentityWallet {
        wallet_in_manager().await.1
    }

    async fn wallet_in_manager() -> (
        Arc<crate::PlatformWalletManager<NoPlatformPersistence>>,
        IdentityWallet,
    ) {
        let sdk = fixtures::mock_sdk();
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::new(NoPlatformPersistence),
            handler,
        ));
        let wallet = recreate(&manager).await;
        (manager, wallet)
    }

    async fn recreate(
        manager: &crate::PlatformWalletManager<NoPlatformPersistence>,
    ) -> IdentityWallet {
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(),
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap()
            .identity()
            .clone()
    }

    fn claimed_at(identity_index: u32) -> Identity {
        let master = ExtendedPrivKey::new_master(Network::Testnet, &seed()[..]).unwrap();
        let public_key = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            Network::Testnet,
            identity_index,
            MASTER_KEY_INDEX,
        )
        .unwrap()
        .public_key;
        let master_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(public_key.to_vec()),
            disabled_at: None,
        });
        fixtures::identity(Identifier::new([1; 32]), BTreeMap::from([(0, master_key)]))
    }

    fn status(identity_id: Identifier, already_claimed: bool) -> InvitationClaimStatus {
        InvitationClaimStatus {
            prospective_identity_id: identity_id,
            amount_duffs: 0,
            is_instant: false,
            is_chain_locked: true,
            already_claimed,
        }
    }

    async fn record(wallet: &IdentityWallet, identity: &Identity, identity_index: u32) {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.core.wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                identity.clone(),
                identity_index,
                wallet.core.wallet_id,
                &wallet.persister,
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&identity.id())
            .unwrap()
            .wallet_id = Some(wallet.core.wallet_id);
    }

    #[tokio::test]
    async fn should_answer_no_for_an_unclaimed_invitation() {
        let wallet = wallet().await;
        let id = claimed_at(0).id();
        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(id, false))
                .await,
            Some(false)
        );
    }

    #[tokio::test]
    async fn should_not_take_our_master_key_for_ownership() {
        let wallet = wallet().await;
        let holds_our_master = claimed_at(0);
        let id = holds_our_master.id();
        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(id, true))
                .await,
            None
        );
        std::assert_matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: id, after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == id);
    }

    #[tokio::test]
    async fn should_report_a_recorded_identity_as_this_wallets_claim() {
        let wallet = wallet().await;
        let ours = claimed_at(2);
        let theirs = Identifier::new([9; 32]);
        record(&wallet, &ours, 2).await;
        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(ours.id(), true))
                .await,
            Some(true)
        );
        std::assert_matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationClaimedByThisWallet { identity_id } if identity_id == ours.id());
        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(theirs, true))
                .await,
            None
        );
        std::assert_matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: theirs, after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == theirs);
    }

    #[tokio::test]
    async fn should_not_treat_an_observed_identity_as_this_wallets_claim() {
        let wallet = wallet().await;
        let observed = claimed_at(2);
        {
            let mut wm = wallet.core.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.core.wallet_id).unwrap();
            info.identity_manager
                .add_out_of_wallet_identity(observed.clone(), &wallet.persister)
                .unwrap();
            info.identity_manager
                .managed_identity_mut(&observed.id())
                .unwrap()
                .wallet_id = Some(wallet.core.wallet_id);
        }

        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(observed.id(), true))
                .await,
            None
        );
        std::assert_matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: observed.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == observed.id());
    }

    #[tokio::test]
    async fn should_class_a_claimed_invitation_by_when_it_was_found() {
        let wallet = wallet().await;
        let ours = claimed_at(2);
        let theirs = Identifier::new([9; 32]);
        record(&wallet, &ours, 2).await;
        for identity_id in [ours.id(), theirs] {
            let preflight = wallet
                .claim_refusal(InvitationError::AlreadyClaimed {
                    identity_id,
                    after_broadcast: false,
                })
                .await;
            assert_eq!(preflight.payment_delivery(), PaymentDelivery::NotSent);
            assert!(!preflight.is_retryable());
            std::assert_matches!(
                preflight.dispatched_source(),
                PlatformWalletError::InvitationClaimedByThisWallet { .. }
                    | PlatformWalletError::InvitationAlreadyClaimed { .. }
            );

            let after = wallet
                .claim_refusal(InvitationError::AlreadyClaimed {
                    identity_id,
                    after_broadcast: true,
                })
                .await;
            assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
            assert!(!after.is_retryable());
        }
    }

    fn broadcast_rejection(cause: ConsensusError) -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
        })
    }

    /// Platform refuses a voucher under the flat floor of an identity create, or under its
    /// metered fee, with a different error each. Both reach the host as one, with Platform's
    /// figures in duffs, the required one rounded up, and the consensus error kept. A ChainLock
    /// fallback's refusal comes wrapped as unconfirmed and reads the same.
    #[tokio::test]
    async fn should_report_a_voucher_platform_found_too_small() {
        let wallet = wallet().await;
        let refusals: [(ConsensusError, u64, u64); 2] = [
            (
                IdentityInsufficientBalanceError::new(
                    Identifier::new([9; 32]),
                    300_000_000,
                    465_676_660,
                )
                .into(),
                300_000,
                465_677,
            ),
            (
                IdentityAssetLockTransactionOutPointNotEnoughBalanceError::new(
                    dashcore::Txid::all_zeros(),
                    0,
                    300_000_000,
                    150_000_000,
                    228_000_000,
                )
                .into(),
                150_000,
                228_000,
            ),
        ];
        for (refusal, amount, required) in refusals {
            let code = refusal.code();
            for rejection in [
                broadcast_rejection(refusal.clone()),
                unconfirmed(broadcast_rejection(refusal)),
            ] {
                let error = wallet.claim_refusal(InvitationError::Sdk(rejection)).await;
                std::assert_matches!(
                    error,
                    PlatformWalletError::InvitationVoucherTooSmall {
                        amount_duffs,
                        required_duffs,
                        ..
                    } if amount_duffs == amount && required_duffs == required
                );
                assert_eq!(error.consensus_error().map(|e| e.code()), Some(code));
                assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
                assert!(!error.is_retryable());
            }
        }
    }

    /// The SDK's answer when an earlier attempt of the same claim may have landed.
    fn unconfirmed(error: dash_sdk::Error) -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
    }

    /// Any other failure of a claim stays the SDK's error.
    #[tokio::test]
    async fn should_leave_other_claim_failures_unchanged() {
        let wallet = wallet().await;
        let consumed = IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            dashcore::Txid::all_zeros(),
            0,
        );
        for failure in [
            broadcast_rejection(consumed.clone().into()),
            unconfirmed(broadcast_rejection(consumed.into())),
            dash_sdk::Error::Generic("offline".into()),
        ] {
            std::assert_matches!(
                wallet.claim_refusal(InvitationError::Sdk(failure)).await,
                PlatformWalletError::Sdk(_)
            );
        }
    }

    #[tokio::test]
    async fn should_not_read_a_replacement_wallets_identities_through_a_stale_handle() {
        let (manager, old) = wallet_in_manager().await;
        let ours = claimed_at(2);
        manager.remove_wallet(&old.core.wallet_id).await.unwrap();
        let replacement = recreate(&manager).await;
        assert_eq!(replacement.core.wallet_id, old.core.wallet_id);
        record(&replacement, &ours, 2).await;

        std::assert_matches!(
            old.claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == ours.id());
        assert_eq!(
            old.invitation_claimed_by_this_wallet(&status(ours.id(), true))
                .await,
            None
        );
        std::assert_matches!(
            replacement
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationClaimedByThisWallet { identity_id } if identity_id == ours.id());
        assert_eq!(
            replacement
                .invitation_claimed_by_this_wallet(&status(ours.id(), true))
                .await,
            Some(true)
        );
    }
}

mod durability_gate {
    use crate::test_support::fixtures;
    use crate::test_support::NoopTestEventHandler as NoopEventHandler;
    use std::sync::Arc;

    use crate::changeset::PersistenceCapabilities;
    use crate::events::PlatformEventHandler;
    use crate::test_support::{
        pinned_mock_sdk_on_network_at, test_platform_wallet_manager_on, RecordingPersister,
        TEST_PLATFORM_WALLET_MNEMONIC,
    };
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::{
        invitation_amount_check, invitation_minimum_duffs, new_identity_funding_minimum,
        PaymentDelivery, PlatformWalletError,
    };
    use dash_sdk::platform::dashpay::{MAX_INVITATION_DUFFS, MIN_INVITATION_DUFFS};
    use dpp::balances::credits::CREDITS_PER_DUFF;
    use dpp::version::PlatformVersion;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::signer::{Signer, SignerMethod};
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    /// Signer that must never be reached — the durability gate fires
    /// before any key material is touched or funds move.
    struct UnreachableSigner;

    #[async_trait::async_trait]
    impl Signer for UnreachableSigner {
        type Error = String;

        fn supported_methods(&self) -> &[SignerMethod] {
            &[SignerMethod::Digest]
        }

        async fn sign_ecdsa(
            &self,
            _path: &key_wallet::DerivationPath,
            _sighash: [u8; 32],
        ) -> Result<
            (
                dashcore::crypto::ecdsa::EcdsaSignature,
                dashcore::crypto::ecdsa::EcdsaPublicKey,
            ),
            Self::Error,
        > {
            unreachable!("the durability gate must fire before any signing")
        }

        async fn public_key(
            &self,
            _path: &key_wallet::DerivationPath,
        ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, Self::Error> {
            unreachable!("the durability gate must fire before any key derivation")
        }
    }

    #[async_trait::async_trait]
    impl ::key_wallet::signer::ExtendedPubKeySigner for UnreachableSigner {
        async fn extended_public_key(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> Result<key_wallet::bip32::ExtendedPubKey, Self::Error> {
            unreachable!("the durability gate must fire before any key derivation")
        }
    }

    #[tokio::test]
    async fn create_invitation_requires_durable_persistence() {
        let sdk = fixtures::mock_sdk();
        let persister = Arc::new(NoPlatformPersistence);
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap();
        let iw = wallet.identity();

        let crypto_provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let err = iw
            .create_invitation(
                1_000_000,
                0,
                None,
                1,
                1,
                &UnreachableSigner,
                &crypto_provider,
            )
            .await
            .unwrap_err();

        std::assert_matches!(err, PlatformWalletError::Persistence(_));
        assert!(
            format!("{err}").contains("persistence capabilities"),
            "the error must explain the missing capability contract, got: {err}"
        );
    }

    /// A voucher is sized by what a claim registers: a new identity's keys, paid from the voucher
    /// alone. At the latest version that is the six keys, 696,739 duffs. A network still at
    /// version 15 asks the same, although the 300,000-duff floor covers its own keys: the invitee
    /// may claim after it upgrades.
    #[test]
    fn should_size_the_voucher_minimum_by_the_keys_a_claim_registers() {
        for version in [15, PlatformVersion::latest().protocol_version] {
            let minimum = invitation_minimum_duffs(Network::Testnet, version).expect("a minimum");
            assert_eq!(minimum, 696_739, "network at version {version}");
            assert!(minimum < MAX_INVITATION_DUFFS);
        }
        assert!(
            new_identity_funding_minimum(Network::Testnet, true, 15)
                .expect("a minimum")
                .div_ceil(CREDITS_PER_DUFF)
                <= MIN_INVITATION_DUFFS
        );
    }

    /// A network newer than this build registers keys it cannot price: no figure is given.
    #[test]
    fn should_give_no_voucher_minimum_for_a_version_this_build_does_not_know() {
        let latest = PlatformVersion::latest().protocol_version;
        let unknown = latest + 1;
        let error = invitation_minimum_duffs(Network::Testnet, unknown).expect_err("refused");
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported,
            } if *network == unknown && *latest_supported == latest
        );
    }

    /// An existing voucher is judged at the version the network runs now: the old 300,000-duff
    /// ones pass before the upgrade and draw a warning after it, as does one the real fee may
    /// well fit. The check is advice and fails only when it has no estimate.
    #[test]
    fn should_warn_about_an_existing_voucher_at_the_networks_own_version() {
        let latest = PlatformVersion::latest().protocol_version;
        let check = |amount, version| {
            invitation_amount_check(Network::Testnet, amount, version).expect("a check")
        };
        assert!(!check(MIN_INVITATION_DUFFS, 15).may_be_too_small);
        for (amount, too_small) in [
            (MIN_INVITATION_DUFFS, true),
            (480_000, true),
            (696_738, true),
            (696_739, false),
        ] {
            let check = check(amount, latest);
            assert_eq!(check.estimated_duffs, 696_739);
            assert_eq!(check.may_be_too_small, too_small, "{amount} duffs");
        }
        let unknown = latest + 1;
        assert!(invitation_amount_check(Network::Testnet, 696_739, unknown).is_err());
    }

    /// Before and after the upgrade, every amount below the minimum a screen shows is refused
    /// before anything is funded, as not sent and naming that minimum, amounts under the
    /// 300,000-duff floor included. The minimum itself passes the check: the wallet holds no
    /// coins, so the send then fails for another reason.
    #[tokio::test]
    async fn should_enforce_the_voucher_minimum_it_gives_a_screen() {
        for version in [15, PlatformVersion::latest().protocol_version] {
            let (manager, wallet_id) = test_platform_wallet_manager_on(
                pinned_mock_sdk_on_network_at(version),
                Arc::new(
                    RecordingPersister::new()
                        .attesting(PersistenceCapabilities::INVITATION_CREATION),
                ),
            )
            .await;
            let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
            let identity = wallet.identity();
            let seed = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
                .unwrap()
                .to_seed("");
            let crypto_provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
            let minimum = identity
                .invitation_minimum_duffs_now()
                .await
                .expect("a minimum");
            assert_eq!(minimum, 696_739);

            for amount in [0, 299_999, 300_000, 450_000, minimum - 1] {
                let error = identity
                    .create_invitation(amount, 0, None, 1, 1, &UnreachableSigner, &crypto_provider)
                    .await
                    .expect_err("refused");
                std::assert_matches!(
                    error.dispatched_source(),
                    PlatformWalletError::IdentityFundingBelowMinimum {
                        funding_duffs,
                        minimum_duffs,
                    } if *funding_duffs == amount && *minimum_duffs == minimum
                );
                assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            }

            let error = identity
                .create_invitation(minimum, 0, None, 1, 1, &UnreachableSigner, &crypto_provider)
                .await
                .expect_err("the wallet holds no coins");
            assert!(
                !matches!(
                    error.dispatched_source(),
                    PlatformWalletError::IdentityFundingBelowMinimum { .. }
                ),
                "{error}"
            );
        }
    }

    /// The voucher is priced whatever version this SDK is pinned to: the invitee's wallet
    /// registers the keys, so an inviter whose SDK builds at protocol version 15 still prices
    /// the six keys of a network at 16, instead of being refused for its own pin.
    #[tokio::test]
    async fn should_price_a_voucher_at_the_networks_version_whatever_the_sdk_builds_at() {
        let latest = PlatformVersion::latest().protocol_version;
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::get(15).expect("version 15"))
            .build()
            .expect("a mock SDK");
        sdk.mock_verified_protocol_version(latest)
            .expect("a mock SDK takes a verified version");
        let (manager, wallet_id) = test_platform_wallet_manager_on(
            sdk,
            Arc::new(
                RecordingPersister::new().attesting(PersistenceCapabilities::INVITATION_CREATION),
            ),
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let crypto_provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

        let error = wallet
            .identity()
            .create_invitation(450_000, 0, None, 1, 1, &UnreachableSigner, &crypto_provider)
            .await
            .expect_err("refused");

        std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs: 450_000,
                minimum_duffs: 696_739,
            }
        );
    }

    /// A wallet removed and loaded again under its id while the voucher is priced: the old
    /// handle funds nothing from the new wallet, and says so before anything is built.
    #[tokio::test]
    async fn should_fund_no_voucher_from_a_wallet_replaced_while_it_was_priced() {
        let latest = PlatformVersion::latest().protocol_version;
        let (manager, wallet_id) = test_platform_wallet_manager_on(
            pinned_mock_sdk_on_network_at(latest),
            Arc::new(
                RecordingPersister::new().attesting(PersistenceCapabilities::INVITATION_CREATION),
            ),
        )
        .await;
        let original = manager
            .get_wallet(&wallet_id)
            .await
            .expect("the wallet")
            .identity()
            .clone();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let seed = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
            .unwrap()
            .to_seed("");
        let replacement = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("loaded again");
        assert_eq!(replacement.wallet_id(), wallet_id);
        let crypto_provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

        let error = original
            .create_invitation(800_000, 0, None, 1, 1, &UnreachableSigner, &crypto_provider)
            .await
            .expect_err("refused");

        std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::WalletRemovedBeforeSend(_)
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

mod funded_record {
    use crate::test_support::fixtures;
    use crate::test_support::noop_persistence;
    use crate::test_support::NoopTestEventHandler as NoopEventHandler;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    use dashcore::{OutPoint, Txid};
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use crate::changeset::{
        InvitationEntry, InvitationStatus, PersistenceError, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::events::PlatformEventHandler;
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::WalletId;
    use crate::{PlatformWallet, PlatformWalletError};

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    /// A backend that buffers what is stored until a flush writes it to `durable`; a flush that
    /// fails for good drops the buffer, and one that fails transiently keeps it.
    #[derive(Default)]
    struct BufferingPersistence {
        buffered: Mutex<Vec<PlatformWalletChangeSet>>,
        durable: Mutex<Vec<PlatformWalletChangeSet>>,
        overtaken_by: Mutex<Vec<WalletPersister>>,
        overtaking_puts_back: AtomicBool,
        overtaking: AtomicBool,
    }

    fn invitations_in(durable: &Mutex<Vec<PlatformWalletChangeSet>>) -> Vec<OutPoint> {
        durable
            .lock()
            .unwrap()
            .iter()
            .filter_map(|changeset| changeset.invitations.as_ref())
            .flat_map(|invitations| invitations.invitations.keys().copied())
            .collect()
    }

    impl BufferingPersistence {
        fn durable_invitations(&self) -> Vec<OutPoint> {
            invitations_in(&self.durable)
        }
    }

    impl PlatformWalletPersistence for BufferingPersistence {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.buffered.lock().unwrap().push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            let puts_back = self.overtaking_puts_back.load(Ordering::SeqCst);
            if self.overtaking.load(Ordering::SeqCst) {
                return Err(if puts_back {
                    PersistenceError::backend_with_kind(
                        PersistenceErrorKind::Transient,
                        "the disk is busy",
                    )
                } else {
                    PersistenceError::backend("the database is corrupt")
                });
            }
            let overtaking = self.overtaken_by.lock().unwrap().pop();
            if let Some(persister) = overtaking {
                let taken = std::mem::take(&mut *self.buffered.lock().unwrap());
                self.overtaking.store(true, Ordering::SeqCst);
                let overtook = persister.flush();
                self.overtaking.store(false, Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| error.is_transient() == puts_back));
                if puts_back {
                    self.buffered.lock().unwrap().extend(taken);
                }
                return Ok(());
            }
            let flushed = std::mem::take(&mut *self.buffered.lock().unwrap());
            self.durable.lock().unwrap().extend(flushed);
            Ok(())
        }

        noop_persistence!(load);
    }

    /// A backend that buffers what is stored until a flush writes it to `durable`, and that one
    /// flush, made from another thread, holds: the flush made once `next_flush_holds` is set takes
    /// the first record stored after it began, before that store returns, and stays inside the
    /// backend until released, when it fails for good and drops what it took. A flush made
    /// meanwhile finds the backend busy and fails transiently, leaving what is buffered where it
    /// is.
    struct HeldByAnotherFlush {
        buffered: Mutex<Vec<PlatformWalletChangeSet>>,
        durable: Mutex<Vec<PlatformWalletChangeSet>>,
        next_flush_holds: AtomicBool,
        holding: AtomicBool,
        handed_over: AtomicBool,
        entered: Mutex<mpsc::Sender<()>>,
        stored: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
        taken: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl HeldByAnotherFlush {
        fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
            let (entered, has_entered) = mpsc::channel();
            let (stored, is_stored) = mpsc::channel();
            let (taken, is_taken) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let backend = Arc::new(Self {
                buffered: Mutex::default(),
                durable: Mutex::default(),
                next_flush_holds: AtomicBool::new(false),
                holding: AtomicBool::new(false),
                handed_over: AtomicBool::new(false),
                entered: Mutex::new(entered),
                stored: (Mutex::new(stored), Mutex::new(is_stored)),
                taken: (Mutex::new(taken), Mutex::new(is_taken)),
                release: Mutex::new(released),
            });
            (backend, has_entered, release)
        }
    }

    impl PlatformWalletPersistence for HeldByAnotherFlush {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.buffered.lock().unwrap().push(changeset);
            if self.holding.load(Ordering::SeqCst) && !self.handed_over.swap(true, Ordering::SeqCst)
            {
                self.stored.0.lock().unwrap().send(()).unwrap();
                self.taken
                    .1
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.next_flush_holds.swap(false, Ordering::SeqCst) {
                self.holding.store(true, Ordering::SeqCst);
                self.entered.lock().unwrap().send(()).unwrap();
                self.stored
                    .1
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                let taken = std::mem::take(&mut *self.buffered.lock().unwrap());
                self.taken.0.lock().unwrap().send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                drop(taken);
                self.holding.store(false, Ordering::SeqCst);
                return Err(PersistenceError::backend("the database is corrupt"));
            }
            if self.holding.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the disk is busy",
                ));
            }
            let flushed = std::mem::take(&mut *self.buffered.lock().unwrap());
            self.durable.lock().unwrap().extend(flushed);
            Ok(())
        }

        noop_persistence!(load);
    }

    async fn wallet_on<P>(persistence: Arc<P>) -> Arc<PlatformWallet>
    where
        P: PlatformWalletPersistence + 'static,
    {
        let sdk = fixtures::mock_sdk();
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(sdk, persistence, handler));
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap()
    }

    fn funded_voucher() -> InvitationEntry {
        InvitationEntry {
            out_point: OutPoint::new(Txid::from_byte_array([7; 32]), 0),
            funding_index: 0,
            amount_duffs: 1_000_000,
            expiry_unix: 1,
            created_at_secs: 1,
            has_inviter: false,
            status: InvitationStatus::Created,
        }
    }

    #[tokio::test]
    async fn should_record_a_funded_invitation_again_when_another_flush_dropped_its_record() {
        let persistence = Arc::new(BufferingPersistence::default());
        let wallet = wallet_on(Arc::clone(&persistence)).await;
        let iw = wallet.identity();
        let voucher = funded_voucher();
        persistence
            .overtaken_by
            .lock()
            .unwrap()
            .push(iw.persister.clone());

        iw.record_funded_invitation(voucher.clone()).unwrap();

        assert!(persistence.overtaken_by.lock().unwrap().is_empty());
        assert_eq!(persistence.durable_invitations(), vec![voucher.out_point]);
    }

    #[tokio::test]
    async fn should_record_a_funded_invitation_another_flush_took_and_put_back() {
        let persistence = Arc::new(BufferingPersistence::default());
        let wallet = wallet_on(Arc::clone(&persistence)).await;
        let iw = wallet.identity();
        let voucher = funded_voucher();
        persistence
            .overtaking_puts_back
            .store(true, Ordering::SeqCst);
        persistence
            .overtaken_by
            .lock()
            .unwrap()
            .push(iw.persister.clone());

        iw.record_funded_invitation(voucher.clone()).unwrap();

        assert!(persistence.overtaken_by.lock().unwrap().is_empty());
        let on_disk = persistence.durable_invitations();
        assert!(
            !on_disk.is_empty()
                && on_disk
                    .iter()
                    .all(|out_point| *out_point == voucher.out_point),
            "the record is on disk: {on_disk:?}"
        );
    }

    #[tokio::test]
    async fn should_report_a_funded_invitation_unrecorded_when_another_flush_dropped_it_twice() {
        let persistence = Arc::new(BufferingPersistence::default());
        let wallet = wallet_on(Arc::clone(&persistence)).await;
        let iw = wallet.identity();
        persistence
            .overtaken_by
            .lock()
            .unwrap()
            .extend([iw.persister.clone(), iw.persister.clone()]);

        let unrecorded = iw.record_funded_invitation(funded_voucher());

        std::assert_matches!(&unrecorded, Err(PlatformWalletError::AssetLockTransaction(message))
                if message.contains("funded but its record could not be persisted"));
        assert!(persistence.overtaken_by.lock().unwrap().is_empty());
        assert!(persistence.durable_invitations().is_empty());
    }

    #[tokio::test]
    async fn should_record_a_funded_invitation_again_when_its_flush_failed_while_another_held_it() {
        let (persistence, has_entered, release) = HeldByAnotherFlush::new();
        let wallet = wallet_on(Arc::clone(&persistence)).await;
        let iw = wallet.identity();
        let voucher = funded_voucher();
        persistence.next_flush_holds.store(true, Ordering::SeqCst);
        let other = {
            let persister = iw.persister.clone();
            std::thread::spawn(move || persister.flush())
        };
        has_entered.recv_timeout(Duration::from_secs(10)).unwrap();

        let unrecorded = iw.record_funded_invitation(voucher.clone());

        release.send(()).unwrap();
        let other = other.join().unwrap();
        assert!(other.is_err_and(|error| !error.is_transient()));
        std::assert_matches!(&unrecorded, Err(PlatformWalletError::AssetLockTransaction(message))
                if message.contains("funded but its record could not be persisted"));
        assert!(invitations_in(&persistence.durable).is_empty());

        iw.persister.flush().unwrap();

        assert_eq!(
            invitations_in(&persistence.durable),
            vec![voucher.out_point]
        );
    }
}

// --- the classical DashPay pair a new identity no longer registers ---

mod classical_dashpay_pair {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::version::PlatformVersion;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::Network;
    use simple_signer::signer::SimpleSigner;

    use crate::test_support::{
        pinned_mock_sdk_on_network_at, test_platform_wallet_manager_on, NoopTestPersister,
    };
    use crate::wallet::identity::crypto::parse_invitation_uri;
    use crate::wallet::identity::network::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
    use crate::{PaymentDelivery, PlatformWalletError};

    fn key(
        id: KeyID,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        bounds: Option<ContractBounds>,
        data: Vec<u8>,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            contract_bounds: bounds,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// Where the network has the key exchange contract, a claim whose keys include the
    /// classical DashPay pair is refused before the invitation's transaction is fetched or
    /// anything is broadcast, naming the pair's keys, as not sent. The mock SDK answers no
    /// lookup, so a claim that went on would fail with another error.
    #[tokio::test]
    async fn should_refuse_a_claim_with_the_classical_dashpay_pair_before_anything_is_sent() {
        let latest = PlatformVersion::latest().protocol_version;
        let (manager, wallet_id) = test_platform_wallet_manager_on(
            pinned_mock_sdk_on_network_at(latest),
            Arc::new(NoopTestPersister),
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");

        let voucher = dashcore::PrivateKey::from_byte_array(&[0x11; 32], Network::Testnet)
            .expect("a voucher key")
            .to_wif();
        let invitation =
            parse_invitation_uri(&format!("dashpay://invite?assetlocktx=aa&pk={voucher}"))
                .expect("an invitation");

        let master = ExtendedPrivKey::new_master(Network::Testnet, &[7; 64]).expect("a master");
        let point = |index| {
            derive_ecdsa_identity_auth_keypair_from_master(&master, Network::Testnet, 0, index)
                .expect("a key")
                .public_key
                .to_vec()
        };
        let bounds = Some(ContractBounds::SingleContractDocumentType {
            id: SystemDataContract::Dashpay.id(),
            document_type_name: "contactRequest".to_string(),
        });
        let keys = BTreeMap::from([
            (
                0,
                key(
                    0,
                    KeyType::ML_DSA_65,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MASTER,
                    None,
                    dpp::util::ml_dsa_65::public_key_from_seed(&[3; 32]),
                ),
            ),
            (
                4,
                key(
                    4,
                    KeyType::ECDSA_SECP256K1,
                    Purpose::ENCRYPTION,
                    SecurityLevel::MEDIUM,
                    bounds.clone(),
                    point(4),
                ),
            ),
            (
                5,
                key(
                    5,
                    KeyType::ECDSA_SECP256K1,
                    Purpose::DECRYPTION,
                    SecurityLevel::MEDIUM,
                    bounds,
                    point(5),
                ),
            ),
        ]);

        let error = wallet
            .identity()
            .claim_invitation(invitation, 0, keys, &SimpleSigner::default(), None)
            .await
            .expect_err("refused");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::NewIdentityClassicalDashPayKeys { key_ids, network_version }
                    if *key_ids == vec![4, 5] && *network_version == latest
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// A malformed invitation link is refused before a claim looks anything up or sends anything:
/// not sent, with the parser's reason.
#[test]
fn should_refuse_a_malformed_invitation_link_as_not_sent() {
    for link in ["not a link", "dashpay://invite?assetlocktx=aa"] {
        let error = parse_invitation_link_for_claim(link).unwrap_err();

        assert_eq!(
            error.payment_delivery(),
            crate::PaymentDelivery::NotSent,
            "{link}: {error:?}"
        );
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(_)
            ),
            "{link}: {error:?}"
        );
    }
}
