//! The host's dispatch hook on the credit pool's spend paths.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::task::{Context, Waker};

use async_trait::async_trait;
use dash_sdk::dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dpp::util::hash::hash_single;

use super::*;
use crate::wallet::shielded::dispatch::tests::{AdmitQuestion, SilentHook, StopDuringAdmit};
use crate::wallet::shielded::dispatch::{
    DispatchRefused, DispatchedNote, ShieldedDispatchKind, ShieldedDispatchPayload,
};

/// A dispatch hook that answers `refuse`, and keeps what it was shown
/// and whether the spend's record was on the file at `path` then.
struct RecordingHook {
    path: PathBuf,
    id: SubwalletId,
    refuse: bool,
    shown: Mutex<Vec<(ShieldedDispatchPayload, bool)>>,
    admitted: Mutex<Vec<AdmitQuestion>>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl RecordingHook {
    fn new(path: &Path, id: SubwalletId, refuse: bool) -> Self {
        Self {
            path: path.to_path_buf(),
            id,
            refuse,
            shown: Default::default(),
            admitted: Default::default(),
            log: Default::default(),
        }
    }
}

#[async_trait]
impl ShieldedDispatch for RecordingHook {
    async fn dispatch(&self, payload: ShieldedDispatchPayload) -> Result<(), DispatchRefused> {
        self.log.lock().unwrap().push("hook");
        let durable = FileBackedShieldedStore::open_file_view(&self.path, 100)
            .expect("a view of the file")
            .pending_redrives(self.id)
            .expect("the records")
            .iter()
            .any(|record| record.st_bytes == payload.st_bytes);
        self.shown.lock().unwrap().push((payload, durable));
        if self.refuse {
            Err(DispatchRefused::new("refused by the host"))
        } else {
            Ok(())
        }
    }
    async fn admit(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
        st_hash: [u8; 32],
    ) -> Result<(), DispatchRefused> {
        self.log.lock().unwrap().push("admit");
        self.admitted
            .lock()
            .unwrap()
            .push((wallet_id, account_index, activity_id, st_hash));
        if self.refuse {
            Err(DispatchRefused::new("not admitted"))
        } else {
            Ok(())
        }
    }
}

/// Each note-consuming spend path, with a hook that refuses it: the hook
/// is shown the spend once its record is on the file, with every field
/// of the payload as the transition and the reserved notes have it.
/// Nothing is broadcast, and the settlement retires the record, releases
/// the notes and reports the refusal.
#[tokio::test]
async fn should_send_nothing_a_dispatch_hook_refuses() {
    let wallet_id = [0x74; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x7D; 32];
    for spend_path in [SpendPath::Shared, SpendPath::IdentityCreate] {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        let mut spend = ReservedSpend::at(&path, id, activity_id).await;
        let transition = spend_path.transition();
        let hook = RecordingHook::new(&path, id, true);
        let broadcast = AtomicBool::new(false);
        let result: Result<(), SpendFailure> = save_spend_then_broadcast(
            &spend.store,
            None,
            Some(SpendDispatch::of_credit_spend(&hook)),
            id,
            &spend.entry,
            SPEND_ANCHOR,
            SPEND_ANCHOR_HEIGHT,
            &spend.notes,
            &mut spend.reservation,
            &transition,
            "transfer",
            None,
            None,
            || Ok(()),
            || async {
                broadcast.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        let failure = result.expect_err("refused");
        assert!(failure.never_delivered, "{spend_path:?}");
        assert!(
            !broadcast.load(Ordering::SeqCst),
            "{spend_path:?}: not sent"
        );

        let shown = std::mem::take(&mut *hook.shown.lock().unwrap());
        assert_eq!(shown.len(), 1, "{spend_path:?}: shown once");
        let (payload, durable) = &shown[0];
        assert!(
            durable,
            "{spend_path:?}: the record is saved before the hook"
        );
        let st_bytes = transition.serialize_to_bytes().expect("serializes");
        let expected_kind = match spend_path {
            SpendPath::Shared => ShieldedDispatchKind::Transfer,
            SpendPath::IdentityCreate => ShieldedDispatchKind::IdentityCreate {
                identity_id: CREATED_IDENTITY,
            },
        };
        let note = spend_note();
        assert_eq!(
            payload,
            &ShieldedDispatchPayload {
                kind: expected_kind,
                wallet_id,
                account_index: 0,
                activity_id,
                st_hash: hash_single(&st_bytes),
                st_bytes,
                anchor: SPEND_ANCHOR,
                selected_notes: vec![DispatchedNote {
                    nullifier: note.nullifier,
                    cmx: note.cmx,
                    value: note.value,
                    position: note.position,
                }],
                published_nullifiers: shielded_actions(&transition)
                    .iter()
                    .map(|action| action.nullifier)
                    .collect(),
                token_spend: None,
            },
            "{spend_path:?}"
        );
        assert_eq!(payload.published_nullifiers.len(), 2, "padding included");

        let store = Arc::clone(&spend.store);
        let settled = spend_path.settle(spend, wallet_id, id, failure).await;
        assert!(
            matches!(
                &settled,
                PlatformWalletError::ShieldedDispatchRefused { reason }
                    if reason == "refused by the host"
            ),
            "{spend_path:?}: {settled:?}"
        );
        let (spendable, status) = spendable_and_status(&store, id, &activity_id).await;
        drop(store);
        assert_eq!(spendable, 1, "{spend_path:?}: the notes are released");
        assert_eq!(status, ShieldedActivityStatus::Failed, "{spend_path:?}");
        assert!(
            FileBackedShieldedStore::open_path(&path, 100)
                .expect("reopened")
                .pending_redrives(id)
                .expect("records")
                .is_empty(),
            "{spend_path:?}: the record is retired"
        );
    }
}

/// A hook that accepts a spend runs after its record is saved and before
/// its broadcast, which then goes ahead.
#[tokio::test]
async fn should_broadcast_a_spend_once_its_dispatch_hook_accepts() {
    let id = SubwalletId::new([0x75; 32], 0);
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let mut spend = ReservedSpend::at(&path, id, [0x7E; 32]).await;
    let transition = SpendPath::Shared.transition();
    let hook = RecordingHook::new(&path, id, false);
    let log = Arc::clone(&hook.log);
    let result: Result<(), SpendFailure> = save_spend_then_broadcast(
        &spend.store,
        None,
        Some(SpendDispatch::of_credit_spend(&hook)),
        id,
        &spend.entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &spend.notes,
        &mut spend.reservation,
        &transition,
        "transfer",
        None,
        None,
        || Ok(()),
        || async {
            log.lock().unwrap().push("broadcast");
            Ok(())
        },
    )
    .await;
    assert!(result.is_ok());
    assert_eq!(*hook.log.lock().unwrap(), ["hook", "broadcast"]);
    assert!(hook.shown.lock().unwrap()[0].1, "saved before the hook");
}

/// A hook that, while it is awaited, runs a sync pass's redrive over the
/// spend's store (as a pass overlapping the hook would), then refuses.
struct RedriveDuringHook {
    sdk: Arc<dash_sdk::Sdk>,
    store: Arc<RwLock<FileBackedShieldedStore>>,
    id: SubwalletId,
    admits: bool,
}

#[async_trait]
impl ShieldedDispatch for RedriveDuringHook {
    async fn dispatch(&self, _: ShieldedDispatchPayload) -> Result<(), DispatchRefused> {
        let recorded = [SPEND_ANCHOR].into_iter().collect();
        redrive_pending_spends(
            &self.sdk,
            &self.store,
            Some(self),
            self.id,
            &recorded,
            SPEND_ANCHOR_HEIGHT,
            &|| true,
            &CancellationToken::new(),
        )
        .await;
        Err(DispatchRefused::new("refused after a pass ran"))
    }

    async fn admit(
        &self,
        _: WalletId,
        _: u32,
        _: [u8; 32],
        _: [u8; 32],
    ) -> Result<(), DispatchRefused> {
        if self.admits {
            Ok(())
        } else {
            Err(DispatchRefused::new("not accepted yet"))
        }
    }
}

/// A sync pass that runs while the hook is awaited, and whose hook admits
/// the saved record (a host that admits a transition it then refuses),
/// claims it, so a refusal that follows can no longer retire it: the
/// spend may have left the wallet, and it settles as unconfirmed, keeping
/// its notes and its record.
#[tokio::test]
async fn should_keep_a_refused_spend_a_pass_re_broadcast_during_the_hook() {
    let wallet_id = [0x77; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x80; 32];
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let mut spend = ReservedSpend::at(&path, id, activity_id).await;
    let transition = SpendPath::Shared.transition();
    let hook = RedriveDuringHook {
        sdk: Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
        store: Arc::clone(&spend.store),
        id,
        admits: true,
    };
    let result: Result<(), SpendFailure> = save_spend_then_broadcast(
        &spend.store,
        None,
        Some(SpendDispatch::of_credit_spend(&hook)),
        id,
        &spend.entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &spend.notes,
        &mut spend.reservation,
        &transition,
        "transfer",
        None,
        None,
        || Ok(()),
        || async { panic!("the spend's own broadcast never runs") },
    )
    .await;
    let failure = result.expect_err("refused");
    let store = Arc::clone(&spend.store);
    let settled = SpendPath::Shared
        .settle(spend, wallet_id, id, failure)
        .await;
    assert!(SpendPath::Shared.reads_unconfirmed(&settled), "{settled:?}");
    let (spendable, status) = spendable_and_status(&store, id, &activity_id).await;
    let kept = store.read().await.pending_redrives(id).expect("records");
    assert_eq!(spendable, 0, "the notes stay reserved");
    assert_eq!(kept.len(), 1, "the record stays");
    assert_eq!(kept[0].attempts, 1, "the pass claimed its re-broadcast");
    assert_eq!(status, ShieldedActivityStatus::Pending);
}

/// A sync pass that runs while the hook is awaited asks it to admit the
/// saved record. Refused, the pass sends nothing, and the refusal that
/// follows retires the record and releases the notes.
#[tokio::test]
async fn should_retire_a_refused_spend_a_pass_found_during_the_hook() {
    let wallet_id = [0x7B; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x84; 32];
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let mut spend = ReservedSpend::at(&path, id, activity_id).await;
    let transition = SpendPath::Shared.transition();
    let hook = RedriveDuringHook {
        sdk: Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
        store: Arc::clone(&spend.store),
        id,
        admits: false,
    };
    let result: Result<(), SpendFailure> = save_spend_then_broadcast(
        &spend.store,
        None,
        Some(SpendDispatch::of_credit_spend(&hook)),
        id,
        &spend.entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &spend.notes,
        &mut spend.reservation,
        &transition,
        "transfer",
        None,
        None,
        || Ok(()),
        || async { panic!("the spend's own broadcast never runs") },
    )
    .await;
    let failure = result.expect_err("refused");
    let store = Arc::clone(&spend.store);
    let settled = SpendPath::Shared
        .settle(spend, wallet_id, id, failure)
        .await;
    assert!(
        matches!(settled, PlatformWalletError::ShieldedDispatchRefused { .. }),
        "{settled:?}"
    );
    let (spendable, status) = spendable_and_status(&store, id, &activity_id).await;
    assert_eq!(spendable, 1, "the notes are released");
    assert_eq!(status, ShieldedActivityStatus::Failed);
    assert!(
        store
            .read()
            .await
            .pending_redrives(id)
            .expect("records")
            .is_empty(),
        "the record is retired"
    );
}

/// A stop that lands while the hook is asked to admit a re-broadcast ends
/// the pass: an `admit` that never answers doesn't hold it, and one that
/// answers after the stop sends nothing.
#[tokio::test]
async fn should_send_nothing_once_a_pass_is_stopped_during_admit() {
    let id = SubwalletId::new([0x7C; 32], 0);
    let st_bytes = SpendPath::Shared
        .transition()
        .serialize_to_bytes()
        .expect("serializes");
    for answer in [None, Some(true), Some(false)] {
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        store
            .write()
            .await
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(SPEND_ANCHOR_HEIGHT),
                    ..fixtures::redrive(
                        [0x85; 32],
                        SPEND_ANCHOR,
                        vec![spend_note().nullifier],
                        st_bytes.clone(),
                    )
                },
            )
            .expect("saved");
        let cancel = CancellationToken::new();
        let hook = StopDuringAdmit {
            cancel: cancel.clone(),
            answer,
        };
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let recorded = [SPEND_ANCHOR].into_iter().collect();
        tokio::time::timeout(
            Duration::from_secs(30),
            redrive_pending_spends(
                &sdk,
                &store,
                Some(&hook),
                id,
                &recorded,
                SPEND_ANCHOR_HEIGHT,
                &|| true,
                &cancel,
            ),
        )
        .await
        .expect("the pass ends");
        let records = store.read().await.pending_redrives(id).expect("records");
        assert_eq!(records.len(), 1, "answer={answer:?}: the record stays");
        assert_eq!(records[0].attempts, 0, "answer={answer:?}: nothing sent");
    }
}

/// A refusal whose record cannot be retired (the store's write fails)
/// settles as unconfirmed and keeps the notes and the record: nothing
/// is freed under a transition the wallet still holds. A sync pass sends
/// it only once the hook admits it.
#[tokio::test]
async fn should_keep_a_refused_spend_whose_record_cannot_be_retired() {
    let wallet_id = [0x78; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let activity_id = [0x81; 32];
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let mut spend = ReservedSpend::at(&path, id, activity_id).await;
    let transition = SpendPath::Shared.transition();
    let hook = RecordingHook::new(&path, id, true);
    let result: Result<(), SpendFailure> = save_spend_then_broadcast(
        &spend.store,
        None,
        Some(SpendDispatch::of_credit_spend(&hook)),
        id,
        &spend.entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &spend.notes,
        &mut spend.reservation,
        &transition,
        "transfer",
        None,
        None,
        || Ok(()),
        || async { panic!("never broadcast") },
    )
    .await;
    let failure = result.expect_err("refused");
    rusqlite::Connection::open(&path)
        .expect("the store's file")
        .execute_batch(
            "CREATE TRIGGER reject_redrive_delete BEFORE DELETE ON \
             shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected'); END;",
        )
        .expect("the trigger");
    let store = Arc::clone(&spend.store);
    let settled = SpendPath::Shared
        .settle(spend, wallet_id, id, failure)
        .await;
    assert!(SpendPath::Shared.reads_unconfirmed(&settled), "{settled:?}");
    let (spendable, _) = spendable_and_status(&store, id, &activity_id).await;
    assert_eq!(spendable, 0, "the notes stay reserved");
    assert_eq!(
        redrive_once_with(&store, &SilentHook, id, SPEND_ANCHOR_HEIGHT).await,
        0,
        "a pass whose hook doesn't admit it never sends it"
    );
    let (spendable, _) = spendable_and_status(&store, id, &activity_id).await;
    assert_eq!(spendable, 0, "the notes stay reserved");
    assert_eq!(
        redrive_once_with(
            &store,
            &RecordingHook::new(&path, id, false),
            id,
            SPEND_ANCHOR_HEIGHT
        )
        .await,
        1,
        "a pass whose hook admits it re-sends it"
    );
}

/// A send dropped while its hook is awaited (cancelled, timed out, shut
/// down) leaves its record saved and its notes reserved: nothing frees a
/// note under a transition that may still be sent. A sync pass sends it
/// only once the hook admits it.
#[tokio::test]
async fn should_keep_the_notes_and_record_of_a_send_dropped_mid_hook() {
    let id = SubwalletId::new([0x79; 32], 0);
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let ReservedSpend {
        store,
        notes,
        mut reservation,
        entry,
    } = ReservedSpend::at(&path, id, [0x82; 32]).await;
    let transition = SpendPath::Shared.transition();
    let mut send = Box::pin(save_spend_then_broadcast::<_, _, _, _, ()>(
        &store,
        None,
        Some(SpendDispatch::of_credit_spend(&SilentHook)),
        id,
        &entry,
        SPEND_ANCHOR,
        SPEND_ANCHOR_HEIGHT,
        &notes,
        &mut reservation,
        &transition,
        "transfer",
        None,
        None,
        || Ok(()),
        || async { panic!("never broadcast") },
    ));
    assert!(send
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending());
    drop(send);
    drop(reservation);
    assert!(
        store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .is_empty(),
        "the notes stay reserved"
    );
    assert_eq!(
        FileBackedShieldedStore::open_file_view(&path, 100)
            .expect("a view of the file")
            .pending_redrives(id)
            .expect("records")
            .len(),
        1,
        "the record is on the file"
    );
    assert_eq!(
        redrive_once_with(&store, &SilentHook, id, SPEND_ANCHOR_HEIGHT).await,
        0,
        "a pass whose hook doesn't admit it never sends it"
    );
    assert!(
        store
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .is_empty(),
        "the notes stay reserved"
    );
    let admitting = RecordingHook::new(&path, id, false);
    assert_eq!(
        redrive_once_with(&store, &admitting, id, SPEND_ANCHOR_HEIGHT).await,
        1,
        "a pass whose hook admits it re-sends it"
    );
    let st_bytes = transition.serialize_to_bytes().expect("serializes");
    assert_eq!(
        *admitting.admitted.lock().unwrap(),
        [(
            id.wallet_id,
            id.account_index,
            [0x82; 32],
            hash_single(&st_bytes)
        )],
        "the same bytes the send saved"
    );
}

/// Run one sync pass's redrive of `id` over `store` with `hook`, the
/// tests' spend anchor still recorded at `proven_height`, and return the
/// attempt count of its one saved record.
async fn redrive_once_with<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    hook: &dyn ShieldedDispatch,
    id: SubwalletId,
    proven_height: u64,
) -> u32 {
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    let recorded = [SPEND_ANCHOR].into_iter().collect();
    let attempts_before = store.read().await.pending_redrives(id).expect("records")[0].attempts;
    redrive_pending_spends(
        &Arc::new(sdk.clone()),
        store,
        Some(hook),
        id,
        &recorded,
        proven_height,
        &|| true,
        &CancellationToken::new(),
    )
    .await;
    let records = store.read().await.pending_redrives(id).expect("records");
    assert_eq!(records.len(), 1, "the record stays");
    let request = BroadcastStateTransitionRequest {
        state_transition: records[0].st_bytes.clone(),
        witness: vec![],
    };
    assert_eq!(
        sdk.mock().request_count(&request).await > 0,
        records[0].attempts > attempts_before,
        "the spend is sent exactly when an attempt is claimed"
    );
    records[0].attempts
}

/// A sync pass asks the host's hook to admit each re-broadcast, by the
/// transition's SHA-256, before it claims an attempt. Refused, the record
/// is kept with its attempt count unchanged and nothing is sent; admitted,
/// the pass goes on as without a hook.
#[tokio::test]
async fn should_re_broadcast_a_saved_spend_only_once_the_hook_admits_it() {
    let id = SubwalletId::new([0x76; 32], 3);
    let st_bytes = SpendPath::Shared
        .transition()
        .serialize_to_bytes()
        .expect("serializes");
    for refuse in [true, false] {
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        store
            .write()
            .await
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(SPEND_ANCHOR_HEIGHT),
                    ..fixtures::redrive(
                        [0x7F; 32],
                        SPEND_ANCHOR,
                        vec![spend_note().nullifier],
                        st_bytes.clone(),
                    )
                },
            )
            .expect("saved");
        let hook = RecordingHook::new(Path::new("unused"), id, refuse);
        let attempts = redrive_once_with(&store, &hook, id, SPEND_ANCHOR_HEIGHT).await;
        assert_eq!(
            *hook.admitted.lock().unwrap(),
            [(
                id.wallet_id,
                id.account_index,
                [0x7F; 32],
                hash_single(&st_bytes)
            )],
            "refuse={refuse}: asked once, about the record, by the transition's hash"
        );
        assert_eq!(
            attempts,
            if refuse { 0 } else { 1 },
            "refuse={refuse}: an attempt is claimed only once admitted"
        );
    }
}

