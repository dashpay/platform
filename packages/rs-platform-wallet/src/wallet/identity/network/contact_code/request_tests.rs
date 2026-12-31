//! A request sent through a key exchange from a scanned contact code, and how the wallet that showed
//! the code tells it from others: over the fixtures of the contact request sends, with real entries.

use platform_encryption::AutoAcceptKey;

use super::*;
use crate::changeset::PendingContactCryptoOp;
use crate::util::now_secs;
use crate::wallet::identity::crypto::auto_accept::{
    auto_accept_derivation_path, contact_code_key_derivation_path, encode_auto_accept_key_blob,
    encode_dashpay_contact_uri, read_contact_code, sign_auto_accept_proof, ContactCodeKey,
};
use crate::{contact_code_kind, ContactCodeKind};

/// Of a code that expired long before this test runs.
const EXPIRY: u32 = 1_700_000_000;
/// A block of its last second.
const IN_TIME_MS: u64 = EXPIRY as u64 * 1_000 + 999;
const REFERENCE: u32 = 1;

/// The key of a code `identity` shows until [`EXPIRY`].
fn key_of(identity: &Identifier) -> AutoAcceptKey {
    AutoAcceptKey::derive(&[7; 32], identity.as_bytes())
}

/// The proof made with `key` for the request of [`REFERENCE`] from `sender` to `recipient`.
fn proof_with(key: &AutoAcceptKey, sender: &Identifier, recipient: &Identifier) -> Vec<u8> {
    key.proof(EXPIRY, sender.as_bytes(), recipient.as_bytes(), REFERENCE)
        .to_vec()
}

/// Appends an exchange from `from` to `to`, and a request under it with `proof` in a block made at
/// `sent_at_ms`: the same two entries each time.
async fn append_request(chain: &Chain, to: &Party, from: &Party, proof: Vec<u8>, sent_at_ms: u64) {
    let exchange = from.write_to(to, 5, 1);
    let bucket = u16::from(exchange.bucket);
    chain.exchanges.0.lock().await.append_exchange(&exchange);
    let mut theirs = request(REFERENCE as u8);
    theirs.auto_accept_proof = Some(proof);
    theirs.shielded_address = Some(sender_address());
    let entry = seal_request(&exchange, &from.id, 0, &theirs);
    let mut requests = chain.requests.0.lock().await;
    requests.append_in_block(bucket, REQUESTED_AT, sent_at_ms, entry);
}

impl Sender {
    /// Records that `identity` showed the code of [`key_of`] on this device.
    async fn showed_a_code(&self, identity: &Identifier) {
        self.showed_the_code_of(identity, &key_of(identity)).await;
    }

    /// Records that `identity` showed the code of `key`, valid until [`EXPIRY`], on this device.
    async fn showed_the_code_of(&self, identity: &Identifier, key: &AutoAcceptKey) {
        let store = self.coordinator.store().read().await;
        let code = key.to_code(EXPIRY);
        store
            .record_shown_contact_code(
                self.wallet.wallet_id(),
                identity.as_bytes(),
                EXPIRY,
                &code,
                0,
            )
            .unwrap();
    }

    async fn senders_with_a_code(&self) -> Vec<Identifier> {
        let dashpay = self.wallet.identity().dashpay();
        dashpay
            .requests_from_contact_code(&self.alice.id)
            .await
            .expect("read")
    }

    /// Whether the request of `from` waits for the user, with nothing queued to accept it.
    async fn waits_for_a_tap(&self, from: &Party) -> bool {
        let info = self.wallet.identity().core.ledger().read().await.unwrap();
        let managed = info.identity_manager.managed_identity(&self.alice.id);
        let dashpay = managed.unwrap().dashpay();
        let queued = dashpay
            .pending_contact_crypto
            .iter()
            .any(|queued| matches!(queued.op, PendingContactCryptoOp::AutoAccept));
        dashpay.incoming_contact_requests().contains_key(&from.id) && !queued
    }
}

/// A payment that lands in the next block.
async fn land(
    chain: &Chain,
    targets: Vec<PrivateDocumentEntriesTarget>,
    started: PaymentStarted,
) -> Result<u64, PlatformWalletError> {
    started.mark();
    Ok(chain.append(targets).await)
}

