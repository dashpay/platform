use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use flate2::read::GzDecoder;
use platform_consensus::machine::{Input, Peer, Step, Timeout};
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::proto::types as pb;
use platform_consensus::{Bls, ChainState, Message, PreviousBlock, Time, Vote, VoteType, SECOND};
use platform_consensus_node::{write_log, Past, PastBlock, RocksDatabase, Store};
use platform_consensus_safety::{FileRecord, Lock, Position, Record, RecordStep, RecordStore};
use prost::Message as _;
use tempfile::TempDir;

use crate::error::MoveError;
use crate::export::{export, Exported};
use crate::import::{import, Imported, Node, Signing};
use crate::keys::{self, key};
use crate::level::Level;
use crate::place::{Owner, Places};
use crate::resume::{begin_anew, resume, Resumption};
use crate::signed::{self, Signed};
use crate::source::{omits_witnesses, Locks, ParamsInfo, Responses, Tenderdash, BLOCKS, STATES};
use crate::wal::{Entry, Wal};

const TWO: &str = "tenderdash2";
const BEHIND: &str = "tenderdash2-behind";
const THREE: &str = "tenderdash3";
/// The validators whose nodes the first and the last are.
const VOTER_TWO: &str = "7b781d8188f9f83ef8f44ffa0abccd95dd631840f81deb16b5ea1f656859a3da";
const VOTER_THREE: &str = "467dce62a7c58bc51d575c9ea3342a57fa74c2f4b5acb27ec5c13f72f89529d7";

type Files = BTreeMap<String, Vec<u8>>;

/// A node's directory.
struct Home {
    _directory: TempDir,
    places: Places,
    me: [u8; 32],
}

pub(crate) fn fixture(name: &str) -> Files {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json.gz"));
    let mut text = String::new();
    GzDecoder::new(fs::File::open(path).expect("the fixture is there"))
        .read_to_string(&mut text)
        .expect("it unpacks");
    let files: BTreeMap<String, String> = serde_json::from_str(&text).expect("it is JSON");
    let files = files.into_iter();
    files
        .map(|(name, content)| (name, hex::decode(content).expect("it is hex")))
        .collect()
}

pub(crate) fn put(data: &Path, files: &Files) {
    for (name, content) in files {
        let path = data.join(name);
        fs::create_dir_all(path.parent().expect("a directory")).expect("it is made");
        fs::write(path, content).expect("it writes");
    }
}

impl Home {
    fn new(name: &str) -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
            .expect("it is private");
        let data = directory.path().join("data");
        put(&data, &fixture(name));
        let me = if name == THREE {
            VOTER_THREE
        } else {
            VOTER_TWO
        };
        let mut key = [0; 32];
        hex::decode_to_slice(me, &mut key).expect("a proTxHash");
        Self {
            places: Places {
                backend: "goleveldb".to_string(),
                wal: data.join("cs.wal").join("wal"),
                sign_state: Some(data.join("priv_validator_state.json")),
                engine: data.join("engine"),
                data,
            },
            _directory: directory,
            me: key,
        }
    }

    fn run<T>(&self, what: impl FnOnce(&Node<'_>) -> Result<T, MoveError>) -> Result<T, MoveError> {
        let voter = || Ok(Some(self.me));
        what(&Node {
            voter: Some(&voter),
            ..self.full()
        })
    }

    /// The node when it is no validator.
    fn full(&self) -> Node<'_> {
        Node {
            places: &self.places,
            chain_id: "moves",
            initial_height: 1,
            voter: None,
        }
    }

    fn import(&self) -> Result<Imported, MoveError> {
        self.run(|node| import(node, true))
    }

    fn export(&self) -> Result<Exported, MoveError> {
        self.run(export)
    }

    fn store(&self) -> Store {
        let database = RocksDatabase::open(&self.places.blocks()).expect("it opens");
        Store::new(Arc::new(database))
    }

    fn record(&self) -> Option<Record> {
        let mut file = FileRecord::open(&self.places.record()).expect("it opens");
        file.load().expect("it reads")
    }

    fn save(&self, record: &Record) {
        let mut file = FileRecord::open(&self.places.record()).expect("it opens");
        file.save(record).expect("it writes");
    }

    fn tenderdash(&self) -> Tenderdash {
        let scratch = self.places.data.join("looking");
        Tenderdash::open(&self.places.data, &scratch).expect("it opens")
    }

    fn last(&self) -> i64 {
        let range = self.tenderdash().range().expect("it reads");
        range.expect("there are blocks").2
    }

    /// Tenderdash's log since its last block.
    fn entries(&self) -> Vec<Entry> {
        let entries = Wal::new(&self.places.wal).since(self.last());
        entries.expect("it reads").expect("it is whole")
    }
}

fn refusal<T: std::fmt::Debug>(result: Result<T, MoveError>) -> String {
    result.expect_err("it is refused").to_string()
}

fn signing(imported: Imported) -> Signing {
    match imported {
        Imported::Done { signing, .. } => signing,
        Imported::Nothing(reason) => panic!("nothing was done: {reason}"),
    }
}

/// Changes one of Tenderdash's databases.
fn change(home: &Home, name: &str, change: impl FnOnce(&mut Level)) {
    let scratch = home.places.data.join("changing");
    let mut level = Level::open(&home.places.data.join(name), &scratch).expect("it opens");
    change(&mut level);
    let finished = level.finish().expect("it writes");
    finished.publish().expect("it is there");
}

