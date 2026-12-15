use super::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use dashcore::blockdata::transaction::Transaction;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::TxIn;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::managed_account::transaction_record::TransactionDirection;
use key_wallet::transaction_checking::{TransactionContext, TransactionType};

use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::platform_wallet::WalletId;

/// CoinJoin-family regression for [`funding_tx_record`]: a record filed
/// only under `coinjoin_accounts` (how key-wallet records a tx spending
/// CoinJoin inputs, e.g. a whole-balance drain asset lock) must be
/// visible — the pre-fix BIP44-only lookups missed it and burned the
/// full proof-wait timeout under `NoPlatformPersistence`.
#[test]
fn funding_tx_record_finds_coinjoin_only_record() {
    use key_wallet::test_utils::TestWalletContext;

    let mut ctx = TestWalletContext::new_random();
    let record = coinjoin_record_with_txid(0x77);
    let txid = record.txid;
    ctx.managed_wallet
        .first_coinjoin_managed_account_mut()
        .expect("default wallet has CoinJoin account 0")
        .transactions_mut()
        .insert(txid, record);

    let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
        .expect("CoinJoin-family record must be found by the shared lookup");
    assert_eq!(found.txid, txid);

    // Unknown txid and unknown account index are clean misses.
    assert!(funding_tx_record(&ctx.managed_wallet.accounts, 0, &Txid::from([0x01; 32])).is_none());
    assert!(funding_tx_record(&ctx.managed_wallet.accounts, 9, &txid).is_none());
}

/// The historical BIP44 path through [`funding_tx_record`] still resolves.
#[test]
fn funding_tx_record_finds_bip44_record() {
    use key_wallet::test_utils::TestWalletContext;

    let mut ctx = TestWalletContext::new_random();
    let record = record_with_txid(0x42);
    let txid = record.txid;
    ctx.managed_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("default wallet has BIP44 account 0")
        .transactions_mut()
        .insert(txid, record);

    let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
        .expect("BIP44-family record must be found by the shared lookup");
    assert_eq!(found.txid, txid);
}

/// A spend with no change can leave the InstantSend lock only on the
/// account its credit output pays; the funding record must still carry it.
#[test]
fn should_take_the_instant_send_lock_from_any_account_holding_the_txid() {
    use key_wallet::test_utils::TestWalletContext;

    let mut ctx = TestWalletContext::new_random();
    let record = record_with_txid(0x43);
    let txid = record.txid;
    let mut locked = record.clone();
    locked.update_context(TransactionContext::InstantSend(InstantLock::default()));
    ctx.managed_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("default wallet has BIP44 account 0")
        .transactions_mut()
        .insert(txid, record);
    ctx.managed_wallet
        .accounts
        .asset_lock_shielded_address_topup
        .as_mut()
        .expect("default wallet has the shielded top-up account")
        .transactions_mut()
        .insert(txid, locked);

    let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
        .expect("BIP44-family record must be found by the shared lookup");
    assert!(
        matches!(found.context, TransactionContext::InstantSend(_)),
        "got {:?}",
        found.context
    );
}

/// BIP32-family regression for [`funding_tx_record`]: a POOLED asset
/// lock (`ASSET_LOCK_FUNDING_SOURCES`) may take nothing from BIP44 and
/// be funded entirely out of the BIP32 account, filing the record only
/// under `standard_bip32_accounts` — the lookup must still see it.
#[test]
fn funding_tx_record_finds_bip32_only_record() {
    use key_wallet::test_utils::TestWalletContext;

    let mut ctx = TestWalletContext::new_random();
    let record = bip32_record_with_txid(0x55);
    let txid = record.txid;
    ctx.managed_wallet
        .first_bip32_managed_account_mut()
        .expect("default wallet has BIP32 account 0")
        .transactions_mut()
        .insert(txid, record);

    let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
        .expect("BIP32-family record must be found by the shared lookup");
    assert_eq!(found.txid, txid);

    // Unknown txid and unknown account index are clean misses.
    assert!(funding_tx_record(&ctx.managed_wallet.accounts, 0, &Txid::from([0x02; 32])).is_none());
    assert!(funding_tx_record(&ctx.managed_wallet.accounts, 9, &txid).is_none());
}

