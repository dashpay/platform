use super::machine::fixtures::*;
use super::machine::{
    Event, Failure, Machine, Watched, FIRST_BACKOFF, MAX_WATCHED_IDENTITIES, REPLAY_BLOCKS,
};
use super::*;
use crate::changeset::{
    ClientStartState, ClientWalletStartState, IdentityChangeSet, IdentityManagerStartState,
    IncomingCreditEntry, IncomingCreditGap, Merge, PersistenceErrorKind, PlatformWalletPersistence,
};
use crate::test_support::{
    mock_testnet, test_platform_wallet_manager_on, test_platform_wallet_manager_with, Gate,
    GatedPersister, NoopTestEventHandler, RecordingPersister, TEST_PLATFORM_WALLET_MNEMONIC,
};
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::{PlatformEventHandler, PlatformWalletManager};
use dash_sdk::dapi_grpc::tonic::Status;
use dash_sdk::dash_platform_queries::subscriptions::MAX_FILTERS;
use dash_sdk::dpp::identity::v0::IdentityV0;
use dash_sdk::dpp::identity::Identity;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::test_utils::TestWalletContext;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

#[test]
fn should_leave_identities_past_the_cap_out_of_the_subscription() {
    let all: Watched<Gen> = (0..=MAX_WATCHED_IDENTITIES as u32)
        .map(|n| {
            let mut bytes = [0u8; 32];
            bytes[..4].copy_from_slice(&n.to_be_bytes());
            (Identifier::from(bytes), BTreeSet::from([G1]))
        })
        .collect();
    let left_out = *all.keys().last().unwrap();
    let capped = capped(all);
    assert_eq!(capped.len(), MAX_WATCHED_IDENTITIES);
    assert!(!capped.contains_key(&left_out));
    let identities: Vec<Identifier> = capped.keys().copied().collect();
    assert_eq!(filters(&identities).len(), MAX_FILTERS);
}

#[test]
fn should_tell_a_start_behind_the_window_from_heights_no_node_has() {
    let refusal = |code| {
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
            Status::new(code, "start"),
        )))
    };
    assert_eq!(failure(&refusal(Code::OutOfRange)), Failure::BehindWindow);
    assert_eq!(
        failure(&refusal(Code::FailedPrecondition)),
        Failure::HeightsUnavailable
    );
    assert_eq!(
        failure(&dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
            refusal(Code::OutOfRange)
        ))),
        Failure::BehindWindow
    );
    for code in [Code::Unavailable, Code::NotFound, Code::Internal] {
        assert_eq!(failure(&refusal(code)), Failure::Other, "{code:?}");
    }
}

// ---- the driver against a fake ----

#[derive(Default)]
struct FakeSource {
    events: VecDeque<Result<SubscriptionEvent, Failure>>,
}

impl Source for FakeSource {
    async fn next(&mut self) -> Result<SubscriptionEvent, Failure> {
        match self.events.pop_front() {
            Some(event) => event,
            None => std::future::pending().await,
        }
    }
}

type Hook = Box<dyn Fn(&FakeIo)>;

/// A wallet as the manager holds it: its current generation, its identities, and how many
/// times each identity was removed from it.
#[derive(Default)]
struct FakeWallet {
    generation: u32,
    identities: Vec<u8>,
    removals: BTreeMap<u8, u64>,
}

/// Wallets as the manager holds them. A store reads the current generation and incarnations on
/// every call, as the real one does.
struct FakeIo {
    wallets: RefCell<BTreeMap<u8, FakeWallet>>,
    tip_next: u64,
    opens: RefCell<Vec<(Option<u64>, Vec<Identifier>)>>,
    open: Box<dyn Fn(Option<u64>) -> Result<FakeSource, Failure>>,
    /// Whether the store's backend makes a write durable, by attempt number.
    durable: Box<dyn Fn(u8, usize) -> bool>,
    attempts: RefCell<BTreeMap<u8, usize>>,
    /// Run inside a store, before the generation is read.
    during_store: RefCell<Option<Hook>>,
    stored: RefCell<Vec<(Gen, IncomingCreditChangeSet)>>,
    /// How many reads of the wallets go through before the next one waits for good, as on a
    /// wallet manager lock held for writing; `None`: every one.
    reads_left: std::cell::Cell<Option<usize>>,
    /// Opens never complete; each one dropped is counted.
    hang_opens: bool,
    opens_dropped: Rc<std::cell::Cell<usize>>,
}

