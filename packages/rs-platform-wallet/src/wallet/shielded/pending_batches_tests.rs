use super::super::file_store::FileBackedShieldedStore;
use super::super::token_pool::TokenPoolConnection;
use super::super::NetworkShieldedCoordinator;
use crate::wallet::identity::network::{
    PendingBatch, PendingBatchAttempt, PendingBatchState, PendingBatchStore, ReservedNonces,
};
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::prelude::Identifier;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::token_mint_transition::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_shield_transition::TokenShieldTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::split_form::{StateTransitionForm, StateTransitionInForm};
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use rusqlite::Connection;
use std::sync::Arc;
use tokio::sync::RwLock;

const WALLET: [u8; 32] = [5; 32];
const OWNER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const OTHER: Identifier = Identifier::new([4; 32]);

fn batch(intent: u8, witness: bool) -> PendingBatch {
    let attempt = |n: u8, witness: bool| PendingBatchAttempt {
        id: [n; 32],
        transaction: vec![n; 3],
        witness: witness.then(|| vec![n; 5]),
    };
    PendingBatch {
        protocol_version: None,
        intent_id: [intent; 32],
        wallet_id: WALLET,
        identity_id: OWNER,
        attempts: vec![attempt(intent, witness), attempt(intent + 1, false)],
        first_contract: OTHER,
        nonces: vec![
            ReservedNonces {
                contract_id: OTHER,
                first: 7,
                last: 7,
            },
            ReservedNonces {
                contract_id: CONTRACT,
                first: 1,
                last: 3,
            },
        ],
        notes_spent_elsewhere: vec![[9; 32], [8; 32]],
        refused_on_arrival: false,
        state: PendingBatchState::Unresolved,
    }
}

fn open(path: &std::path::Path) -> RwLock<FileBackedShieldedStore> {
    RwLock::new(FileBackedShieldedStore::open_path(path, 100).unwrap())
}

#[tokio::test]
async fn should_keep_both_attempts_of_an_unresolved_batch_across_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let first = batch(1, true);
    let second = batch(20, false);
    {
        let store = open(&path);
        store.store_pending_batch(&second).await.unwrap();
        store.store_pending_batch(&first).await.unwrap();
        // Storing an intent again keeps its place in the order.
        let mut more = second.clone();
        more.record_note_spent_elsewhere([7; 32]);
        store.store_pending_batch(&more).await.unwrap();
        assert_eq!(
            store.pending_batches(WALLET, OWNER).await.unwrap(),
            vec![more, first.clone()]
        );
    }
    let store = open(&path);
    let kept = store.pending_batches(WALLET, OWNER).await.unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1], first);
    assert_eq!(kept[0].attempts[0].witness, None);
    assert!(store
        .pending_batches(WALLET, OTHER)
        .await
        .unwrap()
        .is_empty());

    // A resolved batch leaves nothing behind.
    let mut resolved = first.clone();
    resolved.record_first_nonce_consumed();
    store.store_pending_batch(&resolved).await.unwrap();
    assert_eq!(
        store.pending_batches(WALLET, OWNER).await.unwrap(),
        vec![kept[0].clone()]
    );
}

#[tokio::test]
async fn should_drop_a_wallets_pending_batches_with_the_wallet() {
    use super::super::store::ShieldedStore;
    let directory = tempfile::tempdir().unwrap();
    let store = open(&directory.path().join("shielded.sqlite"));
    store.store_pending_batch(&batch(1, true)).await.unwrap();
    store.write().await.purge_wallet(WALLET).unwrap();
    assert!(store
        .pending_batches(WALLET, OWNER)
        .await
        .unwrap()
        .is_empty());
}