/// Everything in one of Tenderdash's databases.
fn content(home: &Home, name: &str) -> BTreeMap<(i64, Vec<u8>), Vec<u8>> {
    let scratch = home.places.data.join("reading");
    let mut level = Level::open(&home.places.data.join(name), &scratch).expect("it opens");
    let mut content = BTreeMap::new();
    for kind in 0..=20 {
        let entries = level.entries(kind, 0).expect("it reads");
        for entry in entries {
            let (key, value) = entry.expect("it reads");
            content.insert((kind, key), value);
        }
    }
    let state = level.get(&key(&[keys::STATE])).expect("it reads");
    content.extend(state.map(|state| ((keys::STATE, Vec::new()), state)));
    drop(level);
    fs::remove_dir_all(scratch).expect("it goes");
    content
}

/// The parameters of a height. Tenderdash stores them where they changed.
fn params(states: &BTreeMap<(i64, Vec<u8>), Vec<u8>>, height: i64) -> pb::ConsensusParams {
    let stored = &states[&(keys::PARAMS, key(&[keys::PARAMS, height]))];
    let info = ParamsInfo::decode(stored.as_slice()).expect("it decodes");
    match info.params.is_empty() {
        true => params(states, info.last_height_changed),
        false => pb::ConsensusParams::decode(info.params.as_slice()).expect("it decodes"),
    }
}

/// The state that Tenderdash had when a height began.
fn state_before(tenderdash: &mut Tenderdash, last: &ChainState, height: i64) -> ChainState {
    let meta = tenderdash.meta(height - 1).expect("it reads");
    let meta = meta.expect("the block is there");
    let header = meta.header.expect("it has a header");
    ChainState {
        last_height: height - 1,
        previous: Some(PreviousBlock {
            validators_hash: last.validators.hash(),
            proposer: header.proposer_pro_tx_hash.try_into().expect("32 bytes"),
            round: meta.round,
        }),
        ..last.clone()
    }
}

#[test]
fn should_take_over_everything_that_tenderdash_stored() {
    for name in [TWO, THREE] {
        let home = Home::new(name);
        let last = home.last();
        let imported = home.import().expect("it is imported");
        assert!(
            matches!(imported, Imported::Done { blocks: Some((1, to)), added, .. }
                if to == last && added == last),
            "{imported:?}"
        );

        let store = home.store();
        let mut tenderdash = home.tenderdash();
        let state = tenderdash.state().expect("it reads");
        assert_eq!(store.state(&Bls).expect("it reads"), state);
        let mut blocks = tenderdash.blocks(1, last).expect("they are there");
        while let Some(kept) = blocks.next().expect("the block is good") {
            let height = kept.block.height();
            let (block, parts) = store.block(height).expect("it reads").expect("a block");
            assert_eq!((&*block, &*parts), (&kept.block, &kept.parts));
            assert_eq!(
                store.seen_commit(height).expect("it reads"),
                Some(kept.commit)
            );
            let validators = store.validators(&Bls, height).expect("it reads");
            assert_eq!(
                validators.map(|set| set.hash()),
                Some(kept.validators.hash())
            );
            let params = store.encoded_params(height).expect("it reads");
            assert_eq!(params.as_ref(), Some(&*kept.params));
            assert_eq!(
                store.encoded_response(height).expect("it reads"),
                kept.response
            );
            assert!(kept.response.is_some());
        }
        drop(tenderdash);
        for (file, content) in fixture(name) {
            let now = fs::read(home.places.data.join(&file)).expect("it reads");
            assert_eq!(now, content, "{file} is another one");
        }
        assert!(home.places.check().expect("it can start").is_imported);
    }
}

#[test]
fn should_go_on_with_an_import_that_was_interrupted() {
    let home = Home::new(TWO);
    let last = home.last();
    assert!(home.places.check().expect("it can start").is_waiting);
    {
        let mut tenderdash = home.tenderdash();
        let database = RocksDatabase::open(&home.places.unfinished()).expect("it opens");
        let mut past = Past::new(Store::new(Arc::new(database)));
        let mut blocks = tenderdash.blocks(1, 4).expect("they are there");
        while let Some(kept) = blocks.next().expect("the block is good") {
            past.add(&PastBlock {
                block: &kept.block,
                parts: &kept.parts,
                commit: &kept.commit,
                witnesses: kept.witnesses.as_ref(),
                omits_witnesses: kept.omits_witnesses,
                validators: &kept.validators,
                params: &kept.params,
                response: kept.response.as_deref(),
            })
            .expect("it is added");
        }
        past.finish().expect("it writes");
    }
    assert!(refusal(home.places.check()).contains("Run `import` again"));

    let imported = home.import().expect("it goes on");
    assert!(
        matches!(imported, Imported::Done { blocks: Some((1, to)), added, .. }
            if to == last && added == last - 4),
        "{imported:?}"
    );
    let whole = Home::new(TWO);
    whole.import().expect("it is imported");
    let (one, other) = (home.store(), whole.store());
    for height in 1..=last {
        assert_eq!(
            one.block(height).expect("one"),
            other.block(height).expect("one")
        );
        assert_eq!(
            one.digests(height).expect("one"),
            other.digests(height).expect("one")
        );
    }
    assert_eq!(home.record(), whole.record());
    drop((one, other));
    assert!(matches!(home.import(), Ok(Imported::Nothing(_))));
}

