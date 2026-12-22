//! A check that a host's row store keeps pending operations as the wallet
//! needs: what the store contract tests assert of every store, run through
//! the wallet's own store over the host's rows and reported as an error
//! instead of a panic, so a host can run it against its real storage.
//!
//! It records operations under two wallet ids no wallet has, and removes
//! them before and after.

use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::thread;

use dpp::address_funds::PlatformAddress;
use dpp::prelude::Identifier;
use dpp::util::hash::hash_single;

use super::kind::{AddressTopUp, OperationKind};
use super::record::{
    Attempt, DispatchState, Gate, IntentKey, LandedBy, NewOperation, OperationId, OperationState,
    PendingOperation,
};
use super::row::{HostOutboxStore, OperationRowStore};
use super::store::{InsertOutcome, OutboxStore, OutboxStoreError};
use crate::wallet::platform_wallet::WalletId;

const WALLET: WalletId = [0xC0; 32];
const OTHER_WALLET: WalletId = [0xC1; 32];
const CREATED_AT: u64 = 1_800_000_000;
const LANDED: OperationState = OperationState::Landed {
    height: 100,
    by: LandedBy::Hash,
};

/// The bytes of the attempt the check stores: every byte value, so a host
/// that mangles one is found.
const BYTES: &[u8] = &{
    let mut bytes = [0u8; 256];
    let mut at = 0;
    while at < 256 {
        bytes[at] = at as u8;
        at += 1;
    }
    bytes
};

type Checked = Result<(), String>;

/// Fail the case with what was expected, unless `$holds`.
macro_rules! expect {
    ($holds:expr, $($what:tt)+) => {
        if !$holds {
            return Err(format!($($what)+));
        }
    };
}

fn failed<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |error| format!("{what}: {error}")
}

fn gate(n: u8) -> Gate {
    Gate::PlatformAddress(PlatformAddress::P2pkh([n; 20]))
}

fn kind() -> OperationKind {
    OperationKind::IdentityTopUpFromAddresses(AddressTopUp {
        identity_id: Identifier::from([7; 32]),
        balance_before: 1_000,
        submitted: BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), 3)]),
    })
}

fn operation(wallet_id: WalletId, intent: &str, gates: &[Gate]) -> NewOperation {
    NewOperation {
        wallet_id,
        kind: kind(),
        intent_key: IntentKey::new(intent),
        gates: gates.to_vec(),
        created_at: CREATED_AT,
    }
}

fn attempt() -> Attempt {
    Attempt {
        bytes: BYTES.to_vec(),
        witness: None,
        hash: hash_single(BYTES),
        protocol_version: 12,
        dispatch: DispatchState::NotYet,
    }
}

fn inserted(store: &dyn OutboxStore, new: NewOperation) -> Result<OperationId, String> {
    match store.insert(new).map_err(failed("insert"))? {
        InsertOutcome::Inserted(id) => Ok(id),
        refused => Err(format!("a free operation was refused: {refused:?}")),
    }
}

fn dispatched(store: &dyn OutboxStore, wallet_id: WalletId) -> Result<OperationId, String> {
    let id = inserted(store, operation(wallet_id, "intent", &[gate(1)]))?;
    store
        .record_attempt(id, attempt())
        .map_err(failed("record an attempt"))?;
    store
        .claim_dispatch(id, CREATED_AT + 1)
        .map_err(failed("claim a dispatch"))?;
    Ok(id)
}

fn stored(store: &dyn OutboxStore, id: OperationId) -> Result<PendingOperation, String> {
    store
        .get(id)
        .map_err(failed("read an operation"))?
        .ok_or_else(|| format!("operation {id} is not stored"))
}

fn holder(
    store: &dyn OutboxStore,
    wallet_id: WalletId,
    gates: &[Gate],
) -> Result<Option<(Gate, OperationId)>, String> {
    store
        .gate_holder(wallet_id, gates)
        .map_err(failed("find a gate's holder"))
}

fn not_allowed(result: Result<(), OutboxStoreError>) -> bool {
    matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
}

