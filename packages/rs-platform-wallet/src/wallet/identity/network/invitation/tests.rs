use super::*;
use key_wallet::bip32::ChildIndex;

/// A real DIP-13 invitation funding path ends in a NORMAL (non-hardened)
/// address-pool index. This is the record that a hardened-only gate silently
/// dropped, leaving the "Sent invitations" list empty despite a valid link.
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

/// A hardened tail carries the index in the same field, so it is accepted too.
#[test]
fn funding_index_extracted_from_hardened_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Hardened(ChildIndex::new_const(3)),
        ChildNumber::Hardened(ChildIndex::new_const(7)),
    ]);
    assert_eq!(funding_index_from_path(&path), Some(7));
}

/// A 256-bit index cannot be a u32 funding index — skip rather than truncate.
#[test]
fn funding_index_none_for_256bit_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Normal(ChildIndex::new_const(3)),
        ChildNumber::Normal256([0u8; 32]),
    ]);
    assert_eq!(funding_index_from_path(&path), None);
}

/// An empty path has no tail to read an index from.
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
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    async fn wallet() -> IdentityWallet {
        wallet_in_manager().await.1
    }

    /// [`wallet`], with the manager that holds it.
    async fn wallet_in_manager() -> (
        Arc<crate::PlatformWalletManager<NoPlatformPersistence>>,
        IdentityWallet,
    ) {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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
            .expect("wallet creation")
            .identity()
            .clone()
    }

    /// The identity a claim from this wallet at `identity_index` creates:
    /// its key 0 is the wallet's own master key at that index.
    fn claimed_at(identity_index: u32) -> Identity {
        let master =
            ExtendedPrivKey::new_master(Network::Testnet, &seed()[..]).expect("master key");
        let public_key = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            Network::Testnet,
            identity_index,
            MASTER_KEY_INDEX,
        )
        .expect("derivable")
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
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id)
            .expect("wallet info");
        info.identity_manager
            .add_identity(
                identity.clone(),
                identity_index,
                wallet.wallet_id,
                &wallet.persister,
            )
            .expect("recorded");
        info.identity_manager
            .managed_identity_mut(&identity.id())
            .expect("managed")
            .wallet_id = Some(wallet.wallet_id);
    }

    /// Nobody claimed it: not ours.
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

    /// An identity that holds this wallet's own master key at the claimed
    /// index, but that the wallet does not record, is not shown to be
    /// ours: the status is unknown and a refusal naming it stays
    /// "claimed". Claim and status agree.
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
        assert!(matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: id, after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == id
        ));
    }

    /// An identity this wallet records (at any index) is its claim, for
    /// the status and for a refusal naming it; any other stays
    /// "claimed".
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
        assert!(matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationClaimedByThisWallet { identity_id } if identity_id == ours.id()
        ));
        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(theirs, true))
                .await,
            None
        );
        assert!(matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: theirs, after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == theirs
        ));
    }

    /// An identity this wallet only observed is not its claim, even when
    /// its row carries this wallet's id (as a store restores a lookup it
    /// recorded under the wallet's scope).
    #[tokio::test]
    async fn should_not_treat_an_observed_identity_as_this_wallets_claim() {
        let wallet = wallet().await;
        let observed = claimed_at(2);
        {
            let mut wm = wallet.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet.wallet_id)
                .expect("wallet info");
            info.identity_manager
                .add_out_of_wallet_identity(observed.clone(), &wallet.persister)
                .expect("observed");
            info.identity_manager
                .managed_identity_mut(&observed.id())
                .expect("managed")
                .wallet_id = Some(wallet.wallet_id);
        }

        assert_eq!(
            wallet
                .invitation_claimed_by_this_wallet(&status(observed.id(), true))
                .await,
            None
        );
        assert!(matches!(
            wallet
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: observed.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == observed.id()
        ));
    }

    /// A claimed invitation the preflight found is `NotSent` and not
    /// retryable, whether it is this wallet's claim or not; one found
    /// after Platform refused the submitted claim stays `MaybeSent`.
    /// Either way the refusal names the same variant for its code.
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
            assert!(matches!(
                preflight.dispatched_source(),
                PlatformWalletError::InvitationClaimedByThisWallet { .. }
                    | PlatformWalletError::InvitationAlreadyClaimed { .. }
            ));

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

    /// A handle whose wallet was removed and re-created under its id does
    /// not read the replacement's identities as its own claims; the
    /// replacement's own handle does.
    #[tokio::test]
    async fn should_not_read_a_replacement_wallets_identities_through_a_stale_handle() {
        let (manager, old) = wallet_in_manager().await;
        let ours = claimed_at(2);
        manager
            .remove_wallet(&old.wallet_id)
            .await
            .expect("removed");
        let replacement = recreate(&manager).await;
        assert_eq!(replacement.wallet_id, old.wallet_id);
        record(&replacement, &ours, 2).await;

        assert!(matches!(
            old.claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == ours.id()
        ));
        assert_eq!(
            old.invitation_claimed_by_this_wallet(&status(ours.id(), true))
                .await,
            None
        );
        assert!(matches!(
            replacement
                .claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true })
                .await,
            PlatformWalletError::InvitationClaimedByThisWallet { identity_id } if identity_id == ours.id()
        ));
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
    use std::sync::Arc;

    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWalletError;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::signer::{Signer, SignerMethod};
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
             abandon abandon abandon abandon abandon about";

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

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

    /// A bearer voucher key must never be produced by a wallet whose
    /// backend cannot durably persist the funding index: on a restart the
    /// index resets and the SAME key would be re-exported to a later
    /// invitation. `create_invitation` refuses up-front — before any
    /// funds move or keys derive.
    #[tokio::test]
    async fn create_invitation_requires_durable_persistence() {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(NoPlatformPersistence);
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .expect("wallet creation");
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

        assert!(
            matches!(err, PlatformWalletError::Persistence(_)),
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    use dashcore::{OutPoint, Txid};
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use crate::changeset::{
        ClientStartState, InvitationEntry, InvitationStatus, PersistenceError,
        PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::WalletId;
    use crate::{PlatformWallet, PlatformWalletError};

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
             abandon abandon abandon abandon abandon about";

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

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
            .expect("durable")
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
            self.buffered.lock().expect("buffered").push(changeset);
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
            let overtaking = self.overtaken_by.lock().expect("overtaken").pop();
            if let Some(persister) = overtaking {
                // The other flush holds what was buffered while this one
                // runs, over nothing.
                let taken = std::mem::take(&mut *self.buffered.lock().expect("buffered"));
                self.overtaking.store(true, Ordering::SeqCst);
                let overtook = persister.flush();
                self.overtaking.store(false, Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| error.is_transient() == puts_back));
                if puts_back {
                    self.buffered.lock().expect("buffered").extend(taken);
                }
                return Ok(());
            }
            let flushed = std::mem::take(&mut *self.buffered.lock().expect("buffered"));
            self.durable.lock().expect("durable").extend(flushed);
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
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
            self.buffered.lock().expect("buffered").push(changeset);
            if self.holding.load(Ordering::SeqCst) && !self.handed_over.swap(true, Ordering::SeqCst)
            {
                // The other flush takes the record before a flush of
                // the storing call can.
                self.stored
                    .0
                    .lock()
                    .expect("stored")
                    .send(())
                    .expect("the other flush waits");
                self.taken
                    .1
                    .lock()
                    .expect("taken")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("the other flush took the record");
            }
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.next_flush_holds.swap(false, Ordering::SeqCst) {
                self.holding.store(true, Ordering::SeqCst);
                self.entered
                    .lock()
                    .expect("entered")
                    .send(())
                    .expect("the test waits");
                self.stored
                    .1
                    .lock()
                    .expect("stored")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("a record is stored");
                let taken = std::mem::take(&mut *self.buffered.lock().expect("buffered"));
                self.taken
                    .0
                    .lock()
                    .expect("taken")
                    .send(())
                    .expect("the store waits");
                self.release
                    .lock()
                    .expect("release")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("released");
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
            let flushed = std::mem::take(&mut *self.buffered.lock().expect("buffered"));
            self.durable.lock().expect("durable").extend(flushed);
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    async fn wallet_on<P>(persistence: Arc<P>) -> Arc<PlatformWallet>
    where
        P: PlatformWalletPersistence + 'static,
    {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(sdk, persistence, handler));
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .expect("wallet creation")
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

    /// A funded voucher's record is not taken as recorded on the strength
    /// of a flush that succeeded over nothing, another flush of the
    /// wallet's records having taken it first and failed for good: it is
    /// stored once more, and is on disk when the call answers.
    #[tokio::test]
    async fn should_record_a_funded_invitation_again_when_another_flush_dropped_its_record() {
        let persistence = Arc::new(BufferingPersistence::default());
        let wallet = wallet_on(Arc::clone(&persistence)).await;
        let iw = wallet.identity();
        let voucher = funded_voucher();
        persistence
            .overtaken_by
            .lock()
            .expect("overtaken")
            .push(iw.persister.clone());

        iw.record_funded_invitation(voucher.clone())
            .expect("stored once more, and durable");

        assert!(
            persistence
                .overtaken_by
                .lock()
                .expect("overtaken")
                .is_empty(),
            "a flush was overtaken"
        );
        assert_eq!(
            persistence.durable_invitations(),
            vec![voucher.out_point],
            "the record is on disk"
        );
    }

    /// A funded voucher's record is not taken as recorded while another
    /// flush of the wallet's records holds it, a flush that then fails
    /// transiently and puts it back: the record is stored once more, and
    /// the flush that follows writes it.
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
            .expect("overtaken")
            .push(iw.persister.clone());

        iw.record_funded_invitation(voucher.clone())
            .expect("stored once more, and durable");

        assert!(
            persistence
                .overtaken_by
                .lock()
                .expect("overtaken")
                .is_empty(),
            "a flush was overtaken"
        );
        let on_disk = persistence.durable_invitations();
        assert!(
            !on_disk.is_empty()
                && on_disk
                    .iter()
                    .all(|out_point| *out_point == voucher.out_point),
            "the record is on disk: {on_disk:?}"
        );
    }

    /// When the record stored once more is dropped by another flush as
    /// well, the voucher is reported funded and unrecorded, as a flush
    /// that failed reports it, and no link follows: it is not reported
    /// recorded while on no disk.
    #[tokio::test]
    async fn should_report_a_funded_invitation_unrecorded_when_another_flush_dropped_it_twice() {
        let persistence = Arc::new(BufferingPersistence::default());
        let wallet = wallet_on(Arc::clone(&persistence)).await;
        let iw = wallet.identity();
        persistence
            .overtaken_by
            .lock()
            .expect("overtaken")
            .extend([iw.persister.clone(), iw.persister.clone()]);

        let unrecorded = iw.record_funded_invitation(funded_voucher());

        assert!(
            matches!(&unrecorded, Err(PlatformWalletError::AssetLockTransaction(message))
                if message.contains("funded but its record could not be persisted")),
            "{unrecorded:?}"
        );
        assert!(
            persistence
                .overtaken_by
                .lock()
                .expect("overtaken")
                .is_empty(),
            "both flushes were overtaken"
        );
        assert!(persistence.durable_invitations().is_empty(), "on no disk");
    }

    /// A funded voucher's record is stored once more when the call's own
    /// flush fails transiently while another flush of the wallet's
    /// records holds the record: that failure says nothing of a record
    /// the flush never took, and the other flush then fails for good and
    /// drops it. The voucher is reported unrecorded, no flush having
    /// written it yet, and the record stored once more is buffered
    /// still: the next flush writes it.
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

        release.send(()).expect("the other flush waits");
        let other = other.join().expect("the other flush returns");
        assert!(
            other.is_err_and(|error| !error.is_transient()),
            "the other flush dropped what it took"
        );
        assert!(
            matches!(&unrecorded, Err(PlatformWalletError::AssetLockTransaction(message))
                if message.contains("funded but its record could not be persisted")),
            "{unrecorded:?}"
        );
        assert!(
            invitations_in(&persistence.durable).is_empty(),
            "no flush wrote the record yet"
        );

        iw.persister.flush().expect("the next flush");

        assert_eq!(
            invitations_in(&persistence.durable),
            vec![voucher.out_point],
            "the record stored once more is on disk"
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