#[test]
fn should_refuse_what_it_cannot_move() {
    let mut home = Home::new(TWO);
    home.places.backend = "badgerdb".to_string();
    assert!(refusal(home.import()).contains("only goleveldb"));
    home.places.backend = "goleveldb".to_string();

    let locks = Locks::take(&home.places.data).expect("nobody has them");
    assert!(refusal(home.import()).contains("Tenderdash is running"));
    drop(locks);

    fs::create_dir_all(&home.places.engine).expect("it is made");
    let running = FileRecord::open(&home.places.record()).expect("it opens");
    assert!(refusal(home.import()).contains("the engine is running"));
    drop(running);

    let other = home.run(|node| {
        let node = Node {
            chain_id: "another",
            ..*node
        };
        import(&node, false)
    });
    assert!(refusal(other).contains("the chain moves"));
    assert!(!home.places.blocks().exists());

    // A whole, but wrong block.
    let other = home.places.data.join(BLOCKS).join("000001.log");
    let mut content = fs::read(&other).expect("it reads");
    let middle = content.len() / 2;
    content[middle] ^= 1;
    fs::write(&other, content).expect("it writes");
    home.import().expect_err("a damaged database");
}

#[test]
fn should_do_nothing_without_data() {
    let home = Home::new(TWO);
    fs::remove_dir_all(&home.places.data).expect("it goes");
    assert!(matches!(home.import(), Ok(Imported::Nothing(_))));
    assert!(matches!(home.export(), Ok(Exported::Nothing(_))));
    let origin = home.places.check().expect("it can start");
    assert!(!origin.is_waiting && !origin.is_imported);
}

/// At every height, for every message that the validator signed: had Tenderdash stopped right
/// before it wrote the message, the engine must not sign anything from before it, and nothing at
/// that place that contradicts what is in the log.
#[test]
fn should_know_what_tenderdash_signed_wherever_it_stops() {
    for name in [TWO, THREE] {
        let home = Home::new(name);
        let mut tenderdash = home.tenderdash();
        let last = tenderdash.state().expect("it reads").expect("a state");
        let (mut signatures, mut unlogged, mut rounds) = (0, 0, 0);
        for height in 2..=last.next_height() {
            let state = state_before(&mut tenderdash, &last, height);
            let entries = Wal::new(&home.places.wal).since(height - 1);
            let entries = entries.expect("it reads").expect("it is whole");
            let end = entries
                .iter()
                .position(|entry| *entry == Entry::End(height));
            let entries = &entries[..end.unwrap_or(entries.len())];
            let mut own: BTreeMap<Position, usize> = BTreeMap::new();
            for (index, entry) in entries.iter().enumerate() {
                let signed = match entry {
                    Entry::Input(input) => Signed::of(input),
                    _ => None,
                };
                let record = signed::record(&state, home.me, &entries[..index]);
                let record = record.expect("it can tell");
                if let Some((position, _)) = own.last_key_value() {
                    assert!(record.position >= *position, "{height}: {record:?}");
                    if record.position == *position {
                        assert_ne!(record.digest, [0; 32]);
                    }
                }
                let Some(signed) = signed else {
                    continue;
                };
                let position = signed.position();
                if own.insert(position, index).is_some() {
                    continue;
                }
                signatures += 1;
                rounds = rounds.max(position.round);
                // Nobody saw it yet, so the engine may sign there itself, but nowhere before.
                assert!(record.position < position, "{height}: {record:?}");
                unlogged += usize::from(record.position.height == height);
                let after = signed::record(&state, home.me, &entries[..=index]);
                let after = after.expect("it can tell");
                assert!(after.position >= position);
            }
        }
        assert!(
            signatures > 15 && unlogged > 0 && rounds > 0,
            "{name}: {signatures} {rounds}"
        );
    }
}

#[test]
fn should_keep_the_lock_of_the_last_precommit() {
    let home = Home::new(TWO);
    let mut tenderdash = home.tenderdash();
    let last = tenderdash.state().expect("it reads").expect("a state");
    let mut locked = 0;
    for height in 2..=last.last_height {
        let state = state_before(&mut tenderdash, &last, height);
        let entries = Wal::new(&home.places.wal).since(height - 1);
        let entries = entries.expect("it reads").expect("it is whole");
        let mut lock = None;
        for (index, entry) in entries.iter().enumerate() {
            if *entry == Entry::End(height) {
                break;
            }
            if let Entry::Input(input) = entry {
                if let Some(Signed::Vote(vote)) = Signed::of(input) {
                    if vote.vote_type == VoteType::Precommit && !vote.block_id.is_nil() {
                        lock = Some(Lock::new(vote.round, &vote.block_id));
                    }
                }
            }
            let record = signed::record(&state, home.me, &entries[..=index]);
            let record = record.expect("it can tell");
            assert_eq!(record.lock, lock, "{height}, {index}");
            locked += usize::from(lock.is_some());
        }
    }
    assert!(locked > 0);
}

#[test]
fn should_not_believe_votes_that_nobody_signed() {
    let home = Home::new(TWO);
    let state = home.tenderdash().state().expect("it reads").expect("one");
    let mut entries = home.entries();
    let before = signed::record(&state, home.me, &entries).expect("it can tell");
    for (index, validator) in state.validators.validators.iter().enumerate() {
        for vote_type in [VoteType::Prevote, VoteType::Precommit] {
            let vote = Vote {
                vote_type,
                height: state.next_height(),
                round: 1000,
                block_id: Default::default(),
                pro_tx_hash: validator.pro_tx_hash,
                index: index as i32,
                signature: vec![7; 96],
                extensions: Vec::new(),
            };
            entries.push(Entry::Input(Input::Message {
                message: Message::Vote(Arc::new(vote)),
                from: Some(Peer {
                    id: "somebody".to_string(),
                    connection: 0,
                }),
                received: Time(0),
            }));
        }
    }
    let after = signed::record(&state, home.me, &entries).expect("it can tell");
    assert_eq!(after, before);
}