/// A request from a code with a key for one carries a proof for its own account reference, which the
/// identity that showed the code can verify. From a code for the older types it goes without. What it
/// was sent with is told of the request returned, also when it is asked for again.
#[tokio::test]
async fn should_prove_a_request_only_with_a_key_for_one_through_a_key_exchange() {
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let key = key_of(&bob.id);
    let older = EcdsaSecretKey::from_bytes(&[7; 32]).unwrap();
    // The fixtures' blocks are of 2027
    let expiry = u32::MAX;
    for (blob, proved) in [
        (key.to_code(expiry).to_vec(), true),
        (encode_auto_accept_key_blob(&older, expiry), false),
    ] {
        let sender = Sender::new().await;
        let chain = Chain::new(&[&sender.alice, &bob]);
        let (_, scanned) = read_contact_code(&encode_dashpay_contact_uri("bob", &blob)).unwrap();
        assert_eq!(matches!(scanned, ContactCodeKey::KeyExchange(_)), proved);
        let writes = sender.writes_to(&chain, &bob);
        let request = sender.to(&bob, First).await.unwrap().with_code_key(scanned);
        let outcome = sender
            .send_admitted(&chain, &writes, request, |targets, started| {
                land(&chain, targets, started)
            })
            .await
            .expect("sent")
            .value;

        let again = sender.send(&chain, &bob, First, nothing_paid).await;
        let again = again.expect("already sent");
        for request in [sent(outcome), again.request().clone()] {
            assert_eq!(request.account_reference, sender.reference(&bob, 0));
            assert_eq!(request.has_contact_code_proof(), proved);
            assert_eq!(
                request.auto_accept_proof.is_some_and(|proof| key.verifies(
                    &proof,
                    sender.alice.id.as_bytes(),
                    bob.id.as_bytes(),
                    request.account_reference
                )),
                proved
            );
        }
    }
}

/// From the code an identity shows to the request it brings: the request is told as coming from the
/// code, also after a restart, and is otherwise one like any other. It waits for a tap, which pays for
/// one reply. A wallet of the same phrase that did not show the code has no record of it, and takes the
/// request for an ordinary one.
#[tokio::test(flavor = "multi_thread")]
async fn should_tell_a_request_that_came_from_a_code_shown_on_this_device() {
    let owner = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let shown = owner
        .wallet
        .identity()
        .dashpay()
        .show_contact_code(&owner.alice.id, "alice", &owner.crypto)
        .await
        .expect("a code");
    assert_eq!(
        (shown.kind, shown.recorded),
        (ContactCodeKind::KeyExchangeRequest, true)
    );

    let (username, scanned) = read_contact_code(&shown.code).unwrap();
    assert_eq!(username, "alice");
    let ContactCodeKey::KeyExchange(scanned) = scanned else {
        panic!("a key of the other kind")
    };
    let proof = scanned.proof(&xavier.id, &owner.alice.id, REFERENCE);
    let chain = Chain::new(&[&owner.alice, &xavier]);
    let now_ms = now_secs() * 1_000;
    append_request(&chain, &owner.alice, &xavier, proof, now_ms).await;
    assert!(owner.senders_with_a_code().await.is_empty(), "not read yet");
    owner.sync(&chain).await;
    assert_eq!(owner.senders_with_a_code().await, [xavier.id]);
    assert!(owner.waits_for_a_tap(&xavier).await);

    let owner = owner.restarted(&[]).await;
    owner.sync(&chain).await;
    assert_eq!(
        owner.senders_with_a_code().await,
        [xavier.id],
        "after a restart"
    );
    let other_device = Sender::new().await;
    other_device.sync(&chain).await;
    assert!(other_device.senders_with_a_code().await.is_empty());
    assert!(other_device.waits_for_a_tap(&xavier).await);

    let received = owner.received(&xavier).await;
    let (_, paid) = owner
        .accept(&chain, &xavier, &received, |targets, started| {
            land(&chain, targets, started)
        })
        .await
        .expect("accepted");
    assert!(paid);
    assert_eq!(chain.payments(), 1);
    assert!(
        owner.senders_with_a_code().await.is_empty(),
        "a contact, not a request"
    );
}

