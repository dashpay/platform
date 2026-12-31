//! Writing a key exchange up to its sealed entry, over canned proved reads: real entries,
//! prepared and sealed by the SDK, signed by a seed-free signer that holds the test's keys,
//! then read back by the wallet's own reader from the canned buckets.

use std::sync::atomic::AtomicBool;

use dash_sdk::platform::emergency_switches::EmergencySwitchStatus;
use dash_sdk::platform::key_exchange::{KeyExchangeProvedAt, KeyExchangeRecipientKeyRead};
use dash_sdk::platform::IdentityKeysQuery;
use dash_sdk::query_types::IdentityPublicKeys;
use dash_sdk::SdkBuilder;
use platform_encryption::{key_exchange_bucket, key_exchange_recovery, KEY_EXCHANGE_RECOVERY_LEN};

use super::*;
use crate::wallet::identity::network::key_exchange_send::{
    KeyExchangeSendOutcome, KeyExchangeSignature, KeyExchangeToSend, KeyExchangeWriteSource,
    KeyExchangeWriterCryptoProvider, KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS,
};
use crate::write_evidence::test_waits::{full_wait_in, metadata, waited_at};
use crate::write_evidence::{WriteEvidence, WriteStep};
use crate::{BlockTime, PaymentDelivery};

// Sending a contact request under an exchange, with the same parties, signer and bound wallet.
#[path = "private_contact_request_v2_send_tests.rs"]
mod contact_requests;

/// The device clock of a send: before the canned buckets' block time, so an exchange sealed
/// now reads back as appended later.
const NOW: TimestampMillis = APPENDED_AT - 60_000;

/// The block both identities are proved at unless a test moves one: a few seconds ago.
const PROVED_AT: KeyExchangeProvedAt = KeyExchangeProvedAt {
    height: 990,
    time_ms: NOW - 5_000,
};

/// A place where a test stops whoever reaches it next, once armed, until it lets them go on.
#[derive(Default)]
struct Stall {
    armed: AtomicBool,
    entered: Notify,
    let_go: Notify,
}

impl Stall {
    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    async fn reach(&self) {
        if self.armed.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.let_go.notified().await;
        }
    }
}

/// The reader's crypto with what writing takes: the parties' signing keys (key id 1), by
/// identity index. `sealing_with` replaces the secret an identity's recovery blocks are sealed
/// under, as a signer that derives it at another path would.
struct WriterCrypto {
    /// Where the signer may take its time to give the keys of an identity's contact requests.
    keys_stall: Stall,
    /// Where it may take its time to derive the addresses a request gives.
    roots_stall: Stall,
    /// Where it may take its time to sign an exchange.
    signature_stall: Stall,
    /// Where it may take its time to give the key of an account a contact pays to.
    account_stall: Stall,
    reader: TestCrypto,
    signing_keys: BTreeMap<u32, SigningPrivateKey>,
    sealing_secrets: BTreeMap<u32, [u8; 32]>,
    signatures: AtomicUsize,
}