struct CountDrop(Rc<std::cell::Cell<usize>>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

impl FakeIo {
    fn new(wallets: &[(u8, &[u8])]) -> Self {
        Self {
            wallets: RefCell::new(
                wallets
                    .iter()
                    .map(|(wallet, identities)| {
                        (
                            *wallet,
                            FakeWallet {
                                identities: identities.to_vec(),
                                ..Default::default()
                            },
                        )
                    })
                    .collect(),
            ),
            tip_next: 100_001,
            opens: RefCell::default(),
            open: Box::new(|_| Ok(FakeSource::default())),
            durable: Box::new(|_, _| true),
            attempts: RefCell::default(),
            during_store: RefCell::new(None),
            stored: RefCell::default(),
            reads_left: std::cell::Cell::new(None),
            hang_opens: false,
            opens_dropped: Rc::default(),
        }
    }

    /// Remove `identity` from `wallet`, as the manager does: counted, and nothing told.
    fn remove_identity(&self, wallet: u8, identity: u8) {
        let mut wallets = self.wallets.borrow_mut();
        let wallet = wallets.get_mut(&wallet).expect("a wallet");
        wallet.identities.retain(|held| *held != identity);
        *wallet.removals.entry(identity).or_default() += 1;
    }

    fn add_identity(&self, wallet: u8, identity: u8) {
        let mut wallets = self.wallets.borrow_mut();
        wallets
            .get_mut(&wallet)
            .expect("a wallet")
            .identities
            .push(identity);
    }

    fn opened_from(&self) -> Vec<Option<u64>> {
        self.opens.borrow().iter().map(|(from, _)| *from).collect()
    }
}

impl Io for FakeIo {
    type Generation = Gen;
    type Source = FakeSource;

    async fn watched(&self) -> (Watched<Gen>, Held<Gen>) {
        match self.reads_left.get() {
            Some(0) => std::future::pending::<()>().await,
            Some(left) => self.reads_left.set(Some(left - 1)),
            None => {}
        }
        let mut watched = Watched::new();
        let mut held = Held::new();
        for (byte, wallet) in self.wallets.borrow().iter() {
            let key = Gen(*byte, wallet.generation);
            let holds = held.entry(key).or_default();
            for identity in &wallet.identities {
                holds.insert(
                    id(*identity),
                    wallet.removals.get(identity).copied().unwrap_or_default(),
                );
                watched
                    .entry(id(*identity))
                    .or_insert_with(BTreeSet::new)
                    .insert(key);
            }
        }
        (watched, held)
    }

    async fn tip_next(&self) -> Option<u64> {
        Some(self.tip_next)
    }

    async fn open(
        &self,
        identities: &[Identifier],
        from: Option<u64>,
    ) -> Result<FakeSource, Failure> {
        self.opens.borrow_mut().push((from, identities.to_vec()));
        if self.hang_opens {
            let _in_flight = CountDrop(Rc::clone(&self.opens_dropped));
            std::future::pending::<()>().await;
        }
        (self.open)(from)
    }

    async fn store(
        &self,
        generation: &Gen,
        changeset: &IncomingCreditChangeSet,
        incarnations: &BTreeMap<Identifier, u64>,
        _epoch: u64,
    ) -> StoreAnswer {
        if let Some(hook) = self.during_store.borrow().as_ref() {
            hook(self);
        }
        let held: BTreeMap<Identifier, u64> = match self.wallets.borrow().get(&generation.0) {
            Some(wallet) if wallet.generation == generation.1 => wallet
                .identities
                .iter()
                .map(|byte| {
                    (
                        id(*byte),
                        wallet.removals.get(byte).copied().unwrap_or_default(),
                    )
                })
                .collect(),
            Some(_) | None => {
                return StoreAnswer {
                    durable: false,
                    absent: Vec::new(),
                    own: Vec::new(),
                }
            }
        };
        // As the real store: only what is for identities the generation still holds under
        // the incarnation the state was kept for, and the rest named.
        let absent: Vec<Identifier> = identities_in(changeset)
            .into_iter()
            .filter(|identity| held.get(identity) != incarnations.get(identity))
            .collect();
        let changeset = held_only(changeset, |identity| !absent.contains(identity));
        if changeset.is_empty() {
            return StoreAnswer {
                durable: true,
                absent,
                own: Vec::new(),
            };
        }
        let attempt = {
            let mut attempts = self.attempts.borrow_mut();
            let attempt = attempts.entry(generation.0).or_insert(0);
            *attempt += 1;
            *attempt
        };
        if !(self.durable)(generation.0, attempt) {
            return StoreAnswer {
                durable: false,
                absent,
                own: Vec::new(),
            };
        }
        self.stored.borrow_mut().push((*generation, changeset));
        StoreAnswer {
            durable: true,
            absent,
            own: Vec::new(),
        }
    }
}

fn switched_on() -> Switch {
    let switch = Switch::default();
    switch.set(true);
    switch
}

/// [`Io::store`] with recording on.
async fn store_on(
    watch: &IncomingCreditWatch,
    key: &WalletKey,
    changeset: &IncomingCreditChangeSet,
    incarnations: &BTreeMap<Identifier, u64>,
) -> StoreAnswer {
    watch.switch.set(true);
    Io::store(watch, key, changeset, incarnations, watch.switch.epoch()).await
}

/// Drive `io` with `host_heights` for `span` of paused time; `enabled` may be turned off by
/// the caller's `toggle` at its time.
async fn drive_for(io: &FakeIo, host_heights: HostHeights<Gen>, span: Duration) {
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host_heights);
    tokio::select! {
        _ = drive(io, &mut machine, &cancel, &switch) => {}
        _ = tokio::time::sleep(span) => cancel.cancel(),
    }
}

/// Every node lacking the heights at a start inside the window: retried with a growing wait,
/// and after three refusals over fifteen minutes the identity moves to the tip, with a gap.
#[tokio::test(start_paused = true)]
async fn should_move_a_start_no_node_serves_to_the_tip() {
    let mut io = FakeIo::new(&[(1, &[7])]);
    io.open = Box::new(|from| match from {
        Some(90_000) => Err(Failure::HeightsUnavailable),
        _ => Ok(FakeSource::default()),
    });
    drive_for(&io, host(&[(1, 7, 90_000)]), Duration::from_secs(1_800)).await;

    let opens = io.opened_from();
    let (last, before) = opens.split_last().expect("opened");
    assert_eq!(*last, Some(100_001), "{opens:?}");
    assert!(before.len() >= 3, "{opens:?}");
    assert!(before.iter().all(|from| *from == Some(90_000)), "{opens:?}");
    assert_eq!(
        io.stored.borrow()[0].1.gaps,
        vec![IncomingCreditGap {
            identity_id: id(7),
            from_height: Some(90_000),
            to_height: 100_001,
        }]
    );
}

/// An off and on the driver had no time to see in between still drops the subscription.
#[tokio::test(start_paused = true)]
async fn should_drop_the_subscription_at_an_off_and_on_at_once() {
    let io = FakeIo::new(&[(1, &[7])]);
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let toggle = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        switch.set(false);
        switch.set(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), toggle);
    assert_eq!(io.opened_from(), [Some(100), Some(100)]);
}

/// Turned off, the driver drops an open in flight.
#[tokio::test(start_paused = true)]
async fn should_drop_an_open_in_flight_when_turned_off() {
    let mut io = FakeIo::new(&[(1, &[7])]);
    io.hang_opens = true;
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let toggle = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(io.opens_dropped.get(), 0);
        switch.set(false);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(io.opens_dropped.get(), 1);
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), toggle);
    assert_eq!(io.opened_from(), [Some(100)]);
}

