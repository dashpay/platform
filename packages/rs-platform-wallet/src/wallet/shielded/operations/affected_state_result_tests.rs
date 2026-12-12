//! Affected-state result arriving after a spend was already proved failed (#6160).

use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::spend_out::{submit_private_document_payment, PrivateDocumentSubmission};
use super::test_helpers::{dummy_action, pending_spend_entry, redrives, row_status};
use super::{
    mark_notes_pending, record_activity_status_by_id, settle_affected_state_spend, ActivityRef,
    NoteReservation,
};
use crate::error::PlatformWalletError as E;
use crate::wallet::identity::network::PaymentStarted;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::activity::{ShieldedActivityEntry, ShieldedActivityStatus as St};
use crate::wallet::shielded::keys::AccountViewingKeys;
use crate::wallet::shielded::store::{
    InMemoryShieldedStore, ShieldedNote, ShieldedStore, SubwalletId,
};
use crate::wallet::shielded::sync::{sync_notes_from_stream, StoreEpoch};
use crate::wallet::shielded::test_kit::{note, test_keys};

type Store = Arc<RwLock<InMemoryShieldedStore>>;

const WALLET: WalletId = [0x68; 32];
const ROW: [u8; 32] = [0x77; 32];
const ANCHOR: [u8; 32] = [0x52; 32];
const TOP_UP: &str = "identity top up from shielded pool";

fn cmx(n: u8) -> [u8; 32] {
    let mut c = [0u8; 32];
    c[0] = n;
    c
}

fn payment(inputs: &[[u8; 32]]) -> StateTransition {
    let actions = (1u8..)
        .zip(inputs)
        .map(|(n, nf)| {
            let mut a = dummy_action(*nf);
            a.cmx = cmx(n);
            a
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
    let mut e = pending_spend_entry(ROW);
    (e.fee, e.note_cmxs, e.spent_nullifiers) = (Some(10), vec![[0x7C; 32]], inputs.to_vec());
    e
}

async fn reserved_spend(
    store: &Store,
    id: SubwalletId,
    inputs: &[[u8; 32]],
) -> (Vec<ShieldedNote>, NoteReservation<InMemoryShieldedStore>) {
    let notes: Vec<ShieldedNote> = (100u64..)
        .zip(inputs)
        .map(|(pos, nf)| {
            let mut n = note(pos, 1_000, 0x2A);
            (n.cmx, n.nullifier, n.block_height) = ([0x2A; 32], *nf, 10);
            n
        })
        .collect();
    let mut g = store.write().await;
    for n in &notes {
        g.save_note(id, n).unwrap();
    }
    g.save_activity(id, &pending_row(inputs)).unwrap();
    let res = mark_notes_pending(&mut *g, store, id, &notes).unwrap();
    (notes, res)
}

async fn scan_competing(store: &Store, subs: &[(SubwalletId, AccountViewingKeys)], nf: [u8; 32]) {
    let pool = ShieldedChunkBatch {
        start_index: 0,
        notes: vec![ShieldedEncryptedNote {
            cmx: cmx(9).to_vec(),
            nullifier: nf.to_vec(),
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
        subs,
        None,
        &CancellationToken::new(),
        move |_, _| futures::stream::iter([Ok(pool)]),
    )
    .await
    .unwrap();
}

async fn unspent(store: &Store, id: SubwalletId) -> Vec<[u8; 32]> {
    let mut nfs: Vec<[u8; 32]> = store
        .read()
        .await
        .get_unspent_notes(id)
        .unwrap()
        .into_iter()
        .map(|n| n.nullifier)
        .collect();
    nfs.sort_unstable();
    nfs
}

async fn all_spent(store: &Store, id: SubwalletId, inputs: &[[u8; 32]]) -> bool {
    let notes = store.read().await.get_all_notes(id).unwrap();
    inputs
        .iter()
        .all(|nf| notes.iter().any(|n| n.nullifier == *nf && n.is_spent))
}

#[tokio::test]
async fn affected_state_results_respect_prior_failed_proof_and_confirm_otherwise() {
    let id = SubwalletId::new(WALLET, 0);
    let subs = [(id, test_keys(0x42, 0).viewing_keys())];
    let inputs = [[0xA1; 32], [0xA2; 32]];

    // 1. Private document result arriving after scan proved competing spend stays Failed.
    let s1: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let (sel, res) = reserved_spend(&s1, id, &inputs).await;
    let started = PaymentStarted::default();
    let sub = PrivateDocumentSubmission {
        target: ActivityRef::new(&s1, None, WALLET, id),
        pending_entry: Some(pending_row(&inputs)),
        selected_notes: &sel,
        reservation: res,
        state_transition: payment(&inputs),
        anchor: ANCHOR,
        anchor_height: 5,
        private_contact: None,
        journaled: None,
        payment_started: &started,
    };
    let out = submit_private_document_payment(sub, |_| async {
        scan_competing(&s1, &subs, inputs[0]).await;
        assert_eq!(
            (row_status(&s1, id, &ROW).await, unspent(&s1, id).await),
            (St::Failed, vec![inputs[1]])
        );
        let snap = StateTransitionProofResult::VerifiedShieldedNullifiers(
            inputs.iter().map(|nf| (nf.to_vec(), true)).collect(),
        );
        Ok((snap, ResponseMetadata::default()))
    })
    .await;
    assert!(matches!(out, Err(E::ShieldedSpendNotExecuted { .. })));
    assert_eq!(
        (
            row_status(&s1, id, &ROW).await,
            all_spent(&s1, id, &inputs).await,
            redrives(&s1, id).await.is_empty()
        ),
        (St::Failed, true, true)
    );

    // 2. Top-up whose row already reads Failed reports ShieldedSpendNotExecuted while marking spent.
    let s2: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let (sel, res) = reserved_spend(&s2, id, &inputs).await;
    res.cancel().await;
    record_activity_status_by_id(&s2, None, WALLET, id, &ROW, St::Failed).await;
    assert_eq!(unspent(&s2, id).await, inputs.to_vec());
    let r = settle_affected_state_spend(
        &s2,
        None,
        WALLET,
        id,
        &Some(pending_row(&inputs)),
        &sel,
        TOP_UP,
    )
    .await;
    assert!(matches!(r, Err(E::ShieldedSpendNotExecuted { operation }) if operation == TOP_UP));
    assert_eq!(
        (
            row_status(&s2, id, &ROW).await,
            all_spent(&s2, id, &inputs).await
        ),
        (St::Failed, true)
    );

    // 3. Top-up with nothing proving failure confirms immediately.
    let s3: Store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let (sel, mut res) = reserved_spend(&s3, id, &inputs).await;
    res.hand_over();
    settle_affected_state_spend(
        &s3,
        None,
        WALLET,
        id,
        &Some(pending_row(&inputs)),
        &sel,
        TOP_UP,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            row_status(&s3, id, &ROW).await,
            all_spent(&s3, id, &inputs).await
        ),
        (St::Confirmed, true)
    );
}