impl WriterCrypto {
    fn of(parties: &[&Party]) -> Self {
        Self {
            keys_stall: Stall::default(),
            roots_stall: Stall::default(),
            signature_stall: Stall::default(),
            account_stall: Stall::default(),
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

    async fn contact_request_v2_keys(
        &self,
        identity_index: u32,
    ) -> Result<ContactRequestV2Keys, PlatformWalletError> {
        self.keys_stall.reach().await;
        self.reader.contact_request_v2_keys(identity_index).await
    }

    async fn contact_request_v2_address_roots(
        &self,
        account: u32,
        own_id: &Identifier,
        contact_id: &Identifier,
        version: u32,
    ) -> Result<[[u8; 32]; DASHPAY_ADDRESS_ROOTS_PER_REQUEST], PlatformWalletError> {
        self.roots_stall.reach().await;
        self.reader
            .contact_request_v2_address_roots(account, own_id, contact_id, version)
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

    async fn key_exchange_wrapping_key(
        &self,
    ) -> Result<KeyExchangeWrappingKey, PlatformWalletError> {
        self.reader.key_exchange_wrapping_key().await
    }

    async fn store_key_exchange_wrapping_key(
        &self,
        key: &[u8; 32],
    ) -> Result<(), PlatformWalletError> {
        self.reader.store_key_exchange_wrapping_key(key).await
    }
}

/// The seed binding check's half, answered by the reader's crypto, whose seed is the wallet's.
#[async_trait::async_trait]
impl ContactCryptoProvider for WriterCrypto {
    async fn receiving_xpub(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        // DIP-15 accounts are under m/9'/coin'/15'
        if path.to_string().contains("/15'/") {
            self.account_stall.reach().await;
        }
        self.reader.receiving_xpub(path).await
    }

    async fn ecdh_shared_secret(
        &self,
        path: &DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
        self.reader.ecdh_shared_secret(path, peer).await
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        self.reader.export_auto_accept_private_key(path).await
    }

    async fn auto_accept_key(
        &self,
        path: &DerivationPath,
        owner_id: &Identifier,
    ) -> Result<AutoAcceptKey, PlatformWalletError> {
        self.reader.auto_accept_key(path, owner_id).await
    }

    async fn account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError> {
        self.reader
            .account_reference(path, compact_xpub, account_index, version)
            .await
    }

    async fn unmask_account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        self.reader
            .unmask_account_reference(path, compact_xpub, account_reference)
            .await
    }

    async fn contact_info_seal(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        self.reader
            .contact_info_seal(
                root_path,
                derivation_index,
                contact_id,
                private_data_plaintext,
                private_data_iv,
            )
            .await
    }

    async fn contact_info_open(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        self.reader
            .contact_info_open(
                root_path,
                derivation_index,
                enc_to_user_id,
                private_data_blob,
            )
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
        self.signature_stall.reach().await;
        let private_key = self.signing_keys.get(&identity_index).expect("a key");
        // The key-match check: the derived private key must be the registered key's.
        let derived = ecdsa_p384::public_key_from_private_key(private_key).expect("a public key");
        if derived.as_slice() != key.data().as_slice() {
            return Ok(KeyExchangeSignature::KeyNotHeld);
        }
        self.signatures.fetch_add(1, Ordering::SeqCst);
        Ok(KeyExchangeSignature::Signature(
            ecdsa_p384::sign(message, private_key).expect("signed"),
        ))
    }
}

/// Canned proved reads of the writer, of the recipient's key and of the bucket counts.
struct WriteSource {
    initiator: Option<Identity>,
    initiator_proved_at: KeyExchangeProvedAt,
    recipient: KeyExchangeRecipientKeyRead,
    /// The count of every bucket, as the send's own proved read gives it: no entry anywhere
    /// unless a test counts some.
    counts: [u64; KEY_EXCHANGE_BUCKETS],
    counted_at: KeyExchangeProvedAt,
    /// The block the first count read is proved at, when a test has a node serve it from
    /// another block than the reads after it.
    first_counted_at: Mutex<Option<KeyExchangeProvedAt>>,
    /// Every read fails, as a node that does not answer fails it.
    failing: bool,
    /// The status of the `KeyTypeEcdsaP384` switch: not off unless a test turns it off.
    ecdsa_p384_switch: EmergencySwitchStatus,
    /// The heights the reads of the switch are proved at, the first read first: the last one
    /// answers every read after it. Level with the identity proofs unless a test moves it.
    cut_off_proved_at: Mutex<Vec<u64>>,
    /// How many times the switch was read.
    cut_off_reads: AtomicUsize,
    /// The latest block any read through the source was proved at, the reads of a scan before
    /// the send included: no later than the identities' proofs unless a test raises it.
    latest_proved_height: u64,
}

impl WriteSource {
    /// `initiator` whole, and `recipient`'s key `recipient_key_id`, both proved at
    /// [`PROVED_AT`], as the counts are.
    fn new(initiator: &Party, recipient: &Party, recipient_key_id: KeyID) -> Self {
        Self {
            initiator: Some(initiator.identity()),
            initiator_proved_at: PROVED_AT,
            recipient: KeyExchangeRecipientKeyRead::Key {
                key: key_of(&recipient.identity(), recipient_key_id),
                proved_at: PROVED_AT,
            },
            counts: [0; KEY_EXCHANGE_BUCKETS],
            counted_at: PROVED_AT,
            first_counted_at: Mutex::new(None),
            failing: false,
            ecdsa_p384_switch: EmergencySwitchStatus::default(),
            cut_off_proved_at: Mutex::new(vec![PROVED_AT.height]),
            cut_off_reads: AtomicUsize::new(0),
            latest_proved_height: 0,
        }
    }

    fn with_recipient(mut self, recipient: KeyExchangeRecipientKeyRead) -> Self {
        self.recipient = recipient;
        self
    }

    /// The counts of `buckets`, as a node that holds them all proves them.
    fn counting(mut self, buckets: &TestSource) -> Self {
        self.counts = counts_of(buckets);
        self
    }
}

/// The number of entries in every bucket of `buckets`.
fn counts_of(buckets: &TestSource) -> [u64; KEY_EXCHANGE_BUCKETS] {
    let mut counts = [0u64; KEY_EXCHANGE_BUCKETS];
    for (bucket, entries) in &buckets.buckets {
        counts[*bucket as usize] = entries.len() as u64;
    }
    counts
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
    async fn signing_key(
        &self,
        id: Identifier,
        key_id: KeyID,
    ) -> Result<(Option<IdentityPublicKey>, KeyExchangeProvedAt), PlatformWalletError> {
        let writer = self.initiator.as_ref().unwrap();
        assert_eq!(id, writer.id());
        let mut proved_at = self.initiator_proved_at;
        proved_at.height = proved_at
            .height
            .max(self.latest_proved_height)
            .max(PROVED_AT.height);
        Ok((writer.public_keys().get(&key_id).cloned(), proved_at))
    }

    async fn initiator(
        &self,
        _id: Identifier,
    ) -> Result<(Option<Identity>, BlockTime), PlatformWalletError> {
        if self.failing {
            return Err(not_answered());
        }
        Ok((
            self.initiator.clone(),
            BlockTime::new(
                self.initiator_proved_at.height,
                0,
                self.initiator_proved_at.time_ms,
            ),
        ))
    }

    async fn bucket_counts(
        &self,
    ) -> Result<([u64; KEY_EXCHANGE_BUCKETS], KeyExchangeProvedAt), PlatformWalletError> {
        if self.failing {
            return Err(not_answered());
        }
        let first = self.first_counted_at.lock().unwrap().take();
        Ok((self.counts, first.unwrap_or(self.counted_at)))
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

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        if self.failing {
            return Err(not_answered());
        }
        self.cut_off_reads.fetch_add(1, Ordering::SeqCst);
        let proved_at = {
            let mut heights = self.cut_off_proved_at.lock().unwrap();
            if heights.len() > 1 {
                heights.remove(0)
            } else {
                heights[0]
            }
        };
        Ok(signing_cut_off_of(
            self.ecdsa_p384_switch.clone(),
            proved_at,
        ))
    }

    fn latest_proved_height(&self) -> u64 {
        self.latest_proved_height
    }
}

#[tokio::test]
async fn should_reread_only_the_proved_signing_key() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let key = key_of(&alice.identity(), 1);
    for (response, expected) in [
        (
            Some([(1, Some(key.clone()))].into_iter().collect()),
            Some(key),
        ),
        (Some([(1, None)].into_iter().collect()), None),
        (None, None),
    ] {
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .set_response_height(PROVED_AT.height)
            .set_response_time_ms(NOW)
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(
                IdentityKeysQuery::new(alice.id, vec![1]),
                response,
            )
            .await
            .unwrap();
        let (read, proved_at) = sdk.signing_key(alice.id, 1).await.unwrap();
        assert_eq!(read, expected);
        assert_eq!(proved_at.height, PROVED_AT.height);
        assert_eq!(proved_at.time_ms, NOW);
    }

    let unproved = SdkBuilder::new_mock().with_proofs(false).build().unwrap();
    assert!(matches!(
        unproved.signing_key(alice.id, 1).await,
        Err(PlatformWalletError::IdentityLookupFailed {
            identity_id,
            source: dash_sdk::Error::Config(_),
        }) if identity_id == alice.id
    ));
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

/// Reads `initiator`, `wallet`'s identity 0, and seals an exchange from it to `recipient`, as a
/// send does, with the device clock at `clock`.
async fn seal_with(
    wallet: &PlatformWallet,
    source: &WriteSource,
    crypto: &WriterCrypto,
    initiator: &Party,
    recipient: &Party,
    clock: &(dyn Fn() -> TimestampMillis + Send + Sync),
) -> Result<KeyExchangeToSend<()>, PlatformWalletError> {
    let identity = wallet.identity();
    let (writer, proved_at) = identity
        .read_key_exchange_writer(source, &initiator.id, clock)
        .await?;
    identity
        .seal_key_exchange_to_send(
            source,
            crypto,
            0,
            &writer,
            proved_at,
            &recipient.id,
            clock,
            |_| Ok(()),
        )
        .await
}

/// [`seal_with`] the device clock at [`NOW`].
async fn seal(
    wallet: &PlatformWallet,
    source: &WriteSource,
    crypto: &WriterCrypto,
    initiator: &Party,
    recipient: &Party,
) -> Result<KeyExchangeToSend<()>, PlatformWalletError> {
    seal_with(wallet, source, crypto, initiator, recipient, &|| NOW).await
}

/// The block the writer is read at in the tests that do not move it: past every canned entry.
const WRITER_PROVED_AT_HEIGHT: u64 = 1_000_000;

/// Whether `wallet`'s identity 0, `writer`, may write a new exchange to `recipient`: its
/// reading of `exchanges` held to the counts `identities` proves, with the device clock at
/// `now`, its last key exchange payment settled at `settled_at_height`, and the writer read
/// at [`WRITER_PROVED_AT_HEIGHT`].
#[allow(clippy::too_many_arguments)]
async fn may_write_with(
    wallet: &PlatformWallet,
    exchanges: &dyn KeyExchangeSource,
    identities: &WriteSource,
    crypto: &WriterCrypto,
    writer: &Party,
    recipient: &Party,
    now: TimestampMillis,
    settled_at_height: u64,
) -> Result<(), PlatformWalletError> {
    let established = wallet
        .identity()
        .established_key_exchange(
            exchanges,
            identities,
            crypto,
            0,
            &writer.id,
            &recipient.id,
            &move || now,
            settled_at_height,
            WRITER_PROVED_AT_HEIGHT,
        )
        .await?;
    match established {
        Some(exchange) => Err(PlatformWalletError::KeyExchangeAlreadyEstablished {
            counterparty: exchange.counterparty(&writer.id),
        }),
        None => Ok(()),
    }
}

/// [`may_write_with`] counts that are those of `exchanges`, proved now, and no payment
/// settled yet.
async fn may_write(
    wallet: &PlatformWallet,
    exchanges: &TestSource,
    crypto: &WriterCrypto,
    writer: &Party,
    recipient: &Party,
    now: TimestampMillis,
) -> Result<(), PlatformWalletError> {
    let mut identities = WriteSource::new(writer, recipient, 5).counting(exchanges);
    identities.counted_at.time_ms = now;
    may_write_with(
        wallet,
        exchanges,
        &identities,
        crypto,
        writer,
        recipient,
        now,
        0,
    )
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
    may_write(&wallet, &source, &crypto, &alice, &bob, NOW)
        .await
        .expect("no exchange with bob yet");

    let KeyExchangeToSend { entry, sent, .. } = seal(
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
    let again = may_write(&wallet, &source, &crypto, &alice, &bob, NOW)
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

/// The outcome is read from the book whatever the read back gave. The reader keeps each page
/// before it reads the next, so a read back that fails on a later page has already kept the
/// paid exchange: it is "proved", and the caller is not told to wait for an exchange the wallet
/// holds. A read back that fails before the exchange's page keeps nothing: "not yet proved".
#[tokio::test]
async fn should_report_a_paid_exchange_proved_when_the_read_back_failed_after_keeping_it() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let identity = wallet.identity();
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &bob]);
    let KeyExchangeToSend { entry, sent, .. } = seal(
        &wallet,
        &WriteSource::new(&alice, &bob, 5),
        &crypto,
        &alice,
        &bob,
    )
    .await
    .expect("sealed");
    // The exchange, then another entry of its bucket, each on a page of its own
    source.page_size = 1;
    source.append(sent.bucket, entry);
    source.append_noise(sent.bucket);

    // The node does not serve the exchange's page: nothing is kept
    *source.failing_page.lock().unwrap() = Some((sent.bucket, 0));
    assert_eq!(
        identity
            .key_exchange_send_outcome(&source, &crypto, &alice.id, sent.clone())
            .await,
        KeyExchangeSendOutcome::NotYetProved(sent.clone())
    );
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());

    // It serves that page and not the next: the sync fails, and the exchange is kept
    *source.failing_page.lock().unwrap() = Some((sent.bucket, 1));
    assert_eq!(
        identity
            .key_exchange_send_outcome(&source, &crypto, &alice.id, sent.clone())
            .await,
        KeyExchangeSendOutcome::Proved(sent.clone())
    );
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&alice.id, &sent.exchange_id)
        .is_some());
}

/// A key expires at a time its proof already names, and a signer may take minutes. The
/// recipient's key is judged again once the entry is sealed, at the clock as it is then: an
/// entry whose recipient key expired while it was signed is not handed over to be paid for,
/// though both proofs are still recent. The refusal names the key and is to be retried: the
/// next send reads the keys again. A key that expires after the entry is handed over is not
/// seen here: the entry lands in a later block still.
///
/// The writer's own signing key cannot expire this way. A key with an expiry signs no
/// exchange, so the writer is told it holds no signing key before anything is signed.
#[tokio::test]
async fn should_not_hand_over_an_entry_whose_key_expired_while_it_was_signed() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    // Two minutes from now, and the signer returns a minute after that: both inside the
    // bound the proofs are held to
    let expires_at = NOW + 120_000;
    let expiring = |identity: &Identity, key_id: KeyID| {
        key_of(identity, key_id).with_limits(None, Some(expires_at))
    };
    let signed = std::sync::atomic::AtomicU64::new(0);
    let expires_while_signing = || {
        if crypto.signatures() as u64 > signed.load(std::sync::atomic::Ordering::SeqCst) {
            expires_at + 60_000
        } else {
            NOW
        }
    };
    let assert_refused = |refusal: PlatformWalletError, of: Identifier, key: KeyID| {
        assert!(
            matches!(
                refusal,
                PlatformWalletError::KeyExchangeKeyNoLongerInForce { identity, key_id }
                    if identity == of && key_id == key
            ),
            "{refusal:?}"
        );
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert!(refusal.is_retryable());
    };

    // The recipient's key expires while the writer signs
    let to_expiring =
        WriteSource::new(&alice, &bob, 5).with_recipient(KeyExchangeRecipientKeyRead::Key {
            key: expiring(&bob.identity(), 5),
            proved_at: PROVED_AT,
        });
    let refusal = seal_with(
        &wallet,
        &to_expiring,
        &crypto,
        &alice,
        &bob,
        &expires_while_signing,
    )
    .await
    .map(|_| ())
    .expect_err("bob's key expired while alice signed");
    assert_refused(refusal, bob.id, 5);
    assert_eq!(
        crypto.signatures(),
        1,
        "the entry was signed before the key expired"
    );

    // With the clock still, the same read seals: the recipient's key has not expired yet
    signed.store(u64::MAX, std::sync::atomic::Ordering::SeqCst);
    seal_with(
        &wallet,
        &to_expiring,
        &crypto,
        &alice,
        &bob,
        &expires_while_signing,
    )
    .await
    .map(|_| ())
    .expect("the recipient's key is in force until the entry is handed over");

    // The writer's own signing key with an expiry signs nothing, expired or not
    let signatures = crypto.signatures();
    let mut from_expiring = WriteSource::new(&alice, &bob, 5);
    from_expiring.initiator = Some(identity_with_keys_of(
        alice.id,
        alice.identity().public_keys().values().map(|key| {
            if key.id() == 1 {
                expiring(&alice.identity(), 1)
            } else {
                key.clone()
            }
        }),
    ));
    let refusal = seal_with(
        &wallet,
        &from_expiring,
        &crypto,
        &alice,
        &bob,
        &expires_while_signing,
    )
    .await
    .map(|_| ())
    .expect_err("alice's only signing key has an expiry");
    assert!(
        matches!(
            refusal,
            PlatformWalletError::KeyExchangeSigningKeyMissing { identity } if identity == alice.id
        ),
        "{refusal:?}"
    );
    assert!(!refusal.is_retryable());
    assert_eq!(
        crypto.signatures(),
        signatures,
        "nothing was signed with a key that has an expiry"
    );
}

