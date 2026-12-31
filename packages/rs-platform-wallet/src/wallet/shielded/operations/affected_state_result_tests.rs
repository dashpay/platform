//! An affected-state result that arrives after a spend was proved failed
//! (dashpay/platform#6160).

use super::*;
use crate::write_evidence::test_waits::full_wait;
use crate::{
    test_support::fixtures,
    wallet::shielded::{
        activity::ShieldedActivityEntry,
        store::InMemoryShieldedStore,
        sync::{sync_notes_from_stream, StoreEpoch},
    },
};
use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use dash_sdk::platform::transition::broadcast::StateBeforeBlockVerification;
use dpp::{
    shielded::SerializedAction,
    state_transition::private_document_create_from_shielded_pool_transition::{
        methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0,
        PrivateDocumentCreateFromShieldedPoolTransition,
    },
};
use drive_proof_verifier::types::ShieldedEncryptedNote;
use tokio_util::sync::CancellationToken;

type Store = Arc<RwLock<InMemoryShieldedStore>>;

const WALLET: WalletId = [0x68; 32];
const ROW: [u8; 32] = [0x77; 32];
const ANCHOR: [u8; 32] = [0x52; 32];
const TOP_UP: &str = "identity top up from shielded pool";

fn subwallet() -> (SubwalletId, AccountViewingKeys) {
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    (SubwalletId::new(WALLET, 0), views)
}

fn nullifier(n: u8) -> [u8; 32] {
    [n; 32]
}

fn cmx(n: u8) -> [u8; 32] {
    let mut cmx = [0u8; 32];
    cmx[0] = n;
    cmx
}

fn payment(inputs: &[[u8; 32]]) -> StateTransition {
    let actions = (1u8..)
        .zip(inputs)
        .map(|(n, nullifier)| SerializedAction {
            nullifier: *nullifier,
            rk: [2; 32],
            cmx: cmx(n),
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        })
        .collect();
    PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        Identifier::from([0x44; 32]),
        "note".to_string(),
        vec![BinaryData::new(vec![9; 64])],
        actions,
        0,
        ANCHOR,
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .unwrap()
}

fn pending_row(inputs: &[[u8; 32]]) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        fee: Some(10),
        note_cmxs: vec![[0x7C; 32]],
        spent_nullifiers: inputs.to_vec(),
        ..fixtures::outgoing(ROW, ShieldedActivityKind::ShieldedSpend, 0)
    }
}

async fn reserved_spend(
    store: &Store,
    id: SubwalletId,
    inputs: &[[u8; 32]],
) -> (Vec<ShieldedNote>, NoteReservation<InMemoryShieldedStore>) {
    let notes: Vec<ShieldedNote> = (100u64..)
        .zip(inputs)
        .map(|(position, nullifier)| ShieldedNote {
            position,
            cmx: [0x2A; 32],
            nullifier: *nullifier,
            block_height: 10,
            is_spent: false,
            value: 1_000,
            note_data: vec![0u8; 115],
        })
        .collect();
    let mut locked = store.write().await;
    for note in &notes {
        locked.save_note(id, note).unwrap();
    }
    locked.save_activity(id, &pending_row(inputs)).unwrap();
    let reservation = mark_notes_pending(&mut *locked, store, id, &notes).unwrap();
    (notes, reservation)
}

async fn scan_a_competing_spend(
    store: &Store,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    nullifier: [u8; 32],
) {
    let pool = ShieldedChunkBatch {
        start_index: 0,
        notes: vec![ShieldedEncryptedNote {
            cmx: cmx(9).to_vec(),
            nullifier: nullifier.to_vec(),
            cv_net: vec![],
            encrypted_note: vec![],
        }],
        decrypted: vec![],
        block_height: 1_000,
        is_partial: true,
        total_count: 1,
    };
    sync_notes_from_stream(
        store,
        &StoreEpoch::default().watch(),
        subwallets,
        None,
        &CancellationToken::new(),
        move |_, _| futures::stream::iter([Ok(pool)]),
    )
    .await
    .unwrap();
}

async fn row_status(store: &Store, id: SubwalletId) -> ShieldedActivityStatus {
    store
        .read()
        .await
        .get_activity_by_entry_id(id, &ROW)
        .unwrap()
        .unwrap()
        .status
}

async fn unspent(store: &Store, id: SubwalletId) -> Vec<[u8; 32]> {
    let mut nullifiers: Vec<[u8; 32]> = store
        .read()
        .await
        .get_unspent_notes(id)
        .unwrap()
        .into_iter()
        .map(|note| note.nullifier)
        .collect();
    nullifiers.sort_unstable();
    nullifiers
}

async fn all_spent(store: &Store, id: SubwalletId, inputs: &[[u8; 32]]) -> bool {
    let notes = store.read().await.get_all_notes(id).unwrap();
    inputs.iter().all(|nullifier| {
        notes
            .iter()
            .any(|note| note.nullifier == *nullifier && note.is_spent)
    })
}

fn snapshot(inputs: &[[u8; 32]]) -> (StateTransitionProofResult, ResponseMetadata) {
    (
        StateTransitionProofResult::VerifiedShieldedNullifiers(
            inputs
                .iter()
                .map(|nullifier| (nullifier.to_vec(), true))
                .collect(),
        ),
        ResponseMetadata::default(),
    )
}

