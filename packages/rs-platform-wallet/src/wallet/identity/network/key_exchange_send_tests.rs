//! Writing a key exchange up to its sealed entry, over canned proved reads: real entries,
//! prepared and sealed by the SDK, signed by a seed-free signer that holds the test's keys,
//! then read back by the wallet's own reader from the canned buckets.

use dash_sdk::platform::key_exchange::{KeyExchangeProvedAt, KeyExchangeRecipientKeyRead};
use platform_encryption::{key_exchange_bucket, key_exchange_recovery, KEY_EXCHANGE_RECOVERY_LEN};

use super::*;
use crate::wallet::identity::network::key_exchange_send::{
    KeyExchangeSendOutcome, KeyExchangeSignature, KeyExchangeToSend, KeyExchangeWriteSource,
    KeyExchangeWriterCryptoProvider, KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS,
};
use crate::PaymentDelivery;

/// The device clock of a send: before the canned buckets' block time, so an exchange sealed
/// now reads back as appended later.
const NOW: TimestampMillis = APPENDED_AT - 60_000;

/// The block both identities are proved at unless a test moves one: a few seconds ago.
const PROVED_AT: KeyExchangeProvedAt = KeyExchangeProvedAt {
    height: 990,
    time_ms: NOW - 5_000,
};

/// The reader's crypto with what writing takes: the parties' signing keys (key id 1), by
/// identity index. `sealing_with` replaces the secret an identity's recovery blocks are sealed
/// under, as a signer that derives it at another path would.
struct WriterCrypto {
    reader: TestCrypto,
    signing_keys: BTreeMap<u32, SigningPrivateKey>,
    sealing_secrets: BTreeMap<u32, [u8; 32]>,
    signatures: AtomicUsize,
}

impl WriterCrypto {
    fn of(parties: &[&Party]) -> Self {
        Self {
            reader: TestCrypto::of(parties),
            signing_keys: parties
                .iter()
                .enumerate()
                .map(|(index, party)| (index as u32, party.signing_key))
                .collect(),
            sealing_secrets: parties
                .iter()
                .enumerate()
                .map(|(index, party)| (index as u32, party.recovery_secret))
                .collect(),
            signatures: AtomicUsize::new(0),
        }
    }

    fn signing_with(mut self, identity_index: u32, private_key: SigningPrivateKey) -> Self {
        self.signing_keys.insert(identity_index, private_key);
        self
    }

    fn sealing_with(mut self, identity_index: u32, secret: [u8; 32]) -> Self {
        self.sealing_secrets.insert(identity_index, secret);
        self
    }