/// The identity `id` holding `keys`, as a proved read gives one.
fn identity_with_keys_of(
    id: Identifier,
    keys: impl IntoIterator<Item = IdentityPublicKey>,
) -> Identity {
    Identity::V0(IdentityV0 {
        id,
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    })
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
    // Judged after the kept entries' block
    let now = APPENDED_AT + 1;

    for counterparty in [&bob, &carol] {
        let established = may_write(&wallet, &source, &crypto, &alice, counterparty, now)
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
    may_write(&wallet, &source, &crypto, &alice, &bob, now)
        .await
        .expect("the kept exchange no longer takes new documents");
    // The new one goes to key 6, the key in force
    let rotated = WriteSource::new(&alice, &bob, 6);
    let KeyExchangeToSend { sent, .. } =
        seal_with(&wallet, &rotated, &crypto, &alice, &bob, &move || now)
            .await
            .expect("a new exchange to the key in force");
    assert_eq!(sent.recipient_key_id, 6);

    // Proved not to hold the key at all: the same
    source.identities.insert(bob.id, bob.identity());
    source.without_named_keys.insert(bob.id);
    may_write(&wallet, &source, &crypto, &alice, &bob, now)
        .await
        .expect("a key proved absent takes no exchange");

    // A failed read of the recipient's keys is no verdict: not sent, and not "none kept"
    source.failing_identities.insert(bob.id);
    let unread = may_write(&wallet, &source, &crypto, &alice, &bob, now)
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

/// Once the network turns ECDSA P-384 off, a send is refused before anything is signed or
/// paid, whatever the recipient's keys show: every reader refuses an exchange appended from
/// then on. It is final. A pause of the switch stops no send.
#[tokio::test]
async fn should_refuse_a_send_once_ecdsa_p384_is_off_and_not_during_a_pause() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let off_since_ms = PROVED_AT.time_ms - 1;

    let mut off = WriteSource::new(&alice, &bob, 5);
    off.ecdsa_p384_switch = ecdsa_p384_off_since(off_since_ms);
    let refusal = refused(&wallet, &off, &crypto, &alice, &bob).await;
    assert!(
        matches!(
            refusal,
            PlatformWalletError::KeyExchangeSigningTurnedOff { off_since_ms: since }
                if since == off_since_ms
        ),
        "{refusal:?}"
    );
    assert!(!refusal.is_retryable());
    assert_eq!(crypto.signatures(), 0, "nothing was signed");

    let mut paused = WriteSource::new(&alice, &bob, 5);
    paused.ecdsa_p384_switch = EmergencySwitchStatus::default()
        .advance(1, 4, off_since_ms, dpp::version::PlatformVersion::latest())
        .expect("advances");
    assert!(paused.ecdsa_p384_switch.is_paused_at(PROVED_AT.time_ms));
    seal(&wallet, &paused, &crypto, &alice, &bob)
        .await
        .expect("a pause stops no send");
}

/// A switch proved not off at a block before the identities' proofs says nothing of the blocks
/// since, and a node may serve it from the block before the latest. The send reads it once
/// more: caught up, the send goes on; still behind, it is refused, retryably, with nothing
/// signed. A switch that the second read proves off refuses the send for good.
#[tokio::test]
async fn should_not_send_on_a_switch_proved_before_the_identities() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let behind = PROVED_AT.height - 1;

    // Behind once, then caught up
    let caught_up = WriteSource::new(&alice, &bob, 5);
    *caught_up.cut_off_proved_at.lock().unwrap() = vec![behind, PROVED_AT.height];
    seal(&wallet, &caught_up, &crypto, &alice, &bob)
        .await
        .expect("the second read is at the identities' block");
    assert_eq!(caught_up.cut_off_reads.load(Ordering::SeqCst), 2);

    // Behind both times
    let signed_before = crypto.signatures();
    let stale = WriteSource::new(&alice, &bob, 5);
    *stale.cut_off_proved_at.lock().unwrap() = vec![behind];
    let refusal = refused(&wallet, &stale, &crypto, &alice, &bob).await;
    assert!(
        matches!(
            refusal,
            PlatformWalletError::KeyExchangeSigningCutOffStale {
                proved_at_height,
                needed_height,
            } if proved_at_height == behind && needed_height == PROVED_AT.height
        ),
        "{refusal:?}"
    );
    assert!(refusal.is_retryable());
    assert_eq!(stale.cut_off_reads.load(Ordering::SeqCst), 2);
    assert_eq!(crypto.signatures(), signed_before, "nothing was signed");

    // The send's scan read its bucket counts at a later block than both identities and the
    // switch: the switch, at the identities' block, is behind what the send has seen
    let scanned_at = PROVED_AT.height + 1;
    let mut behind_the_scan = WriteSource::new(&alice, &bob, 5);
    behind_the_scan.latest_proved_height = scanned_at;
    *behind_the_scan.cut_off_proved_at.lock().unwrap() = vec![PROVED_AT.height];
    let refusal = refused(&wallet, &behind_the_scan, &crypto, &alice, &bob).await;
    assert!(
        matches!(
            refusal,
            PlatformWalletError::KeyExchangeSigningCutOffStale {
                proved_at_height,
                needed_height,
            } if proved_at_height == PROVED_AT.height && needed_height == scanned_at
        ),
        "{refusal:?}"
    );
    assert_eq!(crypto.signatures(), signed_before, "nothing was signed");

    // Proved at the scan's block on the second read, the send goes on
    let mut level_with_the_scan = WriteSource::new(&alice, &bob, 5);
    level_with_the_scan.latest_proved_height = scanned_at;
    *level_with_the_scan.cut_off_proved_at.lock().unwrap() = vec![PROVED_AT.height, scanned_at];
    seal(&wallet, &level_with_the_scan, &crypto, &alice, &bob)
        .await
        .expect("the second read is at the scan's block");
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
                PlatformWalletError::KeyExchangeProofStale { identity, proved_at_height: 7 }
                    if identity == bob.id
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
    // The bound holds on both sides of the device clock: a proof of a block further in its
    // future is no more written from, the clock being as likely wrong as the node
    let mut from_the_future = source();
    from_the_future.initiator_proved_at = KeyExchangeProvedAt {
        height: 7,
        time_ms: NOW + too_old,
    };
    let refusal = refused(&wallet, &from_the_future, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeProofStale { identity, .. } if identity == alice.id),
        "{refusal:?}"
    );
    assert_eq!(crypto.signatures(), 0, "nothing was signed for a refusal");
    // At the bound itself the proof is still written from
    let mut at_the_bound = source();
    at_the_bound.initiator_proved_at = proved(KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS);
    seal(&wallet, &at_the_bound, &crypto, &alice, &bob)
        .await
        .map(|_| ())
        .expect("a proof at the bound");
    // A send that stalls while it signs is not handed over from proofs that aged past the
    // bound meanwhile: the clock is read again once the entry is sealed
    let signed = crypto.signatures();
    let stalled_while_signing = || {
        if crypto.signatures() > signed {
            NOW + too_old
        } else {
            NOW
        }
    };
    let refusal = seal_with(
        &wallet,
        &source(),
        &crypto,
        &alice,
        &bob,
        &stalled_while_signing,
    )
    .await
    .map(|_| ())
    .expect_err("the proofs aged while the signer signed");
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeProofStale { identity, .. } if identity == alice.id),
        "{refusal:?}"
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    let signed = crypto.signatures();

    // A read that fails: not sent, and no verdict
    let mut unanswered = source();
    unanswered.failing = true;
    let refusal = refused(&wallet, &unanswered, &crypto, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::RefusedBeforeDispatch { .. }),
        "{refusal:?}"
    );

    // The writer: proved absent or without a key that signs exchanges (it adds one), or with
    // one the seed does not derive (which adding one does not help)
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
    let another_seed = WriterCrypto::of(&[&alice]).signing_with(0, [0x99; 48]);
    let refusal = refused(&wallet, &source(), &another_seed, &alice, &bob).await;
    assert!(
        matches!(refusal, PlatformWalletError::KeyExchangeSigningKeyNotHeld { identity } if identity == alice.id),
        "{refusal:?}"
    );
    assert!(!refusal.is_retryable());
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
    *ahead.cut_off_proved_at.lock().unwrap() = vec![991];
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

    let behind = may_write(&wallet, &source, &crypto, &alice, &bob, NOW)
        .await
        .expect_err("an entry of alice's row was left for later");
    assert!(
        matches!(
            behind,
            PlatformWalletError::KeyExchangeScanBehind { entries_left: 1 }
        ),
        "{behind:?}"
    );
    assert_eq!(behind.payment_delivery(), PaymentDelivery::NotSent);
    assert!(behind.is_retryable());
    assert_eq!(crypto.signatures(), 0);

    // Once the node has caught up, the scan finds the exchange and the send is refused for it
    *source.proved_at_height.lock().unwrap() = 1_000_000;
    let established = may_write(&wallet, &source, &crypto, &alice, &bob, NOW)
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