/// A spend whose first re-broadcasts are used up is put to the hook only
/// once the chain has moved on far enough for another one. A refusal does
/// not use that one up: the next pass asks again.
#[tokio::test]
async fn should_ask_the_hook_about_a_paced_spend_only_when_a_re_broadcast_is_due() {
    use crate::wallet::shielded::rebroadcast_pace::{MAX_REBROADCASTS, REBROADCAST_REFILL_BLOCKS};

    let id = SubwalletId::new([0x76; 32], 3);
    let st_bytes = SpendPath::Shared
        .transition()
        .serialize_to_bytes()
        .expect("serializes");
    let used_up = u32::try_from(MAX_REBROADCASTS).expect("fits");
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    store
        .write()
        .await
        .arm_redrive(
            id,
            PendingRedrive {
                anchor_height: Some(SPEND_ANCHOR_HEIGHT),
                attempts: used_up,
                ..fixtures::redrive(
                    [0x7F; 32],
                    SPEND_ANCHOR,
                    vec![spend_note().nullifier],
                    st_bytes,
                )
            },
        )
        .expect("saved");
    let due = SPEND_ANCHOR_HEIGHT + REBROADCAST_REFILL_BLOCKS;
    for (height, refuse, asked, attempts) in [
        (due - 1, false, 0, used_up),
        (due, true, 1, used_up),
        (due, false, 1, used_up + 1),
        (due, false, 0, used_up + 1),
    ] {
        let hook = RecordingHook::new(Path::new("unused"), id, refuse);
        assert_eq!(
            redrive_once_with(&store, &hook, id, height).await,
            attempts,
            "height={height} refuse={refuse}"
        );
        assert_eq!(
            hook.admitted.lock().unwrap().len(),
            asked,
            "height={height} refuse={refuse}"
        );
    }
}