/// A code recorded before its key had a path of its own, made from the private key at the older code's
/// path, still marks its request, also after a restart: the proof is checked against the record, and no
/// key is derived again.
#[tokio::test(flavor = "multi_thread")]
async fn should_tell_a_request_from_a_code_recorded_with_a_key_of_the_former_path() {
    let owner = Sender::new().await;
    let me = owner.alice.id;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let former = auto_accept_derivation_path(Network::Testnet, EXPIRY).unwrap();
    let private_key = owner.crypto.export_auto_accept_private_key(&former).await;
    let key = AutoAcceptKey::derive(&private_key.unwrap().to_bytes(), me.as_bytes());
    let now = contact_code_key_derivation_path(Network::Testnet, EXPIRY).unwrap();
    let key_now = owner.crypto.auto_accept_key(&now, &me).await.unwrap();
    assert_ne!(*key.to_code(EXPIRY), *key_now.to_code(EXPIRY));

    owner.showed_the_code_of(&me, &key).await;
    let chain = Chain::new(&[&owner.alice, &xavier]);
    let proof = proof_with(&key, &xavier.id, &me);
    append_request(&chain, &owner.alice, &xavier, proof, IN_TIME_MS).await;
    owner.sync(&chain).await;
    assert_eq!(owner.senders_with_a_code().await, [xavier.id]);
    let owner = owner.restarted(&[]).await;
    owner.sync(&chain).await;
    assert_eq!(owner.senders_with_a_code().await, [xavier.id]);
}

/// A proof that does not verify, one from a code sent too late, and one of a code this device has no
/// record of leave an ordinary pending request, and no read fails. The code of another identity counts
/// for none but that identity, also one of the same wallet with a record of the same moment.
#[tokio::test]
async fn should_take_a_request_without_a_proof_of_a_recorded_code_for_an_ordinary_one() {
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let other = Party::new(0xC5, &[(5, 0x49)]);
    let me = Party::new(0xA0, &[(5, 0x45)]).id;
    let key = key_of(&me);
    let good = proof_with(&key, &xavier.id, &me);
    let with = |index: usize, value: u8| {
        let mut proof = good.clone();
        proof[index] = value;
        proof
    };
    let older = EcdsaSecretKey::from_bytes(&[7; 32]).unwrap();
    let older = sign_auto_accept_proof(&older, &xavier.id, &me, REFERENCE, EXPIRY);
    let other_reference = key.proof(EXPIRY, xavier.id.as_bytes(), me.as_bytes(), REFERENCE + 1);
    for (what, proof, sent_at_ms, recorded, expected) in [
        ("a proof that holds", good.clone(), IN_TIME_MS, true, true),
        ("no record", good.clone(), IN_TIME_MS, false, false),
        ("sent too late", good.clone(), IN_TIME_MS + 1, true, false),
        (
            "another identity's code",
            proof_with(&key_of(&other.id), &xavier.id, &me),
            IN_TIME_MS,
            true,
            false,
        ),
        (
            "another sender",
            proof_with(&key, &other.id, &me),
            IN_TIME_MS,
            true,
            false,
        ),
        (
            "another recipient",
            proof_with(&key, &xavier.id, &other.id),
            IN_TIME_MS,
            true,
            false,
        ),
        (
            "the two the other way",
            proof_with(&key, &me, &xavier.id),
            IN_TIME_MS,
            true,
            false,
        ),
        (
            "another reference",
            other_reference.to_vec(),
            IN_TIME_MS,
            true,
            false,
        ),
        (
            "a later expiry written in",
            with(4, good[4] + 1),
            IN_TIME_MS,
            true,
            false,
        ),
        ("another version", with(0, 0x81), IN_TIME_MS, true, false),
        ("another size named", with(5, 0x21), IN_TIME_MS, true, false),
        (
            "another tag",
            with(37, good[37] ^ 1),
            IN_TIME_MS,
            true,
            false,
        ),
        (
            "a byte more",
            [&good[..], &[0]].concat(),
            IN_TIME_MS,
            true,
            false,
        ),
        ("the older types' proof", older, IN_TIME_MS, true, false),
    ] {
        let owner = Sender::new().await;
        assert_eq!(owner.alice.id, me);
        // The other identity showed one too, valid until the same second
        owner.showed_a_code(&other.id).await;
        if recorded {
            owner.showed_a_code(&me).await;
        }
        let chain = Chain::new(&[&owner.alice, &xavier]);
        append_request(&chain, &owner.alice, &xavier, proof, sent_at_ms).await;
        for _ in 0..2 {
            owner.sync(&chain).await;
            let expected: &[Identifier] = if expected { &[xavier.id] } else { &[] };
            assert_eq!(owner.senders_with_a_code().await, expected, "{what}");
            assert!(owner.waits_for_a_tap(&xavier).await, "{what}");
        }
    }
}