/// A second run over the same machine, as after a watch thread that died, resumes from what
/// is durable: no second placement and no second gap.
#[tokio::test(start_paused = true)]
async fn should_resume_from_the_durable_heights_in_a_second_run() {
    let io = FakeIo::new(&[(1, &[7])]);
    let switch = switched_on();
    let mut machine = Machine::new(host(&[]));
    for _ in 0..2 {
        let cancel = CancellationToken::new();
        tokio::select! {
            _ = drive(&io, &mut machine, &cancel, &switch) => {}
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
    }
    let window = 100_001 - REPLAY_BLOCKS;
    assert_eq!(io.opened_from(), [Some(window), Some(window)]);
    assert_eq!(io.stored.borrow().len(), 1);
}

/// A generation whose placement is not durable is left out and retried, even during a wait;
/// the other streams meanwhile, and the retry that goes through brings it back with one
/// restart.
#[tokio::test(start_paused = true)]
async fn should_stream_the_others_while_a_generation_waits_and_bring_it_back() {
    let mut io = FakeIo::new(&[(1, &[7]), (2, &[8])]);
    let window = 100_001 - REPLAY_BLOCKS;
    io.durable = Box::new(|wallet, attempt| wallet != 2 || attempt > 1);
    io.open = Box::new(move |_| {
        Ok(FakeSource {
            events: VecDeque::from([Ok(SubscriptionEvent::Checkpoint {
                block_height: window + 10,
            })]),
        })
    });
    drive_for(&io, host(&[]), Duration::from_secs(60)).await;

    let opens = io.opens.borrow();
    assert_eq!(opens[0], (Some(window), vec![id(7)]));
    assert_eq!(opens[1], (Some(window), vec![id(7), id(8)]));
    assert_eq!(opens.len(), 2, "one restart");
}

/// A store for a generation that is no longer the wallet's is refused; the new generation
/// starts from the host's heights.
#[tokio::test(start_paused = true)]
async fn should_refuse_a_store_for_a_replaced_generation_and_start_the_new_one_fresh() {
    let io = FakeIo::new(&[(1, &[7])]);
    let host_heights = host(&[(1, 7, 100)]);
    let for_hook = Arc::clone(&host_heights);
    *io.during_store.borrow_mut() = Some(Box::new(move |io: &FakeIo| {
        let mut wallets = io.wallets.borrow_mut();
        let generation = &mut wallets.get_mut(&1).unwrap().generation;
        if *generation == 0 {
            *generation = 1;
            for_hook
                .lock()
                .unwrap()
                .insert(Gen(1, 1), BTreeMap::from([(id(7), 120)]));
        }
    }));
    let mut io = io;
    io.open = Box::new(|from| {
        Ok(FakeSource {
            events: match from {
                Some(100) => {
                    VecDeque::from([Ok(SubscriptionEvent::Checkpoint { block_height: 150 })])
                }
                _ => VecDeque::new(),
            },
        })
    });
    drive_for(&io, host_heights, Duration::from_secs(60)).await;

    assert!(
        io.stored.borrow().is_empty(),
        "the old generation's raise is refused"
    );
    assert_eq!(io.opened_from(), [Some(100), Some(120)]);
}

/// Turned off, the watch drops what it holds; turned on, it starts over from the durable
/// heights.
#[tokio::test(start_paused = true)]
async fn should_start_over_when_turned_off_and_on() {
    let io = FakeIo::new(&[(1, &[7])]);
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let toggle = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        switch.set(false);
        tokio::time::sleep(Duration::from_secs(5)).await;
        switch.set(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), toggle);
    assert_eq!(io.opened_from(), [Some(100), Some(100)]);
}

/// Cancelling during a wait ends the driver at once.
#[tokio::test(start_paused = true)]
async fn should_stop_when_cancelled_during_a_wait() {
    let mut io = FakeIo::new(&[(1, &[7])]);
    io.open = Box::new(|_| Err(Failure::Other));
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let started = Instant::now();
    let stop = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), stop);
    assert!(
        started.elapsed() < FIRST_BACKOFF,
        "did not wait the backoff out"
    );
    assert_eq!(io.opened_from(), [Some(100)]);
}

/// A store a wait left undone is stored once the wait ends: a placement whose stores fail
/// across the end of a wait (the queue behind the wait dropped) still goes through, and the
/// identity is then streamed.
#[tokio::test(start_paused = true)]
async fn should_store_a_write_the_end_of_a_wait_left_undone() {
    let mut io = FakeIo::new(&[(1, &[7])]);
    io.durable = Box::new(|_, attempt| attempt > 2);
    drive_for(&io, host(&[]), Duration::from_secs(120)).await;

    let window = 100_001 - REPLAY_BLOCKS;
    assert_eq!(io.opened_from(), [Some(window)]);
    assert_eq!(io.stored.borrow()[0].1.resume_heights[&id(7)], window);
}

/// An identity removed before a store for it checks: nothing for it reaches the host, and the
/// subscription is opened again without it.
#[tokio::test(start_paused = true)]
async fn should_write_nothing_for_an_identity_removed_mid_store() {
    let mut io = FakeIo::new(&[(1, &[7, 8])]);
    io.open = Box::new(|from| {
        Ok(FakeSource {
            events: match from {
                Some(100) => {
                    VecDeque::from([Ok(SubscriptionEvent::Checkpoint { block_height: 150 })])
                }
                _ => VecDeque::new(),
            },
        })
    });
    *io.during_store.borrow_mut() = Some(Box::new(|io: &FakeIo| {
        if io.wallets.borrow()[&1].identities.contains(&8) {
            io.remove_identity(1, 8);
        }
    }));
    drive_for(
        &io,
        host(&[(1, 7, 100), (1, 8, 100)]),
        Duration::from_secs(60),
    )
    .await;

    let stored = io.stored.borrow();
    assert!(stored
        .iter()
        .all(|(_, changeset)| !changeset.resume_heights.contains_key(&id(8))));
    assert_eq!(stored[0].1.resume_heights[&id(7)], 151);
    let opens = io.opens.borrow();
    assert_eq!(
        opens.last().map(|(_, identities)| identities.clone()),
        Some(vec![id(7)])
    );
}

/// An identity removed and added again while the watch is off is new when it is on again:
/// the read finds it under a new incarnation, and it is placed at the window, not resumed
/// from its old height.
#[tokio::test(start_paused = true)]
async fn should_take_an_identity_removed_and_added_again_while_off_as_new() {
    let io = FakeIo::new(&[(1, &[7])]);
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let toggle = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        switch.set(false);
        tokio::time::sleep(Duration::from_secs(5)).await;
        io.remove_identity(1, 7);
        io.add_identity(1, 7);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(io.stored.borrow().is_empty(), "nothing stored while off");
        switch.set(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), toggle);
    let window = 100_001 - REPLAY_BLOCKS;
    assert_eq!(io.opened_from(), [Some(100), Some(window)]);
    assert_eq!(
        io.stored.borrow()[0].1.gaps,
        vec![IncomingCreditGap {
            identity_id: id(7),
            from_height: None,
            to_height: window,
        }]
    );
}

/// The same during a wait: the read at the end of the wait finds it under a new incarnation.
#[tokio::test(start_paused = true)]
async fn should_take_an_identity_removed_and_added_again_during_a_wait_as_new() {
    let mut io = FakeIo::new(&[(1, &[7])]);
    io.open = Box::new(|from| match from {
        Some(100) => Err(Failure::Other),
        _ => Ok(FakeSource::default()),
    });
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let churn = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        io.remove_identity(1, 7);
        io.add_identity(1, 7);
        tokio::time::sleep(Duration::from_secs(30)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), churn);
    let window = 100_001 - REPLAY_BLOCKS;
    assert_eq!(io.opened_from(), [Some(100), Some(window)]);
}

/// A store the machine asks for during a wait is done in it, not dropped with the wait: the
/// identity removed while its row waits for a retry leaves a placement as the first write,
/// whose store would otherwise land behind every wait after it and never run.
#[tokio::test(start_paused = true)]
async fn should_store_during_a_wait_the_placement_a_removal_left_first() {
    let mut io = FakeIo::new(&[(1, &[7, 8])]);
    io.open = Box::new(|from| {
        Ok(FakeSource {
            events: match from {
                Some(100) => VecDeque::from([
                    Ok(SubscriptionEvent::StateTransition(Box::new(event(
                        credit_transfer(id(1), id(8)),
                    )))),
                    Err(Failure::BehindWindow),
                ]),
                _ => VecDeque::new(),
            },
        })
    });
    // The row for 8 is not durable; everything after it is.
    io.durable = Box::new(|_, attempt| attempt > 1);
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100), (1, 8, 100)]));
    let churn = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        io.remove_identity(1, 8);
        tokio::time::sleep(Duration::from_secs(120)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), churn);

    let window = 100_001 - REPLAY_BLOCKS;
    assert_eq!(io.opened_from(), [Some(100), Some(window)]);
    let stored = io.stored.borrow();
    assert_eq!(stored.len(), 1, "only the placement, for 7: {stored:?}");
    assert_eq!(
        stored[0].1.resume_heights,
        BTreeMap::from([(id(7), window)])
    );
}

