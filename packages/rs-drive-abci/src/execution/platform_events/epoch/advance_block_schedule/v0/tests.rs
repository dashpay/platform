//! A chain whose blocks do nothing but settle what holds for the next ones.

use crate::config::PlatformConfig;
use crate::execution::engine::rules_change::{brings_news, term_update, EngineRules, RulesChange};
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::validator_set::ValidatorSet;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::bls::SecretKey;
use dpp::core_types::validator::v0::ValidatorV0;
use dpp::core_types::validator_set::v0::ValidatorSetV0;
use dpp::dashcore::{ProTxHash, PubkeyHash, QuorumHash};
use dpp::version::mocks::v10_test::TEST_PROTOCOL_VERSION_10;
use dpp::version::mocks::v11_test::TEST_PROTOCOL_VERSION_11;
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::{
    BlockMarkV0, BlockMarks, BlockRulesV0, BlockSchedule, BlockScheduleV0, ValidatorTermV0,
};
use indexmap::IndexMap;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const HOUR_MS: u64 = 3_600_000;
const EPOCH_MS: u64 = 1_000 * HOUR_MS;
const START_MS: u64 = 1_700_000_000_000;

fn quorum(number: u8, members: &[u8]) -> (QuorumHash, ValidatorSet) {
    let mut rng = StdRng::seed_from_u64(number.into());
    let members = members.iter().map(|member| {
        let pro_tx_hash = ProTxHash::from_byte_array([*member; 32]);
        let validator = ValidatorV0 {
            pro_tx_hash,
            public_key: Some(SecretKey::random(&mut rng).public_key()),
            node_ip: format!("10.0.0.{member}"),
            node_id: PubkeyHash::from_byte_array([*member; 20]),
            core_port: 1,
            platform_http_port: 2,
            platform_p2p_port: 3,
            is_banned: false,
        };
        (pro_tx_hash, validator)
    });
    let members = members.collect();
    let quorum_hash = QuorumHash::from_byte_array([number; 32]);
    let quorum = ValidatorSet::V0(ValidatorSetV0 {
        quorum_hash,
        quorum_index: None,
        core_height: 100 - u32::from(number),
        members,
        threshold_public_key: SecretKey::random(&mut StdRng::seed_from_u64(77)).public_key(),
    });
    (quorum_hash, quorum)
}

struct Chain {
    platform: TempPlatform<MockCoreRPCLike>,
    state: PlatformState,
    height: u64,
    time_ms: u64,
    epoch: u16,
    /// The block after which each version was settled for the next epoch, and what it settled.
    next_version: u32,
    /// What each block told the consensus engine.
    told: BTreeMap<u64, EngineRules>,
    /// The rules of every height that a block had.
    rules: BTreeMap<u64, BlockRulesV0>,
    proposers: Vec<(u64, u8)>,
}

impl Chain {
    /// Quorums of four, of which three decide.
    fn new(quorums: &[(u8, &[u8])]) -> Self {
        let mut config = PlatformConfig::default();
        config.validator_set.quorum_size = 4;
        config.execution.epoch_time_length_s = EPOCH_MS / 1000;
        config.abci.genesis_height = 1;
        let platform = TestPlatformBuilder::new()
            .with_config(config)
            .build_with_mock_rpc()
            .set_genesis_state();
        platform.drive.set_genesis_time(START_MS);
        let mut state = platform.state.load().as_ref().clone();
        let quorums: IndexMap<_, _> = quorums
            .iter()
            .map(|(number, members)| quorum(*number, members))
            .collect();
        let (first, _) = quorums.get_index(0).expect("a quorum");
        state.set_current_validator_set_quorum_hash(*first);
        state.set_validator_sets(quorums);
        Self {
            platform,
            state,
            height: 0,
            time_ms: START_MS,
            epoch: 0,
            next_version: PlatformVersion::latest().protocol_version,
            told: BTreeMap::new(),
            rules: BTreeMap::new(),
            proposers: Vec::new(),
        }
    }

