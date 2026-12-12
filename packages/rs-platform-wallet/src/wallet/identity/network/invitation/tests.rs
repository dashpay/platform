use super::*;

/// A real DIP-13 invitation funding path ends in a NORMAL (non-hardened)
/// address-pool index. This is the record that a hardened-only gate silently
/// dropped, leaving the "Sent invitations" list empty despite a valid link.
#[test]
fn funding_index_extracted_from_non_hardened_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Hardened { index: 9 },
        ChildNumber::Normal { index: 1 }, // coin type — non-hardened in practice
        ChildNumber::Hardened { index: 5 },
        ChildNumber::Hardened { index: 3 },
        ChildNumber::Normal { index: 42 }, // funding index — non-hardened
    ]);
    assert_eq!(funding_index_from_path(&path), Some(42));
}

/// A hardened tail carries the index in the same field, so it is accepted too.
#[test]
fn funding_index_extracted_from_hardened_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Hardened { index: 9 },
        ChildNumber::Hardened { index: 3 },
        ChildNumber::Hardened { index: 7 },
    ]);
    assert_eq!(funding_index_from_path(&path), Some(7));
}

/// A 256-bit index cannot be a u32 funding index — skip rather than truncate.
#[test]
fn funding_index_none_for_256bit_tail() {
    let path = DerivationPath::from(vec![
        ChildNumber::Normal { index: 3 },
        ChildNumber::Normal256 { index: [0u8; 32] },
    ]);
    assert_eq!(funding_index_from_path(&path), None);
}

/// An empty path has no tail to read an index from.
#[test]
fn funding_index_none_for_empty_path() {
    let path = DerivationPath::from(Vec::<ChildNumber>::new());
    assert_eq!(funding_index_from_path(&path), None);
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

        noop_persistence!(load);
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
