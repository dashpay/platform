use super::*;
use key_wallet::bip32::ChildIndex;

/// A real DIP-13 invitation funding path ends in a NORMAL (non-hardened)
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

// --- whose claim it was: only an identity the wallet records ---

mod claimant {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dash_sdk::platform::dashpay::{InvitationClaimStatus, InvitationError};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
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

    /// [`wallet`], with the manager that holds it.
    async fn wallet_in_manager() -> (
        Arc<crate::PlatformWalletManager<NoPlatformPersistence>>,
        IdentityWallet,
    ) {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::new(NoPlatformPersistence),
            handler,
        ));
        let wallet = recreate(&manager).await;
        (manager, wallet)
    }

    /// Create the test wallet in `manager`, under the id it always gets.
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

    /// The identity a claim from this wallet at `identity_index` creates:
    /// its key 0 is the wallet's own master key at that index.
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
        Identity::V0(IdentityV0 {
            id: Identifier::new([1; 32]),
            public_keys: BTreeMap::from([(0, master_key)]),
            balance: 0,
            revision: 0,
        })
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

    /// Record `identity` as this wallet's own at `identity_index`.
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

// --- create_invitation: the durable-persistence precondition ---

mod durability_gate {
    use crate::test_support::NoopTestEventHandler as NoopEventHandler;
    use std::sync::Arc;

    use crate::events::PlatformEventHandler;
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWalletError;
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
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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
            .expect_err("a non-durable backend must be refused");

        std::assert_matches!(
            err,
            PlatformWalletError::Persistence(_),
            "expected the durability refusal, got {err:?}"
        );
        assert!(
            format!("{err}").contains("persistence capabilities"),
            "the error must explain the missing capability contract, got: {err}"
        );
    }
}

// --- create_invitation: the funded voucher's record ---

mod funded_record {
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

    /// A backend that buffers what is stored until a flush writes it to
    /// `durable`; a flush that fails for good drops the buffer, and one
    /// that fails transiently keeps it.
    #[derive(Default)]
    struct BufferingPersistence {
        buffered: Mutex<Vec<PlatformWalletChangeSet>>,
        durable: Mutex<Vec<PlatformWalletChangeSet>>,
        /// One handle per flush still to be overtaken: a flush through
        /// the handle, as one from another thread would, takes what was
        /// buffered before such a flush writes, and fails; the overtaken
        /// flush then succeeds over nothing.
        overtaken_by: Mutex<Vec<WalletPersister>>,
        /// Whether the overtaking flush fails transiently, putting back
        /// what it took once the overtaken one is done, or for good,
        /// dropping it.
        overtaking_puts_back: AtomicBool,
        /// While set, a flush is the overtaking one, and fails.
        overtaking: AtomicBool,
    }

    /// The outpoints of the invitation records in `durable`, in order.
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
        /// The outpoints of the invitation records on disk, in order.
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
            // Taken in its own statement: the flush below comes back here.
            let overtaking = self.overtaken_by.lock().unwrap().pop();
            if let Some(persister) = overtaking {
                // The other flush holds what was buffered while this one
                // runs, over nothing.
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

    /// A backend that buffers what is stored until a flush writes it to
    /// `durable`, and that one flush, made from another thread, holds:
    /// the flush made once `next_flush_holds` is set takes the first
    /// record stored after it began, before that store returns, and
    /// stays inside the backend until released, when it fails for good
    /// and drops what it took. A flush made meanwhile finds the backend
    /// busy and fails transiently, leaving what is buffered where it is.
    struct HeldByAnotherFlush {
        buffered: Mutex<Vec<PlatformWalletChangeSet>>,
        durable: Mutex<Vec<PlatformWalletChangeSet>>,
        next_flush_holds: AtomicBool,
        /// While set, the flush that holds is inside the backend.
        holding: AtomicBool,
        /// Whether that flush has been handed a record.
        handed_over: AtomicBool,
        entered: Mutex<mpsc::Sender<()>>,
        stored: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
        taken: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl HeldByAnotherFlush {
        /// A new one, with what tells that the holding flush is inside
        /// the backend, and what releases it.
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
                // The other flush takes the record before a flush of
                // the storing call can.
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
                // Failed for good: what it took is gone.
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
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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

        assert!(persistence
            .overtaken_by
            .lock()
            .expect("overtaken")
            .is_empty());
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

        assert!(persistence
            .overtaken_by
            .lock()
            .expect("overtaken")
            .is_empty());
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
        assert!(persistence
            .overtaken_by
            .lock()
            .expect("overtaken")
            .is_empty());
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
        has_entered
            .recv_timeout(Duration::from_secs(10))
            .expect("the other flush is inside the backend");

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