#[test]
fn should_stay_silent_when_the_log_does_not_tell() {
    type Damage = (&'static str, fn(&Home));
    let damage: [Damage; 6] = [
        ("missing", |home| {
            fs::remove_file(&home.places.wal).expect("it goes");
        }),
        ("damaged", |home| {
            let mut log = fs::read(&home.places.wal).expect("it reads");
            let place = log.len() - 3000;
            log[place] ^= 0x40;
            fs::write(&home.places.wal, log).expect("it writes");
        }),
        ("does not lead up", |home| {
            // A new log, in which a peer tells of an old height.
            let entries = Wal::new(&home.places.wal).since(3).expect("it reads");
            let old = entries
                .expect("it is whole")
                .into_iter()
                .find(|entry| matches!(entry, Entry::Input(Input::Message { from: Some(_), .. })));
            fs::remove_file(&home.places.wal).expect("it goes");
            let next = home.last() + 1;
            let step = Entry::Step {
                height: next,
                round: 0,
                step: Step::Prevote.name().to_string(),
            };
            let entries = [old.expect("a peer's message"), step];
            let wal = Wal::new(&home.places.wal);
            wal.begin(0, &entries, Time(0)).expect("it writes");
        }),
        ("a file of Tenderdash's log is missing", |home| {
            let newest = &home.places.wal;
            fs::copy(newest, newest.with_file_name("wal.001")).expect("it is copied");
            fs::rename(newest, newest.with_file_name("wal.003")).expect("it moves");
            let step = Entry::End(0);
            let wal = Wal::new(newest);
            fs::write(newest, []).expect("it writes");
            wal.append(&[step], Time(0)).expect("it writes");
            let empty = newest.with_file_name("wal.003");
            fs::copy(newest, empty).expect("it is copied");
        }),
        ("dropped damaged parts", |home| {
            let mut log = fs::read(&home.places.wal).expect("it reads");
            log.extend([0xff; 40]);
            let other = home.places.wal.with_file_name("wal.CORRUPTED");
            fs::write(other, log).expect("it writes");
        }),
        ("later height than its log", |home| {
            let state = br#"{"height":"1000","round":0,"step":1}"#;
            let path = home.places.sign_state.as_ref().expect("a file");
            fs::write(path, state).expect("it writes");
        }),
    ];
    for (reason, damage) in damage {
        let home = Home::new(TWO);
        damage(&home);
        let signing = signing(home.import().expect("it is imported"));
        assert!(
            matches!(&signing, Signing::Unknown(told) if told.contains(reason)),
            "{reason}: {signing:?}"
        );
        assert_eq!(home.record(), None);
        // A new chain would let the guard sign at once.
        assert!(home.places.check().expect("it can start").is_imported);

        // It is no wiser after a visit to Tenderdash's side.
        home.export().expect("it is exported");
        let again = home.import().expect("it is imported");
        assert!(
            matches!(&self::signing(again), Signing::Unknown(_)),
            "{reason}"
        );
    }
}

#[test]
fn should_know_that_nothing_is_signed_before_the_state_is_stored() {
    let home = Home::new(BEHIND);
    let next = home.last() + 1;
    home.import().expect("it is imported");
    let record = home.record().expect("a record");
    assert_eq!((record.position.height, record.lock), (next, None));
    assert_eq!(record.position.step, RecordStep::Start);

    let home = Home::new(BEHIND);
    let steps = [Entry::Step {
        height: next,
        round: 0,
        step: "RoundStepPropose".to_string(),
    }];
    let wal = Wal::new(&home.places.wal);
    wal.begin(next - 1, &steps, Time(0)).expect("it writes");
    let signing = signing(home.import().expect("it is imported"));
    assert!(matches!(&signing, Signing::Unknown(told) if told.contains("ahead of its state")));
}

#[test]
fn should_read_a_log_that_ends_in_the_middle_of_a_message() {
    let home = Home::new(TWO);
    let whole = home.entries();
    let mut log = fs::read(&home.places.wal).expect("it reads");
    let end = log.len();
    log.truncate(end - 5);
    fs::write(&home.places.wal, &log).expect("it writes");
    assert_eq!(home.entries(), whole[..whole.len() - 1]);
    // After a power failure the file can have its new length and not its new content.
    log.resize(end, 0);
    fs::write(&home.places.wal, &log).expect("it writes");
    assert_eq!(home.entries(), whole[..whole.len() - 1]);
    log.resize(end + 4096, 0);
    fs::write(&home.places.wal, &log).expect("it writes");
    assert_eq!(home.entries(), whole[..whole.len() - 1]);
}

#[test]
fn should_know_that_a_validator_outside_the_quorum_signed_nothing() {
    let mut home = Home::new(TWO);
    home.me = [1; 32];
    fs::remove_file(&home.places.wal).expect("it goes");
    fs::remove_file(home.places.sign_state.as_ref().expect("a file")).expect("it goes");
    let signing = signing(home.import().expect("it is imported"));
    assert!(matches!(signing, Signing::Known(_)), "{signing:?}");
    let next = home.last() + 1;
    let record = home.record().expect("a record");
    assert_eq!(record, signed::nothing_signed("moves", home.me, next));
}

#[test]
fn should_notice_that_tenderdash_ran_after_the_import() {
    let home = Home::new(TWO);
    home.import().expect("it is imported");
    let held = home.places.hold().expect("nobody has it");
    assert!(refusal(home.import()).contains("Tenderdash is running"));
    drop(held);
    let before = home.record().expect("a record");

    let round = before.position.round;
    let height = home.last() + 1;
    let timeouts = [round + 1, round + 2].map(|round| {
        Entry::Input(Input::Timeout(Timeout {
            duration: SECOND,
            height,
            round,
            step: Step::Propose,
        }))
    });
    let wal = Wal::new(&home.places.wal);
    wal.append(&timeouts, Time(0)).expect("it writes");
    assert!(refusal(home.places.check()).contains("Run `import`"));
    home.import().expect("it is imported again");
    let after = home.record().expect("a record");
    assert!(after.position > before.position, "{after:?}");
    assert!(home.places.check().expect("it can start").is_imported);
    assert!(matches!(home.import(), Ok(Imported::Nothing(_))));
}

#[test]
fn should_sign_again_only_when_an_operator_vouches_for_a_standstill() {
    let home = Home::new(TWO);
    let last = home.last();
    home.import().expect("it is imported");
    let meta = home.store().meta(last).expect("it reads").expect("one");
    let header = meta.header.expect("a header");
    let hash = meta.block_id.expect("one").hash;
    let block_time = Time::from(header.time.expect("a time"));
    let later = block_time.plus(3600 * SECOND);
    let resume = |round, last_block: &[u8], now| {
        let last_block = last_block.try_into().expect("a hash");
        home.run(|node| resume(node, &Resumption { last_block, round }, now))
    };
    let mut old = home.record().expect("a record");
    let block = platform_consensus::BlockId {
        hash: vec![4; 32],
        ..Default::default()
    };
    old.lock = Some(Lock::new(0, &block));
    old.stopped = Some("another process votes".to_string());
    home.save(&old);
    assert!(refusal(resume(9, &[3; 32], later)).contains("is another one"));
    assert!(refusal(resume(9, &hash, block_time.plus(SECOND))).contains("ten minutes"));
    assert!(refusal(resume(0, &hash, later)).contains("round 0"));
    assert_eq!(home.record().as_ref(), Some(&old));

    resume(9, &hash, later).expect("it may sign");
    let record = home.record().expect("a record");
    let position = Position {
        height: last + 1,
        round: 8,
        step: RecordStep::Precommit,
    };
    assert_eq!((record.position, record.stopped), (position, None));
    assert_eq!(record.lock, old.lock);
    // One that has a record goes to the same round, and keeps its lock.
    resume(12, &hash, later).expect("it may sign");
    let record = home.record().expect("a record");
    assert_eq!((record.position.round, record.lock), (11, old.lock));
    assert!(refusal(resume(10, &hash, later)).contains("a later round already"));

    fs::remove_file(home.places.record()).expect("it goes");
    resume(3, &hash, later).expect("it may sign");
    assert_eq!(home.record().expect("a record").position.round, 2);
}

#[test]
fn should_give_back_what_it_took() {
    for name in [TWO, THREE] {
        let home = Home::new(name);
        let entries = home.entries();
        home.import().expect("it is imported");
        let before = [BLOCKS, STATES].map(|name| content(&home, name));
        for database in [BLOCKS, STATES, "evidence.db", "cs.wal"] {
            fs::remove_dir_all(home.places.data.join(database)).expect("it goes");
        }
        let exported = home.export().expect("it is exported");
        assert!(matches!(exported, Exported::Done { needs_version_3, .. }
            if needs_version_3 == (name == THREE)));
        let after = [BLOCKS, STATES].map(|name| content(&home, name));
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1].len(), before[1].len());
        for ((kind, key), value) in &before[1] {
            // The proposers in stored validators count for nothing, see the export.
            if ![keys::VALIDATORS, keys::PARAMS, keys::STATE].contains(kind) {
                assert_eq!(after[1].get(&(*kind, key.clone())), Some(value), "{kind}");
            }
        }
        for height in 1..=home.last() + 1 {
            let params = [&before[1], &after[1]].map(|states| params(states, height));
            assert_eq!(params[0], params[1], "{height}");
        }
        let height = home.last() + 1;
        assert_eq!(
            write_log(&signed::inputs(&home.entries(), height)),
            write_log(&signed::inputs(&entries, height))
        );

        // The state is good for another import.
        let state = home.tenderdash().state().expect("it reads");
        assert_eq!(home.store().state(&Bls).expect("it reads"), state);
    }
}

