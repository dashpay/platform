//! What the guard signs, refuses and remembers.

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::time::{Duration, Instant};

use platform_consensus::machine::SignRequest;
use platform_consensus::proto::types::{VoteExtension, VoteExtensionType};
use platform_consensus::{
    BlockId, BlockSeed, Bls, Commit, PartSetHeader, Proposal, QuorumKey, RoundSkipVote,
    SignatureScheme, Time, Validator, ValidatorSet, Vote, VoteType, SECOND, VALIDATOR_POWER,
};
use platform_consensus_safety::{
    CoreSigner, FileRecord, Guard, GuardError, Quorum, QuorumSigner, Record, RecordStep,
    RecordStore, Refusal, SeedRecord, SignerError, SigningRequest,
};

const VALIDATOR: [u8; 32] = [9; 32];
const PRECISION: i64 = SECOND / 2;

/// Signs everything, as Dash Core does, and remembers what it was asked for.
#[derive(Clone)]
struct Signer {
    key: QuorumKey,
    signed: Rc<RefCell<Vec<[u8; 32]>>>,
    is_silent: Rc<Cell<bool>>,
    /// An answer to something else that arrives instead.
    late: Rc<RefCell<Option<Vec<u8>>>>,
}

impl QuorumSigner for Signer {
    fn sign(&mut self, request: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
        self.signed.borrow_mut().push(request.sign_hash());
        if self.is_silent.get() {
            return Err(SignerError::Failed("no answer".to_string()));
        }
        if let Some(late) = self.late.borrow_mut().take() {
            return Ok(late);
        }
        Ok(self.key.sign(&request.sign_hash()).to_vec())
    }
}

/// A record in memory that outlives its guard.
#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Option<Record>>>, Rc<RefCell<Option<SeedRecord>>>);

impl RecordStore for Memory {
    fn load(&mut self) -> io::Result<Option<Record>> {
        Ok(self.0.borrow().clone())
    }

    fn save(&mut self, record: &Record) -> io::Result<()> {
        *self.0.borrow_mut() = Some(record.clone());
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        *self.0.borrow_mut() = None;
        Ok(())
    }

    fn load_seeds(&mut self) -> io::Result<Option<SeedRecord>> {
        Ok(self.1.borrow().clone())
    }

    fn save_seeds(&mut self, record: &SeedRecord) -> io::Result<()> {
        *self.1.borrow_mut() = Some(record.clone());
        Ok(())
    }
}

struct Bench {
    store: Memory,
    signer: Signer,
    quorum: Quorum,
    guard: Guard<Memory, Signer>,
}

fn block(byte: u8) -> BlockId {
    BlockId {
        hash: vec![byte; 32],
        part_set_header: PartSetHeader {
            total: 1,
            hash: vec![byte; 32],
        },
        state_id: vec![byte; 32],
    }
}

impl Bench {
    fn new() -> Self {
        let mut bench = Self::without_record();
        bench.guard.start_new_chain(1, 0).unwrap();
        bench
    }

    fn without_record() -> Self {
        let key = QuorumKey::from_seed(&[1; 32]).unwrap();
        let quorum = Quorum {
            chain_id: "chain".to_string(),
            quorum_type: 106,
            quorum_hash: [3; 32],
            public_key: key.public_key().to_vec(),
        };
        let signer = Signer {
            key,
            signed: Rc::default(),
            is_silent: Rc::default(),
            late: Rc::default(),
        };
        let store = Memory::default();
        let guard =
            Guard::open(store.clone(), signer.clone(), "chain", VALIDATOR, Time(0)).unwrap();
        Self {
            store,
            signer,
            quorum,
            guard,
        }
    }

    fn restart(&mut self) {
        self.guard = Guard::open(
            self.store.clone(),
            self.signer.clone(),
            "chain",
            VALIDATOR,
            Time(0),
        )
        .unwrap();
    }

    fn vote(
        &mut self,
        vote_type: VoteType,
        (height, round): (i64, i32),
        block_id: BlockId,
        lock: Option<(i32, &BlockId)>,
        pol_round: i32,
    ) -> Result<(), Refusal> {
        let vote = vote(vote_type, (height, round), block_id);
        let request = SignRequest::Vote {
            vote: &vote,
            lock,
            pol_round,
        };
        self.guard
            .sign(&Bls, &self.quorum, request, SECOND)
            .unwrap()
            .map(|_| ())
    }