fn not_found(result: Result<(), OutboxStoreError>) -> bool {
    matches!(result, Err(OutboxStoreError::NotFound(_)))
}

fn refuses_a_held_intent_key_and_a_held_gate(store: &Arc<dyn OutboxStore>) -> Checked {
    let store = &**store;
    let first = inserted(store, operation(WALLET, "top-up:1", &[gate(1), gate(2)]))?;

    let same_intent = store
        .insert(operation(WALLET, "top-up:1", &[gate(9)]))
        .map_err(failed("insert"))?;
    expect!(
        same_intent == InsertOutcome::IntentHeld { by: first },
        "the same intent key was answered {same_intent:?}"
    );
    expect!(
        holder(store, WALLET, &[gate(9)])?.is_none(),
        "a refused operation took a gate"
    );

    let same_gate = store
        .insert(operation(WALLET, "transfer", &[gate(3), gate(2)]))
        .map_err(failed("insert"))?;
    expect!(
        same_gate
            == InsertOutcome::GateHeld {
                gate: gate(2),
                by: first
            },
        "a held gate was answered {same_gate:?}"
    );
    expect!(
        holder(store, WALLET, &[gate(3), gate(1)])? == Some((gate(1), first)),
        "the first held gate of a list was not named"
    );

    // Another wallet's rows hold nothing of this one's.
    inserted(store, operation(OTHER_WALLET, "top-up:1", &[gate(1)])).map(|_| ())
}

fn lets_one_of_two_concurrent_inserts_win(store: &Arc<dyn OutboxStore>) -> Checked {
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let (store, barrier) = (Arc::clone(store), Arc::clone(&barrier));
            thread::spawn(move || {
                barrier.wait();
                store.insert(operation(WALLET, "top-up:1", &[gate(1)]))
            })
        })
        .collect();
    let mut won = 0;
    for thread in threads {
        let outcome = thread
            .join()
            .map_err(|_| "an insert panicked".to_string())?
            .map_err(failed("insert"))?;
        if matches!(outcome, InsertOutcome::Inserted(_)) {
            won += 1;
        }
    }
    expect!(won == 1, "{won} of two concurrent inserts were taken");
    let open = store
        .open_operations(WALLET)
        .map_err(failed("list open operations"))?;
    expect!(open.len() == 1, "{} operations are open", open.len());
    Ok(())
}

fn keeps_an_attempt_and_releases_what_a_closed_operation_held(
    store: &Arc<dyn OutboxStore>,
) -> Checked {
    let store = &**store;
    let id = dispatched(store, WALLET)?;
    store
        .note_delivery(id, DispatchState::Admitted)
        .map_err(failed("note a delivery"))?;
    store
        .note_rebroadcast(id, CREATED_AT + 9)
        .map_err(failed("note a rebroadcast"))?;

    let record = stored(store, id)?;
    let kept = Attempt {
        dispatch: DispatchState::Admitted,
        ..attempt()
    };
    expect!(
        record.attempts == vec![kept],
        "the attempt was not kept as it was stored"
    );
    expect!(
        record.state == OperationState::Dispatched
            && record.rebroadcasts == 1
            && record.last_attempt_at == Some(CREATED_AT + 9)
            && record.gates == vec![gate(1)]
            && record.kind == kind()
            && record.created_at == CREATED_AT,
        "a dispatched record did not read back: {record:?}"
    );

    store
        .set_outcome(id, LANDED)
        .map_err(failed("set an outcome"))?;
    // Known, and not yet in the wallet's state: still open.
    let held = store
        .insert(operation(WALLET, "intent", &[]))
        .map_err(failed("insert"))?;
    expect!(
        held == InsertOutcome::IntentHeld { by: id },
        "an operation with a known outcome that is not applied gave up its intent key"
    );
    store
        .mark_applied(id, CREATED_AT + 5)
        .map_err(failed("mark applied"))?;

    let closed = stored(store, id)?;
    expect!(
        closed.applied && closed.state == LANDED && closed.closed_at == Some(CREATED_AT + 5),
        "a closed record did not read back: {closed:?}"
    );
    expect!(
        holder(store, WALLET, &[gate(1)])?.is_none(),
        "a closed operation still holds its gate"
    );
    inserted(store, operation(WALLET, "intent", &[gate(1)])).map(|_| ())
}