/// A request of an older type is not told as coming from a code by a proof of the new kind, and one
/// through a key exchange is not queued by one of the older kind.
#[tokio::test]
async fn should_take_neither_kind_of_proof_on_the_other_kind_of_request() {
    let owner = Sender::new().await;
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let me = owner.alice.id;
    owner.showed_a_code(&me).await;
    let new = proof_with(&key_of(&me), &xavier.id, &me);
    let older = EcdsaSecretKey::from_bytes(&[7; 32]).unwrap();
    let older = sign_auto_accept_proof(&older, &xavier.id, &me, REFERENCE, EXPIRY);
    for (key, height, proof) in [(vec![0x96; 96], 900, new), (Vec::new(), 0, older)] {
        let mut request = ContactRequest::new(xavier.id, me, 4, 5, REFERENCE, key, height, 1);
        request.auto_accept_proof = Some(proof);
        {
            let handle = owner.wallet.identity();
            let mut info = handle.core.ledger().write().await.unwrap();
            let managed = info.identity_manager.managed_identity_mut(&me).unwrap();
            assert!(!managed.should_enqueue_auto_accept(&xavier.id, &request));
            managed
                .add_incoming_contact_request(request, &handle.persister)
                .unwrap();
        }
        assert!(owner.senders_with_a_code().await.is_empty());
    }
}

/// A wallet shows codes of its own identities only. Any other, one it observes among them, is refused
/// before its username is looked up.
#[tokio::test]
async fn should_show_no_code_of_an_identity_that_is_not_the_wallets_own() {
    let owner = Sender::new().await;
    let observed = Party::new(0xC5, &[(5, 0x49)]);
    {
        let handle = owner.wallet.identity();
        let mut info = handle.core.ledger().write().await.unwrap();
        info.identity_manager
            .add_out_of_wallet_identity(observed.identity(), &handle.persister)
            .unwrap();
    }
    let dashpay = owner.wallet.identity().dashpay();
    for identity in [observed.id, Identifier::from([0xEE; 32])] {
        for username in ["alice", ""] {
            let refused = dashpay
                .show_contact_code(&identity, username, &owner.crypto)
                .await;
            assert!(
                matches!(&refused, Err(PlatformWalletError::IdentityNotFound(id)) if *id == identity),
                "{refused:?}"
            );
        }
    }
}

/// A code that could not be recorded is shown all the same, and its caller is told.
#[tokio::test]
async fn should_say_when_a_shown_code_was_not_recorded() {
    let owner = Sender::new().await;
    owner.on_shielded_file(
        "CREATE TRIGGER refuse_codes BEFORE INSERT ON shielded_shown_contact_codes \
         BEGIN SELECT RAISE(ABORT, 'refused'); END",
    );
    let dashpay = owner.wallet.identity().dashpay();
    let shown = dashpay
        .show_contact_code(&owner.alice.id, "alice", &owner.crypto)
        .await
        .expect("a code");
    assert_eq!(
        (shown.kind, shown.recorded),
        (ContactCodeKind::KeyExchangeRequest, false)
    );
    // The text alone, as Rust callers of the releases before 5.2 ask for it
    #[allow(deprecated)]
    let text = dashpay
        .build_auto_accept_qr(&owner.alice.id, "alice", &owner.crypto)
        .await
        .expect("a code");
    assert_eq!(
        contact_code_kind(&text).unwrap(),
        ContactCodeKind::KeyExchangeRequest
    );
    let unknown = dashpay
        .requests_from_contact_code(&Identifier::from([0xEE; 32]))
        .await;
    assert!(matches!(
        unknown,
        Err(PlatformWalletError::IdentityNotFound(_))
    ));
}