/// DashPay-family regression for [`funding_tx_record`]: the receiving
/// accounts span their own indices, so the lookup searches them by txid
/// alone. A record filed only under a contact-receiving account whose
/// OWN index (7) differs from the tracked source `account_index` (0)
/// must still be found.
#[test]
fn funding_tx_record_finds_dashpay_receival_record_across_indices() {
    use key_wallet::account::account_collection::DashpayAccountKey;
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::{DerivationPath, ManagedAccountType, Network};

    let mut ctx = TestWalletContext::new_random();

    let user_identity_id = [0xAB; 32];
    let friend_identity_id = [0xCD; 32];
    let addresses = AddressPool::new(
        DerivationPath::master(),
        AddressPoolType::Absent,
        20,
        Network::Testnet,
        &KeySource::NoKeySource,
    )
    .expect("single DashPay address pool");
    let mut account = ManagedCoreFundsAccount::new(
        ManagedAccountType::DashpayReceivingFunds {
            index: ChildIndex::new_const(7),
            user_identity_id,
            friend_identity_id,
            addresses,
        },
        Network::Testnet,
    );

    let record = dashpay_record_with_txid(0x66, 7, user_identity_id, friend_identity_id);
    let txid = record.txid;
    account.transactions_mut().insert(txid, record);
    ctx.managed_wallet
        .accounts
        .dashpay_receival_accounts
        .insert(
            DashpayAccountKey {
                index: ChildIndex::new_const(7),
                user_identity_id,
                friend_identity_id,
            },
            account,
        );

    // The tracked source index (0) does not match the account's own
    // index (7), yet the record is found — DashPay receiving accounts
    // are searched by txid, not by the tracked source index.
    let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
        .expect("DashPay receival record must be found regardless of account_index");
    assert_eq!(found.txid, txid);

    // Even an account_index matching no account in any family still
    // resolves the DashPay record — the search is index-independent.
    let found_any_index = funding_tx_record(&ctx.managed_wallet.accounts, 9, &txid)
        .expect("DashPay lookup is index-independent");
    assert_eq!(found_any_index.txid, txid);

    // Unknown txid is still a clean miss.
    assert!(funding_tx_record(&ctx.managed_wallet.accounts, 0, &Txid::from([0x03; 32])).is_none());
}

/// [`record_with_txid`] sibling filed as a BIP32-account record.
fn bip32_record_with_txid(seed: u8) -> TransactionRecord {
    let tx = Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP32Account,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Incoming,
        Vec::new(),
        Vec::new(),
        0,
    )
}

/// [`record_with_txid`] sibling filed as a DashPay contact-receiving
/// account record.
fn dashpay_record_with_txid(
    seed: u8,
    index: u32,
    user_identity_id: [u8; 32],
    friend_identity_id: [u8; 32],
) -> TransactionRecord {
    let tx = Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    TransactionRecord::new(
        tx,
        AccountType::DashpayReceivingFunds {
            index: ChildIndex::new(index).expect("test index is a valid child index"),
            user_identity_id,
            friend_identity_id,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Incoming,
        Vec::new(),
        Vec::new(),
        0,
    )
}

/// [`record_with_txid`] sibling filed as a CoinJoin-account record.
fn coinjoin_record_with_txid(seed: u8) -> TransactionRecord {
    let tx = Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    TransactionRecord::new(
        tx,
        AccountType::CoinJoin {
            index: ChildIndex::ZERO,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Incoming,
        Vec::new(),
        Vec::new(),
        0,
    )
}

fn record_with_txid(seed: u8) -> TransactionRecord {
    // A unique txid per `seed` falls out of the (different) input
    // outpoint; the actual transaction body doesn't matter for the
    // helper-under-test's purposes.
    let tx = Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Incoming,
        Vec::new(),
        Vec::new(),
        0,
    )
}

/// Test persister that answers `get_core_tx_record` from a
/// configurable in-memory map. `store` records each changeset in
/// `stored`; `flush` is a no-op and `load` returns the default state.
pub(super) struct FakeRecordStore {
    records: Mutex<HashMap<Txid, TransactionRecord>>,
    /// Every changeset `store` received, in order.
    pub(super) stored: Mutex<Vec<PlatformWalletChangeSet>>,
}

impl FakeRecordStore {
    pub(super) fn with_records<I: IntoIterator<Item = TransactionRecord>>(records: I) -> Self {
        let map = records.into_iter().map(|r| (r.txid, r)).collect();
        Self {
            records: Mutex::new(map),
            stored: Mutex::new(Vec::new()),
        }
    }
}

impl PlatformWalletPersistence for FakeRecordStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Ok(self.records.lock().unwrap().get(txid).cloned())
    }
}