    fn version(&self) -> &'static PlatformVersion {
        PlatformVersion::latest()
    }

    fn schedule(&self) -> Option<BlockScheduleV0> {
        let schedule = self
            .platform
            .drive
            .fetch_block_schedule(None, self.version());
        let BlockSchedule::V0(schedule) = schedule.expect("expected to read the schedule")?;
        Some(schedule)
    }

    fn term(&self, number: u64) -> Option<ValidatorTermV0> {
        let terms = self
            .platform
            .drive
            .fetch_validator_terms(None, self.version());
        terms
            .expect("expected to read the terms")?
            .term(number)
            .cloned()
    }

    /// The one who proposes the next block: the next in the order of the list.
    fn next_proposer(&self) -> u8 {
        let schedule = self
            .schedule()
            .filter(|schedule| schedule.rules[1].term > 0);
        let Some(schedule) = schedule else {
            return 1;
        };
        let [this, next, ..] = schedule.rules;
        let term = self.term(next.term).expect("the next validators");
        let proposers: Vec<_> = term.proposers().map(|hash| hash[0]).collect();
        let last = self.proposers.last().filter(|_| this.term == next.term);
        let later = last.and_then(|(_, last)| proposers.iter().find(|one| *one > last));
        *later.unwrap_or(&proposers[0])
    }

    /// Adds a block that comes so much later, with what Dash Core changed for it.
    fn add(&mut self, later_ms: u64, change: impl FnOnce(&mut PlatformState)) {
        let schedule = self.schedule();
        let proposer = self.next_proposer();
        self.height += 1;
        self.time_ms += later_ms;
        let rules = schedule.as_ref().map(|schedule| schedule.rules[1].clone());
        let version = rules.as_ref().map(|rules| rules.protocol_version);
        let version = version.unwrap_or(self.version().protocol_version);
        let version = PlatformVersion::get(version).expect("a known version");
        let settling = schedule.and_then(|schedule| schedule.settling_block_time_ms());
        let epoch = settling.map_or(0, |time_ms| ((time_ms - START_MS) / EPOCH_MS) as u16);
        self.epoch = self.epoch.max(epoch);

        let mut state = self.state.clone();
        change(&mut state);
        state.set_next_epoch_protocol_version(self.next_version);
        let block_info = BlockInfo {
            time_ms: self.time_ms,
            height: self.height,
            core_height: 1,
            epoch: Epoch::new(self.epoch).expect("an epoch"),
        };
        let transaction = self.platform.drive.grove.start_transaction();
        self.platform
            .advance_block_schedule(
                &block_info,
                [proposer; 32],
                &self.state,
                &state,
                &transaction,
                version,
            )
            .expect("expected to settle the next rules");
        let told = self.platform.engine_rules(&state, &transaction, version);
        let told = told
            .expect("expected to read the rules")
            .expect("some rules");
        self.told.insert(self.height, told);
        let commit = self
            .platform
            .drive
            .commit_transaction(transaction, &version.drive);
        commit.expect("expected to commit");

        let schedule = self.schedule().expect("a schedule");
        let term = self
            .term(schedule.rules[1].term)
            .expect("the next validators");
        let quorum_hash = QuorumHash::from_byte_array(match self.term(schedule.rules[0].term) {
            Some(term) => term.quorum_hash,
            None => term.quorum_hash,
        });
        self.rules.insert(self.height, schedule.rules[0].clone());
        for (later, rules) in (1..).zip(&schedule.rules[1..]) {
            let known = self.rules.insert(self.height + later, rules.clone());
            // What was settled stays.
            let is_start = rules.ordered_from == self.height + 1;
            assert!(is_start || known.is_none_or(|known| known == *rules));
        }
        self.proposers.push((schedule.rules[0].term, proposer));
        state.set_last_committed_block_info(Some(
            ExtendedBlockInfoV0 {
                basic_info: block_info,
                app_hash: [0; 32],
                quorum_hash: quorum_hash.to_byte_array(),
                block_id_hash: [0; 32],
                proposer_pro_tx_hash: [proposer; 32],
                signature: [0; 96],
                round: 0,
            }
            .into(),
        ));
        state.set_current_validator_set_quorum_hash(QuorumHash::from_byte_array(term.quorum_hash));
        self.state = state;
    }

    fn add_many(&mut self, count: u64, later_ms: u64) {
        for _ in 0..count {
            self.add(later_ms, |_| {});
        }
    }

    /// The heights whose term is another one than that of the height before, with their quorums.
    fn hand_overs(&self) -> Vec<(u64, u8)> {
        let pairs = self.rules.iter().zip(self.rules.iter().skip(1));
        pairs
            .filter(|((_, one), (_, other))| one.term != other.term)
            .filter_map(|(_, (height, rules))| {
                Some((*height, self.term(rules.term)?.quorum_hash[0]))
            })
            .collect()
    }

    /// What was announced has to be what the block two heights later changes for the next one.
    fn check_announcements(&self) {
        for (height, told) in &self.told {
            let (Some(before), Some(rules)) =
                (self.rules.get(&(height + 2)), self.rules.get(&(height + 3)))
            else {
                continue;
            };
            let is_start = rules.ordered_from > 0 && before.ordered_from == 0;
            let RulesChange {
                params,
                validators,
                protocol_version,
            } = &told.announced;
            assert_eq!(validators.is_some(), before.term != rules.term);
            let has_other_params = (before.params_version, before.ordered_from)
                != (rules.params_version, rules.ordered_from);
            assert!(is_start || params.is_some() == has_other_params);
            assert_eq!(
                *protocol_version,
                (before.protocol_version != rules.protocol_version)
                    .then_some(rules.protocol_version)
            );
            if let Some((_, ordering)) = params {
                assert_eq!(ordering.ordered_from, rules.ordered_from);
            }
        }
    }
}