    fn signatures(&self) -> usize {
        self.signatures.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl KeyExchangeCryptoProvider for WriterCrypto {
    async fn key_exchange_row(
        &self,
        identity_index: u32,
        identity_id: &Identifier,
    ) -> Result<u8, PlatformWalletError> {
        self.reader
            .key_exchange_row(identity_index, identity_id)
            .await
    }

    async fn open_key_exchange_recovery(
        &self,
        identity_index: u32,
        entry: &[u8],
    ) -> Result<Option<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>>, PlatformWalletError> {
        self.reader
            .open_key_exchange_recovery(identity_index, entry)
            .await
    }

    async fn key_exchange_decapsulate(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<KeyExchangeDecapsulation, PlatformWalletError> {
        self.reader
            .key_exchange_decapsulate(identity_index, key, kem_ciphertext)
            .await
    }
}

#[async_trait::async_trait]
impl KeyExchangeWriterCryptoProvider for WriterCrypto {
    async fn seal_key_exchange_recovery(
        &self,
        identity_index: u32,
        kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
        shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> Result<[u8; KEY_EXCHANGE_RECOVERY_LEN], PlatformWalletError> {
        let secret = self.sealing_secrets.get(&identity_index).expect("a secret");
        Ok(key_exchange_recovery(secret, kem_ciphertext, shared_secret))
    }

    async fn sign_key_exchange(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        message: &[u8; 32],
    ) -> Result<KeyExchangeSignature, PlatformWalletError> {
        let private_key = self.signing_keys.get(&identity_index).expect("a key");
        // The key-match check: the derived private key must be the registered key's.
        let derived =
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(private_key).expect("a public key");
        if derived.as_slice() != key.data().as_slice() {
            return Ok(KeyExchangeSignature::KeyNotHeld);
        }
        self.signatures.fetch_add(1, Ordering::SeqCst);
        Ok(KeyExchangeSignature::Signature(
            ml_dsa_65_ecdsa_p384::sign(message, private_key).expect("signed"),
        ))
    }
}

/// Canned proved reads of the writer and of the recipient's key.
struct WriteSource {
    initiator: Option<Identity>,
    initiator_proved_at: KeyExchangeProvedAt,
    recipient: KeyExchangeRecipientKeyRead,
    /// Every read fails, as a node that does not answer fails it.
    failing: bool,
}

impl WriteSource {
    /// `initiator` whole, and `recipient`'s key `recipient_key_id`, both proved at
    /// [`PROVED_AT`].
    fn new(initiator: &Party, recipient: &Party, recipient_key_id: KeyID) -> Self {
        Self {
            initiator: Some(initiator.identity()),
            initiator_proved_at: PROVED_AT,
            recipient: KeyExchangeRecipientKeyRead::Key {
                key: key_of(&recipient.identity(), recipient_key_id),
                proved_at: PROVED_AT,
            },
            failing: false,
        }
    }

    fn with_recipient(mut self, recipient: KeyExchangeRecipientKeyRead) -> Self {
        self.recipient = recipient;
        self
    }
}

fn key_of(identity: &Identity, key_id: KeyID) -> IdentityPublicKey {
    identity
        .public_keys()
        .get(&key_id)
        .expect("the key")
        .clone()
}

#[async_trait::async_trait]
impl KeyExchangeWriteSource for WriteSource {
    async fn initiator(
        &self,
        _id: Identifier,
    ) -> Result<(Option<Identity>, KeyExchangeProvedAt), PlatformWalletError> {
        if self.failing {
            return Err(not_answered());
        }
        Ok((self.initiator.clone(), self.initiator_proved_at))
    }

    async fn recipient_key(
        &self,
        _id: Identifier,
        _at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError> {
        if self.failing {
            return Err(not_answered());
        }
        Ok(self.recipient.clone())
    }
}

fn not_answered() -> PlatformWalletError {
    PlatformWalletError::Sdk(dash_sdk::Error::Generic(
        "the node did not answer".to_string(),
    ))
}

/// A block `age_ms` older than [`NOW`].
fn proved(age_ms: u64) -> KeyExchangeProvedAt {
    KeyExchangeProvedAt {
        height: 7,
        time_ms: NOW - age_ms,
    }
}

/// Seals an exchange from `wallet`'s identity 0, `initiator`, to `recipient`.
async fn seal(
    wallet: &PlatformWallet,
    source: &WriteSource,
    crypto: &WriterCrypto,
    initiator: &Party,
    recipient: &Party,
) -> Result<KeyExchangeToSend, PlatformWalletError> {
    wallet
        .identity()
        .seal_key_exchange_to_send(source, crypto, 0, &initiator.id, &recipient.id, NOW)
        .await
}

/// The refusal of a seal that must not succeed, checked to have paid and sent nothing.
async fn refused(
    wallet: &PlatformWallet,
    source: &WriteSource,
    crypto: &WriterCrypto,
    initiator: &Party,
    recipient: &Party,
) -> PlatformWalletError {
    let refusal = seal(wallet, source, crypto, initiator, recipient)
        .await
        .map(|_| ())
        .expect_err("the exchange is not sealed");
    assert_eq!(
        refusal.payment_delivery(),
        PaymentDelivery::NotSent,
        "{refusal:?}"
    );
    refusal
}

/// A send, step by step up to the payment and after it. The wallet seals an entry for the
/// bucket of the writer's row and the recipient's column, signed with the writer's key and
/// written to the key the proved read gave. Until the entry is in its bucket the outcome is
/// "not yet proved". Once it is appended, the wallet's own reader opens it from the writer's
/// row with the recovery secret, checks it against both identities, and the outcome is
/// "proved"; the recipient's wallet opens the same exchange from its column. A second send to
/// the same identity is then refused, with nothing signed.
#[tokio::test]
async fn should_seal_an_exchange_its_own_reader_proves_appended_and_the_recipient_opens() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &bob]);
    let identity = wallet.identity();

    assert_eq!(
        identity
            .key_exchange_initiator_index(&alice.id, &bob.id)
            .await
            .expect("alice writes"),
        0
    );
    identity
        .refuse_pending_key_exchange(&crypto, 0, &alice.id, &bob.id, &[])
        .await
        .expect("nothing is pending");
    identity
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, NOW)
        .await
        .expect("no exchange with bob yet");

    let KeyExchangeToSend { entry, sent } = seal(
        &wallet,
        &WriteSource::new(&alice, &bob, 5),
        &crypto,
        &alice,
        &bob,
    )
    .await
    .expect("sealed");
    assert_eq!(entry.len(), KEY_EXCHANGE_ENTRY_LEN);
    assert_eq!(sent.bucket, key_exchange_bucket(alice.row(), bob.column()));
    assert_eq!((sent.initiator_key_id, sent.recipient_key_id), (1, 5));
    assert_eq!(crypto.signatures(), 1);

    // Paid for, and not in its bucket yet from where the wallet reads
    assert_eq!(
        identity
            .key_exchange_send_outcome(&source, &crypto, &alice.id, sent.clone())
            .await,
        KeyExchangeSendOutcome::NotYetProved(sent.clone())
    );
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());