/// Persister with a permanent `get_core_tx_record` failure.
struct ErroringStore;

impl PlatformWalletPersistence for ErroringStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Err(PersistenceError::backend("simulated backend failure"))
    }
}

struct TransientErroringStore;

impl PlatformWalletPersistence for TransientErroringStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Err(PersistenceError::backend_with_kind(
            crate::changeset::PersistenceErrorKind::Transient,
            "simulated transient backend failure",
        ))
    }
}

fn wallet_persister(inner: Arc<dyn PlatformWalletPersistence>) -> WalletPersister {
    WalletPersister::new([0u8; 32], inner)
}

#[test]
fn record_or_persister_prefers_in_memory_when_present() {
    // The in-memory record wins; the persister's record is never
    // consulted (so even a record stored under a *different* txid
    // would be ignored — this verifies the helper short-circuits on
    // a hit).
    let in_memory = record_with_txid(0xAA);
    let in_memory_txid = in_memory.txid;
    let other = record_with_txid(0xBB);
    let persister = wallet_persister(Arc::new(FakeRecordStore::with_records([other])));

    let resolved = record_or_persister(Some(in_memory.clone()), &persister, &in_memory_txid)
        .expect("in-memory hit cannot fail");
    assert_eq!(resolved.map(|r| r.txid), Some(in_memory_txid));
}

#[test]
fn record_or_persister_falls_back_to_persister_on_miss() {
    // The in-memory map evicted (None); the persister still has it.
    // This is the chain-locked-eviction recovery path.
    let stored = record_with_txid(0xCC);
    let stored_txid = stored.txid;
    let persister = wallet_persister(Arc::new(FakeRecordStore::with_records([stored])));

    let resolved =
        record_or_persister(None, &persister, &stored_txid).expect("persister succeeded");
    assert_eq!(resolved.map(|r| r.txid), Some(stored_txid));
}

#[test]
fn record_or_persister_returns_none_when_neither_has_it() {
    // Both miss → Ok(None); callers handle this as "tx not found
    // locally" (proof flow returns its own AssetLockProofWait
    // error, poll loops continue waiting).
    let unknown_txid = Txid::from([0xDD; 32]);
    let persister = wallet_persister(Arc::new(FakeRecordStore::with_records([])));

    let resolved =
        record_or_persister(None, &persister, &unknown_txid).expect("persister succeeded");
    assert!(resolved.is_none());
}

#[test]
fn record_or_persister_default_persister_returns_none() {
    // The trait default impl on `NoPlatformPersistence` returns
    // `Ok(None)` — confirms backends that don't override the new
    // method gracefully no-op (the proof flow still works for
    // mempool/InBlock txs; only the chainlock-eviction recovery is
    // unavailable).
    let unknown_txid = Txid::from([0xEE; 32]);
    let persister = wallet_persister(Arc::new(NoPlatformPersistence));

    let resolved =
        record_or_persister(None, &persister, &unknown_txid).expect("persister succeeded");
    assert!(resolved.is_none());
}