fn ban(state: &mut PlatformState, member: u8, is_banned: bool) {
    let hashes: Vec<_> = state.validator_sets().keys().copied().collect();
    for quorum_hash in hashes {
        let quorum = state.validator_set_mut(&quorum_hash).expect("a quorum");
        let ValidatorSet::V0(quorum) = quorum;
        let member = quorum
            .members
            .get_mut(&ProTxHash::from_byte_array([member; 32]));
        if let Some(member) = member {
            member.is_banned = is_banned;
        }
    }
}

fn remove(state: &mut PlatformState, member: u8) {
    let hashes: Vec<_> = state.validator_sets().keys().copied().collect();
    for quorum_hash in hashes {
        let quorum = state.validator_set_mut(&quorum_hash).expect("a quorum");
        let ValidatorSet::V0(quorum) = quorum;
        quorum
            .members
            .remove(&ProTxHash::from_byte_array([member; 32]));
    }
}

fn members(term: &ValidatorTermV0) -> Vec<(u8, bool)> {
    let members = term.members.iter();
    members
        .map(|member| (member.pro_tx_hash[0], member.proposes))
        .collect()
}

#[test]
fn should_start_with_the_quorum_that_is_there_and_order_ahead_from_the_next_block_on() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8])]);
    chain.add(1000, |state| ban(state, 3, true));
    let version = PlatformVersion::latest().protocol_version;
    let next = BlockRulesV0 {
        protocol_version: version,
        params_version: version,
        term: 1,
        ordered_from: 2,
    };
    let schedule = chain.schedule().expect("a schedule");
    assert_eq!(schedule.rules[1..], [next.clone(), next.clone(), next]);
    let term = chain.term(1).expect("the first term");
    assert_eq!(term.quorum_hash, [1; 32]);
    assert_eq!(
        members(&term),
        [(1, true), (2, true), (3, false), (4, true)]
    );
    let told = &chain.told[&1];
    assert_eq!(told.ordering.ordered_from, 2);
    assert_eq!(told.only_voters, [[3; 32]].into());
    assert_eq!(told.announced, RulesChange::default());
}

#[test]
fn should_end_a_term_after_an_hour_when_each_proposer_had_its_turns() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8]), (3, &[1, 5, 9])]);
    // Something over half an hour, so three blocks are enough for the first term.
    for _ in 0..40 {
        chain.add(HOUR_MS / 13, |_| {});
    }
    chain.check_announcements();
    let quorums: Vec<_> = chain.hand_overs().into_iter().map(|(_, one)| one).collect();
    // Only the last two terms are known.
    assert!(!quorums.is_empty());
    let mut turns: BTreeMap<(u64, u8), usize> = BTreeMap::new();
    for (term, proposer) in &chain.proposers {
        *turns.entry((*term, *proposer)).or_default() += 1;
    }
    let last = chain.proposers.last().map(|(term, _)| *term).unwrap();
    assert!(last >= 3, "{last} terms");
    for term in 1..last {
        // The block before the first term counts for its first proposer.
        let of_term = turns.iter().filter(|((one, _), _)| *one == term);
        let counts: std::collections::BTreeSet<_> = of_term.map(|(_, count)| *count).collect();
        assert_eq!(counts.len(), 1, "term {term}: {turns:?}");
    }
}