    source.append(sent.bucket, entry);
    let outcome = identity
        .key_exchange_send_outcome(&source, &crypto, &alice.id, sent.clone())
        .await;
    assert_eq!(outcome, KeyExchangeSendOutcome::Proved(sent.clone()));
    assert!(outcome.is_proved());
    let kept = book_of(&wallet, &alice.id).await;
    let kept = kept
        .exchange(&alice.id, &sent.exchange_id)
        .expect("the reader kept it");
    assert_eq!(
        (kept.initiator_id, kept.recipient_id, kept.bucket),
        (alice.id, bob.id, sent.bucket)
    );

    // The recipient reads the same exchange from its column
    let (bobs_wallet, _) = wallet_of(&[&bob]).await;
    let bobs_crypto = TestCrypto::of(&[&bob]);
    let report = bobs_wallet
        .identity()
        .sync_key_exchanges_from(&source, &bobs_crypto)
        .await
        .expect("bob syncs");
    assert_eq!(report.exchanges_opened, 1);
    assert!(book_of(&bobs_wallet, &bob.id)
        .await
        .exchange(&alice.id, &sent.exchange_id)
        .is_some());

    // A second send to bob: refused, nothing signed
    let again = identity
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, NOW)
        .await
        .expect_err("alice already keeps one with bob");
    assert!(
        matches!(again, PlatformWalletError::KeyExchangeAlreadyEstablished { counterparty } if counterparty == bob.id),
        "{again:?}"
    );
    assert_eq!(again.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!again.is_retryable());
    assert_eq!(crypto.signatures(), 1);
}

/// "Already established" is the read side's rule (`find_key_exchange`): a kept exchange stands
/// in the way of a new one only while its recipient holds the key it was written to as one an
/// exchange can be written to. Once the recipient disabled that key, or is proved not to hold
/// it, a new exchange is written, to the key in force. An exchange the other identity wrote
/// counts the same way, judged by the wallet's own key.
#[tokio::test]
async fn should_write_a_new_exchange_once_the_kept_one_s_recipient_key_is_disabled_or_rotated() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47), (6, 0x48)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &bob, &carol]);
    source.append_exchange(&alice.write_to(&bob, 5, 1));
    source.append_exchange(&carol.write_to(&alice, 5, 2));
    let identity = wallet.identity();
    // Judged after the kept entries' block
    let now = APPENDED_AT + 1;

    for counterparty in [&bob, &carol] {
        let established = identity
            .refuse_established_key_exchange(&source, &crypto, &alice.id, &counterparty.id, now)
            .await
            .expect_err("a usable exchange is kept");
        assert!(
            matches!(established, PlatformWalletError::KeyExchangeAlreadyEstablished { counterparty: with } if with == counterparty.id),
            "{established:?}"
        );
    }

    // Bob disables key 5, the key the kept exchange was written to
    source
        .identities
        .insert(bob.id, bob.identity_with_disabled(&[5]));
    identity
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, now)
        .await
        .expect("the kept exchange no longer takes new documents");
    // The new one goes to key 6, the key in force
    let rotated = WriteSource::new(&alice, &bob, 6);
    let KeyExchangeToSend { sent, .. } = wallet
        .identity()
        .seal_key_exchange_to_send(&rotated, &crypto, 0, &alice.id, &bob.id, now)
        .await
        .expect("a new exchange to the key in force");
    assert_eq!(sent.recipient_key_id, 6);

    // Proved not to hold the key at all: the same
    source.identities.insert(bob.id, bob.identity());
    source.without_named_keys.insert(bob.id);
    identity
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, now)
        .await
        .expect("a key proved absent takes no exchange");

    // A failed read of the recipient's keys is no verdict: not sent, and not "none kept"
    source.failing_identities.insert(bob.id);
    let unread = identity
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, now)
        .await
        .expect_err("the recipient's key was not read");
    assert!(
        matches!(unread, PlatformWalletError::RefusedBeforeDispatch { .. }),
        "{unread:?}"
    );
    assert_eq!(unread.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(crypto.signatures(), 1);
}