    fn prevote(&mut self, at: (i64, i32), block_id: BlockId) -> Result<(), Refusal> {
        self.vote(VoteType::Prevote, at, block_id, None, -1)
    }

    fn precommit(&mut self, at: (i64, i32), block_id: BlockId) -> Result<(), Refusal> {
        let lock = block_id.clone();
        self.vote(VoteType::Precommit, at, block_id, Some((at.1, &lock)), -1)
    }
}

fn vote(vote_type: VoteType, (height, round): (i64, i32), block_id: BlockId) -> Vote {
    Vote {
        vote_type,
        height,
        round,
        block_id,
        pro_tx_hash: VALIDATOR,
        index: 0,
        signature: Vec::new(),
        extensions: Vec::new(),
    }
}

#[test]
fn should_sign_each_step_once() {
    let mut bench = Bench::new();
    bench.prevote((1, 0), block(1)).unwrap();
    bench.prevote((1, 0), block(1)).unwrap();
    assert!(matches!(
        bench.prevote((1, 0), block(2)),
        Err(Refusal::Conflict(_))
    ));
    assert!(matches!(
        bench.prevote((1, 0), BlockId::default()),
        Err(Refusal::Conflict(_))
    ));
    bench.precommit((1, 0), block(1)).unwrap();
    assert!(matches!(
        bench.prevote((1, 0), block(1)),
        Err(Refusal::Past { .. })
    ));
    assert_eq!(bench.signer.signed.borrow().len(), 3);
}

#[test]
fn should_ask_again_only_for_the_last_vote() {
    let mut bench = Bench::new();
    let again = |bench: &mut Bench, vote_type, round, block_id: BlockId| {
        let lock = (vote_type == VoteType::Precommit).then_some((round, &block_id));
        let vote = vote(vote_type, (1, round), block_id.clone());
        let Bench { quorum, guard, .. } = bench;
        guard.sign_again(&Bls, quorum, &vote, lock, -1, SECOND)
    };
    use VoteType::{Precommit, Prevote};
    let never_asked = |answer| matches!(answer, Err(Refusal::Invalid(_)));
    assert!(never_asked(again(&mut bench, Prevote, 0, block(1))));
    bench.prevote((1, 0), block(1)).unwrap();
    let record = bench.guard.record().cloned();
    again(&mut bench, Prevote, 0, block(1)).unwrap();
    assert!(matches!(
        again(&mut bench, Prevote, 0, block(2)),
        Err(Refusal::Conflict(_))
    ));
    assert!(never_asked(again(&mut bench, Precommit, 0, block(1))));
    assert!(never_asked(again(&mut bench, Prevote, 1, block(1))));
    assert_eq!(bench.guard.record().cloned(), record);
    bench.precommit((1, 0), block(1)).unwrap();
    bench.restart();
    again(&mut bench, Precommit, 0, block(1)).unwrap();
    assert!(matches!(
        again(&mut bench, Prevote, 0, block(1)),
        Err(Refusal::Past { .. })
    ));
    assert_eq!(bench.signer.signed.borrow().len(), 4);
}