fn identity(byte: u8) -> Identity {
    Identity::V0(IdentityV0 {
        id: id(byte),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

async fn add_identity<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
    wallet_id: WalletId,
    byte: u8,
) {
    let adding = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
    info.identity_manager
        .add_identity(identity(byte), u32::from(byte), wallet_id, &adding)
        .expect("add identity");
}

/// A changeset with a resume height for each of `identities`.
fn raise(identities: &[u8]) -> IncomingCreditChangeSet {
    let mut changeset = IncomingCreditChangeSet::default();
    for byte in identities {
        changeset.raise_resume_height(id(*byte), 50);
    }
    changeset
}

/// What `persister` committed of incoming credits for `wallet_id`.
fn written(persister: &RecordingPersister, wallet_id: &WalletId) -> Vec<IncomingCreditChangeSet> {
    persister
        .committed(wallet_id)
        .into_iter()
        .filter_map(|changeset| changeset.incoming_credits)
        .collect()
}

/// The incarnations `held` gives each identity of `key`.
#[allow(clippy::mutable_key_type)]
fn incarnations_of(held: &Held<WalletKey>, key: &WalletKey) -> BTreeMap<Identifier, u64> {
    held.get(key).cloned().unwrap_or_default()
}

fn wallet_of<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
    wallet_id: &WalletId,
) -> Arc<PlatformWallet> {
    manager
        .wallets
        .load()
        .get(wallet_id)
        .cloned()
        .expect("wallet")
}

/// Removal by either path, then the identity added again: the real store writes nothing of the
/// state kept for its earlier incarnation, and names it absent; a read sees the new
/// incarnation. Nothing tells the watch of the removal.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_write_nothing_for_an_identity_removed_by_any_path_after_its_removal() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    add_identity(&manager, wallet_id, 8).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let wallet = wallet_of(&manager, &wallet_id);
    let key = WalletKey::of(&wallet);
    let (_, held) = Io::watched(&*watch).await;
    let first = incarnations_of(&held, &key);
    assert_eq!(first, BTreeMap::from([(id(7), 0), (id(8), 0)]));

    // Removed from the device: nothing for it is written, removed or added again.
    assert!(manager
        .remove_identity_from_device(&id(8))
        .await
        .expect("removed"));
    let answer = store_on(&watch, &key, &raise(&[7, 8]), &first).await;
    assert_eq!(
        answer,
        StoreAnswer {
            durable: true,
            absent: vec![id(8)],
            own: Vec::new(),
        }
    );
    add_identity(&manager, wallet_id, 8).await;
    let answer = store_on(&watch, &key, &raise(&[8]), &first).await;
    assert_eq!(answer.absent, vec![id(8)]);
    assert_eq!(
        written(&persister, &wallet_id)
            .iter()
            .map(|changeset| changeset.resume_heights.clone())
            .collect::<Vec<_>>(),
        vec![BTreeMap::from([(id(7), 50)])],
        "only 7's height"
    );
    let (_, held) = Io::watched(&*watch).await;
    let second = incarnations_of(&held, &key);
    assert_eq!(second.get(&id(8)), Some(&1), "a new incarnation");

    // Removed by a changeset applied to the wallet, and added again.
    let mut removal = PlatformWalletChangeSet::default();
    removal.identities = Some(IdentityChangeSet {
        removed: [id(8)].into(),
        ..Default::default()
    });
    wallet.apply(removal).await.expect("applied");
    let answer = store_on(&watch, &key, &raise(&[8]), &second).await;
    assert_eq!(answer.absent, vec![id(8)]);
    add_identity(&manager, wallet_id, 8).await;
    let before = written(&persister, &wallet_id).len();
    let answer = store_on(&watch, &key, &raise(&[8]), &second).await;
    assert_eq!(answer.absent, vec![id(8)]);
    assert_eq!(
        written(&persister, &wallet_id).len(),
        before,
        "nothing written"
    );
    let (_, held) = Io::watched(&*watch).await;
    assert_eq!(incarnations_of(&held, &key).get(&id(8)), Some(&2));
}

/// The host's part of a removal through `apply`, with recording off: the identity is added
/// again before the host deletes, and nothing is stored for it that the deletion could take.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_write_nothing_while_a_host_deletes_with_recording_off() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 8).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let wallet = wallet_of(&manager, &wallet_id);
    let key = WalletKey::of(&wallet);
    let (_, held) = Io::watched(&*watch).await;
    let first = incarnations_of(&held, &key);
    watch.switch.set(true);
    let before_off = watch.switch.epoch();

    watch.switch.set(false);
    let mut removal = PlatformWalletChangeSet::default();
    removal.identities = Some(IdentityChangeSet {
        removed: [id(8)].into(),
        ..Default::default()
    });
    wallet.apply(removal).await.expect("applied");
    add_identity(&manager, wallet_id, 8).await;
    let (_, held) = Io::watched(&*watch).await;
    let second = incarnations_of(&held, &key);
    assert_ne!(first, second, "read as new, so its old heights are dropped");
    for epoch in [before_off, watch.switch.epoch()] {
        let answer = Io::store(&*watch, &key, &raise(&[8]), &second, epoch).await;
        assert!(!answer.durable);
    }
    watch.switch.set(true);
    let answer = Io::store(&*watch, &key, &raise(&[8]), &second, before_off).await;
    assert!(!answer.durable);
    assert_eq!(written(&persister, &wallet_id), Vec::new());
}

/// An `apply` removal on a wallet that does not hold the identity counts there too: found
/// there later it is another incarnation, so no height the host kept for it is taken.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_count_an_applied_removal_in_a_wallet_that_does_not_hold_the_identity() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    let other = second_wallet(&manager).await;
    add_identity(&manager, wallet_id, 8).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let without = wallet_of(&manager, &other);
    let key = WalletKey::of(&without);

    let mut removal = PlatformWalletChangeSet::default();
    removal.identities = Some(IdentityChangeSet {
        removed: [id(8)].into(),
        ..Default::default()
    });
    without.apply(removal).await.expect("applied");
    add_identity(&manager, other, 8).await;

    let (_, held) = Io::watched(&*watch).await;
    assert_eq!(incarnations_of(&held, &key).get(&id(8)), Some(&1));
}