/// An exchange serves both identities, so a wallet that holds both does not write one each
/// way: while one written by either is paid for and unconfirmed, a send from the other is
/// refused too. The saved entry opens with its writer's recovery secret, which the wallet
/// tries for the recipient as well when the recipient is its own.
#[tokio::test]
async fn should_refuse_a_send_while_the_wallet_s_other_identity_has_one_unconfirmed() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    // Alice at identity index 0 and bob at 1, in one wallet
    let (wallet, _) = wallet_of(&[&alice, &bob]).await;
    let crypto = WriterCrypto::of(&[&alice, &bob]);
    let identity = wallet.identity();
    let from_alice = alice.write_to(&bob, 5, 1);
    let saved = [(from_alice.bucket, from_alice.entry)];

    // Bob, at index 1, to alice: alice's unconfirmed exchange to bob is theirs
    let pending = identity
        .refuse_pending_key_exchange(&crypto, 1, &bob.id, &alice.id, &saved)
        .await
        .expect_err("alice's exchange to bob is unconfirmed");
    assert!(
        matches!(pending, PlatformWalletError::KeyExchangePending { recipient } if recipient == alice.id),
        "{pending:?}"
    );
    assert_eq!(pending.payment_delivery(), PaymentDelivery::NotSent);
    // And still alice's own direction
    assert!(identity
        .refuse_pending_key_exchange(&crypto, 0, &alice.id, &bob.id, &saved)
        .await
        .is_err());
    // Bob to someone else is another pair
    identity
        .refuse_pending_key_exchange(&crypto, 1, &bob.id, &carol.id, &saved)
        .await
        .expect("nothing between bob and carol is pending");
    assert_eq!(crypto.signatures(), 0);
}

/// The wallet's reading of its buckets lets a send through only when it is at their end, by
/// counts the send proves itself. A node that counted an entry the reader was not served (it
/// read from one a block behind, or got a page short of the count) leaves the reader's cursor
/// below the count: refused, to try again, and once the entry is served the send is refused
/// for the exchange it holds. Counts proved before the block the wallet's last key exchange
/// payment settled in may not hold the entry it appended, and counts proved too long ago hold
/// nothing recent: refused too. Only the writer's own 31 buckets are held to their counts.
#[tokio::test]
async fn should_let_a_send_through_only_on_a_reading_held_to_proved_counts() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let written = alice.write_to(&bob, 5, 1);
    let behind = |refusal: &PlatformWalletError, entries_left: u64| {
        assert!(
            matches!(refusal, PlatformWalletError::KeyExchangeScanBehind { entries_left: left } if *left == entries_left),
            "{refusal:?}"
        );
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert!(refusal.is_retryable());
    };

    // The node the reader reads from does not show the entry yet; the counts do
    let mut served = TestSource::new(&[&alice, &bob]);
    let mut counted = TestSource::new(&[&alice, &bob]);
    counted.append_exchange(&written);
    let counts = WriteSource::new(&alice, &bob, 5).counting(&counted);
    let refusal = may_write_with(&wallet, &served, &counts, &crypto, &alice, &bob, NOW, 0)
        .await
        .expect_err("one entry of alice's row is counted and was not read");
    behind(&refusal, 1);
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());

    // An entry in a bucket alice does not read holds nothing back
    let elsewhere = key_exchange_bucket((alice.row() + 1) % 16, (alice.column() + 1) % 16);
    let mut others = WriteSource::new(&alice, &bob, 5);
    others.counts[elsewhere as usize] = 9;
    may_write_with(&wallet, &served, &others, &crypto, &alice, &bob, NOW, 0)
        .await
        .expect("no bucket of alice's is behind");

    // Counts proved before the block the last payment settled in, and counts proved too long
    // ago or too far ahead of the device clock
    let empty = WriteSource::new(&alice, &bob, 5);
    let refusal = may_write_with(
        &wallet,
        &served,
        &empty,
        &crypto,
        &alice,
        &bob,
        NOW,
        PROVED_AT.height + 1,
    )
    .await
    .expect_err("the counts are of a block before the payment's");
    behind(&refusal, 0);
    may_write_with(
        &wallet,
        &served,
        &empty,
        &crypto,
        &alice,
        &bob,
        NOW,
        PROVED_AT.height,
    )
    .await
    .expect("counts of the payment's block hold its entry");
    // A node serves the counts from the block before, once: they are read again
    let lagging = WriteSource::new(&alice, &bob, 5);
    *lagging.first_counted_at.lock().unwrap() = Some(KeyExchangeProvedAt {
        height: PROVED_AT.height - 1,
        time_ms: PROVED_AT.time_ms,
    });
    may_write_with(
        &wallet,
        &served,
        &lagging,
        &crypto,
        &alice,
        &bob,
        NOW,
        PROVED_AT.height,
    )
    .await
    .expect("the second count read is of the payment's block");
    assert!(lagging.first_counted_at.lock().unwrap().is_none());
    for off in [
        NOW - KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS - 1,
        NOW + KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS + 1,
    ] {
        let mut stale = WriteSource::new(&alice, &bob, 5);
        stale.counted_at.time_ms = off;
        let refusal = may_write_with(&wallet, &served, &stale, &crypto, &alice, &bob, NOW, 0)
            .await
            .expect_err("the counts are not recent");
        behind(&refusal, 0);
    }
    // A count read that fails is not sent, and no verdict
    let mut unanswered = WriteSource::new(&alice, &bob, 5);
    unanswered.failing = true;
    let refusal = may_write_with(&wallet, &served, &unanswered, &crypto, &alice, &bob, NOW, 0)
        .await
        .expect_err("the counts were not read");
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);

    // The entry is served: read, kept, and the send is refused for it
    served.append_exchange(&written);
    let established = may_write_with(&wallet, &served, &counts, &crypto, &alice, &bob, NOW, 0)
        .await
        .expect_err("the exchange is in alice's row");
    assert!(
        matches!(
            established,
            PlatformWalletError::KeyExchangeAlreadyEstablished { .. }
        ),
        "{established:?}"
    );
    assert_eq!(crypto.signatures(), 0);
}

/// Only the reader knows it stopped below a count it had read: it counts an entry, the node it
/// then reads the page from is a block behind and serves none, and the send's own recount,
/// served from that same node, counts none either. The reader reports what it counted and was
/// not served, and the send is refused on it, to try again. A bucket only another identity of
/// the wallet reads holds no exchange of the writer's, and holds nothing back.
#[tokio::test]
async fn should_not_send_while_the_reader_was_not_served_what_it_counted() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    // Alice at identity index 0 and bob at 1, in one wallet
    let (wallet, _) = wallet_of(&[&alice, &bob]).await;
    let crypto = WriterCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob, &carol]);
    let written = alice.write_to(&carol, 5, 1);
    source.append_exchange(&written);
    // The node that serves the page holds none of the bucket's entries yet
    source
        .served_below
        .lock()
        .unwrap()
        .insert(written.bucket, 0);
    // The send's recount is served by that node too: it counts no entry anywhere
    let behind_too = WriteSource::new(&alice, &carol, 5);

    let short = may_write_with(
        &wallet,
        &source,
        &behind_too,
        &crypto,
        &alice,
        &carol,
        NOW,
        0,
    )
    .await
    .expect_err("the reader counted an entry of alice's row and was not served it");
    assert!(
        matches!(
            short,
            PlatformWalletError::KeyExchangeScanBehind { entries_left: 1 }
        ),
        "{short:?}"
    );
    assert_eq!(short.payment_delivery(), PaymentDelivery::NotSent);
    assert!(short.is_retryable());

    // Served: read, kept, and the send is refused for the exchange
    source.served_below.lock().unwrap().clear();
    let established = may_write_with(
        &wallet,
        &source,
        &behind_too,
        &crypto,
        &alice,
        &carol,
        NOW,
        0,
    )
    .await
    .expect_err("the exchange is in alice's row");
    assert!(
        matches!(
            established,
            PlatformWalletError::KeyExchangeAlreadyEstablished { .. }
        ),
        "{established:?}"
    );

    // A bucket bob reads and alice does not, short of its count: alice's send goes through
    let bobs_only = key_exchange_bucket(bob.row(), (alice.column() + 1) % 16);
    assert_ne!(
        bob.row(),
        alice.row(),
        "the fixtures give the two other rows"
    );
    source.append_noise(bobs_only);
    source.served_below.lock().unwrap().insert(bobs_only, 0);
    let dave = Party::new(0xD0, &[(5, 0x4A)]);
    let to_dave = WriteSource::new(&alice, &dave, 5);
    may_write_with(&wallet, &source, &to_dave, &crypto, &alice, &dave, NOW, 0)
        .await
        .expect("no bucket of alice's is short");
    assert_eq!(crypto.signatures(), 0);
}

/// `inner`, with something run once when an identity's keys are read, as another task's work
/// would while that read is outstanding.
struct WhileKeysAreRead<'a> {
    inner: &'a TestSource,
    run: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait::async_trait]