/// A saved, unconfirmed spend that carries an exchange from the writer to the recipient
/// refuses a second send for that pair, and only that pair: an exchange to someone else, one
/// another identity wrote, and an entry that is not an exchange do not.
#[tokio::test]
async fn should_refuse_a_send_while_an_exchange_for_the_pair_is_paid_and_unconfirmed() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let identity = wallet.identity();
    let saved = |sealed: SealedKeyExchange| (sealed.bucket, sealed.entry);

    let to_bob = [
        (0x11, vec![0xEE; KEY_EXCHANGE_ENTRY_LEN]),
        (0x12, vec![0xEE; 100]),
        saved(bob.write_to(&alice, 5, 3)),
        saved(alice.write_to(&bob, 5, 1)),
    ];
    let pending = identity
        .refuse_pending_key_exchange(&crypto, 0, &alice.id, &bob.id, &to_bob)
        .await
        .expect_err("an exchange to bob is unconfirmed");
    assert!(
        matches!(pending, PlatformWalletError::KeyExchangePending { recipient } if recipient == bob.id),
        "{pending:?}"
    );
    assert_eq!(pending.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!pending.is_retryable());

    identity
        .refuse_pending_key_exchange(&crypto, 0, &alice.id, &carol.id, &to_bob)
        .await
        .expect("nothing to carol is pending");
    assert_eq!(crypto.signatures(), 0);
}