/// The record goes first, so a vote that got no answer binds like a signed one. A block, another one,
/// nothing, or other extensions: whatever a guard is asked for after a restart, only the vote that was
/// recorded reaches the signer.
#[test]
fn should_ask_for_no_other_vote_after_one_without_an_answer() {
    let extension = |byte: u8| VoteExtension {
        r#type: VoteExtensionType::ThresholdRecover.into(),
        extension: vec![byte; 32],
        ..Default::default()
    };
    let choices = |vote_type| {
        let ids = [block(1), block(2), BlockId::default()];
        let mut votes = ids.map(|id| vote(vote_type, (7, 3), id)).to_vec();
        if vote_type == VoteType::Precommit {
            for byte in [1, 2] {
                let mut extended = vote(vote_type, (7, 3), block(1));
                extended.extensions = vec![extension(byte)];
                votes.push(extended);
            }
        }
        votes
    };
    for vote_type in [VoteType::Prevote, VoteType::Precommit] {
        for first in choices(vote_type) {
            for restarts in [false, true] {
                let mut bench = Bench::new();
                bench.signer.is_silent.set(true);
                let lock =
                    |vote: &Vote| (vote_type == VoteType::Precommit).then(|| vote.block_id.clone());
                let first_lock = lock(&first);
                let request = SignRequest::Vote {
                    vote: &first,
                    lock: first_lock.as_ref().map(|id| (3, id)),
                    pol_round: -1,
                };
                let answer = bench.guard.sign(&Bls, &bench.quorum, request, SECOND);
                assert!(matches!(answer, Ok(Err(Refusal::Signer(_)))));
                let asked = bench.signer.signed.take();
                assert!(!asked.is_empty());
                if restarts {
                    bench.restart();
                }
                bench.signer.is_silent.set(false);
                for next in choices(vote_type) {
                    let next_lock = lock(&next);
                    let held = next_lock.as_ref().map(|id| (3, id));
                    let request = SignRequest::Vote {
                        vote: &next,
                        lock: held,
                        pol_round: -1,
                    };
                    let answer = bench.guard.sign(&Bls, &bench.quorum, request, SECOND);
                    let again =
                        bench
                            .guard
                            .sign_again(&Bls, &bench.quorum, &next, held, -1, SECOND);
                    let is_same = next == first;
                    assert_eq!(answer.unwrap().is_ok(), is_same, "{first:?} and {next:?}");
                    assert_eq!(again.is_ok(), is_same, "{first:?} and {next:?}");
                }
                let signed = bench.signer.signed.take();
                assert!(signed.starts_with(&asked));
                let (once, twice) = signed.split_at(signed.len() / 2);
                assert_eq!(once, twice, "both asked for the same");
            }
        }
    }
}

/// The prevote and the precommit of a round have the same request ID. What is signed tells them apart, so
/// an answer that comes late never counts for the other, and the prevote never comes back.
#[test]
fn should_keep_the_two_votes_of_a_round_apart() {
    for restarts in [false, true] {
        let mut bench = Bench::new();
        let votes =
            [VoteType::Prevote, VoteType::Precommit].map(|kind| vote(kind, (1, 0), block(1)));
        let items = votes
            .each_ref()
            .map(|vote| vote.sign_item(&bench.quorum.chain_id));
        assert_eq!(items[0].request_id, items[1].request_id);
        assert_ne!(items[0].message_hash, items[1].message_hash);

        let id = block(1);
        let ask = |bench: &mut Bench, number: usize, again: bool| {
            let lock = (number == 1).then_some((0, &id));
            let Bench { quorum, guard, .. } = bench;
            if again {
                return guard.sign_again(&Bls, quorum, &votes[number], lock, -1, SECOND);
            }
            let request = SignRequest::Vote {
                vote: &votes[number],
                lock,
                pol_round: -1,
            };
            guard.sign(&Bls, quorum, request, SECOND).unwrap()
        };
        bench.signer.is_silent.set(true);
        assert!(matches!(ask(&mut bench, 0, false), Err(Refusal::Signer(_))));
        let prevote = bench.signer.signed.borrow()[0];
        bench.signer.is_silent.set(false);

        // The precommit is asked for next, and gets the answer for the prevote.
        let late = bench.signer.key.sign(&prevote).to_vec();
        *bench.signer.late.borrow_mut() = Some(late);
        assert!(matches!(ask(&mut bench, 1, false), Err(Refusal::Signer(_))));
        if restarts {
            bench.restart();
        }
        for again in [true, false] {
            assert!(matches!(
                ask(&mut bench, 0, again),
                Err(Refusal::Past { .. })
            ));
        }
        let signed = ask(&mut bench, 1, true).unwrap();
        let requests = bench.signer.signed.borrow().clone();
        let [_, first, second] = requests[..] else {
            panic!("{requests:?}");
        };
        assert_eq!(first, second, "the prevote went out no more");
        assert!(Bls.verify(&bench.quorum.public_key, &second, &signed.signature));
        assert!(!Bls.verify(&bench.quorum.public_key, &prevote, &signed.signature));
    }
}

#[test]
fn should_remember_across_restarts() {
    let mut bench = Bench::new();
    bench.precommit((5, 2), block(1)).unwrap();
    bench.restart();
    assert!(matches!(
        bench.precommit((5, 2), BlockId::default()),
        Err(Refusal::Conflict(_))
    ));
    assert!(matches!(
        bench.prevote((5, 1), block(1)),
        Err(Refusal::Past { .. })
    ));
    bench.precommit((5, 2), block(1)).unwrap();
}