impl KeyExchangeSource for WhileKeysAreRead<'_> {
    async fn counts(&self) -> Result<KeyExchangeCounts, PlatformWalletError> {
        self.inner.counts().await
    }

    async fn page(
        &self,
        bucket: u8,
        start_position: u64,
    ) -> Result<KeyExchangePage, PlatformWalletError> {
        self.inner.page(bucket, start_position).await
    }

    async fn identity(&self, id: Identifier) -> Result<ProvedIdentity, PlatformWalletError> {
        self.inner.identity(id).await
    }

    async fn identity_keys(
        &self,
        id: Identifier,
        key_ids: &BTreeSet<KeyID>,
    ) -> Result<ProvedKeys, PlatformWalletError> {
        let run = self.run.lock().unwrap().take();
        if let Some(run) = run {
            run();
        }
        self.inner.identity_keys(id, key_ids).await
    }

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        self.inner.signing_cut_off().await
    }
}

/// The whole decision is made on one book. A writer removed and loaded again has another
/// book, which has not read what the first one read or kept, so the send is refused, to try
/// again, wherever that shows.
///
/// First, under the reader: it reads the page that holds the exchange for a book that is gone
/// by the time the page is served, keeps nothing of it and says so. The send's own recount,
/// served by a node that is behind, counts no entry, so the new book's cursors would pass for
/// read to their end. Then, after the reader: the wallet keeps the exchange, and the writer is
/// loaded again while the recipient's keys are read. The new book holds no exchange, and its
/// "none" is not taken for "the kept one is no longer usable". Each time the next send reads
/// the new book to its end and is refused for the exchange.
#[tokio::test]
async fn should_not_send_on_the_word_of_a_book_the_writer_no_longer_has() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &bob]);
    let written = alice.write_to(&bob, 5, 1);
    source.append_exchange(&written);
    // The node that serves the send's recount holds no entry yet
    let behind = WriteSource::new(&alice, &bob, 5);
    let assert_refused_to_retry = |refused: PlatformWalletError| {
        assert!(
            matches!(
                refused,
                PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 }
            ),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(refused.is_retryable());
    };
    let assert_established = |refused: PlatformWalletError| {
        assert!(
            matches!(
                refused,
                PlatformWalletError::KeyExchangeAlreadyEstablished { counterparty }
                    if counterparty == bob.id
            ),
            "{refused:?}"
        );
    };

    // Loaded again while the reader reads the exchange's page
    *source.on_page.lock().unwrap() = Some(((written.bucket, 0), reload_identity(&wallet, &alice)));
    assert_refused_to_retry(
        may_write_with(&wallet, &source, &behind, &crypto, &alice, &bob, NOW, 0)
            .await
            .expect_err("the page was read for a book alice no longer has"),
    );
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());
    assert_established(
        may_write_with(&wallet, &source, &behind, &crypto, &alice, &bob, NOW, 0)
            .await
            .expect_err("the new book reads the exchange"),
    );

    // Loaded again while bob's keys are read, after the book that keeps the exchange was read
    let reloading = WhileKeysAreRead {
        inner: &source,
        run: Mutex::new(Some(reload_identity(&wallet, &alice))),
    };
    assert_refused_to_retry(
        may_write_with(&wallet, &reloading, &behind, &crypto, &alice, &bob, NOW, 0)
            .await
            .expect_err("the book that kept the exchange is gone"),
    );
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());
    assert_established(
        may_write_with(&wallet, &source, &behind, &crypto, &alice, &bob, NOW, 0)
            .await
            .expect_err("the new book reads the exchange"),
    );
    assert_eq!(crypto.signatures(), 0);
}

/// A kept exchange is judged by its recipient's key as proved at or after the block that
/// appended it. A node that proves the key at an earlier block may predate the key and show
/// it absent, which would pass for "no longer usable" and let a second exchange be paid for:
/// such a read is asked again, then refused as stale, to try again.
#[tokio::test]
async fn should_not_judge_a_kept_exchange_by_keys_proved_before_its_block() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &bob]);
    source.append_exchange(&alice.write_to(&bob, 5, 1));
    let now = APPENDED_AT + 1;
    assert!(may_write(&wallet, &source, &crypto, &alice, &bob, now)
        .await
        .is_err());
    let kept_at = book_of(&wallet, &alice.id)
        .await
        .exchanges()
        .values()
        .next()
        .expect("kept")
        .block_height;

    // The node now proves bob before that block, and without the key
    *source.proved_at_height.lock().unwrap() = kept_at - 1;
    source.without_named_keys.insert(bob.id);
    let stale = may_write(&wallet, &source, &crypto, &alice, &bob, now)
        .await
        .expect_err("bob's key was proved before the exchange's block");
    assert!(
        matches!(
            stale,
            PlatformWalletError::KeyExchangeProofStale { identity, proved_at_height }
                if identity == bob.id && proved_at_height == kept_at - 1
        ),
        "{stale:?}"
    );
    assert_eq!(stale.payment_delivery(), PaymentDelivery::NotSent);
    assert!(stale.is_retryable());

    // Proved at the exchange's block, the key's absence is a verdict
    *source.proved_at_height.lock().unwrap() = kept_at;
    may_write(&wallet, &source, &crypto, &alice, &bob, now)
        .await
        .expect("a key proved absent at the exchange's block takes no exchange");
    assert_eq!(crypto.signatures(), 0);
}