#[test]
fn should_keep_the_list_of_a_term_whatever_happens_to_its_members() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8])]);
    chain.add(1000, |state| ban(state, 2, true));
    let first = chain.term(1);
    chain.add(1000, |state| ban(state, 2, false));
    chain.add(1000, |state| ban(state, 1, true));
    chain.add(1000, |state| remove(state, 4));
    chain.add(1000, |state| remove(state, 6));
    chain.add(1000, |state| ban(state, 7, true));
    assert_eq!(chain.term(1), first);
    // The next term starts with those who are there when it is settled.
    while chain.term(2).is_none() {
        chain.add(HOUR_MS / 4, |_| {});
    }
    assert_eq!(chain.term(1), first);
    let second = chain.term(2).expect("the second term");
    assert_eq!(members(&second), [(5, true), (7, false), (8, true)]);
    chain.add(1000, |state| ban(state, 5, true));
    chain.add(1000, |state| ban(state, 8, true));
    assert_eq!(chain.term(2), Some(second));
    chain.check_announcements();
}

#[test]
fn should_name_the_validators_of_the_term_to_a_node_that_begins_with_a_snapshot() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    chain.add(1000, |state| ban(state, 2, true));
    chain.add(1000, |state| {
        ban(state, 2, false);
        remove(state, 3);
    });
    let state = Arc::new(chain.state.clone());
    chain.platform.state.store(state);
    let (update, only_voters) = chain.platform.next_validators().unwrap();
    let named = update.validator_updates.iter();
    let named: Vec<_> = named.map(|one| one.pro_tx_hash[0]).collect();
    assert_eq!(named, [1, 2, 3, 4], "whoever left votes on");
    assert_eq!(
        only_voters,
        BTreeSet::from([[2; 32]]),
        "until the term ends"
    );
}

#[test]
fn should_tell_the_engine_only_what_it_did_not_know_of_the_members_of_a_term() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    chain.add(1000, |_| {});
    let term = chain.term(1).expect("a term");
    let with_all = chain.state.clone();
    let mut without = with_all.clone();
    remove(&mut without, 4);
    let is_news = |new: &PlatformState, old: &PlatformState| {
        brings_news(&term_update(&term, new), &term_update(&term, old))
    };
    assert!(!is_news(&with_all, &with_all));
    assert!(!is_news(&without, &with_all), "it votes on");
    assert!(is_news(&with_all, &without), "a node that hears of it");
}

#[test]
fn should_let_all_members_propose_when_those_who_are_not_banned_could_all_be_missing() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    chain.add(1000, |state| {
        for member in [1, 2, 3] {
            ban(state, member, true);
        }
    });
    let term = chain.term(1).expect("a term");
    assert!(members(&term).iter().all(|(_, proposes)| *proposes));
}

#[test]
fn should_pass_over_a_quorum_that_lost_too_many_members() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8]), (3, &[9, 10, 11])]);
    chain.add(1000, |state| {
        remove(state, 5);
        remove(state, 6);
    });
    while chain.term(2).is_none() {
        chain.add(HOUR_MS / 4, |_| {});
    }
    assert_eq!(chain.term(2).map(|term| term.quorum_hash), Some([3; 32]));

    // A quorum goes on when no other one is left.
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6])]);
    chain.add_many(30, HOUR_MS / 4);
    assert!(chain.hand_overs().is_empty() || chain.term(2).is_none());
}

#[test]
fn should_hand_over_three_blocks_after_dash_core_dropped_the_quorum() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8])]);
    chain.add_many(3, 1000);
    chain.add(1000, |state| {
        state.remove_validator_set(&QuorumHash::from_byte_array([1; 32]));
    });
    let terms = |chain: &Chain| chain.schedule().unwrap().rules.map(|rules| rules.term);
    assert_eq!(terms(&chain), [1, 1, 1, 2]);
    chain.add_many(2, 1000);
    assert_eq!(terms(&chain), [1, 2, 2, 2]);
    // The last block of the old quorum still needs its key.
    let transaction = chain.platform.drive.grove.start_transaction();
    let key = chain
        .platform
        .term_public_key(&[1; 32], &transaction, chain.version())
        .expect("expected to read the key");
    assert!(key.is_some());
    drop(transaction);
    chain.add_many(1, 1000);
    assert_eq!(chain.proposers.last(), Some(&(2, 5)));
    chain.check_announcements();
}