fn withdraws_and_refuses_what_a_state_does_not_allow(store: &Arc<dyn OutboxStore>) -> Checked {
    let store = &**store;
    let withdrawn = inserted(store, operation(WALLET, "withdrawn", &[gate(4)]))?;
    store.withdraw(withdrawn).map_err(failed("withdraw"))?;
    expect!(
        store.get(withdrawn).map_err(failed("read"))?.is_none()
            && holder(store, WALLET, &[gate(4)])?.is_none(),
        "a withdrawn operation is still stored or still holds its gate"
    );
    expect!(
        not_found(store.withdraw(withdrawn)),
        "withdrawing what is gone was not answered as not found"
    );

    let recorded = inserted(store, operation(WALLET, "recorded", &[]))?;
    expect!(
        not_allowed(store.claim_dispatch(recorded, CREATED_AT))
            && not_allowed(store.set_outcome(recorded, LANDED))
            && not_allowed(store.mark_applied(recorded, CREATED_AT)),
        "a recorded operation with no attempt took a change it does not allow"
    );
    expect!(
        stored(store, recorded)?.state == OperationState::Recorded,
        "a refused change altered the record"
    );

    let id = dispatched(store, WALLET)?;
    expect!(
        not_allowed(store.record_attempt(id, attempt()))
            && not_allowed(store.mark_applied(id, CREATED_AT))
            && not_allowed(store.set_outcome(id, OperationState::Recorded)),
        "a dispatched operation took a change it does not allow"
    );
    store
        .set_outcome(id, LANDED)
        .map_err(failed("set an outcome"))?;
    store
        .set_outcome(id, LANDED)
        .map_err(failed("set the same outcome again"))?;
    expect!(
        not_allowed(store.set_outcome(
            id,
            OperationState::Unattributed {
                consumed_by_height: 7
            }
        )) && not_allowed(store.withdraw(id)),
        "a decided operation took another outcome or a withdrawal"
    );
    expect!(
        stored(store, id)?.state == LANDED,
        "a refused change altered the outcome"
    );
    Ok(())
}

fn purges_one_wallet_and_answers_not_found_after(store: &Arc<dyn OutboxStore>) -> Checked {
    let store = &**store;
    let recorded = inserted(store, operation(WALLET, "recorded", &[]))?;
    let id = dispatched(store, WALLET)?;
    let closed = inserted(store, operation(WALLET, "closed", &[gate(2)]))?;
    store
        .record_attempt(closed, attempt())
        .and_then(|()| store.claim_dispatch(closed, CREATED_AT))
        .and_then(|()| store.set_outcome(closed, LANDED))
        .and_then(|()| store.mark_applied(closed, CREATED_AT))
        .map_err(failed("close an operation"))?;
    let kept = dispatched(store, OTHER_WALLET)?;

    // Open and closed alike.
    let purged = store
        .purge_wallet(WALLET)
        .map_err(failed("purge a wallet"))?;
    expect!(purged == 3, "{purged} of the wallet's 3 rows were purged");

    expect!(
        not_found(store.record_attempt(recorded, attempt()))
            && not_found(store.claim_dispatch(recorded, CREATED_AT))
            && not_found(store.note_delivery(id, DispatchState::Admitted))
            && not_found(store.set_outcome(id, LANDED))
            && not_found(store.mark_applied(id, CREATED_AT))
            && not_found(store.note_rebroadcast(id, CREATED_AT))
            && not_found(store.withdraw(id)),
        "a write to a purged operation was not answered as not found"
    );
    expect!(
        store.get(closed).map_err(failed("read"))?.is_none()
            && holder(store, WALLET, &[gate(1)])?.is_none(),
        "a purged wallet still has a row or holds a gate"
    );
    expect!(
        holder(store, OTHER_WALLET, &[gate(1)])? == Some((gate(1), kept))
            && stored(store, kept)?.attempts.len() == 1,
        "purging one wallet touched another wallet's rows"
    );
    let again = store
        .purge_wallet(WALLET)
        .map_err(failed("purge a wallet again"))?;
    expect!(again == 0, "an empty wallet purged {again} rows");
    Ok(())
}