fn shield_and_mint(shield_nonce: u64) -> StateTransitionInForm {
    let base = |nonce| {
        TokenBaseTransitionV0 {
            identity_contract_nonce: nonce,
            token_contract_position: 0,
            data_contract_id: CONTRACT,
            token_id: calculate_token_id(CONTRACT.as_bytes(), 0).into(),
            using_group_info: None,
        }
        .into()
    };
    let shield = TokenShieldTransitionV0 {
        base: base(shield_nonce),
        amount: 10,
        actions: vec![SerializedAction {
            nullifier: [1; 32],
            rk: [17; 32],
            cmx: [34; 32],
            encrypted_note: vec![51; 216],
            cv_net: [68; 32],
            spend_auth_sig: [0; 64],
        }],
        anchor: [9; 32],
        proof: vec![7; 8],
        binding_signature: [0; 64],
    };
    let mint = TokenMintTransitionV0 {
        base: base(1),
        issued_to_identity_id: Some(OTHER),
        amount: 1,
        public_note: None,
    };
    let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions: vec![
            BatchedTransition::Token(TokenTransition::Mint(mint.into())),
            BatchedTransition::Token(TokenTransition::Shield(shield.into())),
        ],
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    }));
    StateTransitionInForm::new(batch, StateTransitionForm::Legacy)
}

async fn deposit_rows(store: &RwLock<FileBackedShieldedStore>) -> Vec<(Vec<u8>, Vec<u8>, i64)> {
    store
        .read()
        .await
        .with_token_pool_conn(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT identity_id, cmx, nonce FROM shielded_token_pool_deposits \
                     WHERE wallet_id = ?1",
                )
                .unwrap();
            Ok(statement
                .query_map(rusqlite::params![WALLET.as_slice()], |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap())
        })
        .unwrap()
}

#[tokio::test]
async fn should_record_a_batch_pool_deposit_under_its_signed_nonce() {
    let directory = tempfile::tempdir().unwrap();
    let store = open(&directory.path().join("shielded.sqlite"));
    let transition = shield_and_mint(2);
    let signed = batch(1, false);
    store
        .store_signed_batch(&signed, &[&transition])
        .await
        .unwrap();
    // Keeping the same attempt again keeps what was recorded.
    store
        .store_signed_batch(&signed, &[&transition])
        .await
        .unwrap();
    assert_eq!(
        deposit_rows(&store).await,
        vec![(OWNER.to_vec(), vec![34; 32], 2)]
    );
    assert_eq!(
        store.pending_batches(WALLET, OWNER).await.unwrap(),
        vec![signed]
    );
}

#[tokio::test]
async fn should_keep_neither_a_batch_nor_its_deposits_when_one_cannot_be_written() {
    let directory = tempfile::tempdir().unwrap();
    let store = open(&directory.path().join("shielded.sqlite"));
    // A nonce SQLite cannot hold fails the deposit's write after the batch's rows were
    // written in the same transaction: nothing of the batch is left behind.
    let unwritable = shield_and_mint(u64::MAX);
    assert!(store
        .store_signed_batch(&batch(1, true), &[&unwritable])
        .await
        .is_err());
    assert!(store
        .pending_batches(WALLET, OWNER)
        .await
        .unwrap()
        .is_empty());
    assert!(deposit_rows(&store).await.is_empty());
}

#[tokio::test]
async fn should_read_every_unresolved_batch_of_every_wallet() {
    let directory = tempfile::tempdir().unwrap();
    let store = open(&directory.path().join("shielded.sqlite"));
    assert!(store.is_durable() && store.supports_pool_deposits());
    let mine = batch(1, true);
    let mut theirs = batch(20, false);
    theirs.wallet_id = [6; 32];
    theirs.identity_id = OTHER;
    let mut settled = batch(40, false);
    store.store_pending_batch(&mine).await.unwrap();
    store.store_pending_batch(&theirs).await.unwrap();
    store.store_pending_batch(&settled).await.unwrap();
    settled.record_first_nonce_consumed();
    store.store_pending_batch(&settled).await.unwrap();
    assert_eq!(
        store.unresolved_batches().await.unwrap(),
        vec![mine, theirs]
    );
}