/// Removed before the watch's first read and added again: the read gives the new incarnation,
/// so the host's heights (the first incarnation's) are not taken for it.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_read_an_identity_removed_before_the_first_read_as_another_incarnation() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    add_identity(&manager, wallet_id, 8).await;
    let wallet = wallet_of(&manager, &wallet_id);
    let mut removal = PlatformWalletChangeSet::default();
    removal.identities = Some(IdentityChangeSet {
        removed: [id(8)].into(),
        ..Default::default()
    });
    wallet.apply(removal).await.expect("applied");
    add_identity(&manager, wallet_id, 8).await;
    let (_, held) = Io::watched(&*manager.incoming_credit_watch).await;
    assert_eq!(
        incarnations_of(&held, &WalletKey::of(&wallet)),
        BTreeMap::from([(id(8), 1)])
    );
}

/// The host's heights count only for the identities the wallet's persisted state holds.
#[test]
fn should_take_the_hosts_heights_only_for_identities_its_start_state_holds() {
    let heights = BTreeMap::from([(id(7), 10), (id(9), 10)]);
    let mut start = IdentityManagerStartState::default();
    start.wallet_identities.insert(
        [1; 32],
        BTreeMap::from([(0, ManagedIdentity::new(identity(7), 0))]),
    );
    assert_eq!(
        heights_at_start(heights.clone(), Some(&start)),
        BTreeMap::from([(id(7), 10)])
    );
    assert!(heights_at_start(heights, None).is_empty());
}

/// A store holds the wallet manager's read lock across its check and its write: a removal
/// waits for it, and its tombstone lands after the rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::mutable_key_type)]
async fn should_make_a_removal_wait_for_a_store_in_flight() {
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = persister.gate();
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    let (_, held) = Io::watched(&*watch).await;
    let incarnations = incarnations_of(&held, &key);

    gate.close();
    let storing = tokio::spawn({
        let watch = Arc::clone(&watch);
        let key = key.clone();
        async move { store_on(&watch, &key, &raise(&[7]), &incarnations).await }
    });
    let waiting = gate.clone();
    tokio::task::spawn_blocking(move || waiting.wait_for_held(1))
        .await
        .expect("the store is held");
    let waited = tokio::time::timeout(Duration::from_millis(200), manager.wallet_manager.write())
        .await
        .is_err();
    let removing = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.remove_identity_from_device(&id(7)).await }
    });
    // Opened before the assertion, so a failure does not leave the store held.
    gate.open();
    assert!(waited, "a removal waits for the store in flight");
    let answer = storing.await.expect("stored");
    assert_eq!(
        answer,
        StoreAnswer {
            durable: true,
            absent: Vec::new(),
            own: Vec::new(),
        }
    );
    assert!(removing.await.expect("removed").expect("removed"));
    let committed = persister.inner().committed(&wallet_id);
    let row = committed
        .iter()
        .position(|changeset| changeset.incoming_credits.is_some())
        .expect("the store's part");
    let tombstone = committed
        .iter()
        .position(|changeset| {
            changeset
                .identities
                .as_ref()
                .is_some_and(|identities| identities.removed.contains(&id(7)))
        })
        .expect("the removal");
    assert!(row < tombstone, "the tombstone follows the rows");
}

/// A refused store, whatever the kind of the refusal, is not taken as written, and nothing
/// of it lands later by itself: what is written again after a removal leaves the removed
/// identity out.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_take_a_refused_store_as_not_written_and_keep_nothing_of_it() {
    for kind in [
        PersistenceErrorKind::Transient,
        PersistenceErrorKind::Unsettled,
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let persister = Arc::new(RecordingPersister::new());
        let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
        add_identity(&manager, wallet_id, 7).await;
        add_identity(&manager, wallet_id, 8).await;
        let watch = Arc::clone(&manager.incoming_credit_watch);
        let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
        let (_, held) = Io::watched(&*watch).await;
        let incarnations = incarnations_of(&held, &key);

        persister.fail_next_store(kind);
        let answer = store_on(&watch, &key, &raise(&[7, 8]), &incarnations).await;
        assert!(!answer.durable, "{kind:?}");
        assert!(manager
            .remove_identity_from_device(&id(8))
            .await
            .expect("removed"));
        assert!(written(&persister, &wallet_id).is_empty(), "{kind:?}");

        let answer = store_on(&watch, &key, &raise(&[7, 8]), &incarnations).await;
        assert_eq!(
            answer,
            StoreAnswer {
                durable: true,
                absent: vec![id(8)],
                own: Vec::new(),
            },
            "{kind:?}"
        );
        assert_eq!(
            written(&persister, &wallet_id)
                .iter()
                .map(|changeset| changeset.resume_heights.clone())
                .collect::<Vec<_>>(),
            vec![BTreeMap::from([(id(7), 50)])],
            "{kind:?}"
        );
    }
}

/// A store for a wallet that was removed is refused: nothing is written.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_refuse_a_store_for_a_removed_wallet() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    let (_, held) = Io::watched(&*watch).await;
    let incarnations = incarnations_of(&held, &key);
    manager.remove_wallet(&wallet_id).await.expect("removed");
    let answer = store_on(&watch, &key, &raise(&[7]), &incarnations).await;
    assert_eq!(
        answer,
        StoreAnswer {
            durable: false,
            absent: Vec::new(),
            own: Vec::new(),
        }
    );
    assert!(written(&persister, &wallet_id).is_empty());
}

/// Only the identities a wallet owns are watched and written for: an observed one (as a DPNS
/// lookup adds) is neither.
#[tokio::test]
async fn should_watch_and_write_only_the_identities_the_wallet_owns() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    {
        let observing = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_out_of_wallet_identity(identity(9), &observing)
            .expect("observed identity");
    }
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let wallet = manager
        .wallets
        .load()
        .get(&wallet_id)
        .cloned()
        .expect("wallet");
    let key = WalletKey::of(&wallet);

    let (watched, held) = Io::watched(&*watch).await;
    assert_eq!(watched.keys().copied().collect::<Vec<_>>(), vec![id(7)]);
    assert_eq!(held[&key], BTreeMap::from([(id(7), 0)]));
    let incarnations = BTreeMap::from([(id(7), 0), (id(9), 0)]);
    let answer = store_on(&watch, &key, &raise(&[7, 9]), &incarnations).await;
    assert_eq!(answer.absent, vec![id(9)]);
    assert_eq!(
        written(&persister, &wallet_id)
            .last()
            .map(|changeset| changeset.resume_heights.clone()),
        Some(BTreeMap::from([(id(7), 50)]))
    );
}