#[test]
fn should_add_to_what_tenderdash_has() {
    let home = Home::new(TWO);
    let last = home.last();
    home.import().expect("it is imported");
    let whole = [BLOCKS, STATES].map(|name| content(&home, name));
    for database in [BLOCKS, STATES, "evidence.db", "cs.wal"] {
        fs::remove_dir_all(home.places.data.join(database)).expect("it goes");
    }
    put(&home.places.data, &fixture(BEHIND));
    let behind = home.last();
    assert!(behind < last);
    let exported = home.export().expect("it is exported");
    assert!(
        matches!(exported, Exported::Done { added, .. } if added == last - behind),
        "{exported:?}"
    );
    assert_eq!(content(&home, BLOCKS), whole[0]);
    assert_eq!(content(&home, STATES).len(), whole[1].len());
    assert_eq!(home.last(), last);
    let missing = fs::read_to_string(home.places.data.join("missing-index")).expect("a note");
    assert_eq!(missing, format!("{} {last}\n", behind + 1));
}

/// The engine can stop after the application committed a block and before it stored the state.
/// Tenderdash cannot start then without the answer to that block.
#[test]
fn should_give_back_the_answer_to_a_block_without_a_state() {
    let home = Home::new(BEHIND);
    let last = home.last();
    let state = home.tenderdash().state().expect("it reads");
    assert_eq!(state.expect("a state").last_height, last - 1);
    import(&home.full(), false).expect("it is imported");
    let answer = ResponseProcessProposal {
        app_hash: vec![7; 32],
        ..Default::default()
    };
    let store = home.store();
    store.save_response(last, &answer).expect("it writes");
    drop(store);

    export(&home.full()).expect("it is exported");
    let states = content(&home, STATES);
    let stored = &states[&(keys::RESPONSE, key(&[keys::RESPONSE, last]))];
    let stored = Responses::decode(stored.as_slice()).expect("it decodes");
    assert_eq!(stored.process_proposal, answer.encode_to_vec());
    let state = home.tenderdash().state().expect("it reads");
    assert_eq!(state.expect("a state").last_height, last - 1);
}