fn lists_open_and_closed_operations_oldest_first(store: &Arc<dyn OutboxStore>) -> Checked {
    let store = &**store;
    let closed = dispatched(store, WALLET)?;
    store
        .set_outcome(closed, LANDED)
        .and_then(|()| store.mark_applied(closed, CREATED_AT + 60))
        .map_err(failed("close an operation"))?;
    let later = inserted(
        store,
        NewOperation {
            created_at: CREATED_AT + 100,
            ..operation(WALLET, "later", &[gate(2)])
        },
    )?;
    let earlier = inserted(
        store,
        NewOperation {
            created_at: CREATED_AT + 50,
            ..operation(WALLET, "earlier", &[])
        },
    )?;
    inserted(store, operation(OTHER_WALLET, "theirs", &[]))?;

    let open: Vec<OperationId> = store
        .open_operations(WALLET)
        .map_err(failed("list open operations"))?
        .into_iter()
        .map(|operation| operation.id)
        .collect();
    expect!(
        open == vec![earlier, later],
        "the wallet's open operations were not listed oldest first"
    );
    let all = store.summaries(WALLET).map_err(failed("list operations"))?;
    expect!(
        all.iter().map(|summary| summary.id).collect::<Vec<_>>() == [closed, earlier, later],
        "the wallet's operations were not all listed, oldest first"
    );
    expect!(
        !all[0].open
            && all[0].applied
            && all[0].readable
            && all[0].state == Some(LANDED)
            && all[0].closed_at == Some(CREATED_AT + 60)
            && all[2].open
            && all[2].state == Some(OperationState::Recorded),
        "a listed operation did not read back: {all:?}"
    );
    Ok(())
}

fn abandons_only_a_dispatched_operation_of_the_wallet(store: &Arc<dyn OutboxStore>) -> Checked {
    let store = &**store;
    let recorded = inserted(store, operation(WALLET, "signing", &[gate(2)]))?;
    let others = inserted(store, operation(OTHER_WALLET, "theirs", &[gate(3)]))?;
    store
        .record_attempt(others, attempt())
        .and_then(|()| store.claim_dispatch(others, CREATED_AT + 1))
        .map_err(failed("dispatch an operation"))?;
    expect!(
        not_allowed(store.abandon(WALLET, recorded, CREATED_AT + 9)),
        "an operation that is being signed was given up on"
    );
    expect!(
        not_found(store.abandon(WALLET, others, CREATED_AT + 9)),
        "another wallet's operation was given up on"
    );

    let id = dispatched(store, WALLET)?;
    let at = CREATED_AT + 500;
    store.abandon(WALLET, id, at).map_err(failed("abandon"))?;

    let record = stored(store, id)?;
    expect!(
        record.state == OperationState::Abandoned
            && record.closed_at == Some(at)
            && !record.applied
            && record.attempts.len() == 1,
        "an abandoned record did not read back: {record:?}"
    );
    expect!(
        holder(store, WALLET, &[gate(1)])?.is_none(),
        "an abandoned operation still holds its gate"
    );
    expect!(
        not_allowed(store.abandon(WALLET, id, at + 1))
            && not_allowed(store.set_outcome(id, LANDED))
            && not_allowed(store.mark_applied(id, at + 1))
            && not_allowed(store.note_rebroadcast(id, at + 1)),
        "an abandoned operation took a further change"
    );
    expect!(
        stored(store, others)?.state == OperationState::Dispatched,
        "another wallet's operation was changed"
    );
    inserted(store, operation(WALLET, "intent", &[gate(1)])).map(|_| ())
}