/// A wallet registered again under its id seeds its generation from a read of the host's
/// heights taken once the id is free, not from the read before: the generation removed in
/// between may have stored newer ones.
#[tokio::test]
async fn should_seed_a_registration_again_from_the_heights_its_predecessor_left() {
    let loads = Arc::new(AtomicUsize::new(0));
    let wallet_id_slot: Arc<Mutex<Option<WalletId>>> = Arc::default();
    let persister = {
        let loads = Arc::clone(&loads);
        let wallet_id_slot = Arc::clone(&wallet_id_slot);
        Arc::new(RecordingPersister::new().loading(move || {
            let mut state = ClientStartState::default();
            if let Some(wallet_id) = *wallet_id_slot.lock().unwrap() {
                // The first read of the registration sees 10, any later one 20.
                let height = match loads.fetch_add(1, Ordering::SeqCst) {
                    0 => 10,
                    _ => 20,
                };
                state
                    .incoming_credit_resume_heights
                    .insert(wallet_id, BTreeMap::from([(id(7), height)]));
                // The wallet's persisted state, which holds 7: its heights count.
                let context = TestWalletContext::new_random();
                let mut identity_manager = IdentityManagerStartState::default();
                identity_manager.wallet_identities.insert(
                    wallet_id,
                    BTreeMap::from([(0, ManagedIdentity::new(identity(7), 0))]),
                );
                state.wallets.insert(
                    wallet_id,
                    ClientWalletStartState {
                        wallet: context.wallet,
                        wallet_info: context.managed_wallet,
                        identity_manager,
                        unused_asset_locks: BTreeMap::new(),
                        unconfirmed_outgoing_txs: Vec::new(),
                        dashpay_backfill: Default::default(),
                        funding_issuance_floors: Default::default(),
                    },
                );
            }
            state
        }))
    };
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    manager.remove_wallet(&wallet_id).await.expect("removed");
    *wallet_id_slot.lock().unwrap() = Some(wallet_id);

    let seed_bytes = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
        .expect("mnemonic")
        .to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("registered again");
    assert!(loads.load(Ordering::SeqCst) >= 2, "read again");
    let seeded = manager
        .incoming_credit_watch
        .host_heights
        .lock()
        .unwrap()
        .get(&WalletKey::of(&wallet))
        .cloned();
    assert_eq!(seeded, Some(BTreeMap::from([(id(7), 20)])));
}

/// The seed of a registration rolled back before its wallet was published goes with it.
#[test]
#[allow(clippy::mutable_key_type)]
fn should_drop_the_seed_of_a_registration_rolled_back() {
    let kept = Arc::new(WalletGeneration::new());
    let key = |generation: &Arc<WalletGeneration>| WalletKey {
        wallet_id: [1; 32],
        generation: Arc::clone(generation),
    };
    let mut host = BTreeMap::new();
    host.insert(key(&kept), BTreeMap::from([(id(7), 10)]));
    {
        let rolled_back = Arc::new(WalletGeneration::new());
        host.insert(key(&rolled_back), BTreeMap::from([(id(7), 20)]));
    }
    prune_dropped(&mut host);
    assert_eq!(host.len(), 1);
    assert!(host.contains_key(&key(&kept)));
}

/// A wallet registered again finds its identity only later: the identity then resumes from
/// the host's height, with no placement and no gap.
#[tokio::test(start_paused = true)]
async fn should_resume_an_identity_a_registered_wallet_finds_later_from_the_hosts_height() {
    let io = FakeIo::new(&[(1, &[])]);
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let discovery = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        io.add_identity(1, 7);
        tokio::time::sleep(Duration::from_secs(60)).await;
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), discovery);
    assert_eq!(io.opened_from(), [Some(100)]);
    assert!(io
        .stored
        .borrow()
        .iter()
        .all(|(_, changeset)| changeset.gaps.is_empty()));
}

/// Cancelled while a read of the wallets waits on the lock (the first start, and the recheck
/// while streaming), the driver returns.
#[tokio::test(start_paused = true)]
async fn should_stop_when_cancelled_while_a_read_of_the_wallets_waits() {
    for reads in [0, 1] {
        let io = FakeIo::new(&[(1, &[7])]);
        io.reads_left.set(Some(reads));
        let cancel = CancellationToken::new();
        let switch = switched_on();
        let mut machine = Machine::new(host(&[(1, 7, 100)]));
        let stop = async {
            tokio::time::sleep(RECHECK_INTERVAL * 3).await;
            cancel.cancel();
        };
        let stopped = tokio::time::timeout(RECHECK_INTERVAL * 10, async {
            tokio::join!(drive(&io, &mut machine, &cancel, &switch), stop)
        })
        .await;
        assert!(stopped.is_ok(), "reads before the wait: {reads}");
    }
}

/// The manager shuts down while its lock is held for writing and the watch waits to read the
/// wallets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_shut_down_while_the_wallet_manager_lock_is_held() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    add_identity(&manager, wallet_id, 7).await;
    let held = manager.wallet_manager.write().await;
    manager
        .incoming_credit_watch
        .set_record_incoming_credits(true)
        .expect("inside a runtime");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let report = tokio::time::timeout(Duration::from_secs(10), manager.shutdown())
        .await
        .expect("shut down while the lock is held");
    assert_eq!(
        report.per_worker.get(&WalletWorker::IncomingCreditWatch),
        Some(&dash_async::WorkerStatus::Ok)
    );
    drop(held);
}

/// A wallet's removal waits for a write of the watch: the write is done, and durable, before
/// the removal is, and none follows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::mutable_key_type)]
async fn should_make_a_wallet_removal_wait_for_the_watchs_write() {
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = persister.gate();
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    let (_, held) = Io::watched(&*watch).await;
    let incarnations = incarnations_of(&held, &key);

    gate.close();
    let storing = tokio::spawn({
        let watch = Arc::clone(&watch);
        let key = key.clone();
        let incarnations = incarnations.clone();
        async move { store_on(&watch, &key, &raise(&[7]), &incarnations).await }
    });
    let waiting = gate.clone();
    tokio::task::spawn_blocking(move || waiting.wait_for_held(1))
        .await
        .expect("the store is held");
    let removing = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.remove_wallet(&wallet_id).await.map(|_| ()) }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let waited = !removing.is_finished();
    gate.open();
    assert!(waited, "the removal waits for the write");
    removing.await.expect("joined").expect("removed");
    assert!(storing.await.expect("stored").durable);
    let answer = store_on(&watch, &key, &raise(&[7]), &incarnations).await;
    assert!(!answer.durable, "the wallet is gone");
    assert_eq!(
        written(persister.inner(), &wallet_id)
            .last()
            .map(|changeset| changeset.resume_heights.clone()),
        Some(BTreeMap::from([(id(7), 50)]))
    );
}

// ---- whose transfer it is ----

/// A changeset with one row: a transfer from identity `sender` to identity 7.
fn row_from(sender: u8) -> IncomingCreditChangeSet {
    let mut changeset = IncomingCreditChangeSet::default();
    changeset.record(IncomingCreditEntry {
        identity_id: id(7),
        state_transition_hash: [sender; 32],
        block_height: 40,
        block_time_ms: 1_700_000_000_000,
        sender: id(sender),
        amount: Some(25_000),
    });
    changeset
}