/// What stops a send before anything is paid, each with its class. Only a proof of the
/// recipient's absence, or of every key it holds, says anything about the recipient; a stale
/// proof, a read that stopped at the bound and a failed read never do.
#[tokio::test]
async fn should_refuse_before_paying_and_never_take_an_unsettled_read_for_a_verdict() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let source = || WriteSource::new(&alice, &bob, 5);
    let too_old = KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS + 1;

    // Final, at a recent block
    let absent = source().with_recipient(KeyExchangeRecipientKeyRead::IdentityNotFound {
        proved_at: PROVED_AT,
    });
    let refusal = refused(&wallet, &absent, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeRecipientNotFound { recipient } if recipient == bob.id),
        "{refusal:?}"
    );
    assert!(!refusal.is_retryable());
    let keyless = source().with_recipient(KeyExchangeRecipientKeyRead::NoUsableKey {
        proved_at: PROVED_AT,
    });
    let refusal = refused(&wallet, &keyless, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeRecipientKeyMissing { recipient } if recipient == bob.id),
        "{refusal:?}"
    );
    assert!(!refusal.is_retryable());

    // Cannot tell: keys left unread at the bound, or pages of different blocks
    for (more_keys, retryable) in [(true, false), (false, true)] {
        let unsettled = source().with_recipient(KeyExchangeRecipientKeyRead::Unsettled {
            keys_read: 200,
            more_keys,
        });
        let refusal = refused(&wallet, &unsettled, &crypto, &alice, &bob).await;
        assert!(
            matches!(
                refusal,
                PlatformWalletError::KeyExchangeRecipientKeysUnsettled { keys_read: 200, .. }
            ),
            "{refusal:?}"
        );
        assert_eq!(refusal.is_retryable(), retryable);
    }

    // A node that is behind: whatever it proves, the send is refused as stale, to try again
    for stale in [
        KeyExchangeRecipientKeyRead::Key {
            key: key_of(&bob.identity(), 5),
            proved_at: proved(too_old),
        },
        KeyExchangeRecipientKeyRead::IdentityNotFound {
            proved_at: proved(too_old),
        },
        KeyExchangeRecipientKeyRead::NoUsableKey {
            proved_at: proved(too_old),
        },
    ] {
        let refusal = refused(
            &wallet,
            &source().with_recipient(stale),
            &crypto,
            &alice,
            &bob,
        )
        .await;
        assert!(
            matches!(
                refusal,
                PlatformWalletError::KeyExchangeProofStale { identity, proved_at_height: 7, age_ms }
                    if identity == bob.id && age_ms == too_old
            ),
            "{refusal:?}"
        );
        assert!(refusal.is_retryable());
    }
    let mut stale_writer = source();
    stale_writer.initiator_proved_at = proved(too_old);
    let refusal = refused(&wallet, &stale_writer, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeProofStale { identity, .. } if identity == alice.id),
        "{refusal:?}"
    );
    // At the bound itself the proof is still written from
    let mut at_the_bound = source();
    at_the_bound.initiator_proved_at = proved(KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS);
    seal(&wallet, &at_the_bound, &crypto, &alice, &bob)
        .await
        .map(|_| ())
        .expect("a proof at the bound");
    let signed = crypto.signatures();

    // A read that fails: not sent, and no verdict
    let mut unanswered = source();
    unanswered.failing = true;
    let refusal = refused(&wallet, &unanswered, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::RefusedBeforeDispatch { .. }),
        "{refusal:?}"
    );

    // The writer: proved absent, without a key that signs exchanges, or with one the seed does
    // not derive
    let mut gone = source();
    gone.initiator = None;
    let mut keyless_writer = source();
    keyless_writer.initiator = Some(Party::new(0xA0, &[(5, 0x45)]).identity_without_signing_key());
    for writer in [&gone, &keyless_writer] {
        let refusal = refused(&wallet, writer, &crypto, &alice, &bob).await;
        assert!(
            matches!(refusal, PlatformWalletError::KeyExchangeSigningKeyMissing { identity } if identity == alice.id),
            "{refusal:?}"
        );
        assert!(!refusal.is_retryable());
    }
    let another_seed = WriterCrypto::of(&[&alice]).signing_with(0, [0x99; 80]);
    let refusal = refused(&wallet, &source(), &another_seed, &alice, &bob).await;
    assert!(
        matches!(
            refusal,
            PlatformWalletError::KeyExchangeSigningKeyMissing { .. }
        ),
        "{refusal:?}"
    );
    assert_eq!(another_seed.signatures(), 0);
    assert_eq!(
        crypto.signatures(),
        signed,
        "nothing was signed for a refusal"
    );

    // A key the latest of the three times rules out: the recipient's proof is of a block past
    // the device clock, and its key was disabled before that block
    let mut disabled_since = bob.identity_with_disabled(&[5]);
    let disabled_at = NOW + 500;
    if let Some(IdentityPublicKey::V0(key)) = disabled_since.public_keys_mut().get_mut(&5) {
        key.disabled_at = Some(disabled_at);
    }
    let ahead = source().with_recipient(KeyExchangeRecipientKeyRead::Key {
        key: key_of(&disabled_since, 5),
        proved_at: KeyExchangeProvedAt {
            height: 991,
            time_ms: NOW + 1_000,
        },
    });
    let refusal = refused(&wallet, &ahead, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeNotSealed(_)),
        "{refusal:?}"
    );

    // A signer whose recovery block the seed would not open again: sealed, then refused
    let other_path = WriterCrypto::of(&[&alice]).sealing_with(0, [0x77; 32]);
    let refusal = refused(&wallet, &source(), &other_path, &alice, &bob).await;
    assert!(
        matches!(&refusal, PlatformWalletError::KeyExchangeNotSealed(reason) if reason.contains("recovery block")),
        "{refusal:?}"
    );
    assert!(!refusal.is_retryable());
}

/// The checks that read nothing: an exchange is between two identities, and its writer is one
/// the wallet holds.
#[tokio::test]
async fn should_refuse_a_writer_the_wallet_does_not_hold_and_an_exchange_to_itself() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let identity = wallet.identity();

    let to_itself = identity
        .key_exchange_initiator_index(&alice.id, &alice.id)
        .await
        .expect_err("one identity");
    assert!(
        matches!(to_itself, PlatformWalletError::KeyExchangeSameIdentity),
        "{to_itself:?}"
    );
    let not_held = identity
        .key_exchange_initiator_index(&bob.id, &alice.id)
        .await
        .expect_err("bob is not this wallet's");
    assert!(
        matches!(not_held, PlatformWalletError::IdentityNotFound(id) if id == bob.id),
        "{not_held:?}"
    );
    for refusal in [to_itself, not_held] {
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refusal.is_retryable());
    }
}