#[test]
fn should_leave_the_data_to_one_program_at_a_time() {
    let home = Home::new(TWO);
    home.import().expect("it is imported");
    let record = home.record().expect("a record");
    assert_eq!(record.stopped, None);
    for _ in 0..3 {
        home.export().expect("it is exported");
        assert!(refusal(home.places.check()).contains("went back to Tenderdash"));
        assert!(home.record().expect("a record").stopped.is_some());
        assert!(matches!(home.export(), Ok(Exported::Nothing(_))));
        home.import().expect("it is imported again");
        assert!(home.places.check().expect("it can start").is_imported);
        assert_eq!(home.record(), Some(record.clone()));
    }

    // An export that did not come to its end has to be finished, or undone by an import.
    home.places.set_owner(Owner::Nobody).expect("it writes");
    assert!(refusal(home.places.check()).contains("went back"));
    home.import().expect("it is imported again");
    assert_eq!(home.record(), Some(record));
}

/// Tenderdash fetches blocks without a word in its log, and then takes part.
#[test]
fn should_know_what_was_signed_after_blocks_were_fetched() {
    let whole = Home::new(TWO);
    let last = whole.last();
    let entries = Wal::new(&whole.places.wal).since(2).expect("it reads");
    let entries = entries.expect("it is whole");
    let known = signing(whole.import().expect("it is imported"));
    assert!(matches!(known, Signing::Known(_)), "{known:?}");

    let home = Home::new(TWO);
    fs::remove_file(&home.places.wal).expect("it goes");
    let end = |height| {
        let end = entries
            .iter()
            .position(|entry| *entry == Entry::End(height));
        end.expect("the height has an end")
    };
    let logged = [&entries[..=end(4)], &entries[end(last) + 1..]].concat();
    let wal = Wal::new(&home.places.wal);
    wal.begin(2, &logged, Time(0)).expect("it writes");
    assert!(!wal.has_end(last).expect("it reads"));
    assert_eq!(signing(home.import().expect("it is imported")), known);
    assert_eq!(home.record(), whole.record());

    // Tenderdash goes on from the end of the last height only.
    home.export().expect("it is exported");
    assert!(wal.has_end(last).expect("it reads"));
    home.import().expect("it is imported again");
    assert_eq!(home.record(), whole.record());

    // It stopped while it fetched them.
    let home = Home::new(TWO);
    fs::remove_file(&home.places.wal).expect("it goes");
    let wal = Wal::new(&home.places.wal);
    wal.begin(2, &entries[..=end(4)], Time(0))
        .expect("it writes");
    home.import().expect("it is imported");
    let nothing = signed::nothing_signed("moves", home.me, last + 1);
    assert_eq!(home.record(), Some(nothing));
}

#[test]
fn should_finish_an_export_before_it_takes_over_again() {
    let home = Home::new(TWO);
    home.import().expect("it is imported");
    let (last, record) = (home.last(), home.record());
    for database in [BLOCKS, STATES] {
        // They are there, and empty.
        change(&home, database, |level| {
            for kind in 0..=20 {
                let entries = level.entries(kind, 0).expect("it reads");
                for entry in entries {
                    level.delete(&entry.expect("it reads").0);
                }
            }
            level.delete(&key(&[keys::STATE]));
        });
    }
    home.places.set_owner(Owner::Nobody).expect("it writes");

    home.import().expect("it is imported again");
    assert_eq!(home.last(), last);
    assert_eq!(home.store().range().expect("it reads"), Some((1, last)));
    assert_eq!(home.record(), record);
}

#[test]
fn should_stay_stopped_while_another_process_may_vote() {
    let home = Home::new(TWO);
    let stopped = Record {
        stopped: Some("another process votes".to_string()),
        ..signed::nothing_signed("moves", home.me, 1)
    };
    fs::create_dir_all(&home.places.engine).expect("it is made");
    home.save(&stopped);
    home.import().expect("it is imported");
    let record = home.record().expect("a record");
    assert!(record.position.height > 1);
    assert_eq!(record.stopped, stopped.stopped);

    // Also when nobody can tell any more what was signed, or who this validator is.
    home.export().expect_err("it may still vote");
    fs::remove_file(home.places.engine.join("owner.json")).expect("it goes");
    fs::remove_dir_all(home.places.blocks()).expect("it goes");
    fs::remove_file(&home.places.wal).expect("it goes");
    let nobody = || Ok(None);
    let unknown = Node {
        voter: Some(&nobody),
        ..home.full()
    };
    let imported = import(&unknown, true).expect("it is imported");
    assert!(matches!(signing(imported), Signing::Stopped(_)));
    fs::remove_file(home.places.engine.join("owner.json")).expect("it goes");
    fs::remove_dir_all(home.places.blocks()).expect("it goes");
    let imported = home.import().expect("it is imported");
    assert!(matches!(signing(imported), Signing::Stopped(_)));
    assert_eq!(home.record().expect("a record").stopped, stopped.stopped);

    // And after the node was no validator for a while.
    export(&home.full()).expect("it signs nothing");
    assert_eq!(home.record().expect("a record").stopped, stopped.stopped);
}