/// The senders of the rows `persister` committed for `wallet_id`.
fn senders_written(persister: &RecordingPersister, wallet_id: &WalletId) -> Vec<Identifier> {
    written(persister, wallet_id)
        .iter()
        .flat_map(|changeset| changeset.entries.iter().map(|entry| entry.sender))
        .collect()
}

/// A second wallet in `manager`.
async fn second_wallet<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
) -> WalletId {
    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[3; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("a second wallet")
        .wallet_id()
}

/// A transfer from an identity any wallet of the manager owns has no row. One from anyone else
/// has: an identity nobody holds, one only observed, one removed since.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_write_no_row_for_a_transfer_from_the_wallets_own_identities() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    let other = second_wallet(&manager).await;
    add_identity(&manager, wallet_id, 7).await;
    add_identity(&manager, wallet_id, 8).await;
    add_identity(&manager, wallet_id, 11).await;
    add_identity(&manager, other, 9).await;
    {
        let observing = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_out_of_wallet_identity(identity(10), &observing)
            .expect("observed identity");
    }
    assert!(manager
        .remove_identity_from_device(&id(11))
        .await
        .expect("removed"));
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    let (_, held) = Io::watched(&*watch).await;
    let incarnations = incarnations_of(&held, &key);

    // Same wallet, other wallet, unknown, observed, removed.
    for sender in [8, 9, 1, 10, 11] {
        let answer = store_on(&watch, &key, &row_from(sender), &incarnations).await;
        assert!(answer.durable, "{sender}");
        assert!(answer.absent.is_empty(), "{sender}");
        let left_out = row_from(sender).entries[0].key();
        assert_eq!(
            answer.own,
            if [8, 9].contains(&sender) {
                vec![left_out]
            } else {
                Vec::new()
            },
            "{sender}"
        );
    }
    assert_eq!(
        senders_written(&persister, &wallet_id),
        vec![id(1), id(10), id(11)]
    );
}

/// A backend that does not store incoming credits is sent none: nothing is watched, so no
/// row, height or gap is made for it.
#[tokio::test]
async fn should_watch_nothing_for_a_backend_that_does_not_store_incoming_credits() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(NoPlatformPersistence)).await;
    add_identity(&manager, wallet_id, 7).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let (watched, held) = Io::watched(&*watch).await;
    assert!(watched.is_empty());
    assert!(held.is_empty());
}

/// Removed by `apply` before the wallet held it, as after a registration that seeded its
/// height: found later, it is another incarnation, so the stale height is not taken.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_count_a_removal_of_an_identity_the_wallet_does_not_hold_yet() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let wallet = wallet_of(&manager, &wallet_id);
    let key = WalletKey::of(&wallet);
    let mut removal = PlatformWalletChangeSet::default();
    removal.identities = Some(IdentityChangeSet {
        removed: [id(7)].into(),
        ..Default::default()
    });
    wallet.apply(removal).await.expect("applied");
    add_identity(&manager, wallet_id, 7).await;
    let (_, held) = Io::watched(&*watch).await;
    assert_eq!(incarnations_of(&held, &key), BTreeMap::from([(id(7), 1)]));
}

/// Turned off while the stores behind a wait are drained, no further store starts.
#[tokio::test]
async fn should_start_no_store_once_recording_is_off() {
    let io = FakeIo::new(&[(1, &[7]), (2, &[8])]);
    let switch = Arc::new(switched_on());
    let turning_off = Arc::clone(&switch);
    *io.during_store.borrow_mut() = Some(Box::new(move |_| {
        turning_off.set(false);
    }));
    let cancel = CancellationToken::new();
    let now = Instant::now();
    let mut machine = Machine::new(host(&[]));
    let (watched, held) = io.watched().await;
    machine.on(Event::Start { watched, held }, now);
    let placements = machine.on(Event::Tip(Some(100_001)), now);
    store_now(
        &io,
        &mut machine,
        &cancel,
        &switch,
        switch.epoch(),
        placements,
    )
    .await
    .expect("not cancelled");
    assert_eq!(io.stored.borrow().len(), 1, "only the one under way");
}

/// A wait of minutes does not put off noticing an identity added meanwhile.
#[tokio::test(start_paused = true)]
async fn should_notice_an_added_identity_during_a_long_wait() {
    let mut io = FakeIo::new(&[(1, &[7])]);
    io.open = Box::new(|_| Err(Failure::Other));
    let cancel = CancellationToken::new();
    let switch = switched_on();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    let add = async {
        // By now the backoff is minutes long.
        tokio::time::sleep(Duration::from_secs(700)).await;
        io.add_identity(1, 8);
        let opened = io.opens.borrow().len();
        tokio::time::sleep(RECHECK_INTERVAL + Duration::from_secs(1)).await;
        let opens = io.opens.borrow();
        assert!(
            opens[opened..]
                .iter()
                .any(|(_, identities)| identities.contains(&id(8))),
            "{opens:?}"
        );
        cancel.cancel();
    };
    tokio::join!(drive(&io, &mut machine, &cancel, &switch), add);
}

/// An SDK that does not verify proofs takes a node's word for the tip and the transitions:
/// nothing is recorded with it.
#[tokio::test]
async fn should_refuse_to_record_on_an_sdk_without_proofs() {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_proofs(false)
        .build()
        .expect("sdk");
    let (manager, _) =
        test_platform_wallet_manager_on(sdk, Arc::new(RecordingPersister::new())).await;
    let watch = &manager.incoming_credit_watch;
    assert!(watch.set_record_incoming_credits(true).is_err());
    assert!(!watch.records_incoming_credits());
}

/// The second read of the heights at a registration is for incoming credits only: a
/// persister that keeps none is not asked again, so it cannot fail the registration there.
#[tokio::test]
async fn should_read_once_at_a_registration_for_a_persister_without_incoming_credits() {
    let loads = Arc::new(AtomicUsize::new(0));
    let persister = {
        let loads = Arc::clone(&loads);
        RecordingPersister::new()
            .without_incoming_credits()
            .loading(move || {
                loads.fetch_add(1, Ordering::SeqCst);
                ClientStartState::default()
            })
    };
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::new(persister)).await;
    manager.remove_wallet(&wallet_id).await.expect("removed");
    let before = loads.load(Ordering::SeqCst);
    let seed_bytes = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
        .expect("mnemonic")
        .to_seed("");
    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("registered again");
    assert_eq!(loads.load(Ordering::SeqCst), before + 1);
}

/// Opens the gate when dropped, so a failing test leaves no write held, which would keep its
/// runtime from shutting down.
struct OpenOnDrop(Gate);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}