type Case = (&'static str, fn(&Arc<dyn OutboxStore>) -> Checked);

const CASES: [Case; 7] = [
    (
        "refuses a held intent key and a held gate",
        refuses_a_held_intent_key_and_a_held_gate,
    ),
    (
        "lets one of two concurrent inserts win",
        lets_one_of_two_concurrent_inserts_win,
    ),
    (
        "keeps an attempt and releases what a closed operation held",
        keeps_an_attempt_and_releases_what_a_closed_operation_held,
    ),
    (
        "withdraws and refuses what a state does not allow",
        withdraws_and_refuses_what_a_state_does_not_allow,
    ),
    (
        "purges one wallet and answers not found after",
        purges_one_wallet_and_answers_not_found_after,
    ),
    (
        "lists open and closed operations oldest first",
        lists_open_and_closed_operations_oldest_first,
    ),
    (
        "abandons only a dispatched operation of the wallet",
        abandons_only_a_dispatched_operation_of_the_wallet,
    ),
];

/// Check that `rows` keeps pending operations as the wallet needs, naming
/// the first case that does not hold.
///
/// Meant for a host's tests, against the storage the host ships. It writes
/// and removes rows of two wallet ids no wallet has, so it must not run
/// while a wallet manager uses the same rows.
pub fn check_operation_row_store(rows: Arc<dyn OperationRowStore>) -> Result<(), String> {
    let clear = |rows: &Arc<dyn OperationRowStore>| -> Checked {
        for wallet_id in [WALLET, OTHER_WALLET] {
            rows.purge_wallet(wallet_id)
                .map_err(|error| format!("purge a wallet: {error}"))?;
        }
        Ok(())
    };
    for (name, case) in CASES {
        clear(&rows)?;
        // A store of its own per case, as a new manager would have.
        let store: Arc<dyn OutboxStore> = Arc::new(HostOutboxStore::new(Arc::clone(&rows)));
        let outcome = case(&store);
        clear(&rows)?;
        outcome.map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbox::row::MemoryRows;

    #[test]
    fn should_pass_a_row_store_that_behaves() {
        assert_eq!(
            check_operation_row_store(Arc::new(MemoryRows::default())),
            Ok(())
        );
    }

    /// Rows that take every insert: the lookup a host must make is missing.
    struct NoLookup(MemoryRows);

    impl OperationRowStore for NoLookup {
        fn insert(&self, row: &crate::OperationRow) -> Result<crate::RowInsert, String> {
            let free = crate::OperationRow {
                intent_key: format!("{}:{}", row.intent_key, hex::encode(row.id)),
                gate_keys: Vec::new(),
                ..row.clone()
            };
            self.0.insert(&free)
        }

        fn put(&self, row: &crate::OperationRow) -> Result<bool, String> {
            self.0.put(row)
        }

        fn delete(&self, id: [u8; 16]) -> Result<bool, String> {
            self.0.delete(id)
        }

        fn get(&self, id: [u8; 16]) -> Result<Option<Vec<u8>>, String> {
            self.0.get(id)
        }

        fn list(
            &self,
            wallet_id: Option<WalletId>,
            open_only: bool,
        ) -> Result<Vec<Vec<u8>>, String> {
            self.0.list(wallet_id, open_only)
        }

        fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, String> {
            self.0.purge_wallet(wallet_id)
        }
    }

    #[test]
    fn should_name_the_case_a_row_store_fails() {
        let failure = check_operation_row_store(Arc::new(NoLookup(MemoryRows::default())))
            .expect_err("a store without the lookup fails");

        assert!(
            failure.starts_with("refuses a held intent key and a held gate:"),
            "{failure}"
        );
    }

    #[test]
    fn should_report_a_host_failure_and_leave_nothing_behind() {
        let rows = Arc::new(MemoryRows::default());
        rows.fail_with(Some("the disk is full"));

        let failure = check_operation_row_store(Arc::clone(&rows) as Arc<dyn OperationRowStore>)
            .expect_err("the host fails");

        assert!(failure.contains("the disk is full"), "{failure}");
        rows.fail_with(None);
        assert_eq!(rows.list(None, false), Ok(Vec::new()));
    }
}