#[test]
fn should_keep_a_lock_until_newer_prevotes_or_the_next_height() {
    let mut bench = Bench::new();
    bench.precommit((1, 2), block(1)).unwrap();
    bench.restart();
    bench.prevote((1, 3), block(1)).unwrap();
    let mut other =
        |pol_round, round| bench.vote(VoteType::Prevote, (1, round), block(2), None, pol_round);
    assert!(matches!(other(-1, 4), Err(Refusal::Lock(_))));
    assert!(matches!(other(1, 4), Err(Refusal::Lock(_))));
    assert!(matches!(other(4, 4), Err(Refusal::Lock(_))));
    other(2, 4).unwrap();
    bench.prevote((1, 5), BlockId::default()).unwrap();
    bench.prevote((2, 0), block(3)).unwrap();
}

#[test]
fn should_precommit_only_the_block_it_is_locked_on() {
    let mut bench = Bench::new();
    let (first, second) = (block(1), block(2));
    let mut precommit = |lock| bench.vote(VoteType::Precommit, (1, 1), first.clone(), lock, -1);
    assert!(matches!(precommit(None), Err(Refusal::Lock(_))));
    assert!(matches!(
        precommit(Some((0, &first))),
        Err(Refusal::Lock(_))
    ));
    assert!(matches!(
        precommit(Some((1, &second))),
        Err(Refusal::Lock(_))
    ));
    precommit(Some((1, &first))).unwrap();
}

#[test]
fn should_treat_other_extensions_as_another_vote() {
    let mut bench = Bench::new();
    let mut vote = vote(VoteType::Precommit, (1, 0), block(1));
    let lock = block(1);
    let mut sign = |vote: &Vote| {
        let request = SignRequest::Vote {
            vote,
            lock: Some((0, &lock)),
            pol_round: -1,
        };
        bench
            .guard
            .sign(&Bls, &bench.quorum, request, SECOND)
            .unwrap()
    };
    vote.extensions = vec![VoteExtension {
        r#type: 1,
        extension: vec![1],
        ..Default::default()
    }];
    assert_eq!(sign(&vote).unwrap().extensions.len(), 1);
    vote.extensions[0].extension = vec![2];
    assert!(matches!(sign(&vote), Err(Refusal::Conflict(_))));
}

#[test]
fn should_sign_one_proposal_a_round() {
    let mut bench = Bench::new();
    let mut proposal = Proposal {
        height: 1,
        round: 0,
        pol_round: -1,
        block_id: block(1),
        witnesses: None,
        timestamp: Time(5),
        signature: Vec::new(),
        core_chain_locked_height: 0,
        core_chain_lock_update: None,
    };
    let mut sign = |proposal: &Proposal| {
        bench
            .guard
            .sign(&Bls, &bench.quorum, SignRequest::Proposal(proposal), SECOND)
            .unwrap()
    };
    sign(&proposal).unwrap();
    proposal.timestamp = Time(6);
    assert!(matches!(sign(&proposal), Err(Refusal::Conflict(_))));
}

#[test]
fn should_wait_for_two_later_blocks_without_a_record() {
    let mut bench = Bench::without_record();
    assert!(matches!(
        bench.prevote((7, 0), block(1)),
        Err(Refusal::NotYet { height: 7 })
    ));
    let mut follow = |height, seconds: i64| {
        let time = Time(0).plus(seconds * SECOND);
        bench
            .guard
            .follow_commit(height, time, PRECISION, time)
            .unwrap();
    };
    follow(7, 1);
    follow(8, 2);
    // A gap and an earlier time each start the count over.
    follow(10, 3);
    follow(11, 1);
    follow(12, 4);
    follow(13, 5);
    bench.restart();
    assert!(matches!(
        bench.prevote((13, 0), block(1)),
        Err(Refusal::Past { .. })
    ));
    bench.prevote((14, 0), block(1)).unwrap();
}