/// Turning recording off waits for the write under way, and none starts after it.
///
/// More than one runtime thread: the held write blocks the one it runs on. Every wait is
/// bounded, so a deadlock fails the test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::mutable_key_type)]
async fn should_wait_for_a_write_under_way_and_start_none_after_turning_off() {
    const BOUND: Duration = Duration::from_secs(30);
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = persister.gate();
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    let (_, held) = Io::watched(&*watch).await;
    let incarnations = incarnations_of(&held, &key);

    gate.close();
    let opened = OpenOnDrop(gate.clone());
    let storing = tokio::spawn({
        let (watch, key, incarnations) = (Arc::clone(&watch), key.clone(), incarnations.clone());
        async move { store_on(&watch, &key, &raise(&[7]), &incarnations).await }
    });
    let waiting = gate.clone();
    tokio::task::spawn_blocking(move || waiting.wait_for_held(1))
        .await
        .expect("the store is held");
    let (turned_off, off) = std::sync::mpsc::channel();
    std::thread::spawn({
        let watch = Arc::clone(&watch);
        move || turned_off.send(watch.set_record_incoming_credits(false).is_ok())
    });
    assert_eq!(
        off.recv_timeout(Duration::from_millis(200)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        "turning off waits for the write under way"
    );
    drop(opened);
    assert_eq!(off.recv_timeout(BOUND), Ok(true), "turned off");
    let stored = tokio::time::timeout(BOUND, storing)
        .await
        .expect("the store ends")
        .expect("joined");
    assert!(stored.durable);

    let now_off = watch.switch.epoch();
    let changeset = raise(&[7]);
    let off_store = Io::store(&*watch, &key, &changeset, &incarnations, now_off);
    let answer = tokio::time::timeout(BOUND, off_store)
        .await
        .expect("the store ends");
    assert!(!answer.durable);
    assert_eq!(written(persister.inner(), &wallet_id).len(), 1);
}

/// However calls to turn recording on and off interleave, what it reports is whether a write
/// goes through, and a write for a time before an off is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::mutable_key_type)]
async fn should_report_what_it_does_however_on_and_off_calls_interleave() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    add_identity(&manager, wallet_id, 7).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    let (_, held) = Io::watched(&*watch).await;
    let incarnations = incarnations_of(&held, &key);

    for round in 0..200 {
        std::thread::scope(|scope| {
            for on in [true, false] {
                let switch = &watch.switch;
                scope.spawn(move || switch.set(on));
            }
        });
        let epoch = watch.switch.epoch();
        let stored = Io::store(&*watch, &key, &raise(&[7]), &incarnations, epoch).await;
        // The switch alone: no watch thread runs here.
        assert_eq!(stored.durable, Switch::is_on(epoch), "round {round}");
    }
    watch.switch.set(true);
    let before = watch.switch.epoch();
    watch.switch.set(false);
    watch.switch.set(true);
    let stale = Io::store(&*watch, &key, &raise(&[7]), &incarnations, before).await;
    assert!(!stale.durable);
}

/// An off and on is told from the epoch last seen, also when the run is starting over.
#[test]
fn should_not_forget_the_epoch_seen_when_starting_over() {
    let mut seen = Seen::new(1);
    seen.started = true;
    assert!(!seen.changed(1));
    // Nothing to do and nothing open: the run starts over, then an off and on lands.
    seen.started = false;
    assert!(seen.changed(3));
    assert!(!seen.started);
    assert!(!seen.changed(3));
}

/// On a runtime the watch's thread cannot run on, turning it on is an error.
#[tokio::test]
async fn should_refuse_to_record_on_a_current_thread_runtime() {
    let (manager, _) = test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    let watch = &manager.incoming_credit_watch;
    assert!(watch.set_record_incoming_credits(true).is_err());
    assert!(!watch.records_incoming_credits());
}

/// Once the manager shut down, turning the watch on is an error, and it reports off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_report_recording_once_the_manager_shut_down() {
    let (manager, _) = test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    let watch = &manager.incoming_credit_watch;
    watch.set_record_incoming_credits(true).expect("on");
    assert!(watch.records_incoming_credits());
    let _report = tokio::time::timeout(Duration::from_secs(30), manager.shutdown())
        .await
        .expect("shut down");
    assert!(!watch.records_incoming_credits());
    assert!(watch.set_record_incoming_credits(true).is_err());
    assert!(!watch.records_incoming_credits());
    watch.set_record_incoming_credits(false).expect("off");
}

/// A handle kept past its manager starts nothing again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_refuse_to_record_once_the_manager_is_dropped() {
    let (manager, _) = test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    watch.switch.set(true);
    assert!(!watch.records_incoming_credits(), "no thread is running");
    drop(manager);
    assert!(watch.set_record_incoming_credits(true).is_err());
    assert!(!watch.records_incoming_credits());
}

/// A generation the manager's info no longer belongs to holds nothing, and a removed wallet's
/// seed is not kept.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_keep_nothing_for_a_generation_that_is_gone() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    let watch = Arc::clone(&manager.incoming_credit_watch);
    let key = WalletKey::of(&wallet_of(&manager, &wallet_id));
    assert!(watch.host_heights.lock().unwrap().contains_key(&key));
    manager.remove_wallet(&wallet_id).await.expect("removed");
    assert!(!watch.host_heights.lock().unwrap().contains_key(&key));

    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    add_identity(&manager, wallet_id, 8).await;
    manager
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .expect("wallet info")
        .generation = Arc::new(WalletGeneration::new());
    let (watched, held) = Io::watched(&*manager.incoming_credit_watch).await;
    assert!(watched.is_empty() && held.is_empty());
}

/// A loaded wallet's generation starts from the heights the host keeps for it.
#[tokio::test]
#[allow(clippy::mutable_key_type)]
async fn should_seed_a_loaded_wallet_from_the_hosts_heights() {
    let persister = RecordingPersister::new().loading(|| {
        let wallet = Wallet::from_mnemonic(
            Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC).expect("mnemonic"),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet");
        let wallet_id = wallet.compute_wallet_id();
        let mut identity_manager = IdentityManagerStartState::default();
        identity_manager.wallet_identities.insert(
            wallet_id,
            BTreeMap::from([(0, ManagedIdentity::new(identity(7), 0))]),
        );
        let mut state = ClientStartState::default();
        state
            .incoming_credit_resume_heights
            .insert(wallet_id, BTreeMap::from([(id(7), 10), (id(9), 10)]));
        state.wallets.insert(
            wallet_id,
            ClientWalletStartState {
                wallet_info: ManagedWalletInfo::from_wallet(&wallet, 0),
                wallet,
                identity_manager,
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        );
        state
    });
    let manager = PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::new(persister),
        Arc::new(NoopTestEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    manager.load_from_persistor().await.expect("loaded");
    let seeded: Vec<_> = manager
        .incoming_credit_watch
        .host_heights
        .lock()
        .unwrap()
        .values()
        .cloned()
        .collect();
    assert_eq!(seeded, [BTreeMap::from([(id(7), 10)])]);
}