/// An exchange written to the writer is judged by the writer's key as the wallet holds it, so
/// a send reads the writer from the network and folds it into the wallet's copy before it
/// looks. Here another device added key 6 and carol wrote to it: the reader opens the exchange
/// with the identity as proved, but the wallet's copy, read before, has no key 6. Judged by
/// that copy the exchange takes no document and a second one would be paid for. Once the
/// writer is read, it stands.
#[tokio::test]
async fn should_judge_an_exchange_written_to_the_writer_by_its_keys_as_read_now() {
    let alice_before = Party::new(0xA0, &[(5, 0x45)]);
    let alice = Party::new(0xA0, &[(5, 0x45), (6, 0x46)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let (wallet, _) = wallet_of(&[&alice_before]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &carol]);
    source.append_exchange(&carol.write_to(&alice, 6, 1));
    let now = APPENDED_AT + 1;
    let clock = move || now;

    // By the copy the wallet read before key 6 existed: nothing stands in the way
    may_write(&wallet, &source, &crypto, &alice, &carol, now)
        .await
        .expect("the wallet's copy of alice has no key 6");
    assert_eq!(book_of(&wallet, &alice.id).await.exchanges().len(), 1);

    // A send reads the writer first
    let mut writer_read = WriteSource::new(&alice, &carol, 5);
    writer_read.initiator_proved_at.time_ms = now;
    let (held, _) = wallet
        .identity()
        .read_key_exchange_writer(&writer_read, &alice.id, &clock)
        .await
        .expect("alice is read");
    assert!(held.public_keys().contains_key(&6));
    let established = may_write(&wallet, &source, &crypto, &alice, &carol, now)
        .await
        .expect_err("carol's exchange to key 6 takes new documents");
    assert!(
        matches!(established, PlatformWalletError::KeyExchangeAlreadyEstablished { counterparty } if counterparty == carol.id),
        "{established:?}"
    );

    // The read of the writer comes before the scan. One proved before the block of an
    // exchange the scan keeps may lack the key that exchange is written to, so it judges
    // nothing: the send is refused, to read the writer again
    let kept_at = book_of(&wallet, &alice.id)
        .await
        .exchanges()
        .values()
        .next()
        .expect("kept")
        .block_height;
    let counts = WriteSource::new(&alice, &carol, 5).counting(&source);
    let judged_from = |writer_proved_at_height: u64| {
        let (wallet, source, counts, crypto) = (&wallet, &source, &counts, &crypto);
        let (alice_id, carol_id) = (alice.id, carol.id);
        async move {
            wallet
                .identity()
                .established_key_exchange(
                    source,
                    counts,
                    crypto,
                    0,
                    &alice_id,
                    &carol_id,
                    &move || PROVED_AT.time_ms,
                    0,
                    writer_proved_at_height,
                )
                .await
        }
    };
    let stale = judged_from(kept_at - 1)
        .await
        .expect_err("the writer was read before the exchange's block");
    assert!(
        matches!(
            stale,
            PlatformWalletError::KeyExchangeProofStale { identity, proved_at_height }
                if identity == alice.id && proved_at_height == kept_at - 1
        ),
        "{stale:?}"
    );
    assert_eq!(stale.payment_delivery(), PaymentDelivery::NotSent);
    assert!(stale.is_retryable());
    assert!(matches!(judged_from(kept_at).await, Ok(Some(_))));
    assert_eq!(crypto.signatures(), 0);
}

/// The reader keeps an exchange only with its secret wrapped under a key the host's secure
/// store holds. While that store is locked it leaves the exchange for later, and a send cannot
/// know what the exchange is: refused as locked, which unlocking gets past and a retry does
/// not. A store that is unlocked and fails to keep the key is another matter, and ends the
/// send with its own error. Unlocked and working, the exchange is kept and the send is
/// refused for it.
#[tokio::test]
async fn should_not_send_while_an_exchange_cannot_be_kept_for_a_locked_store() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let carol = Party::new(0xC0, &[(5, 0x49)]);
    let (wallet, _) = wallet_of(&[&alice]).await;
    let crypto = WriterCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &carol]);
    source.append_exchange(&carol.write_to(&alice, 5, 1));
    let now = APPENDED_AT + 1;

    crypto.reader.store().locked = true;
    let locked = may_write(&wallet, &source, &crypto, &alice, &carol, now)
        .await
        .expect_err("the exchange carol wrote cannot be kept");
    assert!(
        matches!(locked, PlatformWalletError::WalletLocked),
        "{locked:?}"
    );
    assert_eq!(locked.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!locked.is_retryable());
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());

    // An unlocked store that fails to keep a new key is not a locked one: the send ends with
    // the store's own failure, not with advice to unlock
    crypto.reader.store().locked = false;
    crypto.reader.store().fails_new_keys = true;
    let failed = may_write(&wallet, &source, &crypto, &alice, &carol, now)
        .await
        .expect_err("the store did not keep a wrapping key");
    assert!(
        !matches!(failed, PlatformWalletError::WalletLocked),
        "{failed:?}"
    );
    assert!(
        failed
            .to_string()
            .contains("the store failed to keep the key"),
        "{failed}"
    );
    assert_eq!(failed.payment_delivery(), PaymentDelivery::NotSent);
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());

    crypto.reader.store().fails_new_keys = false;
    let established = may_write(&wallet, &source, &crypto, &alice, &carol, now)
        .await
        .expect_err("carol's exchange is kept now");
    assert!(
        matches!(
            established,
            PlatformWalletError::KeyExchangeAlreadyEstablished { .. }
        ),
        "{established:?}"
    );
    assert_eq!(crypto.signatures(), 0);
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
    let clock = || NOW;
    let (writer, proved_at) =
        spawnable(identity.read_key_exchange_writer(&write_source, &alice.id, &clock))
            .await
            .expect("the writer is read");
    spawnable(identity.established_key_exchange(
        &source,
        &write_source,
        &crypto,
        0,
        &alice.id,
        &bob.id,
        &clock,
        0,
        proved_at.height,
    ))
    .await
    .expect("no exchange yet");
    let KeyExchangeToSend { sent, .. } = spawnable(identity.seal_key_exchange_to_send(
        &write_source,
        &crypto,
        0,
        &writer,
        proved_at,
        &bob.id,
        &clock,
        |_| Ok(()),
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
        format!("{:?}", KeyExchangeSignature::Signature(vec![0xCD; 96])),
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
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::shielded::store::{ContactRequestPair, PendingRedrive};
    use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
    use crate::wallet::shielded::{
        NetworkShieldedCoordinator, ShieldedBalanceSource, ShieldedLocalBalanceState, ShieldedNote,
        ShieldedStore, SubwalletId,
    };
    use crate::PlatformWalletManager;
    use dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME;
    use dpp::platform_value::BinaryData;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    use dpp::system_data_contracts::key_exchange_contract;
    use dpp::version::PlatformVersion;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    /// The seed of the wallet these tests send from: the one the fixtures' crypto resolves, so
    /// the reader's seed binding check passes.
    pub(super) const SEED: [u8; 64] = WALLET_SEED;

    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    /// The canned buckets, shared with the payment step so that it can append to them while
    /// the send reads them.
    pub(super) struct SharedSource(pub(super) AsyncMutex<TestSource>);

    #[async_trait::async_trait]
    impl KeyExchangeSource for SharedSource {
        async fn counts(&self) -> Result<KeyExchangeCounts, PlatformWalletError> {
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

        async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
            self.0.lock().await.signing_cut_off().await
        }
    }

    /// A wallet holding `writer` at identity index 0, bound to a shielded store under `dir`
    /// whose account 0 holds one note when `funded`.
    pub(super) async fn bound_wallet_of(
        dir: &std::path::Path,
        writer: &Party,
        funded: bool,
    ) -> (
        Arc<PlatformWalletManager<CapturingPersistence>>,
        Arc<PlatformWallet>,
        Arc<NetworkShieldedCoordinator>,
    ) {
        bound_wallet_at_version(dir, writer, funded, PlatformVersion::latest()).await
    }

    /// [`bound_wallet_of`] on a network of `version`.
    pub(super) async fn bound_wallet_at_version(
        dir: &std::path::Path,
        writer: &Party,
        funded: bool,
        version: &'static PlatformVersion,
    ) -> (
        Arc<PlatformWalletManager<CapturingPersistence>>,
        Arc<PlatformWallet>,
        Arc<NetworkShieldedCoordinator>,
    ) {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_version(version)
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
        let wallet = wallet_in(&manager, &coordinator, &SEED, writer, funded).await;
        (manager, wallet, coordinator)
    }

    /// A wallet of `seed` in `manager`, holding `writer` at identity index 0 and bound to
    /// `coordinator`'s store, whose account 0 holds one note when `funded`.
    pub(super) async fn wallet_in(
        manager: &Arc<PlatformWalletManager<CapturingPersistence>>,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8; 64],
        writer: &Party,
        funded: bool,
    ) -> Arc<PlatformWallet> {
        let wallet = manager
            .create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet");
        wallet
            .bind_shielded(seed, &[0], coordinator)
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
                nullifier: FUNDED_NULLIFIER,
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
        wallet
    }

    /// The nullifier of the note a funded wallet's account 0 holds.
    const FUNDED_NULLIFIER: [u8; 32] = [0x5F; 32];

    /// Records that a note scan of this process read `wallet`'s account 0 to its end, as a
    /// completed shielded sync does: what the account then shows is known.
    async fn scanned_account_0(
        wallet: &PlatformWallet,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) {
        coordinator
            .store()
            .write()
            .await
            .set_last_synced_note_index(SubwalletId::new(wallet.wallet_id(), 0), 0)
            .expect("the scan is recorded");
        assert_eq!(
            account_0_source(wallet, coordinator).await,
            Some(ShieldedBalanceSource::ScannedThisSession)
        );
    }

    /// What the ledger of `wallet`'s account 0 rests on, when the coordinator has it ready.
    async fn account_0_source(
        wallet: &PlatformWallet,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Option<ShieldedBalanceSource> {
        match coordinator
            .local_balance_snapshot(wallet.wallet_id())
            .await
            .expect("the ledger reads")
        {
            ShieldedLocalBalanceState::Ready(snapshot) => {
                snapshot.accounts.get(&0).map(|balance| balance.source)
            }
            _ => None,
        }
    }

    /// The serialized type 29 transition that appends `entry` to `bucket` of the `keyExchange`
    /// type, with placeholder actions: what a key exchange payment saves before it is
    /// broadcast.
    fn key_exchange_transition(bucket: u8, entry: Vec<u8>) -> Vec<u8> {
        transition_of(vec![PrivateDocumentEntriesTarget {
            data_contract_id: key_exchange_contract::ID,
            document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
            bucket: u16::from(bucket),
            entries: vec![BinaryData::new(entry)],
        }])
    }

    /// [`key_exchange_transition`] of any targets.
    fn transition_of(targets: Vec<PrivateDocumentEntriesTarget>) -> Vec<u8> {
        let action = SerializedAction {
            nullifier: FUNDED_NULLIFIER,
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_with_targets(
            targets,
            vec![action.clone(), action],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .expect("a version 1 type 29 transition")
        .serialize_to_bytes()
        .expect("the transition serializes")
    }

    /// The activity id of the spend [`save_spend`] saves.
    const SAVED_SPEND: [u8; 32] = [1; 32];

    /// Drops the spend [`save_spend`] saved, as the shielded sync does once another transition
    /// spent one of its notes: it can never execute.
    pub(super) async fn drop_unexecuted_spend(
        coordinator: &NetworkShieldedCoordinator,
        wallet: &PlatformWallet,
    ) {
        coordinator
            .store()
            .write()
            .await
            .clear_unexecuted_redrive(SubwalletId::new(wallet.wallet_id(), 0), &SAVED_SPEND)
            .expect("dropped");
    }

    /// The shielded scan reads the block the saved spend landed in, which drops its record. The note is
    /// free again, in place of the change the spend gave.
    pub(super) async fn see_spend_executed(
        coordinator: &NetworkShieldedCoordinator,
        wallet: &PlatformWallet,
    ) {
        let id = SubwalletId::new(wallet.wallet_id(), 0);
        let mut store = coordinator.store().write().await;
        store.clear_redrive(id, &SAVED_SPEND).expect("dropped");
        store.clear_pending(id, &FUNDED_NULLIFIER).expect("free");
        store.note_spend_scan_height(1_000).expect("noted");
    }

    /// Saves the spend that appends `targets`, as a payment does before it is broadcast. `pair` is the
    /// sender and the recipient of the contact request it pays for, if it does.
    pub(super) async fn save_spend(
        coordinator: &NetworkShieldedCoordinator,
        wallet: &PlatformWallet,
        targets: Vec<PrivateDocumentEntriesTarget>,
        pair: Option<(Identifier, Identifier)>,
    ) {
        let id = SubwalletId::new(wallet.wallet_id(), 0);
        let redrive = PendingRedrive {
            activity_id: SAVED_SPEND,
            anchor: [7; 32],
            nullifiers: vec![FUNDED_NULLIFIER],
            st_bytes: transition_of(targets),
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        };
        let mut store = coordinator.store().write().await;
        match pair {
            Some((sender, recipient)) => store.arm_key_exchange_request(
                id,
                redrive,
                ContactRequestPair {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                },
            ),
            None => store.arm_redrive(id, redrive),
        }
        .expect("saved");
    }

    /// The height of the block the canned counts are proved at.
    const COUNTED_AT_HEIGHT: u64 = 2_000;

    /// The send's own reads over the shared buckets, as a send judges them at the device's
    /// real clock: the two identities canned, and the bucket counts those of the buckets as
    /// they are when asked.
    pub(super) struct LiveWrites<'a> {
        pub(super) reads: WriteSource,
        buckets: &'a SharedSource,
        pub(super) signing_key: Option<IdentityPublicKey>,
        signing_proof: Option<KeyExchangeProvedAt>,
        signing_reads: AtomicUsize,
        switch_refresh: Option<Result<KeyExchangeSigningCutOff, &'static str>>,
        /// Where the network may take its time to give the recipient's key.
        pub(super) recipient_stall: Stall,
    }

    impl<'a> LiveWrites<'a> {
        pub(super) fn new(writer: &Party, recipient: &Party, buckets: &'a SharedSource) -> Self {
            Self::at_height(writer, recipient, buckets, PROVED_AT.height)
        }

        pub(super) fn at_height(
            writer: &Party,
            recipient: &Party,
            buckets: &'a SharedSource,
            height: u64,
        ) -> Self {
            let proved_at = KeyExchangeProvedAt {
                height,
                time_ms: crate::util::now_ms(),
            };
            let mut reads = WriteSource::new(writer, recipient, 5);
            reads.initiator_proved_at = proved_at;
            *reads.cut_off_proved_at.lock().unwrap() = vec![height];
            reads.recipient = KeyExchangeRecipientKeyRead::Key {
                key: key_of(&recipient.identity(), 5),
                proved_at,
            };
            Self {
                reads,
                buckets,
                signing_key: Some(key_of(&writer.identity(), 1)),
                signing_proof: Some(proved_at),
                signing_reads: AtomicUsize::new(0),
                switch_refresh: None,
                recipient_stall: Stall::default(),
            }
        }
    }

    #[async_trait::async_trait]
    impl KeyExchangeWriteSource for LiveWrites<'_> {
        async fn signing_key(
            &self,
            id: Identifier,
            key_id: KeyID,
        ) -> Result<(Option<IdentityPublicKey>, KeyExchangeProvedAt), PlatformWalletError> {
            assert_eq!(id, self.reads.initiator.as_ref().unwrap().id());
            assert_eq!(key_id, 1);
            self.signing_reads.fetch_add(1, Ordering::SeqCst);
            let proof =
                self.signing_proof
                    .ok_or_else(|| PlatformWalletError::IdentityLookupFailed {
                        identity_id: id,
                        source: dash_sdk::Error::Generic("the node did not answer".into()),
                    })?;
            Ok((self.signing_key.clone(), proof))
        }

        async fn initiator(
            &self,
            id: Identifier,
        ) -> Result<(Option<Identity>, BlockTime), PlatformWalletError> {
            self.reads.initiator(id).await
        }

        async fn recipient_key(
            &self,
            id: Identifier,
            at_ms: TimestampMillis,
        ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError> {
            self.recipient_stall.reach().await;
            self.reads.recipient_key(id, at_ms).await
        }

        async fn bucket_counts(
            &self,
        ) -> Result<([u64; KEY_EXCHANGE_BUCKETS], KeyExchangeProvedAt), PlatformWalletError>
        {
            Ok((
                counts_of(&*self.buckets.0.lock().await),
                KeyExchangeProvedAt {
                    height: COUNTED_AT_HEIGHT,
                    time_ms: crate::util::now_ms(),
                },
            ))
        }

        async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
            if self.signing_reads.load(Ordering::SeqCst) > 0 {
                if let Some(refresh) = self.switch_refresh {
                    self.reads.cut_off_reads.fetch_add(1, Ordering::SeqCst);
                    return refresh.map_err(|message| {
                        PlatformWalletError::Sdk(dash_sdk::Error::Generic(message.into()))
                    });
                }
            }
            self.reads.signing_cut_off().await
        }

        fn latest_proved_height(&self) -> u64 {
            if self.reads.cut_off_reads.load(Ordering::SeqCst) > 1 {
                if let Some(Ok(refresh)) = self.switch_refresh {
                    return refresh.proved_at_height();
                }
            }
            self.reads.latest_proved_height()
        }
    }

    /// The identities and switch start at 100. Signing takes one block, so the
    /// switch must be refreshed to cover the new signing-key proof at 101.
    async fn refused_after_switch_refresh(
        refresh: Result<KeyExchangeSigningCutOff, &'static str>,
    ) -> (Identifier, PlatformWalletError) {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob])));
        let mut writes = LiveWrites::at_height(&alice, &bob, &source, 100);
        writes.signing_proof.as_mut().unwrap().height = 101;
        writes.switch_refresh = Some(refresh);
        let error = wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &bob.id,
                &crypto,
                &source,
                &writes,
                |_, _| async { panic!("payment entered after an unusable switch refresh") },
            )
            .await
            .unwrap_err();
        assert_eq!(crypto.signatures(), 1);
        assert_eq!(writes.signing_reads.load(Ordering::SeqCst), 1);
        assert_eq!(writes.reads.cut_off_reads.load(Ordering::SeqCst), 2);
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        (alice.id, error)
    }

    #[tokio::test]
    async fn should_refuse_a_signing_key_behind_the_refreshed_switch() {
        let (writer, error) = refused_after_switch_refresh(Ok(signing_cut_off_of(
            EmergencySwitchStatus::default(),
            102,
        )))
        .await;
        assert!(
            matches!(error, PlatformWalletError::KeyExchangeProofStale {
                identity, proved_at_height: 101,
            } if identity == writer),
            "{error:?}"
        );
        assert!(error.is_retryable());
    }

    #[tokio::test]
    async fn should_allow_retry_when_the_switch_refresh_fails() {
        let (_, error) = refused_after_switch_refresh(Err("switch transport failed")).await;
        assert!(error.is_retryable(), "{error:?}");
        assert!(matches!(
            error,
            PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed { .. }
        ));
        assert!(error.to_string().contains("switch transport failed"));
    }

    #[tokio::test]
    async fn should_refuse_permanently_when_the_refreshed_switch_is_off() {
        let (_, error) =
            refused_after_switch_refresh(Ok(signing_cut_off_of(ecdsa_p384_off_since(NOW), 102)))
                .await;
        assert!(
            matches!(
                error,
                PlatformWalletError::KeyExchangeSigningTurnedOff { off_since_ms: NOW }
            ),
            "{error:?}"
        );
        assert!(!error.is_retryable());
    }

    #[tokio::test]
    async fn should_reread_the_signing_key_after_signing_before_paying() {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob])));
        let mut writes = LiveWrites::new(&alice, &bob, &source);
        let initial = writes.reads.initiator_proved_at;
        let fresh = KeyExchangeProvedAt {
            height: initial.height + 1,
            time_ms: initial.time_ms + 60_000,
        };
        *writes.reads.cut_off_proved_at.lock().unwrap() = vec![fresh.height];
        let key = key_of(&alice.identity(), 1);
        let IdentityPublicKey::V0(mut disabled) = key.clone() else {
            unreachable!()
        };
        disabled.disabled_at = Some(fresh.time_ms);
        let stale = KeyExchangeProvedAt {
            time_ms: initial.time_ms - KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS - 1,
            ..fresh
        };
        let behind = KeyExchangeProvedAt {
            height: initial.height - 1,
            ..initial
        };
        for (answer, proof) in [
            (Some(IdentityPublicKey::V0(disabled)), Some(fresh)),
            (None, Some(fresh)),
            (
                Some(key.clone().with_limits(None, Some(fresh.time_ms))),
                Some(fresh),
            ),
            (Some(key_of(&bob.identity(), 1)), Some(fresh)),
            (None, None),
            (None, Some(stale)),
            (Some(key.clone()), Some(behind)),
        ] {
            writes.signing_key = answer;
            writes.signing_proof = proof;
            let signed = crypto.signatures();
            let error = wallet
                .send_key_exchange_through(
                    &coordinator,
                    0,
                    &alice.id,
                    &bob.id,
                    &crypto,
                    &source,
                    &writes,
                    |_, _| async { panic!("no payment without a fresh usable signing key") },
                )
                .await
                .unwrap_err();
            assert_eq!(crypto.signatures(), signed + 1);
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert!(error.is_retryable(), "{error:?}");
            match proof {
                None => assert!(
                    matches!(error, PlatformWalletError::IdentityLookupFailed { identity_id, .. } if identity_id == alice.id)
                ),
                Some(at) if at == fresh => assert!(
                    matches!(error, PlatformWalletError::KeyExchangeKeyNoLongerInForce { identity, key_id: 1 } if identity == alice.id)
                ),
                Some(at) => assert!(
                    matches!(error, PlatformWalletError::KeyExchangeProofStale { identity, proved_at_height } if identity == alice.id && proved_at_height == at.height)
                ),
            }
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
        let dave = Party::new(0xD0, &[(5, 0x4A)]);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[
            &alice, &bob, &carol, &dave,
        ])));

        // The node does not show the entry yet
        let paid: AsyncMutex<Vec<(u8, Vec<u8>)>> = AsyncMutex::new(Vec::new());
        let mut to_bob = LiveWrites::new(&alice, &bob, &source);
        // A block advanced during signing. The switch must cover the new proof too.
        let height = to_bob.reads.initiator_proved_at.height;
        to_bob.signing_proof.as_mut().unwrap().height = height + 1;
        *to_bob.reads.cut_off_proved_at.lock().unwrap() = vec![height, height + 1];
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
                    assert_eq!(to_bob.signing_reads.load(Ordering::SeqCst), 1);
                    assert_eq!(to_bob.reads.cut_off_reads.load(Ordering::SeqCst), 2);
                    let paid = &paid;
                    async move {
                        paid.lock().await.push((bucket, entry));
                        Ok(full_wait_in((), metadata(1_000)))
                    }
                },
            )
            .await
            .expect("paid for");
        let (bucket, entry) = paid.lock().await.pop().expect("the payment took the entry");
        assert_eq!(bucket, key_exchange_bucket(alice.row(), bob.column()));
        assert_eq!(entry.len(), KEY_EXCHANGE_ENTRY_LEN);
        // The payment's wait comes back whole, under the key exchange's step.
        assert_eq!(
            outcome.evidence,
            WriteEvidence::waited(WriteStep::KeyExchange, full_wait_in((), metadata(1_000)))
        );
        assert_eq!(
            outcome.evidence.wait_of(WriteStep::KeyExchange),
            Some(&full_wait_in((), metadata(1_000)))
        );
        let KeyExchangeSendOutcome::NotYetProved(sent) = outcome.value else {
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
        let to_carol = LiveWrites::new(&alice, &carol, &source);
        let other_handle = wallet.as_ref().clone();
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
                        Ok(waited_at(metadata(COUNTED_AT_HEIGHT + 1)))
                    }
                },
            )
            .await
            .expect("paid for");
        let KeyExchangeSendOutcome::Proved(to_carol_sent) = outcome.value else {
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

        // That payment settled in a block past the one the counts are proved at. Until the
        // wallet reads counts of that block or a later one, no send goes through on its
        // reading of the buckets: an entry the payment appended may not be in them
        let to_dave = LiveWrites::new(&alice, &dave, &source);
        let behind = other_handle
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &dave.id,
                &crypto,
                &source,
                &to_dave,
                |_, _| async { panic!("nothing is paid for") },
            )
            .await
            .expect_err("the counts are of a block before the last payment's");
        assert!(
            matches!(
                behind,
                PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 }
            ),
            "{behind:?}"
        );
        assert!(behind.is_retryable());
    }

    /// A payment the shielded sync settled leaves a floor that outlives the process. A scan
    /// that marks notes spent keeps its height in the shielded store before it drops the saved
    /// record of the payment those notes paid for, so a wallet that never saw a payment settle
    /// itself is still held to counts of that block, and the height is there for a store
    /// opened again. A send only reads that height: the block its own payment settled in is
    /// kept in memory, and holds its later sends until the process ends.
    #[tokio::test]
    async fn should_hold_a_send_to_the_block_a_payment_settled_in_across_a_restart() {
        use crate::wallet::shielded::FileBackedShieldedStore;

        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let carol = Party::new(0xC0, &[(5, 0x49)]);
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob, &carol])));
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let kept = |coordinator: &Arc<NetworkShieldedCoordinator>| {
            let coordinator = Arc::clone(coordinator);
            async move {
                coordinator
                    .store()
                    .read()
                    .await
                    .spend_scan_height()
                    .expect("the height reads")
            }
        };
        assert_eq!(kept(&coordinator).await, 0);

        // A scan proved past the counts' block marked notes spent: this wallet settled no
        // payment itself, and is held to that block
        coordinator
            .store()
            .write()
            .await
            .note_spend_scan_height(COUNTED_AT_HEIGHT + 1)
            .expect("kept");
        assert_eq!(kept(&coordinator).await, COUNTED_AT_HEIGHT + 1);
        let to_bob = LiveWrites::new(&alice, &bob, &source);
        let behind = wallet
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
            .expect_err("the counts are of a block before the scan's");
        assert!(
            matches!(
                behind,
                PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 }
            ),
            "{behind:?}"
        );
        assert_eq!(crypto.signatures(), 0);

        // A send's own settlement is not written to the store, which the shielded scan owns:
        // it holds the wallet's later sends from memory
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        let to_carol = LiveWrites::new(&alice, &carol, &source);
        wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &carol.id,
                &crypto,
                &source,
                &to_carol,
                |_, _| async { Ok(waited_at(metadata(COUNTED_AT_HEIGHT + 1))) },
            )
            .await
            .expect("paid for");
        assert_eq!(kept(&coordinator).await, 0);
        let behind = wallet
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
            .expect_err("the counts are of a block before the send's own payment");
        assert!(
            matches!(
                behind,
                PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 }
            ),
            "{behind:?}"
        );

        // The store keeps it in its file: a store opened again reads it, and it only rises
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        {
            let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("opens");
            assert_eq!(store.spend_scan_height().expect("reads"), 0);
            store.note_spend_scan_height(1_234).expect("kept");
            store.note_spend_scan_height(1_000).expect("kept");
        }
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("opens again");
        assert_eq!(store.spend_scan_height().expect("reads"), 1_234);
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
        let to_bob = LiveWrites::new(&alice, &bob, &source);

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
                        refusal: None,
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
        scanned_account_0(&unfunded, &coordinator).await;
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

    /// A balance that is not known is never taken for zero. An account that shows no notes is
    /// told to shield funds only once a note scan completed in this process and found none.
    /// Until then the send is refused as not known, retryably, before any key is read: a wallet
    /// bound and never scanned may not have read its notes yet, and one whose ledger is
    /// restored from an earlier session may have received notes while it was closed. An
    /// account that shows notes goes ahead whatever its ledger rests on: every other send of
    /// this module is from a funded account no scan has read.
    #[tokio::test]
    async fn should_tell_an_account_to_shield_funds_only_once_a_scan_found_no_notes() {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob])));
        let to_bob = LiveWrites::new(&alice, &bob, &source);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, false).await;
        let refused = || async {
            wallet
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
                .expect_err("no notes pay for it")
        };
        let assert_not_known = |refused: PlatformWalletError| {
            assert!(
                matches!(
                    refused,
                    PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account: 0 }
                ),
                "{refused:?}"
            );
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert!(refused.is_retryable());
        };

        // Bound, and nothing has read the account
        assert_not_known(refused().await);

        // Its ledger is restored from an earlier session, whose scan found no notes: that
        // scan is not this process's
        let id = SubwalletId::new(wallet.wallet_id(), 0);
        coordinator
            .restore_for_wallet(
                wallet.wallet_id(),
                &ShieldedSyncStartState {
                    per_subwallet: BTreeMap::from([(
                        id,
                        ShieldedSubwalletStartState {
                            has_sync_state: true,
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
            )
            .await
            .expect("restored");
        assert_eq!(
            account_0_source(&wallet, &coordinator).await,
            Some(ShieldedBalanceSource::Restored)
        );
        assert_not_known(refused().await);

        // A scan of this process completed and found none: now the account is empty
        scanned_account_0(&wallet, &coordinator).await;
        let empty = refused().await;
        assert!(
            matches!(
                empty,
                PlatformWalletError::KeyExchangeNoShieldedFunds { account: 0 }
            ),
            "{empty:?}"
        );
        assert_eq!(empty.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!empty.is_retryable());
        assert_eq!(crypto.signatures(), 0);
        assert!(source.0.lock().await.pages_read().is_empty());
    }

    /// An account whose only note another pending payment holds is told so, with the amount: its
    /// funds are held, and shielding more is not what it needs. Like an empty one it is refused
    /// before any key is read or anything is signed.
    #[tokio::test]
    async fn should_say_that_another_payment_holds_the_only_note_of_the_account() {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob])));
        let to_bob = LiveWrites::new(&alice, &bob, &source);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        scanned_account_0(&wallet, &coordinator).await;
        let id = SubwalletId::new(wallet.wallet_id(), 0);
        let funded = {
            let mut store = coordinator.store().write().await;
            let funded = store.spendable_balance(id).expect("reads");
            store.mark_pending(id, &FUNDED_NULLIFIER).expect("held");
            funded
        };
        assert!(funded > 0);

        let refused = wallet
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
            .expect_err("no free note pays for it");

        assert!(
            matches!(
                refused,
                PlatformWalletError::ShieldedBalanceHeld {
                    available: 0,
                    held,
                    required: None,
                } if held == funded
            ),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refused.is_retryable());
        assert_eq!(crypto.signatures(), 0);
        assert!(source.0.lock().await.pages_read().is_empty());
    }

    /// The balance leaves out the notes a pending spend reserved. A wallet whose only note
    /// pays for its own unconfirmed exchange with the recipient shows none, and is told the
    /// exchange is pending, not to fund the account: the pending check comes first. The
    /// account was scanned in this process, so "no funds" is what the zero would otherwise
    /// give.
    #[tokio::test]
    async fn should_answer_pending_not_unfunded_when_the_only_note_pays_for_the_exchange() {
        let alice = Party::new(0xA0, &[(5, 0x45)]);
        let bob = Party::new(0xB0, &[(5, 0x47)]);
        let crypto = WriterCrypto::of(&[&alice]);
        let source = SharedSource(AsyncMutex::new(TestSource::new(&[&alice, &bob])));
        let to_bob = LiveWrites::new(&alice, &bob, &source);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_wallet_of(dir.path(), &alice, true).await;
        scanned_account_0(&wallet, &coordinator).await;
        let id = SubwalletId::new(wallet.wallet_id(), 0);

        // The payment reserves the note and saves its transition, as a spend does before it
        // is broadcast, and its result is not known
        let unconfirmed = wallet
            .send_key_exchange_through(
                &coordinator,
                0,
                &alice.id,
                &bob.id,
                &crypto,
                &source,
                &to_bob,
                |bucket, entry| {
                    let coordinator = &coordinator;
                    async move {
                        let mut store = coordinator.store().write().await;
                        assert!(store.mark_pending(id, &FUNDED_NULLIFIER).expect("reserved"));
                        store
                            .arm_redrive(
                                id,
                                PendingRedrive {
                                    activity_id: [1; 32],
                                    anchor: [7; 32],
                                    nullifiers: vec![FUNDED_NULLIFIER],
                                    st_bytes: key_exchange_transition(bucket, entry),
                                    attempts: 0,
                                    identity_nonce_finalized: false,
                                    identity_user_abandoned: false,
                                    spend_context: None,
                                    anchor_height: None,
                                },
                            )
                            .expect("saved");
                        Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                            operation: "private document create from shielded pool",
                            reason: "the node stopped answering".to_string(),
                            refusal: None,
                        })
                    }
                },
            )
            .await
            .expect_err("the payment's result is unknown");
        assert_eq!(unconfirmed.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(
            wallet
                .shielded_balances(&coordinator)
                .await
                .expect("the balance reads")
                .get(&0),
            Some(&0),
            "the only note is reserved"
        );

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
            .expect_err("the first exchange is unconfirmed");
        assert!(
            matches!(again, PlatformWalletError::KeyExchangePending { recipient } if recipient == bob.id),
            "{again:?}"
        );
        assert_eq!(again.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(crypto.signatures(), 1, "nothing more was signed");
    }
}