#[test]
fn should_wait_when_a_chain_is_not_new_after_all() {
    let mut bench = Bench::new();
    let old = Time(0).plus(-10 * SECOND);
    let follow = |bench: &mut Bench, height| {
        let guard = &mut bench.guard;
        guard
            .follow_commit(height, old, PRECISION, Time(0))
            .unwrap();
    };
    // The time of the first block is that of the genesis.
    follow(&mut bench, 1);
    assert!(bench.guard.may_sign_for(2));
    follow(&mut bench, 2);
    assert!(!bench.guard.may_sign_for(3));
    bench.restart();
    assert!(bench.guard.record().is_none());

    // One that was there from the start stays.
    let mut bench = Bench::new();
    bench.follow(1, 1);
    bench.follow(2, 2);
    bench.restart();
    follow(&mut bench, 3);
    assert!(bench.guard.may_sign_for(4));
}

#[test]
fn should_not_trust_a_clock_that_is_behind_the_chain() {
    let mut bench = Bench::without_record();
    let mut follow = |height, seconds: i64, clock: i64| {
        bench
            .guard
            .follow_commit(
                height,
                Time(0).plus(seconds * SECOND),
                PRECISION,
                Time(0).plus(clock * SECOND),
            )
            .unwrap();
    };
    follow(1, 100, 1);
    follow(2, 101, 2);
    follow(3, 101, 102);
    follow(4, 102, 103);
    assert!(matches!(
        bench.prevote((5, 0), block(1)),
        Err(Refusal::NotYet { .. })
    ));
}

impl Bench {
    /// Lets the guard hear a vote of its validator at some second.
    fn hear(&mut self, mut vote: Vote, is_signed: bool, second: i64) {
        let hash = vote
            .sign_item("chain")
            .hash(self.quorum.quorum_type, &self.quorum.quorum_hash);
        vote.signature = vec![0; 96];
        if is_signed {
            vote.signature = self.signer.key.sign(&hash).to_vec();
        }
        let now = Time(0).plus(second * SECOND);
        self.guard
            .follow_own_vote(&Bls, &self.quorum, &vote, now)
            .unwrap();
    }

    fn follow(&mut self, height: i64, second: i64) {
        let time = Time(0).plus(second * SECOND);
        self.guard
            .follow_commit(height, time, PRECISION, time)
            .unwrap();
    }
}

#[test]
fn should_stop_for_good_when_another_process_votes() {
    let mut bench = Bench::new();
    bench.prevote((1, 0), block(1)).unwrap();
    bench.hear(vote(VoteType::Prevote, (1, 0), block(1)), true, 0);
    let foreign = vote(VoteType::Prevote, (1, 1), block(1));
    bench.hear(foreign.clone(), false, 0);
    bench.precommit((1, 0), block(1)).unwrap();
    assert!(bench.guard.may_sign_for(1));
    bench.hear(foreign, true, 0);
    assert!(!bench.guard.may_sign_for(2));
    bench.restart();
    assert!(!bench.guard.may_sign_for(2));
    assert!(matches!(
        bench.prevote((2, 0), block(1)),
        Err(Refusal::Stopped(_))
    ));
}

#[test]
fn should_not_take_its_own_precommit_with_other_extensions_for_a_foreign_one() {
    let mut bench = Bench::new();
    let extension = VoteExtension {
        r#type: VoteExtensionType::ThresholdRecoverRaw.into(),
        extension: vec![5; 32],
        signature: vec![1],
        ..Default::default()
    };
    let mut own = vote(VoteType::Precommit, (1, 0), block(1));
    own.extensions = vec![extension.clone()];
    let request = SignRequest::Vote {
        vote: &own,
        lock: Some((0, &block(1))),
        pol_round: -1,
    };
    let signed = bench.guard.sign(&Bls, &bench.quorum, request, SECOND);
    signed.unwrap().unwrap();
    for extensions in [vec![], vec![extension.clone(); 2]] {
        let echo = Vote {
            extensions,
            ..own.clone()
        };
        bench.hear(echo, true, 0);
        assert!(bench.guard.may_sign_for(1));
    }
    bench.hear(vote(VoteType::Precommit, (1, 0), block(2)), true, 0);
    assert!(!bench.guard.may_sign_for(1));
}