/// A private document payment whose hook refuses it is not broadcast:
/// its record and journal record are retired, its notes released, and
/// the payment reads as never delivered.
#[tokio::test]
async fn should_send_no_private_payment_a_dispatch_hook_refuses() {
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let wallet_id = [0x69; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let store = Arc::new(RwLock::new(
        FileBackedShieldedStore::open_path(&path, 100).expect("the store"),
    ));
    store
        .write()
        .await
        .save_note(id, &spend_note())
        .expect("a note");
    let (selected, _, _, reservation) =
        reserve_notes_covering(&store, id, 1, 2, ShieldedFeeKind::Base, sdk.version())
            .await
            .expect("reserved");
    let transition = PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        SystemDataContract::Dashpay.id(),
        "privateContactRequest".to_string(),
        vec![BinaryData::new(vec![9; 589])],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .expect("a type 29 transition");
    let entry = pending_entry([0x78; 32]);
    store
        .write()
        .await
        .save_activity(id, &entry)
        .expect("the pending row");
    let hook = RecordingHook::new(&path, id, true);
    let started = PaymentStarted::default();
    let broadcast = AtomicBool::new(false);
    let submitted = submit_private_document_payment(
        PrivateDocumentSubmission {
            store: &store,
            dispatch: Some(&hook),
            persister: None,
            wallet_id,
            id,
            pending_entry: Some(entry),
            selected_notes: &selected,
            reservation,
            spend_context: test_document_context(&transition),
            state_transition: transition,
            anchor: [7; 32],
            anchor_height: 0,
            private_contact: Some(PaidContactRequest::Private(PrivateContactPayment {
                sender: [0xB1; 32],
                recipient: [0xA1; 32],
                account_reference: 5,
            })),
            journaled: Some(&[[9; 32]]),
            payment_started: &started,
        },
        |_| {
            broadcast.store(true, Ordering::SeqCst);
            std::future::ready(Err(SpendFailure {
                error: PlatformWalletError::ShieldedBroadcastFailed("sent".to_string()),
                never_delivered: false,
            }))
        },
    )
    .await;
    assert!(
        matches!(
            submitted,
            Err(PlatformWalletError::ShieldedDispatchRefused { .. })
        ),
        "{submitted:?}"
    );
    assert!(!broadcast.load(Ordering::SeqCst), "not sent");
    let shown = hook.shown.lock().unwrap().clone();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].0.kind, ShieldedDispatchKind::PrivateDocumentCreate);
    assert!(shown[0].1, "the record is saved before the hook");
    assert!(!started.may_have_reached_network(), "never delivered");
    let store = store.read().await;
    assert_eq!(store.get_unspent_notes(id).expect("notes").len(), 1);
    assert!(store.pending_redrives(id).expect("records").is_empty());
    assert!(store
        .private_payment_journal(wallet_id)
        .expect("the journal")
        .is_empty());
}