#[tokio::test]
async fn should_hold_a_kept_batch_from_the_first_nonce_once_the_store_is_opened() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    // Kept before the restart: nonces 1 to 3 of CONTRACT.
    open(&path)
        .store_pending_batch(&batch(1, true))
        .await
        .unwrap();

    // A restart: a fresh SDK, and the shielded store opened again for the network. The
    // first identity-contract nonce handed out goes to a single transition.
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    sdk.mock()
        .expect_fetch(
            (OWNER, CONTRACT),
            Option::<IdentityContractNonceFetcher>::None,
        )
        .await
        .unwrap();
    let sdk = Arc::new(sdk);
    let _coordinator = NetworkShieldedCoordinator::new(
        Arc::clone(&sdk),
        sdk.network,
        path.clone(),
        FileBackedShieldedStore::open_path(&path, 100).unwrap(),
    );
    assert_eq!(
        sdk.get_identity_contract_nonce(OWNER, CONTRACT, true, None)
            .await
            .unwrap(),
        4
    );
}

#[tokio::test]
async fn should_not_keep_a_closed_store_open_for_its_batches() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    // A store read before it is closed: the SDK holds what it kept and never reads it again.
    let read = directory.path().join("read.sqlite");
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::clone(&sdk),
        sdk.network,
        read.clone(),
        FileBackedShieldedStore::open_path(&read, 100).unwrap(),
    );
    sdk.restore_persisted_batch_nonces().await.unwrap();
    drop(coordinator);
    let _reopened = FileBackedShieldedStore::open_path(&read, 100).unwrap();
    sdk.restore_persisted_batch_nonces().await.unwrap();

    // A store closed before it was read: the SDK still has it registered, yet the database
    // opens again. What it kept was never read, so the SDK hands out no identity-contract
    // nonce: any may belong to a batch it kept.
    drop(NetworkShieldedCoordinator::new(
        Arc::clone(&sdk),
        sdk.network,
        path.clone(),
        FileBackedShieldedStore::open_path(&path, 100).unwrap(),
    ));
    let _reopened = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(sdk.restore_persisted_batch_nonces().await.is_err());
}

#[test]
fn should_upgrade_unversioned_batch_rows_once_and_keep_them_readable() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE shielded_pending_batches (
            intent_id BLOB NOT NULL PRIMARY KEY,
            wallet_id BLOB NOT NULL,
            identity_id BLOB NOT NULL,
            first_contract BLOB NOT NULL,
            sequence INTEGER NOT NULL
        );
        INSERT INTO shielded_pending_batches VALUES (
            zeroblob(32), zeroblob(32), zeroblob(32), zeroblob(32), 0
        );",
    )
    .unwrap();
    super::create_tables(&conn).unwrap();
    super::create_tables(&conn).unwrap();
    let old = super::load_all(&conn).unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].protocol_version, None);
    // A row kept before it said how its sends ended: a node may hold the batch.
    assert!(!old[0].refused_on_arrival);
    let mut signed = batch(1, true);
    signed.protocol_version = Some(PlatformVersion::latest().protocol_version);
    signed.refused_on_arrival = true;
    super::store(&mut conn, &signed).unwrap();
    assert_eq!(
        super::load_all(&conn).unwrap(),
        vec![old[0].clone(), signed.clone()]
    );
    // Changed alone, and never inserted for a batch that is gone.
    assert!(super::set_refused_on_arrival(&conn, &signed.intent_id, false).unwrap());
    signed.refused_on_arrival = false;
    assert_eq!(super::load_all(&conn).unwrap()[1], signed);
    signed.record_first_nonce_consumed();
    super::store(&mut conn, &signed).unwrap();
    assert!(!super::set_refused_on_arrival(&conn, &signed.intent_id, true).unwrap());
    assert_eq!(super::load_all(&conn).unwrap(), old);
}

#[tokio::test]
async fn should_keep_the_batch_construction_version_on_replace_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let mut record = batch(1, true);
    record.protocol_version = Some(PlatformVersion::latest().protocol_version);
    {
        let store = open(&path);
        store.store_pending_batch(&record).await.unwrap();
        record.record_note_spent_elsewhere([7; 32]);
        store.store_pending_batch(&record).await.unwrap();
    }
    assert_eq!(
        open(&path).pending_batches(WALLET, OWNER).await.unwrap(),
        vec![record]
    );
}