/// A scan that left an entry for a later sync cannot rule out an exchange the wallet already
/// wrote, so nothing is sent until the buckets are read to their end.
#[tokio::test]
async fn should_not_send_while_its_buckets_are_not_read_to_their_end() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &bob]);
    source.append_exchange(&alice.write_to(&bob, 5, 1));
    // The node proves the identities at a block before the one that appended the entry
    *source.proved_at_height.lock().unwrap() = 10;

    let behind = wallet
        .identity()
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, NOW)
        .await
        .expect_err("an entry of alice's row was left for later");
    assert!(
        matches!(
            behind,
            PlatformWalletError::KeyExchangeScanBehind {
                deferred_entries: 1
            }
        ),
        "{behind:?}"
    );
    assert_eq!(behind.payment_delivery(), PaymentDelivery::NotSent);
    assert!(behind.is_retryable());
    assert_eq!(crypto.signatures(), 0);

    // Once the node has caught up, the scan finds the exchange and the send is refused for it
    *source.proved_at_height.lock().unwrap() = 1_000_000;
    let established = wallet
        .identity()
        .refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, NOW)
        .await
        .expect_err("the exchange alice wrote is in her row");
    assert!(
        matches!(
            established,
            PlatformWalletError::KeyExchangeAlreadyEstablished { .. }
        ),
        "{established:?}"
    );
}

/// A host spawns a send, so the futures of its steps must be `Send`: the encapsulation's
/// randomness and the signer's answers are held across awaits.
#[tokio::test]
async fn should_give_send_steps_a_host_can_spawn() {
    fn spawnable<T: Send>(future: T) -> T {
        future
    }
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let source = TestSource::new(&[&alice, &bob]);
    let write_source = WriteSource::new(&alice, &bob, 5);
    let identity = wallet.identity();

    spawnable(identity.refuse_pending_key_exchange(&crypto, 0, &alice.id, &bob.id, &[]))
        .await
        .expect("nothing is pending");
    spawnable(identity.refuse_established_key_exchange(&source, &crypto, &alice.id, &bob.id, NOW))
        .await
        .expect("no exchange yet");
    let KeyExchangeToSend { sent, .. } = spawnable(identity.seal_key_exchange_to_send(
        &write_source,
        &crypto,
        0,
        &alice.id,
        &bob.id,
        NOW,
    ))
    .await
    .expect("sealed");
    assert!(
        !spawnable(identity.key_exchange_send_outcome(&source, &crypto, &alice.id, sent))
            .await
            .is_proved()
    );
}

/// Neither a signature nor an exchange id is printed by what a send hands back.
#[test]
fn should_not_print_a_signature_or_an_exchange_id() {
    let sent = KeyExchangeSent {
        exchange_id: [0xAB; 32],
        bucket: 0x6C,
        initiator_key_id: 5,
        recipient_key_id: 4,
    };
    let printed_sent =
        "KeyExchangeSent { bucket: 108, initiator_key_id: 5, recipient_key_id: 4, .. }";
    assert_eq!(
        format!("{:?}", KeyExchangeSendOutcome::Proved(sent.clone())),
        format!("Proved({printed_sent})")
    );
    assert_eq!(
        format!("{:?}", KeyExchangeSendOutcome::NotYetProved(sent)),
        format!("NotYetProved({printed_sent})")
    );
    assert_eq!(
        format!("{:?}", KeyExchangeSignature::Signature(vec![0xCD; 3_405])),
        "Signature(..)"
    );
    assert_eq!(
        format!("{:?}", KeyExchangeSignature::KeyNotHeld),
        "KeyNotHeld"
    );
}

impl Party {
    /// The identity as the network proves it once its signing key is gone: its
    /// `ML_KEM_768_ECDH_P384` keys only.
    fn identity_without_signing_key(&self) -> Identity {
        let mut identity = self.identity();
        identity.public_keys_mut().remove(&1);
        identity
    }
}

/// `PlatformWallet::send_key_exchange` as a whole, from its first check to its outcome, with
/// the network replaced by canned sources and the payment by a step that takes the sealed entry
/// and its bucket (`PlatformWallet::send_key_exchange_through`). Everything between is the
/// send's own: the funds check on a real shielded store, the saved spends read, the bucket
/// scan, the two proved reads, the SDK's prepare, the signer's signature, the seal, the
/// recovery self-check, and the read back that decides the outcome.
#[cfg(feature = "shielded")]
mod whole_send {
    use tokio::sync::Mutex as AsyncMutex;

