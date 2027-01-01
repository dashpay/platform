//! Batches every node refused when they arrived. The wallet keeps a record of each, and with
//! it what the SDK said of its sends, so that the SDK's rule for such a batch holds after a
//! restart too: its first nonce is lent to the identity's next transition on the contract.
//! The wallet has no rule of its own here.

use super::*;
use dash_sdk::dapi_grpc::tonic::metadata::MetadataValue;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// A node's definite refusal of a transition that arrives, unpaid.
fn refusal_status() -> Status {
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
    status
}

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
        Err(DapiClientError::Transport(TransportError::Grpc(refusal_status())).into())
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

/// A kept batch sent again after a restart and refused again. Only when its record says that
/// every earlier send was refused too does it still say so: of any other, an earlier send may
/// have reached a node, and nothing of it is lent.
#[tokio::test]
async fn should_not_forget_an_earlier_send_when_a_kept_batch_is_refused_again() {
    for refused_before in [true, false] {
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
        saved.refused_on_arrival = refused_before;
        store.store_pending_batch(&saved).await.unwrap();

        let sdk = batch_sdk(0).await;
        let wallet = wallet_on(&sdk).await;
        let answers = Answers::new();
        answers.save(
            &BroadcastStateTransitionRequest {
                witness: Vec::new(),
                state_transition: saved.attempts[0].transaction.clone(),
            },
            &Err(ExecutionError {
                inner: DapiClientError::Transport(TransportError::Grpc(refusal_status())),
                address: None,
                retries: 0,
                possibly_accepted: false,
            }),
        );
        answers.load(&sdk);
        wallet
            .identity()
            .retry_pending_batch(&OWNER, saved.intent_id, &store)
            .await
            .unwrap_err();
        assert_eq!(
            store.pending_batches(saved.wallet_id, OWNER).await.unwrap(),
            vec![saved],
            "refused before: {refused_before}"
        );
        let expected = if refused_before { 1 } else { 3 };
        assert_eq!(next_singleton_nonce(&sdk).await, expected);
    }
}

/// What a send taught of a batch is written to its record only while there is one: a batch a
/// proof settled while it was being sent again is not kept anew.
#[tokio::test]
async fn should_not_keep_a_settled_batch_again_when_a_send_of_it_ends() {
    let store = store_holding_the_window(false).await;
    let kept = store.unresolved_batches().await.unwrap();
    let mut settled = kept[0].clone();
    settled.record_first_nonce_consumed();
    store.store_pending_batch(&settled).await.unwrap();
    assert!(!store
        .set_refused_on_arrival(settled.intent_id, true)
        .await
        .unwrap());
    assert!(store
        .set_refused_on_arrival(kept[1].intent_id, true)
        .await
        .unwrap());
    let left = store.unresolved_batches().await.unwrap();
    assert_eq!(left.len(), 2);
    assert!(left[0].refused_on_arrival && !left[1].refused_on_arrival);
}

/// Sends of one batch and what its record says of them go one at a time: a resend that starts
/// while another is under way reads the record only once that one wrote how it ended.
#[tokio::test]
async fn should_send_one_kept_batch_again_at_a_time() {
    let store = store_holding_the_window(true).await;
    let kept = store.unresolved_batches().await.unwrap();
    let first = kept
        .iter()
        .find(|batch| batch.attempts[0].id == batch.intent_id)
        .unwrap();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    Answers::new().accept(&first.attempts[0].raw()).load(&sdk);

    // Another resend of it is under way, and its record says that a node may hold the batch.
    let sends = &identity.operations.attached_batch_store;
    let under_way = sends.sending(first.intent_id).await;
    store
        .set_refused_on_arrival(first.intent_id, false)
        .await
        .unwrap();
    let mut again = Box::pin(identity.retry_pending_batch(&OWNER, first.intent_id, &store));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut again)
            .await
            .is_err(),
        "it waits for the other one"
    );
    // That of another batch does not wait.
    drop(sends.sending(kept[1].intent_id).await);

    // The other one ended in a refusal. This one starts from there, and a node takes it.
    store
        .set_refused_on_arrival(first.intent_id, true)
        .await
        .unwrap();
    drop(under_way);
    assert!(!again.await.unwrap().refused_on_arrival);
    let after = store.unresolved_batches().await.unwrap();
    let said: Vec<_> = after.iter().map(|batch| batch.refused_on_arrival).collect();
    assert_eq!(said, [false, true, true]);
}

/// The live handle of a batch and its kept record are one batch: once the record was sent
/// again and a node took it, no write of the handle says that every send was refused.
#[tokio::test]
async fn should_not_undo_what_a_resend_of_the_record_taught_through_the_live_handle() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let relay = Arrival {
        refusing: AtomicBool::new(true),
    };
    let mut batch = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, through(&relay), &store)
        .await
        .unwrap();
    batch
        .submit(&TestSigner, None, through(&relay).split)
        .await
        .unwrap_err();
    assert!(batch.record().refused_on_arrival);

    let raw = batch.record().attempts[0].raw();
    let answers = Answers::new();
    answers.save(
        &BroadcastStateTransitionRequest {
            state_transition: raw.transaction,
            witness: raw.witness.unwrap(),
        },
        &Ok(response(BroadcastStateTransitionResponse {})),
    );
    answers.load(&sdk);
    identity
        .retry_pending_batch(&OWNER, batch.record().intent_id, &store)
        .await
        .unwrap();
    batch.record_note_spent_elsewhere([9; 32]).await.unwrap();
    let kept = store.unresolved_batches().await.unwrap();
    assert!(!kept[0].refused_on_arrival);
    assert_eq!(kept[0].notes_spent_elsewhere, [[9; 32]]);
    assert_eq!(next_singleton_nonce(&sdk).await, 3);
}