#[test]
fn should_change_the_version_with_the_first_block_of_an_epoch_and_its_parameters_three_later() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    let (old, new) = (chain.next_version, TEST_PROTOCOL_VERSION_10);
    chain.add_many(5, 1000);
    chain.next_version = new;
    chain.add(EPOCH_MS, |_| {});
    let last_old = chain.height + 2;
    chain.add_many(8, 1000);
    let versions = |height: u64| {
        let rules = &chain.rules[&height];
        (rules.protocol_version, rules.params_version)
    };
    assert_eq!(versions(last_old), (old, old));
    assert_eq!(versions(last_old + 1), (new, old));
    assert_eq!(versions(last_old + 3), (new, old));
    assert_eq!(versions(last_old + 4), (new, new));
    chain.check_announcements();
}

#[test]
fn should_not_change_the_version_while_an_earlier_epoch_is_about_to_begin() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    chain.add_many(5, 1000);
    let old = chain.next_version;
    // Two epochs begin in a row. The version of the second one follows from votes in the first.
    chain.add(EPOCH_MS, |_| {});
    let first = chain.height + 3;
    chain.next_version = TEST_PROTOCOL_VERSION_10;
    chain.add(EPOCH_MS, |_| {});
    chain.add_many(6, 1000);
    assert_eq!(chain.rules[&first].protocol_version, old);
    assert_eq!(chain.rules[&(first + 1)].protocol_version, old);
    assert_eq!(chain.epoch, 2);
    chain.add(EPOCH_MS, |_| {});
    chain.add_many(3, 1000);
    let last = chain.rules[&chain.height].protocol_version;
    assert_eq!(last, TEST_PROTOCOL_VERSION_10);
}

#[test]
fn should_go_back_to_serial_blocks_and_forward_with_the_version() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8])]);
    let ahead = chain.next_version;
    chain.add_many(5, 1000);
    chain.next_version = TEST_PROTOCOL_VERSION_11;
    chain.add(EPOCH_MS, |_| {});
    chain.next_version = ahead;
    chain.add_many(20, 1000);
    let stretch = |chain: &Chain| -> Vec<_> {
        let mut last = None;
        let changes = chain.rules.iter().filter(|(_, rules)| {
            let is_new = last != Some(rules.ordered_from);
            last = Some(rules.ordered_from);
            is_new
        });
        changes
            .map(|(height, rules)| (*height, rules.ordered_from))
            .collect()
    };
    let changes = stretch(&chain);
    assert_eq!(changes.len(), 3, "{changes:?}");
    assert_eq!(changes[..2], [(1, 0), (2, 2)]);
    let (serial, 0) = changes[2] else {
        panic!("{changes:?}")
    };
    // Terms go on in serial blocks.
    chain.add_many(6, HOUR_MS);
    assert!(chain.proposers.iter().any(|(term, _)| *term > 2));
    chain.add(EPOCH_MS, |_| {});
    chain.add_many(20, 1000);
    let changes = stretch(&chain);
    assert_eq!(changes.len(), 4, "{changes:?}");
    let (first, from) = changes[3];
    assert_eq!(first, from);
    assert!(first > serial);
    // The parameters are those of today in between, and the others after it.
    let version = chain.version();
    let ordering = version.consensus.ordering.expect("orders");
    for (height, told) in &chain.told {
        let next = &chain.rules[&(height + 1)];
        let interval = match next.ordered_from {
            0 => 0,
            _ => ordering.block_interval_ms,
        };
        assert_eq!(told.ordering.block_interval_ms, interval);
    }
    chain.check_announcements();
}

