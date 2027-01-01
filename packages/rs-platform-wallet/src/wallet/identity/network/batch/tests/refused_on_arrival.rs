//! Batches every node refused when they arrived. The wallet keeps a record of each, and with
//! it what the SDK said of its sends, so that the SDK's rule for such a batch holds after a
//! restart too: its first nonce is lent to the identity's next transition on the contract.
//! The wallet has no rule of its own here.

use super::*;
use dash_sdk::dapi_grpc::tonic::metadata::MetadataValue;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use std::sync::atomic::AtomicBool;

/// A relay whose node refuses every pair when it arrives, unpaid, while `refusing` is set,
/// and takes it otherwise.
struct Arrival {
    refusing: AtomicBool,
}

#[async_trait]
impl SplitBatchTransport for Arrival {
    async fn broadcast_pair(&self, _: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        if !self.refusing.load(Ordering::SeqCst) {
            return Ok(());
        }
        let cause: ConsensusError = IdentityInsufficientBalanceError::new(OWNER, 1, 100).into();
        let mut status = Status::invalid_argument("refused on arrival");
        status.metadata_mut().insert_bin(
            "dash-serialized-consensus-error-bin",
            MetadataValue::from_bytes(
                &cause
                    .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                    .unwrap(),
            ),
        );
        Err(DapiClientError::Transport(TransportError::Grpc(status)).into())
    }
}

fn through(relay: &Arrival) -> BatchSubmitOptions<'_> {
    BatchSubmitOptions {
        split: Some(SplitBatchRelay {
            relay,
            verified_max_witness_bytes: 9999,
        }),
        ..Default::default()
    }
}

/// Whether a node that stores nonce 0 for the contract, as [`batch_sdk`] has it, takes `nonce`.
fn node_takes(nonce: u64) -> bool {
    validate_identity_contract_nonce_against_stored(Some(0), nonce, OWNER).is_valid()
}

/// Three kept batches that hold all 24 nonces the node takes, in a store of their own, each
/// saying of its sends what `refused_on_arrival` says.
async fn store_holding_the_window(refused_on_arrival: bool) -> InMemoryPendingBatchStore {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let signed = wallet
        .identity()
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap()
        .into_record();
    for (n, first) in [(0u8, 1u64), (1, 9), (2, 17)] {
        let mut intent_id = signed.intent_id;
        intent_id[31] ^= n;
        let kept = PendingBatch {
            intent_id,
            nonces: reserved(first, first + 7),
            refused_on_arrival,
            ..signed.clone()
        };
        store.store_pending_batch(&kept).await.unwrap();
    }
    store
}

/// What issue 8048 is in the wallet, which keeps its batches: a record says nothing of how
/// its sends ended, as every record did before it kept that, so a node may hold the batch and
/// nothing of it is lent. Three such records hold the contract's window, and they are read
/// back after every restart: the identity signs nothing more for the contract, for as long as
/// the store keeps them.
#[tokio::test]
async fn should_hold_the_window_of_kept_batches_a_node_may_hold_across_restarts() {
    let store = store_holding_the_window(false).await;
    for _restart in 0..2 {
        let sdk = batch_sdk(0).await;
        let wallet = wallet_on(&sdk).await;
        let error = wallet
            .identity()
            .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
            .await
            .map(|batch| batch.into_record())
            .unwrap_err();
        assert!(error.signed_intent().is_none(), "{error:?}");
        let text = error.to_string();
        assert!(
            text.contains("no contiguous contract nonces")
                && text.contains("3 signed batches that may still execute"),
            "{text}"
        );
        let single = next_singleton_nonce(&sdk).await;
        assert!(!node_takes(single), "nonce {single}");
    }
}

/// The same three batches, kept as refused on arrival: after a restart the SDK lends their
/// first nonces, so a batch is signed, starting at the first nonce of the oldest, and a single
/// transition takes the first nonce of the next.
#[tokio::test]
async fn should_sign_again_after_a_restart_when_the_kept_batches_were_refused_on_arrival() {
    let store = store_holding_the_window(true).await;
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let next = identity
        .prepare_batch(
            &OWNER,
            vec![mint(OTHER), mint(OTHER)],
            &TestSigner,
            Default::default(),
            &store,
        )
        .await
        .unwrap();
    assert_eq!(next.record().held_nonces(), reserved(1, 2).as_slice());
    assert!(!next.record().refused_on_arrival);
    let single = next_singleton_nonce(&sdk).await;
    assert_eq!(single, 9);
    assert!(node_takes(single));
}

/// The record says what the SDK said last of the batch's sends, and says that a node may hold
/// the batch before anything of it is sent again.
#[tokio::test]
async fn should_keep_with_the_record_whether_every_send_was_refused_on_arrival() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let relay = Arrival {
        refusing: AtomicBool::new(true),
    };
    let wallet_id = *identity.wallet_id();

    let mut batch = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, through(&relay), &store)
        .await
        .unwrap();
    let kept = store.pending_batches(wallet_id, OWNER).await.unwrap();
    assert!(!kept[0].refused_on_arrival, "not sent yet");
    let error = batch
        .submit(&TestSigner, None, through(&relay).split)
        .await
        .unwrap_err();
    // Refused, unpaid, and still a batch that may execute: only a proof ends it.
    assert!(error.may_still_execute());
    assert!(batch.record().refused_on_arrival);
    assert_eq!(
        store.pending_batches(wallet_id, OWNER).await.unwrap(),
        vec![batch.record().clone()]
    );

    // The next batch starts at the first nonce of the refused one, which rules it out, and
    // is refused too.
    let error = identity
        .submit_batch(
            &OWNER,
            vec![mint(OTHER), mint(OTHER)],
            &TestSigner,
            through(&relay),
            &store,
        )
        .await
        .unwrap_err();
    let second = error.signed_intent().unwrap().clone();
    assert_eq!(second.held_nonces(), reserved(1, 2).as_slice());
    assert!(second.refused_on_arrival && error.may_still_execute());

    // The first is sent again and a node takes it: from then on nothing of it is lent.
    relay.refusing.store(false, Ordering::SeqCst);
    batch
        .submit(&TestSigner, None, through(&relay).split)
        .await
        .unwrap();
    assert!(!batch.record().refused_on_arrival);
    assert_eq!(
        store.pending_batches(wallet_id, OWNER).await.unwrap(),
        vec![batch.record().clone(), second]
    );
    assert_eq!(next_singleton_nonce(&sdk).await, 3);
}

/// A kept batch sent again after a restart, without its signer: the record says that a node
/// may hold it, and the SDK lends nothing of it any more.
#[tokio::test]
async fn should_lend_nothing_of_a_kept_batch_once_it_is_sent_again_after_a_restart() {
    let store = InMemoryPendingBatchStore::default();
    let mut saved = {
        let sdk = batch_sdk(0).await;
        let wallet = wallet_on(&sdk).await;
        let identity = wallet.identity();
        identity
            .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
            .await
            .unwrap()
            .into_record()
    };
    saved.refused_on_arrival = true;
    store.store_pending_batch(&saved).await.unwrap();

    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    Answers::new().accept(&saved.attempts[0].raw()).load(&sdk);
    let sent = wallet
        .identity()
        .retry_pending_batch(&OWNER, saved.intent_id, &store)
        .await
        .unwrap();
    assert!(!sent.refused_on_arrival);
    assert_eq!(
        store.pending_batches(saved.wallet_id, OWNER).await.unwrap(),
        vec![sent]
    );
    assert_eq!(next_singleton_nonce(&sdk).await, 3);
}