#[test]
fn should_wait_again_when_another_process_votes_before_it_has_a_record() {
    let mut bench = Bench::without_record();
    // This one may be from before the start.
    bench.hear(vote(VoteType::Prevote, (7, 0), block(1)), true, 1);
    bench.follow(7, 3);
    bench.hear(vote(VoteType::Prevote, (8, 0), block(1)), false, 4);
    bench.hear(vote(VoteType::Prevote, (8, 0), block(1)), true, 5);
    // Blocks from before the vote do not count any more.
    bench.follow(8, 4);
    bench.follow(9, 5);
    assert!(!bench.guard.may_sign_for(10));
    bench.follow(10, 8);
    bench.follow(11, 9);
    assert!(bench.guard.may_sign_for(12));
    bench.hear(vote(VoteType::Precommit, (12, 0), block(1)), true, 10);
    assert!(matches!(
        bench.prevote((12, 0), block(1)),
        Err(Refusal::Stopped(_))
    ));
}

#[test]
fn should_not_sign_where_another_process_voted_while_it_was_behind() {
    let mut bench = Bench::without_record();
    bench.follow(7, 0);
    bench.hear(vote(VoteType::Prevote, (10, 0), block(1)), true, 1);
    bench.follow(8, 3);
    bench.follow(9, 4);
    bench.follow(10, 5);
    bench.follow(11, 6);
    assert!(!bench.guard.may_sign_for(12));
    bench.follow(12, 7);
    assert!(bench.guard.may_sign_for(13));
}

#[test]
fn should_refuse_a_record_for_a_chain_that_is_not_new() {
    let mut bench = Bench::without_record();
    assert!(matches!(
        bench.guard.start_new_chain(1, 12),
        Err(GuardError::NotNew)
    ));
}

#[test]
fn should_keep_its_record_in_a_file_only_one_process_has() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("signing.json");
    let mut file = FileRecord::open(&path).unwrap();
    assert!(FileRecord::open(&path).is_err());
    assert_eq!(file.load().unwrap(), None);

    let mut bench = Bench::new();
    bench.precommit((3, 1), block(1)).unwrap();
    let record = bench.guard.record().unwrap().clone();
    file.save(&record).unwrap();
    drop(file);
    assert_eq!(
        FileRecord::open(&path).unwrap().load().unwrap(),
        Some(record)
    );

    let damaged = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"height\": 3", "\"height\": 2");
    std::fs::write(&path, damaged).unwrap();
    assert!(FileRecord::open(&path).unwrap().load().is_err());
}

/// A Dash Core that sends its answer in this many pieces, this many milliseconds apart.
fn answer_slowly(pieces: usize, pause: u64) -> CoreSigner {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        // Nobody answers the first call.
        drop(listener.accept().unwrap());
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        let _ = stream.read(&mut request);
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n\
             {{\"result\":{{\"signature\":\"{}\"}},\"error\":null}}",
            "ab".repeat(96)
        );
        for piece in answer.as_bytes().chunks(answer.len().div_ceil(pieces)) {
            if stream.write_all(piece).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(pause));
        }
    });
    CoreSigner::new(&address, "user", "password")
}

/// Makes the guard hand a request to a signer, and gives what came of it.
fn ask(signer: CoreSigner, timeout: i64) -> (Result<(), Refusal>, Duration) {
    let bench = Bench::without_record();
    let mut guard = Guard::open(Memory::default(), signer, "chain", VALIDATOR, Time(0)).unwrap();
    guard.start_new_chain(1, 0).unwrap();
    let vote = vote(VoteType::Prevote, (1, 0), block(1));
    let request = SignRequest::Vote {
        vote: &vote,
        lock: None,
        pol_round: -1,
    };
    let start = Instant::now();
    let answer = guard.sign(&Bls, &bench.quorum, request, timeout).unwrap();
    (answer.map(|_| ()), start.elapsed())
}

#[test]
fn should_wait_for_an_answer_of_dash_core_and_not_trust_its_signature() {
    let (answer, took) = ask(answer_slowly(3, 100), SECOND / 10);
    assert!(took > Duration::from_millis(700), "{took:?}");
    let Err(Refusal::Signer(SignerError::Failed(reason))) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(reason, "the signature does not verify");
}