#[test]
fn record_or_persister_propagates_backend_errors() {
    // Backend errors surface as `Err` so call sites can choose
    // their own policy; poll loops only downgrade transient errors.
    let unknown_txid = Txid::from([0xFF; 32]);
    let persister = wallet_persister(Arc::new(ErroringStore));

    let resolved = record_or_persister(None, &persister, &unknown_txid);
    assert!(resolved.is_err());
}

/// A poll loop degrades on a permanent read failure rather than aborting:
/// the live SPV stream can still end the wait.
#[test]
fn poll_read_degrades_to_a_miss_on_permanent_backend_errors() {
    let unknown_txid = Txid::from([0xFF; 32]);
    let persister = wallet_persister(Arc::new(ErroringStore));
    let mut state = PollReadState::default();

    let resolved = record_or_persister_for_poll(None, &persister, &unknown_txid, &mut state);
    assert!(
        resolved.is_none(),
        "a permanent read failure must read as a miss, not abort the wait"
    );
    assert!(
        state.permanent_reported,
        "the first permanent failure must be reported"
    );

    // Subsequent iterations of the SAME wait stay silent.
    let resolved = record_or_persister_for_poll(None, &persister, &unknown_txid, &mut state);
    assert!(resolved.is_none());
    assert!(state.permanent_reported);
}

/// The report fires ONCE per wait: a poll loop spins many times against the
/// same broken backend, and per-iteration reporting buries the log.
///
/// Counting is the point — an assertion that merely finds a report present
/// passes just as happily when every iteration emits one.
#[test]
fn poll_read_reports_a_permanent_failure_once_per_wait_not_once_per_iteration() {
    use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
    use tracing::Level;

    let unknown_txid = Txid::from([0xFF; 32]);
    let persister = wallet_persister(Arc::new(ErroringStore));
    let mut state = PollReadState::default();

    let recorder = RecordedEvents::default();
    let _guard = RecordingGuard::install(recorder.clone());

    // Three iterations of ONE wait, as a poll loop would.
    for _ in 0..3 {
        assert!(
            record_or_persister_for_poll(None, &persister, &unknown_txid, &mut state).is_none()
        );
    }

    let reports = recorder
        .entries()
        .into_iter()
        .filter(|(level, msg)| {
            *level == Level::ERROR && msg.contains("Core tx-record fallback read")
        })
        .count();
    assert_eq!(
        reports, 1,
        "three iterations of one wait must produce exactly one report, got {reports}"
    );
}

/// A transient failure must not consume the once-per-wait report.
#[test]
fn poll_read_treats_transient_backend_errors_as_a_silent_miss() {
    let unknown_txid = Txid::from([0xFF; 32]);
    let persister = wallet_persister(Arc::new(TransientErroringStore));
    let mut state = PollReadState::default();

    let resolved = record_or_persister_for_poll(None, &persister, &unknown_txid, &mut state);
    assert!(resolved.is_none());
    assert!(
        !state.permanent_reported,
        "a transient failure must not consume the permanent-failure report"
    );
}

/// The shared helper collapses transient failures, not permanent ones, and
/// only the collapsed ones are counted for the end-of-pass summary.
#[test]
fn transient_miss_read_helper_separates_transient_from_permanent() {
    use crate::wallet::persister::TransientMissTally;

    let unknown_txid = Txid::from([0xFF; 32]);
    let mut tally = TransientMissTally::default();

    let transient = wallet_persister(Arc::new(TransientErroringStore));
    assert!(transient
        .get_core_tx_record_or_transient_miss(&unknown_txid, &mut tally)
        .expect("a transient failure must read as a miss")
        .is_none());
    assert_eq!(tally.misses(), 1, "a collapsed failure must be counted");

    let permanent = wallet_persister(Arc::new(ErroringStore));
    assert!(
        permanent
            .get_core_tx_record_or_transient_miss(&unknown_txid, &mut tally)
            .is_err(),
        "a permanent failure must stay visible to the caller"
    );
    assert_eq!(
        tally.misses(),
        1,
        "a permanent failure is reported on its own, never counted as a miss"
    );
}