#[test]
fn should_begin_anew_when_the_other_process_is_gone() {
    let home = Home::new(TWO);
    home.import().expect("it is imported");
    assert!(refusal(home.run(begin_anew)).contains("did not stop"));
    home.save(&Record {
        stopped: Some("another process votes".to_string()),
        ..home.record().expect("a record")
    });
    home.run(begin_anew).expect("it begins anew");
    assert_eq!(home.record(), None);
}

#[test]
fn should_go_back_after_a_time_as_no_validator() {
    let home = Home::new(TWO);
    let last = home.last();
    fs::create_dir_all(&home.places.engine).expect("it is made");
    // What it signed long ago says nothing about what Tenderdash signed since.
    home.save(&signed::nothing_signed("moves", home.me, 1));
    import(&home.full(), true).expect("it is imported");
    assert_eq!(home.record(), None);

    // Tenderdash is some blocks behind the engine, which signed nothing.
    let note = home.places.engine.join("owner.json");
    let idle_since = |time: Time| {
        let text = fs::read(&note).expect("it reads");
        let mut value: serde_json::Value = serde_json::from_slice(&text).expect("JSON");
        assert!(value["idle_since"].is_i64());
        value["idle_since"] = i64::try_from(time.0).expect("it fits").into();
        fs::write(&note, value.to_string()).expect("it writes");
    };
    let time = |height| {
        let meta = home.store().meta(height).expect("it reads").expect("one");
        Time::from(meta.header.expect("a header").time.expect("a time"))
    };
    let (before, at_last) = (time(last - 1), time(last));
    for database in [BLOCKS, STATES, "evidence.db", "cs.wal"] {
        fs::remove_dir_all(home.places.data.join(database)).expect("it goes");
    }
    put(&home.places.data, &fixture(BEHIND));
    idle_since(at_last);
    assert!(refusal(home.export()).contains("does not know yet"));
    idle_since(before.plus(-60 * SECOND));
    assert!(matches!(home.export(), Ok(Exported::Done { .. })));
}

/// Inside a batch the signature of a quorum's last block vouches for its earlier commits, but it
/// must never vouch for another quorum's. A made-up quorum that takes over at the end of a batch,
/// with no valid signature on the true quorum's last block, has to be refused.
#[test]
fn should_refuse_a_quorum_that_takes_over_inside_a_batch() {
    use platform_consensus::{Block, Commit, PartSet, QuorumKey};

    use crate::import::check_commits;

    let home = Home::new(TWO);
    let last = home.last();
    let mut tenderdash = home.tenderdash();
    let mut blocks = tenderdash.blocks(1, last).expect("they are there");
    let mut kept = Vec::new();
    while let Some(one) = blocks.next().expect("a good block") {
        kept.push(one);
    }
    check_commits("moves", &kept).expect("the true blocks verify together");
    let count = kept.len();
    assert!(count >= 2);

    // Members sign for a type of quorum too, which the hash of a quorum does not cover.
    let right = kept[count - 2].validators.clone();
    let mut other = (*right).clone();
    other.quorum_type += 1;
    kept[count - 2].validators = Arc::new(other);
    assert!(check_commits("moves", &kept).is_err());
    kept[count - 2].validators = right;

    let forger = QuorumKey::from_seed(&[66; 32]).expect("a key");
    let mut forged = (*kept[count - 1].validators).clone();
    forged.threshold_public_key = forger.public_key().to_vec();
    forged.quorum_hash = [66; 32];
    let forged = Arc::new(forged);

    let remake = |block: &Block, change: &dyn Fn(&mut pb::Block)| {
        let mut block = block.to_proto();
        change(&mut block);
        let parts = PartSet::from_bytes(&block.encode_to_vec());
        (Block::from_stored_parts(&parts).expect("a block"), parts)
    };

    // The true quorum's last block names the forger's quorum next, and keeps its real commit
    // signature, which no longer matches its new block ID.
    let forged_hash = forged.hash();
    let (block, parts) = remake(&kept[count - 2].block, &|block| {
        block
            .header
            .as_mut()
            .expect("a header")
            .next_validators_hash = forged_hash.to_vec();
    });
    kept[count - 2].commit.block_id = block.id.clone();
    (kept[count - 2].block, kept[count - 2].parts) = (block, parts);
    let commit = kept[count - 2].commit.clone();

    // The last block is signed only by the made-up quorum, and holds the block above as its last
    // commit, so the hash chain still links.
    let (block, parts) = remake(&kept[count - 1].block, &|block| {
        let header = block.header.as_mut().expect("a header");
        header.last_block_id = Some(commit.block_id.to_proto());
        header.last_commit_hash =
            platform_consensus::digest::commit_hash(&commit.threshold_block_signature).to_vec();
        header.validators_hash = forged_hash.to_vec();
        header.next_validators_hash = forged_hash.to_vec();
        block.last_commit = Some(commit.to_proto());
    });
    let mut commit = Commit {
        block_id: block.id.clone(),
        quorum_hash: forged.quorum_hash.to_vec(),
        threshold_vote_extensions: Vec::new(),
        ..kept[count - 1].commit.clone()
    };
    commit.threshold_block_signature = forger
        .sign(&forged.sign_hash(&commit.sign_item("moves")))
        .to_vec();
    kept[count - 1].commit = commit;
    (kept[count - 1].block, kept[count - 1].parts) = (block, parts);
    kept[count - 1].validators = forged;

    // The forger's own last block verifies, but the true quorum's last block does not, and the
    // batch as a whole is refused because a changed quorum is never taken on trust.
    check_commits("moves", &kept[count - 1..]).expect("the forger signed its own block");
    let refused = check_commits("moves", &kept[count - 2..=count - 2]).expect_err("no signature");
    assert!(refused
        .to_string()
        .contains(&format!("height {}", kept[count - 2].commit.height)));
    check_commits("moves", &kept).expect_err("a batch with a quorum that takes over is refused");
}