    use super::*;
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
    use crate::wallet::shielded::{
        NetworkShieldedCoordinator, ShieldedNote, ShieldedStore, SubwalletId,
    };
    use crate::PlatformWalletManager;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    const SEED: [u8; 64] = [0x42; 64];

    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    /// The canned buckets, shared with the payment step so that it can append to them while
    /// the send reads them.
    struct SharedSource(AsyncMutex<TestSource>);

    #[async_trait::async_trait]
    impl KeyExchangeSource for SharedSource {
        async fn counts(&self) -> Result<[u64; KEY_EXCHANGE_BUCKETS], PlatformWalletError> {
            self.0.lock().await.counts().await
        }

        async fn page(
            &self,
            bucket: u8,
            start_position: u64,
        ) -> Result<KeyExchangePage, PlatformWalletError> {
            self.0.lock().await.page(bucket, start_position).await
        }

        async fn identity(&self, id: Identifier) -> Result<ProvedIdentity, PlatformWalletError> {
            self.0.lock().await.identity(id).await
        }

        async fn identity_keys(
            &self,
            id: Identifier,
            key_ids: &BTreeSet<KeyID>,
        ) -> Result<ProvedKeys, PlatformWalletError> {
            self.0.lock().await.identity_keys(id, key_ids).await
        }
    }