#[test]
fn should_mark_the_first_block_of_each_ten_minutes_for_two_days() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    const STEP_MS: u64 = 5 * 60_000 + 1;
    const COUNT: u64 = 650;
    chain.add_many(COUNT, STEP_MS);
    let marks = chain
        .platform
        .drive
        .fetch_block_marks(None, chain.version());
    let BlockMarks::V0(marks) = marks.unwrap().expect("marks");

    let last = chain.time_ms;
    let blocks = (1..=COUNT).map(|height| BlockMarkV0 {
        time_ms: last - (COUNT - height) * STEP_MS,
        height,
    });
    let is_first = |block: &BlockMarkV0| {
        let stretch = |time_ms: u64| time_ms / 600_000;
        block.height == 1 || stretch(block.time_ms) != stretch(block.time_ms - STEP_MS)
    };
    let mut expected: Vec<_> = blocks.filter(is_first).collect();
    let oldest_ms = expected.last().unwrap().time_ms - 48 * HOUR_MS;
    expected.retain(|block| block.time_ms >= oldest_ms);
    assert_eq!(marks, expected);
    let constants = &chain.version().drive_abci.validation_and_processing;
    let most = constants.event_constants.max_block_marks();
    assert!(marks.len() > 280 && marks.len() as u64 <= most);
}

/// The first orders go by the parameters of the version that they run at.
#[test]
fn should_not_order_ahead_while_the_parameters_of_a_new_version_are_on_their_way() {
    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    chain.add(1000, |_| {});
    let mut schedule = chain.schedule().expect("a schedule");
    for rules in &mut schedule.rules {
        (rules.ordered_from, rules.params_version) = (0, 17);
    }
    let stored = chain.platform.drive.store_block_schedule(
        &BlockSchedule::V0(schedule),
        None,
        chain.version(),
    );
    stored.expect("expected to store it");
    chain.rules.clear();
    let mut starts = Vec::new();
    for _ in 0..4 {
        chain.add(1000, |_| {});
        starts.push(chain.schedule().expect("a schedule").rules[1].ordered_from);
    }
    assert_eq!(starts, [0, 0, 0, chain.height + 1]);
}

/// Anchors are recorded and pruned before the block marks itself.
#[test]
fn should_keep_the_anchor_that_was_the_newest_when_a_marked_block_began() {
    use crate::execution::validation::state_transition::test_helpers::insert_dummy_encrypted_notes;
    use drive::drive::shielded::paths::shielded_credit_pool_anchors_by_height_path_vec;

    let mut chain = Chain::new(&[(1, &[1, 2, 3, 4])]);
    let change_pool = |chain: &mut Chain, later_ms, notes| -> [u8; 32] {
        let version = chain.version();
        insert_dummy_encrypted_notes(&chain.platform, notes);
        let transaction = chain.platform.drive.grove.start_transaction();
        let platform = &chain.platform;
        let height = chain.height + 1;
        platform
            .record_shielded_pool_anchor_if_changed(height, &transaction, version)
            .unwrap();
        platform
            .prune_shielded_pool_anchors(height, &transaction, version)
            .unwrap();
        platform
            .drive
            .commit_transaction(transaction, &version.drive)
            .unwrap();
        chain.add(later_ms, |_| {});
        let path = shielded_credit_pool_anchors_by_height_path_vec();
        let newest = chain
            .platform
            .drive
            .read_latest_recorded_shielded_pool_anchor(path, None, version);
        newest.unwrap().expect("an anchor")
    };
    let rest = |chain: &mut Chain, blocks: u64| {
        chain.height += blocks;
        chain.time_ms += blocks * 450;
    };
    let has = |chain: &Chain, anchor: &[u8; 32]| {
        let drive = &chain.platform.drive;
        drive
            .has_shielded_anchor(anchor, None, &mut vec![], chain.version())
            .unwrap()
    };
    chain.add(1000, |_| {});
    let marked = change_pool(&mut chain, 450, 1);
    // The next one is recorded in the first block of ten minutes, after a pause of a thousand.
    rest(&mut chain, 1300);
    let next = change_pool(&mut chain, 600_000, 2);
    assert!(has(&chain, &marked), "it was the newest until now");
    rest(&mut chain, 1001);
    let last = change_pool(&mut chain, 450, 3);
    assert!(has(&chain, &marked), "the mark keeps it");
    assert!(has(&chain, &next), "it was the newest until now");
    for notes in 4..6 {
        rest(&mut chain, 1001);
        change_pool(&mut chain, 0, notes);
    }
    assert!(!has(&chain, &last), "nothing keeps it");
}