#[test]
fn should_refuse_a_bad_commit_however_often_it_is_asked() {
    let last = Home::new(TWO).last();
    for height in [1, 2, last] {
        let home = Home::new(TWO);
        change(&home, BLOCKS, |level| {
            let place = key(&[keys::SEEN_COMMIT_AT, height]);
            let commit = level.get(&place).expect("it reads").expect("a commit");
            let mut commit = pb::Commit::decode(commit.as_slice()).expect("it decodes");
            let other = level.get(&key(&[keys::SEEN_COMMIT_AT, 3]));
            let other = other.expect("it reads").expect("a commit");
            let other = pb::Commit::decode(other.as_slice()).expect("it decodes");
            commit.threshold_block_signature = other.threshold_block_signature;
            level
                .put(&place, &commit.encode_to_vec())
                .expect("it writes");
        });
        for _ in 0..2 {
            assert!(refusal(home.import()).contains(&format!("height {height}")));
        }
    }
}

#[test]
fn should_check_where_an_import_goes_on() {
    let home = Home::new(TWO);
    change(&home, BLOCKS, |level| {
        let place = key(&[keys::BLOCK_META, 4]);
        let meta = level.get(&place).expect("it reads").expect("a block");
        let mut meta = pb::BlockMeta::decode(meta.as_slice()).expect("it decodes");
        let header = meta.header.as_mut().expect("a header");
        header.next_validators_hash = vec![1; 32];
        level.put(&place, &meta.encode_to_vec()).expect("it writes");
    });
    let mut tenderdash = home.tenderdash();
    let mut blocks = tenderdash.blocks(5, home.last()).expect("they are there");
    assert!(refusal(blocks.next().map(|_| ())).contains("names other validators"));
}

#[test]
fn should_not_take_unchecked_witnesses_for_checked_ones() {
    assert_eq!(omits_witnesses(Some(&[1])), Ok(false));
    assert_eq!(omits_witnesses(Some(&[2])), Ok(true));
    assert_eq!(omits_witnesses(None), Ok(true));
    for odd in [&[][..], &[0], &[3], &[1, 1]] {
        assert!(omits_witnesses(Some(odd)).is_err(), "{odd:?}");
    }
}

#[test]
fn should_not_leave_tenderdash_with_a_signature_it_cannot_know() {
    let home = Home::new(TWO);
    home.import().expect("it is imported");
    let record = home.record().expect("a record");
    let ahead = Record {
        position: Position {
            height: record.position.height,
            round: 7,
            step: RecordStep::Prevote,
        },
        digest: [1; 32],
        ..record.clone()
    };
    home.save(&ahead);
    let before = content(&home, BLOCKS);
    assert!(refusal(home.export()).contains("stop it after the next block"));

    home.save(&Record {
        stopped: Some("another process votes".to_string()),
        ..record.clone()
    });
    assert!(refusal(home.export()).contains("another process"));
    assert_eq!(content(&home, BLOCKS), before);
    assert!(home.places.check().is_ok());

    home.save(&record);
    let log = home
        .places
        .log()
        .join(format!("{:020}.log", home.last() + 1));
    let mut file = fs::File::create(log).expect("it is made");
    let lost = Input::Signed {
        round: 0,
        lock: None,
    };
    file.write_all(&write_log(&[lost])).expect("it writes");
    assert!(refusal(home.export()).contains("became of its last signature"));
}
#[test]
fn should_stay_behind_what_tenderdash_signed_last() {
    let home = Home::new(TWO);
    let state = home.tenderdash().state().expect("it reads").expect("one");
    let record = signed::record(&state, home.me, &home.entries()).expect("it can tell");
    let Position { height, round, .. } = record.position;
    let told = |height: i64, round: i32, step: u8| {
        let mut record = record.clone();
        let state = format!(r#"{{"height":"{height}","round":{round},"step":{step}}}"#);
        signed::follow_signer(&mut record, state.as_bytes()).map(|()| record)
    };
    assert_eq!(told(height, round, 0), Ok(record.clone()));
    let raised = told(height, round + 1, 3).expect("it can tell");
    let prevote = Position {
        height,
        round: round + 1,
        step: RecordStep::Prevote,
    };
    assert_eq!((raised.position, raised.digest), (prevote, [0; 32]));
    told(height + 1, 0, 1).expect_err("the log ends before that");
}

#[test]
fn should_keep_tenderdashs_signer_behind_what_the_engine_signed() {
    let home = Home::new(TWO);
    home.import().expect("it is imported");
    let record = home.record().expect("a record");
    home.export().expect("it is exported");
    let path = home.places.sign_state.as_ref().expect("a file");
    let state = fs::read(path).expect("it reads");
    let told = signed::signer_position(&state).expect("a position");
    assert!(told >= record.position);
    if told == record.position {
        let state: serde_json::Value = serde_json::from_slice(&state).expect("it is JSON");
        assert_eq!(state.get("block_signature"), None);
    }
}