/// The same items signed again over the nonces their refused batch lent are the same bytes, so
/// the same batch and the same record. The record keeps what it held, and whatever it says,
/// it says that a node may hold the batch before either handle sends it.
#[tokio::test]
async fn should_keep_one_record_of_a_refused_batch_signed_again() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let relay = Arrival {
        refusing: AtomicBool::new(true),
    };
    let prepare =
        || identity.prepare_batch(&OWNER, two_mints(), &TestSigner, through(&relay), &store);
    let mut first = prepare().await.unwrap();
    first
        .submit(&TestSigner, None, through(&relay).split)
        .await
        .unwrap_err();
    let intent_id = first.record().intent_id;
    // The record holds more than the first attempt, as after a fallback.
    let mut kept = first.record().clone();
    kept.attempts.push(PendingBatchAttempt {
        id: [7; 32],
        transaction: vec![7],
        witness: None,
    });
    store.store_pending_batch(&kept).await.unwrap();

    let mut second = prepare().await.unwrap();
    assert_eq!(second.record().intent_id, intent_id);
    assert_eq!(second.record().attempts, kept.attempts);
    assert!(!second.record().refused_on_arrival);
    // Signed again and about to be sent: the first handle does not say otherwise.
    // Nor does it write its own older copy over the record.
    first.reconcile().await.unwrap();
    first.record_note_spent_elsewhere([9; 32]).await.unwrap();
    let record = store.unresolved_batches().await.unwrap().remove(0);
    assert!(!record.refused_on_arrival);
    assert_eq!(record.attempts, kept.attempts);
    assert_eq!(record.notes_spent_elsewhere, [[9; 32]]);

    // Even a row that wrongly says so is corrected before the send a node takes.
    store.set_refused_on_arrival(intent_id, true).await.unwrap();
    relay.refusing.store(false, Ordering::SeqCst);
    second
        .submit(&TestSigner, None, through(&relay).split)
        .await
        .unwrap();
    let records = store.unresolved_batches().await.unwrap();
    assert_eq!(records.len(), 1);
    assert!(!records[0].refused_on_arrival);
    assert_eq!(records[0].attempts, kept.attempts);
}

/// Two handles of one refused batch: the second signs the legacy fallback, and a block holds
/// it. The first handle, which knows only its own attempt, finds the nonce used, and the
/// record it settles names the attempt that executed.
#[tokio::test]
async fn should_find_the_fallback_another_handle_of_the_batch_sent() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let refusing = Arrival {
        refusing: AtomicBool::new(true),
    };
    let prepare =
        || identity.prepare_batch(&OWNER, two_mints(), &TestSigner, through(&refusing), &store);
    let mut first = prepare().await.unwrap();
    first
        .submit(&TestSigner, None, through(&refusing).split)
        .await
        .unwrap_err();
    let mut second = prepare().await.unwrap();
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    Answers::new().accept(&legacy).load(&sdk);
    let forbidden = Forbidden(AtomicUsize::new(0));
    second
        .submit(&TestSigner, None, split(&forbidden).split)
        .await
        .unwrap();
    assert_eq!(second.record().attempts.len(), 2);

    first.reconcile().await.unwrap();
    assert_eq!(
        store.unresolved_batches().await.unwrap(),
        vec![second.record().clone()],
        "the first handle keeps the fallback"
    );

    expect_inclusion(&sdk, &legacy, 43, 0);
    set_stored_nonce(&sdk, 2, 44).await;
    let state = first.reconcile().await.unwrap();
    assert!(
        matches!(state, PendingBatchState::Included { attempt_id, .. } if attempt_id == legacy.id()),
        "{state:?}"
    );
    assert!(store.unresolved_batches().await.unwrap().is_empty());
    // The record is gone for the second handle too, which neither sends nor writes it again.
    assert!(second
        .submit(&TestSigner, None, split(&forbidden).split)
        .await
        .is_err());
    second.record_note_spent_elsewhere([9; 32]).await.unwrap();
    assert!(store.unresolved_batches().await.unwrap().is_empty());
}

/// A copy of a record read earlier is settled from what the store keeps now.
#[tokio::test]
async fn should_resolve_an_old_copy_of_a_record_from_the_store() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let old = stored_split_batch(&store).await;
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    let mut newer = store.unresolved_batches().await.unwrap().remove(0);
    newer.attempts.push(PendingBatchAttempt {
        id: legacy.id(),
        transaction: legacy.transaction.clone(),
        witness: None,
    });
    store.store_pending_batch(&newer).await.unwrap();
    assert_eq!(old.attempts.len(), 1);
    // The record is of another handle of the same wallet.
    let old = PendingBatch {
        wallet_id: *identity.wallet_id(),
        ..old
    };
    assert_eq!(newer.wallet_id, old.wallet_id);

    expect_inclusion(&sdk, &legacy, 43, 0);
    set_stored_nonce(&sdk, 2, 44).await;
    let resolved = identity.resolve_pending_batch(old, &store).await.unwrap();
    assert!(
        matches!(resolved.state, PendingBatchState::Included { attempt_id, .. } if attempt_id == legacy.id())
    );
    assert!(store.unresolved_batches().await.unwrap().is_empty());
}