#[test]
fn should_not_wait_longer_for_an_answer_that_trickles_in() {
    let bench = Bench::without_record();
    let vote = RoundSkipVote {
        height: 1,
        round: 0,
        pro_tx_hash: VALIDATOR,
        index: 0,
        signature: Vec::new(),
    };
    let start = Instant::now();
    let mut signer = answer_slowly(200, 50);
    let answer = bench
        .quorum
        .sign_round_skip(&mut signer, &Bls, &vote, SECOND);
    assert!(matches!(answer, Err(SignerError::Failed(_))));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn should_take_its_lock_back_from_a_vote_of_before_its_record_was_lost() {
    let mut bench = Bench::new();
    let mut vouched = bench.guard.record().unwrap().clone();
    vouched.position.round = 3;
    vouched.position.step = RecordStep::Precommit;
    bench.store.save(&vouched).unwrap();
    bench.restart();

    bench.hear(vote(VoteType::Prevote, (1, 3), block(1)), true, 0);
    bench.hear(vote(VoteType::Precommit, (1, 2), block(1)), true, 0);
    bench.hear(vote(VoteType::Precommit, (1, 3), block(2)), false, 0);
    bench.restart();
    let lock = |bench: &Bench| bench.guard.record().unwrap().lock.clone().unwrap();
    assert_eq!((lock(&bench).round, lock(&bench).block_id()), (2, block(1)));
    bench.hear(vote(VoteType::Precommit, (1, 3), block(1)), true, 0);
    bench.hear(vote(VoteType::Precommit, (1, 1), block(2)), true, 0);
    assert_eq!((lock(&bench).round, lock(&bench).block_id()), (3, block(1)));

    assert!(matches!(
        bench.prevote((1, 4), block(2)),
        Err(Refusal::Lock(_))
    ));
    bench.prevote((1, 4), block(1)).unwrap();
}

impl Bench {
    /// The quorum, whose only member has its key.
    fn validators(&self) -> ValidatorSet {
        ValidatorSet {
            validators: vec![Validator {
                pro_tx_hash: VALIDATOR,
                public_key: Some(self.quorum.public_key.clone()),
                voting_power: VALIDATOR_POWER,
                node_address: String::new(),
                only_votes: false,
            }],
            threshold_public_key: self.quorum.public_key.clone(),
            quorum_hash: self.quorum.quorum_hash,
            quorum_type: self.quorum.quorum_type,
            voting_power_threshold: 0,
            has_public_keys: true,
        }
    }

    fn commit(&self, height: i64, round: i32, block_id: BlockId) -> Commit {
        let mut commit = Commit {
            height,
            round,
            block_id,
            quorum_hash: self.quorum.quorum_hash.to_vec(),
            threshold_block_signature: Vec::new(),
            threshold_vote_extensions: Vec::new(),
        };
        let sign_hash = self.validators().sign_hash(&commit.sign_item("chain"));
        commit.threshold_block_signature = self.signer.key.sign(&sign_hash).to_vec();
        commit
    }

    fn seed(&mut self, commit: &Commit) -> Result<Vec<u8>, Refusal> {
        let validators = self.validators();
        let request = SignRequest::SeedShare {
            commit,
            validators: &validators,
        };
        let signed = self.guard.sign(&Bls, &self.quorum, request, SECOND);
        signed.unwrap().map(|signatures| signatures.signature)
    }
}

#[test]
fn should_sign_the_seed_of_a_decided_block_after_votes_for_the_next() {
    let mut bench = Bench::new();
    bench
        .vote(VoteType::Prevote, (8, 0), block(1), None, -1)
        .unwrap();
    let record = bench.guard.record().cloned();
    let commit = bench.commit(7, 3, block(7));
    let signature = bench.seed(&commit).unwrap();
    let sign_item = BlockSeed::sign_item("chain", 7, &block(7));
    let sign_hash = bench.validators().sign_hash(&sign_item);
    assert!(Bls.verify(&bench.quorum.public_key, &sign_hash, &signature));
    assert_eq!(bench.guard.record().cloned(), record);
    // Another round that decided the same block gives the same seed.
    let commit = bench.commit(7, 0, block(7));
    assert_eq!(bench.seed(&commit), Ok(signature));
}

#[test]
fn should_sign_the_same_seed_again_after_a_crash_and_never_another() {
    let mut bench = Bench::new();
    let commit = bench.commit(7, 0, block(7));
    // The record is on disk, and the process dies before there is a signature.
    struct Dead;
    impl QuorumSigner for Dead {
        fn sign(&mut self, _: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
            Err(SignerError::Failed("it is dead".to_string()))
        }
    }
    let mut dying = Guard::open(bench.store.clone(), Dead, "chain", VALIDATOR, Time(0)).unwrap();
    let validators = bench.validators();
    let request = SignRequest::SeedShare {
        commit: &commit,
        validators: &validators,
    };
    let signed = dying.sign(&Bls, &bench.quorum, request, SECOND).unwrap();
    assert!(matches!(signed, Err(Refusal::Signer(_))));
    bench.restart();
    let signature = bench.seed(&commit).unwrap();
    bench.restart();
    assert_eq!(bench.seed(&commit), Ok(signature));

    // No honest quorum makes a second commit. If one does, this validator does not help it.
    let other = bench.commit(7, 1, block(8));
    assert_eq!(bench.seed(&other), Err(Refusal::SeedConflict(7)));
    assert_eq!(
        bench.signer.signed.borrow().len(),
        2,
        "the signer is not asked"
    );
}

#[test]
fn should_remember_the_seeds_of_four_heights() {
    let mut bench = Bench::new();
    for height in [3, 5, 6, 8, 9] {
        let commit = bench.commit(height, 0, block(height as u8));
        assert!(bench.seed(&commit).is_ok());
    }
    let mut ask = |height, byte| {
        let commit = bench.commit(height, 0, block(byte));
        bench.seed(&commit).map(|_| ())
    };
    for height in [3, 4] {
        assert_eq!(ask(height, 1), Err(Refusal::PastSeed(height)));
    }
    assert_eq!(ask(5, 5), Ok(()));
    assert_eq!(ask(5, 1), Err(Refusal::SeedConflict(5)));
    // It would remember this one.
    assert_eq!(ask(7, 7), Ok(()));
    assert_eq!(ask(7, 1), Err(Refusal::SeedConflict(7)));
    assert_eq!(ask(5, 5), Err(Refusal::PastSeed(5)));
}

#[test]
fn should_not_sign_a_seed_without_a_good_commit() {
    let mut bench = Bench::new();
    let good = bench.commit(7, 0, block(7));
    let not_signed = Commit {
        threshold_block_signature: vec![1; 96],
        ..good.clone()
    };
    let of_another_block = Commit {
        block_id: block(8),
        ..good.clone()
    };
    let of_another_quorum = Commit {
        quorum_hash: vec![4; 32],
        ..good.clone()
    };
    for bad in [not_signed, of_another_block, of_another_quorum] {
        assert!(matches!(bench.seed(&bad), Err(Refusal::Invalid(_))));
    }
    assert!(bench.signer.signed.borrow().is_empty());
    assert_eq!(bench.store.1.borrow().clone(), None);
    assert!(bench.seed(&good).is_ok());
}

#[test]
fn should_sign_seeds_and_no_votes_while_it_waits() {
    let mut bench = Bench::without_record();
    let commit = bench.commit(7, 0, block(7));
    assert!(bench.seed(&commit).is_ok());
    assert!(bench.guard.record().is_none());
    assert_eq!(
        bench.vote(VoteType::Prevote, (8, 0), block(1), None, -1),
        Err(Refusal::NotYet { height: 8 })
    );
}

#[test]
fn should_keep_the_record_of_seeds_in_a_file() {
    let directory = std::env::temp_dir().join(format!("seed-record-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("seeds.json");
    let bench = Bench::new();
    let sign = |byte| {
        let store = FileRecord::open(&path).unwrap();
        let signer = bench.signer.clone();
        let mut guard = Guard::open(store, signer, "chain", VALIDATOR, Time(0)).unwrap();
        let (commit, validators) = (bench.commit(7, 0, block(byte)), bench.validators());
        let request = SignRequest::SeedShare {
            commit: &commit,
            validators: &validators,
        };
        guard.sign(&Bls, &bench.quorum, request, SECOND)
    };
    assert!(sign(7).unwrap().is_ok());
    assert!(sign(7).unwrap().is_ok());
    assert_eq!(sign(8).unwrap(), Err(Refusal::SeedConflict(7)));
    std::fs::write(path.with_extension("seeds"), "{}").unwrap();
    assert!(matches!(sign(7), Err(GuardError::Io(_))));
    std::fs::remove_dir_all(&directory).unwrap();
}