/// [`snapshot`] as a wait hands it in: the proof shows the state the spend affected, and the
/// wait established nothing else.
fn waited_snapshot(inputs: &[[u8; 32]]) -> TypedWaitResult<StateTransitionProofResult> {
    let (value, metadata) = snapshot(inputs);
    TypedWaitResult {
        value,
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: None,
        metadata,
        receipt: None,
        state_before_block: StateBeforeBlockVerification::NotInResponse,
    }
}

#[tokio::test]
async fn should_keep_a_payment_failed_when_its_result_arrives_after_the_scan_proved_it_failed() {
    let store: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let subwallets = [subwallet()];
    let id = subwallets[0].0;
    let inputs = [nullifier(0xA1), nullifier(0xA2)];
    let (selected, reservation) = reserved_spend(&store, id, &inputs).await;
    let started = PaymentStarted::default();

    let submitted = submit_private_document_payment(
        PrivateDocumentSubmission {
            store: &store,
            dispatch: None,
            persister: None,
            wallet_id: WALLET,
            id,
            pending_entry: Some(pending_row(&inputs)),
            selected_notes: &selected,
            reservation,
            spend_context: test_document_context(&payment(&inputs)),
            state_transition: payment(&inputs),
            anchor: ANCHOR,
            anchor_height: 5,
            private_contact: None,
            journaled: None,
            payment_started: &started,
        },
        |_| async {
            scan_a_competing_spend(&store, &subwallets, inputs[0]).await;
            assert_eq!(row_status(&store, id).await, ShieldedActivityStatus::Failed);
            assert_eq!(unspent(&store, id).await, vec![inputs[1]]);
            Ok(waited_snapshot(&inputs))
        },
    )
    .await;

    std::assert_matches!(
        submitted,
        Err(PlatformWalletError::ShieldedSpendNotExecuted { .. })
    );
    assert_eq!(row_status(&store, id).await, ShieldedActivityStatus::Failed);
    assert!(all_spent(&store, id, &inputs).await);
    assert!(store.read().await.pending_redrives(id).unwrap().is_empty());
}

/// The payment every DashPay write paid from the shielded pool shares hands back what its wait
/// established, whole: the guarantee, the balance, the metadata, the receipt and the state before
/// the block, without the proved result it was read from. A payment that dropped any of them
/// fails here.
#[tokio::test]
async fn should_hand_back_the_whole_wait_of_a_private_document_payment_that_settled() {
    let store: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = subwallet().0;
    let inputs = [nullifier(0xA1), nullifier(0xA2)];
    let (selected, reservation) = reserved_spend(&store, id, &inputs).await;
    let started = PaymentStarted::default();

    let settled = submit_private_document_payment(
        PrivateDocumentSubmission {
            store: &store,
            dispatch: None,
            persister: None,
            wallet_id: WALLET,
            id,
            pending_entry: Some(pending_row(&inputs)),
            selected_notes: &selected,
            reservation,
            spend_context: test_document_context(&payment(&inputs)),
            state_transition: payment(&inputs),
            anchor: ANCHOR,
            anchor_height: 5,
            private_contact: None,
            journaled: None,
            payment_started: &started,
        },
        |_| async { Ok(full_wait(snapshot(&inputs).0)) },
    )
    .await
    .expect("the payment settled");

    assert_eq!(settled, full_wait(()));
}

#[tokio::test]
async fn should_report_a_top_up_as_not_executed_when_its_row_already_reads_failed() {
    let store: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let (id, _) = subwallet();
    let inputs = [nullifier(0xA1), nullifier(0xA2)];
    let (selected, reservation) = reserved_spend(&store, id, &inputs).await;
    reservation.cancel().await;
    record_activity_status_by_id(
        &store,
        None,
        WALLET,
        id,
        &ROW,
        ShieldedActivityStatus::Failed,
    )
    .await;
    assert_eq!(unspent(&store, id).await, inputs.to_vec());

    let settled = settle_affected_state_spend(
        &store,
        None,
        WALLET,
        id,
        &Some(pending_row(&inputs)),
        &selected,
        None,
        TOP_UP,
    )
    .await;

    std::assert_matches!(
            settled,
            Err(PlatformWalletError::ShieldedSpendNotExecuted { operation }) if operation == TOP_UP);
    assert_eq!(row_status(&store, id).await, ShieldedActivityStatus::Failed);
    assert!(all_spent(&store, id, &inputs).await);
}

#[tokio::test]
async fn should_confirm_a_top_up_at_once_when_nothing_proved_it_failed() {
    let store: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let (id, _) = subwallet();
    let inputs = [nullifier(0xA1), nullifier(0xA2)];
    let (selected, mut reservation) = reserved_spend(&store, id, &inputs).await;
    reservation.hand_over();

    settle_affected_state_spend(
        &store,
        None,
        WALLET,
        id,
        &Some(pending_row(&inputs)),
        &selected,
        None,
        TOP_UP,
    )
    .await
    .unwrap();

    assert_eq!(
        row_status(&store, id).await,
        ShieldedActivityStatus::Confirmed
    );
    assert!(all_spent(&store, id, &inputs).await);
}