    /// A wallet holding `writer` at identity index 0, bound to a shielded store under `dir`
    /// whose account 0 holds one note when `funded`.
    async fn bound_wallet_of(
        dir: &std::path::Path,
        writer: &Party,
        funded: bool,
    ) -> (
        Arc<PlatformWalletManager<CapturingPersistence>>,
        Arc<PlatformWallet>,
        Arc<NetworkShieldedCoordinator>,
    ) {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk");
        let manager = Arc::new(PlatformWalletManager::new(
            Arc::new(sdk),
            Arc::new(CapturingPersistence::default()),
            Arc::new(Events),
        ));
        manager
            .configure_shielded(dir.join("tree.sqlite"))
            .await
            .expect("configured");
        let coordinator = manager.shielded_coordinator().await.expect("coordinator");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                &SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet");
        wallet
            .bind_shielded(&SEED, &[0], &coordinator)
            .await
            .expect("bound");
        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
            info.identity_manager
                .add_identity(
                    writer.identity(),
                    0,
                    wallet.wallet_id(),
                    &wallet.identity().persister,
                )
                .unwrap();
        }
        if funded {
            let note = ShieldedNote {
                position: 0,
                cmx: [1; 32],
                nullifier: [0x5F; 32],
                block_height: 1,
                is_spent: false,
                value: 1_000_000_000,
                note_data: vec![],
            };
            coordinator
                .store()
                .write()
                .await
                .save_note(SubwalletId::new(wallet.wallet_id(), 0), &note)
                .expect("a funded note");
        }
        (manager, wallet, coordinator)
    }

    /// The parties' proved reads, as a send judges them at the device's real clock.
    struct Now;

    impl Now {
        fn proved_at() -> KeyExchangeProvedAt {
            KeyExchangeProvedAt {
                height: 990,
                time_ms: crate::util::now_ms(),
            }
        }

        fn write_source(writer: &Party, recipient: &Party) -> WriteSource {
            let mut source = WriteSource::new(writer, recipient, 5);
            source.initiator_proved_at = Self::proved_at();
            source.recipient = KeyExchangeRecipientKeyRead::Key {
                key: key_of(&recipient.identity(), 5),
                proved_at: Self::proved_at(),
            };
            source
        }
    }

    /// The whole send, twice. First the payment takes the entry and its bucket and the node
    /// does not show the entry yet: the outcome is "not yet proved", and the wallet keeps
    /// nothing. Then the entry is in its bucket: a second call is refused by the wallet's own
    /// scan, before the signer or the payment is asked for anything, and the exchange the
    /// first call wrote is the one the wallet keeps. To another recipient, with a payment that
    /// appends the entry, the outcome is "proved". A payment whose result is unknown ends the
    /// send with the payment's own error, and one from an account without notes is refused
    /// before any key is read.
    #[tokio::test]
    async fn should_send_a_key_exchange_from_its_first_check_to_its_outcome() {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let carol = Party::new(0xC0, &[(5, 0x49)]);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob, &carol])));

        // The node does not show the entry yet
        let paid: AsyncMutex<Vec<(u8, Vec<u8>)>> = AsyncMutex::new(Vec::new());
        let to_bob = Now::write_source(&alice, &bob);
        let outcome = wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &bob.id,
                &crypto,
                &source,
                &to_bob,
                |bucket, entry| {
                    let paid = &paid;
                    async move {
                        paid.lock().await.push((bucket, entry));
                        Ok(())
                    }
                },
            )
            .await
            .expect("paid for");
        let (bucket, entry) = paid.lock().await.pop().expect("the payment took the entry");
        assert_eq!(bucket, key_exchange_bucket(alice.row(), bob.column()));
        assert_eq!(entry.len(), KEY_EXCHANGE_ENTRY_LEN);
        let KeyExchangeSendOutcome::NotYetProved(sent) = outcome else {
            panic!("the entry is not in its bucket yet: {outcome:?}");
        };
        assert_eq!(
            (sent.bucket, sent.initiator_key_id, sent.recipient_key_id),
            (bucket, 1, 5)
        );
        assert_eq!(crypto.signatures(), 1);
        assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());

        // Now it is: the wallet's scan finds it, and no second exchange is written
        source.0.lock().await.append(bucket, entry);
        let again = wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &bob.id,
                &crypto,
                &source,
                &to_bob,
                |_, _| async { panic!("nothing is paid for") },
            )
            .await
            .expect_err("the first exchange landed");
        assert!(
            matches!(again, PlatformWalletError::KeyExchangeAlreadyEstablished { counterparty } if counterparty == bob.id),
            "{again:?}"
        );
        assert_eq!(again.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(crypto.signatures(), 1, "nothing more was signed");
        assert!(book_of(&wallet, &alice.id)
            .await
            .exchange(&alice.id, &sent.exchange_id)
            .is_some());

        // To carol, with a payment that appends the entry: read back, proved
        let to_carol = Now::write_source(&alice, &carol);
        let outcome = wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &carol.id,
                &crypto,
                &source,
                &to_carol,
                |bucket, entry| {
                    let source = &source;
                    async move {
                        source.0.lock().await.append(bucket, entry);
                        Ok(())
                    }
                },
            )
            .await
            .expect("paid for");
        let KeyExchangeSendOutcome::Proved(to_carol_sent) = outcome else {
            panic!("the entry is in its bucket: {outcome:?}");
        };
        assert_eq!(
            to_carol_sent.bucket,
            key_exchange_bucket(alice.row(), carol.column())
        );
        let kept = book_of(&wallet, &alice.id).await;
        let kept = kept
            .exchange(&alice.id, &to_carol_sent.exchange_id)
            .expect("the reader kept it");
        assert_eq!((kept.initiator_id, kept.recipient_id), (alice.id, carol.id));
        // Carol's wallet opens it from her column
        let (carols_wallet, _) = wallet_of(&[&carol]).await;
        carols_wallet
            .identity()
            .sync_key_exchanges_from(&source, &TestCrypto::of(&[&carol]))
            .await
            .expect("carol syncs");
        assert!(book_of(&carols_wallet, &carol.id)
            .await
            .exchange(&alice.id, &to_carol_sent.exchange_id)
            .is_some());
    }

    /// A payment whose result is unknown ends the send with the payment's own error and class:
    /// the caller must not send again. One from an account without notes is refused before
    /// any key is read or anything is signed.
    #[tokio::test]
    async fn should_end_a_send_with_its_payment_s_error_and_refuse_one_without_notes() {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob])));
        let to_bob = Now::write_source(&alice, &bob);

        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let unconfirmed = wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &bob.id,
                &crypto,
                &source,
                &to_bob,
                |_, _| async {
                    Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create from shielded pool",
                        reason: "the node stopped answering".to_string(),
                    })
                },
            )
            .await
            .expect_err("the payment's result is unknown");
        assert!(
            matches!(
                unconfirmed,
                PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            ),
            "{unconfirmed:?}"
        );
        assert_eq!(unconfirmed.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!unconfirmed.is_retryable());
        assert_eq!(crypto.signatures(), 1);

        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, unfunded, coordinator) = bound_wallet_of(dir.path(), &alice, false).await;
        let crypto = WriterCrypto::of(&[&alice]);
        let refused = unfunded
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &bob.id,
                &crypto,
                &source,
                &to_bob,
                |_, _| async { panic!("nothing is paid for") },
            )
            .await
            .expect_err("no notes pay for it");
        assert!(
            matches!(
                refused,
                PlatformWalletError::KeyExchangeNoShieldedFunds { account: 0 }
            ),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(crypto.signatures(), 0);
        assert!(source.0.lock().await.pages_read().is_empty());
    }
}
